//! Shared setup for the integration suite: a database connection, a rolled-back
//! transaction, the fixture entities, their DDL, a `SessionContext` builder, and — for the
//! binaries that drive the assembled router rather than the repository — one [`Settings`]
//! literal ([`mock_settings`]), one [`AppState`] builder ([`app_state`]), and the
//! subscriber writer a log assertion reads ([`LogCapture`]).
//!
//! Every integration test that touches the database follows the same three steps —
//! [`test_connection`] to reach Postgres, [`begin`] to open a transaction, and
//! [`create_fixture_tables`] to lay down the fixture schema inside it — then exercises
//! the code under test and lets the transaction drop. Nothing here ever commits, so the
//! fixture tables and every row written against them vanish on rollback and no test
//! observes another's writes (testing.md).

// Each integration test binary pulls this module in via `mod common;`, and none uses
// every helper: `harness.rs` needs the connection and the DDL, the repository suite
// needs the session builder, and so on. Items unused *in a given binary* are expected
// here, not real dead code, so the lint is silenced for the whole harness rather than
// per item (CLAUDE rule 3).
#![allow(dead_code)]

pub mod fixture_plain;
pub mod fixture_uow;
pub mod fixture_widget;
pub mod notice_senders;

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::Method;
use sea_orm::{
    ConnectionTrait, Database, DatabaseConnection, DatabaseTransaction, TransactionTrait,
};
use tokio::sync::{mpsc, watch};
use tracing::Level;
use tracing_subscriber::fmt::MakeWriter;

use rust_backend::core::notifications::email::IEmailSender;
use rust_backend::core::notifications::sms::ISmsSender;
use rust_backend::core::services::general::auth::IAuthService;
use rust_backend::core::services::general::localization::ILocalizationService;
use rust_backend::core::services::general::rate_limit::IRateLimiter;
use rust_backend::core::services::general::reference_data::IReferenceDataService;
use rust_backend::core::services::general::upload::IUploadService;
use rust_backend::core::services::general::user::IUserService;
use rust_backend::core::settings::config::{
    AuthSettings, CorsSettings, DatabaseSettings, DocsSettings, Environment, LogFormat,
    ObservabilitySettings, RateLimitSettings, RealtimeSettings, RedisSettings, ServerSettings,
    Settings, SmsSettings, SmtpSettings, SmtpTls, UploadSettings, WorkerSettings,
};
use rust_backend::core::settings::error::AppError;
use rust_backend::core::settings::session::SessionContext;
use rust_backend::core::utilities::realtime::IRealtimePush;
use rust_backend::infrastructure::persistence::RepositoryFactory;
use rust_backend::utilities::redis::RedisHandle;
use rust_backend::web::startup::AppState;

/// The connection target used when `TEST_DATABASE_URL` is absent or empty.
///
/// These are the `docker-compose.yml` values (technical-spec §13). The default is not
/// this machine's `5433` remap: that remap is carried by `.env`, which
/// [`test_connection`] loads, so the compose default and a local `.env` both resolve
/// correctly without hard-coding a port that is specific to one developer's box.
const DEFAULT_TEST_DATABASE_URL: &str = "postgres://app:app@localhost:5432/app_dev";

/// The cache target used when `TEST_REDIS_URL` is absent or empty.
///
/// This is the `docker-compose.yml` value (technical-spec §13). The default is not this
/// machine's `6380` remap: that remap is carried by `.env`, which [`test_cache`] loads,
/// so the compose default and a local `.env` both resolve correctly without hard-coding a
/// port that is specific to one developer's box.
const DEFAULT_TEST_REDIS_URL: &str = "redis://localhost:6379";

/// Connects to the test database named by `TEST_DATABASE_URL`, or the compose default.
///
/// `cargo test` does not load `.env`, so this loads it first via [`dotenvy::dotenv`].
/// `dotenvy` does not override a variable already present in the process environment, so
/// CI — which sets `TEST_DATABASE_URL` as a real job variable pointing at its service
/// container — still wins, while locally the `.env` value (the `5433` remap) applies.
/// That one line is what makes both environments work from the same code.
///
/// # Panics
/// Panics when the database cannot be reached, naming `docker compose up -d` so a
/// developer with no database is told exactly what to run. Tests are exempt from
/// code-style §3, and an `#[ignore]` here would be a deleted test wearing a disguise
/// (testing.md): the smoke test must connect and pass, never silently skip.
pub async fn test_connection() -> DatabaseConnection {
    let url = test_database_url();

    Database::connect(&url).await.unwrap_or_else(|error| {
        panic!(
            "could not connect to the test database at {redacted}: {error}\n\
             Is Postgres running? Start it with `docker compose up -d`, or point \
             TEST_DATABASE_URL at a reachable database (see .env.example).",
            redacted = redact_password(&url),
        )
    })
}

/// The test database target: `TEST_DATABASE_URL`, or the compose default.
///
/// `cargo test` does not load `.env`, so this loads it first via [`dotenvy::dotenv`].
/// `dotenvy` does not override a variable already present in the process environment, so
/// CI — which sets `TEST_DATABASE_URL` as a real job variable pointing at its service
/// container — still wins, while locally the `.env` value (the `5433` remap) applies.
/// That one line is what makes both environments work from the same code.
///
/// Split out of [`test_connection`] because `tests/auth.rs` needs the same target with
/// *different* [`sea_orm::ConnectOptions`] (a per-run `search_path`), and two copies of
/// the resolution rule would be two places for the CI/local precedence to drift.
pub fn test_database_url() -> String {
    dotenvy::dotenv().ok();

    std::env::var("TEST_DATABASE_URL")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_TEST_DATABASE_URL.to_owned())
}

/// [`test_database_url`] with a `search_path` of `schema` attached, for a process that
/// cannot be handed a [`sea_orm::ConnectOptions`] — a spawned `rust-backend` child.
///
/// sqlx reads the `options` query parameter and sends it as the connection's `options`
/// startup packet, which Postgres applies exactly as `SET search_path` would — so the
/// child's pool lands in that schema and touches nothing else in the database. `%20` and
/// `%3D` are the space and the `=`, which cannot be literal inside a query parameter.
///
/// The `&` / `?` choice is not decoration: `TEST_DATABASE_URL` is an operator's to set,
/// and one carrying `?sslmode=require` would otherwise silently lose its parameter and
/// gain a broken one.
///
/// Lifted here from `tests/worker.rs` when `tests/cold_start.rs` became its second caller
/// (deploy-runbook technical-spec §7 step 1, §18 #7), so the two cannot drift.
pub fn url_into_schema(schema: &str) -> String {
    let url = test_database_url();
    let separator = if url.contains('?') { '&' } else { '?' };

    format!("{url}{separator}options=-c%20search_path%3D{schema}")
}

/// The test cache target: `TEST_REDIS_URL`, or the compose default.
///
/// The same resolution rule [`test_database_url`] applies, for the same reason — `.env`
/// first via [`dotenvy::dotenv`], which never overrides a variable the process already has,
/// so CI's job variable wins and the local remap applies otherwise. Split out of
/// [`test_cache`] because `tests/cold_start.rs` hands the URL to a child process as
/// `APP__REDIS__URL` rather than connecting itself, and two copies of the rule would be two
/// places for the CI/local precedence to drift.
pub fn test_redis_url() -> String {
    dotenvy::dotenv().ok();

    std::env::var("TEST_REDIS_URL")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_TEST_REDIS_URL.to_owned())
}

