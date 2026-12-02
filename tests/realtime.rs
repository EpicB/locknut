//! The realtime slice at the **router tier**: a real server, a real WebSocket client, a real
//! Postgres and a real Redis (spec 2026-08-03-realtime-websocket-push, criteria 1–8, 18–21,
//! 25–31, 38; technical-spec §18). **Bare `§` references are to that technical spec.**
//!
//! Everything here is driven over a socket that a browser could have opened. Nothing is faked:
//! the registry is the real [`ConnectionRegistry`], the push seam is that same registry behind
//! `Arc<dyn IRealtimePush>`, the token is signed with the app's own key, and the close frames are
//! read off the wire by a client that had to complete an RFC 6455 handshake to get them. The one
//! seam that would otherwise leave the machine is the mail relay, exactly as `tests/auth.rs` and
//! `tests/password_reset.rs` arrange it (password-reset technical-spec §8).
//!
//! **One test substitutes a second seam, and only its latency.** Criterion 27 needs a push that
//! blocks, which the registry cannot do by construction, so
//! [`a_reset_answers_the_same_with_a_live_socket_attached`] builds its state over [`StalledPush`]
//! — the real registry behind a delay. The delivery it eventually performs is the product's own;
//! see that type's doc for why a delay is the honest shape rather than an invented one.
//!
//! ## Isolation is by schema, not by transaction (D26)
//!
//! For the reasons `tests/auth.rs` states in full: the state holds a [`RepositoryFactory`] over a
//! pooled connection, several tests need more than one request genuinely in flight, and the reset
//! service opens its own transaction (D17) — an inner `COMMIT` on a connection already inside a
//! test transaction would commit the outer one. So each test gets a **private Postgres schema**
//! with this file's own prefix, the real [`Migrator`] applied inside it, and `DROP SCHEMA …
//! CASCADE` at the end, plus a sweep of same-prefix debris a panicking test left behind. Nothing
//! lands in `public`, which `tests/migrations.rs` requires to stay unmigrated.
//!
//! ## Short configured values, never the defaults (§18)
//!
//! A test that sleeps for a production default is a test somebody deletes. Every realtime number
//! this file depends on is overwritten on the [`Settings`] [`common::mock_settings`] returns
//! before the state is built: [`FAST_HEARTBEAT`] where a heartbeat is the subject,
//! [`SLOW_HEARTBEAT`] where a heartbeat would only be noise in a read window, [`GRACE`] for the
//! drain, and a four-connection cap. The committed defaults — thirty seconds, eight, five — are
//! never what any assertion here waits for.
//!
//! ## Ordering and eventual state, never an instant (§19 risk 3)
//!
//! The machine running this may be loaded, so nothing here asserts that something happened *at* a
//! moment. Where a bound matters it is asserted in the direction load cannot fake: load can only
//! **delay**, so a lower bound ("not reaped before two intervals") is exact and the matching upper
//! bound is generous, and every wait is a bounded poll (see [`settle_until`]) rather than a fixed
//! sleep followed by a single hopeful read.
//!
//! ## The peer address is `127.0.0.1`, deliberately unlike the other suites
//!
//! `tests/auth.rs`, `tests/password_reset.rs` and `tests/rate_limit.rs` inject a unique
//! documentation address through `ConnectInfo` because they drive the router with `oneshot`. This
//! file drives a **real server**, so the peer address is the loopback one the kernel assigns and
//! cannot be chosen. That is safe because every source-keyed budget is lifted to
//! [`UNREACHABLE_BUDGET`] over a short window here, and because no other suite uses the loopback
//! address — so this file can neither be refused by a counter another suite spent nor spend one
//! another suite reads.
//!
//! ## One global `tracing` subscriber, installed for the whole binary
//!
//! Criterion 7 is a statement about log lines, so this file captures them — and a capture only
//! works as the **global** subscriber, installed before the first request any test here makes.
//! `tracing` caches per-callsite interest against the global dispatcher, so a callsite first
//! reached with no subscriber caches "never enabled" and a subscriber added afterwards never sees
//! it. [`log_capture`] is therefore called from [`TestApp::assemble`] — the one funnel every app
//! in this file is built through — behind a [`OnceLock`], so whichever test runs first installs
//! it and the rest join it.
//!
//! **That changes the whole binary, not one test.** Every test here now runs with logging on at
//! TRACE, formatted into an in-process buffer that lives for the life of the process. Nothing
//! reaches stderr and only [`no_log_line_carries_the_token_across_upgrade_refusal_push_or_shutdown`]
//! reads the buffer, but every test pays the formatting, and the buffer holds every line every
//! test produced — which is why that scan looks for **this test's own** sentinels rather than for
//! a pattern: another test's lines are noise it must survive, not a false positive it can produce.
//!
//! ## What this file deliberately does not cover
//!
//! Criteria 9–17 (fanout, cap, multi-instance), 22–24 (backpressure) and 32–37 (the
//! not-regressed set) are other boxes'. There is no `#[ignore]` anywhere in this file and no
//! condition under which a test here is skipped (CLAUDE rule 10).
//!
//! [`RepositoryFactory`]: rust_backend::infrastructure::persistence::RepositoryFactory
//! [`OnceLock`]: std::sync::OnceLock

mod common;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use axum::http::StatusCode;
use axum::http::header::SEC_WEBSOCKET_PROTOCOL;
use chrono::Duration as ChronoDuration;
use futures_util::StreamExt;
use rust_backend::core::entities::user;
use rust_backend::core::enums::UserRole;
use rust_backend::core::notifications::email::IEmailSender;
use rust_backend::core::services::general::auth::IAuthService;
use rust_backend::core::settings::config::Settings;
use rust_backend::core::settings::session::SessionContext;
use rust_backend::core::utilities::realtime::IRealtimePush;
use rust_backend::infrastructure::persistence::{Q, RepositoryFactory};
use rust_backend::migrations::Migrator;
use rust_backend::utilities::realtime::{
    CLOSE_GOING_AWAY, CLOSE_SESSION_REVOKED, CLOSE_TOKEN_EXPIRED, CloseCode, ConnectionRegistry,
    RealtimeMessage,
};
use rust_backend::web::controllers::ws::REALTIME_SUBPROTOCOL;
use rust_backend::web::extensions::jwt;
use rust_backend::web::startup;
use sea_orm::{
    ColumnTrait, ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection,
    IntoActiveModel, Statement,
};
use sea_orm_migration::MigratorTrait;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::http::Request as HandshakeRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tracing::Level;

// === Harness ===================================================================

/// The name every per-test schema starts with — this file's own, distinct from every other
/// suite's, so the sweeps can never collect each other's live schemas. Also the sweep's `LIKE`
/// pattern, so it must not collide with anything a human would create.
const SCHEMA_PREFIX: &str = "test_realtime_";

/// How old a leftover schema must be before the sweep drops it. Comfortably longer than a whole
/// `cargo test` run, so a concurrently running suite's live schemas are never taken out from
/// under it, and short enough that the next run cleans up after a crashed one.
const STALE_SCHEMA_SECS: u64 = 600;

/// The heartbeat interval for the tests that are *about* the heartbeat (criteria 18–21).
///
/// One second, which is the smallest the configuration can express, so the reap lands at
/// `interval × (misses + 1)` = three seconds rather than the ninety the committed default gives.
const FAST_HEARTBEAT: Duration = Duration::from_secs(1);

/// The heartbeat interval everywhere else.
///
/// Ten seconds: short enough not to be the committed default, long enough that a read window of a
/// second or two contains no server ping at all — which is what lets "nothing arrived" mean
/// nothing rather than "nothing except a ping". At this interval a reap cannot happen inside any
/// window this file waits on either, since it would take thirty seconds.
const SLOW_HEARTBEAT: Duration = Duration::from_secs(10);

/// The shutdown grace this file's servers run with (criteria 29–31), and the bound criterion 30
/// asserts the drain finishes inside.
const GRACE: Duration = Duration::from_secs(3);

/// The response-time floor for the reset flow, in milliseconds.
///
/// Not the production 250 (§18) and **not zero**, because a zero floor takes the hold out of the
/// path entirely and criterion 27's "the answer still pays the floor" would then pass vacuously.
///
/// **Why 100 and not the 25 that would be quicker.** The floor bound is only worth asserting if
/// the floor is what the measurement is made of, and that has to be established rather than
/// assumed. Measured on this file's own harness at a 25 ms floor, a redeeming `reset-password`
/// POST takes 25.7–26.5 ms end to end — so at this file's Argon2 cost the handler's own work,
/// hold included, is under 26 ms, and the transport and routing around it under 1 ms. A floor of
/// 100 ms therefore sits four times above everything the request does when the hold is removed:
/// `elapsed >= FLOOR_MS` fails on a build with no floor rather than merely happening to hold. At
/// 25 ms it would have been within a millisecond of the work itself, and a slower CI box — where
/// Argon2 alone can outrun 25 ms — would have made it vacuous without ever making it fail.
///
/// It is only measurable against **one POST**, though: the elapsed time of a whole
/// request-then-redeem helper is hundreds of milliseconds of mail polling whatever the floor is
/// set to, and a bound asserted over that could not fail. Hence [`TestApp::issue_code`] and
/// [`TestApp::redeem`] being separate.
const FLOOR_MS: u32 = 100;

/// How long [`StalledPush`] holds a push before doing anything (criterion 27).
///
/// Three seconds: two orders of magnitude above what a reset answers in here (the whole
/// `reset-password` POST measures ~26 ms at this file's Argon2 cost), so a response that awaited
/// the push could not possibly come in under it, and short enough that the one test paying it
/// costs a few seconds rather than a minute.
const PUSH_STALL: Duration = Duration::from_secs(3);

/// The bound on every read of the **server's first response** — the HTTP head a raw peer reads and
/// the handshake `connect_async` performs.
///
/// Nothing in libtest bounds a test, so an unbounded read of a wedged server hangs the whole
/// binary: CI burns to its job limit and reports "cancelled" with no failing test named. That is a
/// reachable state for *this* route in particular — `/ws` is mounted outside the shared
/// `TimeoutLayer` (§12's amendment), so a slow `authenticate_carried_token` no longer answers 408
/// and the handshake simply runs long. Every such read is therefore wrapped, in the same shape
/// [`next_frame`] already uses for reads *after* the socket exists: generous enough that load
/// cannot trip it, finite so a wedge is a named failure instead of a hang.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

/// The same bound for an ordinary HTTP request, and for the same reason.
///
/// Above [`TestApp::latest_code`]'s own five-second wait and far above anything this file asks a
/// handler for, so it can only fire on a server that has stopped answering.
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);

/// A rate-limit budget no test in this file can reach. The limiter is real throughout; this is
/// how it is kept from being what refuses a request a test expects to land.
const UNREACHABLE_BUDGET: u32 = 10_000;

/// The password every fixture account is registered with. Clears the DTO's 8-character floor.
const FIXTURE_PASSWORD: &str = "correct-horse-battery-staple";

/// The opaque credential the refused upgrade of criterion 7 carries.
///
/// A refusal needs no *valid* token, which is what lets this leg carry a value that could not have
/// reached the log buffer by any route except the carrier that delivered it — no arithmetic, no
/// probability, no argument. It is a legal RFC 6455 subprotocol token (alphanumerics and hyphens
/// are in the charset), so the handshake this rides on is refused for the reason the test intends
/// — an unusable credential — rather than for a malformed header.
const SENTINEL_TOKEN: &str = "sentinel-access-token-that-must-never-be-logged";

