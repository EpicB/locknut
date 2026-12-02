//! What the two password-reset endpoints disclose — by stopwatch, by log line, and by wire
//! shape (spec 2026-07-26-password-reset-otp §Acceptance criteria; technical-spec §9, §10, §17).
//!
//! The other half of `tests/password_reset.rs`. That file proves the flow *works*; this one
//! proves it says nothing it should not, along the three channels §9 and §10 name and its
//! module doc explicitly leaves here:
//!
//! 1. **Time.** A registered and an unregistered address are indistinguishable by stopwatch on
//!    `forgot-password`, and so are two different failure causes on `reset-password` — measured
//!    the way `tests/auth.rs` measures the unknown-email criterion (interleaved samples,
//!    medians, a property rather than a nanosecond bound).
//! 2. **Logs and bodies.** The six-digit code, the submitted address, and the new password reach
//!    no log line at DEBUG or above and no response body, on any outcome of either endpoint —
//!    202/204, 401, 422, and 429.
//! 3. **Shape.** `insta` snapshots. The two success responses have *no body*, so those pin the
//!    status and the headers instead: an accidentally-added field is exactly what would reopen
//!    §9, and a snapshot over an empty body would not notice one arriving. The 401 and 422
//!    envelopes snapshot normally.
//!
//! ## Why this is its own binary
//!
//! Two reasons, both structural rather than stylistic.
//!
//! **The floor is the real one here.** `tests/password_reset.rs` lowers
//! `password_reset_min_duration_ms` to 25 ms because it drives well over a hundred held
//! responses; every app in this file is built at [`common::mock_settings`]'s **production
//! default of 250 ms**, which [`disclosure_settings`] deliberately does not touch and
//! [`the_production_floor_is_what_these_tests_measure`] asserts by value. Measuring parity
//! against a floor a test lowered for its own convenience would be measuring the harness.
//!
//! **The log capture has to be first.** `tracing` caches per-callsite interest against the
//! *global* dispatcher, so a callsite first reached with no subscriber installed caches "never
//! enabled" for the whole process (`tests/access_log.rs` states this in full). The capture must
//! therefore be installed before the first request any test in the binary makes, which
//! [`TestApp::new`] does through [`log_capture`]. A process to itself also keeps the buffer
//! small enough that a failure prints something a person can read.
//!
//! The buffer is process-wide and shared with every test here, which is why the scan looks for
//! **this test's own** unique secrets rather than for a pattern: another test's lines are noise
//! it must survive, not a false positive it can produce.
//!
//! ## Isolation
//!
//! D26, as `tests/auth.rs` and `tests/password_reset.rs` do it: a private Postgres schema per
//! test with **this file's own prefix** — deliberately not a `test_reset_` one, because that
//! file's sweep parses the segment after its prefix as a timestamp and would read
//! `test_reset_disclosure_…` as debris from the epoch and drop a live schema out from under a
//! run. Each test also gets **its own address**: the per-recipient counter `rl:mail:{email}`
//! lives in a shared Redis that outlives the process, so two tests sharing an address would
//! spend each other's budget.
//!
//! **No SMTP server is required**, here or anywhere in the slice: the only sender in the
//! assembled state is the in-process [`common::CapturingEmailSender`] (technical-spec §8). There
//! is no `#[ignore]` in this file and no condition under which a test here is skipped.

mod common;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration as StdDuration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request, StatusCode, header};
use http_body_util::BodyExt;
use rust_backend::core::settings::config::Settings;
use rust_backend::migrations::Migrator;
use rust_backend::web::startup;
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement,
};
use sea_orm_migration::MigratorTrait;
use serde_json::{Value, json};
use tower::ServiceExt;
use tracing::Level;

// === Harness ===================================================================

/// The name every per-test schema starts with — this file's own. It must not begin with
/// `test_reset_`: `tests/password_reset.rs`'s sweep strips that prefix and parses what follows
/// as a creation timestamp, so a longer name sharing it parses as 0 and is dropped as stale
/// while it is still in use.
const SCHEMA_PREFIX: &str = "test_disclose_";

/// How old a leftover schema must be before the sweep drops it. Comfortably longer than a whole
/// `cargo test` run, so a concurrently running suite's live schemas are never taken out from
/// under it, and short enough that the next run cleans up after a crashed one.
const STALE_SCHEMA_SECS: u64 = 600;