/// Connects to the test cache named by `TEST_REDIS_URL`, or the compose default, and
/// proves it answers.
///
/// `cargo test` does not load `.env`, so this loads it first via [`dotenvy::dotenv`],
/// exactly as [`test_connection`] does. `dotenvy` does not override a variable already
/// present in the process environment, so CI — which sets `TEST_REDIS_URL` as a real job
/// variable pointing at its service container — still wins, while locally the `.env` value
/// (the `6380` remap) applies. That one line is what makes both environments work from the
/// same code.
///
/// [`RedisHandle::connect`] is tolerant by design: it returns `Ok` even against a dead
/// server, so an unreachable cache degrades readiness rather than aborting boot
/// (technical-spec §3). Connecting therefore does not prove the server answers, so this
/// follows it with [`RedisHandle::ping`] and panics when the ping fails — the same
/// connect-and-pass contract [`test_connection`] holds for the database.
///
/// # Panics
/// Panics when the cache cannot be reached, naming `docker compose up -d` so a developer
/// with no cache is told exactly what to run. Tests are exempt from code-style §3, and an
/// `#[ignore]` here would be a deleted test wearing a disguise (testing.md): a cache-backed
/// test must connect and pass, never silently skip. The target is printed with its password
/// redacted — a `redis://` URL may carry one — exactly as [`test_connection`]'s panic does.
pub async fn test_cache() -> RedisHandle {
    let url = test_redis_url();

    // `connect` yields `Err` only for a URL the client library rejects outright, which the
    // compose default is not; `.expect` here is effectively unreachable for that value and
    // tests are exempt from the no-unwrap rule (CLAUDE rule 1). The `url` is moved into the
    // settings and read back through `settings.url` in the panic below, so no clone is needed.
    let settings = RedisSettings {
        url,
        connect_timeout_secs: 5,
    };

    let handle = RedisHandle::connect(&settings)
        .await
        .expect("build the test cache handle");

    // `connect` is tolerant, so the reachability check is the `ping`: it is what turns a
    // stopped cache into a failed test rather than a handle that silently answers nothing.
    handle.ping().await.unwrap_or_else(|error| {
        panic!(
            "could not reach the test cache at {redacted}: {error}\n\
             Is Redis running? Start it with `docker compose up -d`, or point \
             TEST_REDIS_URL at a reachable cache (see .env.example).",
            redacted = redact_password(&settings.url),
        )
    });

    handle
}

/// A cache handle that needs no running Redis.
///
/// [`RedisHandle::connect`] is tolerant by design — it returns `Ok` against a dead server
/// so an unreachable cache degrades readiness rather than aborting boot (technical-spec
/// §3) — and this deliberately does **not** follow it with a ping. It exists for binaries
/// whose routes touch neither the cache nor the rate limiter (`tests/ws.rs`,
/// `tests/access_log.rs`), which would otherwise require Redis to be up for state they
/// never consult. Anything that actually reads the cache wants [`test_cache`] instead, so
/// a stopped Redis fails the test loudly rather than exercising the fail-closed path and
/// "proving" something that never counted.
pub async fn tolerant_cache() -> RedisHandle {
    RedisHandle::connect(&mock_settings().redis)
        .await
        .expect("the tolerant connect returns Ok even with no server listening")
}

/// A test-only HS256 signing key, long enough to clear the 32-byte floor `validate_auth`
/// applies. Named as a bare constant so the pre-commit secret scanner stays quiet.
pub const TEST_JWT_SECRET: &str = "test-only-hs256-signing-key-0123456789abcdef";

/// One complete, inert [`Settings`] for the integration binaries to start from.
///
/// Every field is set to something valid and boring; a test that cares about one value
/// takes this and overwrites that field (`let mut settings = mock_settings(); settings.auth
/// .rate_per_source_max_attempts = 100;`). One literal rather than one per binary, so a new
/// `Settings` field is a single-file edit instead of a five-file hunt.
pub fn mock_settings() -> Settings {
    Settings {
        env: Environment::Development,
        server: ServerSettings {
            host: "127.0.0.1".parse().expect("a valid address"),
            port: 0,
            request_timeout_secs: 5,
            max_body_bytes: 4096,
            trusted_proxies: Vec::new(),
        },
        database: DatabaseSettings {
            // Nothing reads this: every binary hands `app_state` a connection it built
            // itself (a `MockDatabase`, or a real one from `test_connection`).
            url: "postgres://localhost:5432/app_test".to_owned(),
            max_connections: 5,
            min_connections: 1,
            connect_timeout_secs: 5,
            acquire_timeout_secs: 2,
            statement_timeout_secs: 3,
            idle_timeout_secs: 300,
            max_lifetime_secs: 1800,
            statement_logging: false,
        },
        observability: ObservabilitySettings {
            log_level: "off".to_owned(),
            log_format: LogFormat::Pretty,
            otlp_endpoint: String::new(),
        },
        cors: CorsSettings {
            allowed_origins: vec!["http://localhost:4200".to_owned()],
        },
        redis: RedisSettings {
            url: "redis://localhost:6379".to_owned(),
            connect_timeout_secs: 5,
        },
        smtp: SmtpSettings {
            host: "localhost".to_owned(),
            port: 1025,
            username: String::new(),
            password: String::new(),
            from_address: "no-reply@example.com".to_owned(),
            from_name: "rust-backend".to_owned(),
            tls: SmtpTls::None,
        },
        sms: SmsSettings {
            // Points nowhere on purpose. `.invalid` is the reserved never-resolvable TLD,
            // so a suite that accidentally sends fails to resolve rather than reaching a
            // real API — and a suite that means to send overwrites this field with its own
            // mock server's address, which is the one reason `base_url` is a setting at all
            // (outbound-notifications technical-spec §10).
            base_url: "https://sms-provider.invalid".to_owned(),
            account_sid: "placeholder-account-sid".to_owned(),
            // Empty, as `smtp.password` above is: an absent SMS credential is not a startup
            // failure (§12, criterion 26), and a fixture that set one would hide a
            // regression in that rule from every binary that starts from these settings.
            auth_token: String::new(),
            // E.164, and in the range reserved for fiction. `validate_sms` parses it through
            // `PhoneNumber`, so a malformed value here is a boot failure rather than a
            // confusing test failure later.
            from_number: "+15550100".to_owned(),
            // Short, but not the zero `validate_sms` refuses: a suite asserting on a timeout
            // sets its own value well below this one.
            timeout_secs: 5,
        },
        upload: UploadSettings {
            enabled: true,
            directory: "./uploads".to_owned(),
            // Deliberately tiny, and deliberately not the 5 MiB production default: an
            // oversize case has to build a body larger than the cap, and no test should
            // allocate megabytes to prove a limit fires. Four times `max_body_bytes`
            // above, so the two limits are distinguishable — a body that is over one and
            // under the other is what tells the upload route's limit apart from the
            // surface's.
            //
            // A test that pins the cap must read it from these settings, never from a
            // literal: a literal passes just as happily when the configured value was
            // never applied at all, which is exactly the failure the assertion exists to
            // catch.
            max_bytes: 16_384,
        },
        auth: AuthSettings {
            jwt_secret: TEST_JWT_SECRET.to_owned(),
            jwt_issuer: "rust-backend".to_owned(),
            jwt_audience: "rust-backend-spa".to_owned(),
            access_ttl_secs: 900,
            refresh_ttl_secs: 2_592_000,
            argon2_memory_kib: 19_456,
            argon2_iterations: 2,
            argon2_parallelism: 1,
            rate_per_account_max_attempts: 5,
            rate_per_account_window_secs: 900,
            rate_per_source_max_attempts: 20,
            rate_per_source_window_secs: 900,
            otp_ttl_secs: 900,
            otp_max_attempts: 5,
            rate_per_recipient_max_attempts: 3,
            rate_per_recipient_window_secs: 3_600,
            // The production default. Suites that assert on timing parity want the real
            // floor; a suite that finds it slow should override this field rather than
            // lower it here, because the floor is the enumeration defence (§9) and a
            // harness-wide zero would make every timing assertion pass vacuously.
            password_reset_min_duration_ms: 250,
            // The production defaults, for the same reason as the floor above: a suite that
            // needs a short escalation curve overrides these fields itself rather than
            // lowering them harness-wide.
            backoff_source_failure_threshold: 10,
            backoff_source_failure_window_secs: 900,
            backoff_account_failure_threshold: 5,
            backoff_account_failure_window_secs: 900,
            backoff_base_secs: 300,
            backoff_max_secs: 3_600,
            backoff_generation_ttl_secs: 86_400,
        },
        realtime: RealtimeSettings {
            // The committed defaults, for the same reason as the backoff curve above: a
            // suite that needs a fast heartbeat, a small cap, or a short drain overrides
            // the field it cares about rather than lowering it harness-wide. Nothing here
            // should ever sleep for one of these — a test that wants to see a reap sets
            // its own interval, and a test that wants to see the cap refuse sets its own
            // cap rather than opening nine connections.
            heartbeat_interval_secs: 30,
            max_connections_per_user: 8,
            shutdown_grace_secs: 5,
        },
        worker: WorkerSettings {
            // The committed defaults, for the same reason as the realtime block above: a
            // suite that needs a fast poll, a short lease or a small retry budget overrides
            // the field it cares about rather than lowering it harness-wide. Nothing here
            // should ever sleep for one of these either — the worker takes `now` as a
            // parameter precisely so a test can state the instant it wants instead of
            // waiting for one.
            poll_interval_secs: 5,
            send_timeout_secs: 30,
            lease_secs: 120,
            max_attempts: 31,
            retry_base_secs: 30,
            retry_max_secs: 3_600,
            sweep_enabled: true,
            sweep_interval_secs: 3_600,
            retention_days: 30,
            shutdown_grace_secs: 5,
        },
        rate_limit: RateLimitSettings {
            // The production defaults, for the same reason as the worker block above: a
            // suite that wants to watch this limit refuse sets a budget of 1 on its own
            // `Settings` and sends from a source of its own, rather than lowering it
            // harness-wide. Lowering it here would break suites that never heard of this
            // limit: three of them send their public reads from one fixed source against a
            // shared local cache, so a small harness-wide budget would start refusing reads
            // they take for granted.
            public_read_max_requests: 600,
            public_read_window_secs: 60,
        },
        // On, like the committed development default this harness stands for: a suite
        // that wants to watch the document refuse sets `enabled: false` on its own
        // `Settings`, the way the budget above is lowered per suite rather than here.
        docs: DocsSettings { enabled: true },
    }
}