/// The shortest run of a token that criterion 7's scan treats as a leak.
///
/// The criterion says "no substring longer than a few characters", which is a rule that has to be
/// chosen rather than transcribed, and both ends of the choice are real:
///
/// **Why not the whole token.** A truncated credential is still a credential — `token=eyJhbGci…`
/// cut to forty characters is enough to be worth having in an incident, and a whole-token search
/// passes on every one of those. So the scan slides a window over the token and fails on any hit.
///
/// **Why eight and not four.** The window is drawn from base64url text, so a window of length `n`
/// has 64ⁿ possible values. At four (~1.7 × 10⁷) a buffer of a few hundred kilobytes collides by
/// chance on most runs; at eight (~2.8 × 10¹⁴) the expected number of chance hits across every
/// window of every secret against a buffer this size is around 10⁻⁶, and that estimate is
/// pessimistic because log text is mostly lowercase words and punctuation rather than uniform
/// base64. Eight characters of an HMAC signature is 48 bits — conclusive that it came from this
/// token, and short enough that no leak worth the name slips under it.
///
/// **Why the window slides over the whole token and not only over the signature.** The signature
/// third is the *distinguishing* part — it is an HMAC over claims unique to this run, so a hit
/// there names this token and nothing else, and about three dozen of the windows below fall
/// inside it. The header third (`eyJhbGciOiJIUzI1NiJ9`) is identical for every HS256 token this
/// application signs, so a hit there does not identify *which* token leaked. It is still a
/// failure, and is deliberately included: nothing else in this process emits base64url JWT text,
/// so a JWT fragment in a log line is a JWT fragment in a log line whichever token it came from.
const LEAK_WINDOW: usize = 8;

/// The replacement a successful reset sets.
const REPLACEMENT_PASSWORD: &str = "a-brand-new-passphrase-entirely";

/// Distinguishes concurrently-running tests within one process.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// This binary's one log buffer, and the global subscriber writing into it (module doc).
static LOGS: OnceLock<common::LogCapture> = OnceLock::new();

/// One client's end of an upgraded connection.
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// The server's answer to a handshake, headers and all.
///
/// tungstenite hands the whole HTTP response back beside the socket, which is what lets
/// criterion 4 be asserted over **every** header rather than only over the negotiated
/// subprotocol: a credential reflected into any response header is the failure that criterion
/// describes, and only one of the places it could land has a name.
type Handshake = tokio_tungstenite::tungstenite::http::Response<Option<Vec<u8>>>;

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
        .map_or(0, |elapsed| u64::try_from(elapsed.as_nanos()).unwrap_or(0));

    since_epoch.wrapping_mul(1_000).wrapping_add(within_run)
}

