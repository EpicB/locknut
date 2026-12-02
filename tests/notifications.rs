//! The **password-changed notice** end to end, against the assembled router and a real
//! database (spec 2026-08-02-outbound-notifications, criteria 1, 2, 3, 6, 7, 13, 14;
//! technical-spec §4, §13, §15, §19 — and spec 2026-09-21-background-task-runner's criteria 2
//! and 17, §4, §14, §16, §17, which are named as that spec's wherever they appear).
//!
//! The sibling of `tests/password_reset.rs` and built on the same harness: every test drives
//! `startup::build`'s router through `oneshot` — the real guard, the real DTO validation, the real
//! services, the real Argon2, a real Postgres and a real Redis. Nothing is mocked **except the
//! relay**, which is the one seam that would otherwise leave the machine.
//!
//! Where that file asks what the *reset* does, this one asks what the **second message** does:
//! that a successful reset queues exactly one notice, that delivering it sends exactly one
//! message to the account's own address, that no failing reset queues any, and that nothing
//! about the relay reaches the client.
//!
//! ## Isolation is by schema, not by transaction
//!
//! For the three reasons `tests/auth.rs` states in full (D26) — `AppState.db` is a
//! [`RepositoryFactory`] over a pooled connection, the router is driven concurrently, and the
//! reset service opens its own transaction (D17), so an inner `COMMIT` on a connection already
//! inside a test transaction would commit the outer one. Each test gets a **private Postgres
//! schema** with this file's own prefix, the real [`Migrator`] applied inside it, and
//! `DROP SCHEMA … CASCADE` at the end, plus a sweep of same-prefix debris a panicking test left
//! behind. Nothing lands in `public`, which `tests/migrations.rs` requires to stay unmigrated.
//!
//! **No SMTP server is required, by construction.** [`common::app_state_with_sender`] builds no
//! `MailTransport` at all: the only sender in the assembled state is the one passed in, and
//! this file passes the capturing sink, [`RefusingNoticeSender`] or [`GatedNoticeSender`], none
//! of which opens a socket. There is no `#[ignore]` anywhere in this file and no condition
//! under which a test here is skipped.
//!
//! ## The send is not detached any more; it is a row and an explicit pass
//!
//! It used to be. `AuthService::spawn_password_changed_email` was a `tokio::spawn` never
//! awaited (D31, §15), so every assertion here either polled for the send or slept out a
//! settling window first — an empty capture and a capture that is merely *not yet* full are the
//! same value, and only one of them was the criterion.
//!
//! The reset now **queues** the notice inside its own transaction and sends nothing; the
//! delivery is `src/utilities/workflows/worker.rs`'s (spec 2026-09-21-background-task-runner §4, §16, which
//! supersedes D31 and D55 for this one message). Router-tier tests run no `main`, so **no
//! worker runs unless a test builds one** — which is why the shape below is: the capture is
//! empty after the request, the queue holds one row, and one explicit [`TestApp::deliver`] pass
//! sends exactly one message. Nothing polls and nothing sleeps, because nothing is in flight:
//! `wait_for_notices` and `assert_notice_count` are gone with the spawn they existed for.
//!
//! [`GatedNoticeSender`] stays, for a stronger question than the one it used to answer. It used
//! to prove the response did not *wait* for the send; it now proves the response never *enters*
//! it — a gate that would park any caller, and no caller ever arrives.
//!
//! ## One `LogCapture` for the whole binary, installed before the first request
//!
//! Criteria 13 and 14 — no log line at any level carries a recipient address, a phone number, a
//! reset code or a rendered message body — need a subscriber, and `tracing` caches per-callsite
//! interest against the *global* dispatcher: a callsite first reached with no subscriber
//! installed caches "never enabled", and one added afterwards never sees it
//! (`tests/access_log.rs` gets a whole binary to itself over exactly this). So the install is not
//! in the log tests. It is behind a [`OnceLock`] called from [`TestApp::with`] and from the two
//! constructors that can emit without a router ([`RelayRefusingNoticeSender::new`] and
//! [`a_refused_sms_send`]), which puts it ahead of the first log event in this binary whatever
//! order the harness runs the tests in.
//!
//! The consequence is that the buffer holds *every* test's output, which makes the absence
//! assertions stronger rather than weaker: each sentinel is a value no other test in this file
//! uses, so "it appears in no line" is a statement about the whole binary.
//!
//! The same buffer is why the last section's correlation assertions (spec
//! 2026-09-23-correlation-ids-and-error-metrics, criteria 11, 12 and 13) key on a response's
//! `x-request-id`: it is the one value in the buffer that only that request's lines carry. One of
//! them also holds a second, **dead** cache handle for the realtime fanout alone, beside the live
//! one every limiter here reads — it adds no service to this binary's requirements.
//!
//! ## What this file deliberately does not cover
//!
//! - **The message's wording and its contents** (criteria 4 and 5). `build_password_changed_message`
//!   is `pub(crate)` and `render_password_changed_body` is private, so no integration binary can
//!   render the body, and the capture records only the recipient. Both live beside the renderer
//!   in `src/infrastructure/notifications/email/password_changed.rs` — criterion 5's byte-exact `insta` pin is
//!   `the_body_is_pinned_byte_exact_and_states_the_sign_out` there, which is the tier
//!   technical-spec §19 lists it under. The log tests below still *render* both bodies, through
//!   a real [`MailTransport`] and a real [`SmsClient`]; what they cannot do is read the rendered
//!   text back, which is why their body sentinels are copied fragments — see
//!   [`EMAIL_BODY_FRAGMENT`].
//! - **`forgot-password`'s byte-identity and timing parity** (criterion 3's second half), which
//!   `tests/password_reset_disclosure.rs` owns: `an_accepted_reset_request_answers_202_with_no_body`
//!   pins the wire shape and `forgot_password_answers_a_registered_and_an_unregistered_address_in_the_same_time`
//!   the stopwatch. The criterion itself says this slice adds nothing on that branch; what it
//!   *can* newly get wrong is sending a notice there, which is the one thing
//!   [`neither_branch_of_forgot_password_sends_a_notice`] asserts.
//! - **The SMS channel's request shape, its statuses and its timeout** (criteria 18–21), which
//!   `tests/sms.rs` owns against `wiremock` and which need no database. The one SMS send below
//!   is not a second copy of that tier: it exists because criterion 13's subject is the *union*
//!   of three drives, so the phone number and the SMS body have to enter **this** binary's
//!   buffer or the sentinels asserted absent from it were never present to leak.
//! - **The reset itself.** Its status codes, its rows, its budgets and its limits are
//!   `tests/password_reset.rs`'s; they appear here only as the setup that gets a notice sent.
//!
//! [`RepositoryFactory`]: rust_backend::infrastructure::persistence::RepositoryFactory
//! [`OnceLock`]: std::sync::OnceLock
//! [`MailTransport`]: rust_backend::infrastructure::notifications::MailTransport
//! [`SmsClient`]: rust_backend::infrastructure::notifications::SmsClient

mod common;

use common::captured_logs;
use common::notice_senders::{GatedNoticeSender, RefusingNoticeSender, RelayRefusingNoticeSender};
use std::error::Error as StdError;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration as StdDuration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt;
use rust_backend::core::PhoneNumber;
use rust_backend::core::entities::{outbox_message, password_reset_code, user};
use rust_backend::core::enums::OutboxKind;
use rust_backend::core::extensions::reset_code;
use rust_backend::core::notifications::email::IEmailSender;
use rust_backend::core::notifications::sms::ISmsSender;
use rust_backend::core::settings::config::{RedisSettings, Settings, SmsSettings};
use rust_backend::core::settings::error::AppError;
use rust_backend::core::settings::session::SessionContext;
use rust_backend::core::utilities::realtime::IRealtimePush;
use rust_backend::infrastructure::notifications::SmsClient;
use rust_backend::infrastructure::persistence::Q;
use rust_backend::migrations::Migrator;
use rust_backend::services::general::auth::AuthService;
use rust_backend::utilities::realtime::RedisFanout;
use rust_backend::utilities::redis::RedisHandle;
use rust_backend::utilities::workflows::worker::{Delivery, SweepReport, Worker};
use rust_backend::web::startup::{self, AppState};
use sea_orm::ActiveValue::Set;
use sea_orm::{
    ColumnTrait, ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection,
    Statement,
};
use sea_orm_migration::MigratorTrait;
use serde_json::json;
use tower::ServiceExt;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

// === Harness ===================================================================

/// The name every per-test schema starts with — this file's own, distinct from
/// `tests/password_reset.rs`'s and `tests/password_reset_disclosure.rs`'s, so no suite's sweep
/// can ever collect another's live schemas. Also the sweep's `LIKE` pattern, so it must not
/// collide with anything a human would create.
const SCHEMA_PREFIX: &str = "test_notify_";

/// How old a leftover schema must be before the sweep drops it. Comfortably longer than a whole
/// `cargo test` run, so a concurrently running suite's live schemas are never taken out from
/// under it, and short enough that the next run cleans up after a crashed one.
const STALE_SCHEMA_SECS: u64 = 600;

/// The password every fixture account is registered with, and the "old password" a successful
/// reset stops working. Clears the DTO's 8-character floor.
const FIXTURE_PASSWORD: &str = "correct-horse-battery-staple";

/// The replacement every successful reset sets. Distinct from [`FIXTURE_PASSWORD`] in a way no
/// substring match could confuse.
const REPLACEMENT_PASSWORD: &str = "a-brand-new-passphrase-entirely";

/// The queue's table, named once. [`TestApp::hide_the_queue_table`] renames it away and back,
/// which is how criterion 2 (background-task-runner) makes the reset's fourth write fail.
const QUEUE_TABLE: &str = "outbox_messages";

/// Where it goes while it is hidden. Not a name any migration in this repository produces, so a
/// test interrupted between the two renames leaves debris that is recognisable as debris — and
/// in a schema `drop_stale_schemas` collects anyway.
const QUEUE_TABLE_HIDDEN: &str = "outbox_messages_taken_away_by_a_test";

/// The response-time floor this suite runs under, in milliseconds — the same choice
/// `tests/password_reset.rs` makes and for the same reason: low enough that the responses this
/// file drives cost a fraction of a second, non-zero so `hold_until`'s sleep stays on the path.
/// The floor's own subject is the disclosure suite's, which runs at the production default.
const FLOOR_MS: u32 = 25;

/// The attempt budget the "budget already spent" cause is driven at. Two, so the first miss
/// leaves the code alive and the second ends it — the same cap
/// `the_correct_code_is_refused_once_the_attempt_budget_is_spent` uses, so both files exercise
/// the cause the same way.
const ATTEMPT_BUDGET: u32 = 2;

/// How long a positive assertion waits for a detached send to land before giving up.
///
/// Two sends in this file are still detached and still need it: the **reset code**, which
/// `forgot-password` spawns (D31, untouched by this slice), and the log lines the two log
/// drives wait for. The password-changed notice is not among them any more — it is a row and
/// an explicit [`TestApp::deliver`] pass — which is why the settling window its count
/// assertions used to sleep is gone rather than shortened.
const POLL_TIMEOUT: StdDuration = StdDuration::from_secs(5);

/// The outer bound on a request whose notice send is parked at [`GatedNoticeSender`]'s gate.
///
/// Above `request_timeout_secs` (5 in [`common::mock_settings`]) on purpose: if the response
/// ever did wait for the send, the timeout layer would answer 504 first and the failure would
/// read as a wrong status rather than as a hung test. This is only the backstop that keeps a
/// regression from wedging the suite.
const RESPONSE_BUDGET: StdDuration = StdDuration::from_secs(10);

/// A rate-limit budget no test in this file can reach, for the dimensions no test here is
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
/// address would spend each other's budget.
fn unique_email(label: &str) -> String {
    format!("notify-{label}-{}@example.com", nonce())
}

/// The same address as a person might actually type it: the domain shouted and the whole thing
/// padded with the whitespace a paste leaves behind. It is the *same* address (D27), which is
/// what makes it usable as a probe — see
/// [`a_successful_reset_sends_one_notice_to_the_address_on_the_account_row`].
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
/// A wrong guess cannot be a hard-coded literal: the generator draws uniformly over all 10⁶
/// values, so any fixed string collides with the real code once in a million runs — a flake
/// that would look like a genuine failure and reproduce for nobody. Adding one modulo the
/// keyspace is distinct by construction, and re-pads so the result still clears the DTO's
/// six-digit rule.
fn a_different_code(code: &str) -> String {
    let value: u32 = code.parse().expect("a six-digit code parses as a number");

    format!("{:06}", (value + 1) % 1_000_000)
}