/// An [`IEmailSender`] that records what it was asked to send and sends nothing.
///
/// **This lives here and not in `src/`, and that is the point** (password-reset technical-spec
/// §8). It needs only the public trait and the public [`AppError`], so nothing forces it into
/// the production crate — and keeping it out is what guarantees there is no `#[cfg(test)]`
/// branch and no `smtp.enabled = false` toggle anywhere deciding whether a message is really
/// sent. Selection is made by *whoever assembles the state*: `main.rs` hands
/// `AuthService::new` a `MailTransport`, [`app_state_with_sender`] hands it one of these, and
/// neither knows the other exists. A configuration flag was rejected because it is a
/// production path that can be misconfigured into silently swallowing every message in
/// production; `#[cfg(test)]` was rejected because it is invisible to an integration binary
/// and would mean the tested binary is not the shipped one.
///
/// It is what makes the reset suite runnable with **no SMTP server anywhere**, and it is also
/// the only way a test learns the six-digit code: the code is mailed once and stored only as
/// its hash, so reading it out of here is the sole path from "a code was issued" to "present
/// that code" (technical-spec §17).
///
/// `Clone` shares one record, so a test keeps a handle while the service holds another behind
/// its `Arc<dyn IEmailSender>`. Unit tests *inside* `src/` use `MockIEmailSender` from
/// `automock` instead — two sinks for two tiers, each where it belongs, neither shipping in
/// the binary.
///
/// **One capture per message, not one list of everything** (outbound-notifications
/// technical-spec §2, §7). The trait's shape is one method per message, and a shared list
/// would put that back together again: every reset assertion would have to filter the
/// password-changed notices out, and every test that forgot to would pass for the wrong
/// reason. Two lists behind two locks mean a suite asserting on one message cannot see the
/// other's sends at all, which is the property that makes "exactly one notice was sent" an
/// assertion about the notice rather than about the whole mailbox.
#[derive(Clone, Default)]
pub struct CapturingEmailSender {
    /// The password-reset messages, oldest first. Read through [`Self::captured_resets`],
    /// [`Self::latest_reset_code_for`], [`Self::reset_len`] and [`Self::reset_is_empty`] — each
    /// named for the message it reads, exactly as the password-changed accessors are. They were
    /// `captured` / `latest_code_for` / `len` / `is_empty` while this was the only list, and
    /// were renamed when the second one arrived: `sent.len()` sitting beside
    /// `sent.password_changed_len()` reads as "how many messages" while meaning "how many reset
    /// messages", which is the confusion two captures exist to prevent.
    resets: Arc<Mutex<Vec<CapturedEmail>>>,

    /// The password-changed notices, oldest first. Its own `Mutex` rather than a second field
    /// under the first one's lock: the two are recorded by different methods and asserted on
    /// by different tests, and sharing a lock would let a test blocked on one message's
    /// assertion be waiting for the other's send.
    password_changed: Arc<Mutex<Vec<CapturedPasswordChanged>>>,
}

/// One **password-reset** message the [`CapturingEmailSender`] was asked to send, exactly as
/// the service handed it over: the *data*, never a rendered subject and body, because that is
/// the shape §7 fixed for the trait.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturedEmail {
    /// The canonical recipient address (D27) — the same value the account lookup used.
    pub to: String,
    /// The six-digit code, in plaintext. Live in the test's hands and nowhere else: it is
    /// never stored, and asserting it appears in no log line is its own test.
    pub code: String,
    /// How long the code is valid, from `auth.otp_ttl_secs`.
    pub ttl: Duration,
    /// How many presentations it tolerates, from `auth.otp_max_attempts`.
    pub max_attempts: u32,
}

/// One **password-changed** notice the [`CapturingEmailSender`] was asked to send.
///
/// One field, because the message has one datum: the address it goes to (outbound-
/// notifications technical-spec §4). It is a struct rather than a bare `String` for the same
/// reason [`CapturedEmail`] is one — a capture records *what the service handed over*, and the
/// next thing this message is handed (§5 names a language) belongs beside the address rather
/// than in a parallel list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturedPasswordChanged {
    /// The account's own address — the mailbox whose password just changed, loaded from the
    /// row rather than named by the request that triggered the reset.
    pub to: String,
}