/// An email nobody else will use, with this file's own prefix.
///
/// The private schema already isolates the `users` row; this is for the **shared Redis**, where
/// the per-recipient counter `rl:mail:{email}` outlives the process.
fn unique_email(label: &str) -> String {
    format!("realtime-{label}-{}@example.com", nonce())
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
/// draws uniformly over all 10⁶ values, so any hard-coded literal collides once in a million runs.
fn a_different_code(code: &str) -> String {
    let value: u32 = code.parse().expect("a six-digit code parses as a number");

    format!("{:06}", (value + 1) % 1_000_000)
}

/// The binary's log buffer, installing the global subscriber on first call (module doc).
///
/// **TRACE, and that is the level the criterion's words require.** Criterion 7 says "no log line
/// at *any* level", and TRACE is the floor of `tracing`'s five — a capture at INFO would be
/// silently blind to exactly the DEBUG lines this slice writes on every connect and disconnect
/// (`src/utilities/realtime/socket.rs:346`, `:393`), so a token in one of those would pass a test that
/// looked like it had checked. At TRACE nothing the application can emit is outside the scan:
/// `src/` contains no `trace!` at all, so DEBUG is in fact its floor.
///
/// **TRACE is not merely margin, either — there is a real callsite down there.** `axum` logs
/// every extractor rejection at TRACE with the rejection's own body text
/// (`axum-core-0.5.6/src/macros.rs:13-19`, `target: "axum::rejection"`, `Level::TRACE`), and that
/// event fires inside the request span — which carries the URI. It is the one place in this
/// process where a *rejected* request's details are written out at a level nobody would think to
/// capture, which is precisely the shape §16 names as this slice's hazard. A capture at DEBUG
/// would not see it.
///
/// It costs less noise than it looks like it should. `hyper`'s own `trace!` and `debug!` are
/// compile-time no-ops unless its unstable `tracing` feature is enabled — `hyper-1.11.0/src/
/// trace.rs:13-20` expands each macro body under `#[cfg(feature = "tracing")]`, and
/// `:5-11` makes enabling it a `compile_error!` without `--cfg hyper_unstable_tracing` — so no
/// request bytes reach this buffer from the transport. `set_global_default` installs no
/// `tracing-log` bridge either, so `log`-based crates stay out of it, and the pool is built with
/// `sqlx_logging(false)` (see [`TestApp::assemble`]), so no statement text arrives.
///
/// **`without_time`** so the buffer holds no field the format itself generates, and `with_ansi`
/// off so no escape sequence can split a run of characters the scan is looking for — a leak
/// broken in half by a colour code would otherwise read as no leak.
fn log_capture() -> &'static common::LogCapture {
    LOGS.get_or_init(|| {
        let capture = common::LogCapture::default();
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
}

/// Settings for this binary: the shared inert defaults, every rate-limit dimension lifted out of
/// the way, the KDF at a test cost, the reset floor lowered, and — the point of this function —
/// **every realtime number replaced with a short one** (§18, module doc).
fn realtime_settings() -> Settings {
    let mut settings = common::mock_settings();

    // Every counter this file's requests spend, lifted. The window is shortened too so a rerun
    // inside fifteen minutes starts from a nearly clean counter rather than accumulating.
    settings.auth.rate_per_account_max_attempts = UNREACHABLE_BUDGET;
    settings.auth.rate_per_account_window_secs = 60;
    settings.auth.rate_per_source_max_attempts = UNREACHABLE_BUDGET;
    settings.auth.rate_per_source_window_secs = 60;
    settings.auth.rate_per_recipient_max_attempts = UNREACHABLE_BUDGET;
    settings.auth.rate_per_recipient_window_secs = 60;

    // The escalating backoff is the second way the limiter can refuse, and it counts deliberate
    // *failures* — criterion 28 spends one on purpose. Both dimensions are lifted because this
    // file drives every test from the same loopback source address (module doc).
    settings.auth.backoff_source_failure_threshold = UNREACHABLE_BUDGET;
    settings.auth.backoff_account_failure_threshold = UNREACHABLE_BUDGET;

    // Below the production cost, above the floor `tests/rate_limit.rs` uses: every registration
    // and every reset here spends Argon2, and production parameters would add minutes.
    settings.auth.argon2_memory_kib = 8_192;
    settings.auth.argon2_iterations = 2;
    settings.auth.password_reset_min_duration_ms = FLOOR_MS;

    settings.realtime.heartbeat_interval_secs = SLOW_HEARTBEAT.as_secs();
    settings.realtime.max_connections_per_user = 4;
    settings.realtime.shutdown_grace_secs = GRACE.as_secs();

    settings
}

/// [`realtime_settings`] with the heartbeat at [`FAST_HEARTBEAT`] — for the four criteria whose
/// subject is the heartbeat itself.
fn fast_heartbeat_settings() -> Settings {
    let mut settings = realtime_settings();
    settings.realtime.heartbeat_interval_secs = FAST_HEARTBEAT.as_secs();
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
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_realtime\_%'",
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

/// One test's world: a private schema, a **real server** listening on an ephemeral port over the
/// assembled router, and the handful of things a test needs to reach behind that server.
///
/// # Why the `AppState` is not a field
///
/// It is built, its useful parts are cloned out, and then it is **moved into `startup::build` and
/// never held again** — see [`TestApp::with`]. That is not tidiness: `AppState::socket_drain` is
/// an [`mpsc::Sender`], and the drain completes at the moment the *last* clone of that sender is
/// dropped (§14). A harness field holding a state would hold a sender, and criteria 29–31 would
/// wait out the whole grace period and then report a failure that was the test's own doing.
struct TestApp {
    /// The admin connection, used for the schema DDL and shared with the application pool.
    conn: DatabaseConnection,
    schema: String,
    /// Where the server is listening. Every request and every handshake in this file goes here.
    addr: SocketAddr,
    /// For reading rows back and for the out-of-band soft delete. Holds a pooled connection and
    /// no part of the drain.
    db: RepositoryFactory,
    settings: Arc<Settings>,
    /// The concrete registry the upgrade route registers into — where criteria 19–21 and 28 make
    /// their assertions.
    registry: Arc<ConnectionRegistry>,
    /// The same registry through the push seam, which is what a service pushing a message holds.
    realtime: Arc<dyn IRealtimePush>,
    /// The mail sink, and the only path from "a reset code was issued" to "present that code".
    sent: common::CapturingEmailSender,
    http: reqwest::Client,
    /// Held for the life of the app: dropping or sending on it starts the graceful shutdown, so a
    /// test that is not about shutdown must simply never touch it.
    trigger: Option<oneshot::Sender<()>>,
    /// The receiver half of the socket drain. `recv()` answers `None` when the last socket task
    /// has finished — including its close frame (§14).
    drained: Option<mpsc::Receiver<()>>,
    server: Option<JoinHandle<()>>,
    /// The binary's shared log buffer (module doc). Held on the harness rather than reached for
    /// in the one test that reads it, because what matters is that building an app **installs**
    /// the subscriber — a field makes that a visible part of the fixture rather than a call
    /// somebody could move after the first request.
    logs: &'static common::LogCapture,
}

impl TestApp {
    /// A migrated private schema and a real server over it, at [`realtime_settings`].
    async fn new() -> Self {
        Self::with(realtime_settings()).await
    }

    /// The same, at caller-chosen settings — for the tests that are about a timer or a cap.
    async fn with(settings: Settings) -> Self {
        Self::assemble(settings, None).await
    }

    /// The same again, with the push seam replaced by a [`StalledPush`] that takes `stall` to do
    /// anything (criterion 27).
    ///
    /// The auth service takes its push as a **constructor argument** rather than reading it off
    /// the state, so the seam cannot be swapped by assigning `state.realtime` alone — the service
    /// the reset route resolves would go on holding the registry. It is therefore rebuilt over the
    /// stalled seam here, which is the same composition `main.rs` performs with the fanout in that
    /// position, and costs one Argon2 dummy hash at this file's test parameters.
    async fn with_stalled_push(settings: Settings, stall: Duration) -> Self {
        Self::assemble(settings, Some(stall)).await
    }

    /// The whole world, with the push seam chosen by the caller.
    async fn assemble(settings: Settings, stall: Option<Duration>) -> Self {
        // First, and before anything in this function can log: the capture has to be the global
        // subscriber before the earliest callsite any test in this binary reaches, or that
        // callsite caches "never enabled" and criterion 7's scan runs against a buffer that was
        // never going to hold the line it is looking for (module doc).
        let logs = log_capture();
        let schema = unique_schema();

        let mut options = ConnectOptions::new(common::test_database_url());
        options
            .set_schema_search_path(schema.clone())
            // More than one: a socket read and an HTTP request are genuinely concurrent here.
            .max_connections(5)
            .min_connections(1)
            // Matches `persistence::context::pool`, which sets it from `statement_logging` (false in the committed
            // tomls).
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
        let cache = common::test_cache().await;
        let mail: Arc<dyn IEmailSender> = Arc::new(sent.clone());
        let mut state =
            common::app_state_with_sender(settings, conn.clone(), cache, Arc::clone(&mail)).await;

        if let Some(stall) = stall {
            let push: Arc<dyn IRealtimePush> = Arc::new(StalledPush {
                inner: Arc::clone(&state.registry),
                stall,
            });
            let auth: Arc<dyn IAuthService> = Arc::new(
                rust_backend::services::general::auth::AuthService::new(
                    state.db.clone(),
                    Arc::clone(&state.settings),
                    mail,
                    Arc::clone(&push),
                )
                .await
                .expect("build an auth service over the stalled push"),
            );
            state.auth = auth;
            state.realtime = push;
        }

        // The drain override the harness documents (`tests/common/mod.rs`,
        // `AppState::socket_drain`): the fixture's own sender is replaced here, before the router
        // is built, so every socket task the upgrade route spawns holds a clone of *this* sender
        // and the receiver kept below is what observes them finish.
        let (drain, drained) = mpsc::channel::<()>(1);
        state.socket_drain = drain;

        let db = state.db.clone();
        let settings = Arc::clone(&state.settings);
        let registry = Arc::clone(&state.registry);
        let realtime = Arc::clone(&state.realtime);
        // The watch the served router's sockets subscribe to. Only the shutdown future below
        // holds it: flipping it is `main.rs`'s last act before returning from its signal.
        let shutdown = Arc::clone(&state.shutdown);

        // Moved, not cloned. See the struct doc: a surviving `AppState` is a surviving drain
        // sender, and criteria 29-31 would then measure this harness instead of the server.
        let router = startup::build(state).expect("router builds");

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind an ephemeral port");
        let addr = listener.local_addr().expect("resolve the bound address");

        // `main.rs`'s boot sequence, reproduced because `drain_sockets` is private to that
        // binary: serve with a graceful-shutdown future that flips the watch **before returning**,
        // so every socket writes its `1001` concurrently with the HTTP drain rather than behind
        // it. `into_make_service_with_connect_info` is `main.rs`'s too, and is load-bearing —
        // without it the credential endpoints this file drives answer 500.
        let (trigger, triggered) = oneshot::channel::<()>();
        let signal = shutdown;
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                let _ = triggered.await;
                let _ = signal.send(true);
            })
            .await
            .expect("serve");
        });

        Self {
            conn,
            schema,
            addr,
            db,
            settings,
            registry,
            realtime,
            sent,
            http: reqwest::Client::builder()
                .no_proxy()
                // Bounded for the reason [`HANDSHAKE_TIMEOUT`] gives: `send()` waits forever by
                // default, and a handler that stops answering must fail this binary rather than
                // hang it.
                .timeout(HTTP_TIMEOUT)
                .build()
                .expect("build the test HTTP client"),
            trigger: Some(trigger),
            drained: Some(drained),
            server: Some(server),
            logs,
        }
    }

    /// Stops the server and drops this test's schema and everything in it. Best effort: a
    /// panicking test never gets here, which is what [`drop_stale_schemas`] exists for.
    async fn teardown(mut self) {
        if let Some(server) = self.server.take() {
            server.abort();
        }
        let _ = self
            .conn
            .execute_unprepared(&format!("DROP SCHEMA \"{}\" CASCADE", self.schema))
            .await;
    }

    /// One JSON POST through the real server.
    async fn post(&self, path: &str, body: String) -> (StatusCode, String) {
        let response = self
            .http
            .post(format!("http://{}{path}", self.addr))
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .expect("the server responds");

        let status = response.status();
        let bytes = response.bytes().await.expect("the body collects");

        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    /// A registered account — the fixture almost every test here starts from.
    async fn account(&self, label: &str) -> Account {
        let email = unique_email(label);
        let (status, body) = self
            .post(
                "/api/auth/register",
                json!({
                    "email": email,
                    "password": FIXTURE_PASSWORD,
                    "fullName": "A Person",
                })
                .to_string(),
            )
            .await;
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
    /// applies and a deleted account reads as `None` (CLAUDE rule 5).
    async fn user(&self, email: &str) -> Option<user::Model> {
        self.db
            .repository::<user::Entity>(&SessionContext::anonymous())
            .get_single(Q::<user::Entity>::new().filter(user::Column::Email.eq(email)))
            .await
            .expect("the account lookup succeeds")
    }

    /// Soft-deletes an account through the repository — `hard = false`, so the row stays and only
    /// `is_deleted` / `deleted_on` change.
    async fn soft_delete(&self, user_id: i64) {
        let repo = self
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

    /// An access token signed with this app's real key, for a chosen lifetime.
    ///
    /// A negative `ttl` yields an already-expired token; the four *other* refusals criterion 2
    /// names are minted by [`Self::token_signed_by`] instead.
    fn token(&self, user_id: i64, ttl: ChronoDuration) -> String {
        self.token_signed_by(
            user_id,
            ttl,
            self.settings.auth.jwt_secret.as_bytes(),
            &self.settings.auth.jwt_issuer.clone(),
            &self.settings.auth.jwt_audience.clone(),
        )
    }

    /// A token with any of the four verified claims deliberately wrong (criterion 2).
    fn token_signed_by(
        &self,
        user_id: i64,
        ttl: ChronoDuration,
        secret: &[u8],
        issuer: &str,
        audience: &str,
    ) -> String {
        jwt::sign(user_id, UserRole::User, 0, secret, issuer, audience, ttl)
            .expect("signing a test token succeeds")
    }

    /// The handshake headers every client here sends, minus the carrier.
    fn handshake(&self) -> tokio_tungstenite::tungstenite::http::request::Builder {
        HandshakeRequest::builder()
            .uri(format!("ws://{}/ws", self.addr))
            .header("Host", self.addr.to_string())
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", generate_key())
    }

    /// An upgrade offering the fixed name and the token beside it — the browser carrier (§2).
    ///
    /// Hands back the **whole handshake response** rather than only the negotiated name, because
    /// criterion 4 is a statement about what the 101 carries back and every header of it is in
    /// scope: a credential reflected into any response header is the failure, not only one
    /// reflected into `Sec-WebSocket-Protocol`.
    async fn connect_by_subprotocol(&self, token: &str) -> (Socket, Handshake) {
        let request = self
            .handshake()
            .header(
                SEC_WEBSOCKET_PROTOCOL,
                format!("{REALTIME_SUBPROTOCOL}, {token}"),
            )
            .body(())
            .expect("a valid handshake request");

        let (socket, response) = dial(request, "the authenticated handshake")
            .await
            .unwrap_or_else(|error| panic!("the authenticated handshake completes: {error}"));
        assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);

        (socket, response)
    }

    /// The refusal an upgrade got, as the status and body a client can see.
    ///
    /// `carrier` is the whole `Sec-WebSocket-Protocol` line, or `None` to send no carrier at all.
    ///
    /// # Panics
    /// Panics if the handshake **completes**, which is the failure every caller here is guarding
    /// against: a refusal that turned into a 101 must never read as a passing assertion.
    async fn refusal(&self, carrier: Option<String>) -> (StatusCode, String) {
        let mut builder = self.handshake();
        if let Some(carrier) = carrier {
            builder = builder.header(SEC_WEBSOCKET_PROTOCOL, carrier);
        }
        let request = builder.body(()).expect("a valid handshake request");

        match dial(request, "the refused handshake").await {
            Ok((_socket, response)) => panic!(
                "a refused upgrade must never complete; the handshake answered {}",
                response.status()
            ),
            // The refused handshake, with the status line and the body the server wrote
            // (`tungstenite-0.29.0/src/handshake/client.rs:95-97, :223-224`).
            Err(WsError::Http(response)) => (
                response.status(),
                String::from_utf8_lossy(response.body().as_deref().unwrap_or_default())
                    .into_owned(),
            ),
            Err(other) => panic!("expected an HTTP refusal, got: {other}"),
        }
    }

    /// The most recent reset code mailed to `email`, waiting out the **detached** send.
    ///
    /// # Panics
    /// Panics after five seconds with what the sink did hold, so "the send never happened" and
    /// "it went to a different address" read as themselves.
    async fn latest_code(&self, email: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);

        loop {
            if let Some(code) = self.sent.latest_reset_code_for(email) {
                return code;
            }
            assert!(
                Instant::now() < deadline,
                "no reset code was delivered to {email}; the sink holds {:?}",
                self.sent.captured_resets()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Requests a reset code and returns it.
    ///
    /// Split out from the redeem so criterion 27 can time the redeem **alone**. Timing the pair
    /// times a `forgot-password` POST, its own response-time floor and a poll of the mail sink
    /// beside the request under test, and a bound loose enough to cover all of that says nothing
    /// about the one request the criterion is about.
    async fn issue_code(&self, account: &Account) -> String {
        let (status, body) = self
            .post(
                "/api/auth/forgot-password",
                json!({ "email": account.email }).to_string(),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "forgot-password: {body}");

        self.latest_code(&account.email).await
    }

    /// Redeems `code` for `account`, returning the reset's own answer.
    async fn redeem(&self, account: &Account, code: &str) -> (StatusCode, String) {
        self.post(
            "/api/auth/reset-password",
            json!({
                "email": account.email,
                "code": code,
                "newPassword": REPLACEMENT_PASSWORD,
            })
            .to_string(),
        )
        .await
    }

    /// Requests a code and redeems it — the whole reset flow, returning the reset's own answer.
    async fn complete_reset(&self, account: &Account) -> (StatusCode, String) {
        let code = self.issue_code(account).await;

        self.redeem(account, &code).await
    }
}

/// A registered fixture account.
struct Account {
    user_id: i64,
    email: String,
}

// === Bounded waiting ===========================================================

/// Polls `condition` every 25 ms until it holds, and returns how long that took.
///
/// The shape §19 risk 3 asks for, everywhere this file waits: a bounded poll rather than a fixed
/// sleep and a single hopeful read. A fixed sleep either passes early by luck or fails on a loaded
/// machine; this fails only when the thing genuinely never happened.
///
/// # Panics
/// Panics after `within` with `describe`, so a timeout names the behaviour that did not occur.
async fn settle_until(
    within: Duration,
    describe: &str,
    mut condition: impl FnMut() -> bool,
) -> Duration {
    let start = Instant::now();

    loop {
        if condition() {
            return start.elapsed();
        }
        assert!(
            start.elapsed() < within,
            "{describe} did not happen within {within:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// The next frame off a socket, or a panic naming what was being waited for.
async fn next_frame(socket: &mut Socket, within: Duration, describe: &str) -> WsMessage {
    match tokio::time::timeout(within, socket.next()).await {
        Ok(Some(Ok(message))) => message,
        Ok(Some(Err(error))) => panic!("{describe}: the socket failed: {error}"),
        Ok(None) => panic!("{describe}: the socket ended with no frame"),
        Err(_) => panic!("{describe}: nothing arrived within {within:?}"),
    }
}

/// Whatever arrived within `within`, or `None` if the socket stayed silent for the whole window.
///
/// The partner of [`next_frame`] for every "receives nothing" assertion: "nothing" needs a bounded
/// wait, not an immediate poll, or it only says that nothing has arrived *yet*.
async fn frame_within(socket: &mut Socket, within: Duration) -> Option<WsMessage> {
    match tokio::time::timeout(within, socket.next()).await {
        Ok(Some(Ok(message))) => Some(message),
        Ok(Some(Err(error))) => panic!("the socket failed while proving it stays quiet: {error}"),
        Ok(None) => panic!("the socket ended while proving it stays quiet"),
        Err(_) => None,
    }
}

/// The close code of a close frame, or a panic naming what arrived instead.
fn close_code(message: &WsMessage, describe: &str) -> u16 {
    match message {
        WsMessage::Close(Some(frame)) => u16::from(frame.code),
        other => panic!("{describe}: expected a close frame, got {other:?}"),
    }
}

/// The text of a text frame, or a panic naming what arrived instead.
fn text_of(message: &WsMessage, describe: &str) -> String {
    match message {
        WsMessage::Text(text) => text.to_string(),
        other => panic!("{describe}: expected a text frame, got {other:?}"),
    }
}

/// Dials `request` under a bound, returning the socket and the whole handshake response.
///
/// `/ws` sits outside the router's `TimeoutLayer` (the §12 amendment), so an upgrade the server
/// never answers has nothing on either side to end it: without this bound such a regression would
/// hang the test binary until CI killed it, and a hang reads as infrastructure trouble where a
/// failure reads as the regression it is.
///
/// # Errors
/// Returns the handshake error tungstenite produced — an HTTP refusal is one of those, and
/// [`TestApp::refusal`] is the caller that wants it.
///
/// # Panics
/// Panics after [`HANDSHAKE_TIMEOUT`] with `describe`, which is a different outcome from a refusal
/// and must not be mistaken for one.
async fn dial(
    request: HandshakeRequest<()>,
    describe: &str,
) -> Result<(Socket, Handshake), WsError> {
    match tokio::time::timeout(HANDSHAKE_TIMEOUT, connect_async(request)).await {
        Ok(outcome) => outcome,
        Err(_) => {
            panic!("{describe} was never answered, not even refused, within {HANDSHAKE_TIMEOUT:?}")
        }
    }
}

// === A push that blocks ========================================================

/// The real registry behind a delay: the "push mechanism made to block" criterion 27 names.
///
/// The registry cannot block by construction — local delivery is a `try_send` onto a bounded queue
/// that evicts rather than waits (§9.3) — so a stand-in is the only way to hold the push open.
/// This one is not a fake of the delivery, only of its *latency*: after the delay it calls the
/// real [`ConnectionRegistry`], so the frame the socket then reads was produced by the product's
/// own code path. The latency is not invented either — it is the shape [`IRealtimePush`]'s other
/// implementation has, a `RedisFanout` awaiting a round trip to a `PUBLISH` (§9.1).
struct StalledPush {
    inner: Arc<ConnectionRegistry>,
    stall: Duration,
}

#[async_trait]
impl IRealtimePush for StalledPush {
    async fn send_to_user(&self, user_id: i64, message: &RealtimeMessage) {
        tokio::time::sleep(self.stall).await;
        self.inner.send_to_user(user_id, message).await;
    }

    async fn disconnect_user(&self, user_id: i64, code: CloseCode) {
        tokio::time::sleep(self.stall).await;
        self.inner.disconnect_user(user_id, code).await;
    }
}

// === The hand-rolled peer ======================================================

/// The `Sec-WebSocket-Key` every raw handshake below sends: RFC 6455's own example value.
///
/// Any 16 bytes of base64 will do — the server hashes it into the accept header and nothing here
/// checks that — so a constant is one fewer moving part than a generator.
const RAW_HANDSHAKE_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

/// A peer that completes the RFC 6455 handshake by hand over a bare [`TcpStream`] and then does
/// only what the test tells it to.
///
/// **Why this exists rather than another `connect_async` client** (§18, criteria 19 and 20).
/// tungstenite answers an inbound `Ping` automatically: it queues a pong on receipt
/// (`tungstenite-0.29.0/src/protocol/mod.rs:668-674`) and writes it at the top of the next read
/// (`:457`). A tungstenite client is therefore *incapable* of being the thing criteria 19 and 20
/// need — a peer that is still connected and is not answering control frames — and a test built on
/// one would either never reap (because the library kept answering) or reap only because the test
/// stopped reading, which is a different behaviour with the same symptom. Speaking the protocol by
/// hand is the only way to make "stops answering" mean it. Nothing here parses inbound frames at
/// all: the server's pings arrive in the kernel buffer and are never read, which is exactly the
/// peer being simulated.
struct RawPeer {
    stream: TcpStream,
}

impl RawPeer {
    /// Handshakes as `token`'s subject and returns the connected, silent peer.
    ///
    /// # Panics
    /// Panics unless the server answered `101`, so a peer that was refused cannot be mistaken for
    /// one that connected and then went quiet.
    async fn connect(addr: SocketAddr, token: &str) -> Self {
        let mut stream = TcpStream::connect(addr)
            .await
            .expect("connect to the test server");

        let request = format!(
            "GET /ws HTTP/1.1\r\n\
             Host: {addr}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {RAW_HANDSHAKE_KEY}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Protocol: {REALTIME_SUBPROTOCOL}, {token}\r\n\
             \r\n"
        );
        stream
            .write_all(request.as_bytes())
            .await
            .expect("write the handshake request");

        let head = read_head(&mut stream, "the raw peer's handshake response").await;
        assert!(
            head.starts_with("HTTP/1.1 101"),
            "the raw handshake must be accepted, got: {head}"
        );

        Self { stream }
    }

    /// Sends one masked text frame — a client that is demonstrably alive without ever pong-ing
    /// (criterion 20).
    ///
    /// Masked because RFC 6455 requires every client-to-server frame to be, and an unmasked one is
    /// a protocol error the server would close on — which would make criterion 20 pass for the
    /// wrong reason. The payload is kept under 126 bytes so the one-byte length form applies.
    async fn send_text(&mut self, text: &str) {
        let payload = text.as_bytes();
        let length = u8::try_from(payload.len()).expect("a short test payload");
        assert!(length < 126, "the one-byte length form covers this payload");

        let mask = [0x37_u8, 0xfa, 0x21, 0x3d];
        let mut frame = vec![0x81, 0x80 | length];
        frame.extend_from_slice(&mask);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(index, byte)| byte ^ mask[index % 4]),
        );

        self.stream
            .write_all(&frame)
            .await
            .expect("write a masked text frame");
    }
}

/// Reads an HTTP head (everything up to the blank line) off a stream, one byte at a time.
///
/// One byte at a time so nothing of the body — or, after a `101`, of the first WebSocket frame —
/// is swallowed into a buffer this test would then have to manage. The heads read here are a few
/// hundred bytes, so the cost is irrelevant and the simplicity is not.
///
/// Bounded for the reason [`dial`] is: a read on a socket the server never writes to has nothing
/// on either side to end it, and a test binary that hangs has failed in the one way that does not
/// look like a failure.
///
/// # Panics
/// Panics after [`HTTP_TIMEOUT`] naming `describe`, and if the server closes mid-head.
async fn read_head(stream: &mut TcpStream, describe: &str) -> String {
    let whole_head = async {
        let mut head = Vec::new();
        let mut byte = [0_u8; 1];

        while !head.ends_with(b"\r\n\r\n") {
            let read = stream.read(&mut byte).await.expect("read from the server");
            assert!(read == 1, "the server closed before finishing its response");
            head.push(byte[0]);
        }

        String::from_utf8_lossy(&head).into_owned()
    };

    match tokio::time::timeout(HTTP_TIMEOUT, whole_head).await {
        Ok(head) => head,
        Err(_) => panic!("{describe} did not arrive within {HTTP_TIMEOUT:?}"),
    }
}

// === Criteria 1-3: the refusals, indistinguishable ==============================

/// An upgrade carrying no token in either accepted carrier is refused with the one opaque 401
/// (criterion 1).
///
/// The status **and the body**, because the body is what the next two tests compare against: no
/// code, no message and no status distinguishes "no credential" from "a bad one", which is the
/// property criteria 1-3 exist to state (security §4). A refusal that completed the handshake
/// would be caught by [`TestApp::refusal`] panicking rather than by an assertion here.
#[tokio::test]
async fn an_upgrade_with_no_token_in_either_carrier_is_refused_with_the_opaque_401() {
    let app = TestApp::new().await;

    let (status, body) = app.refusal(None).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        body, r#"{"error":{"code":"UNAUTHENTICATED","message":"unauthenticated"}}"#,
        "the refusal names nothing about the attempt"
    );

    app.teardown().await;
}

/// Every unusable token is refused **byte-identically**, and identically to no token at all
/// (criterion 2).
///
/// The criterion is an equality between responses, not five separate assertions that each happens
/// to be a 401 — so that is what is asserted. Five causes are minted (the criterion names four,
/// with issuer and audience together; they are separated here because they are separate
/// `Validation` checks and either could regress alone), each is driven through a real handshake,
/// and the whole `(status, body)` pair of every one is compared to the tokenless refusal. A server
/// that answered "expired" differently from "bad signature" would fail here even though every
/// response was still a 401, which is exactly the oracle the criterion forbids.
#[tokio::test]
async fn every_unusable_token_is_refused_byte_identically() {
    let app = TestApp::new().await;
    let account = app.account("identical").await;
    let auth = &app.settings.auth;

    let expired = app.token(account.user_id, ChronoDuration::seconds(-60));
    let wrong_key = app.token_signed_by(
        account.user_id,
        ChronoDuration::minutes(15),
        b"a-different-hs256-signing-key-0123456789abcdef",
        &auth.jwt_issuer,
        &auth.jwt_audience,
    );
    let wrong_issuer = app.token_signed_by(
        account.user_id,
        ChronoDuration::minutes(15),
        auth.jwt_secret.as_bytes(),
        "not-this-issuer",
        &auth.jwt_audience,
    );
    let wrong_audience = app.token_signed_by(
        account.user_id,
        ChronoDuration::minutes(15),
        auth.jwt_secret.as_bytes(),
        &auth.jwt_issuer,
        "not-this-audience",
    );
    let malformed = "not.a.jwt".to_owned();

    let tokenless = app.refusal(None).await;
    let mut refusals = Vec::new();
    for (cause, token) in [
        ("an expired token", &expired),
        ("a token signed with the wrong key", &wrong_key),
        ("a token carrying the wrong issuer", &wrong_issuer),
        ("a token carrying the wrong audience", &wrong_audience),
        ("a structurally malformed token", &malformed),
    ] {
        refusals.push((
            cause,
            app.refusal(Some(format!("{REALTIME_SUBPROTOCOL}, {token}")))
                .await,
        ));
    }

    for (cause, refusal) in refusals {
        assert_eq!(
            refusal, tokenless,
            "{cause} must be indistinguishable on the wire from no token at all"
        );
    }
    assert_eq!(tokenless.0, StatusCode::UNAUTHORIZED);

    app.teardown().await;
}

/// A valid token whose subject is absent or soft-deleted is refused the same way (criterion 3).
///
/// Both halves are newly reachable now that this tier has a real database behind it: the token
/// verifies completely — right key, right issuer, right audience, not expired — and the refusal
/// comes from the account lookup. The soft-deleted half is the one that matters most, because it
/// is the one a passing D16 filter produces and a broken one does not: the row is still there, and
/// only the repository's unconditional filter makes it invisible (CLAUDE rule 5).
#[tokio::test]
async fn a_valid_token_for_an_absent_or_soft_deleted_account_is_refused_the_same_way() {
    let app = TestApp::new().await;
    let account = app.account("gone").await;

    // An id no row in this freshly migrated schema can hold.
    let absent = app.token(9_999_999, ChronoDuration::minutes(15));
    let deleted = app.token(account.user_id, ChronoDuration::minutes(15));
    app.soft_delete(account.user_id).await;

    let tokenless = app.refusal(None).await;
    let for_absent = app
        .refusal(Some(format!("{REALTIME_SUBPROTOCOL}, {absent}")))
        .await;
    let for_deleted = app
        .refusal(Some(format!("{REALTIME_SUBPROTOCOL}, {deleted}")))
        .await;

    assert_eq!(
        for_absent, tokenless,
        "an account that never existed must look like no credential at all"
    );
    assert_eq!(
        for_deleted, tokenless,
        "a soft-deleted account must look like no credential at all"
    );

    app.teardown().await;
}

// === Criteria 4-6: the accepted handshakes, and the non-handshake ===============

/// The subprotocol carrier completes, and the negotiated name is the fixed one and never the token
/// (criterion 4).
///
/// Two assertions, and the second is the criterion's real subject. Echoing the client's offer back
/// is the natural implementation of negotiation and would put a live credential into a response
/// header — and from there into every proxy that logs response headers. The equality pins that the
/// negotiated name is the server's own constant; the sweep pins the credential's absence from
/// **every** response header rather than from the one place it has a name, because a token
/// reflected anywhere in the response is the same leak and only one of the places it could land is
/// guessable in advance.
#[tokio::test]
async fn the_subprotocol_carrier_negotiates_the_fixed_name_and_never_the_token() {
    let app = TestApp::new().await;
    let account = app.account("carrier").await;
    let token = app.token(account.user_id, ChronoDuration::minutes(15));

    let (socket, handshake) = app.connect_by_subprotocol(&token).await;

    let negotiated = handshake
        .headers()
        .get(SEC_WEBSOCKET_PROTOCOL)
        .and_then(|value| value.to_str().ok())
        .expect("the accepted handshake names a subprotocol");
    assert_eq!(
        negotiated, REALTIME_SUBPROTOCOL,
        "the negotiated subprotocol is the server's own constant"
    );
    let reflecting: Vec<String> = handshake
        .headers()
        .iter()
        .filter(|(_, value)| value.to_str().is_ok_and(|value| value.contains(&token)))
        .map(|(name, _)| name.to_string())
        .collect();
    assert!(
        reflecting.is_empty(),
        "no response header may carry the credential back; these did: {reflecting:?}"
    );

    drop(socket);
    app.teardown().await;
}

/// The `Authorization` carrier completes and negotiates no subprotocol at all (criterion 5).
///
/// The other half of criterion 4's rule: `protocols()` is called unconditionally, so a client that
/// offered nothing matches nothing and the response carries **no** `Sec-WebSocket-Protocol` header
/// — asserted as the header being absent rather than as its value being empty, because an empty
/// negotiated value is a different thing on the wire and some clients reject it.
#[tokio::test]
async fn the_bearer_carrier_completes_and_negotiates_no_subprotocol() {
    let app = TestApp::new().await;
    let account = app.account("bearer").await;
    let token = app.token(account.user_id, ChronoDuration::minutes(15));

    let request = app
        .handshake()
        .header("Authorization", format!("Bearer {token}"))
        .body(())
        .expect("a valid handshake request");
    // Through [`dial`], like every other handshake here: an upgrade the server never answers has
    // nothing on either side to end it, and `/ws` carries no `TimeoutLayer` (the §12 amendment).
    let (socket, response) = dial(request, "the bearer handshake")
        .await
        .expect("the bearer handshake completes");

    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    assert!(
        response.headers().get(SEC_WEBSOCKET_PROTOCOL).is_none(),
        "a client that offered no subprotocol must be answered with no subprotocol header"
    );

    drop(socket);
    app.teardown().await;
}

/// A plain `GET /ws` with no upgrade headers is a client error and never a 101 or a 200
/// (criterion 6).
///
/// Driven over the **real server** as a hand-written HTTP request rather than through `oneshot`,
/// because that is the shape a browser or a curl would produce and because this binary must not
/// build a second router — a second router is a second clone of the drain sender, which criteria
/// 29-31 depend on there being none of. Asserting the class rather than a fixed code keeps this
/// robust across axum patch versions; the observed status is `400`.
#[tokio::test]
async fn a_plain_get_on_the_upgrade_path_is_a_client_error() {
    let app = TestApp::new().await;

    let mut stream = TcpStream::connect(app.addr)
        .await
        .expect("connect to the test server");
    stream
        .write_all(
            format!(
                "GET /ws HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
                app.addr
            )
            .as_bytes(),
        )
        .await
        .expect("write the plain request");
    let head = read_head(&mut stream, "the plain GET's response").await;

    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| panic!("no status code in the response head: {head}"));
    assert!(
        (400..500).contains(&status),
        "a non-upgrade GET /ws must be a client error (not 101, not 200); got {status}"
    );

    app.teardown().await;
}

/// Every answer the socket surface gives — the 101, the tokenless 401 and the method router's 405
/// for `POST /ws` — carries exactly one `x-request-id`, each its own (correlation-ids criterion 1,
/// §17 item 9).
///
/// The 405 is the one worth a raw socket: it is produced by the `MethodRouter` itself rather than
/// by a handler, so whether the id reaches it turns on `route_layer` wrapping the method router's
/// fallback as well as its handler. `Content-Length: 0` so the request is complete and answered.
#[tokio::test]
async fn every_answer_the_socket_surface_gives_carries_its_own_request_id() {
    let app = TestApp::new().await;
    let account = app.account("socket-ids").await;
    let token = app.token(account.user_id, ChronoDuration::minutes(15));

    let (socket, upgraded) = app.connect_by_subprotocol(&token).await;
    let tokenless = app.handshake().body(()).expect("a valid handshake request");
    let Err(WsError::Http(refused)) = dial(tokenless, "the tokenless handshake").await else {
        panic!("the tokenless handshake must be refused over HTTP");
    };
    let mut stream = TcpStream::connect(app.addr)
        .await
        .expect("connect to the test server");
    stream
        .write_all(
            format!(
                "POST /ws HTTP/1.1\r\nHost: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                app.addr
            )
            .as_bytes(),
        )
        .await
        .expect("write the POST");
    let head = read_head(&mut stream, "the POST's response").await;

    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    assert!(
        head.starts_with("HTTP/1.1 405 "),
        "POST /ws is the method router's 405: {head}"
    );
    let posted: Vec<&str> = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.trim().eq_ignore_ascii_case("x-request-id"))
        .map(|(_, value)| value.trim())
        .collect();
    let mut ids = Vec::new();
    for (answer, values) in [
        (
            "the 101",
            upgraded
                .headers()
                .get_all("x-request-id")
                .iter()
                .filter_map(|value| value.to_str().ok())
                .collect::<Vec<_>>(),
        ),
        (
            "the tokenless 401",
            refused
                .headers()
                .get_all("x-request-id")
                .iter()
                .filter_map(|value| value.to_str().ok())
                .collect(),
        ),
        ("the POST /ws 405", posted),
    ] {
        let [id] = values.as_slice() else {
            panic!("{answer} does not carry exactly one x-request-id: {values:?}");
        };
        assert!(
            common::is_request_id(id),
            "{answer}'s id is not 32 lowercase hex: {id}"
        );
        ids.push(id.to_string());
    }
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 3, "three answers, three ids: {ids:?}");

    drop(socket);
    app.teardown().await;
}

