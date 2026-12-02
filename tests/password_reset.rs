//! The password-reset slice end to end, against the assembled router and a real database
//! (spec 2026-07-26-password-reset-otp, §Acceptance criteria; technical-spec §17).
//!
//! The sibling of `tests/auth.rs` and built on its harness: every test drives `startup::build`'s
//! router through `oneshot` — the real guard, the real DTO validation, the real services, the
//! real Argon2, the real code generator, a real Postgres and a real Redis. Nothing is mocked
//! **except the relay**, which is the one seam that would otherwise leave the machine.
//!
//! ## Isolation is by schema, not by transaction
//!
//! For the three reasons `tests/auth.rs` states in full (D26): `AppState.db` is a
//! [`RepositoryFactory`] over a pooled connection, the concurrency criterion needs two requests
//! genuinely in flight, and the reset service opens its own transaction (D17) — an inner
//! `COMMIT` on a connection already inside a test transaction would commit the outer one. So
//! each test gets a **private Postgres schema** with this file's own prefix, the real
//! [`Migrator`] applied inside it, and `DROP SCHEMA … CASCADE` at the end, plus a sweep of
//! same-prefix debris a panicking test left behind. Nothing lands in `public`, which
//! `tests/migrations.rs` requires to stay unmigrated.
//!
//! ## Reading the code out
//!
//! A code is mailed once and stored only as its SHA-256, so the **only** path from "a code was
//! issued" to "present that code" is the sink the state was assembled with:
//! [`common::CapturingEmailSender`], handed in through [`common::app_state_with_sender`]
//! (technical-spec §8). Every test here keeps a clone of that sink. The send is **detached** —
//! `AuthService::spawn_reset_email` is a `tokio::spawn`, so the 202 does not wait for it — which
//! is why [`TestApp::latest_code`] polls rather than reads once, and why every "nothing was
//! delivered" assertion first waits out [`SETTLE`].
//!
//! **No SMTP server is required, by construction.** [`common::app_state_with_sender`] builds no
//! `MailTransport` at all: the only sender in the assembled state is the one passed in, and this
//! file passes either the capturing sink or [`RefusingEmailSender`] below, neither of which
//! opens a socket. There is no `#[ignore]` anywhere in this file and no condition under which a
//! test here is skipped.
//!
//! ## The response-time floor is lowered here, deliberately
//!
//! `common::mock_settings` carries the production default of **250 ms**, and every non-429
//! response on both endpoints pays it (technical-spec §9). This file drives well over a hundred
//! such responses, which is half a minute of pure sleeping, so [`reset_settings`] lowers it to
//! [`FLOOR_MS`] — lowered per the comment on that field rather than lowered harness-wide, and
//! **not to zero**: a zero floor would take `hold_until`'s sleep out of the path entirely, and
//! these tests would stop crossing it at all. The floor's own subject — that a registered and an
//! unregistered address are indistinguishable by stopwatch — belongs to the timing-parity box,
//! which builds its app at the production default; nothing here makes that impossible.
//!
//! ## What this file deliberately does not cover
//!
//! Three acceptance criteria are the next box's, and are named here so their absence reads as a
//! boundary rather than a gap: **timing parity** on both endpoints, **non-leakage** through
//! `LogCapture` (no code, address, or new password in any log line), and the **`insta`
//! snapshots** of the two empty success bodies and the 401/422 envelopes. A fourth — the
//! *wording* of the delivered message — is a pure-function unit test beside
//! `build_password_reset_message`, which is `pub(crate)` and unreachable from an integration
//! binary; what this tier can and does assert is the **data** the service hands the sender: six
//! digits, the configured TTL, the configured attempt budget.
//!
//! [`RepositoryFactory`]: rust_backend::infrastructure::persistence::RepositoryFactory

mod common;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration as StdDuration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt;
use rust_backend::core::entities::{password_reset_code, user};
use rust_backend::core::extensions::reset_code;
use rust_backend::core::notifications::email::IEmailSender;
use rust_backend::core::settings::config::{RedisSettings, Settings};
use rust_backend::core::settings::error::AppError;
use rust_backend::core::settings::session::SessionContext;
use rust_backend::infrastructure::persistence::Q;
use rust_backend::migrations::Migrator;
use rust_backend::utilities::redis::RedisHandle;
use rust_backend::web::startup::{self, AppState};
use sea_orm::ActiveValue::Set;
use sea_orm::{
    ColumnTrait, ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection,
    IntoActiveModel, Statement,
};
use sea_orm_migration::MigratorTrait;
use serde_json::{Value, json};
use tower::ServiceExt;

// === Harness ===================================================================

/// The name every per-test schema starts with — this file's own, distinct from
/// `tests/auth.rs`'s, so the two suites' sweeps can never collect each other's live schemas.
/// Also the sweep's `LIKE` pattern, so it must not collide with anything a human would create.
const SCHEMA_PREFIX: &str = "test_reset_";

/// How old a leftover schema must be before the sweep drops it. Comfortably longer than a whole
/// `cargo test` run, so a concurrently running suite's live schemas are never taken out from
/// under it, and short enough that the next run cleans up after a crashed one.
const STALE_SCHEMA_SECS: u64 = 600;

/// The password every fixture account is registered with, and the "old password" every reset
/// test proves stops working. Clears the DTO's 8-character floor.
const FIXTURE_PASSWORD: &str = "correct-horse-battery-staple";

/// The replacement every successful reset sets. Distinct from [`FIXTURE_PASSWORD`] in a way no
/// substring match could confuse.
const REPLACEMENT_PASSWORD: &str = "a-brand-new-passphrase-entirely";

/// The response-time floor this suite runs under, in milliseconds. See the module doc: low
/// enough that a hundred held responses cost a fraction of a second, non-zero so `hold_until`'s
/// sleep is still on the path.
const FLOOR_MS: u32 = 25;

/// How long "nothing was delivered" waits before believing itself.
///
/// The send is detached (`tokio::spawn`), so a sink read taken immediately after the 202 would
/// report an empty sink on the *registered* path too — an assertion that passes for the wrong
/// reason. Every negative delivery assertion sleeps this first, which is orders of magnitude
/// longer than the spawn needs to reach a `Mutex` in the same process.
const SETTLE: StdDuration = StdDuration::from_millis(200);

/// How long [`TestApp::latest_code`] waits for the detached send to land before giving up.
const CODE_TIMEOUT: StdDuration = StdDuration::from_secs(5);

/// A rate-limit budget no test in this file can reach, for the dimensions a given test is not
/// about. The limiter is real throughout; this is how it is kept from being what refuses a
/// request a test expects to land.
const UNREACHABLE_BUDGET: u32 = 10_000;

/// Distinguishes concurrently-running tests within one process.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Seconds since the epoch, or 0 if the clock is before it.
fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// A discriminator unique across tests in this binary and across runs of it.
fn nonce() -> u64 {
    let within_run = COUNTER.fetch_add(1, Ordering::Relaxed);
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos() as u64);

    since_epoch.wrapping_mul(1_000).wrapping_add(within_run)
}

/// An email nobody else will use, with this file's own prefix.
///
/// The private schema already isolates the `users` row. This is for the **shared Redis**: the
/// recipient counter `rl:mail:{email}` outlives the test process, so two tests reusing an
/// address would spend each other's budget — and one of them deliberately exhausts it. Every
/// test therefore gets its own address, and a rerun within the window gets a fresh one.
fn unique_email(label: &str) -> String {
    format!("reset-{label}-{}@example.com", nonce())
}

/// The same address as a person might actually type it: the domain shouted and the whole thing
/// padded with the whitespace a paste leaves behind. It is the *same* address (D27), which is
/// the property the tests using it pin.
fn as_typed(email: &str) -> String {
    let (local, domain) = email
        .split_once('@')
        .expect("a fixture address has a domain part");

    format!("  {local}@{}  ", domain.to_uppercase())
}