impl CapturingEmailSender {
    /// A sink with nothing recorded, in either capture.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Every **password-reset** message sent so far, oldest first.
    ///
    /// A poisoned lock is recovered from rather than propagated, as [`LogCapture`] does: a
    /// panicking test elsewhere must not turn this into a second, misleading failure.
    pub fn captured_resets(&self) -> Vec<CapturedEmail> {
        self.resets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The most recent code sent to `to`, or `None` if that address was never mailed.
    ///
    /// The happy path's one job: turn "a reset was requested" into the code to present. It
    /// takes the *most recent* deliberately — a second request supersedes the first code, so a
    /// test that read the older one would be presenting a code the database has already
    /// killed.
    pub fn latest_reset_code_for(&self, to: &str) -> Option<String> {
        self.captured_resets()
            .into_iter()
            .rev()
            .find(|sent| sent.to == to)
            .map(|sent| sent.code)
    }

    /// How many **password-reset** messages have been recorded. `0` is the assertion an
    /// unregistered address wants: 202 and **nothing sent**.
    pub fn reset_len(&self) -> usize {
        self.resets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Whether no **password-reset** message has been recorded.
    pub fn reset_is_empty(&self) -> bool {
        self.reset_len() == 0
    }

    /// Every **password-changed** notice sent so far, oldest first.
    ///
    /// The password-changed half of [`Self::captured_resets`], with the same poisoned-lock
    /// recovery and over the separate list. Every accessor on both halves names the message it
    /// reads — reading one list through an accessor that looks like it means "everything" is
    /// exactly the confusion the two captures exist to prevent.
    pub fn captured_password_changed(&self) -> Vec<CapturedPasswordChanged> {
        self.password_changed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// How many **password-changed** notices went to `to`.
    ///
    /// The question the reset suite actually asks of this capture, as
    /// [`Self::latest_reset_code_for`]
    /// is the one it asks of the other: a successful reset sends the account **exactly one**
    /// notice, and a reset that failed sends it none. Counting rather than returning the last
    /// one is deliberate — this message carries no datum a test needs back, so the only thing
    /// worth asserting about it is that it happened the right number of times to the right
    /// mailbox.
    pub fn password_changed_count_for(&self, to: &str) -> usize {
        self.captured_password_changed()
            .iter()
            .filter(|sent| sent.to == to)
            .count()
    }

    /// How many **password-changed** notices have been recorded, to any address.
    pub fn password_changed_len(&self) -> usize {
        self.password_changed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Whether no **password-changed** notice has been recorded.
    pub fn password_changed_is_empty(&self) -> bool {
        self.password_changed_len() == 0
    }
}

/// Records each message in its own capture and reports success. No relay, no network, no
/// failure path — a test that wants a refused send wants `MockIEmailSender` inside `src/`, or
/// a sink of its own that wraps this one.
#[async_trait]
impl IEmailSender for CapturingEmailSender {
    async fn send_password_reset(
        &self,
        to: &str,
        code: &str,
        ttl: Duration,
        max_attempts: u32,
    ) -> Result<(), AppError> {
        self.resets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(CapturedEmail {
                to: to.to_owned(),
                code: code.to_owned(),
                ttl,
                max_attempts,
            });
        Ok(())
    }

    async fn send_password_changed(&self, to: &str) -> Result<(), AppError> {
        self.password_changed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(CapturedPasswordChanged { to: to.to_owned() });
        Ok(())
    }
}

/// The whole [`AppState`] over a caller-supplied connection and cache, with a
/// [`CapturingEmailSender`] the caller cannot reach.
///
/// What every binary that does not care about mail wants. A suite that *does* — one that has
/// to read a reset code back out — calls [`app_state_with_sender`] with its own sink and keeps
/// a handle to it.
///
/// # Panics
/// Panics if the auth service or the SMS client cannot be built — both are boot-time
/// construction failures, which are failed tests rather than skipped ones.
pub async fn app_state(
    settings: Settings,
    connection: DatabaseConnection,
    cache: RedisHandle,
) -> AppState {
    app_state_with_sender(
        settings,
        connection,
        cache,
        Arc::new(CapturingEmailSender::new()),
    )
    .await
}

/// The whole [`AppState`] over a caller-supplied connection, cache, and **email sender**.
///
/// The eight `Arc<dyn _>` handles are the **real** implementations rather than mocks: the
/// in-crate `MockIAuthService` / `MockIUserService` / `MockIRateLimiter` /
/// `MockILocalizationService` / `MockIReferenceDataService` / `MockIUploadService` /
/// `MockISmsSender` / `MockIRealtimePush` are `#[cfg(test)]` on the library and so invisible from
/// an integration binary. That is not a compromise — an integration test wants the real service
/// anyway. Only
/// [`AuthService::new`] does any work here (one Argon2id hash for the timing-parity dummy); the
/// other seven constructors are sync and touch nothing — not even the filesystem or a socket — so
/// a binary whose routes never reach the database, the cache or the upload directory can pass a
/// `MockDatabase` connection and a [`tolerant_cache`] and still need none of them present.
///
/// `sender` is the seam technical-spec §8 describes: **this function is the harness's half of
/// the choice `main.rs` makes**, and there is no third place either decision could be made
/// from. Pass a [`CapturingEmailSender`] and keep a clone to read the issued code out of.
///
/// No `MailTransport` is built here at all. `AppState` no longer carries a `mail` field — the
/// send hangs off the auth service, not off request state (technical-spec §8) — so the sender
/// above is the only mail seam in the assembled state, and the suite needs no SMTP server and
/// no transport it would never use.
///
/// The **SMS** client is the other way round and is built, because `AppState` does carry that
/// field: the channel has no caller to hand a sender to, so the registration is the seam
/// (outbound-notifications technical-spec §8, criterion 27). It is the real [`SmsClient`] over the
/// caller's `settings.sms`, and it needs no server for the same reason the mail sink needs none —
/// construction opens no socket and nothing calls it.
///
/// # Panics
/// Panics if the auth service or the SMS client cannot be built — both are boot-time
/// construction failures, which are failed tests rather than skipped ones.
///
/// [`AuthService::new`]: rust_backend::services::general::auth::AuthService::new
/// [`SmsClient`]: rust_backend::infrastructure::notifications::SmsClient
pub async fn app_state_with_sender(
    settings: Settings,
    connection: DatabaseConnection,
    cache: RedisHandle,
    sender: Arc<dyn IEmailSender>,
) -> AppState {
    let settings = Arc::new(settings);
    let db = RepositoryFactory::new(connection);

    // The **real** registry, for the same reason the seven handles below are real —
    // `MockIRealtimePush` is `#[cfg(test)]` on the library and so invisible from an integration
    // binary — and cheaper to build than any of them: `new` reads the per-account cap out of the
    // caller's settings and allocates an empty map, opening nothing (realtime-websocket-push
    // technical-spec §6). Each state built here gets its own, which is what lets a fanout suite
    // stand two "instances" over one Redis in one process — separate registries are precisely
    // what makes them separate instances.
    //
    // First rather than last, and a binding rather than an inline call, because **three** things
    // take it and one of them is a constructor argument rather than a field: `AuthService::new`
    // immediately below pushes `session.revoked` through it and then disconnects on a completed
    // password reset (§7), and the `realtime` and `registry` fields of the literal at the end
    // both hold it. It reads only `settings`, bound above, and nothing between here and the
    // literal reads it back, so its position in this function is free.
    //
    // **One registry behind all three**, `Arc`-shared rather than built twice: `realtime` is what
    // a service pushes through and `registry` is what the upgrade route registers into, and a
    // suite that connects a socket and then pushes to it — or that resets a password and then
    // asks the registry what is left — needs those to be the same map, or it asserts against an
    // object the product never touched. (In `main.rs` they are the same map too, with the fanout
    // wrapped around it; the harness leaves the fanout out because it would want a live Redis, so
    // a push here reaches the map directly instead of going out through Redis and back.)
    let registry = Arc::new(rust_backend::utilities::realtime::ConnectionRegistry::new(
        &settings.realtime,
    ));
    let realtime: Arc<dyn IRealtimePush> = registry.clone();
    let auth: Arc<dyn IAuthService> = Arc::new(
        rust_backend::services::general::auth::AuthService::new(
            db.clone(),
            Arc::clone(&settings),
            sender,
            Arc::clone(&realtime),
        )
        .await
        .expect("build the test auth service"),
    );
    let users: Arc<dyn IUserService> = Arc::new(
        rust_backend::services::general::user::UserService::new(db.clone()),
    );
    let limiter: Arc<dyn IRateLimiter> = Arc::new(
        rust_backend::services::general::rate_limit::RedisRateLimiter::new(
            cache.clone(),
            Arc::clone(&settings),
        ),
    );
    // Over the same pool factory and the same cache handle as the limiter, exactly as `main.rs`
    // builds it: sync, infallible, and reading no settings, so a binary whose routes never touch
    // localization pays nothing for holding it (db-driven-i18n technical-spec §8).
    let localization: Arc<dyn ILocalizationService> = Arc::new(
        rust_backend::services::general::localization::LocalizationService::new(
            db.clone(),
            cache.clone(),
        ),
    );
    // The same two handles again, and the same reasons: sync, infallible, reads no settings
    // (reference-data-crud technical-spec §10). It is the first service here that *writes*
    // through the cache as well as reading through it, so a suite driving an administrator route
    // against a [`tolerant_cache`] exercises the fail-open invalidation rather than skipping it.
    let reference_data: Arc<dyn IReferenceDataService> = Arc::new(
        rust_backend::services::general::reference_data::ReferenceDataService::new(
            db.clone(),
            cache.clone(),
        ),
    );
    // The upload root comes from the settings the caller passed, not from a temporary directory
    // chosen here: a suite that means to write a file points `upload.directory` at its own
    // `TempDir` and gets it; one that never reaches the route holds a `PathBuf` that is never
    // opened. `main.rs` creates and probes that directory at boot — this harness does not, so a
    // binary that does exercise the route creates it itself (file-upload technical-spec §11).
    let uploads: Arc<dyn IUploadService> =
        Arc::new(rust_backend::services::general::upload::UploadService::new(
            db.clone(),
            PathBuf::from(&settings.upload.directory),
        ));
    // The **real** `SmsClient`, not a mock, for the same reason the six services above are real:
    // `MockISmsSender` is `#[cfg(test)]` on the library and so invisible from an integration
    // binary. It costs nothing here — `SmsClient::build` fixes a request timeout and a redirect
    // policy and opens no socket, contacting no provider (outbound-notifications technical-spec
    // §10) — and nothing in any binary calls it: no handler resolves the field and no service
    // holds it (§8, criterion 27). Should one ever try, `mock_settings`' `base_url` is in the
    // reserved `.invalid` TLD, so the send fails to resolve rather than reaching anything real.
    //
    // A binding of its own rather than the inline call the other six get, because `settings` is
    // moved into the struct literal below and this reads it.
    let sms: Arc<dyn ISmsSender> = Arc::new(
        rust_backend::infrastructure::notifications::sms::client::SmsClient::build(&settings.sms)
            .expect("build the test SMS client"),
    );
    // Never flipped by the harness: a state holding the sender is a channel that stays open, so
    // sockets a suite opens live until the suite closes them rather than seeing a shutdown the
    // moment the fixture's last local binding goes out of scope.
    let shutdown = Arc::new(watch::channel(false).0);
    // The receiver is dropped on the spot, and that is the right shape here rather than an
    // oversight. Nothing is ever *sent* on this channel — it carries liveness, not messages
    // (§14, `AppState::socket_drain`) — so the one thing a dropped receiver breaks, `send`
    // failing, is a thing no code performs. A socket task's clone is what the drain counts, and
    // no suite that only calls this harness ever gets to hold one.
    //
    // Nor does it cost a later suite anything. A test that means to *watch* a drain needs the
    // receiver, which a fixture returning an `AppState` alone cannot hand back; it builds its own
    // `mpsc::channel(1)`, keeps the receiver, and overwrites this field before the router is
    // built — the upgrade route clones the field, so the replacement is what the sockets hold.
    let socket_drain = mpsc::channel(1).0;

    AppState {
        settings,
        db,
        cache,
        auth,
        users,
        limiter,
        localization,
        reference_data,
        uploads,
        sms,
        realtime,
        registry,
        shutdown,
        socket_drain,
    }
}

/// A `tracing` writer that keeps the output instead of printing it, so a test can assert
/// on what was — and above all what was **not** — logged.
///
/// Shared by `tests/access_log.rs` (the access line survives at INFO) and `tests/auth.rs`
/// (no credential reaches any log line). Both install it as the *global* subscriber:
/// `tracing` caches per-callsite interest against the global dispatcher, so a callsite
/// first reached with no subscriber installed caches "never enabled" and a thread-local
/// subscriber added afterwards never sees it.
#[derive(Clone, Default)]
pub struct LogCapture(Arc<Mutex<Vec<u8>>>);

impl LogCapture {
    /// Everything written so far, as text. A poisoned lock is recovered from rather than
    /// propagated: a panicking test elsewhere must not turn this into a second failure.
    pub fn contents(&self) -> String {
        let buffer = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&buffer).into_owned()
    }
}

impl io::Write for LogCapture {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogCapture {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// The binary's one log buffer and the global subscriber writing into it
/// (`tests/notifications.rs`'s module docs).
static LOGS: OnceLock<LogCapture> = OnceLock::new();

/// This binary's log buffer, installing the global subscriber on first call.
///
/// **The `static` behind it is compiled separately into every test binary that declares `mod
/// common;`**, so "this binary's" is exact: each binary gets its own buffer and installs its
/// own subscriber, and no two of them race. It is shared from here rather than copied per file
/// because [`notice_senders::RelayRefusingNoticeSender::new`] installs it too, and that double
/// now serves a second test binary (spec 2026-09-21-background-task-runner §17) — two
/// `OnceLock`s in one binary would mean the second `set_global_default` panicking.
///
/// **[`Level::TRACE`], not `INFO` and not `DEBUG`.** Criterion 13 says "no log line **at any
/// level**", and a capture filtered to `WARN` — the level all three notice sites actually emit
/// at — would pass against a build that had moved the recipient into a `debug!` beside them. The
/// level asserted has to be lower than the lowest one anything could be written at, and `TRACE`
/// is that. The neighbouring suites take `DEBUG` because `AppError::into_response`'s 4xx branch
/// is the lowest level *they* have anything at; this one is not asserting about a response.
///
/// **Two things this capture cannot see, stated rather than left to be assumed.** Neither is a
/// hole in what criterion 13 asserts, and both are the reason the criterion is worded about
/// *this repository's* log lines:
///
/// 1. **`log`-crate events.** `reqwest` writes `log::debug!`/`log::trace!`, not `tracing`, and a
///    subscriber installed with `set_global_default` does not install the `tracing-log` bridge —
///    only `SubscriberInitExt::try_init` does, which is what `src/utilities/logging/telemetry.rs` uses in
///    production. So `reqwest`'s own lines reach the production subscriber (and are dropped
///    there by its `info` filter, `config/production.toml`; the `info,rust_backend=debug` of
///    `config/default.toml` is the development default, and leaves third-party crates at `INFO`
///    too) and do not reach this one at all. That is technical-spec §13 hazard 2: raising a
///    third-party log level captures the SMS request body, and the mitigation is the comment on
///    `Cargo.toml`'s `reqwest` entry rather than anything code does.
/// 2. **SQL text.** `TestApp::with` sets `sqlx_logging(false)`, matching `persistence::context::pool`'s
///    `sqlx_logging(settings.statement_logging)` and the committed tomls — a statement carrying
///    a recipient address in the log would be production behaviour only if an operator turned
///    statement logging on, and that switch is not this criterion's subject.
///
/// **`without_time`** is not cosmetic. The reset code is six digits drawn uniformly from 10⁶ and
/// the test cannot choose it (see `tests/notifications.rs::line_carrying_code`), while the
/// default formatter's timestamp ends in exactly six fractional digits delimited by `.` and `Z`
/// — a standalone six-digit run on *every* captured line. Removing the timestamp removes the one
/// systematic source of false matches; what is lost is a field no assertion here reads.
///
/// Called from `TestApp::with` and from the two constructors that can emit a log event
/// without a router, rather than from the tests that read it, so no callsite in this binary can
/// be reached before the subscriber exists and cache itself as "never enabled" (module docs).
pub fn captured_logs() -> LogCapture {
    LOGS.get_or_init(|| {
        let capture = LogCapture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(capture.clone())
            .with_max_level(Level::TRACE)
            .with_ansi(false)
            .without_time()
            .finish();

        tracing::subscriber::set_global_default(subscriber)
            .expect("this binary installs exactly one global subscriber");

        capture
    })
    .clone()
}

/// Whether `value` has the shape `src/web/startup.rs`'s `correlate` draws: 32 lowercase hexadecimal
/// characters (correlation-ids spec criterion 1). The `unavailable` fallback is not one, so a
/// response stamped with it fails an assertion built on this — it is the OS random source
/// failing, and no test here expects that.
pub fn is_request_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Opens a transaction on `conn` for one test to run inside.
///
/// Every test rolls this back — either explicitly or by letting it drop, which returns
/// the connection to the pool without a `COMMIT` and Postgres discards the uncommitted
/// work. Nothing in the suite ever commits, which is why the fixture tables created by
/// [`create_fixture_tables`] and every row written against them disappear when the test
/// ends, and why there is no teardown anywhere in `tests/`.
///
/// # Panics
/// Panics if the transaction cannot be started — a broken connection is a failed test,
/// not a skipped one.
pub async fn begin(conn: &DatabaseConnection) -> DatabaseTransaction {
    conn.begin()
        .await
        .expect("begin a test transaction on the connection")
}

/// Creates the `fixture_widget` and `fixture_plain` tables inside `txn`.
///
/// Each table is built with the `sea_query::Table::create()` statement colocated with
/// its entity — the same builder a real migration uses (technical-spec §13) — and
/// executed on the passed transaction. Because Postgres has transactional DDL and the
/// transaction is always rolled back, the tables never persist: no teardown, no schema
/// pollution, no ordering dependency between tests.
///
/// # Panics
/// Panics if either `CREATE TABLE` fails.
pub async fn create_fixture_tables(txn: &DatabaseTransaction) {
    for statement in [
        fixture_widget::create_table_statement(),
        fixture_plain::create_table_statement(),
    ] {
        // In sea-orm 2.0 a `TableCreateStatement` is itself a `StatementBuilder`, so it
        // is executed directly; the connection backend renders it for the right dialect.
        txn.execute(&statement)
            .await
            .expect("fixture table DDL executes inside the test transaction");
    }
}

/// A session with no authenticated actor — what the repository stamps as an empty
/// author. The Phase 1b default (technical-spec §8).
pub fn anonymous_session() -> SessionContext {
    SessionContext::anonymous()
}

/// A session acting as `id`, so audit-stamping tests can assert a concrete `created_by`
/// / `updated_by` without reaching for the real `CurrentUser` extractor (which does not
/// exist until Phase 2).
pub fn actor_session(id: &str) -> SessionContext {
    SessionContext::for_actor(id)
}

/// Masks the password in a `postgres://user:password@host/db` URL so a connection
/// failure can name its target without printing a credential into test or CI output.
///
/// Test-only and deliberately small: it rewrites `user:password@` to `user:***@` and
/// leaves anything it does not recognise untouched.
fn redact_password(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.to_owned();
    };
    let authority_start = scheme_end + "://".len();

    // Bound the search to the authority: anything at or after the first path/query/fragment
    // delimiter is not credentials, so a '@' there is not the separator.
    let authority_end = url[authority_start..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |offset| authority_start + offset);

    // The credential separator is the LAST '@' in the authority — a password may legally
    // contain '@' (mirrors host_of / ConnectionTarget::parse in src/).
    let Some(at_offset) = url[authority_start..authority_end].rfind('@') else {
        return url.to_owned();
    };
    let at = authority_start + at_offset;

    match url[authority_start..at].find(':') {
        Some(colon_offset) => {
            let colon = authority_start + colon_offset;
            format!("{}:***{}", &url[..colon], &url[at..])
        }
        None => url.to_owned(),
    }
}

// === The router's own declaration of what it mounts ============================

/// Every path literal `src/web/startup.rs` hands to `Router::route`, in source order.
///
/// axum 0.8 exposes no route table — `Router`'s whole public surface is `route`,
/// `route_service`, `nest`, `merge`, `layer`, `route_layer`, `fallback`, `has_routes`,
/// `with_state` and the four `into_*_service` conversions, and `PathRouter` is private — so the
/// assembled router cannot be asked what it holds. A text scan is the ugly answer; it is also
/// the only one that fails when a route is added and nothing else is.
///
/// The source is embedded at **compile** time, so this depends on no working directory and
/// cannot read a file that is not the one the binary under test was built from.
///
/// Two suites read this: `tests/admin_matrix.rs` partitions it across the three authorization
/// surfaces, and `tests/body_limits.rs` sends an oversized body at every entry. It lives here
/// rather than in either so they cannot drift into scanning differently.
pub fn declared_route_paths() -> Vec<String> {
    route_literals(include_str!("../../src/web/startup.rs"))
}

/// Every path literal `src/web/startup.rs` mounts, in source order, **with the methods mounted at it**.
///
/// Beside [`declared_route_paths`] rather than replacing it: three suites read that one and none
/// of them has any use for a method, so the path-only scan stays exactly as it is and this adds
/// the half `tests/openapi.rs` needs — the document lists an operation per method, so a census
/// that compared only paths would pass a router that had quietly grown a `PUT` nobody described
/// (openapi-document technical-spec §9).
///
/// `HEAD` is **not** inferred: axum answers `HEAD` off every `get(…)` route on its own terms, and
/// the document deliberately describes none, so the census disregards `HEAD` on both sides rather
/// than inventing it on this one (spec criterion 2).
pub fn declared_routes() -> Vec<(String, Vec<Method>)> {
    route_declarations(include_str!("../../src/web/startup.rs"))
}

/// The scanner behind [`declared_routes`], over arbitrary source text — [`route_literals`]'
/// counterpart, separated from the `include_str!` for the same reason: so it can be tested
/// against input designed to break it rather than only against the one file it is aimed at.
/// Those cases live in `tests/openapi.rs`, which owns this claim, rather than here where they
/// would run once per integration binary.
///
/// A route's methods are the method-router chain that follows its path literal inside the same
/// `.route(` call: every identifier immediately followed by `(` — `get(`, `post(`, `put(`,
/// `delete(`, `patch(`, `head(`, `options(` — scanned from just after the literal until the
/// parenthesis depth of the `.route(` call returns to zero. Nothing is guessed: `any(` and any
/// other identifier called inside that span **fail by name**, because a route the scanner cannot
/// classify is a route the census cannot vouch for, and a census that silently skipped one would
/// leave exactly the hole it exists to close.
///
/// # What bounds it
///
/// The depth is counted over [`SourceToken::Code`] only, so a parenthesis inside a string literal
/// cannot end the scan early.
///
/// **A comment inside a `.route(` call cannot fool it either**, which openapi-document
/// technical-spec §9 and §13 risk 4 both expect to be an outstanding hazard — "if a comment ever
/// needs to live inside the call, the scanner strips `//` comments first, a test-agent change".
/// That change is already made and was made by somebody else: [`tokenize`] drops every line and
/// block comment before this function sees a token, so a commented-out `.post(handler)` inside a
/// call contributes neither a method nor a parenthesis. `src/web/startup.rs` relies on it today — it
/// carries `.route("/api/admin/resource-keys/{id}", put(…).delete(…))` inside a comment
/// explaining where that `PUT` lives, and those are not the methods mounted there.
/// `tests/openapi.rs` pins the behaviour.
///
/// What is left is one thing, not `src/web/startup.rs`'s style today and noted rather than built for: a
/// character literal `'('` or `')'` inside the call's span, which [`tokenize`] leaves in the code
/// run and this would count as depth. It would surface as a scan that ended early — a missing or
/// phantom method, and so a **failing** census rather than a silent pass. The fix, if it ever
/// happens, is to skip character literals in the depth count, which is a change to this function
/// and to nothing else.
///
/// # Panics
/// If a route literal carries an escape this does not decode ([`route_literals`]' rule), if a
/// route mounts no method at all, or if the chain names a builder this cannot turn into a method.
pub fn route_declarations(source: &str) -> Vec<(String, Vec<Method>)> {
    let tokens = tokenize(source);

    let mut routes = Vec::new();
    for (position, token) in tokens.iter().enumerate() {
        let SourceToken::Literal(path) = token else {
            continue;
        };
        // The same two-part rule [`route_literals`] applies, written out again rather than
        // factored out of it: that function is read by three suites and stays untouched.
        let called_by_route = position
            .checked_sub(1)
            .and_then(|before| tokens.get(before))
            .is_some_and(|before| match before {
                SourceToken::Code(code) => code.trim_end().ends_with(".route("),
                SourceToken::Literal(_) => false,
            });
        if !called_by_route {
            continue;
        }

        assert!(
            !path.contains('\\'),
            "a route literal carries an escape this scanner does not decode: {path}"
        );

        let methods = methods_in_call(&tokens[position + 1..], path);
        assert!(
            !methods.is_empty(),
            "`{path}` is mounted with no method builder this scanner could find — a route the \
             census cannot vouch for"
        );
        routes.push((path.clone(), methods));
    }

    routes
}

/// The method builders called between a route literal and the `)` that closes its `.route(`.
fn methods_in_call(after_literal: &[SourceToken], path: &str) -> Vec<Method> {
    // One: the `(` of the `.route(` call the literal is an argument of, already open.
    let mut depth = 1_usize;
    let mut methods = Vec::new();

    for token in after_literal {
        let SourceToken::Code(code) = token else {
            // A literal inside the call carries no builder, and its parentheses are not the
            // call's — which is the whole reason the depth is counted over code runs only.
            continue;
        };

        let chars: Vec<char> = code.chars().collect();
        for (index, character) in chars.iter().enumerate() {
            match character {
                '(' => {
                    let name = identifier_before(&chars, index);
                    if !name.is_empty() {
                        methods.push(builder_method(&name, path));
                    }
                    depth += 1;
                }
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return methods;
                    }
                }
                _ => {}
            }
        }
    }

    methods
}

/// The identifier immediately before the `(` at `index`, or the empty string when that `(`
/// groups rather than calls.
fn identifier_before(chars: &[char], index: usize) -> String {
    let mut start = index;
    while start > 0 && (chars[start - 1].is_alphanumeric() || chars[start - 1] == '_') {
        start -= 1;
    }

    chars[start..index].iter().collect()
}

/// The HTTP method a method-router builder registers.
///
/// # Panics
/// On `any` and on anything else: `any(…)` mounts every method and names none, and an
/// unrecognised identifier called inside a `.route(` is a routing shape this scanner has never
/// seen. Either is a route the census cannot describe, and saying so by name is the point.
fn builder_method(name: &str, path: &str) -> Method {
    match name {
        "get" => Method::GET,
        "post" => Method::POST,
        "put" => Method::PUT,
        "delete" => Method::DELETE,
        "patch" => Method::PATCH,
        "head" => Method::HEAD,
        "options" => Method::OPTIONS,
        "any" => panic!(
            "`{path}` is mounted with `any(…)`, which names no method: the census cannot state \
             which operations the document must describe for it. Mount the methods explicitly, \
             or teach this scanner what `any` should mean to a census."
        ),
        other => panic!(
            "`{path}` is mounted through `{other}(…)`, which this scanner does not recognise as \
             a method builder. A route it cannot classify is a route the census cannot vouch \
             for — teach it, or mount the route in a shape it already reads."
        ),
    }
}

/// Substitutes a concrete segment for every `{…}` placeholder in a path template, so a scanned
/// route literal can be sent as a request URI.
///
/// `1` for all of them, deliberately. Every guard and every body limit in this application is a
/// `route_layer` and runs before any handler is constructed, so no path extractor has seen the
/// segment by the time a 401, a 403 or a 413 is decided — the value cannot affect what the
/// enumerating suites assert, and a plausible-looking one would only invite a reader to think it
/// could. Where a request does reach a handler it resolves to a 404 (a numeric id matching
/// nothing) or a 422 (a language code that is not one), neither of which any caller here reads as
/// success.
pub fn concrete_path(template: &str) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}') else {
            break;
        };
        out.push_str(&rest[..open]);
        out.push('1');
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    out
}