// === Criterion 7: the token reaches no log line =================================

/// Every log line carrying a run of at least [`LEAK_WINDOW`] characters of `secret`, each paired
/// with the fragment that matched.
///
/// The whole-buffer pass comes first because it is the case that always runs: sliding a window
/// over a two-hundred-character token gives about two hundred needles, and searching each of them
/// against every line separately would be a needle-per-line product paid on every green run. A
/// green run is one pass per needle over the buffer; only a hit pays for locating the line.
///
/// # Panics
/// Panics if `secret` is not ASCII or is shorter than the window — both would make the byte
/// windows below either wrong or empty, and an empty needle list is a scan that cannot fail.
fn lines_leaking(secret: &str, logged: &str) -> Vec<(String, String)> {
    assert!(
        secret.is_ascii() && secret.len() >= LEAK_WINDOW,
        "a scanned secret must be ASCII and at least {LEAK_WINDOW} characters, or the windows \
         below are not what they claim to be"
    );

    let fragments: Vec<&str> = (0..=secret.len() - LEAK_WINDOW)
        .map(|start| &secret[start..start + LEAK_WINDOW])
        .collect();

    if !fragments.iter().any(|fragment| logged.contains(fragment)) {
        return Vec::new();
    }

    logged
        .lines()
        .filter_map(|line| {
            fragments
                .iter()
                .find(|fragment| line.contains(**fragment))
                .map(|fragment| ((*fragment).to_owned(), line.to_owned()))
        })
        .collect()
}