/// Settings for this binary: the shared inert defaults, with every rate-limit dimension lifted
/// out of the way, the KDF at a test cost, and the response-time floor lowered.
///
/// Nothing here is *about* a limit — a 429 is a refusal that never reaches the reset at all,
/// and a test whose notice assertion held because the request was rate-limited would be
/// passing for the wrong reason. The escalating backoff is lifted with them because
/// [`no_failing_cause_of_a_reset_sends_a_notice`] drives seven deliberate failures from one
/// source, close enough to the production threshold of ten that a future cause added to that
/// test would cross it.
fn notify_settings() -> Settings {
    let mut settings = common::mock_settings();

    settings.auth.rate_per_account_max_attempts = UNREACHABLE_BUDGET;
    settings.auth.rate_per_account_window_secs = 60;
    settings.auth.rate_per_source_max_attempts = UNREACHABLE_BUDGET;
    settings.auth.rate_per_source_window_secs = 60;
    settings.auth.rate_per_recipient_max_attempts = UNREACHABLE_BUDGET;
    settings.auth.rate_per_recipient_window_secs = 60;
    settings.auth.backoff_source_failure_threshold = UNREACHABLE_BUDGET;

    // Below the production cost, above the floor `tests/rate_limit.rs` uses: every registration
    // and every completed reset spends an Argon2 hash, and production parameters would add
    // minutes across this file for no coverage.
    settings.auth.argon2_memory_kib = 8_192;
    settings.auth.argon2_iterations = 2;

    settings.auth.password_reset_min_duration_ms = FLOOR_MS;

    settings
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
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_notify\_%'",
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
/// a test can read the account row back, and the sink both messages land in.
struct TestApp {
    state: AppState,
    router: Router,
    conn: DatabaseConnection,
    schema: String,
    source: SocketAddr,
    sent: common::CapturingEmailSender,
    /// The very `Arc` the router's `AuthService` was assembled with, kept so
    /// [`Self::deliver`] can build a worker over the **same** sink rather than a second one.
    /// That is what `main` does on the serve path — it clones this handle before the service
    /// moves it — so a test that built its own would be testing a wiring nobody ships.
    sender: Arc<dyn IEmailSender>,
}

impl TestApp {
    /// A migrated private schema and the assembled router over it, at [`notify_settings`] and a
    /// live Redis.
    async fn new() -> Self {
        Self::with(notify_settings(), None).await
    }

    /// The same, at caller-chosen settings — for the test that spends an attempt budget.
    async fn with_settings(settings: Settings) -> Self {
        Self::with(settings, None).await
    }

    /// The same, over a caller-supplied sender — for the refused-send and blocked-send
    /// criteria. [`Self::sent`] stays empty in that case: a test that brings its own sink reads
    /// from it directly.
    async fn with_sender(sender: Arc<dyn IEmailSender>) -> Self {
        Self::with(notify_settings(), Some(sender)).await
    }

    /// Both at once — for the two log drives whose *settings* are half the fixture: the
    /// dead-letter needs a budget small enough to spend in two passes, and the timeout needs a
    /// deadline short enough to wait out (§14's table, criterion 17).
    async fn with_sender_and_settings(sender: Arc<dyn IEmailSender>, settings: Settings) -> Self {
        Self::with(settings, Some(sender)).await
    }

    /// The one constructor the three above funnel into.
    ///
    /// One connection serves as both the admin connection and the application pool: `SET
    /// search_path` to a schema that does not exist yet is legal in Postgres, so the pool can be
    /// opened before the `CREATE SCHEMA` its own connection then runs.
    async fn with(settings: Settings, sender: Option<Arc<dyn IEmailSender>>) -> Self {
        // Before anything in this binary can emit, and deliberately not inside the log tests
        // themselves — see [`captured_logs`] and the module docs on callsite caching.
        let _ = captured_logs();

        let schema = unique_schema();

        let mut options = ConnectOptions::new(common::test_database_url());
        options
            .set_schema_search_path(schema.clone())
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

        let sent = common::CapturingEmailSender::new();
        let sender = sender.unwrap_or_else(|| Arc::new(sent.clone()));
        let cache = common::test_cache().await;

        let state =
            common::app_state_with_sender(settings, conn.clone(), cache, Arc::clone(&sender)).await;
        let router = startup::build(state.clone()).expect("router builds");

        Self {
            state,
            router,
            conn,
            schema,
            source: unique_source(),
            sent,
            sender,
        }
    }

    /// **One explicit delivery pass** over this app's queue, judged against the present.
    ///
    /// A real [`Worker`] over this app's own pool, this app's own sender and this app's own
    /// settings — the production struct, not a stand-in (§7.1). It is built per call rather
    /// than held, because a worker owns nothing between passes: a `RepositoryFactory`, an
    /// `Arc` and an `Arc`.
    ///
    /// `Utc::now()` rather than a fixture instant because this tier's rows are written by real
    /// requests and are therefore due *now*; every test whose subject is the schedule itself
    /// moves `now` instead, and lives in `tests/worker.rs`.
    ///
    /// **Nothing here runs a loop.** A router-tier test runs no `main` (§16), so the only
    /// deliveries in this file are the ones a test asks for by name — which is what makes "the
    /// capture is empty after the request" a statement about the request rather than about the
    /// scheduler not having got round to it yet.
    async fn deliver(&self) -> Delivery {
        self.deliver_at(Utc::now()).await
    }

    /// The same pass, judged against a **stated** instant.
    ///
    /// The one thing [`Self::deliver`] cannot reach: a second attempt on a row the first one
    /// rescheduled is not due until `now + retry_delay(…)`, so the dead-letter drive in the log
    /// section stands an hour on rather than waiting one (§17: no test sleeps to let time
    /// pass). Every other caller wants the present and says so by calling `deliver`.
    async fn deliver_at(&self, now: DateTime<Utc>) -> Delivery {
        self.worker()
            .deliver_next(now)
            .await
            .expect("the delivery pass runs")
    }

    /// **One sweep pass** over this app's schema, judged against a stated instant.
    ///
    /// Here for one reason: criterion 17 names a sweep among the six situations its sentinels
    /// have to survive, and the sweep's own lines — the undeliverable WARN and the deleted-row
    /// INFO — are written by the same component that holds an address one function away. What a
    /// sweep *deletes* is `tests/worker.rs`'s subject and is not asserted here.
    async fn sweep_at(&self, now: DateTime<Utc>) -> SweepReport {
        self.worker().sweep(now).await.expect("the sweep pass runs")
    }

    /// The real [`Worker`] every pass above runs through — built per call, because a worker owns
    /// nothing between passes: a `RepositoryFactory`, an `Arc` and an `Arc`.
    fn worker(&self) -> Worker {
        Worker::new(
            self.state.db.clone(),
            Arc::clone(&self.sender),
            Arc::clone(&self.state.settings),
        )
    }

    /// Every row in this app's queue, oldest first, settled or not.
    ///
    /// Through the repository, like every other read in this file, so D16's filter is the
    /// repository's business (CLAUDE rule 5) — though this entity has no soft-delete pair to
    /// filter on, deliberately: a delivered or buried notice is a state an operator has to be
    /// able to see (§3).
    async fn queued(&self) -> Vec<outbox_message::Model> {
        self.state
            .db
            .repository::<outbox_message::Entity>(&SessionContext::anonymous())
            .get_list(
                Q::<outbox_message::Entity>::new()
                    .order_asc(outbox_message::Column::OutboxMessageId),
            )
            .await
            .expect("the queue read succeeds")
    }

    /// Every reset code ever written for `user_id`, consumed or not, oldest first.
    ///
    /// The row rather than the endpoint, because criterion 2's third consequence is about a
    /// column: a code the rolled-back transaction did *not* consume has `consumed_at` null and
    /// `attempts` still zero. What that column is worth is asserted separately, by redeeming the
    /// same code for real — see
    /// [`the_code_a_rolled_back_reset_left_behind_is_still_redeemable`].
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
            .expect("the code read succeeds")
    }

    /// Renames the queue's table out from under the reset, so its fourth write cannot land.
    ///
    /// **The private schema is this test's own to break** (§17, extending D26) — this is the
    /// sanctioned way to reach criterion 2, which is otherwise unreachable from outside: every
    /// other participant in that transaction is a table the reset needs to get as far as the
    /// enqueue at all.
    ///
    /// A rename rather than a `DROP` because it is **reversible**: criterion 2 says the code is
    /// still *redeemable*, and the only way to show that is to redeem it, which needs the table
    /// back. Everything else about the schema — the foreign key, the index, the identity
    /// sequence, the rows — is untouched and comes back with the name.
    ///
    /// It cannot fail silently in the direction that would matter. Postgres binds a *prepared*
    /// statement to a relation's OID rather than its name, so a connection that had already
    /// prepared this insert would keep working across the rename — and a test whose arrangement
    /// did not break the enqueue would get a 204 where it asserts a 500. The mechanism is
    /// checked by the assertion it exists to set up.
    async fn hide_the_queue_table(&self) {
        self.conn
            .execute_unprepared(&format!(
                r#"ALTER TABLE "{QUEUE_TABLE}" RENAME TO "{QUEUE_TABLE_HIDDEN}""#
            ))
            .await
            .expect("the test's own schema gives up its queue table");
    }

    /// Puts it back under its own name, exactly as it was.
    async fn restore_the_queue_table(&self) {
        self.conn
            .execute_unprepared(&format!(
                r#"ALTER TABLE "{QUEUE_TABLE_HIDDEN}" RENAME TO "{QUEUE_TABLE}""#
            ))
            .await
            .expect("the test's own schema takes its queue table back");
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
        let (status, body, _) = self.send_for_id(path, body).await;

        (status, body)
    }

    /// The same, keeping the response's `x-request-id` — the value every line under the
    /// request's span renders as `request_id=` (correlation-ids technical-spec §5).
    async fn send_for_id(&self, path: &str, body: String) -> (StatusCode, String, Option<String>) {
        call(&self.router, path, body, self.source).await
    }

    /// `POST /api/auth/forgot-password`.
    async fn forgot(&self, email: &str) -> (StatusCode, String) {
        let (status, body, _) = self.forgot_for_id(email).await;

        (status, body)
    }

    /// `POST /api/auth/forgot-password`, keeping the response's `x-request-id`.
    async fn forgot_for_id(&self, email: &str) -> (StatusCode, String, Option<String>) {
        self.send_for_id(
            "/api/auth/forgot-password",
            json!({ "email": email }).to_string(),
        )
        .await
    }

    /// `POST /api/auth/reset-password`.
    async fn reset(&self, email: &str, code: &str, new_password: &str) -> (StatusCode, String) {
        let (status, body, _) = self.reset_for_id(email, code, new_password).await;

        (status, body)
    }

    /// `POST /api/auth/reset-password`, keeping the response's `x-request-id`.
    async fn reset_for_id(
        &self,
        email: &str,
        code: &str,
        new_password: &str,
    ) -> (StatusCode, String, Option<String>) {
        self.send_for_id(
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

    /// `POST /api/auth/refresh`, presenting one opaque refresh token.
    async fn refresh(&self, refresh_token: &str) -> (StatusCode, String) {
        self.send(
            "/api/auth/refresh",
            json!({ "refreshToken": refresh_token }).to_string(),
        )
        .await
    }

    /// Signs in and keeps the refresh token — **a live session, held across a later request**.
    ///
    /// Criterion 2's fourth consequence needs one: a successful reset revokes every live refresh
    /// token for the account (§13 of the reset's own spec), so a token minted before a reset and
    /// still redeemable after it is the observable statement that the revocation rolled back
    /// with everything else.
    async fn sign_in_for_a_session(&self, email: &str, password: &str) -> String {
        let (status, body) = self.login(email, password).await;
        assert_eq!(status, StatusCode::OK, "the fixture sign-in must succeed");

        serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|json| json["refreshToken"].as_str().map(str::to_owned))
            .expect("a successful sign-in answers with a refresh token")
    }

    /// A registered account: the fixture every test here starts from.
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

        let row = self
            .user(&email)
            .await
            .expect("the registered account is readable");

        Account {
            user_id: row.user_id,
            email,
        }
    }

    /// The live account with this email, through the repository — so D16's soft-delete filter
    /// applies (CLAUDE rule 5).
    async fn user(&self, email: &str) -> Option<user::Model> {
        self.state
            .db
            .repository::<user::Entity>(&SessionContext::anonymous())
            .get_single(Q::<user::Entity>::new().filter(user::Column::Email.eq(email)))
            .await
            .expect("the account lookup succeeds")
    }

    /// Writes a reset-code row for `user_id` with a chosen plaintext and expiry.
    ///
    /// The "expired code" cause needs a row the endpoint cannot produce: waiting out
    /// `otp_ttl_secs` is not a test, and the entity is not `Updatable`, so there is no in-band
    /// way to age one. The row is written through the same `Repository::add` the service uses,
    /// so its shape is the shape production writes; only `expires_at` is the test's choice.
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

    /// The code most recently mailed to `email`, through this app's own sink.
    async fn latest_code(&self, email: &str) -> String {
        wait_for_code(&self.sent, email).await
    }
}