/// The scanner behind [`declared_route_paths`], over arbitrary source text.
///
/// Separated from the `include_str!` so it can be tested against input designed to break it
/// rather than only against the one file it is aimed at — which is the difference between a
/// scanner that is known to handle a commented-out route and one that has merely never met one.
///
/// A route path is a string literal that appears **as code**, immediately after `.route(`. Both
/// halves of that matter and each is a real false positive the other does not catch:
///
/// - *As code*, because `src/web/startup.rs`'s mounting notes quote `.route("…")` literals — including
///   paths that are deliberately **not** mounted. Collecting one would put a path the router does
///   not serve into `tests/admin_matrix.rs`'s matrix, where it would 404 and pass.
/// - *Immediately after*, rather than "the next quote in the stripped text", because a string may
///   itself contain the characters `.route("`. Searching text cannot tell that from a call.
///
/// # Panics
/// If a route literal carries a backslash escape this does not decode. A scanner that silently
/// skipped a route it could not read would leave exactly the hole the enumeration exists to
/// close, so it is loud rather than lenient.
pub fn route_literals(source: &str) -> Vec<String> {
    let tokens = tokenize(source);

    let mut paths = Vec::new();
    for (position, token) in tokens.iter().enumerate() {
        let SourceToken::Literal(path) = token else {
            continue;
        };
        // The `.route(` and its argument are separate tokens, and rustfmt may have put a newline
        // between them — `src/web/startup.rs` has both shapes.
        let called_by_route = position
            .checked_sub(1)
            .and_then(|before| tokens.get(before))
            .is_some_and(|before| match before {
                SourceToken::Code(code) => code.trim_end().ends_with(".route("),
                SourceToken::Literal(_) => false,
            });
        if !called_by_route {
            continue;
        }

        assert!(
            !path.contains('\\'),
            "a route literal carries an escape this scanner does not decode: {path}"
        );
        paths.push(path.clone());
    }

    paths
}