/// No log line at any level carries the access token, or any run of it longer than a few
/// characters, across a successful upgrade, a refused upgrade, a push and a shutdown
/// (criterion 7).
///
/// **This is the test that makes §2's carrier argument a property of the running system rather
/// than a paragraph in a document.** The access log records the request URI: `src/web/startup.rs`'s
/// `RequestSpan` puts `uri = %request.uri()` on the span it opens for every request, as the
/// `DefaultMakeSpan` it replaced did (`tower-http-0.7.0/src/trace/make_span.rs:98`). So the day
/// somebody moves the token into `/ws?access_token=…` — the carrier §2 rejected, and the one every
/// other codebase reaches for — the token lands in the span this file captures and **this test
/// fails**. Nothing else in the repository would notice. The `uri=/ws` assertion below is not a
/// formality either: it is the proof that the URI really is in the buffer, which is what makes the
/// failure inevitable rather than hoped for.
///
/// **The header branch is unreachable under `RequestSpan`, and this test is what would notice a
/// maker that recorded one.** `DefaultMakeSpan` had a second branch, `make_span.rs:91`, that
/// records `headers = ?request.headers()` and would put **both** accepted carriers into the span —
/// `Authorization` and `Sec-WebSocket-Protocol` alike. `RequestSpan` has no such branch and no
/// flag to reach one (correlation-ids spec, tasks.md rule 3), but a `headers` field added to it,
/// or `DefaultMakeSpan::new().include_headers(true)` put back, is still a one-line edit in
/// `src/web/startup.rs`. So the successful upgrade is driven **twice**, once per carrier: whichever header
/// a future reader's client used, the leak is caught.
///
/// **Two sentinels, for two different jobs.**
/// [`SENTINEL_TOKEN`] is opaque and rides the refused upgrade, where no valid credential is
/// needed — nothing but the carrier could have put that string in this process, so a hit needs no
/// argument at all. The upgrade that must *succeed* has to carry a real signed JWT, and that
/// token's distinguishing part is its signature: an HMAC over claims unique to this run, which
/// [`LEAK_WINDOW`]'s sliding scan covers along with the rest of the token. An **expired** real
/// token rides a second refusal, because §16 names the rejected-upgrade error path as the hazard
/// specific to this slice and the expired token is the one that reaches it after parsing — the
/// point at which an implementation has a decoded token in hand and something to be tempted to
/// log about it.
///
/// The four legs are the criterion's own enumeration, and the shutdown is waited out the way
/// [`the_socket_drain_is_bounded_when_a_peer_never_acknowledges`] waits it out rather than slept
/// through: the scan must not run until every line the shutdown was going to write has been
/// written, and the drain returning `None` is the moment that is true (§14, §19 risk 3).
#[tokio::test]
async fn no_log_line_carries_the_token_across_upgrade_refusal_push_or_shutdown() {
    let mut app = TestApp::new().await;
    let account = app.account("sentinel").await;
    let token = app.token(account.user_id, ChronoDuration::minutes(15));
    let expired = app.token(account.user_id, ChronoDuration::seconds(-60));

    // Leg 1: a successful upgrade, in each accepted carrier.
    let (mut socket, opened) = app.connect_by_subprotocol(&token).await;
    let request = app
        .handshake()
        .header("Authorization", format!("Bearer {token}"))
        .body(())
        .expect("a valid handshake request");
    let (bearer_socket, handshake) = dial(request, "the bearer handshake")
        .await
        .expect("the bearer handshake completes");
    assert_eq!(handshake.status(), StatusCode::SWITCHING_PROTOCOLS);

    // Leg 2: refused upgrades — one carrying an opaque sentinel, one a real expired token.
    let (opaque, _) = app
        .refusal(Some(format!("{REALTIME_SUBPROTOCOL}, {SENTINEL_TOKEN}")))
        .await;
    let (stale, _) = app
        .refusal(Some(format!("{REALTIME_SUBPROTOCOL}, {expired}")))
        .await;
    assert_eq!(opaque, StatusCode::UNAUTHORIZED);
    assert_eq!(stale, StatusCode::UNAUTHORIZED);

    // Leg 3: a push, read back off the wire so the delivery has demonstrably happened — and
    // therefore has demonstrably had its chance to log — before the scan runs.
    app.realtime
        .send_to_user(account.user_id, &RealtimeMessage::session_revoked())
        .await;
    let pushed = next_frame(&mut socket, Duration::from_secs(5), "the pushed message").await;
    assert_eq!(
        text_of(&pushed, "the pushed message"),
        r#"{"type":"session.revoked","payload":{}}"#
    );

    // Leg 4: the shutdown, waited out to the drain rather than slept through.
    let trigger = app.trigger.take().expect("the shutdown trigger is unused");
    let server = app.server.take().expect("the server is running");
    let mut drained = app.drained.take().expect("the drain receiver is kept");
    let _ = trigger.send(());
    let close = next_frame(&mut socket, GRACE * 2, "the going-away close").await;
    assert_eq!(close_code(&close, "the going-away close"), CLOSE_GOING_AWAY);
    tokio::time::timeout(GRACE * 3, server)
        .await
        .expect("axum::serve returns after the graceful shutdown")
        .expect("the server task does not panic");
    assert_eq!(
        tokio::time::timeout(GRACE, drained.recv()).await,
        Ok(None),
        "the scan below must not run until every socket task has finished logging"
    );

    let logged = app.logs.contents();

    // Four proofs that the scan is not vacuous, before the scan. An assertion that a string is
    // absent from an empty buffer is the easiest passing test in the world to write by accident,
    // and each of these fails loudly for a different reason it could have been empty: no
    // subscriber, no access log, no upgrade in the access log, no realtime lines at DEBUG.
    assert!(
        logged.contains("finished processing request"),
        "nothing was captured, so the scan below proves nothing:\n{logged}"
    );
    assert!(
        logged.contains("uri=/ws"),
        "the upgrade's URI reached no captured span, so this test could not notice a token \
         moved into the query string — which is the regression it exists for:\n{logged}"
    );
    assert!(
        logged.contains("websocket connection opened"),
        "the socket task's own DEBUG lines were not captured, so the scan does not cover the \
         module criterion 7 is about:\n{logged}"
    );
    assert!(
        logged.contains("websocket connection closed"),
        "the shutdown's disconnect line was not captured, so the shutdown leg proves \
         nothing:\n{logged}"
    );

    let scanned = [
        ("the token that opened the sockets", token.as_str()),
        (
            "the opaque sentinel offered to a refused upgrade",
            SENTINEL_TOKEN,
        ),
        (
            "the expired token offered to a refused upgrade",
            expired.as_str(),
        ),
    ];

    // All three secrets are scanned before anything is asserted, and each hit is attributed only
    // as far as the evidence allows. Both halves of that are deliberate.
    //
    // **Why not assert inside the loop.** The three secrets are not independent: every JWT this
    // application signs shares the HS256 header third (`eyJ0eXAiOiJKV1QiLCJhbGciOiJIUzI1NiJ9`), so
    // about a dozen of the live token's windows are also windows of the expired one. Asserting on
    // the first secret would end the test there, and the sentinel and expired scans would never
    // run — a second, differently-shaped leak in the same run would stay hidden behind the first.
    //
    // **Why the attribution is conditional.** For the same reason, a hit on one of those shared
    // windows says a JWT reached the log and does *not* say which one — reporting it against
    // whichever secret happened to be scanned first would send the reader to the wrong handler.
    // A fragment that occurs in exactly one scanned secret names that secret; anything else is
    // reported as unattributed. Either is a failure ([`LEAK_WINDOW`] says why a header-third hit
    // counts), and the fragment and line are printed in both cases so the reader can see which.
    let mut leaks: Vec<String> = Vec::new();
    for (what, secret) in scanned {
        for (fragment, line) in lines_leaking(secret, &logged) {
            let carriers = scanned
                .iter()
                .filter(|(_, other)| other.contains(&fragment))
                .count();
            let attribution = if carriers == 1 {
                what
            } else {
                "a token — the matched run is shared by more than one scanned secret (the JWT \
                 header third), so it identifies none of them"
            };

            // Deduplicated because the shared header third makes one leaked JWT a hit on *every*
            // JWT scanned: without this, one leak fills the three findings printed below with
            // three copies of itself and hides a second, differently-shaped one behind them.
            let finding = format!("{attribution}\n  matched {fragment:?} in: {line}");
            if !leaks.contains(&finding) {
                leaks.push(finding);
            }
        }
    }

    assert!(
        leaks.is_empty(),
        "a scanned secret reached the log ({} distinct finding(s), security §2 [HARD], §16); \
         the first of them:\n{}",
        leaks.len(),
        leaks.iter().take(3).cloned().collect::<Vec<_>>().join("\n")
    );

    // The socket task runs under its handshake's span (correlation-ids spec criterion 14), so the
    // `opened` line carries the id this 101 was stamped with. The id, not merely *an* id: the
    // buffer holds every test's lines, and only this handshake's value is unique to it.
    let request_id = opened
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .expect("the 101 carries an x-request-id");
    // And the `closed` line the shutdown leg wrote carries it too, so the span outlives the
    // socket's whole life rather than only its first line.
    let carried = format!("request_id={request_id}");
    for phrase in ["websocket connection opened", "websocket connection closed"] {
        let lines: Vec<&str> = logged
            .lines()
            .filter(|line| line.contains(phrase))
            .collect();
        assert!(
            lines.iter().any(|line| line.contains(&carried)),
            "no `{phrase}` line carries the 101's {carried}, so the socket task is not running \
             under the handshake's span; the {phrase} lines were:\n{}",
            lines.join("\n")
        );
    }

    drop(bearer_socket);
    app.teardown().await;
}