/// A registered fixture account.
struct Account {
    user_id: i64,
    email: String,
}

/// One JSON POST through `router`, with `ConnectInfo` installed by hand — answered with the
/// status, the body, and the response's `x-request-id` if it carries a textual one.
///
/// The server path installs it with `into_make_service_with_connect_info` (`main.rs`), which
/// `oneshot` does not run; the extractor reads it out of the request extensions either way.
///
/// The id is an `Option` so only the tests that read it assert it is there; its presence on
/// every response is `src/web/startup.rs`'s in-crate test (correlation-ids criterion 1).
async fn call(
    router: &Router,
    path: &str,
    body: String,
    source: SocketAddr,
) -> (StatusCode, String, Option<String>) {
    let mut request = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .expect("a valid request");
    request.extensions_mut().insert(ConnectInfo(source));

    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("the router responds");

    let status = response.status();
    let request_id = response
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("the body collects")
        .to_bytes();

    (
        status,
        String::from_utf8_lossy(&bytes).into_owned(),
        request_id,
    )
}

/// The code most recently mailed to `email`, waiting for the detached send to land.
///
/// # Panics
/// Panics after [`POLL_TIMEOUT`] with what the capture *did* hold, so "the send never happened"
/// and "it went to a different address" read as themselves.
async fn wait_for_code(sink: &common::CapturingEmailSender, email: &str) -> String {
    let deadline = std::time::Instant::now() + POLL_TIMEOUT;

    loop {
        if let Some(code) = sink.latest_reset_code_for(email) {
            return code;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no code was delivered to {email} within {POLL_TIMEOUT:?}; the capture holds {:?}",
            sink.captured_resets()
        );
        tokio::time::sleep(StdDuration::from_millis(10)).await;
    }
}

/// Asserts this app's queue is empty, naming the case that would have filled it.
///
/// The replacement for the settling window the detached send needed: there is nothing in
/// flight to wait for, so "no notice was queued" is a fact the instant the response is in hand.
/// A row here would be a notice the worker *will* send, which is why every failing cause asserts
/// on the queue rather than on the capture — a capture that is empty because nothing has
/// delivered yet says nothing at all.
async fn assert_queue_empty(app: &TestApp, why: &str) {
    let queued = app.queued().await;

    assert!(
        queued.is_empty(),
        "{why}; the queue holds {} row(s), for account(s) {:?}",
        queued.len(),
        queued.iter().map(|row| row.user_id).collect::<Vec<_>>()
    );
}

/// The one 401 both endpoints answer for every rejection cause (technical-spec §11).
///
/// Every cause below asserts it *before* asserting the empty capture: "no notice was sent" is
/// only a statement about a failing reset once the failure itself is established. Without it,
/// a build that had stopped sending the notice entirely would pass this whole test, and so
/// would one whose reset quietly stopped running at all.
const INVALID_OTP_BODY: &str =
    r#"{"error":{"code":"INVALID_OTP","message":"invalid one-time code"}}"#;

/// The one envelope every server-side fault answers with, `AppError::Database`'s included.
///
/// Asserted in full by the atomicity tests rather than just the status, because the *body* is
/// where a database error would leak if `Display` ever stopped being the opaque literal
/// `src/core/settings/error.rs` pins it as: the missing relation's name is schema shape (security.md §11), and
/// on this path the missing relation is the one the reset was trying to write to.
const INTERNAL_BODY: &str = r#"{"error":{"code":"INTERNAL","message":"database error"}}"#;

/// Asserts a reset was refused with the shared 401, naming the cause in the failure.
fn assert_refused(response: &(StatusCode, String), cause: &str) {
    assert_eq!(
        response.0,
        StatusCode::UNAUTHORIZED,
        "a reset with {cause} must be refused: {}",
        response.1
    );
    assert_eq!(
        response.1, INVALID_OTP_BODY,
        "a reset with {cause} answers the one shared envelope"
    );
}

// === Criterion 1: the successful reset ==========================================

#[tokio::test]
async fn a_successful_reset_sends_one_notice_to_the_address_on_the_account_row() {
    // §4 governs, not criterion 1's printed wording: the notice goes to **the account's own
    // address, loaded from the `users` row**, not to the address on the request. Both requests
    // below are made in the shouted, padded spelling, so the address the client typed is not
    // byte-equal to the one asserted on — a notice sent to raw request input would fail here.
    //
    // What this tier cannot separate is the row's address from the *canonicalised* request
    // address (D27): the DTO lower-cases and trims on deserialize, and `account_by_email`
    // matches exactly, so a successful reset necessarily has row == canonical request. The two
    // are separable only where they can be made to differ, which is the `MockDatabase` unit
    // test `a_successful_reset_notifies_the_address_on_the_row_and_notifies_it_once` in
    // `src/services/general/auth.rs`.
    let app = TestApp::new().await;
    let account = app.account("success").await;
    let (requested, body) = app.forgot(&as_typed(&account.email)).await;
    assert_eq!(requested, StatusCode::ACCEPTED, "{body}");
    let code = app.latest_code(&account.email).await;

    let (status, body) = app
        .reset(&as_typed(&account.email), &code, REPLACEMENT_PASSWORD)
        .await;

    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    // Criterion 1's first half, and it is the half this slice added: by the time the response
    // is in hand the sink **has not been asked for anything**, and this is not a race — no
    // worker runs in this binary and the request spawns nothing, so there is no turn for a send
    // to take. What exists instead is one pending row.
    assert_eq!(
        app.sent.password_changed_len(),
        0,
        "the request sent a notice; nothing on the request path may, and nothing it leaves \
         behind may either"
    );
    let queued = app.queued().await;
    assert_eq!(
        queued.len(),
        1,
        "a successful reset queues exactly one notice"
    );
    assert_eq!(queued[0].user_id, account.user_id);
    assert_eq!(queued[0].kind, OutboxKind::PasswordChanged);
    assert!(
        queued[0].delivered_at.is_none() && queued[0].failed_at.is_none(),
        "the queued notice is pending, not already settled"
    );

    // Criterion 5's first half at this tier: one explicit pass, exactly one message, to the
    // address on the `users` row — which is where the worker reads it from, never from anything
    // the request carried (§7.4). Both requests above were made in the shouted, padded
    // spelling, so a recipient taken from raw request input would fail the comparison below.
    assert_eq!(app.deliver().await, Delivery::Delivered);

    let row = app
        .user(&account.email)
        .await
        .expect("the account survives its own password reset");
    let notices = app.sent.captured_password_changed();
    assert_eq!(
        notices.len(),
        1,
        "one pass sends exactly one message: {}",
        notices.len()
    );
    assert_eq!(
        notices[0].to, row.email,
        "the notice goes to the address on the `users` row (technical-spec §4, §7.4)"
    );

    // And a second pass has nothing to do: the row was settled by the first, so the notice is
    // delivered once rather than once per pass.
    assert_eq!(app.deliver().await, Delivery::Idle);
    assert_eq!(
        app.sent.password_changed_len(),
        1,
        "a second pass sent the notice again"
    );

    // And exactly one reset message went out earlier in the same flow, to the same mailbox:
    // the notice is an *addition* to that message, not a replacement for it, and a regression
    // that sent the notice through the reset path would show up here as two.
    let resets = app.sent.captured_resets();
    assert_eq!(
        resets.len(),
        1,
        "one reset message earlier in the same flow: {resets:?}"
    );
    assert_eq!(resets[0].to, row.email);

    app.teardown().await;
}

// === Criterion 2: every failing cause ===========================================

#[tokio::test]
async fn no_failing_cause_of_a_reset_sends_a_notice() {
    // The five causes `AuthService::reset_password` can reject for without a prior success:
    // no account, no live code, a wrong code, an expired one, and a budget already spent. The
    // sixth — an already-consumed code — needs a successful reset in front of it, so it is
    // `replaying_a_consumed_code_sends_no_second_notice` below, where the count that matters is
    // a delta rather than zero.
    //
    // Each cause is asserted immediately after it is driven, rather than once at the end over a
    // cumulative capture: the capture would report "something leaked" either way, but only this
    // way does it report *which cause* leaked.
    let mut settings = notify_settings();
    settings.auth.otp_max_attempts = ATTEMPT_BUDGET;
    let app = TestApp::with_settings(settings).await;

    let stranger = unique_email("cause-no-account");
    let refused = app.reset(&stranger, "123456", REPLACEMENT_PASSWORD).await;
    assert_refused(&refused, "no account at that address");
    assert_queue_empty(&app, "an address with no account queues no notice").await;

    let never_asked = app.account("cause-no-code").await;
    let refused = app
        .reset(&never_asked.email, "123456", REPLACEMENT_PASSWORD)
        .await;
    assert_refused(&refused, "no code ever issued");
    assert_queue_empty(&app, "an account with no live code queues no notice").await;

    let mistyped = app.account("cause-wrong-code").await;
    app.forgot(&mistyped.email).await;
    let issued = app.latest_code(&mistyped.email).await;
    let refused = app
        .reset(
            &mistyped.email,
            &a_different_code(&issued),
            REPLACEMENT_PASSWORD,
        )
        .await;
    assert_refused(&refused, "a wrong code");
    assert_queue_empty(&app, "a wrong code queues no notice").await;

    let stale = app.account("cause-expired").await;
    let expired_code = "424242";
    app.insert_code(
        stale.user_id,
        expired_code,
        Utc::now() - Duration::minutes(5),
    )
    .await;
    let refused = app
        .reset(&stale.email, expired_code, REPLACEMENT_PASSWORD)
        .await;
    assert_refused(&refused, "a code past its expiry");
    assert_queue_empty(&app, "an expired code queues no notice").await;

    // The budget cause: two misses spend the cap, and the *correct* code is refused afterwards.
    // That last presentation is the one worth the setup — it is the only rejection in this test
    // where the code the caller holds is the right one, so a `reset_password` that keyed the
    // notice off "the code matched" rather than off the commit would leak here and nowhere else.
    let spent = app.account("cause-budget").await;
    app.forgot(&spent.email).await;
    let correct = app.latest_code(&spent.email).await;
    let wrong = a_different_code(&correct);
    app.reset(&spent.email, &wrong, REPLACEMENT_PASSWORD).await;
    app.reset(&spent.email, &wrong, REPLACEMENT_PASSWORD).await;
    let refused = app
        .reset(&spent.email, &correct, REPLACEMENT_PASSWORD)
        .await;
    assert_refused(&refused, "a budget already spent");
    assert_queue_empty(
        &app,
        "the correct code refused against a spent budget queues no notice",
    )
    .await;

    // And the queue being empty is a queue a worker would find nothing in: a pass over all five
    // causes is `Idle` and sends nothing. Without it, "no row" would be a statement about a
    // table rather than about the message the account holder does not receive.
    assert_eq!(app.deliver().await, Delivery::Idle);
    assert_eq!(
        app.sent.password_changed_len(),
        0,
        "a delivery pass after five failed resets sent something"
    );

    // Nothing changed any password along the way, so none of the five was a success in disguise.
    for account in [&never_asked, &mistyped, &stale, &spent] {
        let (status, body) = app.login(&account.email, FIXTURE_PASSWORD).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "the original password still signs {} in: {body}",
            account.email
        );
    }

    app.teardown().await;
}