/// One run of Rust source: either code, or the contents of one string literal.
///
/// Comments are not a variant because [`tokenize`] drops them. Everything that is not a string
/// literal — identifiers, punctuation, numbers, character literals — is [`SourceToken::Code`];
/// nothing here needs to tell those apart.
#[derive(Debug, PartialEq, Eq)]
pub enum SourceToken {
    /// Source text outside any string literal, comments already removed.
    Code(String),
    /// The contents of one string literal, without its delimiters and with any escapes left
    /// exactly as written.
    Literal(String),
}

/// Split Rust source into code runs and string-literal contents, dropping every comment.
///
/// # Why this is hand-rolled
///
/// The previous answer was a tripwire: strip whole-line comments, then panic on any remaining
/// line containing `//`, on the grounds that a trailing comment could not be told from code. That
/// is wrong about strings, and the cost landed as soon as `src/web/startup.rs` grew a `#[cfg(test)]`
/// module wanting a URL — `"http://localhost:4200"` is not a comment, and the tripwire could not
/// say so, so the fixtures there assemble their `//` at runtime to get past it. This is the fix
/// that makes that workaround unnecessary.
///
/// A real parser (`syn`, `proc-macro2`) would be the principled answer and is not worth a new
/// dependency for one file's `.route(` calls: what is needed is the difference between code,
/// comment and string, which is a lexer's job and not a parser's.
///
/// # What it understands
///
/// Line comments, block comments (nested, which Rust permits), string literals with backslash
/// escapes, raw strings at any hash depth, byte-string prefixes, and character literals. The last
/// are tracked only so `'"'` cannot desynchronise the string handling — a quote that is not a
/// delimiter leaves every literal after it one out of phase, which is the kind of wrong that
/// stays green. A `'` beginning a lifetime is left as code: the two are told apart by whether the
/// character two positions on closes the quote.
///
/// Public so `tests/admin_matrix.rs` — which owns the enumeration claim — can assert on the
/// transform directly rather than only through its consequences. The four cases in this file's
/// own `mod tests` run once per integration binary, which is why the scanner's do not live here.
pub fn tokenize(source: &str) -> Vec<SourceToken> {
    let chars: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let mut code = String::new();
    let mut index = 0;

    while index < chars.len() {
        let current = chars[index];
        let next = chars.get(index + 1).copied();

        // A line comment: drop everything up to but not including the newline, which the next
        // iteration keeps so `.route(` on the following line is still preceded by whitespace
        // rather than being glued to the code before the comment.
        if current == '/' && next == Some('/') {
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
            continue;
        }

        // A block comment, nesting counted because Rust allows `/* /* */ */`.
        if current == '/' && next == Some('*') {
            let mut depth = 1_usize;
            index += 2;
            while index < chars.len() && depth > 0 {
                if chars[index] == '/' && chars.get(index + 1) == Some(&'*') {
                    depth += 1;
                    index += 2;
                } else if chars[index] == '*' && chars.get(index + 1) == Some(&'/') {
                    depth -= 1;
                    index += 2;
                } else {
                    index += 1;
                }
            }
            code.push(' ');
            continue;
        }

        // A raw string — `r"…"`, `r#"…"#`, `br#"…"#` — where a backslash is not an escape and the
        // terminator is a quote followed by at least the opening hash count.
        if let Some(opening) = raw_string_opening(&chars, index) {
            let mut cursor = opening.body_start;
            while cursor < chars.len() {
                if chars[cursor] == '"' && closing_hashes(&chars, cursor + 1) >= opening.hashes {
                    break;
                }
                cursor += 1;
            }
            tokens.push(SourceToken::Code(std::mem::take(&mut code)));
            tokens.push(SourceToken::Literal(
                chars[opening.body_start..cursor.min(chars.len())]
                    .iter()
                    .collect(),
            ));
            index = (cursor + 1 + opening.hashes).min(chars.len());
            continue;
        }

        // An ordinary string literal. Escapes are consumed but not decoded — a route path with
        // one in it is refused by the caller rather than guessed at.
        if current == '"' {
            let mut literal = String::new();
            index += 1;
            while index < chars.len() {
                let inner = chars[index];
                index += 1;
                if inner == '"' {
                    break;
                }
                literal.push(inner);
                if inner == '\\'
                    && let Some(escaped) = chars.get(index)
                {
                    literal.push(*escaped);
                    index += 1;
                }
            }
            tokens.push(SourceToken::Code(std::mem::take(&mut code)));
            tokens.push(SourceToken::Literal(literal));
            continue;
        }

        // A character literal, and only a character literal: `'a'`, `'\''`, `'"'`. A lifetime
        // (`'static`) falls through to the plain copy below, which is what keeps this from
        // swallowing the rest of the file looking for a closing quote that is not coming.
        if current == '\'' && is_char_literal(&chars, index) {
            code.push('\'');
            index += 1;
            while index < chars.len() {
                let inner = chars[index];
                code.push(inner);
                index += 1;
                if inner == '\\' {
                    if let Some(escaped) = chars.get(index) {
                        code.push(*escaped);
                        index += 1;
                    }
                } else if inner == '\'' {
                    break;
                }
            }
            continue;
        }

        code.push(current);
        index += 1;
    }

    tokens.push(SourceToken::Code(code));
    tokens
}