/// The password every fixture account is registered with, and the "old password" the reset
/// replaces. Distinctive enough that a leak scan matching it cannot be matching something
/// incidental.
const FIXTURE_PASSWORD: &str = "correct-horse-battery-staple";

/// The replacement a reset sets. Distinct from [`FIXTURE_PASSWORD`] in a way no substring match
/// could confuse, and never expected in a body or a log line.
const REPLACEMENT_PASSWORD: &str = "a-brand-new-passphrase-entirely";

/// The response-time floor every app in this file runs at, in milliseconds — the production
/// default carried by `common::mock_settings`, restated here only so the timing assertions can
/// name it. [`the_production_floor_is_what_these_tests_measure`] pins the two together, so a
/// change to the default fails there rather than silently loosening every bound below.
const FLOOR_MS: u64 = 250;

/// [`FLOOR_MS`] as a duration.
const FLOOR: StdDuration = StdDuration::from_millis(FLOOR_MS);

/// A rate-limit budget no test in this file can reach, for the dimensions a given test is not
/// about. The limiter is real throughout; this is how it is kept from being what refuses a
/// request a test expects to land.
const UNREACHABLE_BUDGET: u32 = 10_000;

/// How long a "nothing was delivered" or "the send has landed" wait gives the detached send.
/// Orders of magnitude longer than a `tokio::spawn` needs to reach a `Mutex` in this process.
const CODE_TIMEOUT: StdDuration = StdDuration::from_secs(5);

/// Distinguishes concurrently-running tests within one process.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// The process-wide log buffer, installed as the global `tracing` subscriber the first time a
/// [`TestApp`] is built.
static LOGS: OnceLock<common::LogCapture> = OnceLock::new();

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

/// An email nobody else will use, with this file's own prefix (D26).
fn unique_email(label: &str) -> String {
    format!("disclose-{label}-{}@example.com", nonce())
}

/// A peer address nobody else will use, so the `rl:src:{endpoint}:{ip}` counters behind it are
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

/// A six-digit code that is **not** `code`, derived from it rather than picked — the generator
/// draws uniformly over all 10⁶ values, so any hard-coded guess collides with the real code once
/// in a million runs.
fn a_different_code(code: &str) -> String {
    let value: u32 = code.parse().expect("a six-digit code parses as a number");

    format!("{:06}", (value + 1) % 1_000_000)
}

/// The global log subscriber, installed exactly once per process (module doc).
///
/// **DEBUG**, because the non-leakage criterion is about any log line and DEBUG is the lowest
/// level application code emits — `AppError`'s 4xx branch logs the 401, the 422, and the 429
/// there, which is precisely where a submitted address would most plausibly appear.
///
/// **`without_time`**, and that is load-bearing rather than tidiness: the default timestamp ends
/// in a six-digit microsecond field, which a scan for a six-digit code would match by chance
/// roughly once in a few thousand runs. Dropping it removes the only six-digit run the format
/// itself emits, so the code scan can be a plain substring test — the strictest form — instead of
/// a weakened one that only fails on a delimited match. Nothing about the *application's* output
/// changes.
///
/// What remains is a handful of digit runs in the migrator's own INFO lines (`m20260726_000004`
/// and friends), so a drawn code of `000004` or `260726` would fail the scan for no reason. That
/// is a couple of dozen values out of 10⁶ — worth knowing about when a failure names a code that
/// looks like a date, and not worth weakening the scan for.
fn log_capture() -> &'static common::LogCapture {
    LOGS.get_or_init(|| {
        let capture = common::LogCapture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(capture.clone())
            .with_max_level(Level::DEBUG)
            .with_ansi(false)
            .without_time()
            .finish();
        tracing::subscriber::set_global_default(subscriber)
            .expect("no subscriber has been installed in this binary yet");
        capture
    })
}