// === Criterion 8: the binding is the token's subject ============================

/// A push reaches only the socket whose **token** named that account (criterion 8).
///
/// Two accounts, two sockets, one push. The positive half is ordinary; the negative half is the
/// criterion, and it is the reason the heartbeat is at [`SLOW_HEARTBEAT`] here — with a fast one, a
/// server ping would arrive inside the quiet window and "received nothing" would have to be
/// weakened to "received nothing that was a message". At ten seconds the window is genuinely
/// empty, so the assertion is that **no frame of any kind** reached the other account.
///
/// The wait is bounded rather than immediate: delivery is a channel send and a socket write in
/// another task, so a poll taken the instant after the push would report an empty socket for the
/// *right* account too.
#[tokio::test]
async fn a_push_reaches_only_the_socket_whose_token_named_that_account() {
    let app = TestApp::new().await;
    let addressee = app.account("addressee").await;
    let bystander = app.account("bystander").await;
    let addressee_token = app.token(addressee.user_id, ChronoDuration::minutes(15));
    let bystander_token = app.token(bystander.user_id, ChronoDuration::minutes(15));
    let (mut addressed, _) = app.connect_by_subprotocol(&addressee_token).await;
    let (mut overhearing, _) = app.connect_by_subprotocol(&bystander_token).await;

    app.realtime
        .send_to_user(addressee.user_id, &RealtimeMessage::session_revoked())
        .await;

    let delivered = next_frame(
        &mut addressed,
        Duration::from_secs(5),
        "the addressed account's message",
    )
    .await;
    assert_eq!(
        text_of(&delivered, "the addressed account's message"),
        r#"{"type":"session.revoked","payload":{}}"#
    );
    assert!(
        frame_within(&mut overhearing, Duration::from_secs(1))
            .await
            .is_none(),
        "another account's socket must receive nothing at all"
    );

    app.teardown().await;
}

// === Criteria 18-21: the heartbeat ==============================================

/// A connected client that has sent nothing is pinged within the configured interval
/// (criterion 18).
///
/// **On tungstenite's automatic pong.** The client library answers an inbound `Ping` on its own —
/// it queues a pong on receipt (`tungstenite-0.29.0/src/protocol/mod.rs:668-674`) and writes it at
/// the top of the next read (`:457`). That reply is *additional to* the frame, not instead of it:
/// the same match arm returns `Ok(Some(Message::Ping(data)))` at `:674`, and axum's client-side
/// equivalent passes it through. So the ping is directly observable at the reader and this test
/// needs no raw peer — the auto-pong changes what the *server* sees next, not what this client
/// sees now.
///
/// The window is twice the interval, and only the direction load cannot fake is asserted: a ping
/// that arrives late is a loaded machine, a ping that never arrives is the defect.
#[tokio::test]
async fn a_connected_client_is_pinged_within_the_configured_interval() {
    let app = TestApp::with(fast_heartbeat_settings()).await;
    let account = app.account("pinged").await;
    let token = app.token(account.user_id, ChronoDuration::minutes(15));
    let (mut socket, _) = app.connect_by_subprotocol(&token).await;

    // Nothing is sent on this socket at any point: the criterion is that the *server* initiates.
    let frame = next_frame(
        &mut socket,
        FAST_HEARTBEAT * 2,
        "the server's heartbeat ping",
    )
    .await;

    assert!(
        matches!(frame, WsMessage::Ping(_)),
        "the first thing an idle client hears must be the server's ping, got {frame:?}"
    );

    app.teardown().await;
}

/// A peer that completes the handshake and then stops answering control frames is reaped from the
/// registry (criterion 19).
///
/// Driven from a [`RawPeer`] rather than a tungstenite client, for the reason that type's doc
/// gives in full: a tungstenite client answers pings by itself and therefore cannot be the peer
/// this criterion describes.
///
/// **Both bounds, and they are asserted differently on purpose.** The reap lands on the third tick
/// — the first two spend the budget, the third finds it spent — so the *lower* bound is exact and
/// is the one a defect would break in the dangerous direction: a connection reaped after one
/// missed beat would drop clients on a single swallowed tick over a mobile handover. Load can only
/// delay a tick, never advance one, so `>= 2 × interval` is safe to assert strictly. The upper
/// bound is deliberately generous for the opposite reason.
#[tokio::test]
async fn a_peer_that_stops_answering_is_reaped_from_the_registry() {
    let app = TestApp::with(fast_heartbeat_settings()).await;
    let account = app.account("silent").await;
    let token = app.token(account.user_id, ChronoDuration::minutes(15));

    let peer = RawPeer::connect(app.addr, &token).await;
    assert_eq!(
        app.registry.local_connection_count(account.user_id),
        1,
        "the connection is registered before the 101 is written"
    );

    let registry = Arc::clone(&app.registry);
    let user_id = account.user_id;
    let elapsed = settle_until(FAST_HEARTBEAT * 12, "the silent peer's reap", move || {
        registry.local_connection_count(user_id) == 0
    })
    .await;

    assert!(
        elapsed >= FAST_HEARTBEAT * 2,
        "the reap must not fire before two beats have gone unanswered; it fired after {elapsed:?}"
    );

    drop(peer);
    app.teardown().await;
}