/// A peer address nobody else will use, so the `rl:src:{endpoint}:{ip}` counter behind it is
/// this test's alone. Drawn from the IPv6 documentation prefix (RFC 3849).
///
/// The nonce is in the network half, `2001:db8:{x}:{y}::1`, because a per-source limit counts an
/// IPv6 client by its /64 (D101): with the nonce below the /64 every address this returned would
/// be the one key `2001:db8::`.
fn unique_source() -> SocketAddr {
    let n = nonce();
    let ip: IpAddr = format!("2001:db8:{:x}:{:x}::1", (n >> 16) & 0xffff, n & 0xffff)
        .parse()
        .expect("a valid documentation address");

    SocketAddr::new(ip, 54_321)
}

/// A schema name carrying its own creation time, so the sweep can tell a live one from debris
/// without any shared state between processes.
fn unique_schema() -> String {
    format!(
        "{SCHEMA_PREFIX}{}_{}_{}",
        epoch_secs(),
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// A six-digit code that is **not** `code`, derived from it rather than picked.
///
/// The tests that need a wrong guess, or a second code distinct from the issued one, cannot
/// hard-code a literal: the generator draws uniformly over all 10⁶ values, so any fixed string
/// collides with the real code once in a million runs — a flake that would look like a genuine
/// failure and reproduce for nobody. Adding one modulo the keyspace is distinct by
/// construction, and re-pads so the result still clears the DTO's six-digit rule.
fn a_different_code(code: &str) -> String {
    let value: u32 = code.parse().expect("a six-digit code parses as a number");

    format!("{:06}", (value + 1) % 1_000_000)
}

/// Settings for this binary: the shared inert defaults, with every rate-limit dimension lifted
/// out of the way, the KDF at a test cost, and the response-time floor lowered (module doc).
///
/// A test that is *about* a limit builds its own settings from this and lowers the one
/// dimension it exercises, so the limiter can never be what refuses a request some other test
/// expects to land.
fn reset_settings() -> Settings {
    let mut settings = common::mock_settings();

    settings.auth.rate_per_account_max_attempts = UNREACHABLE_BUDGET;
    settings.auth.rate_per_account_window_secs = 60;
    settings.auth.rate_per_source_max_attempts = UNREACHABLE_BUDGET;
    settings.auth.rate_per_source_window_secs = 60;
    settings.auth.rate_per_recipient_max_attempts = UNREACHABLE_BUDGET;
    settings.auth.rate_per_recipient_window_secs = 60;

    // The escalating backoff lifted with them (spec 2026-07-26-escalating-auth-backoff): it
    // is a second way for the limiter to refuse, and it counts deliberate **failures** rather
    // than attempts. [`spraying_reset_password_does_not_spend_the_accounts_sign_in_allowance`]
    // sprays twelve wrong codes from one source to prove that `reset-password` charges no
    // account counter (D33) — at the production threshold of ten the tail of that spray would
    // come back 429 and the test would stop being about D33 at all. The **account** threshold
    // is deliberately left at its production value: `reset-password` reports failures to the
    // source and never to the account, which is the very property being pinned, and nothing
    // in this file drives more than one wrong password at any one address.
    settings.auth.backoff_source_failure_threshold = UNREACHABLE_BUDGET;

    // Below the production cost, above the floor `tests/rate_limit.rs` uses: every reset and
    // every sign-in here spends an Argon2 verification, and production parameters would add
    // minutes across this file for no coverage.
    settings.auth.argon2_memory_kib = 8_192;
    settings.auth.argon2_iterations = 2;

    settings.auth.password_reset_min_duration_ms = FLOOR_MS;

    settings
}

/// An [`IEmailSender`] that records the message and then **refuses**, exactly as a relay that
/// rejects the envelope does.
///
/// The delivery-posture criterion needs a send that fails, and `MockIEmailSender` is
/// `#[cfg(test)]` on the library — invisible from an integration binary. The error is the value
/// `notifications/email/mail.rs::relay_refused` produces for a refused relay: `AppError::Notify` on the
/// `"email"` channel, which is what makes the assertion meaningful — the caller must see the
/// same 202 anyway, because the send is detached and its failure is logged, never returned
/// (technical-spec §9, D31).
///
/// It was an internal `AppError::Database(DbErr::Conn(…))` until the outbound-notifications
/// slice's 2026-08-03 amendment to §14 moved `relay_refused` off that workaround: the path that
/// fires in production must not read as a database fault in a log line. Nothing this file
/// asserts depends on which variant it is — the point is that a failure here is invisible from
/// the outside — but a stand-in for the production failure that has stopped resembling it is a
/// stand-in for nothing.
///
/// It records *before* failing so a test can still prove the code committed and remains
/// redeemable: a refused message does not roll back the row it was carrying.
#[derive(Clone, Default)]
struct RefusingEmailSender(common::CapturingEmailSender);

#[async_trait]
impl IEmailSender for RefusingEmailSender {
    async fn send_password_reset(
        &self,
        to: &str,
        code: &str,
        ttl: StdDuration,
        max_attempts: u32,
    ) -> Result<(), AppError> {
        self.0
            .send_password_reset(to, code, ttl, max_attempts)
            .await?;

        Err(AppError::Notify { channel: "email" })
    }

    /// The same posture for the second message: record it, then refuse. A relay that is down
    /// is down for every message it is offered, and this suite's assertion is still that the
    /// caller sees no difference either way — but the mechanism behind that is no longer the
    /// one this comment used to name.
    ///
    /// **No request path calls this method any more.** The password-changed notice is queued
    /// as an `outbox_messages` row inside the reset's own transaction and delivered later by
    /// `Worker::deliver_next`, which is the only caller of `send_password_changed` in
    /// production (background-task-runner technical-spec §4, §7.2; D63 supersedes D31 for
    /// that one message). So this arm is unreached by everything in this file: a refusal here
    /// cannot change a response, because nothing in a response's lifetime asks for it. What
    /// a refusal *does* cost, once the worker asks, is a reschedule and eventually a buried
    /// row — asserted in `tests/worker.rs`, not here.
    ///
    /// It is kept, not deleted, and that is the point of it: if somebody re-adds an immediate
    /// send on the reset path, this arm starts being entered and
    /// `tests/notifications.rs::the_reset_never_enters_the_notice_send_at_all` says so. The
    /// sibling above — the reset *code* — is the method this suite genuinely exercises, and it
    /// is still detached, still logged, still never returned (§15, D31).
    async fn send_password_changed(&self, to: &str) -> Result<(), AppError> {
        self.0.send_password_changed(to).await?;

        Err(AppError::Notify { channel: "email" })
    }
}

/// A cache handle pointed at a **refused** port, so every limiter call through it exercises the
/// unreachable-store path. `127.0.0.1:1` is refused immediately rather than hanging, the same
/// choice `services/general/rate_limit.rs`'s own tests make.
///
/// [`RedisHandle::connect`] is tolerant by design — it returns `Ok` against a dead server so an
/// unreachable cache degrades readiness rather than aborting boot — which is exactly what makes
/// this constructible without a server to point at.
async fn dead_cache() -> RedisHandle {
    RedisHandle::connect(&RedisSettings {
        url: "redis://127.0.0.1:1".to_owned(),
        connect_timeout_secs: 1,
    })
    .await
    .expect("the tolerant connect returns Ok even against a refused port")
}

/// Drops any same-prefix schema older than [`STALE_SCHEMA_SECS`] — best effort.
///
/// The self-heal for a panicking test, which never reaches its own [`TestApp::teardown`]. Every
/// failure is swallowed: two concurrent tests may pick the same victim, and losing that race is
/// not a test failure. The `\_` escapes are real — `_` is a single-character wildcard in `LIKE`,
/// so the unescaped pattern would match names that merely resemble the prefix.
async fn drop_stale_schemas(conn: &DatabaseConnection) {
    let listing = Statement::from_string(
        DatabaseBackend::Postgres,
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_reset\_%'",
    );
    let Ok(rows) = conn.query_all_raw(listing).await else {
        return;
    };

    let now = epoch_secs();
    for row in rows {
        let Ok(name) = row.try_get::<String>("", "nspname") else {
            continue;
        };
        // Defence in depth on an identifier that came back from the database rather than from
        // `unique_schema`: a name carrying a quote could not be interpolated safely.
        if name.contains('"') {
            continue;
        }
        let created = name
            .strip_prefix(SCHEMA_PREFIX)
            .and_then(|rest| rest.split('_').next())
            .and_then(|secs| secs.parse::<u64>().ok())
            .unwrap_or(0);
        if now.saturating_sub(created) < STALE_SCHEMA_SECS {
            continue;
        }

        let _ = conn
            .execute_unprepared(&format!("DROP SCHEMA \"{name}\" CASCADE"))
            .await;
    }
}

/// One test's world: a private schema, the real router over it, the state behind that router so
/// a test can read rows back, and the sink the issued code is read out of.
struct TestApp {
    state: AppState,
    router: Router,
    conn: DatabaseConnection,
    schema: String,
    source: SocketAddr,
    sent: common::CapturingEmailSender,
}

impl TestApp {
    /// A migrated private schema and the assembled router over it, at [`reset_settings`] and a
    /// live Redis.
    async fn new() -> Self {
        Self::with(reset_settings(), None, None).await
    }

    /// The same, at caller-chosen settings — for the tests that are about a threshold.
    async fn with_settings(settings: Settings) -> Self {
        Self::with(settings, None, None).await
    }

    /// The same, over a caller-supplied cache — for the unreachable-counter-store criterion.
    async fn with_cache(cache: RedisHandle) -> Self {
        Self::with(reset_settings(), Some(cache), None).await
    }

    /// The same, over a caller-supplied sender — for the refused-relay criterion.
    async fn with_sender(sender: Arc<dyn IEmailSender>) -> Self {
        Self::with(reset_settings(), None, Some(sender)).await
    }

    /// The one constructor the four above funnel into.
    ///
    /// One connection serves as both the admin connection and the application pool: `SET
    /// search_path` to a schema that does not exist yet is legal in Postgres, so the pool can be
    /// opened before the `CREATE SCHEMA` its own connection then runs.
    async fn with(
        settings: Settings,
        cache: Option<RedisHandle>,
        sender: Option<Arc<dyn IEmailSender>>,
    ) -> Self {
        let schema = unique_schema();

        let mut options = ConnectOptions::new(common::test_database_url());
        options
            .set_schema_search_path(schema.clone())
            // More than one: the sign-in-during-a-spray test needs two requests in flight.
            .max_connections(4)
            .min_connections(1)
            // Matches `persistence::context::pool`, which sets it from `statement_logging` (false in the committed
            // tomls), and keeps a future log scan honest — SQL text in the log would be
            // production behaviour only if an operator turned it on.
            .sqlx_logging(false);

        let conn = Database::connect(options).await.unwrap_or_else(|error| {
            panic!(
                "could not connect to the test database: {error}\n\
                 Is Postgres running? Start it with `docker compose up -d`, or point \
                 TEST_DATABASE_URL at a reachable database (see .env.example)."
            )
        });

        drop_stale_schemas(&conn).await;
        conn.execute_unprepared(&format!("CREATE SCHEMA \"{schema}\""))
            .await
            .expect("create this test's private schema");
        Migrator::up(&conn, None)
            .await
            .expect("apply the real migration set inside this test's schema");

        // The sink is kept whichever sender the state gets: with the default it *is* the
        // sender, and with a caller-supplied one it stays empty and unused, so a test that
        // brought its own reads from that instead.
        let sent = common::CapturingEmailSender::new();
        let sender = sender.unwrap_or_else(|| Arc::new(sent.clone()));
        let cache = match cache {
            Some(cache) => cache,
            None => common::test_cache().await,
        };

        let state = common::app_state_with_sender(settings, conn.clone(), cache, sender).await;
        let router = startup::build(state.clone()).expect("router builds");

        Self {
            state,
            router,
            conn,
            schema,
            source: unique_source(),
            sent,
        }
    }

    /// Drops this test's schema and everything in it. Best effort: a panicking test never gets
    /// here, which is what [`drop_stale_schemas`] exists for.
    async fn teardown(self) {
        let _ = self
            .conn
            .execute_unprepared(&format!("DROP SCHEMA \"{}\" CASCADE", self.schema))
            .await;
    }

    /// One request through the whole router, from this test's peer address.
    async fn send(&self, path: &str, body: String) -> (StatusCode, String) {
        call(&self.router, path, body, self.source).await
    }

    /// `POST /api/auth/forgot-password`.
    async fn forgot(&self, email: &str) -> (StatusCode, String) {
        self.send(
            "/api/auth/forgot-password",
            json!({ "email": email }).to_string(),
        )
        .await
    }

    /// `POST /api/auth/reset-password`.
    async fn reset(&self, email: &str, code: &str, new_password: &str) -> (StatusCode, String) {
        self.send(
            "/api/auth/reset-password",
            json!({ "email": email, "code": code, "newPassword": new_password }).to_string(),
        )
        .await
    }

    /// `POST /api/auth/login`.
    async fn login(&self, email: &str, password: &str) -> (StatusCode, String) {
        self.send(
            "/api/auth/login",
            json!({ "email": email, "password": password }).to_string(),
        )
        .await
    }

    /// `POST /api/auth/refresh`.
    async fn refresh(&self, token: &str) -> (StatusCode, String) {
        self.send(
            "/api/auth/refresh",
            json!({ "refreshToken": token }).to_string(),
        )
        .await
    }

    /// `GET /api/users/me`, with `token` as the bearer when there is one.
    async fn me(&self, token: Option<&str>) -> (StatusCode, String) {
        get(&self.router, "/api/users/me", token, self.source).await
    }

    /// A registered account and the token pair its registration returned — the fixture
    /// almost every test here starts from.
    async fn account(&self, label: &str) -> Account {
        let email = unique_email(label);
        let body = json!({
            "email": email,
            "password": FIXTURE_PASSWORD,
            "fullName": "A Person",
        })
        .to_string();

        let (status, body) = self.send("/api/auth/register", body).await;
        assert_eq!(
            status,
            StatusCode::CREATED,
            "the fixture registration must succeed: {body}"
        );

        let pair = parse(&body);
        let row = self
            .user(&email)
            .await
            .expect("the registered account is readable");

        Account {
            user_id: row.user_id,
            email,
            access_token: credential(&pair, "accessToken"),
            refresh_token: credential(&pair, "refreshToken"),
        }
    }

    /// The live account with this email, through the repository — so D16's soft-delete filter
    /// applies and a deleted account reads as `None` (CLAUDE rule 5).
    async fn user(&self, email: &str) -> Option<user::Model> {
        self.state
            .db
            .repository::<user::Entity>(&SessionContext::anonymous())
            .get_single(Q::<user::Entity>::new().filter(user::Column::Email.eq(email)))
            .await
            .expect("the account lookup succeeds")
    }

    /// Soft-deletes an account through the repository — `hard = false`, so the row stays and
    /// only `is_deleted` / `deleted_on` change.
    async fn soft_delete(&self, user_id: i64) {
        let repo = self
            .state
            .db
            .repository::<user::Entity>(&SessionContext::anonymous());
        let row = repo
            .get_single(Q::<user::Entity>::new().filter(user::Column::UserId.eq(user_id)))
            .await
            .expect("the account lookup succeeds")
            .expect("the account exists");

        repo.delete(row.into_active_model(), false)
            .await
            .expect("the soft delete succeeds");
    }

    /// Every reset-code row for an account, oldest first — live, consumed, and expired alike.
    ///
    /// The entity is not `SoftDeletable`, so there is no `include_deleted` question here: what
    /// distinguishes a live row is `consumed_at IS NULL AND expires_at > now`, which a caller
    /// asserts on directly (technical-spec §4).
    async fn codes_for(&self, user_id: i64) -> Vec<password_reset_code::Model> {
        self.state
            .db
            .repository::<password_reset_code::Entity>(&SessionContext::anonymous())
            .get_list(
                Q::<password_reset_code::Entity>::new()
                    .filter(password_reset_code::Column::UserId.eq(user_id))
                    .order_asc(password_reset_code::Column::PasswordResetCodeId),
            )
            .await
            .expect("the code lookup succeeds")
    }

    /// Writes a reset-code row for `user_id` with a chosen plaintext and expiry.
    ///
    /// Two criteria need a row the endpoint cannot produce: one **already past its validity
    /// window** (waiting out `otp_ttl_secs` is not a test, and the entity is not `Updatable`, so
    /// there is no in-band way to age one), and a **second live code** that the issue path would
    /// have superseded. The row is written through the same `Repository::add` the service uses,
    /// so its shape — the audit stamp, the `attempts` default, the hash format — is the shape
    /// production writes; only `expires_at` is the test's choice.
    async fn insert_code(&self, user_id: i64, plaintext: &str, expires_at: DateTime<Utc>) {
        let row = password_reset_code::ActiveModel {
            user_id: Set(user_id),
            code_hash: Set(reset_code::hash(plaintext)),
            expires_at: Set(expires_at),
            ..Default::default()
        };

        self.state
            .db
            .repository::<password_reset_code::Entity>(&SessionContext::anonymous())
            .add(row)
            .await
            .expect("the code row is written");
    }

    /// The code most recently mailed to `email`, waiting for the detached send to land.
    ///
    /// # Panics
    /// Panics after [`CODE_TIMEOUT`] with what the sink *did* hold, so "the send never happened"
    /// and "it went to a different address" read as themselves.
    async fn latest_code(&self, email: &str) -> String {
        let deadline = std::time::Instant::now() + CODE_TIMEOUT;

        loop {
            if let Some(code) = self.sent.latest_reset_code_for(email) {
                return code;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no code was delivered to {email} within {CODE_TIMEOUT:?}; the sink holds {:?}",
                self.sent.captured_resets()
            );
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    }

    /// Waits out the detached send, then reports how many messages the sink holds. The negative
    /// assertion's partner: `0` here means nothing was delivered, rather than that nothing has
    /// been delivered *yet*.
    async fn settled_message_count(&self) -> usize {
        tokio::time::sleep(SETTLE).await;
        self.sent.reset_len()
    }
}

/// A registered fixture account and the token pair its registration returned.
struct Account {
    user_id: i64,
    email: String,
    access_token: String,
    refresh_token: String,
}

/// One JSON POST through `router`, with `ConnectInfo` installed by hand.
///
/// The server path installs it with `into_make_service_with_connect_info` (`main.rs`), which
/// `oneshot` does not run; the extractor reads it out of the request extensions either way.
async fn call(
    router: &Router,
    path: &str,
    body: String,
    source: SocketAddr,
) -> (StatusCode, String) {
    let mut request = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .expect("a valid request");
    request.extensions_mut().insert(ConnectInfo(source));

    respond(router, request).await
}

/// One `GET` through `router`, carrying `bearer` as `Authorization: Bearer …` when there is
/// one, with `ConnectInfo` installed as [`call`] installs it.
async fn get(
    router: &Router,
    path: &str,
    bearer: Option<&str>,
    source: SocketAddr,
) -> (StatusCode, String) {
    let mut builder = Request::builder().method("GET").uri(path);
    if let Some(token) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let mut request = builder.body(Body::empty()).expect("a valid request");
    request.extensions_mut().insert(ConnectInfo(source));

    respond(router, request).await
}

/// `request` through `router`, as its status and its body.
async fn respond(router: &Router, request: Request<Body>) -> (StatusCode, String) {
    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("the router responds");

    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("the body collects")
        .to_bytes();

    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// A response body as JSON. Panics with the body when it is not JSON, so a surprise reads as
/// itself rather than as a parse failure.
fn parse(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or_else(|error| panic!("body is not JSON ({error}): {body}"))
}

/// A required string field of a JSON object.
fn text(value: &Value, key: &str) -> String {
    value[key]
        .as_str()
        .unwrap_or_else(|| panic!("`{key}` is missing or not a string in {value}"))
        .to_owned()
}

/// A credential field of a token pair. Unlike [`text`], its failure names the key and never
/// the pair, whose other half is a live credential.
fn credential(pair: &Value, key: &str) -> String {
    pair[key]
        .as_str()
        .unwrap_or_else(|| panic!("`{key}` is missing or not a string in the token pair"))
        .to_owned()
}

/// The one 401 body both endpoints' six rejection causes share (technical-spec §11).
const INVALID_OTP_BODY: &str =
    r#"{"error":{"code":"INVALID_OTP","message":"invalid one-time code"}}"#;

/// The 429 body both endpoints answer past a threshold.
const RATE_LIMITED_BODY: &str = r#"{"error":{"code":"RATE_LIMITED","message":"rate limited"}}"#;

// === Requesting a code =========================================================

#[tokio::test]
async fn requesting_a_code_for_a_registered_address_returns_202_and_delivers_one_message() {
    let app = TestApp::new().await;
    let account = app.account("request-registered").await;

    let (status, body) = app.forgot(&account.email).await;

    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(
        body, "",
        "the 202 carries no body at all (technical-spec §10)"
    );

    let code = app.latest_code(&account.email).await;
    let delivered = app.sent.captured_resets();
    assert_eq!(
        delivered.len(),
        1,
        "exactly one message, to exactly one address: {delivered:?}"
    );
    assert_eq!(delivered[0].to, account.email);
    assert_eq!(code.len(), 6, "the delivered code is six digits: {code}");
    assert!(
        code.bytes().all(|byte| byte.is_ascii_digit()),
        "the delivered code is ASCII digits only: {code}"
    );

    // The row behind it: one live code, stored only as its hash, with the attempt budget unspent.
    let rows = app.codes_for(account.user_id).await;
    assert_eq!(rows.len(), 1, "one request writes one row");
    assert_eq!(
        rows[0].code_hash,
        reset_code::hash(&code),
        "the stored hash is the SHA-256 of the code that was mailed"
    );
    assert!(
        !rows[0].code_hash.contains(&code),
        "the plaintext code must not be stored: {}",
        rows[0].code_hash
    );
    assert!(rows[0].consumed_at.is_none(), "a fresh code is live");
    assert_eq!(rows[0].attempts, 0, "a fresh code has spent no budget");

    app.teardown().await;
}

#[tokio::test]
async fn requesting_a_code_for_an_unknown_address_returns_202_and_delivers_nothing() {
    // The enumeration defence (technical-spec §9): the registered and unregistered answers are
    // byte-identical, so the response is asserted against the *same* literal the test above
    // pins, and the sink is asserted empty after the detached send has had time to land.
    let app = TestApp::new().await;
    let stranger = unique_email("request-unknown");

    let (status, body) = app.forgot(&stranger).await;

    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(
        body, "",
        "an unregistered address gets the registered address's answer, byte for byte"
    );
    assert_eq!(
        app.settled_message_count().await,
        0,
        "nothing may be delivered for an address that belongs to no account"
    );

    app.teardown().await;
}

#[tokio::test]
async fn requesting_a_code_for_a_soft_deleted_account_behaves_as_an_unknown_address() {
    // D16 does the work: the account lookup goes through the repository, whose filter is
    // unconditional, so a soft-deleted row is invisible to it and the service takes the "no such
    // account" branch — 202, no row, nothing sent.
    let app = TestApp::new().await;
    let account = app.account("request-deleted").await;
    app.soft_delete(account.user_id).await;

    let (status, body) = app.forgot(&account.email).await;

    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body, "", "identical to the unknown-address answer");
    assert_eq!(
        app.settled_message_count().await,
        0,
        "a soft-deleted account is not mailed"
    );
    assert!(
        app.codes_for(account.user_id).await.is_empty(),
        "and no code row is written for it"
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_malformed_address_returns_422_before_anything_is_looked_up_or_sent() {
    let app = TestApp::new().await;

    let (status, body) = app.forgot("not-an-email").await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(
        body,
        r#"{"error":{"code":"VALIDATION","message":"validation failed"}}"#
    );
    // The failing field name goes to the log and nowhere else, and the submitted address —
    // which is PII on this endpoint (technical-spec §10) — goes to neither.
    assert!(
        !body.contains("not-an-email"),
        "the rejected address must not be echoed back: {body}"
    );
    assert_eq!(
        app.settled_message_count().await,
        0,
        "a body that never validated cannot have caused a send"
    );

    app.teardown().await;
}

#[tokio::test]
async fn one_address_spelled_two_ways_is_one_account_and_one_recipient() {
    // D27 through the reset flow. The request is made in the spelling a person actually types —
    // shouted domain, padded with whitespace — and every consequence downstream must name the
    // canonical mailbox: the recipient the message goes to, and the account the code redeems
    // against when the reset is submitted in yet another spelling.
    let app = TestApp::new().await;
    let account = app.account("canonical").await;

    let (status, body) = app.forgot(&as_typed(&account.email)).await;

    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let code = app.latest_code(&account.email).await;
    let delivered = app.sent.captured_resets();
    assert_eq!(
        delivered.len(),
        1,
        "one address, one message: {delivered:?}"
    );
    assert_eq!(
        delivered[0].to, account.email,
        "the message is addressed to the canonical mailbox, not the spelling submitted"
    );

    let (status, body) = app
        .reset(&as_typed(&account.email), &code, REPLACEMENT_PASSWORD)
        .await;

    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "the code redeems against the same account whichever spelling names it: {body}"
    );

    app.teardown().await;
}

// === Reading the code ==========================================================

#[tokio::test]
async fn the_delivered_message_carries_the_configured_ttl_and_attempt_budget() {
    // What this tier can prove about the message: the *data* the service hands the sender comes
    // from configuration rather than from a literal — so an email that promises fifteen minutes
    // and a database row that expires in five cannot drift apart. The rendered wording (the
    // six-digit code appearing once, the "if you did not ask" line, no bare CR or LF in a
    // header) is asserted beside `build_password_reset_message`, which is `pub(crate)` and
    // unreachable from here.
    let mut settings = reset_settings();
    settings.auth.otp_ttl_secs = 600;
    settings.auth.otp_max_attempts = 4;
    let app = TestApp::with_settings(settings).await;
    let account = app.account("message-data").await;

    let (status, body) = app.forgot(&account.email).await;

    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let code = app.latest_code(&account.email).await;
    let delivered = app.sent.captured_resets();
    assert_eq!(
        delivered[0].ttl,
        StdDuration::from_secs(600),
        "the validity window quoted to the reader is `auth.otp_ttl_secs`"
    );
    assert_eq!(
        delivered[0].max_attempts, 4,
        "the attempt budget quoted to the reader is `auth.otp_max_attempts`"
    );

    // And the window the reader is promised is the window the row actually enforces, to within
    // the round trip that issued it.
    let rows = app.codes_for(account.user_id).await;
    let promised = Utc::now() + Duration::seconds(600);
    assert!(
        (rows[0].expires_at - promised).num_seconds().abs() <= 5,
        "the row expires when the message says it does: {} vs {promised}",
        rows[0].expires_at
    );
    assert_eq!(code.len(), 6);

    app.teardown().await;
}

// === Setting the new password ==================================================

#[tokio::test]
async fn the_correct_code_sets_the_new_password_and_the_old_one_stops_working() {
    let app = TestApp::new().await;
    let account = app.account("happy-path").await;
    app.forgot(&account.email).await;
    let code = app.latest_code(&account.email).await;

    let (status, body) = app.reset(&account.email, &code, REPLACEMENT_PASSWORD).await;

    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(
        body, "",
        "the 204 carries no body and no token pair (§14 decision 8)"
    );

    let (old, old_body) = app.login(&account.email, FIXTURE_PASSWORD).await;
    assert_eq!(
        old,
        StatusCode::UNAUTHORIZED,
        "the password that was replaced must stop working: {old_body}"
    );

    let (new, new_body) = app.login(&account.email, REPLACEMENT_PASSWORD).await;
    assert_eq!(
        new,
        StatusCode::OK,
        "and the one just set must sign in: {new_body}"
    );

    let rows = app.codes_for(account.user_id).await;
    assert!(
        rows[0].consumed_at.is_some(),
        "the redeemed code is consumed in the same transaction that wrote the password"
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_wrong_code_returns_401_invalid_otp() {
    let app = TestApp::new().await;
    let account = app.account("wrong-code").await;
    app.forgot(&account.email).await;
    let code = app.latest_code(&account.email).await;

    let (status, body) = app
        .reset(
            &account.email,
            &a_different_code(&code),
            REPLACEMENT_PASSWORD,
        )
        .await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body, INVALID_OTP_BODY);

    let (old, old_body) = app.login(&account.email, FIXTURE_PASSWORD).await;
    assert_eq!(
        old,
        StatusCode::OK,
        "a refused presentation changes no password: {old_body}"
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_code_for_an_unknown_address_returns_401_byte_identical_to_a_wrong_code() {
    // Two different causes, one answer (technical-spec §11): an address with no account and a
    // code that does not match are the same 401 with the same bytes, so a caller learns nothing
    // about which of the two happened. The stopwatch half of this criterion is the timing-parity
    // box's; this is the byte half.
    let app = TestApp::new().await;
    let account = app.account("unknown-vs-wrong").await;
    app.forgot(&account.email).await;
    let code = app.latest_code(&account.email).await;

    let (unknown_status, unknown_body) = app
        .reset(
            &unique_email("no-such-account"),
            &code,
            REPLACEMENT_PASSWORD,
        )
        .await;
    let (wrong_status, wrong_body) = app
        .reset(
            &account.email,
            &a_different_code(&code),
            REPLACEMENT_PASSWORD,
        )
        .await;

    assert_eq!(unknown_status, wrong_status);
    assert_eq!(
        unknown_body, wrong_body,
        "an unknown address and a wrong code answer identically"
    );
    assert_eq!(unknown_body, INVALID_OTP_BODY);

    app.teardown().await;
}

#[tokio::test]
async fn a_code_past_its_validity_window_returns_401_invalid_otp() {
    let app = TestApp::new().await;
    let account = app.account("expired-code").await;
    let code = "314159";
    app.insert_code(account.user_id, code, Utc::now() - Duration::seconds(1))
        .await;

    let (status, body) = app.reset(&account.email, code, REPLACEMENT_PASSWORD).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body, INVALID_OTP_BODY);

    let rows = app.codes_for(account.user_id).await;
    assert_eq!(
        rows[0].attempts, 0,
        "an expired row is not live, so the miss charges nothing against it"
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_code_already_used_returns_401_on_a_second_presentation() {
    let app = TestApp::new().await;
    let account = app.account("replayed-code").await;
    app.forgot(&account.email).await;
    let code = app.latest_code(&account.email).await;
    let (first, first_body) = app.reset(&account.email, &code, REPLACEMENT_PASSWORD).await;
    assert_eq!(first, StatusCode::NO_CONTENT, "{first_body}");

    let (status, body) = app
        .reset(&account.email, &code, "a-third-password-again")
        .await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body, INVALID_OTP_BODY);

    let (replaced, replaced_body) = app.login(&account.email, REPLACEMENT_PASSWORD).await;
    assert_eq!(
        replaced,
        StatusCode::OK,
        "the replayed presentation must not have set the password it carried: {replaced_body}"
    );

    app.teardown().await;
}

#[tokio::test]
async fn the_correct_code_is_refused_once_the_attempt_budget_is_spent() {
    // The budget **kills the code**; it does not merely refuse the attempt (§14 decision 4).
    // Cap at two so the first miss leaves the code alive and the second ends it, which also
    // shows the cap is what did it rather than the first wrong guess.
    let mut settings = reset_settings();
    settings.auth.otp_max_attempts = 2;
    let app = TestApp::with_settings(settings).await;
    let account = app.account("budget-spent").await;
    app.forgot(&account.email).await;
    let code = app.latest_code(&account.email).await;
    let wrong = a_different_code(&code);

    let (first, _) = app
        .reset(&account.email, &wrong, REPLACEMENT_PASSWORD)
        .await;
    let (second, _) = app
        .reset(&account.email, &wrong, REPLACEMENT_PASSWORD)
        .await;
    let (correct, correct_body) = app.reset(&account.email, &code, REPLACEMENT_PASSWORD).await;

    assert_eq!(first, StatusCode::UNAUTHORIZED);
    assert_eq!(second, StatusCode::UNAUTHORIZED);
    assert_eq!(
        correct,
        StatusCode::UNAUTHORIZED,
        "the correct code must be refused once the budget is spent: {correct_body}"
    );

    let rows = app.codes_for(account.user_id).await;
    assert_eq!(rows[0].attempts, 2, "both misses were charged");
    assert!(
        rows[0].consumed_at.is_some(),
        "reaching the cap consumes the row rather than leaving it live"
    );

    let (old, old_body) = app.login(&account.email, FIXTURE_PASSWORD).await;
    assert_eq!(
        old,
        StatusCode::OK,
        "and no password was changed along the way: {old_body}"
    );

    app.teardown().await;
}

#[tokio::test]
async fn exhausting_the_budget_is_indistinguishable_from_mistyping_once() {
    // Three responses that must be one response: the first mistype, the mistype that spends the
    // last of the budget, and the correct code refused afterwards. If any of them differed, the
    // 401 would be telling a guesser how close they were.
    let mut settings = reset_settings();
    settings.auth.otp_max_attempts = 2;
    let app = TestApp::with_settings(settings).await;
    let account = app.account("indistinguishable").await;
    app.forgot(&account.email).await;
    let code = app.latest_code(&account.email).await;
    let wrong = a_different_code(&code);

    let (_, mistyped) = app
        .reset(&account.email, &wrong, REPLACEMENT_PASSWORD)
        .await;
    let (_, exhausted) = app
        .reset(&account.email, &wrong, REPLACEMENT_PASSWORD)
        .await;
    let (_, after) = app.reset(&account.email, &code, REPLACEMENT_PASSWORD).await;

    assert_eq!(
        mistyped, exhausted,
        "spending the last attempt reads exactly like spending the first"
    );
    assert_eq!(
        exhausted, after,
        "and so does the correct code presented against a dead budget"
    );
    assert_eq!(mistyped, INVALID_OTP_BODY);

    app.teardown().await;
}

#[tokio::test]
async fn requesting_a_second_code_makes_the_first_one_stop_working() {
    let app = TestApp::new().await;
    let account = app.account("superseded").await;
    app.forgot(&account.email).await;
    let first = app.latest_code(&account.email).await;
    app.forgot(&account.email).await;
    let second = loop {
        let latest = app.latest_code(&account.email).await;
        if latest != first || app.sent.reset_len() >= 2 {
            break latest;
        }
        tokio::time::sleep(StdDuration::from_millis(10)).await;
    };

    let (stale, stale_body) = app
        .reset(&account.email, &first, REPLACEMENT_PASSWORD)
        .await;

    assert_eq!(
        stale,
        StatusCode::UNAUTHORIZED,
        "the superseded code must not redeem: {stale_body}"
    );
    assert_eq!(stale_body, INVALID_OTP_BODY);

    let (fresh, fresh_body) = app
        .reset(&account.email, &second, REPLACEMENT_PASSWORD)
        .await;
    assert_eq!(
        fresh,
        StatusCode::NO_CONTENT,
        "and the code that replaced it must: {fresh_body}"
    );

    app.teardown().await;
}

#[tokio::test]
async fn one_failed_attempt_spends_budget_across_every_outstanding_code() {
    // Holding several codes at once must not buy more guesses (§14 decision 4). Two genuinely
    // outstanding codes cannot be produced through the endpoint — issuing supersedes — so the
    // second is written directly, which is exactly the state a concurrent issue would leave.
    // The cap is one, so a single miss must kill *both*: if the charge touched only one row, the
    // untouched code would still redeem and this test would fail on its last assertion.
    let mut settings = reset_settings();
    settings.auth.otp_max_attempts = 1;
    let app = TestApp::with_settings(settings).await;
    let account = app.account("shared-budget").await;
    app.forgot(&account.email).await;
    let issued = app.latest_code(&account.email).await;
    let second = a_different_code(&issued);
    let wrong = a_different_code(&second);
    app.insert_code(
        account.user_id,
        &second,
        Utc::now() + Duration::seconds(900),
    )
    .await;

    let (miss, miss_body) = app
        .reset(&account.email, &wrong, REPLACEMENT_PASSWORD)
        .await;

    assert_eq!(miss, StatusCode::UNAUTHORIZED, "{miss_body}");

    let rows = app.codes_for(account.user_id).await;
    assert_eq!(rows.len(), 2, "both codes are outstanding for this account");
    for row in &rows {
        assert_eq!(
            row.attempts, 1,
            "one miss is charged against every live code, not just the newest"
        );
        assert!(
            row.consumed_at.is_some(),
            "and the charge that reaches the cap kills every one of them"
        );
    }

    let (first, first_body) = app
        .reset(&account.email, &issued, REPLACEMENT_PASSWORD)
        .await;
    let (other, other_body) = app
        .reset(&account.email, &second, REPLACEMENT_PASSWORD)
        .await;
    assert_eq!(
        first,
        StatusCode::UNAUTHORIZED,
        "the issued code is dead: {first_body}"
    );
    assert_eq!(
        other,
        StatusCode::UNAUTHORIZED,
        "and so is the one that was outstanding beside it: {other_body}"
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_new_password_below_the_minimum_is_rejected_before_the_code_is_examined() {
    // The boundary rule runs first, so a 422 costs no budget — otherwise a guesser could burn
    // somebody's code by submitting correct guesses with short passwords, and an honest person
    // who typed a weak password would find their code dead.
    let app = TestApp::new().await;
    let account = app.account("short-password").await;
    app.forgot(&account.email).await;
    let code = app.latest_code(&account.email).await;

    let (status, body) = app.reset(&account.email, &code, "short").await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(
        body,
        r#"{"error":{"code":"VALIDATION","message":"validation failed"}}"#
    );
    // Neither of the two credentials in the rejected body may come back out with it: the
    // failing field's *name* is logged for the operator, and the values reach nothing at all
    // (security §2 [HARD]).
    assert!(
        !body.contains("short") && !body.contains(code.as_str()),
        "the rejection must echo back neither the password nor the code: {body}"
    );

    let rows = app.codes_for(account.user_id).await;
    assert_eq!(rows[0].attempts, 0, "a 422 charges no attempt");
    assert!(rows[0].consumed_at.is_none(), "and leaves the code live");

    let (retry, retry_body) = app.reset(&account.email, &code, REPLACEMENT_PASSWORD).await;
    assert_eq!(
        retry,
        StatusCode::NO_CONTENT,
        "so the same code still redeems once a long enough password is given: {retry_body}"
    );

    app.teardown().await;
}

// === Ending open sessions ======================================================

#[tokio::test]
async fn a_refresh_token_issued_before_a_successful_reset_is_refused_afterwards() {
    // The whole point of a reset is that whoever was in the account is put out of it
    // (technical-spec §13): the revocation shares the transaction that writes the new password,
    // so a session that survived it would be a session the account owner cannot end.
    let app = TestApp::new().await;
    let account = app.account("revoked-session").await;
    let (before, before_body) = app.refresh(&account.refresh_token).await;
    assert_eq!(
        before,
        StatusCode::OK,
        "the token works before the reset: {before_body}"
    );
    // Refreshing rotates, so the token to test after the reset is the one that rotation issued.
    let rotated = text(&parse(&before_body), "refreshToken");
    app.forgot(&account.email).await;
    let code = app.latest_code(&account.email).await;
    let (reset, reset_body) = app.reset(&account.email, &code, REPLACEMENT_PASSWORD).await;
    assert_eq!(reset, StatusCode::NO_CONTENT, "{reset_body}");

    let (status, body) = app.refresh(&rotated).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        body,
        r#"{"error":{"code":"INVALID_REFRESH_TOKEN","message":"invalid refresh token"}}"#
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_failed_reset_leaves_outstanding_refresh_tokens_working() {
    // The mirror image, and the reason it is worth its own test: revoking on a *failed*
    // presentation would hand any stranger who knows an address a way to sign everyone out of it
    // by guessing wrong, with no credential at all.
    let app = TestApp::new().await;
    let account = app.account("kept-session").await;
    app.forgot(&account.email).await;
    let code = app.latest_code(&account.email).await;

    let (failed, failed_body) = app
        .reset(
            &account.email,
            &a_different_code(&code),
            REPLACEMENT_PASSWORD,
        )
        .await;

    assert_eq!(failed, StatusCode::UNAUTHORIZED, "{failed_body}");

    let (status, body) = app.refresh(&account.refresh_token).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a refused reset revokes nothing: {body}"
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_reset_refuses_the_access_token_issued_before_it() {
    // Criterion 8: the reset moves the account's session version on (D108), so the access
    // token issued before it is refused, and refused exactly as no token at all is.
    let app = TestApp::new().await;
    let account = app.account("retired-access-token").await;
    let (before, before_body) = app.me(Some(&account.access_token)).await;
    assert_eq!(
        before,
        StatusCode::OK,
        "the token works before the reset: {before_body}"
    );
    app.forgot(&account.email).await;
    let code = app.latest_code(&account.email).await;
    let (reset, reset_body) = app.reset(&account.email, &code, REPLACEMENT_PASSWORD).await;
    assert_eq!(reset, StatusCode::NO_CONTENT, "{reset_body}");

    let retired = app.me(Some(&account.access_token)).await;
    let absent = app.me(None).await;

    assert_eq!(retired.0, StatusCode::UNAUTHORIZED, "{}", retired.1);
    assert_eq!(
        retired, absent,
        "the retired token must answer byte for byte as a request with no token"
    );

    app.teardown().await;
}

#[tokio::test]
async fn after_a_reset_the_new_password_signs_in_and_its_refresh_token_rotates() {
    // Criterion 9: a pair issued after the reset carries the new version, on the access token
    // and on the refresh row alike.
    let app = TestApp::new().await;
    let account = app.account("fresh-session").await;
    app.forgot(&account.email).await;
    let code = app.latest_code(&account.email).await;
    let (reset, reset_body) = app.reset(&account.email, &code, REPLACEMENT_PASSWORD).await;
    assert_eq!(reset, StatusCode::NO_CONTENT, "{reset_body}");

    let (login, login_body) = app.login(&account.email, REPLACEMENT_PASSWORD).await;
    assert_eq!(login, StatusCode::OK, "the new password signs in");
    let pair: Value = serde_json::from_str(&login_body).expect("the sign-in answers JSON");

    let (profile, profile_body) = app.me(Some(&credential(&pair, "accessToken"))).await;
    assert_eq!(
        profile,
        StatusCode::OK,
        "the fresh access token is accepted: {profile_body}"
    );
    let (rotated, _) = app.refresh(&credential(&pair, "refreshToken")).await;
    assert_eq!(rotated, StatusCode::OK, "the fresh refresh token rotates");

    app.teardown().await;
}

#[tokio::test]
async fn a_rejected_reset_leaves_the_access_token_working() {
    // Criterion 10, the mirror of the two above: a wrong code moves no version, or a stranger
    // who knows an address could sign its owner out by guessing.
    let app = TestApp::new().await;
    let account = app.account("kept-access-token").await;
    app.forgot(&account.email).await;
    let code = app.latest_code(&account.email).await;

    let (failed, failed_body) = app
        .reset(
            &account.email,
            &a_different_code(&code),
            REPLACEMENT_PASSWORD,
        )
        .await;
    assert_eq!(
        (failed, failed_body.as_str()),
        (StatusCode::UNAUTHORIZED, INVALID_OTP_BODY)
    );

    let (status, body) = app.me(Some(&account.access_token)).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a refused reset retires no access token: {body}"
    );

    app.teardown().await;
}

// === Abuse =====================================================================

#[tokio::test]
async fn forgot_password_refuses_past_the_per_source_threshold() {
    let mut settings = reset_settings();
    settings.auth.rate_per_source_max_attempts = 2;
    let app = TestApp::with_settings(settings).await;
    let stranger = unique_email("source-limit-forgot");

    let (first, _) = app.forgot(&stranger).await;
    let (second, _) = app.forgot(&stranger).await;
    let (third, third_body) = app.forgot(&stranger).await;

    assert_eq!(first, StatusCode::ACCEPTED);
    assert_eq!(second, StatusCode::ACCEPTED);
    assert_eq!(
        third,
        StatusCode::TOO_MANY_REQUESTS,
        "the third request from one source exceeds a budget of two: {third_body}"
    );
    assert_eq!(third_body, RATE_LIMITED_BODY);

    app.teardown().await;
}

#[tokio::test]
async fn reset_password_refuses_past_the_per_source_threshold() {
    // Its own test rather than a second half of the one above: the two endpoints count under
    // different keys (`rl:src:forgot-password:` and `rl:src:reset-password:`), so one exhausted
    // budget says nothing about the other's.
    let mut settings = reset_settings();
    settings.auth.rate_per_source_max_attempts = 2;
    let app = TestApp::with_settings(settings).await;
    let stranger = unique_email("source-limit-reset");

    let (first, _) = app.reset(&stranger, "000000", REPLACEMENT_PASSWORD).await;
    let (second, _) = app.reset(&stranger, "000000", REPLACEMENT_PASSWORD).await;
    let (third, third_body) = app.reset(&stranger, "000000", REPLACEMENT_PASSWORD).await;

    assert_eq!(
        first,
        StatusCode::UNAUTHORIZED,
        "an admitted request is refused on its merits, not by the limiter"
    );
    assert_eq!(second, StatusCode::UNAUTHORIZED);
    assert_eq!(
        third,
        StatusCode::TOO_MANY_REQUESTS,
        "and the third is refused by the limiter: {third_body}"
    );
    assert_eq!(third_body, RATE_LIMITED_BODY);

    app.teardown().await;
}

#[tokio::test]
async fn the_codes_mailed_to_one_address_are_capped_independently_of_the_source_limit() {
    // `rl:mail:{email}` is a third key space, not a share of the source budget (D33): it caps
    // how many messages one mailbox receives, whoever asks. Two registered addresses are driven
    // from the *same* source with the source budget wide open, so the only thing that can refuse
    // the third request is the recipient dimension — and the second address proves the counter
    // is keyed per mailbox rather than per process.
    let mut settings = reset_settings();
    settings.auth.rate_per_recipient_max_attempts = 2;
    let app = TestApp::with_settings(settings).await;
    let account = app.account("mail-cap").await;
    let neighbour = app.account("mail-cap-neighbour").await;

    let (first, _) = app.forgot(&account.email).await;
    let (second, _) = app.forgot(&account.email).await;
    let (third, third_body) = app.forgot(&account.email).await;
    let (other, other_body) = app.forgot(&neighbour.email).await;

    assert_eq!(first, StatusCode::ACCEPTED);
    assert_eq!(second, StatusCode::ACCEPTED);
    assert_eq!(
        third,
        StatusCode::TOO_MANY_REQUESTS,
        "a third message to one mailbox exceeds a budget of two: {third_body}"
    );
    assert_eq!(third_body, RATE_LIMITED_BODY);
    assert_eq!(
        other,
        StatusCode::ACCEPTED,
        "another mailbox has its own budget, from the same source: {other_body}"
    );

    // The refused request must also have sent nothing: the check precedes the service.
    tokio::time::sleep(SETTLE).await;
    let to_capped = app
        .sent
        .captured_resets()
        .into_iter()
        .filter(|sent| sent.to == account.email)
        .count();
    assert_eq!(
        to_capped, 2,
        "the capped mailbox received exactly its budget"
    );

    app.teardown().await;
}

#[tokio::test]
async fn two_spellings_of_one_address_share_the_recipient_budget() {
    // The last third of the canonicalisation criterion: one address, one *rate-limit bucket*.
    // The key is `rl:mail:{email}` over the canonical value (D27), so a guesser cannot double
    // their mailbombing budget by shouting the domain.
    let mut settings = reset_settings();
    settings.auth.rate_per_recipient_max_attempts = 1;
    let app = TestApp::with_settings(settings).await;
    let account = app.account("one-bucket").await;

    let (first, _) = app.forgot(&as_typed(&account.email)).await;
    let (second, second_body) = app.forgot(&account.email).await;

    assert_eq!(first, StatusCode::ACCEPTED);
    assert_eq!(
        second,
        StatusCode::TOO_MANY_REQUESTS,
        "the canonical spelling counts against the budget the shouted one spent: {second_body}"
    );

    app.teardown().await;
}

#[tokio::test]
async fn spraying_reset_password_does_not_spend_the_accounts_sign_in_allowance() {
    // D33, and the criterion §12 says is the easy one to forget. `reset-password` deliberately
    // charges **no** account dimension: if it did, a stranger who merely knows an address could
    // spray wrong codes at it and lock its owner out of the front door with no credential at
    // all. The only way to show that is a successful sign-in landing *while* the spray is in
    // flight, so the spray runs in its own task and the sign-in waits until more wrong codes
    // have landed than the sign-in budget would have tolerated.
    let mut settings = reset_settings();
    settings.auth.rate_per_account_max_attempts = 3;
    let app = TestApp::with_settings(settings).await;
    let account = app.account("spray").await;

    let sprayed = Arc::new(AtomicUsize::new(0));
    let spray = {
        let router = app.router.clone();
        let email = account.email.clone();
        let source = app.source;
        let counter = Arc::clone(&sprayed);
        tokio::spawn(async move {
            for _ in 0..12 {
                let body = json!({
                    "email": email,
                    "code": "000000",
                    "newPassword": REPLACEMENT_PASSWORD,
                })
                .to_string();
                let (status, _) = call(&router, "/api/auth/reset-password", body, source).await;
                assert_eq!(
                    status,
                    StatusCode::UNAUTHORIZED,
                    "every sprayed guess is refused on its merits, never by a limiter"
                );
                counter.fetch_add(1, Ordering::SeqCst);
            }
        })
    };

    // Four is one more than the sign-in budget: if the spray were charging `rl:acct:`, the
    // allowance would already be gone by the time this returns.
    while sprayed.load(Ordering::SeqCst) < 4 {
        tokio::time::sleep(StdDuration::from_millis(5)).await;
    }
    let (during, during_body) = app.login(&account.email, FIXTURE_PASSWORD).await;

    spray.await.expect("the spray task finishes");
    let (after, after_body) = app.login(&account.email, FIXTURE_PASSWORD).await;

    assert_eq!(
        during,
        StatusCode::OK,
        "the owner signs in while their address is being sprayed: {during_body}"
    );
    assert_eq!(
        after,
        StatusCode::OK,
        "and again once the spray has run its course: {after_body}"
    );
    assert_eq!(sprayed.load(Ordering::SeqCst), 12);

    app.teardown().await;
}

#[tokio::test]
async fn both_endpoints_refuse_when_the_counter_store_cannot_be_reached() {
    // Fail closed (D22, security §9): with no counter there is no way to know whether a
    // threshold has been passed, and admitting the request would make "unplug Redis" the way
    // around every limit in the system.
    //
    // The address deliberately belongs to no account, and here it *cannot*: with the store
    // unreachable the limiter refuses **registration** too, so no fixture account can be built
    // through the router — which is the same property under test, seen from another endpoint.
    // It changes nothing about the assertion, because both handlers check the source dimension
    // before they look anything up.
    let app = TestApp::with_cache(dead_cache().await).await;
    let stranger = unique_email("dead-store");

    let (forgot, forgot_body) = app.forgot(&stranger).await;
    let (reset, reset_body) = app.reset(&stranger, "000000", REPLACEMENT_PASSWORD).await;

    assert_eq!(
        forgot,
        StatusCode::TOO_MANY_REQUESTS,
        "forgot-password refuses rather than admits: {forgot_body}"
    );
    assert_eq!(forgot_body, RATE_LIMITED_BODY);
    assert_eq!(
        reset,
        StatusCode::TOO_MANY_REQUESTS,
        "and so does reset-password: {reset_body}"
    );
    assert_eq!(reset_body, RATE_LIMITED_BODY);
    assert_eq!(
        app.settled_message_count().await,
        0,
        "a refused request reaches no service and sends nothing"
    );

    app.teardown().await;
}

// === Delivery posture ==========================================================

#[tokio::test]
async fn a_refused_relay_changes_neither_response_nor_the_issued_code() {
    // The send is detached and its failure is logged, never returned (§9, D31, §14 decision 10:
    // no retry, no outbox). So a relay that refuses must be invisible from the outside — the
    // registered and unregistered answers stay byte-identical to each other *and* to the ones
    // the healthy-relay tests above pin — and the code, which committed before the send was ever
    // attempted, must still redeem.
    let sender = RefusingEmailSender::default();
    let app = TestApp::with_sender(Arc::new(sender.clone())).await;
    let account = app.account("refused-relay").await;
    let stranger = unique_email("refused-relay-unknown");

    let (registered, registered_body) = app.forgot(&account.email).await;
    let (unregistered, unregistered_body) = app.forgot(&stranger).await;

    assert_eq!(registered, StatusCode::ACCEPTED);
    assert_eq!(unregistered, StatusCode::ACCEPTED);
    assert_eq!(
        registered_body, unregistered_body,
        "a refused relay leaves both paths answering identically"
    );
    assert_eq!(registered_body, "", "and answering with no body at all");

    // The message reached the transport, which then refused it: the row behind it is committed
    // regardless, which is what "detached" has to mean to be worth anything.
    let deadline = std::time::Instant::now() + CODE_TIMEOUT;
    let code = loop {
        if let Some(code) = sender.0.latest_reset_code_for(&account.email) {
            break code;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the refusing relay was never handed a message"
        );
        tokio::time::sleep(StdDuration::from_millis(10)).await;
    };

    let (status, body) = app.reset(&account.email, &code, REPLACEMENT_PASSWORD).await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "the code committed before the send was attempted, so it still redeems: {body}"
    );

    app.teardown().await;
}

#[tokio::test]
async fn forgot_password_escalates_nothing_for_a_registered_address() {
    // The registered branch of the escalating backoff's `forgot-password` exclusion
    // (spec 2026-07-26-escalating-auth-backoff, technical-spec §7). Its unregistered twin is in
    // `tests/rate_limit.rs`, where every address is unknown; this half needs an account that
    // exists, and the pair is the whole claim — §9's indistinguishability would be broken by an
    // escalation that fired on only one of the two branches, however identical the 202s looked.
    //
    // The reason to pin it at all is that `forgot-password` is the one endpoint where asking
    // about somebody else's address is the *normal* use. If asking escalated the recipient,
    // anyone could lock anyone out of signing in by requesting codes they never read.
    let mut settings = reset_settings();
    settings.auth.backoff_source_failure_threshold = 2;
    settings.auth.backoff_account_failure_threshold = 2;
    settings.auth.backoff_base_secs = 60;
    let app = TestApp::with_settings(settings).await;
    let account = app.account("forgot-registered").await;

    for asked in 1..=5 {
        let (status, body) = app.forgot(&account.email).await;
        assert_eq!(
            status,
            StatusCode::ACCEPTED,
            "request {asked} for a registered address: {body}"
        );
    }

    let (signing_in, body) = app.login(&account.email, FIXTURE_PASSWORD).await;

    assert_eq!(
        signing_in,
        StatusCode::OK,
        "asking for a code five times must leave the account able to sign in — a 429 here means \
         a stranger can lock out any address they can name: {body}"
    );

    app.teardown().await;
}