/// Settings for this binary: the shared inert defaults with every rate-limit dimension lifted out
/// of the way, the attempt budget lifted with them, and the KDF at a test cost.
///
/// **`password_reset_min_duration_ms` is deliberately untouched** — it stays at the production
/// 250 ms, which is the whole subject of the timing tests (module doc).
fn disclosure_settings() -> Settings {
    let mut settings = common::mock_settings();

    settings.auth.rate_per_account_max_attempts = UNREACHABLE_BUDGET;
    settings.auth.rate_per_account_window_secs = 60;
    settings.auth.rate_per_source_max_attempts = UNREACHABLE_BUDGET;
    settings.auth.rate_per_source_window_secs = 60;
    settings.auth.rate_per_recipient_max_attempts = UNREACHABLE_BUDGET;
    settings.auth.rate_per_recipient_window_secs = 60;

    // The wrong-code timing series presents a wrong guess many times against one live code, and
    // a spent budget is a *different* failure cause with different work behind it. Lifting the
    // budget keeps every sample on the branch the test is measuring.
    settings.auth.otp_max_attempts = UNREACHABLE_BUDGET;

    // The escalating backoff lifted for the same reason (spec 2026-07-26-escalating-auth-
    // backoff), and it bites on the same series: it counts deliberate **failures** rather than
    // attempts, and [`reset_password_answers_two_different_failure_causes_in_the_same_time`]
    // presents twelve wrong codes from one source to show that two 401 causes cost the same.
    // At the production threshold of ten the tail of that series would be refused with a 429 —
    // a third failure cause, carrying none of the work the test is timing. The **account**
    // threshold stays at its production value: `reset-password` reports failures to the source
    // and never to the account (D33), so nothing in this file can move it.
    settings.auth.backoff_source_failure_threshold = UNREACHABLE_BUDGET;

    // Below the production cost and well above the 8 KiB floor `tests/rate_limit.rs` uses: the
    // reset's success path runs one Argon2 hash, and production parameters would add minutes
    // across this file for no coverage.
    settings.auth.argon2_memory_kib = 8_192;
    settings.auth.argon2_iterations = 2;

    settings
}