/// A client that sends data but never pongs is **not** reaped (criterion 20).
///
/// Any inbound frame is liveness, not only a `Pong` — one line in the select loop, and this is
/// what makes it observable. The peer is raw for the same reason as criterion 19's: a tungstenite
/// client would pong on its own and the test would prove nothing about data frames.
///
/// The second half is what stops this passing for the wrong reason. A server whose heartbeat was
/// broken outright — never pinging, never counting — would satisfy "still registered after five
/// seconds" just as happily. So the peer then **stops** sending, and the same connection is
/// observed to be reaped: the reap was armed the whole time and the data frames were what held it
/// off.
#[tokio::test]
async fn a_client_that_sends_data_but_never_pongs_is_not_reaped() {
    let app = TestApp::with(fast_heartbeat_settings()).await;
    let account = app.account("chatty").await;
    let token = app.token(account.user_id, ChronoDuration::minutes(15));
    let mut peer = RawPeer::connect(app.addr, &token).await;

    // Well past the three-beat reap window, at four frames per interval. Nothing reads the
    // server's pings, so no pong is ever sent.
    let chatter_until = Instant::now() + FAST_HEARTBEAT * 5;
    while Instant::now() < chatter_until {
        peer.send_text("{\"hello\":\"server\"}").await;
        tokio::time::sleep(FAST_HEARTBEAT / 4).await;
    }

    assert_eq!(
        app.registry.local_connection_count(account.user_id),
        1,
        "a peer sending data frames is alive, whether or not it pongs"
    );

    // The control: stop talking, and the same connection dies on the same heartbeat.
    let registry = Arc::clone(&app.registry);
    let user_id = account.user_id;
    settle_until(
        FAST_HEARTBEAT * 12,
        "the now-silent peer's reap",
        move || registry.local_connection_count(user_id) == 0,
    )
    .await;

    drop(peer);
    app.teardown().await;
}

/// The reap is observable at the registry, and the slot it held is available to the cap again
/// (criterion 21, and criterion 19's second half).
///
/// The cap is set to **one** so the slot is the whole test: while the dead peer still holds it a
/// second upgrade is refused with 429, and after the reap the very next upgrade succeeds. That
/// ordering is what makes the assertion about the registry rather than about the socket — a
/// connection whose task had exited but whose entry leaked would still refuse the second client,
/// and this test would fail on the refusal rather than pass on the count.
#[tokio::test]
async fn the_reap_frees_the_slot_the_cap_counts() {
    let mut settings = fast_heartbeat_settings();
    settings.realtime.max_connections_per_user = 1;
    let app = TestApp::with(settings).await;
    let account = app.account("slot").await;
    let token = app.token(account.user_id, ChronoDuration::minutes(15));

    let peer = RawPeer::connect(app.addr, &token).await;
    let (refused, _) = app
        .refusal(Some(format!("{REALTIME_SUBPROTOCOL}, {token}")))
        .await;
    assert_eq!(
        refused,
        StatusCode::TOO_MANY_REQUESTS,
        "the dead peer still holds the account's only slot"
    );

    let registry = Arc::clone(&app.registry);
    let user_id = account.user_id;
    settle_until(FAST_HEARTBEAT * 12, "the reap", move || {
        registry.local_connection_count(user_id) == 0
    })
    .await;

    let (socket, _) = app.connect_by_subprotocol(&token).await;
    assert_eq!(
        app.registry.local_connection_count(account.user_id),
        1,
        "the freed slot is taken by the next connection"
    );

    drop(socket);
    drop(peer);
    app.teardown().await;
}

// === Criterion 25: the credential's expiry is the socket's ======================

/// A socket opened with a token that expires in a few seconds is closed with the token-expired
/// code at approximately that expiry (criterion 25).
///
/// The heartbeat is at [`SLOW_HEARTBEAT`] deliberately, and that choice is what makes the result
/// unambiguous in two independent ways: the first ping would not be due until ten seconds, well
/// after the close is asserted, and a heartbeat reap could not be due until thirty — and a reap
/// writes **no close frame at all**, so a `4002` on the wire cannot be one whatever the timing.
///
/// **Two sockets on two different TTLs, opened together**, because one socket alone cannot say
/// what the criterion says. `exp` is a whole number of seconds, so a single close can only be
/// bounded loosely — and a window loose enough to absorb that is also passed by a server that
/// closed every socket on some fixed timer of its own, which is not "at its token's expiry" at
/// all. The pair rules that out: the two closes must be *separated* by about the difference
/// between the TTLs, which no shared timer and no heartbeat reap can produce. The lower bound on
/// the first close keeps saying that closing on connect is a wrong answer too.
///
/// **Why three seconds and not two, and why the floor is a whole second below it.** Both clocks
/// truncate: `jwt::sign` writes `exp` as `(now + ttl).timestamp()` and `token_lifetime` subtracts
/// a second `Utc::now().timestamp()` from it, so the socket's deadline is a whole number of
/// seconds from the moment it computes one. When the handshake happens to straddle a second
/// boundary — a percent or so of runs, and observed in practice — that number comes out one lower
/// than the TTL. A close asserted to land no earlier than `ttl - 1` would therefore fail on those
/// runs for a reason that is arithmetic rather than a defect. So the assertions sit a whole
/// quantum clear on each side: the brief token lives three seconds and its close is required
/// somewhere in `[1s, 5s)`, which the quantized outcomes (~2 s and ~3 s) clear by a second in
/// both directions while still excluding both closing on connect and running on the seven-second
/// token's clock.
#[tokio::test]
async fn a_socket_closes_with_the_token_expired_code_at_its_tokens_expiry() {
    let app = TestApp::new().await;
    let account = app.account("expiring").await;
    let brief = app.token(account.user_id, ChronoDuration::seconds(3));
    let longer = app.token(account.user_id, ChronoDuration::seconds(7));
    let (mut first, _) = app.connect_by_subprotocol(&brief).await;
    let (mut second, _) = app.connect_by_subprotocol(&longer).await;

    let opened = Instant::now();
    let first_close = next_frame(&mut first, Duration::from_secs(9), "the brief expiry").await;
    let at_first = opened.elapsed();
    let second_close = next_frame(&mut second, Duration::from_secs(9), "the longer expiry").await;
    let apart = opened.elapsed() - at_first;

    assert_eq!(
        close_code(&first_close, "the brief expiry"),
        CLOSE_TOKEN_EXPIRED,
        "a socket outliving its credential is what §10 exists to prevent"
    );
    assert_eq!(
        close_code(&second_close, "the longer expiry"),
        CLOSE_TOKEN_EXPIRED
    );
    assert!(
        at_first >= Duration::from_secs(1),
        "the socket must live out its token, not close on connect; it closed after {at_first:?}"
    );
    assert!(
        at_first < Duration::from_secs(5),
        "the three-second socket must not still be open on the seven-second token's clock; \
         it closed after {at_first:?}"
    );
    assert!(
        apart >= Duration::from_secs(2),
        "each socket closes at its own token's expiry, not on a timer shared by both; \
         the two closes were {apart:?} apart"
    );

    app.teardown().await;
}

// === Criteria 26-28: the password reset ========================================

/// A password reset pushes `session.revoked` and **then** closes with 4001, in that order
/// (criterion 26).
///
/// Both frames are read by one client, in sequence, which is the only way the ordering can be
/// asserted at all — and the ordering is the point: §7 put the messages and the close on **one**
/// FIFO precisely so a client learns *why* before its transport goes away. A registry that pushed
/// and disconnected over two independent paths would pass a test that only checked both things
/// happened, and would fail this one about half the time.
#[tokio::test]
async fn a_password_reset_pushes_session_revoked_and_then_closes_with_4001() {
    let app = TestApp::new().await;
    let account = app.account("revoked").await;
    let token = app.token(account.user_id, ChronoDuration::minutes(15));
    let (mut socket, _) = app.connect_by_subprotocol(&token).await;

    let (status, body) = app.complete_reset(&account).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "the reset succeeds: {body}");

    let message = next_frame(
        &mut socket,
        Duration::from_secs(5),
        "the revocation message",
    )
    .await;
    let close = next_frame(&mut socket, Duration::from_secs(5), "the revocation close").await;

    assert_eq!(
        text_of(&message, "the revocation message"),
        r#"{"type":"session.revoked","payload":{}}"#,
        "the message arrives first, so a client learns why before the socket goes away"
    );
    assert_eq!(
        close_code(&close, "the revocation close"),
        CLOSE_SESSION_REVOKED
    );

    app.teardown().await;
}

/// The push and the close are not on the response path: a reset with a live socket attached
/// answers exactly as one without (criterion 27).
///
/// **The push is made to block, which is the half of the criterion with teeth.** The state is
/// built over [`StalledPush`]: every push and every disconnect waits [`PUSH_STALL`] before
/// reaching the real registry. A reset that awaited its push would therefore answer no sooner than
/// that, and the ceiling here is exactly that stall — so the assertion fails on the one
/// implementation the criterion forbids, rather than on Argon2 having a bad day on a loaded
/// machine. The floor is the flow's own response-time floor, over a **single** redeem: the code is
/// issued before the clock starts, because timing the request-then-redeem pair would put a second
/// POST's floor inside the measurement and leave the floor bound unable to fail.
///
/// The pushed frame is then read *after* the response and required to have landed no earlier than
/// the stall. That ordering is the whole statement — the response was written while the push was
/// still blocked, so it cannot have been waiting on it. Byte-identical status and body against an
/// account with no socket at all is the same claim from the other side.
///
/// This does not replace `src/services/general/auth.rs`'s `the_reset_returns_before_anything_is_pushed`,
/// which pins the ordering at the service's own seam with no server in the way. This one pins it
/// over the wire, where the socket that would have been waited on actually exists.
#[tokio::test]
async fn a_reset_answers_the_same_with_a_live_socket_attached() {
    let app = TestApp::with_stalled_push(realtime_settings(), PUSH_STALL).await;
    let watched = app.account("watched").await;
    let unwatched = app.account("unwatched").await;
    let token = app.token(watched.user_id, ChronoDuration::minutes(15));
    let (mut socket, _) = app.connect_by_subprotocol(&token).await;
    let watched_code = app.issue_code(&watched).await;
    let unwatched_code = app.issue_code(&unwatched).await;

    let started = Instant::now();
    let with_socket = app.redeem(&watched, &watched_code).await;
    let elapsed = started.elapsed();
    let without_socket = app.redeem(&unwatched, &unwatched_code).await;

    assert_eq!(
        with_socket, without_socket,
        "a live socket changes neither the status nor the body of a reset"
    );
    assert_eq!(with_socket.0, StatusCode::NO_CONTENT);
    assert!(
        elapsed >= Duration::from_millis(u64::from(FLOOR_MS)),
        "the reset still pays its response-time floor; it answered in {elapsed:?}"
    );
    assert!(
        elapsed < PUSH_STALL,
        "the reset must not wait on the push; the push was blocked for {PUSH_STALL:?} \
         and the response still took {elapsed:?}"
    );

    // Read after the response, so this proves the push happened without the response having
    // waited for it.
    let message = next_frame(&mut socket, PUSH_STALL * 3, "the revocation message").await;
    let pushed_at = started.elapsed();

    assert_eq!(
        text_of(&message, "the revocation message"),
        r#"{"type":"session.revoked","payload":{}}"#
    );
    // Also the guard on the fixture itself, and the reason the ceiling above is not vacuous: if
    // the stalled seam had failed to reach the service the reset resolves, the frame would land in
    // milliseconds and this is where that shows up, rather than in a ceiling nothing was testing.
    assert!(
        pushed_at >= PUSH_STALL,
        "the push must still have been blocked when the response was written; \
         the frame landed {pushed_at:?} after the request began"
    );

    app.teardown().await;
}