#[tokio::test]
async fn replaying_a_consumed_code_sends_no_second_notice() {
    // The sixth cause, and the only one whose assertion is a delta: one notice exists already,
    // legitimately, and what must not happen is a second. Presenting the same code again is
    // also the closest thing to a replay attack this flow has, and "the attacker's replay
    // mails the account a second 'your password was changed'" is a notification the reader
    // would read as a second compromise.
    let app = TestApp::new().await;
    let account = app.account("replay").await;
    app.forgot(&account.email).await;
    let code = app.latest_code(&account.email).await;
    let (first, body) = app.reset(&account.email, &code, REPLACEMENT_PASSWORD).await;
    assert_eq!(first, StatusCode::NO_CONTENT, "{body}");
    let after_first = app.queued().await;
    assert_eq!(
        after_first.len(),
        1,
        "the successful reset queued its notice"
    );

    let replayed = app
        .reset(&account.email, &code, "a-third-password-entirely")
        .await;

    assert_refused(&replayed, "a code already consumed by a successful reset");
    let after_replay = app.queued().await;
    assert_eq!(
        after_replay.len(),
        1,
        "the replay added a second row to the one the successful reset queued: {:?}",
        after_replay
            .iter()
            .map(|row| row.outbox_message_id)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        after_replay[0].outbox_message_id, after_first[0].outbox_message_id,
        "and it is the same row, not a replacement"
    );

    // The delta is now the worker's to honour too: draining the queue to exhaustion sends one
    // message, not two. Asserting on the row alone would miss a delivery that re-queued.
    assert_eq!(app.deliver().await, Delivery::Delivered);
    assert_eq!(app.deliver().await, Delivery::Idle);
    assert_eq!(
        app.sent.password_changed_len(),
        1,
        "the replay cost the account holder a second 'your password was changed'"
    );

    app.teardown().await;
}

// === Criterion 3: forgot-password sends neither message ==========================

#[tokio::test]
async fn neither_branch_of_forgot_password_sends_a_notice() {
    // Criterion 3 says this slice adds nothing on that branch, and the two properties it names
    // are already owned: the byte-identical response by
    // `an_accepted_reset_request_answers_202_with_no_body` and
    // `requesting_a_code_for_an_unknown_address_returns_202_and_delivers_nothing`, and the
    // timing parity by `forgot_password_answers_a_registered_and_an_unregistered_address_in_the_same_time`
    // — both in files that already build for it, one of them at the production floor this file
    // deliberately lowers. Copying either here would buy nothing and cost a second place to fix
    // a timing flake.
    //
    // What is genuinely new is the notice, which did not exist when those tests were written:
    // `forgot-password` must send **no message of either kind** beyond the reset code, on
    // either branch. The reset counts are the proof that both branches actually ran — 1 and
    // still 1 — so an empty notice capture cannot be an empty *request* capture wearing a
    // disguise. It is also the standing guard against §4's named future temptation: a "someone
    // asked to reset your password" notice, which would necessarily fire on the known branch
    // only and hand an enumerator the difference the whole floor exists to hide.
    let app = TestApp::new().await;
    let account = app.account("forgot-known").await;
    let stranger = unique_email("forgot-unknown");

    let (known, known_body) = app.forgot(&account.email).await;
    let (unknown, unknown_body) = app.forgot(&stranger).await;

    assert_eq!(known, StatusCode::ACCEPTED, "{known_body}");
    assert_eq!(unknown, StatusCode::ACCEPTED, "{unknown_body}");
    wait_for_code(&app.sent, &account.email).await;
    assert_queue_empty(
        &app,
        "forgot-password queued a notice on one of its branches",
    )
    .await;
    assert_eq!(
        app.deliver().await,
        Delivery::Idle,
        "and a worker finds nothing to send after either branch"
    );
    assert_eq!(
        app.sent.password_changed_len(),
        0,
        "no password-changed notice on either branch of forgot-password"
    );
    let resets = app.sent.captured_resets();
    assert_eq!(
        resets.len(),
        1,
        "the registered branch mailed a code and the unregistered branch mailed nothing, which \
         is what makes the empty notice capture a statement about both branches: {resets:?}"
    );
    assert_eq!(resets[0].to, account.email);

    app.teardown().await;
}

// === Criteria 6 and 7: off the response path, and invisible when it fails ========

#[tokio::test]
async fn the_reset_never_enters_the_notice_send_at_all() {
    // Criterion 6, and the gate now answers a strictly stronger question than the one it was
    // built for. It used to prove the response did not *wait* for a parked send; the send is
    // not on the request path at all any more, so what it proves is that **no caller ever
    // arrives** — [`GatedNoticeSender::arrived`] is incremented before the park, so a zero here
    // means the notice method was never entered, not that it was entered and did not finish.
    //
    // It is also the trap for the obvious regression. Somebody "helpfully" restoring an
    // immediate send inside the request would park on a gate holding zero permits, and
    // RESPONSE_BUDGET — deliberately above the timeout layer's own 5 s — turns that into a
    // failed assertion rather than a wedged suite. A *spawned* one would slip past this
    // instant, but not past `tests/sms.rs`'s census (D57), which fails on any new
    // `send_password_changed` mention in `src/`, nor past the unit tier's `never` expectation.
    //
    // The second half is what keeps the first from being satisfied by deleting the notice: open
    // the gate, run one pass, and the same parked send happens — under the worker.
    let sender = GatedNoticeSender::new();
    let app = TestApp::with_sender(Arc::new(sender.clone())).await;
    let account = app.account("parked").await;
    app.forgot(&account.email).await;
    let code = wait_for_code(&sender.sent, &account.email).await;

    let (status, body) = tokio::time::timeout(
        RESPONSE_BUDGET,
        app.reset(&account.email, &code, REPLACEMENT_PASSWORD),
    )
    .await
    .expect("the reset answers without ever entering the notice send");

    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "the response is the flow's unchanged 204: {body}"
    );
    assert_eq!(body, "", "and it is still empty");

    assert_eq!(
        sender.arrived(),
        0,
        "the request entered the notice send; the request path sends nothing (§4)"
    );
    assert_eq!(
        sender.sent.password_changed_len(),
        0,
        "and so, necessarily, nothing was sent"
    );
    assert_eq!(
        app.queued().await.len(),
        1,
        "the notice was not sent and not queued either, which loses it"
    );

    sender.open();
    assert_eq!(app.deliver().await, Delivery::Delivered);

    assert_eq!(
        sender.arrived(),
        1,
        "the worker entered the send the request never did"
    );
    assert_eq!(
        sender.sent.password_changed_len(),
        1,
        "and once let through, that send delivers the one notice"
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_refused_notice_changes_nothing_the_client_sees() {
    // Criterion 7, and the switch-over makes it true by construction rather than by care: the
    // request never calls the relay, so a relay that refuses everything cannot change the 204,
    // the empty body, or the password that really did change. The assertion is kept anyway —
    // it is the criterion, and the cheapest guard against a future path that starts sending
    // again — and it is paired with the row, because "the client saw nothing" must not be
    // satisfiable by dropping the notice on the floor.
    //
    // What the refusal *does* when the worker meets it — `Rescheduled`, the row still pending,
    // due exactly one retry delay later — is criteria 8 and 9's and lives in `tests/worker.rs`
    // (`each_failed_send_moves_the_due_time_by_exactly_the_retry_delay`), which is the tier
    // that can move `now`. It is not repeated here. What the log line says when it fires is
    // criteria 13 and 14's, in the log-capture box below.
    let sender = RefusingNoticeSender::default();
    let app = TestApp::with_sender(Arc::new(sender.clone())).await;
    let account = app.account("refused").await;
    app.forgot(&account.email).await;
    let code = wait_for_code(&sender.0, &account.email).await;

    let (status, body) = app.reset(&account.email, &code, REPLACEMENT_PASSWORD).await;

    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(body, "", "the 204 carries no body, refused send or not");

    // No attempt was made from the request — and the notice is not lost, it is owed: one row,
    // pending, which the worker will carry until the relay takes it or the budget runs out.
    // Without this the assertions above would hold just as well for a build that had stopped
    // producing the notice at all.
    assert_eq!(
        sender.0.password_changed_len(),
        0,
        "the request attempted the refusing relay"
    );
    let queued = app.queued().await;
    assert_eq!(
        queued.len(),
        1,
        "the reset committed without owing the account holder its notice"
    );
    assert_eq!(queued[0].attempts, 0, "nothing has attempted it yet");
    assert!(
        queued[0].delivered_at.is_none() && queued[0].failed_at.is_none(),
        "the row is pending, not settled"
    );

    let (new_password, new_body) = app.login(&account.email, REPLACEMENT_PASSWORD).await;
    assert_eq!(
        new_password,
        StatusCode::OK,
        "the reset committed despite the refused notice: {new_body}"
    );
    let (old_password, _) = app.login(&account.email, FIXTURE_PASSWORD).await;
    assert_eq!(
        old_password,
        StatusCode::UNAUTHORIZED,
        "and the old password is gone, so the notice's failure rolled nothing back"
    );

    app.teardown().await;
}

// === The notice is queued inside the reset's own transaction =====================
//
// **Background-task-runner criterion 2**, and the one place in this file whose bare criterion
// numbers are that spec's rather than outbound-notifications'. It is the executable statement of
// D17 for this path and of technical-spec §4's central sentence: the enqueue is the *fourth*
// write in the reset's transaction, its error is deliberately not caught, and so a queue that
// cannot take the row fails the whole reset rather than losing the notice.
//
// **Why this is worth two tests and eight assertions.** "The response is a 500" is satisfied by
// a build that rolls nothing back — one that wrote the password, consumed the code, revoked the
// sessions, then hit the failing insert and answered 500 anyway would leave the account holder
// with a password they never chose, a code they cannot re-use and a signed-out session, *and*
// pass a test that only read the status. So all four of the criterion's consequences are
// asserted, and the third is asserted twice over: the column says the code was not consumed, and
// the second test redeems it to show what that column is worth.
//
// **The failure is induced in the test's own schema** (§17, extending D26), by renaming the
// queue's table away for the length of one request — see [`TestApp::hide_the_queue_table`]. The
// alternative, a seam in `src/services/general/auth.rs` that could be told to fail, would prove the
// reset handles a failure the test invented; this is the real one an operator will actually
// meet, and §19 risk 1 says when: the deploy ran the binary before the migration.

#[tokio::test]
async fn a_reset_whose_notice_cannot_be_queued_leaves_the_account_exactly_as_it_was() {
    // The four consequences criterion 2 names, in the order the transaction wrote them: the
    // password (write 2), the code (write 1), the revocation (write 3), and the server error the
    // client is owed for all of it. Each is asserted against the *state*, not against a later
    // call's opinion of it.
    let app = TestApp::new().await;
    let account = app.account("atomicity").await;
    app.forgot(&account.email).await;
    let code = app.latest_code(&account.email).await;
    // Before the reset, so it is a session the reset would have revoked.
    let session = app
        .sign_in_for_a_session(&account.email, FIXTURE_PASSWORD)
        .await;
    app.hide_the_queue_table().await;

    let (status, body) = app.reset(&account.email, &code, REPLACEMENT_PASSWORD).await;

    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "a queue that cannot take the row fails the reset: the enqueue's error is not caught \
         (§4), so it reaches the caller, which rolls the transaction back and answers 500"
    );
    assert_eq!(
        body, INTERNAL_BODY,
        "and it is the one opaque envelope every server-side fault answers with — a database \
         error that named the missing table would hand a client the schema"
    );

    // 1. The **old** password still signs in, and 2. the one the request asked for does not.
    // Both halves: a build that rolled the password back but left the account unreachable would
    // pass the first alone.
    let (old_password, old_body) = app.login(&account.email, FIXTURE_PASSWORD).await;
    assert_eq!(
        old_password,
        StatusCode::OK,
        "the password write rolled back with the enqueue, so the password the account holder \
         still has is the one that works: {old_body}"
    );
    let (new_password, _) = app.login(&account.email, REPLACEMENT_PASSWORD).await;
    assert_eq!(
        new_password,
        StatusCode::UNAUTHORIZED,
        "and the replacement the failed request asked for was never committed"
    );

    // 3. The code row is unconsumed, and its budget unspent.
    let codes = app.codes_for(account.user_id).await;
    assert_eq!(codes.len(), 1, "the flow issued exactly one code");
    assert_eq!(
        codes[0].consumed_at, None,
        "the consume rolled back too — a code marked consumed by a reset that failed is a \
         recovery path the account holder can never take again"
    );
    assert_eq!(
        codes[0].attempts, 0,
        "and no attempt was charged: the presentation matched, so nothing was spent, and the \
         rollback undoes the match itself"
    );

    // 4. The session the reset would have revoked still refreshes.
    let (refreshed, refresh_body) = app.refresh(&session).await;
    assert_eq!(
        refreshed,
        StatusCode::OK,
        "the revocation rolled back with the rest: a reset that did not happen must not sign \
         the account out of the sessions it still has: {refresh_body}"
    );

    app.teardown().await;
}