/// Where a raw string's body starts and how many hashes close it.
struct RawStringOpening {
    hashes: usize,
    body_start: usize,
}

/// Whether a raw-string literal opens at `index`, and if so where its body begins.
///
/// `r` and `br` only, and only when the preceding character cannot be part of an identifier —
/// otherwise the `r` at the end of `for` or `Vec<char>`'s `r` would open a string that never
/// closes.
fn raw_string_opening(chars: &[char], index: usize) -> Option<RawStringOpening> {
    let preceded_by_identifier = index > 0
        && (chars[index - 1].is_alphanumeric()
            || chars[index - 1] == '_'
            || chars[index - 1] == '\'');
    if preceded_by_identifier {
        return None;
    }

    let after_prefix = match (chars.get(index), chars.get(index + 1)) {
        (Some('r'), _) => index + 1,
        (Some('b'), Some('r')) => index + 2,
        _ => return None,
    };

    let hashes = closing_hashes(chars, after_prefix);
    if chars.get(after_prefix + hashes) == Some(&'"') {
        Some(RawStringOpening {
            hashes,
            body_start: after_prefix + hashes + 1,
        })
    } else {
        None
    }
}

/// How many consecutive `#` start at `index`.
fn closing_hashes(chars: &[char], index: usize) -> usize {
    chars[index.min(chars.len())..]
        .iter()
        .take_while(|c| **c == '#')
        .count()
}