/// A reset that **fails** closes no sockets and pushes nothing (criterion 28).
///
/// The wrong code is derived from the issued one rather than hard-coded: the generator draws
/// uniformly over all 10⁶ values, so a literal would collide once in a million runs and produce a
/// flake that reproduced for nobody.
///
/// Two assertions, and the second is not redundant. "No frame arrived" would also be true of a
/// server that closed the socket without a frame — a bare TCP drop — so the registry is checked
/// afterwards as well: the connection must still be *registered*, which is the state a socket that
/// was never touched is in.
#[tokio::test]
async fn a_failed_reset_closes_no_socket_and_pushes_nothing() {
    let app = TestApp::new().await;
    let account = app.account("survivor").await;
    let token = app.token(account.user_id, ChronoDuration::minutes(15));
    let (mut socket, _) = app.connect_by_subprotocol(&token).await;

    let (status, body) = app
        .post(
            "/api/auth/forgot-password",
            json!({ "email": account.email }).to_string(),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "forgot-password: {body}");
    let issued = app.latest_code(&account.email).await;
    let (refused, body) = app
        .post(
            "/api/auth/reset-password",
            json!({
                "email": account.email,
                "code": a_different_code(&issued),
                "newPassword": REPLACEMENT_PASSWORD,
            })
            .to_string(),
        )
        .await;
    assert_eq!(refused, StatusCode::UNAUTHORIZED, "the reset fails: {body}");

    assert!(
        frame_within(&mut socket, Duration::from_secs(1))
            .await
            .is_none(),
        "a failed reset must push nothing and close nothing"
    );
    assert_eq!(
        app.registry.local_connection_count(account.user_id),
        1,
        "the connection is untouched, not merely un-messaged"
    );

    app.teardown().await;
}

/// After a reset, the token issued before it is refused at the upgrade exactly as no token is,
/// and a token from a sign-in with the new password upgrades (criteria 8 and 9; D108).
///
/// The fresh token comes from a real sign-in: [`TestApp::token`] signs at version 0, so it cannot
/// stand in for a token issued after the reset.
#[tokio::test]
async fn after_a_reset_the_old_token_is_refused_at_the_upgrade_like_no_token_and_a_fresh_one_upgrades()
 {
    let app = TestApp::new().await;
    let account = app.account("retired-upgrade").await;
    let old = app.token(account.user_id, ChronoDuration::minutes(15));
    // The control: before the reset, the old token upgrades.
    let _before = app.connect_by_subprotocol(&old).await;

    let (status, body) = app.complete_reset(&account).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "the reset succeeds: {body}");

    assert_eq!(
        app.refusal(Some(format!("{REALTIME_SUBPROTOCOL}, {old}")))
            .await,
        app.refusal(None).await,
        "the retired token must be refused byte for byte as no token is"
    );

    let (signed_in, signed_in_body) = app
        .post(
            "/api/auth/login",
            json!({ "email": account.email, "password": REPLACEMENT_PASSWORD }).to_string(),
        )
        .await;
    assert_eq!(signed_in, StatusCode::OK, "the new password signs in");
    let pair: serde_json::Value =
        serde_json::from_str(&signed_in_body).expect("the sign-in answers JSON");
    let fresh = pair["accessToken"]
        .as_str()
        .expect("the sign-in returns an access token");
    app.connect_by_subprotocol(fresh).await;

    app.teardown().await;
}

// === Criteria 29-31: shutdown ===================================================

/// Every live connection receives the going-away close on the shutdown signal (criterion 29).
///
/// The boot sequence is reproduced rather than called: `main.rs`'s `drain_sockets` is private to
/// that binary, so [`TestApp::with`] serves with a graceful-shutdown future that flips the watch
/// **before returning** — which is the ordering that makes the close frames concurrent with the
/// HTTP drain rather than queued behind it. Two sockets, because "every" is the word in the
/// criterion and a server that closed the first and forgot the rest would pass with one.
#[tokio::test]
async fn every_live_connection_gets_the_going_away_close_on_shutdown() {
    let mut app = TestApp::new().await;
    let account = app.account("departing").await;
    let token = app.token(account.user_id, ChronoDuration::minutes(15));
    let (mut first, _) = app.connect_by_subprotocol(&token).await;
    let (mut second, _) = app.connect_by_subprotocol(&token).await;

    let trigger = app.trigger.take().expect("the shutdown trigger is unused");
    let _ = trigger.send(());

    let first_close = next_frame(&mut first, GRACE * 2, "the first socket's close").await;
    let second_close = next_frame(&mut second, GRACE * 2, "the second socket's close").await;

    assert_eq!(
        close_code(&first_close, "the first socket's close"),
        CLOSE_GOING_AWAY
    );
    assert_eq!(
        close_code(&second_close, "the second socket's close"),
        CLOSE_GOING_AWAY
    );

    app.teardown().await;
}

/// The drain completes inside the grace period even with a peer that never acknowledges anything
/// (criterion 30).
///
/// The whole of `main.rs`'s post-`serve` sequence, reproduced: wait for `axum::serve` to return,
/// then wait on the drain receiver — which answers `None` at the moment the **last** clone of the
/// sender is dropped, and every socket task holds one until after it has written its close frame
/// (§14).
///
/// The uncooperative peer is a [`RawPeer`]: it completed a handshake, it has read nothing since,
/// and it will never send a close reply. It is joined by an ordinary client so the drain is
/// measuring more than one task.
///
/// **What is and is not proven, honestly.** The socket task does not wait for a close *reply* —
/// it writes its frame under a two-second bound and exits — so a peer that merely stays silent
/// cannot extend the drain, and this test cannot manufacture one that does: making the final write
/// genuinely block needs a peer whose TCP receive window is full, which is not something an
/// integration test can arrange reliably. What is asserted is the criterion's actual shape: with a
/// peer that acknowledges nothing, the wait **terminates** — and terminates by the sender being
/// dropped rather than by the timeout, which is the difference between a drain and a sleep.
///
/// **The sender count before the signal is what gives the rest of it teeth.** A drain nobody holds
/// ends immediately, so `Ok(None)` on its own would be just as true of a server whose socket tasks
/// never took a sender at all — the exact regression §14 exists to prevent, passing as green. So
/// the count is first required to rise by one per live connection: that is the executable form of
/// "every socket task holds a clone until it is done", and a task that never cloned the sender, or
/// dropped its clone before its close frame, fails here rather than sailing through the drain.
#[tokio::test]
async fn the_socket_drain_is_bounded_when_a_peer_never_acknowledges() {
    let mut app = TestApp::new().await;
    let account = app.account("draining").await;
    let token = app.token(account.user_id, ChronoDuration::minutes(15));
    let idle = app
        .drained
        .as_ref()
        .expect("the drain receiver is kept")
        .sender_strong_count();
    let (_client, _) = app.connect_by_subprotocol(&token).await;
    let peer = RawPeer::connect(app.addr, &token).await;

    settle_until(
        Duration::from_secs(5),
        "both socket tasks taking a drain sender",
        || {
            app.drained
                .as_ref()
                .is_some_and(|drained| drained.sender_strong_count() == idle + 2)
        },
    )
    .await;

    let trigger = app.trigger.take().expect("the shutdown trigger is unused");
    let server = app.server.take().expect("the server is running");
    let mut drained = app.drained.take().expect("the drain receiver is kept");
    let _ = trigger.send(());

    let started = Instant::now();
    tokio::time::timeout(GRACE * 3, server)
        .await
        .expect("axum::serve returns after the graceful shutdown")
        .expect("the server task does not panic");
    let outcome = tokio::time::timeout(GRACE, drained.recv()).await;
    let elapsed = started.elapsed();

    assert_eq!(
        outcome,
        Ok(None),
        "the drain must end because every socket task finished, not because the grace expired"
    );
    assert!(
        elapsed < GRACE * 3,
        "the shutdown is bounded by the grace, not by the peer; it took {elapsed:?}"
    );

    drop(peer);
    app.teardown().await;
}

/// An in-flight ordinary HTTP request still completes across the same signal (criterion 31).
///
/// The HTTP drain is what must be *unchanged* by the socket drain sitting beside it, so the
/// request is put genuinely in flight before the signal and completed after it. It is written by
/// hand over a [`TcpStream`] because that is the only way to hold a request open: the head and
/// half the body go out, the shutdown is triggered, and only then does the rest of the body
/// follow. A client library would have sent the whole request before returning and there would be
/// nothing in flight to assert about.
///
/// `Connection: close` so the response can be read to end-of-file without parsing a length, and
/// the whole exchange stays well inside `request_timeout_secs`.
#[tokio::test]
async fn an_in_flight_http_request_still_completes_across_the_shutdown_signal() {
    let mut app = TestApp::new().await;
    let email = unique_email("inflight");
    let body = json!({ "email": email }).to_string();
    let (head, tail) = body.split_at(body.len() / 2);

    let mut stream = TcpStream::connect(app.addr)
        .await
        .expect("connect to the test server");
    stream
        .write_all(
            format!(
                "POST /api/auth/forgot-password HTTP/1.1\r\n\
                 Host: {}\r\n\
                 Content-Type: application/json\r\n\
                 Content-Length: {}\r\n\
                 Connection: close\r\n\
                 \r\n\
                 {head}",
                app.addr,
                body.len()
            )
            .as_bytes(),
        )
        .await
        .expect("write the request head and the first half of its body");
    // Long enough for the server to have parsed the head and be waiting on the body.
    tokio::time::sleep(Duration::from_millis(200)).await;

    let trigger = app.trigger.take().expect("the shutdown trigger is unused");
    let _ = trigger.send(());
    tokio::time::sleep(Duration::from_millis(200)).await;

    stream
        .write_all(tail.as_bytes())
        .await
        .expect("write the rest of the body after the signal");
    let response = read_head(&mut stream, "the in-flight request's response").await;

    assert!(
        response.starts_with("HTTP/1.1 202"),
        "a request already in flight must still be answered across a shutdown, got: {response}"
    );

    app.teardown().await;
}

// === Criterion 38: the envelope on the wire =====================================

/// The envelope a client actually reads, pinned byte for byte (criterion 38).
///
/// The snapshot is taken of the **frame off the socket**, not of `serde_json::to_string` — the
/// unit test beside `RealtimeMessage` already pins the serializer, and what this criterion is
/// about is the bytes that survive the whole path: the registry's queue, the socket task's write,
/// and the transport's framing. `type` rather than `messageType` is the `#[serde(rename)]`; the
/// dotted discriminator and the `{}` payload are the contract §5 states and the README publishes.
///
/// Inline, as every other snapshot in this repository is, so the expected bytes are readable in
/// the same screen as the assertion and no `.snap` file can drift away from it.
#[tokio::test]
async fn the_envelope_on_the_wire_is_pinned_byte_for_byte() {
    let app = TestApp::new().await;
    let account = app.account("envelope").await;
    let token = app.token(account.user_id, ChronoDuration::minutes(15));
    let (mut socket, _) = app.connect_by_subprotocol(&token).await;

    app.realtime
        .send_to_user(account.user_id, &RealtimeMessage::session_revoked())
        .await;
    let frame = next_frame(&mut socket, Duration::from_secs(5), "the pushed envelope").await;

    insta::assert_snapshot!(text_of(&frame, "the pushed envelope"), @r###"{"type":"session.revoked","payload":{}}"###);

    app.teardown().await;
}