#[tokio::test]
async fn the_code_a_rolled_back_reset_left_behind_is_still_redeemable() {
    // Criterion 2's third consequence in the form that actually matters to the person holding
    // the code: `consumed_at IS NULL` is a column, and this is what the column is worth. The
    // **same** code, presented a second time once the queue's table is back, completes the reset
    // the fault interrupted — which is also why the mechanism is a rename and not a `DROP`.
    //
    // It is the second half of the pair for a reason beyond thoroughness: a rollback that
    // restored the row but left, say, a Redis-side throttle spent, or a `consumed_at` cleared
    // while the attempt budget stayed charged, would satisfy the column assertion above and fail
    // here. Nothing short of redeeming it proves the recovery path is open.
    let app = TestApp::new().await;
    let account = app.account("redeemable").await;
    app.forgot(&account.email).await;
    let code = app.latest_code(&account.email).await;
    app.hide_the_queue_table().await;
    let (failed, failed_body) = app.reset(&account.email, &code, REPLACEMENT_PASSWORD).await;
    assert_eq!(
        failed,
        StatusCode::INTERNAL_SERVER_ERROR,
        "the arrangement has to actually break the enqueue, or the redemption below is just a \
         second reset and this test asserts nothing: {failed_body}"
    );
    app.restore_the_queue_table().await;

    let (status, body) = app.reset(&account.email, &code, REPLACEMENT_PASSWORD).await;

    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "the same code, presented again, still redeems: {body}"
    );
    let (new_password, new_body) = app.login(&account.email, REPLACEMENT_PASSWORD).await;
    assert_eq!(
        new_password,
        StatusCode::OK,
        "and this time the password really changed: {new_body}"
    );
    let queued = app.queued().await;
    assert_eq!(
        queued.len(),
        1,
        "with exactly one notice queued — the first attempt left none behind, so the account \
         holder is told once and not twice"
    );
    assert_eq!(queued[0].user_id, account.user_id);

    app.teardown().await;
}

// === Criteria 13 and 14, and criterion 17: nothing derived reaches a log line ====
//
// Two specs meet here. Criteria **13 and 14** are outbound-notifications', which this file has
// always carried; criterion **17** is the background-task-runner's, and it is 13 widened to the
// component that now does the sending: *across a queued reset, a successful delivery, a refused
// delivery, a timed-out delivery, a dead-lettering and a sweep, no log line at any level carries
// the recipient's address, a reset code, or any part of a rendered message body.* Six situations,
// one buffer, one set of sentinels — which is why they are one test and not six.
//
// **This is the section that makes security.md §2 `[HARD]` a property of the running system
// rather than a rule in a document**, and technical-spec §13's 2026-08-03 amendment names it as
// such: it narrowed "nothing in `src/notify/` logs" to "nothing in `src/notify/` logs anything
// *derived*", and said in as many words that what enforces the narrowed rule is this box rather
// than a reading of that document —
//
// > `src/notify/` may emit a log event whose every field is fixed text written in this
// > repository. No value derived from a message, a recipient, a code, or a provider's response
// > may appear in a log line from this module — not in a field, not in a message, not through a
// > cause chain, not "just for diagnosis".
//
// A rule spelled "nothing logs" is checked by grepping for `tracing::`. The rule above cannot
// be: `relay_refused` and `provider_refused` both *do* log, on purpose, and the question is
// what is in the line. So it is checked by driving the failures and reading the buffer.
//
// **The log sites, and only the first two are in `src/infrastructure/notifications/`:**
//
// 1. `src/infrastructure/notifications/email/mail.rs::relay_refused` — `channel` a literal, `shape` one of eight
//    classifications written above it, lettre's own message and the relay's response text
//    withheld.
// 2. `src/infrastructure/notifications/sms/client.rs::provider_refused` — `channel = "sms"` and one of four shapes; the
//    client's own message, the request URL and the provider's response body all withheld.
// 3. **`src/utilities/workflows/worker.rs`, on every path it has** — the failed-delivery WARN (a `message_id`, a
//    `kind`, a `user_id`, two counts and `failure = %failure`), the delivered DEBUG, the
//    budget-spent ERROR, and the sweep's undeliverable WARN and deleted-rows INFO. The
//    amendment's rule is scoped to `src/infrastructure/notifications/` — but the *criterion* is not, and the worker is
//    where an address now lives in a local variable, one line above a `tracing::` macro, on five
//    separate arms. §14's table is the permitted vocabulary for all of them: fixed text, a
//    message id, a kind, an account id, a count, a duration. (Site 3 used to be
//    `src/services/general/auth.rs`'s spawned-send WARN, which went away with the spawn.)
//
// **`failure = %failure` is the field to watch, and it is watched by construction rather than by
// assertion.** `SendFailure`'s `Display` has two arms — a fixed sentence plus `AppError`'s own
// `Display`, and a fixed sentence plus a number of seconds — and `AppError::Notify` carries a
// `&'static str` channel and nothing else (D54). Both the refusal drive and the timeout drive go
// through that field below, so both arms are in the buffer the sentinels are swept across.
//
// **The sweep is a plain substring search, line by line, over the whole buffer** — not a walk of
// structured fields. A value rendered *anywhere* in a line matches it: inside a `Debug`, inside
// a percent-encoding, inside the text of a SQL statement. The last of those is the one worth
// stating, because the development profile turns sqlx statement logging on and so puts SQL into
// a developer's log. The manual check under this slice's task 19 found column names there and
// never a bind value — and were a bind value ever rendered, the address sentinel is a substring
// of the local part, so it would be in a line in this buffer and this test is what would say so.
// This binary runs with statement logging **off**: [`TestApp::with`] sets `sqlx_logging(false)`
// to match the committed `statement_logging = false` that `persistence::context::pool` reads, so the buffer swept
// here is the one production's default configuration produces rather than the developer's.
//
// **Every drive is the production path, not a stand-in for it.** The notice goes through a real
// [`MailTransport`] — so `build_password_changed_message` really renders the body and
// `relay_refused` really fires — and the SMS send goes through a real [`SmsClient`] against a
// local server that answers with a body quoting the number back. A sink that returns a
// hand-made `AppError::Notify` (which is what [`RefusingNoticeSender`] above is, correctly, for
// criterion 7) would exercise neither log site, and the sentinels asserted absent would never
// have been present to leak.
//
// **The assertions were shown to fail, which is the only thing separating this from a test that
// greps an empty buffer.** Four mutations were applied to production log lines on 2026-08-03 and
// reverted; each turned this section red, and each printed the offending line:
//
// | mutation | site | caught by |
// |---|---|---|
// | `to = %to` added to the WARN | the notice's WARN, since moved to `worker.rs` | address sentinel |
// | `tracing::debug!(code = %code, …)` | `services/general/auth.rs` reset spawn | code assertion |
// | response body read and logged | `notifications/sms/client.rs` `4xx` branch | provider-body sentinel |
// | `message.formatted()` logged | `notifications/email/mail.rs` `send_password_changed` | address + body |
//
// The second is also the level check: at `INFO` the capture would not have seen it, and a
// one-time code logged at `DEBUG` is exactly the shape that ships.
//
// **One caveat the buffer showed, recorded rather than hidden.** `hyper_util` emits connection
// events through `tracing` and so lands in this capture (`reqwest`'s own `log::` events do not
// — see [`captured_logs`]). Those lines carry the provider's `host:port` and nothing else: no
// path, so no account identifier; no headers, so no credential; no body. The request-URL
// sentinel below is the full base URL *including the scheme*, which those lines do not contain,
// and the account identifier is asserted separately as [`SENTINEL_SMS_SID`] — which is the part
// §13 hazard 1 is actually about. A bare `host:port` search would go red on `hyper_util` for a
// reason that is not a leak of anything derived from a message.

/// The label every address in this section carries.
///
/// It is the address **sentinel**: [`unique_email`] builds
/// `notify-{label}-{nonce}@example.com`, so searching for the label alone catches a log line
/// carrying any part of the address that includes it — a local part, a truncation, a
/// percent-encoding — where searching for the whole address would only catch the whole address.
///
/// Spelled so that nothing else in this repository could produce it by accident, and used by no
/// other test in this binary, which is what makes "it appears in no captured line" a statement
/// about the whole buffer rather than about one request.
const SENTINEL_ADDRESS_LABEL: &str = "zzz-log-sentinel-mailbox";

/// The recipient number every SMS drive in this section addresses, in the `+1555…` range
/// reserved for fiction — as `config/default.toml`, the `PhoneNumber` unit tests and
/// `tests/sms.rs` all use, so nothing here is a real number.
///
/// Distinct from `mock_settings`' `from_number` (`+15550100`) by more than one digit, so a
/// leaked *sender* could not be mistaken for a leaked recipient or the reverse.
const SENTINEL_NUMBER: &str = "+15550171";

/// [`SENTINEL_NUMBER`] without its `+`, which is what the buffer is actually searched for.
///
/// The `+` is the byte most likely to be transformed on the way to a log line —
/// percent-encoded as `%2B` in a form body, stripped by a formatter — and a search including it
/// would miss every one of those renderings. The digits are what identifies the subscriber.
const SENTINEL_NUMBER_DIGITS: &str = "15550171";

/// The provider account identifier this section's client is configured with. Criterion 14 names
/// it: it travels in the request URL's path, and `reqwest`'s `Display` renders that URL.
const SENTINEL_SMS_SID: &str = "ACzzzsentinellogsid";

/// The HTTP Basic password. Short on purpose — the pre-commit secret scan trips on a
/// keyword-keyed quoted value of ten or more characters, and a fixture is not worth loosening
/// that pattern for. It appears nowhere else in the repository.
const SENTINEL_SMS_TOKEN: &str = "smslog9";

/// A provider error body shaped like the real thing: a human-readable message quoting the
/// recipient back, which is *why* §10 never reads one.
///
/// `tests/sms.rs` asserts none of it reaches the returned **error**; this section asserts none
/// of it reaches a **log line**, which is the other half of the same property and the half
/// criterion 14 is written about.
const PROVIDER_ERROR_BODY: &str = "{\"code\":21211,\"message\":\"The 'To' number +15550171 is \
                                   not a valid phone number.\",\"more_info\":\
                                   \"https://provider.invalid/errors/21211-logsentinel-4c7e\"}";

/// The one distinguishing substring of [`PROVIDER_ERROR_BODY`], searched for on its own so a
/// failure names the leak rather than printing the whole body back.
const PROVIDER_BODY_SENTINEL: &str = "21211-logsentinel-4c7e";

/// One line of the **password-changed email body**, copied.
///
/// `render_password_changed_body` is private and `build_password_changed_message` is
/// `pub(crate)`, so no integration binary can render the text and compare. The copy is the same
/// deliberate duplication `tests/sms.rs`'s `EXPECTED_MESSAGE_TEXT` is, and what keeps it honest
/// is `src/infrastructure/notifications/email/password_changed.rs`'s criterion 5 pin,
/// `the_body_is_pinned_byte_exact_and_states_the_sign_out` — a byte-exact `insta` snapshot, so a
/// wording edit is a reviewed change there and this constant is updated in the same review.
///
/// **It is not a sentinel that never entered the system.** The drive below sends the notice
/// through a real [`MailTransport`], which calls `build_password_changed_message`, which renders
/// this text into a `lettre::Message` before the relay refuses it. The text is in the process
/// and in the value `relay_refused` is handed a failure about; the assertion is that it is not
/// in the log.
///
/// One line rather than the whole body, because the body has newlines in it and a log line does
/// not — a multi-line needle could not match a leak that had flattened the body onto one line,
/// which is exactly the shape a leak would take.
const EMAIL_BODY_FRAGMENT: &str = "Every session that was signed in has been signed out.";

/// A distinctive fragment of the **password-changed SMS body**, copied for the same reason and
/// kept honest by the same kind of pin: `src/infrastructure/notifications/sms/client.rs`'s `PASSWORD_CHANGED_TEXT` is
/// private, its wording is asserted there, and `tests/sms.rs::EXPECTED_MESSAGE_TEXT` holds the
/// full text against the wire. This drive really renders it — the form body `SmsClient` posts
/// carries it — so, as above, the sentinel was present to leak.
const SMS_BODY_FRAGMENT: &str = "ask for a password reset on the sign-in page";

/// The fixed message `notifications/email/mail.rs::relay_refused` writes.
///
/// The first of the **vacuity guards**: an empty buffer satisfies every absence assertion below
/// perfectly, so every site has to be shown to have written into *this* buffer, at this level,
/// on this run. Each is fixed text this repository wrote, which is the only kind of text that may
/// be in these lines at all — so asserting on it is asserting on the part that is allowed to be
/// there, and a guard that went missing is a drive that stopped happening rather than a leak.
const RELAY_REFUSED_LINE: &str = "the SMTP relay did not accept the message";