/// The same, with two counters set low enough to trip — the only way to drive a 429 out of each
/// endpoint on its own dimension.
///
/// Source **2** and recipient **1**, which is the one combination that reaches both refusals:
/// `forgot-password` charges source then recipient, so its second request passes the source
/// check and is refused on the mailbox (the dimension whose key *contains the address*, and
/// therefore the one worth watching a log line for). `reset-password` charges only the source,
/// against its own key segment, so its third request is refused there.
fn throttled_settings() -> Settings {
    let mut settings = disclosure_settings();

    settings.auth.rate_per_source_max_attempts = 2;
    settings.auth.rate_per_recipient_max_attempts = 1;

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
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_disclose\_%'",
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

/// One test's world: a private schema, the real router over it, the sink the issued code is read
/// out of, and the process-wide log buffer.
struct TestApp {
    router: Router,
    conn: DatabaseConnection,
    schema: String,
    source: SocketAddr,
    sent: common::CapturingEmailSender,
    logs: &'static common::LogCapture,
}

impl TestApp {
    /// A migrated private schema and the assembled router over it, at [`disclosure_settings`]
    /// and a live Redis.
    async fn new() -> Self {
        Self::with_settings(disclosure_settings()).await
    }

    /// The same, at caller-chosen settings — for the test that is about a threshold.
    ///
    /// One connection serves as both the admin connection and the application pool: `SET
    /// search_path` to a schema that does not exist yet is legal in Postgres, so the pool can be
    /// opened before the `CREATE SCHEMA` its own connection then runs.
    async fn with_settings(settings: Settings) -> Self {
        let logs = log_capture();
        let schema = unique_schema();

        let mut options = ConnectOptions::new(common::test_database_url());
        options
            .set_schema_search_path(schema.clone())
            .max_connections(4)
            .min_connections(1)
            // Matches `persistence::context::pool`, which sets it from `statement_logging` (false in the committed
            // tomls), and keeps the log scan honest: SQL text in the log would be production
            // behaviour only if an operator turned it on.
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
        let state = common::app_state_with_sender(
            settings,
            conn.clone(),
            common::test_cache().await,
            Arc::new(sent.clone()),
        )
        .await;
        let router = startup::build(state).expect("router builds");

        Self {
            router,
            conn,
            schema,
            source: unique_source(),
            sent,
            logs,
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
        let (status, _headers, body) = self.send_full(path, body).await;
        (status, body)
    }

    /// The same, keeping the response headers — what the two empty-bodied success responses are
    /// snapshotted on, since there is no body to snapshot.
    async fn send_full(&self, path: &str, body: String) -> (StatusCode, HeaderMap, String) {
        let mut request = Request::builder()
            .method("POST")
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))
            .expect("a valid request");
        // The server path installs `ConnectInfo` with `into_make_service_with_connect_info`
        // (`main.rs`), which `oneshot` does not run; the extractor reads it out of the request
        // extensions either way.
        request.extensions_mut().insert(ConnectInfo(self.source));

        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("the router responds");

        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("the body collects")
            .to_bytes();

        (
            status,
            headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        )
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

    /// A registered account — the fixture every test that needs a *known* address starts from.
    async fn account(&self, label: &str) -> String {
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

        email
    }

    /// The code most recently mailed to `email`, waiting for the detached send to land.
    ///
    /// # Panics
    /// Panics after [`CODE_TIMEOUT`] with what the sink *did* hold, so "the send never happened"
    /// and "it went to a different address" read as themselves.
    async fn latest_code(&self, email: &str) -> String {
        let deadline = Instant::now() + CODE_TIMEOUT;

        loop {
            if let Some(code) = self.sent.latest_reset_code_for(email) {
                return code;
            }
            assert!(
                Instant::now() < deadline,
                "no code was delivered to {email} within {CODE_TIMEOUT:?}; the sink holds {:?}",
                self.sent.captured_resets()
            );
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    }
}

/// A response body as JSON. Panics with the body when it is not JSON, so a surprise reads as
/// itself rather than as a parse failure.
fn parse(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or_else(|error| panic!("body is not JSON ({error}): {body}"))
}

/// The middle sample of a series — robust to the one outlier a shared CI box produces.
fn median(mut samples: Vec<StdDuration>) -> StdDuration {
    samples.sort_unstable();
    samples[samples.len() / 2]
}

/// A response rendered as the three things a client can see when there is no body: the status,
/// every header but the per-request `x-request-id` — asserted present first, then left out —
/// and the body's length.
///
/// Headers are sorted so the snapshot does not churn on `HeaderMap` iteration order, and the
/// body's length is included rather than its text because **the contract under test is that
/// there is none** (technical-spec §10). A field arriving in either success response — the
/// change that would reopen §9 — shows up here as a non-zero length and a `content-type`, and
/// there is no other assertion in the suite that would notice.
fn wire(status: StatusCode, headers: &HeaderMap, body: &str) -> String {
    let mut lines = vec![format!(
        "{} {}",
        status.as_u16(),
        status.canonical_reason().unwrap_or("")
    )];

    // The one header that differs on every response by design (correlation-ids spec §5
    // criterion 10): asserted here, on every response any caller renders, to be present exactly
    // once, and then left out of the rendering so an identity between two responses still holds.
    assert_eq!(
        headers.get_all("x-request-id").iter().count(),
        1,
        "the response does not carry exactly one x-request-id"
    );

    let mut rendered: Vec<String> = headers
        .iter()
        .filter(|(name, _)| name.as_str() != "x-request-id")
        .map(|(name, value)| format!("{name}: {}", value.to_str().unwrap_or("<not valid UTF-8>")))
        .collect();
    rendered.sort();
    lines.extend(rendered);

    lines.push(format!("body: {} bytes", body.len()));
    lines.join("\n")
}

// === The response-time floor ===================================================

#[tokio::test]
async fn the_production_floor_is_what_these_tests_measure() {
    // The one assertion the two timing tests depend on and cannot make themselves: that the app
    // they build really does hold responses for the production 250 ms, rather than for whatever
    // a harness lowered it to. `tests/password_reset.rs` lowers this field to 25 ms for its own
    // hundred-plus held responses; if that lowering ever migrated into `mock_settings`, every
    // bound below would loosen by a factor of ten in silence and this is what fails instead.
    let settings = disclosure_settings();

    assert_eq!(
        u64::from(settings.auth.password_reset_min_duration_ms),
        FLOOR_MS,
        "the disclosure suite must run at the production floor (technical-spec §9)"
    );
}

#[tokio::test]
async fn forgot_password_answers_a_registered_and_an_unregistered_address_in_the_same_time() {
    // The enumeration criterion's timing half on `forgot-password` (technical-spec §9), measured
    // the way `tests/auth.rs` measures sign-in's: interleaved samples so a machine that gets busy
    // mid-run slows both series equally, and medians so one outlier from a shared box does not
    // decide the result.
    //
    // The assertion is about the property, not a nanosecond bound. The registered branch does an
    // account lookup, a `BEGIN`/supersede/insert/`COMMIT`, and a code generation; the unregistered
    // branch stops at the lookup. That difference is single-digit milliseconds locally and is
    // exactly what the 250 ms floor is sized to swallow, so what is asserted is that the two
    // medians differ by **far less than the floor** — under a fifth of it.
    //
    // What would make this fire: `hold_until` removed from either branch or applied only where
    // work happened (the spread jumps to roughly the whole floor); the send awaited instead of
    // spawned, which puts variable relay latency on the registered branch alone; or either
    // branch growing work that outruns the floor, at which point §9's "keeps holding as long as
    // the branch stays under the floor" has stopped being true and the value needs revisiting.
    const SAMPLES: usize = 5;

    let app = TestApp::new().await;
    let registered = app.account("timing-forgot").await;

    // Warm the pool, the limiter's connection, and the timer so the first sample is not paying
    // setup that only one branch would see.
    let _ = app.forgot(&registered).await;
    let _ = app.forgot(&unique_email("timing-forgot-warm")).await;

    let mut known = Vec::with_capacity(SAMPLES);
    let mut absent = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let started = Instant::now();
        let (status, _) = app.forgot(&registered).await;
        known.push(started.elapsed());
        assert_eq!(status, StatusCode::ACCEPTED);

        let started = Instant::now();
        let (status, _) = app.forgot(&unique_email("timing-forgot")).await;
        absent.push(started.elapsed());
        assert_eq!(status, StatusCode::ACCEPTED);
    }

    let known = median(known);
    let absent = median(absent);
    let spread = known.abs_diff(absent);

    assert!(
        known >= FLOOR && absent >= FLOOR,
        "both branches must pay the floor, or there is nothing equalising them; \
         got {known:?} registered / {absent:?} unregistered against a {FLOOR:?} floor"
    );
    assert!(
        spread * 5 < FLOOR,
        "a registered and an unregistered address must be indistinguishable by stopwatch: \
         {known:?} against {absent:?} is a spread of {spread:?}, which is not far below the \
         {FLOOR:?} floor that is supposed to hide the difference"
    );
    assert!(
        known < FLOOR * 3 && absent < FLOOR * 3,
        "a branch whose own work approaches the floor is no longer equalised by it (§9); \
         got {known:?} registered / {absent:?} unregistered"
    );

    app.teardown().await;
}

#[tokio::test]
async fn reset_password_answers_two_different_failure_causes_in_the_same_time() {
    // The same criterion on `reset-password`, where §9 narrows it: only *failures* need to be
    // indistinguishable from each other, because a 204 reveals nothing a 204 has not already
    // revealed. Two of the six causes, chosen because they are the pair that differ most in
    // work: a wrong code against a live one goes on into `charge_attempt_and_consume_match` and
    // its transaction, while an address that belongs to no account stops at the lookup.
    //
    // Both answer 401 `INVALID_OTP`, so the body cannot tell them apart (that is
    // `tests/password_reset.rs`'s assertion); this is the clock's half of the same statement.
    // What would make it fire is what would make the test above fire, plus a `hold_until` that
    // covered the service call but not `validated`.
    const SAMPLES: usize = 5;

    let app = TestApp::new().await;
    let registered = app.account("timing-reset").await;

    let (status, body) = app.forgot(&registered).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let code = app.latest_code(&registered).await;
    let wrong = a_different_code(&code);

    // Warm both paths. The attempt budget is lifted (`disclosure_settings`), so every wrong
    // guess below stays on the live-code branch instead of falling through to a spent one.
    let _ = app.reset(&registered, &wrong, REPLACEMENT_PASSWORD).await;
    let _ = app
        .reset(
            &unique_email("timing-reset-warm"),
            &wrong,
            REPLACEMENT_PASSWORD,
        )
        .await;

    let mut wrong_code = Vec::with_capacity(SAMPLES);
    let mut unknown_address = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let started = Instant::now();
        let (status, _) = app.reset(&registered, &wrong, REPLACEMENT_PASSWORD).await;
        wrong_code.push(started.elapsed());
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let started = Instant::now();
        let (status, _) = app
            .reset(&unique_email("timing-reset"), &wrong, REPLACEMENT_PASSWORD)
            .await;
        unknown_address.push(started.elapsed());
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    let wrong_code = median(wrong_code);
    let unknown_address = median(unknown_address);
    let spread = wrong_code.abs_diff(unknown_address);

    assert!(
        wrong_code >= FLOOR && unknown_address >= FLOOR,
        "both failure causes must pay the floor; got {wrong_code:?} wrong-code / \
         {unknown_address:?} unknown-address against a {FLOOR:?} floor"
    );
    assert!(
        spread * 5 < FLOOR,
        "two failure causes must be indistinguishable by stopwatch: {wrong_code:?} against \
         {unknown_address:?} is a spread of {spread:?}, which is not far below the {FLOOR:?} \
         floor that is supposed to hide the difference"
    );
    assert!(
        wrong_code < FLOOR * 3 && unknown_address < FLOOR * 3,
        "a failure path whose own work approaches the floor is no longer equalised by it (§9); \
         got {wrong_code:?} / {unknown_address:?}"
    );

    app.teardown().await;
}

// === Non-leakage ===============================================================

#[tokio::test]
async fn no_code_address_or_new_password_reaches_a_body_or_a_log_line_on_any_path() {
    // security §2 [HARD] names OTP codes and passwords on the never-log list, and technical-spec
    // §11 adds the submitted address: it is PII, and a log line carrying it is the same
    // enumeration surface the empty 202 exists to close.
    //
    // Every outcome either endpoint has is driven once — 202, 204, 401, 422, and 429 on both
    // dimensions — because a leak on the rare path is the one nobody looks for. The scan then
    // runs over the whole process buffer at DEBUG, which is the level `AppError` logs its 4xx
    // rejections at.
    let app = TestApp::new().await;
    let email = app.account("leakage").await;

    let (accepted, accepted_body) = app.forgot(&email).await;
    let code = app.latest_code(&email).await;
    let wrong = a_different_code(&code);

    // 422 on each endpoint, each carrying the real address and — on the reset — the real new
    // password, so a validation failure that echoed or logged what it rejected is caught.
    let (forgot_422, forgot_422_body) = app.forgot(&format!("{email} and {email}")).await;
    let (reset_422, reset_422_body) = app.reset(&email, "12345", REPLACEMENT_PASSWORD).await;

    let (rejected, rejected_body) = app.reset(&email, &wrong, REPLACEMENT_PASSWORD).await;
    let (reset, reset_body) = app.reset(&email, &code, REPLACEMENT_PASSWORD).await;

    // The 429s need their own app: this one's budgets are lifted so nothing else here is refused
    // by accident. `throttled_settings` explains the two thresholds.
    let throttled = TestApp::with_settings(throttled_settings()).await;
    let throttled_email = unique_email("leakage-throttled");
    let (first_forgot, _) = throttled.forgot(&throttled_email).await;
    let (recipient_429, recipient_429_body) = throttled.forgot(&throttled_email).await;
    let (_, _) = throttled
        .reset(&throttled_email, &wrong, REPLACEMENT_PASSWORD)
        .await;
    let (_, _) = throttled
        .reset(&throttled_email, &wrong, REPLACEMENT_PASSWORD)
        .await;
    let (source_429, source_429_body) = throttled
        .reset(&throttled_email, &wrong, REPLACEMENT_PASSWORD)
        .await;

    assert_eq!(accepted, StatusCode::ACCEPTED, "{accepted_body}");
    assert_eq!(forgot_422, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(reset_422, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(rejected, StatusCode::UNAUTHORIZED, "{rejected_body}");
    assert_eq!(reset, StatusCode::NO_CONTENT, "{reset_body}");
    assert_eq!(first_forgot, StatusCode::ACCEPTED);
    assert_eq!(
        recipient_429,
        StatusCode::TOO_MANY_REQUESTS,
        "the second request for one mailbox must be refused: {recipient_429_body}"
    );
    assert_eq!(
        source_429,
        StatusCode::TOO_MANY_REQUESTS,
        "the third reset from one source must be refused: {source_429_body}"
    );

    let secrets = [
        ("the delivered code", code.clone()),
        ("the wrong code that was submitted", wrong.clone()),
        ("the submitted address", email.clone()),
        ("the throttled address", throttled_email.clone()),
        ("the new password", REPLACEMENT_PASSWORD.to_owned()),
        ("the old password", FIXTURE_PASSWORD.to_owned()),
    ];

    for (outcome, body) in [
        ("202", &accepted_body),
        ("422 on forgot-password", &forgot_422_body),
        ("422 on reset-password", &reset_422_body),
        ("401", &rejected_body),
        ("204", &reset_body),
        ("429 on the recipient dimension", &recipient_429_body),
        ("429 on the source dimension", &source_429_body),
    ] {
        for (what, secret) in &secrets {
            assert!(
                !body.contains(secret.as_str()),
                "{what} came back in the {outcome} body: {body}"
            );
        }
    }

    let logged = app.logs.contents();
    // Proof the capture is live. Without it every assertion below would pass against an empty
    // buffer — the classic vacuous log test.
    assert!(
        logged.contains("finished processing request"),
        "nothing was captured, so the scan below proves nothing:\n{logged}"
    );
    assert!(
        logged.contains("/api/auth/reset-password"),
        "the reset requests reached no log line, so the scan below proves nothing:\n{logged}"
    );

    for (what, secret) in &secrets {
        assert!(
            !logged.contains(secret.as_str()),
            "{what} reached a log line:\n{logged}"
        );
    }

    throttled.teardown().await;
    app.teardown().await;
}

// === Wire shape ================================================================

#[tokio::test]
async fn an_accepted_reset_request_answers_202_with_no_body() {
    // The 202's whole contract (technical-spec §10). There is no response DTO, so the snapshot
    // pins the status and the headers: a `content-type` and a non-zero length appearing here is
    // an added field, and an added field is a value that can differ between the registered and
    // the unregistered branch — which is §9 reopened.
    let app = TestApp::new().await;
    let email = app.account("snapshot-202").await;

    let (status, headers, body) = app
        .send_full(
            "/api/auth/forgot-password",
            json!({ "email": email }).to_string(),
        )
        .await;

    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    insta::assert_snapshot!(wire(status, &headers, &body), @r###"
    202 Accepted
    access-control-expose-headers: x-request-id
    content-length: 0
    referrer-policy: no-referrer
    strict-transport-security: max-age=31536000
    vary: origin
    x-content-type-options: nosniff
    body: 0 bytes
    "###);

    app.teardown().await;
}

#[tokio::test]
async fn a_completed_reset_answers_204_with_no_body() {
    // The same for the reset itself, and the same reason — plus one more: 204 rather than 200
    // with a token pair (§14 decision 8), which a snapshot showing a zero-length body is the
    // cheapest possible statement of.
    let app = TestApp::new().await;
    let email = app.account("snapshot-204").await;

    let (accepted, accepted_body) = app.forgot(&email).await;
    assert_eq!(accepted, StatusCode::ACCEPTED, "{accepted_body}");
    let code = app.latest_code(&email).await;

    let (status, headers, body) = app
        .send_full(
            "/api/auth/reset-password",
            json!({ "email": email, "code": code, "newPassword": REPLACEMENT_PASSWORD })
                .to_string(),
        )
        .await;

    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    insta::assert_snapshot!(wire(status, &headers, &body), @r###"
    204 No Content
    access-control-expose-headers: x-request-id
    content-length: 0
    referrer-policy: no-referrer
    strict-transport-security: max-age=31536000
    vary: origin
    x-content-type-options: nosniff
    body: 0 bytes
    "###);

    app.teardown().await;
}

#[tokio::test]
async fn a_rejected_code_answers_the_pinned_invalid_otp_envelope() {
    // The one 401 all six rejection causes collapse onto (technical-spec §11). Snapshotted
    // rather than only compared to a literal because a snapshot fails on a *added* field too —
    // an `attempts_remaining` or a `reason`, either of which would turn one opaque answer back
    // into an oracle.
    let app = TestApp::new().await;
    let email = app.account("snapshot-401").await;

    let (status, body) = app.reset(&email, "000000", REPLACEMENT_PASSWORD).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    insta::assert_json_snapshot!(parse(&body), @r###"
    {
      "error": {
        "code": "INVALID_OTP",
        "message": "invalid one-time code"
      }
    }
    "###);

    app.teardown().await;
}

#[tokio::test]
async fn a_malformed_reset_body_answers_the_pinned_validation_envelope() {
    // The 422 envelope, driven by a five-digit code — rejected at the DTO boundary before any
    // attempt is charged. The field that failed goes to the log and nowhere else, which is the
    // property this snapshot pins: the body names no field, echoes no submitted value.
    let app = TestApp::new().await;
    let email = app.account("snapshot-422").await;

    let (status, body) = app.reset(&email, "12345", REPLACEMENT_PASSWORD).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    insta::assert_json_snapshot!(parse(&body), @r###"
    {
      "error": {
        "code": "VALIDATION",
        "message": "validation failed"
      }
    }
    "###);

    app.teardown().await;
}