/// Whether the `'` at `index` opens a character literal rather than a lifetime.
///
/// An escape (`'\…'`) is always a literal. Otherwise it is a literal exactly when the character
/// two positions on is the closing quote — `'a'` yes, `'a` and `'static` no.
fn is_char_literal(chars: &[char], index: usize) -> bool {
    match chars.get(index + 1) {
        Some('\\') => true,
        Some(_) => chars.get(index + 2) == Some(&'\''),
        None => false,
    }
}

// === How the router classifies what it mounts ==================================
//
// The five lists below partition [`declared_route_paths`]: every literal `src/web/startup.rs` mounts is
// in exactly one of them, and `tests/rate_limit.rs`'s census is where that is asserted.
//
// **They live here because three binaries read them, and they did not before because two did.**
// `tests/rate_limit.rs` held all five and `tests/admin_matrix.rs` kept its own copies of two,
// with a comment saying the duplication was deliberate: an integration test is its own crate
// root, so neither file can import from the other, and the two censuses ask different questions
// (rate-limit class there, authorization surface here). The first half of that is still true and
// is exactly why these are in `common` now rather than in either suite; the second half was the
// argument for tolerating two copies, and `tests/openapi.rs` asking the same lists a *third*
// question — which statuses an operation must document (openapi-document technical-spec §9,
// spec criterion 5) — is what tipped it. Three copies of one list is what the rate-limit spec
// refused, and the copies would have drifted the first time a route moved surface.
//
// What did **not** move: `tests/admin_matrix.rs::PUBLIC_PATHS`, which is the union of the three
// public lists below written out by hand, with the word "public" next to each entry. It answers
// that file's own question and reading it out of a union here would turn a deliberate act into a
// derivation — a route could then become public by being dropped from another list.
//
// Every entry carries its reason where the reason is a decision. A route in
// [`UNLIMITED_BY_DECISION`] is unlimited on purpose rather than by omission, which is the whole
// difference a census exists to make visible.

/// The five public reads charged at their mounting, on one bucket per source (D72, D75).
///
/// Three catalogue reads and two documentation reads — the document and the page that renders
/// it, which is why one page load spends two units of the budget. `tests/rate_limit.rs` drives
/// this list rather than a second copy of it, so a sixth read added to the census is a sixth
/// read its behaviour tests send at; `tests/openapi.rs` requires an operation on each of these
/// to document 429 (spec criterion 5).
pub const PUBLIC_READ_LIMITED: &[&str] = &[
    "/api/languages",
    "/api/resources/{lang}",
    "/api/lookups/{type}",
    "/openapi.json",
    "/docs",
];

/// The six credential endpoints, limited **inside the handler** and not by a layer (D22, D29).
///
/// The reason is in `src/web/startup.rs` at their mounting and is the line the public-read slice did not
/// cross: a layer runs before the body is parsed, so it cannot see the email that
/// `rl:acct:{email}` and `rl:mail:{email}` are keyed on.
pub const HANDLER_LIMITED: &[&str] = &[
    "/api/auth/register",
    "/api/auth/login",
    "/api/auth/refresh",
    "/api/auth/logout",
    "/api/auth/forgot-password",
    "/api/auth/reset-password",
];

/// The public routes this application deliberately does **not** rate-limit, each with its reason
/// beside it.
///
/// A route in this list is an unlimited route by decision rather than by omission. Adding one
/// here is a deliberate act with a reason written next to it; adding one nowhere is a failing
/// test.
pub const UNLIMITED_BY_DECISION: &[&str] = &[
    // An orchestrator's liveness probe. It carries no token by construction, arrives on a
    // schedule this process does not set, and touches no dependency — and a counter that could
    // refuse it would take the instance out of rotation for being polled.
    "/health",
    // The readiness probe, for the same reason and one more: it is the signal an operator reads
    // *during* the outage a counter store is part of, so charging it against that store would
    // make the instrument depend on the thing it reports.
    "/health/ready",
    // The socket. It is authenticated before it is anything else, it is mounted outside the
    // shared middleware stack on a surface of its own, and the 429 it can already answer is a
    // per-account *connection* cap rather than a request rate (`realtime.max_connections_per_user`)
    // — a different control with a different subject. D71's capacity run measured the traffic a
    // request-rate limit here would have been for: 10,000 reconnects, 0 refusals of any kind.
    "/ws",
];

/// The routes mounted through `startup::guarded`: authenticated, any role, and charged by nothing.
///
/// A bearer token is a subject with an account behind it, so the source dimension is the wrong
/// key for these even if they were ever to want one; the guard answers first either way. Every
/// operation on one of these documents 401 and requires the bearer scheme (spec criteria 5, 8).
pub const AUTHENTICATED_PATHS: &[&str] = &["/api/uploads", "/api/users/me"];

/// The routes mounted through `startup::admin_guarded`: authenticated **and** an administrator role,
/// charged by nothing, for [`AUTHENTICATED_PATHS`]' reason twice over.
///
/// `tests/admin_matrix.rs` does not iterate this list — it reads the paths under `/api/admin/`
/// out of the scan and checks them against it, so a route classified here but mounted elsewhere
/// is as loud as one added. Every operation on one of these documents 401 **and** 403.
pub const ADMINISTRATOR_PATHS: &[&str] = &[
    "/api/admin/languages",
    "/api/admin/languages/{code}",
    "/api/admin/languages/{code}/default",
    "/api/admin/lookups",
    "/api/admin/lookups/{id}",
    "/api/admin/resource-keys",
    "/api/admin/resource-keys/{id}",
    "/api/admin/resource-keys/{id}/values",
];

/// The five lists, each with the name a failure reports it by.
pub const EVERY_CLASSIFICATION: &[(&str, &[&str])] = &[
    ("PUBLIC_READ_LIMITED", PUBLIC_READ_LIMITED),
    ("HANDLER_LIMITED", HANDLER_LIMITED),
    ("UNLIMITED_BY_DECISION", UNLIMITED_BY_DECISION),
    ("AUTHENTICATED_PATHS", AUTHENTICATED_PATHS),
    ("ADMINISTRATOR_PATHS", ADMINISTRATOR_PATHS),
];

#[cfg(test)]
mod tests {
    use super::redact_password;

    // A password that itself contains a literal '@' must be redacted in full. The old
    // `find('@')` located the *first* '@' after `://` and treated the embedded one as the
    // userinfo/host boundary, so the password tail ("tw0rd") leaked into the "redacted"
    // output. The separator is the *last* '@' in the authority (mirrors host_of /
    // ConnectionTarget::parse in src/), so nothing after `:***` may reveal the secret.
    #[test]
    fn redacts_a_password_that_contains_an_at_sign() {
        let redacted = redact_password("redis://user:s3cr@tw0rd@host:6379");

        assert_eq!(redacted, "redis://user:***@host:6379");
        assert!(redacted.contains(":***@"), "credential must be masked");
        assert!(
            !redacted.contains("tw0rd"),
            "password tail leaked: {redacted}"
        );
        assert!(
            !redacted.contains("s3cr"),
            "password head leaked: {redacted}"
        );
    }

    // A '@' living in the path (not the credentials) must not be mistaken for the
    // separator: bounding the search to the authority is what prevents that.
    #[test]
    fn redacts_when_an_at_sign_lives_in_the_password_before_a_path() {
        let redacted = redact_password("postgres://user:pa@ss@db:5432/app");

        assert_eq!(redacted, "postgres://user:***@db:5432/app");
        assert!(
            !redacted.contains("ss@db"),
            "password tail leaked: {redacted}"
        );
    }

    // The ordinary case the helper was written for still redacts.
    #[test]
    fn redacts_an_ordinary_credential() {
        let redacted = redact_password("redis://user:pass@host");

        assert_eq!(redacted, "redis://user:***@host");
    }

    // No credentials means nothing to mask: the URL is returned untouched.
    #[test]
    fn leaves_a_url_without_credentials_unchanged() {
        let url = "redis://localhost:6379";

        assert_eq!(redact_password(url), url);
    }
}