/// The fixed message `notifications/sms/client.rs::provider_refused` writes. The SMS half of the guard above.
const PROVIDER_REFUSED_LINE: &str = "the SMS provider did not accept the message";

/// The fixed message `worker.rs`'s failed-delivery WARN writes.
///
/// The third site's guard, and the one that cannot be satisfied by anything but a **delivery
/// pass**: `relay_refused` fires on the direct call criterion 14's test makes as well, but only
/// a notice the worker took off the queue and failed to send reaches this line. It replaces
/// `services/general/auth.rs`'s spawned-send WARN, which no longer exists — that send is now this one
/// (background-task-runner §4, §16).
const NOTICE_NOT_SENT_LINE: &str =
    "the notice was not sent; it stays pending and is due again after the delay";

/// The fixed message `worker.rs` writes when a notice **is** delivered — at DEBUG, which is the
/// level criterion 17 exists to reach.
///
/// The success path's guard, and the only drive below where the send is not refused: an address
/// is loaded, handed to a sender that accepts it, and the row settled, all within one function
/// that then writes a line. A WARN-only capture would not see this line at all, which is why
/// [`captured_logs`] takes `TRACE` and why this constant is here rather than in a comment.
const NOTICE_DELIVERED_LINE: &str = "the notice was delivered";

/// The `failure = …` field `SendFailure::TimedOut` renders, with [`SEND_TIMEOUT_SECS`]'s value.
///
/// The timeout drive's guard, and the value is spelled into the constant on purpose: a build
/// whose timeout arm had grown an interpolation of the abandoned *send* — the natural place to
/// put "what was being sent when the deadline passed" — would still contain the fixed prefix, so
/// the guard would pass and the sentinel sweep would catch the leak. The two assertions are
/// independent by design.
const TIMED_OUT_FAILURE: &str = "the send did not finish within the configured send timeout of 1 s";

/// The fixed message `worker.rs`'s dead-letter ERROR writes when the budget is spent.
///
/// The dead-letter drive's guard. ERROR is the level an operator's alerting reads, which makes it
/// the line most likely to be "helpfully" enriched with the recipient by somebody who wants to
/// know who was not told — and §14's answer is that the `user_id` beside it is who.
const BUDGET_SPENT_LINE: &str = "its last attempt failed and its budget of pick-ups is spent";

/// The fixed message the sweep's undeliverable WARN writes.
///
/// The first half of the sweep drive's guard. It fires for as long as the count is not zero, so
/// the dead-lettering above is what arms it.
const UNDELIVERABLE_LINE: &str = "notices are marked undeliverable and will never be attempted";

/// The fixed message the sweep writes when it deleted something. The second half of that guard,
/// and the one that proves the sweep reached its deletions rather than returning at the switch.
const SWEPT_LINE: &str = "the sweep deleted settled rows older than the retention window";

/// The send timeout the timeout drive runs at, in seconds — the smallest the setting can express,
/// as `tests/worker.rs` and `tests/realtime.rs` both take for the two criteria that cannot be
/// reached by moving an argument.
const SEND_TIMEOUT_SECS: u64 = 1;

/// The lease that timeout runs under. Longer than the send timeout, which `validate_worker`
/// requires at boot and this fixture therefore honours — a settings value built in a test is not
/// validated by anything, and a fixture that could not start the process it imitates is a
/// fixture that proves nothing about it.
const TIMEOUT_LEASE_SECS: u64 = 4;

/// The retry budget the dead-letter drive runs at: two, so the first pass reschedules — the
/// refusal drive — and the second buries. Both arms, one row, no waiting.
const DEAD_LETTER_BUDGET: u32 = 2;

/// Settings for a client pointed at `base_url`, with every credential replaced by a sentinel.
///
/// Deliberately **not** a copy of `tests/sms.rs`'s harness: there is no request-shape assertion
/// here, no form decoding and no base64, because criteria 18–21 are that file's and this is the
/// smallest configuration that gets a real request onto a real socket and a real failure into
/// the log.
fn sentinel_sms_settings(base_url: &str) -> SmsSettings {
    SmsSettings {
        base_url: base_url.to_owned(),
        account_sid: SENTINEL_SMS_SID.to_owned(),
        auth_token: SENTINEL_SMS_TOKEN.to_owned(),
        ..common::mock_settings().sms
    }
}

/// The recipient every SMS drive addresses. [`PhoneNumber::parse`] is the only constructor there
/// is (§9, deliberately), so no test can put an unvalidated number on the wire even by accident.
fn sentinel_number() -> PhoneNumber {
    PhoneNumber::parse(SENTINEL_NUMBER).expect("the sentinel recipient is E.164")
}

/// [`notify_settings`] with a retry budget of [`DEAD_LETTER_BUDGET`], so two passes over one row
/// reach both the reschedule arm and the bury arm.
fn dead_letter_settings() -> Settings {
    let mut settings = notify_settings();
    settings.worker.max_attempts = DEAD_LETTER_BUDGET;

    settings
}

/// [`notify_settings`] with the shortest send timeout the setting can express, and a lease longer
/// than it.
fn timeout_settings() -> Settings {
    let mut settings = notify_settings();
    settings.worker.send_timeout_secs = SEND_TIMEOUT_SECS;
    settings.worker.lease_secs = TIMEOUT_LEASE_SECS;

    settings
}

/// Asserts `drive` wrote a line containing `needle` into this buffer.
///
/// The vacuity guard, applied per drive. **The buffer is not printed on failure** — unlike
/// [`wait_for_log`], which prints it because what it hunts for is a value the test cannot name.
/// Here the needle is a fixed phrase, so the phrase and the drive's name place the failure, and
/// printing the buffer would put every fixture address in this binary into CI output (§14).
fn assert_written(logged: &str, needle: &str, drive: &str) {
    assert!(
        logged.contains(needle),
        "{drive} wrote no line containing {needle:?}, so every absence assertion over this \
         buffer says nothing about that path. The buffer is deliberately not printed here"
    );
}

/// Drive **one failing SMS send** against a local server answering `400` with
/// [`PROVIDER_ERROR_BODY`], and return the error and the server's base URL.
///
/// The base URL comes back because criterion 14 names it: it is the string that carries
/// [`SENTINEL_SMS_SID`] into `reqwest`'s `Display`, and the caller asserts it reached neither the
/// log nor the error.
///
/// A `4xx` with a body rather than one of the other three shapes, because it is the only one
/// where text the *provider* chose exists at all — the client's other failures are a status and
/// a dropped transport error. `tests/sms.rs` drives all four; what only this one can add to the
/// buffer is somebody else's words.
///
/// Installs the subscriber before it can emit, so this helper is safe to call from a test that
/// builds no [`TestApp`].
///
/// # Panics
/// Panics if the send succeeds, or if the provider saw anything other than exactly one request —
/// which is what makes the absence assertions meaningful rather than vacuous: the round trip
/// happened, so the body really was there to be read.
async fn a_refused_sms_send() -> (AppError, String) {
    let _ = captured_logs();

    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(
            ResponseTemplate::new(400).set_body_raw(PROVIDER_ERROR_BODY, "application/json"),
        )
        .mount(&server)
        .await;
    let client = SmsClient::build(&sentinel_sms_settings(&server.uri()))
        .expect("the SMS client builds from settings");

    let result = client.send_password_changed(&sentinel_number()).await;

    let error = match result {
        Ok(()) => panic!("the provider answered 400 and the send reported success"),
        Err(error) => error,
    };
    let received = server
        .received_requests()
        .await
        .expect("request recording is on by default");
    assert_eq!(
        received.len(),
        1,
        "one send is exactly one request; without the round trip the provider's body was never \
         there to leak and the assertions over it prove nothing"
    );

    (error, server.uri())
}

/// Wait until `needle` appears in the capture, or fail naming what the buffer did hold.
///
/// **Only for a site something else in this process reaches on its own schedule.** The two that
/// remain are `lettre`'s and `reqwest`'s: a relay send and an HTTP round trip each write their
/// line from inside a call this test awaits, but through machinery whose own logging is not
/// ordered against the value returned to the caller. Every *worker* line below is written by an
/// awaited pass on this very task, so it is in the buffer the moment the pass returns and is
/// asserted with [`assert_written`] rather than waited for.
///
/// It used to be needed for the notice itself, whose send was a `tokio::spawn` the request left
/// behind (D31 §15). That spawn is gone (background-task-runner §4): there is nothing detached
/// to wait for on this path any more.
///
/// The timeout failure is a vacuity guard's failure message: "this site never wrote into this
/// buffer" is a different defect from "it wrote the wrong thing", and they should not read the
/// same.
///
/// # Panics
/// Panics after [`POLL_TIMEOUT`] with the whole captured buffer.
async fn wait_for_log(logs: &common::LogCapture, needle: &str) {
    let deadline = std::time::Instant::now() + POLL_TIMEOUT;

    loop {
        let logged = logs.contents();
        if logged.contains(needle) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no captured line contains {needle:?} within {POLL_TIMEOUT:?}, so the absence \
             assertions over this buffer would say nothing about that log site. The buffer \
             holds:\n{logged}"
        );
        tokio::time::sleep(StdDuration::from_millis(10)).await;
    }
}

/// The first captured line containing `sentinel`, if any.
///
/// Returns the **line** rather than a `bool` so a failure prints the one line that leaked
/// instead of the whole buffer. Nothing is redacted in it: by the time this returns `Some`, the
/// secret is already in a buffer in this process, and hiding it from the person debugging costs
/// everything and protects nothing.
fn line_containing<'a>(logged: &'a str, sentinel: &str) -> Option<&'a str> {
    logged.lines().find(|line| line.contains(sentinel))
}

/// The first captured line carrying `code` as a **standalone run of digits**, if any.
///
/// The reset code is the one sentinel this test cannot choose: it is drawn uniformly from 10⁶ by
/// `core::extensions::reset_code::generate`, so it is six ordinary digits and a plain substring search would
/// match them inside any longer number that happened to contain them. Two things narrow that:
/// the boundary check here (a match preceded or followed by a digit is not this code), and
/// [`captured_logs`]'s `without_time`, which removes the timestamp's six-digit fractional part —
/// the only *systematic* source of standalone six-digit runs in the buffer.
///
/// What remains was measured rather than guessed. Dumping a full run's buffer leaves exactly one
/// family of standalone six-digit runs: the migration names the schema setup logs, whose
/// `m20260724_000001_create_users` shape contributes the nine values `000001`–`000009`
/// (`20260724` is eight digits and cannot match). Every other number in the buffer — a port, a
/// latency, a status, a `user_id` — is shorter. So the collision probability is about nine in a
/// million, once per run, and the failure direction is a false **red** that reproduces for
/// nobody. That is the
/// safe direction for this assertion and it is not the safe direction for most: a security
/// property that fails loudly and rarely is repairable, one that passes quietly is not. (The log
/// test sweeps three codes rather than one since criterion 17 widened it, so the figure is about
/// twenty-seven in a million per run; the argument and its direction are unchanged.) It is
/// also why the failure message prints the offending line — a false match is recognisable at a
/// glance from the line it matched in.
fn line_carrying_code<'a>(logged: &'a str, code: &str) -> Option<&'a str> {
    logged.lines().find(|line| {
        let bytes = line.as_bytes();

        line.match_indices(code).any(|(index, _)| {
            let before = index.checked_sub(1).map(|previous| bytes[previous]);
            let after = bytes.get(index + code.len()).copied();

            !before.is_some_and(|byte| byte.is_ascii_digit())
                && !after.is_some_and(|byte| byte.is_ascii_digit())
        })
    })
}

/// Every error beneath `error`, rendered the way the log line renders it.
///
/// A copy of `AppError::source_chain`, which is `pub(crate)` and therefore unreachable from an
/// integration binary — the same copy `tests/sms.rs::render_source_chain` makes, and made again
/// here rather than widening production visibility for a test's convenience. Two copies of a
/// six-line walk is the cheaper of the two costs.
fn render_source_chain(error: &AppError) -> Option<String> {
    let mut current = error.source()?;
    let mut rendered = current.to_string();

    while let Some(next) = current.source() {
        rendered.push_str(": ");
        rendered.push_str(&next.to_string());
        current = next;
    }

    Some(rendered)
}

#[tokio::test]
async fn no_log_line_carries_a_recipient_a_number_a_code_or_a_message_body() {
    // Criteria 13 and 14, and background-task-runner criterion 17. **Seven drives into one
    // buffer** — the six situations criterion 17 names, plus the SMS send criterion 13 adds:
    //
    //   1. a **queued reset** through the real router, which issues a real code, mails it,
    //      redeems it, and writes the notice row inside the reset's own transaction;
    //   2. a **refused delivery** of that row, one explicit delivery pass meeting a real relay
    //      that is not there, so `mail.rs::relay_refused` and `worker.rs`'s WARN both fire on
    //      the production path;
    //   3. a **dead-lettering** of the same row an hour on, where the second attempt spends a
    //      budget of two — `worker.rs`'s ERROR, which is the level an operator's alerting reads
    //      and therefore the line most likely to be "helpfully" enriched with who was not told;
    //   4. a **sweep** past the retention window, whose WARN counts what drive 3 buried and
    //      whose INFO reports what it deleted;
    //   5. a **successful delivery**, in a second app whose sender accepts — the DEBUG line, and
    //      the only drive in this file where an address is handed to something that takes it;
    //   6. a **timed-out delivery**, in a third app whose sender parks forever behind a
    //      one-second deadline — `SendFailure`'s other `Display` arm;
    //   7. a **failing SMS send**, a real `SmsClient` against a local provider answering 400
    //      with a body that quotes the recipient's number back.
    //
    // Then every sentinel is searched for across every captured line **at every level**, DEBUG
    // and TRACE included ([`captured_logs`] takes `TRACE`, and drive 5's only line is DEBUG).
    // The buffer is binary-wide, so what is actually asserted is stronger than the seven drives:
    // no line any test in this file produced carries any of these values.
    //
    // **The test must not put the sentinels there itself.** Nothing below calls `tracing`; the
    // `assert!` messages are formatted only when they fail, and a `panic!` goes to the harness's
    // stderr rather than through the subscriber. The sentinels enter the process only through
    // the request bodies, the account rows, and the two rendered message bodies — which is the
    // only way an assertion about them can mean anything.

    // --- Drive 1: a queued reset -------------------------------------------------------------
    let refusing = RelayRefusingNoticeSender::new();
    let app =
        TestApp::with_sender_and_settings(Arc::new(refusing.clone()), dead_letter_settings()).await;
    let logs = captured_logs();

    let account = app.account(SENTINEL_ADDRESS_LABEL).await;
    let (requested, body) = app.forgot(&account.email).await;
    assert_eq!(requested, StatusCode::ACCEPTED, "{body}");
    let code = wait_for_code(&refusing.sent, &account.email).await;
    let (status, body) = app.reset(&account.email, &code, REPLACEMENT_PASSWORD).await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "the reset has to succeed, or drive 1 is not the queued reset criterion 17 names and \
         there is no row for drives 2 to 4 to act on: {body}"
    );

    // --- Drive 2: the refusal ----------------------------------------------------------------
    assert_eq!(
        app.deliver().await,
        Delivery::Rescheduled,
        "drive 2 is the failed delivery of drive 1's row; a different outcome means the send \
         never reached the dead relay, and that drive's lines were never written"
    );

    // --- Drive 3: the dead-lettering ---------------------------------------------------------
    // An hour on rather than an hour later: the retry delay puts the row's second attempt out of
    // reach of the present, and a test that waited for it would be a test that sleeps (§17).
    let now = Utc::now();
    assert_eq!(
        app.deliver_at(now + Duration::hours(1)).await,
        Delivery::Buried,
        "the second attempt spends a budget of {DEAD_LETTER_BUDGET}, so this pass must bury the \
         row; `Rescheduled` means the budget was not spent and the ERROR line was not written, \
         and `Idle` means the row was not due yet"
    );

    // --- Drive 4: the sweep ------------------------------------------------------------------
    let swept = app.sweep_at(now + Duration::days(31)).await;
    assert_eq!(
        swept.undeliverable, 1,
        "drive 3's buried row is what arms the sweep's WARN; a zero count leaves that line \
         unwritten and the assertions over it vacuous"
    );
    assert!(
        swept.deleted_total() > 0,
        "the sweep deleted nothing, so its INFO line was never written — drive 1's consumed \
         reset code is older than the retention window at this instant and should have gone"
    );

    // --- Drive 5: a delivery that succeeds ---------------------------------------------------
    // A second app, because the sender is the fixture: this one's default sink accepts the
    // notice, so the worker reaches `mark_delivered` and the DEBUG line beneath it.
    let delivering = TestApp::new().await;
    let delivered_account = delivering.account(SENTINEL_ADDRESS_LABEL).await;
    let (requested, body) = delivering.forgot(&delivered_account.email).await;
    assert_eq!(requested, StatusCode::ACCEPTED, "{body}");
    let delivered_code = delivering.latest_code(&delivered_account.email).await;
    let (status, body) = delivering
        .reset(
            &delivered_account.email,
            &delivered_code,
            REPLACEMENT_PASSWORD,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(
        delivering.deliver().await,
        Delivery::Delivered,
        "drive 5 is the one success among the seven; anything else and the delivered line — the \
         one written a statement after the address was handed over — is not in this buffer"
    );

    // --- Drive 6: a delivery that times out --------------------------------------------------
    // A third app, because the *settings* are the fixture as much as the sender is: a send that
    // never returns is only a timeout against a deadline short enough to reach.
    let gate = GatedNoticeSender::new();
    let timing_out =
        TestApp::with_sender_and_settings(Arc::new(gate.clone()), timeout_settings()).await;
    let timeout_account = timing_out.account(SENTINEL_ADDRESS_LABEL).await;
    let (requested, body) = timing_out.forgot(&timeout_account.email).await;
    assert_eq!(requested, StatusCode::ACCEPTED, "{body}");
    let timeout_code = wait_for_code(&gate.sent, &timeout_account.email).await;
    let (status, body) = timing_out
        .reset(&timeout_account.email, &timeout_code, REPLACEMENT_PASSWORD)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(
        timing_out.deliver().await,
        Delivery::Rescheduled,
        "a send that never returns is a rescheduled notice after {SEND_TIMEOUT_SECS} s; a \
         different outcome means the deadline was not the thing that ended the pass"
    );
    assert_eq!(
        gate.arrived(),
        1,
        "the send has to have been *entered* for the timeout to be a timeout: zero arrivals is \
         a pass that failed before the sender, which writes the same line for another reason"
    );

    // --- Drive 7: a refused SMS send ---------------------------------------------------------
    let (_, provider_url) = a_refused_sms_send().await;

    // The vacuity guards, one per drive, and the reason this test is not a grep over an empty
    // buffer: each log site wrote into *this* buffer, at this level, on this run. A subscriber
    // installed too late, a callsite cached as never-enabled, a drive that silently stopped
    // happening — each satisfies every absence assertion below, and each is caught here.
    //
    // Only the two `notifications/` sites are waited for: their line is written from inside machinery
    // whose own logging is not ordered against the value handed back to this task. Every worker
    // line is written by an awaited pass on this very task and is in the buffer the moment the
    // pass returns.
    wait_for_log(&logs, RELAY_REFUSED_LINE).await;
    wait_for_log(&logs, PROVIDER_REFUSED_LINE).await;

    let logged = logs.contents();
    assert_written(&logged, NOTICE_NOT_SENT_LINE, "drive 2, the refusal");
    assert_written(&logged, BUDGET_SPENT_LINE, "drive 3, the dead-lettering");
    assert_written(&logged, UNDELIVERABLE_LINE, "drive 4, the sweep's WARN");
    assert_written(&logged, SWEPT_LINE, "drive 4, the sweep's INFO");
    assert_written(&logged, NOTICE_DELIVERED_LINE, "drive 5, the delivery");
    assert_written(&logged, TIMED_OUT_FAILURE, "drive 6, the timeout");

    for (sentinel, what) in [
        (SENTINEL_ADDRESS_LABEL, "the recipient's email address"),
        (SENTINEL_NUMBER_DIGITS, "the recipient's phone number"),
        (
            EMAIL_BODY_FRAGMENT,
            "the rendered password-changed email body",
        ),
        (SMS_BODY_FRAGMENT, "the rendered password-changed SMS body"),
        (PROVIDER_BODY_SENTINEL, "the provider's response body"),
        (SENTINEL_SMS_SID, "the provider account identifier"),
        (SENTINEL_SMS_TOKEN, "the provider auth token"),
        (provider_url.as_str(), "the request URL"),
    ] {
        assert!(
            line_containing(&logged, sentinel).is_none(),
            "{what} reached a log line. security.md §2 [HARD] and technical-spec §13's \
             2026-08-03 amendment both forbid it: a log event from this path may carry only \
             fixed text written in this repository. The line is:\n{}",
            line_containing(&logged, sentinel).unwrap_or_default()
        );
    }
    for (code, drive) in [
        (&code, "drive 1's"),
        (&delivered_code, "drive 5's"),
        (&timeout_code, "drive 6's"),
    ] {
        assert!(
            line_carrying_code(&logged, code).is_none(),
            "{drive} reset code reached a log line — security.md §2's never-log list names \
             one-time codes by name. The line is:\n{}\n(if that line is a coincidental \
             six-digit number rather than the code, `line_carrying_code`'s doc says what to do \
             about it)",
            line_carrying_code(&logged, code).unwrap_or_default()
        );
    }

    app.teardown().await;
    delivering.teardown().await;
    timing_out.teardown().await;
}

#[tokio::test]
async fn a_failed_send_carries_no_cause_chain_to_render_on_either_channel() {
    // Criterion 14, which is about the **value** rather than the buffer: `AppError::source_chain`
    // walks `source()` and renders each level's `Display` into one log field, so a cause
    // attached anywhere under a failed send is text that reaches an operator's log without ever
    // being written as a log line.
    //
    // **The chain is empty today, and that is the finding rather than an accident of the
    // fixture.** `AppError::Notify` holds one `&'static str` and no source at all, and
    // `src/core/settings/error.rs`'s variant doc says why in as many words: a cause here would be rendered
    // into a log line, and the two things that would be wrapped are lettre's error (which quotes
    // the recipient back in an SMTP rejection) and `reqwest`'s (whose `Display` ends
    // `" for url (…)"` with the provider account identifier inside it). So `provider_refused`
    // and `relay_refused` classify and drop.
    //
    // Which makes the shape of this test the point. Rendering an empty chain and asserting no
    // sentinel is in it passes vacuously and would pass just as well against a build with no
    // notification code in it at all. So it does three things instead:
    //
    //   1. asserts the **variant and channel** — the value really is the one the criterion is
    //      about, not some other error that happened to arrive;
    //   2. sweeps every sentinel across `Display`, `Debug` **and** the rendered chain, which is
    //      not vacuous: `Display` and `Debug` are non-empty, and the sweep already covers the
    //      chain on the day one exists;
    //   3. asserts the chain **is** empty, as a tripwire. That is a deliberate constraint on the
    //      implementation and its failure message says what to check, because the condition
    //      under which a cause may legitimately be attached is written down in `src/core/settings/error.rs`
    //      and nothing in the type system enforces it.
    let sender = RelayRefusingNoticeSender::new();
    let recipient = unique_email(SENTINEL_ADDRESS_LABEL);
    let (sms_error, provider_url) = a_refused_sms_send().await;

    // Directly, not through the router: the spawned path swallows this value, and the value is
    // what this test is about. The same transport, the same closed port, the same rendered body.
    let mail_error = sender
        .relay
        .send_password_changed(&recipient)
        .await
        .expect_err("a relay on a closed port cannot accept the notice");

    for (channel, error) in [("email", &mail_error), ("sms", &sms_error)] {
        assert!(
            matches!(error, AppError::Notify { channel: got } if *got == channel),
            "expected AppError::Notify {{ channel: {channel:?} }}, got {error:?}"
        );

        let chain = render_source_chain(error);
        let rendered = format!(
            "{error} | {error:?} | {}",
            chain.clone().unwrap_or_default()
        );
        for (sentinel, what) in [
            (SENTINEL_ADDRESS_LABEL, "the recipient's email address"),
            (SENTINEL_NUMBER_DIGITS, "the recipient's phone number"),
            (EMAIL_BODY_FRAGMENT, "the password-changed email body"),
            (SMS_BODY_FRAGMENT, "the password-changed SMS body"),
            (PROVIDER_BODY_SENTINEL, "the provider's response body"),
            (SENTINEL_SMS_SID, "the provider account identifier"),
            (SENTINEL_SMS_TOKEN, "the provider auth token"),
            (provider_url.as_str(), "the request URL"),
        ] {
            assert!(
                !rendered.contains(sentinel),
                "{what} reached the {channel} channel's returned error: {rendered}"
            );
        }

        assert!(
            chain.is_none(),
            "the {channel} channel's failure now carries a cause, and \
             `AppError::source_chain` renders it straight into a log line. `src/core/settings/error.rs`'s \
             `Notify` doc states the one condition under which that is allowed — the cause's \
             `Display` must be fixed text this repository wrote — so: confirm it is (a \
             `lettre::transport::smtp::Error` quotes the recipient back; a `reqwest::Error` \
             renders the request URL, which carries the account identifier), then update this \
             assertion. The sentinel sweep above already covers the chain. The chain renders \
             as: {}",
            chain.unwrap_or_default()
        );
    }
}

// === Correlation ids: the request's span past the response ======================
//
// Spec 2026-09-23-correlation-ids-and-error-metrics, criteria 11, 12 and 13
// (technical-spec §6.1, §6.3). Both read this binary's one buffer, which holds every test's
// lines, so each assertion keys on the response's own `x-request-id` — the one value in the
// buffer unique to that request. A `message_id` or a `user_id` is not: every test here migrates a
// private schema, so both sequences start again at 1 in each.

/// The fixed message `AuthService::spawn_reset_email` writes when the reset message is refused.
///
/// Only [`RelayRefusingResetSender`] reaches it in this binary: every other double here delivers
/// the reset message, because that is how a test reads the code out.
const RESET_EMAIL_NOT_SENT_LINE: &str = "the password-reset email was not sent";

/// The fixed message `AuthService::reset_password` writes at `INFO` once a reset has committed.
const NOTICE_QUEUED_LINE: &str = "the password-changed notice was queued";

/// [`RelayRefusingNoticeSender`] with the **reset message** offered to its relay as well, so the
/// code's own send fails the way production's does against a relay that is not there.
///
/// The three notice doubles deliver the reset message by design, so none of them reaches
/// `spawn_reset_email`'s WARN — the line criterion 11 is about. This one records the message
/// first, as its neighbours record the notice, so the test holds the code it then sweeps for; the
/// refusal is the real `MailTransport` on the closed port the wrapped double already owns.
#[derive(Clone)]
struct RelayRefusingResetSender(RelayRefusingNoticeSender);

#[async_trait]
impl IEmailSender for RelayRefusingResetSender {
    async fn send_password_reset(
        &self,
        to: &str,
        code: &str,
        ttl: StdDuration,
        max_attempts: u32,
    ) -> Result<(), AppError> {
        self.0
            .sent
            .send_password_reset(to, code, ttl, max_attempts)
            .await?;

        self.0
            .relay
            .send_password_reset(to, code, ttl, max_attempts)
            .await
    }

    async fn send_password_changed(&self, to: &str) -> Result<(), AppError> {
        self.0.send_password_changed(to).await
    }
}

/// Whether `line` carries `field` (`name=value`) as a whole whitespace-separated token, so
/// `message_id=1` is not found inside `message_id=12`.
fn carries_field(line: &str, field: &str) -> bool {
    line.split_whitespace().any(|token| token == field)
}

/// Wait until one line carries both `phrase` and `request_id=<request_id>`, and return it.
///
/// Waited for rather than read because the line it hunts is written by a task the response did
/// not wait for. On timeout it prints only the lines carrying `phrase` — fixed text and a
/// `user_id` — rather than the buffer, which holds every fixture address in this binary (see
/// [`assert_written`]).
async fn wait_for_line_under(logs: &common::LogCapture, phrase: &str, request_id: &str) -> String {
    let carried = format!("request_id={request_id}");
    let deadline = std::time::Instant::now() + POLL_TIMEOUT;

    loop {
        let logged = logs.contents();
        if let Some(line) = logged
            .lines()
            .find(|line| line.contains(phrase) && line.contains(&carried))
        {
            return line.to_owned();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no line carrying {phrase:?} carries {carried} within {POLL_TIMEOUT:?}, so the task \
             that wrote it is not running under the request's span. The lines carrying the \
             phrase:\n{}",
            logged
                .lines()
                .filter(|line| line.contains(phrase))
                .collect::<Vec<_>>()
                .join("\n")
        );
        tokio::time::sleep(StdDuration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_refused_reset_email_is_logged_under_the_forgot_password_request_id() {
    // Criterion 11. The WARN comes from the task `forgot-password` spawns and never awaits, after
    // the 202 is already in hand; without the request's span handed to that task, it would carry
    // a `user_id` and nothing a caller could quote.
    //
    // The account carries the log section's sentinel label because this is the one drive in the
    // binary that renders a *reset* message through the real transport, which is the kind of
    // drive that sweep exists to watch. The last loop below is this drive's own share of it.
    let refusing = RelayRefusingResetSender(RelayRefusingNoticeSender::new());
    let app = TestApp::with_sender(Arc::new(refusing.clone())).await;
    let logs = captured_logs();
    let account = app.account(SENTINEL_ADDRESS_LABEL).await;

    let (status, body, request_id) = app.forgot_for_id(&account.email).await;

    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let request_id = request_id.expect("the 202 carries a textual x-request-id");
    let line = wait_for_line_under(&logs, RESET_EMAIL_NOT_SENT_LINE, &request_id).await;
    assert!(
        carries_field(&line, &format!("user_id={}", account.user_id)),
        "the refused send's WARN names the account it was for: {line}"
    );

    let code = refusing
        .0
        .sent
        .latest_reset_code_for(&account.email)
        .expect("the reset message was recorded before the relay refused it");
    let carried = format!("request_id={request_id}");
    let logged = logs.contents();
    for line in logged.lines().filter(|line| line.contains(&carried)) {
        assert!(
            !line.contains(SENTINEL_ADDRESS_LABEL) && line_carrying_code(line, &code).is_none(),
            "a line under the forgot-password request carries the address or the code \
             (security.md §2 [HARD]): {line}"
        );
    }

    app.teardown().await;
}

#[tokio::test]
async fn a_successful_reset_logs_one_queued_line_naming_its_row_under_the_reset_request_id() {
    // Criterion 13's first half: the left side of the join from a request id into the worker's
    // lines, which key on `message_id`. Read the moment the 204 is in hand, with no wait — the
    // line is written on the request's own task, after the commit and before the answer.
    let app = TestApp::new().await;
    let logs = captured_logs();
    let account = app.account("correlated").await;
    let (requested, body) = app.forgot(&account.email).await;
    assert_eq!(requested, StatusCode::ACCEPTED, "{body}");
    let code = app.latest_code(&account.email).await;

    let (status, body, request_id) = app
        .reset_for_id(&account.email, &code, REPLACEMENT_PASSWORD)
        .await;

    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let request_id = request_id.expect("the 204 carries a textual x-request-id");
    let queued = app.queued().await;
    assert_eq!(
        queued.len(),
        1,
        "a successful reset queues exactly one notice"
    );
    let carried = format!("request_id={request_id}");
    let logged = logs.contents();
    let lines: Vec<&str> = logged
        .lines()
        .filter(|line| line.contains(NOTICE_QUEUED_LINE) && line.contains(&carried))
        .collect();
    assert_eq!(
        lines.len(),
        1,
        "one committed reset is one queued line under its request id: {lines:#?}"
    );
    let line = lines[0];
    assert!(
        line.trim_start().starts_with("INFO"),
        "the queued line is INFO, the level production runs at: {line}"
    );
    assert!(
        carries_field(line, &format!("message_id={}", queued[0].outbox_message_id))
            && carries_field(line, &format!("user_id={}", account.user_id)),
        "the queued line names the row the worker will log under, and its account: {line}"
    );

    app.teardown().await;
}

#[tokio::test]
async fn the_worker_pass_after_a_reset_logs_the_message_id_its_queued_line_named() {
    // Criterion 13's second half: the right side of the join. The worker's lines carry no request
    // id — the pass runs under no request — so the operator's step is `message_id=<n>`, read off
    // the queued line. `<n>` is not unique in this buffer (every schema's sequence starts at 1), so
    // the pass runs under a span of this test's own and the line is looked for under it; the span
    // is the test's instrument, not something production has. The delivered line is `DEBUG`
    // (`src/utilities/workflows/worker.rs:736`), so at production's `info` a happy-path join ends at the queued line;
    // the worker's `message_id` lines an `info` filter keeps are the failure ones.
    let app = TestApp::new().await;
    let logs = captured_logs();
    let account = app.account("joined").await;
    let (requested, body) = app.forgot(&account.email).await;
    assert_eq!(requested, StatusCode::ACCEPTED, "{body}");
    let code = app.latest_code(&account.email).await;
    let (status, body, request_id) = app
        .reset_for_id(&account.email, &code, REPLACEMENT_PASSWORD)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let request_id = request_id.expect("the 204 carries a textual x-request-id");
    let carried = format!("request_id={request_id}");
    let joined = logs
        .contents()
        .lines()
        .filter(|line| line.contains(NOTICE_QUEUED_LINE) && line.contains(&carried))
        .find_map(|line| {
            line.split_whitespace()
                .find(|token| token.starts_with("message_id="))
                .map(str::to_owned)
        })
        .expect("the queued line under the reset's id names a message_id");
    let probe = nonce();

    let delivered =
        tracing::Instrument::instrument(app.deliver(), tracing::info_span!("join_probe", probe))
            .await;

    assert_eq!(delivered, Delivery::Delivered);
    let under_probe = format!("join_probe{{probe={probe}}}");
    let logged = logs.contents();
    let pass: Vec<&str> = logged
        .lines()
        .filter(|line| line.contains(&under_probe))
        .collect();
    assert!(
        pass.iter()
            .any(|line| line.contains(NOTICE_DELIVERED_LINE) && carries_field(line, &joined)),
        "the pass that delivered the queued row logs no `{NOTICE_DELIVERED_LINE}` line carrying \
         the queued line's {joined}; the pass's lines were:\n{}",
        pass.join("\n")
    );

    app.teardown().await;
}

/// A cache on a refused port, for the fanout alone (criterion 12). `127.0.0.1:1` is refused at
/// once rather than black-holed, so the publish fails promptly; the test pings it first, because a
/// "dead" handle that answered would make the WARN it waits for never come.
async fn dead_cache() -> RedisHandle {
    RedisHandle::connect(&RedisSettings {
        url: "redis://127.0.0.1:1".to_owned(),
        connect_timeout_secs: 1,
    })
    .await
    .expect("the tolerant connect returns Ok even with no server listening")
}

#[tokio::test]
async fn a_session_revoked_push_that_cannot_fan_out_is_logged_under_the_reset_request_id() {
    // Criterion 12, over a **split** harness, because the spec's "Redis unreachable" cannot mean
    // the whole store: the reset's rate limit reads Redis before anything else and fails closed
    // (D22), so a dead store answers the reset with a 429 and no push ever runs
    // (`tests/password_reset.rs::both_endpoints_refuse_when_the_counter_store_cannot_be_reached`).
    // The limiter keeps the live cache `TestApp` gives it; only the fanout `main.rs` wraps around
    // the registry is built over the dead one, and the auth service is rebuilt to push through
    // it, as `main.rs` builds it.
    let mut app = TestApp::new().await;
    let logs = captured_logs();
    let dead = dead_cache().await;
    assert!(
        dead.ping().await.is_err(),
        "the dead cache answered a ping, so the fanout's publish could land"
    );
    let fanout: Arc<dyn IRealtimePush> = Arc::new(
        RedisFanout::new(Arc::clone(&app.state.registry), dead).expect("the instance id is drawn"),
    );
    app.state.auth = Arc::new(
        AuthService::new(
            app.state.db.clone(),
            Arc::clone(&app.state.settings),
            Arc::clone(&app.sender),
            Arc::clone(&fanout),
        )
        .await
        .expect("build the auth service over the dead fanout"),
    );
    app.state.realtime = fanout;
    app.router = startup::build(app.state.clone()).expect("router builds");
    let account = app.account("fanout-dead").await;
    let (requested, body) = app.forgot(&account.email).await;
    assert_eq!(requested, StatusCode::ACCEPTED, "{body}");
    let code = app.latest_code(&account.email).await;

    let (status, body, request_id) = app
        .reset_for_id(&account.email, &code, REPLACEMENT_PASSWORD)
        .await;

    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "the live limiter admits the reset: {body}"
    );
    let request_id = request_id.expect("the 204 carries a textual x-request-id");
    let line = wait_for_line_under(&logs, FANOUT_NOT_LANDED_LINE, &request_id).await;
    assert!(
        line.trim_start().starts_with("WARN"),
        "the lost publish is a WARN: {line}"
    );

    app.teardown().await;
}

/// The fixed message `RedisHandle::publish` writes at `WARN` when a fanout publish fails.
const FANOUT_NOT_LANDED_LINE: &str = "a realtime fanout publish did not land";
