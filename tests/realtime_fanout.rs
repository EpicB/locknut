//! The realtime slice at the **fanout tier**: two routers, each with its own
//! [`ConnectionRegistry`], over **one** real Redis, in one process
//! (spec 2026-08-03-realtime-websocket-push, criteria 14, 15, 16; technical-spec §11, §18).
//! **Bare `§` references are to that technical spec.**
//!
//! Two registries in one process is what stands in for two instances, and it is not an
//! approximation: the registry *is* "who is connected here", so two of them with two
//! [`RedisFanout`]s over them — two instance ids, two subscribers, one channel — differ from two
//! deployed replicas in nothing this file asserts about. Each instance is assembled the way
//! `main.rs` assembles the real one (see [`TestCluster::instance`]) and served on its own
//! ephemeral port, so every socket here was opened by a client that completed an RFC 6455
//! handshake against a real `axum::serve`.
//!
//! ## Isolation is by **account id**, not by channel
//!
//! [`PUSH_CHANNEL`](rust_backend::utilities::realtime::fanout::PUSH_CHANNEL) is one global constant —
//! `ws:v1:push` — and **nothing namespaces it per test** (§11.2 deliberately: the account id rides
//! in the payload so the name can be constant). So two tests in this binary running in parallel
//! publish onto the same channel, every subscriber in the process receives every one of those
//! payloads, and so would any other binary pointed at the same Redis.
//!
//! What makes that safe is that a push carries an account id and a registry delivers only to
//! connections it holds for that id: a payload addressed to an id no other test uses reaches
//! exactly the registries this test built and is dropped by every other. **That — and not the
//! channel — is what makes this suite parallel-safe**, so every id here is unique across tests,
//! across runs and across processes:
//!
//! - **Account ids** come from Postgres, and a freshly migrated schema hands out `1, 2, 3…`, which
//!   would collide between two tests instantly. So [`TestCluster::new`] restarts the `users`
//!   sequence at a nanosecond-derived base ([`unique_id`]) before the first account is registered.
//!   The socket's binding is the token's subject (criterion 8) and the token's subject is that
//!   row's id, so this is the only place the id can be chosen.
//! - **Probe ids** ([`Probe`]) are drawn from the same clock and never reach the database at all.
//!
//! ## The subscriber is spawned at boot, and there is a gap before it is listening
//!
//! `main.rs` draws the instance id, wraps the registry in a [`RedisFanout`], spawns
//! `run_subscriber()` on it and puts the same value on the state as `Arc<dyn IRealtimePush>`;
//! [`TestCluster::instance`] does exactly that, in that order. The subscription is therefore
//! established *asynchronously*, and a message published before the `SUBSCRIBE` lands is **lost —
//! no replay, no buffer** (§11.3, D31 inherited). Racing it would make every test here flaky in the
//! direction that passes locally and fails on a loaded CI box.
//!
//! **How readiness is established:** [`wait_until_subscribed`] registers a throwaway connection on
//! the receiving instance's registry under a probe id and pushes to that id from *another*
//! instance in a bounded poll, until one arrives. A payload that has travelled Redis and come back
//! out of that instance's subscriber is proof the subscription is live — the only proof available,
//! since neither `RedisHandle` nor `RedisFanout` exposes the subscription's state, and the right
//! one, because it is the same path the assertion under test uses. It is registry-level rather
//! than socket-level because a socket would add a handshake, an account row and a write to the
//! wire to a question none of them bear on.
//!
//! ## Isolation is by schema, not by transaction (D26)
//!
//! Copied wholesale from `tests/realtime.rs`, for the reasons it states in full: the state holds a
//! `RepositoryFactory` over a pooled connection and several requests are genuinely in flight at
//! once. Each test gets a **private Postgres schema** with this file's own prefix, the real
//! [`Migrator`] applied inside it, `DROP SCHEMA … CASCADE` at the end, and a sweep of same-prefix
//! debris a panicking test left behind. Nothing lands in `public`.
//!
//! **Both instances of a cluster share that schema and that pool**, which is what two replicas do:
//! they share a database. What makes them separate instances is a separate registry, a separate
//! instance id and a separate subscriber, and those are separate here.
//!
//! ## An absent Redis fails this binary loudly
//!
//! Every live instance takes [`common::test_cache`], which pings — the convention
//! `tests/rate_limit.rs` set. A stopped Redis is a panic naming `docker compose up -d`, never a
//! quiet skip, and there is no `#[ignore]` anywhere in this file (CLAUDE rule 10).
//!
//! ## Short configured values, never the defaults (§18)
//!
//! [`fanout_settings`] overwrites every number an assertion here could wait on: the heartbeat is
//! [`SLOW_HEARTBEAT`] so that no reap can fall inside a window below, the KDF is at a test cost
//! because every fixture account is registered through the real endpoint, and every rate-limit
//! budget is lifted out of the way ([`UNREACHABLE_BUDGET`]) because all three tests drive the
//! loopback address.
//!
//! What is *not* handled by a configured number is the server's heartbeat ping. A socket here is
//! opened before [`wait_until_subscribed`], whose bound alone exceeds any heartbeat interval that
//! would still be a short test value, so a ping can legitimately land in a read window; every read
//! goes through [`message_within`], which skips control frames. "Nothing arrived" therefore means
//! no *message* arrived, which is what criteria 15 and 16 are claims about.
//!
//! ## Ordering and eventual state, never an instant (§19 risk 3)
//!
//! Every wait is bounded polling or a bounded read, never a fixed sleep. Criterion 15's
//! "exactly once" does not rest on a window at all — it rests on a causal barrier
//! ([`a_locally_delivered_message_is_not_delivered_a_second_time_when_it_returns`]), because a
//! window can only ever say "not yet".
//!
//! ## What this file deliberately does not cover
//!
//! Criteria 1–13 and 17–39 are other boxes'. Two limits inside criterion 16 are named here rather
//! than left to be discovered:
//!
//! - **"the failure appears in the log"** is not asserted. The line is
//!   `RedisHandle::publish`'s WARN, one layer below `src/utilities/realtime/` (the 2026-08-04 amendment on
//!   task 11's WARN says why it is there and not here), and capturing it needs the *global*
//!   `tracing` subscriber — which in a binary whose tests run in parallel would capture every
//!   other test's output too. `LogCapture` is claimed by criterion 7's test in `tests/realtime.rs`.
//! - **"and nowhere else"** is asserted only in the shape a test can assert it: the push returns
//!   `()` (D37), so there is no error to escape to a caller, and what is checked is that the call
//!   returns promptly and that delivery to this instance's socket is unaffected.

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::http::StatusCode;
use axum::http::header::SEC_WEBSOCKET_PROTOCOL;
use chrono::Duration as ChronoDuration;
use futures_util::StreamExt;
use rust_backend::core::entities::user;
use rust_backend::core::enums::UserRole;
use rust_backend::core::settings::config::{RedisSettings, Settings};
use rust_backend::core::settings::session::SessionContext;
use rust_backend::core::utilities::realtime::IRealtimePush;
use rust_backend::infrastructure::persistence::{Q, RepositoryFactory};
use rust_backend::migrations::Migrator;
use rust_backend::utilities::realtime::{
    ConnectionHandle, ConnectionRegistry, RealtimeMessage, RedisFanout,
};
use rust_backend::utilities::redis::RedisHandle;
use rust_backend::web::controllers::ws::REALTIME_SUBPROTOCOL;
use rust_backend::web::extensions::jwt;
use rust_backend::web::startup;
use sea_orm::{
    ColumnTrait, ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection,
    Statement,
};
use sea_orm_migration::MigratorTrait;
use serde_json::json;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::http::Request as HandshakeRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

// === Harness ===================================================================

/// The name every per-test schema starts with — this file's own, distinct from every other
/// suite's, so the sweeps can never collect each other's live schemas. Also the sweep's `LIKE`
/// pattern, so it must not collide with anything a human would create.
const SCHEMA_PREFIX: &str = "test_fanout_";

/// How old a leftover schema must be before the sweep drops it. Comfortably longer than a whole
/// `cargo test` run, so a concurrently running suite's live schemas are never taken out from under
/// it, and short enough that the next run cleans up after a crashed one.
const STALE_SCHEMA_SECS: u64 = 600;

/// The heartbeat interval every instance here runs with.
///
/// Ten seconds: not the committed default of thirty (§18), and long enough that a reap — which
/// takes `interval × (misses + 1)`, thirty seconds — cannot happen inside any window below. No
/// test here is *about* the heartbeat, so this value exists only to stay out of the way.
///
/// **It is deliberately not relied on to keep pings out of a read window**, because it cannot be.
/// A socket here is opened *before* [`wait_until_subscribed`], which is bounded at
/// [`SUBSCRIBE_WINDOW`], so the interval between opening a socket and its last read is budgeted at
/// up to `15 + 5 + 2 + 5` seconds — past this interval, and past any interval short enough to
/// still count as a configured test value. The reads themselves therefore skip control frames
/// ([`message_within`]); that, and not this number, is what makes "nothing arrived" mean no
/// *message* arrived.
const SLOW_HEARTBEAT: Duration = Duration::from_secs(10);

/// How long a frame that is expected to arrive is waited for.
///
/// Five seconds, for a delivery that in practice takes single-digit milliseconds: load can only
/// delay, so the generous side is the safe side of a bound whose failure means "never arrived".
const DELIVERY_WINDOW: Duration = Duration::from_secs(5);

/// How long a socket that must stay silent is read for.
///
/// Two seconds, and the number is only a backstop: criterion 15's silence is established causally
/// (see that test) rather than by waiting, and criterion 16's is established by a control push
/// that must arrive on the same socket afterwards. Both are still read for a window rather than
/// polled once, because "nothing" needs a wait or it only says "nothing *yet*".
const QUIET_WINDOW: Duration = Duration::from_secs(2);

/// The ceiling on establishing that an instance's subscriber is listening.
///
/// Fifteen seconds because the cost of being wrong is asymmetric: a `SUBSCRIBE` normally lands in
/// milliseconds, but the subscriber's own reconnect backoff starts at one second and doubles
/// (`SUBSCRIBE_BACKOFF_MIN`), so a Redis that blinked at exactly the wrong moment can legitimately
/// take several seconds. A test that gave up sooner would report a fanout defect for a pause the
/// product documents.
const SUBSCRIBE_WINDOW: Duration = Duration::from_secs(15);

/// How long each probe push waits for its answer before the next one is sent.
///
/// The poll interval of [`wait_until_subscribed`], not a delivery bound: a probe that goes
/// unanswered is the ordinary state before the `SUBSCRIBE` lands, and the next one costs one
/// `PUBLISH`.
const PROBE_INTERVAL: Duration = Duration::from_millis(100);

/// The bound on a handshake.
///
/// `/ws` is mounted **outside** the shared `TimeoutLayer` (§12 and its 2026-08-04 amendment), so a
/// slow upgrade has nothing on either side to end it, and an unbounded `connect_async` against a
/// wedged server would hang the whole binary — CI burns to its job limit and reports "cancelled"
/// with no failing test named. Generous enough that load cannot trip it, finite so a wedge is a
/// named failure instead of a hang.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

/// The same bound for an ordinary HTTP request, and for the same reason. Far above anything a
/// handler here is asked for, so it can only fire on a server that has stopped answering.
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);

/// A rate-limit budget no test in this file can reach. The limiter is real throughout — every
/// instance holds one over its own cache — and this is how it is kept from being what refuses a
/// registration a test expects to succeed.
const UNREACHABLE_BUDGET: u32 = 10_000;

/// The password every fixture account is registered with. Clears the DTO's 8-character floor.
const FIXTURE_PASSWORD: &str = "correct-horse-battery-staple";

/// Where the cut-off instance of criterion 16 points its cache.
///
/// Port 1 is IANA-reserved and nothing listens on it, so every connect is refused **immediately
/// and deterministically** — which is what "Redis unreachable" has to mean for that criterion to
/// be asserting anything. It is the address `src/utilities/realtime/fanout.rs`'s own unit tests use, for the
/// same reason.
///
/// **Why not `common::tolerant_cache()`**, which §18 and `tasks.md` box 13 both name. That helper
/// resolves to `common::mock_settings().redis.url`, which is the literal `redis://localhost:6379`
/// — and 6379 is a **live** Redis both on CI (the workflow's service container, which
/// `TEST_REDIS_URL` also points at) and on a developer box running `docker compose`. Built over it
/// this test would not merely be weak, it would be wrong: the cut-off instance's `PUBLISH` would
/// land on the very Redis the other instances subscribe to, and the "a push to a user on another
/// instance is lost" half below would fail in CI for the opposite of the reason it exists.
/// `tolerant_cache`'s doc claims only that it never pings, and that is all it does.
const UNREACHABLE_REDIS_URL: &str = "redis://127.0.0.1:1/";

/// The connect timeout the cut-off cache is built with.
///
/// One second, so the worst case for a `PUBLISH` that cannot land is bounded by something this
/// file chose rather than by the five-second default — and the observed case is a refused
/// connection, which returns at once (`RedisHandle::connect` sets `number_of_retries(0)`, so there
/// is no backoff loop behind it either).
const UNREACHABLE_CONNECT_TIMEOUT_SECS: u64 = 1;

/// The ceiling criterion 16's "the call still returns promptly" is asserted against.
///
/// Two seconds: above the one-second connect timeout a hanging Redis would cost, and three orders
/// of magnitude above the milliseconds a refused one actually costs. It fails on a push that
/// *waits* for the fanout, which is the behaviour the criterion forbids, and cannot fail on a
/// loaded machine.
const PROMPT_RETURN: Duration = Duration::from_secs(2);

/// Distinguishes concurrently-running tests within one process.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// One client's end of an upgraded connection.
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// The one envelope this slice defines, as it appears on the wire (criterion 38 pins it in
/// `tests/realtime.rs`; here it is what every delivery assertion compares against).
const SESSION_REVOKED: &str = r#"{"type":"session.revoked","payload":{}}"#;

/// Seconds since the epoch, or 0 if the clock is before it.
fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// An account id no other test, run or process will use.
///
/// **The whole of this suite's isolation** (module doc): the fanout channel is global, so an id is
/// the only thing that decides which registry a payload reaches. Nanoseconds since the epoch —
/// about `1.8e18`, comfortably inside `i64` until the year 2262 — plus a thousand per draw within
/// this process, so two draws in the same nanosecond are still distinct and a run's account ids
/// (which the database allocates *consecutively* from a base drawn here) cannot walk into the next
/// draw's.
fn unique_id() -> i64 {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_nanos()).unwrap_or(0));
    let within_run = i64::try_from(COUNTER.fetch_add(1, Ordering::Relaxed)).unwrap_or(0);

    since_epoch.saturating_add(within_run.saturating_mul(1_000))
}

/// An email nobody else will use, with this file's own prefix.
///
/// The private schema already isolates the `users` row; this is for the **shared Redis**, where a
/// per-recipient counter keyed on the address outlives the process.
fn unique_email(label: &str) -> String {
    format!("fanout-{label}-{}@example.com", unique_id())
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

/// Settings for every instance in this binary: the shared inert defaults, every rate-limit
/// dimension lifted out of the way, the KDF at a test cost, and the heartbeat replaced with a
/// short-but-quiet one (§18, module doc).
///
/// The per-account cap and the shutdown grace are left at the harness defaults deliberately: no
/// test here opens more than two connections for one account and none triggers a drain, so
/// overriding them would be noise rather than a short configured value.
fn fanout_settings() -> Settings {
    let mut settings = common::mock_settings();

    // Every counter a registration spends, lifted, and the windows shortened so a rerun inside
    // fifteen minutes starts from a nearly clean counter rather than accumulating. Every instance
    // here is driven from the same loopback source address, so the source dimension in particular
    // would otherwise be shared by every test in the binary.
    settings.auth.rate_per_account_max_attempts = UNREACHABLE_BUDGET;
    settings.auth.rate_per_account_window_secs = 60;
    settings.auth.rate_per_source_max_attempts = UNREACHABLE_BUDGET;
    settings.auth.rate_per_source_window_secs = 60;
    settings.auth.rate_per_recipient_max_attempts = UNREACHABLE_BUDGET;
    settings.auth.rate_per_recipient_window_secs = 60;
    settings.auth.backoff_source_failure_threshold = UNREACHABLE_BUDGET;
    settings.auth.backoff_account_failure_threshold = UNREACHABLE_BUDGET;

    // Below the production cost: every fixture account is registered through the real endpoint,
    // and production parameters would add seconds per account for nothing this file asserts.
    settings.auth.argon2_memory_kib = 8_192;
    settings.auth.argon2_iterations = 2;

    settings.realtime.heartbeat_interval_secs = SLOW_HEARTBEAT.as_secs();

    settings
}

/// A cache handle pointed at [`UNREACHABLE_REDIS_URL`].
///
/// `RedisHandle::connect` is tolerant by design — it hands back a handle against a dead server so
/// an unreachable cache degrades readiness rather than aborting boot — which is exactly what
/// criterion 16 needs and what makes the outage assertable at all.
async fn unreachable_cache() -> RedisHandle {
    RedisHandle::connect(&RedisSettings {
        url: UNREACHABLE_REDIS_URL.to_owned(),
        connect_timeout_secs: UNREACHABLE_CONNECT_TIMEOUT_SECS,
    })
    .await
    .expect("the tolerant connect returns Ok even with no server listening")
}

/// Drops any same-prefix schema older than [`STALE_SCHEMA_SECS`] — best effort.
///
/// The self-heal for a panicking test, which never reaches its own [`TestCluster::teardown`].
/// Every failure is swallowed: two concurrent tests may pick the same victim, and losing that race
/// is not a test failure. The `\_` escapes are real — `_` is a single-character wildcard in `LIKE`,
/// so the unescaped pattern would match names that merely resemble the prefix.
async fn drop_stale_schemas(conn: &DatabaseConnection) {
    let listing = Statement::from_string(
        DatabaseBackend::Postgres,
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_fanout\_%'",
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

/// One test's world: a private schema with the real migration set inside it, the pool every
/// instance shares, and the signing key every token is minted with.
///
/// The instances themselves are **not** fields. Each is a value the test holds, so it can be
/// dropped — and its server and subscriber aborted — at a point the test chooses, and so that a
/// test needing three of them is not a harness change.
struct TestCluster {
    /// The admin connection, used for the schema DDL and shared with every instance's pool.
    conn: DatabaseConnection,
    schema: String,
    /// For reading a registered account's row back, through the repository, so D16's soft-delete
    /// filter applies (CLAUDE rule 5).
    db: RepositoryFactory,
    /// One `Settings` for the whole cluster. Every instance is built from a *value-identical*
    /// [`fanout_settings`], which is what replicas of one service have; this copy is what the
    /// tests sign tokens against and build the lone publisher's registry from.
    settings: Arc<Settings>,
    http: reqwest::Client,
}

impl TestCluster {
    /// A migrated private schema whose `users` sequence starts at an id no other test will use.
    async fn new() -> Self {
        let schema = unique_schema();

        let mut options = ConnectOptions::new(common::test_database_url());
        options
            .set_schema_search_path(schema.clone())
            // Generous: two or three instances share this pool, each serving requests and socket
            // upgrades that read the account row.
            .max_connections(10)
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

        // The one line this file's isolation rests on (module doc). A fresh schema's `BIGSERIAL`
        // hands out 1, 2, 3…, and an account id is what decides which registry a fanout payload
        // reaches — so two tests in this binary would address each other's sockets. The sequence
        // is resolved through `pg_get_serial_sequence` rather than by spelling
        // `users_user_id_seq`, so a rename in the migration is a failure here rather than an
        // isolation hole that still passes. `false` as the third argument makes `base` the *next*
        // value handed out rather than the last one used.
        let base = unique_id();
        conn.execute_unprepared(&format!(
            "SELECT setval(pg_get_serial_sequence('\"{schema}\".users', 'user_id'), {base}, false)"
        ))
        .await
        .expect("restart this test's account-id sequence at a globally unique base");

        Self {
            db: RepositoryFactory::new(conn.clone()),
            conn,
            schema,
            settings: Arc::new(fanout_settings()),
            http: reqwest::Client::builder()
                .no_proxy()
                // Bounded for the reason [`HANDSHAKE_TIMEOUT`] gives: `send()` waits forever by
                // default, and a handler that stops answering must fail this binary rather than
                // hang it.
                .timeout(HTTP_TIMEOUT)
                .build()
                .expect("build the test HTTP client"),
        }
    }

    /// One instance: its own registry, its own [`RedisFanout`] over `cache`, its own subscriber,
    /// and a real server over the assembled router.
    ///
    /// **This is `main.rs`'s composition, in `main.rs`'s order**, because a difference here would
    /// be a difference between what ships and what is tested: the registry is built first, the
    /// fanout wraps it and draws this instance's id, `run_subscriber()` is spawned on an `Arc`
    /// clone of that same fanout — one value, so the instance recognises its own published
    /// payloads (criterion 15) — and the same `Arc` goes on the state as
    /// `Arc<dyn IRealtimePush>`. The harness builds the state with the bare registry in that
    /// field, so overwriting it is what puts the fanout under every push a test makes.
    ///
    /// One thing is deliberately *not* rebuilt: `state.auth` keeps the bare registry it was
    /// constructed with, unlike `main.rs` where the auth service also holds the fanout. No test
    /// here resets a password, so the difference is unreachable; a test that did would have to
    /// rebuild the service the way `tests/realtime.rs` does for its stalled push.
    ///
    /// The `JoinHandle`s are kept and aborted on drop ([`Instance`]'s `Drop`), so a test's
    /// instances do not outlive it — a subscriber left running would go on decoding every payload
    /// every later test publishes.
    async fn instance(&self, cache: RedisHandle) -> Instance {
        let mut state =
            common::app_state(fanout_settings(), self.conn.clone(), cache.clone()).await;

        let registry = Arc::clone(&state.registry);
        let fanout = Arc::new(
            RedisFanout::new(Arc::clone(&registry), cache)
                .expect("the instance id is drawn from the OS CSPRNG"),
        );
        let subscriber = tokio::spawn(Arc::clone(&fanout).run_subscriber());
        let realtime: Arc<dyn IRealtimePush> = fanout;
        state.realtime = Arc::clone(&realtime);

        let router = startup::build(state).expect("router builds");
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind an ephemeral port");
        let addr = listener.local_addr().expect("resolve the bound address");
        // `into_make_service_with_connect_info` is `main.rs`'s and is load-bearing rather than
        // ceremony: without it the credential endpoints this file registers accounts through
        // answer 500, because the rate limiter's extractor finds no peer address.
        //
        // No graceful shutdown future: nothing here asserts on the drain (that is criteria 29-31,
        // in `tests/realtime.rs`), and the server is stopped by `abort` on the way out.
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .expect("serve");
        });

        Instance {
            addr,
            registry,
            realtime,
            http: self.http.clone(),
            server,
            subscriber,
        }
    }

    /// The id of a registered account, created through `via`'s real registration endpoint.
    ///
    /// The id is the whole of what a caller needs: it is the token's subject, the key a registry
    /// delivers on, and — because [`TestCluster::new`] restarted the sequence — this suite's unit
    /// of isolation. The row is read back rather than assumed so that the id is the database's,
    /// through the repository so D16's filter applies (CLAUDE rule 5).
    ///
    /// **`via` must be an instance with a reachable cache.** The rate limiter fails *closed*, so a
    /// registration driven through an instance whose Redis is gone is refused with 429 — which is
    /// correct behaviour and would look here like a broken fixture. Criterion 16's test therefore
    /// registers through its live instance and connects the socket to the cut-off one.
    async fn account(&self, via: &Instance, label: &str) -> i64 {
        let email = unique_email(label);
        let (status, body) = via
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

        self.db
            .repository::<user::Entity>(&SessionContext::anonymous())
            .get_single(Q::<user::Entity>::new().filter(user::Column::Email.eq(&email)))
            .await
            .expect("the account lookup succeeds")
            .expect("the registered account is readable")
            .user_id
    }

    /// An access token signed with the cluster's real key.
    ///
    /// One key for every instance, which is what replicas of one service have — and what makes a
    /// token minted here usable against whichever instance a test dials.
    fn token(&self, user_id: i64, ttl: ChronoDuration) -> String {
        let auth = &self.settings.auth;

        jwt::sign(
            user_id,
            UserRole::User,
            0,
            auth.jwt_secret.as_bytes(),
            &auth.jwt_issuer,
            &auth.jwt_audience,
            ttl,
        )
        .expect("signing a test token succeeds")
    }

    /// Drops this test's schema and everything in it. Best effort: a panicking test never gets
    /// here, which is what [`drop_stale_schemas`] exists for.
    async fn teardown(self) {
        let _ = self
            .conn
            .execute_unprepared(&format!("DROP SCHEMA \"{}\" CASCADE", self.schema))
            .await;
    }
}

/// One "instance": a registry, a fanout with its own instance id, a subscriber, and a server.
struct Instance {
    /// Where this instance is listening. Every handshake and request against it goes here.
    addr: SocketAddr,
    /// This instance's connection map — where a delivery either lands or does not, and the only
    /// thing that makes two instances in one process two instances.
    registry: Arc<ConnectionRegistry>,
    /// The push seam as this instance holds it: the [`RedisFanout`] over the registry above, which
    /// is what a service pushing a message would call.
    realtime: Arc<dyn IRealtimePush>,
    http: reqwest::Client,
    server: JoinHandle<()>,
    subscriber: JoinHandle<()>,
}

impl Instance {
    /// One JSON POST through this instance's real server.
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

    /// An upgraded socket on this instance, authenticated by `token` in the subprotocol carrier
    /// (§2) — the browser's carrier, and the one `tests/realtime.rs` pins the negotiation of.
    ///
    /// # Panics
    /// Panics unless the server answered `101`, so a refused upgrade cannot be mistaken for a
    /// connected socket that later receives nothing.
    async fn connect(&self, token: &str) -> Socket {
        let request = HandshakeRequest::builder()
            .uri(format!("ws://{}/ws", self.addr))
            .header("Host", self.addr.to_string())
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", generate_key())
            .header(
                SEC_WEBSOCKET_PROTOCOL,
                format!("{REALTIME_SUBPROTOCOL}, {token}"),
            )
            .body(())
            .expect("a valid handshake request");

        let (socket, response) = match tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            connect_async(request),
        )
        .await
        {
            Ok(Ok(connected)) => connected,
            Ok(Err(error)) => panic!("the authenticated handshake completes: {error}"),
            Err(_) => panic!(
                "the handshake was never answered, not even refused, within {HANDSHAKE_TIMEOUT:?}"
            ),
        };
        assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);

        socket
    }

    /// A throwaway connection registered directly into this instance's registry, under an id no
    /// account has.
    ///
    /// See [`wait_until_subscribed`] for what it is for and why it is not a socket.
    fn probe(&self) -> Probe {
        let user_id = unique_id();
        let handle = self
            .registry
            .register(user_id)
            .expect("a probe connection is admitted");

        Probe { user_id, handle }
    }
}

impl Drop for Instance {
    /// Stops the server and the subscriber.
    ///
    /// Both tasks are detached and neither has an exit path of its own —`run_subscriber` never
    /// returns by design (§11.3) — so without this every instance any test built would go on
    /// holding a Redis connection and decoding every payload every later test publishes, for the
    /// life of the process.
    fn drop(&mut self) {
        self.server.abort();
        self.subscriber.abort();
    }
}

/// A publisher standing in for a third instance, with no server, no subscriber and no
/// connections.
///
/// It exists for one job: being a **foreign origin**. An instance discards payloads it published
/// itself (criterion 15), so an instance cannot prove its own subscriber is listening — the probe
/// has to come from somewhere else. Everything a publisher needs is the fanout and a registry for
/// it to wrap, so that is all this builds; a router, a port and an account row would be three
/// things the question does not turn on.
fn lone_publisher(settings: &Settings, cache: RedisHandle) -> Arc<RedisFanout> {
    let registry = Arc::new(ConnectionRegistry::new(&settings.realtime));

    Arc::new(
        RedisFanout::new(registry, cache).expect("the instance id is drawn from the OS CSPRNG"),
    )
}

/// A registered connection on some instance's registry, and the id it answers to.
struct Probe {
    user_id: i64,
    handle: ConnectionHandle,
}

impl Probe {
    /// Whether anything reached this probe within `within`.
    ///
    /// A bounded read rather than a poll: the delivery crosses a channel and a Redis round trip,
    /// so an immediate check would report "nothing" for a push that is merely in flight.
    async fn heard(&mut self, within: Duration) -> bool {
        matches!(
            tokio::time::timeout(within, self.handle.recv()).await,
            Ok(Some(_))
        )
    }

    /// Discards whatever is already queued, so the next thing heard is the next thing sent.
    async fn drain(&mut self) {
        while self.heard(Duration::from_millis(50)).await {}
    }
}

/// Waits until `probe`'s instance is demonstrably receiving what `from` publishes.
///
/// **Why this is needed at all** (module doc, §11.3): the subscriber is spawned at boot and
/// establishes its subscription asynchronously, and a message published before the `SUBSCRIBE`
/// lands is lost with no replay. Every assertion below about a cross-instance delivery would
/// otherwise be racing that gap — and criterion 15's would be *worse* than flaky: with the
/// subscription not yet live, no payload comes back at all, so a build with the self-discard
/// removed would pass.
///
/// **Why this is proof.** The probe is registered on the receiving instance's registry and the
/// pushes come from a different instance, so a payload that reaches it has been published to
/// Redis, delivered to that instance's subscriber and applied through its registry — the exact
/// path the test's own assertion depends on, established by walking it rather than by asking a
/// state nothing exposes.
///
/// # Panics
/// Panics after [`SUBSCRIBE_WINDOW`], naming what did not happen.
async fn wait_until_subscribed(from: &dyn IRealtimePush, probe: &mut Probe) {
    let started = Instant::now();

    loop {
        from.send_to_user(probe.user_id, &RealtimeMessage::session_revoked())
            .await;

        if probe.heard(PROBE_INTERVAL).await {
            return;
        }
        assert!(
            started.elapsed() < SUBSCRIBE_WINDOW,
            "the receiving instance's subscriber never delivered a probe push within \
             {SUBSCRIBE_WINDOW:?}; nothing that follows could have been asserted"
        );
    }
}

/// The first **message** off a socket within `within`, or `None` if none arrived in the whole
/// window. Every read in this file goes through here.
///
/// **Control frames are skipped, and that is the only reason this loops.** The server pings one
/// heartbeat interval after a socket opens (`src/utilities/realtime/socket.rs`, `heartbeat_start` = `now +
/// interval`) and tungstenite hands that `Ping` to the reader rather than swallowing it — its
/// auto-pong is *additional to* the frame, which is what `tests/realtime.rs`'s criterion 18 test
/// asserts against directly. Treating one as the frame under test would be wrong in both
/// directions: a ping ahead of a pushed message would fail a delivery assertion that is about a
/// message, and a ping inside a quiet window would report criterion 15's double delivery or
/// criterion 16's lost isolation for something neither the fanout nor the registry did. Neither is
/// hypothetical — see [`SLOW_HEARTBEAT`] for why no interval this file could configure keeps a ping
/// out of these windows.
///
/// This is where it diverges from the same-named helper in `tests/realtime.rs`, which must *not*
/// skip: four of that file's criteria are about the heartbeat itself.
///
/// The deadline is absolute, computed once, so a skipped ping shortens the remaining wait instead
/// of extending the window the caller asked for — a silence assertion cannot be lengthened by the
/// very frames it is ignoring.
///
/// # Panics
/// Panics on a transport error or a socket that ends, naming `describe`. Neither is a quiet
/// "nothing arrived": a socket that died is a different fact from one that stayed silent, and
/// returning `None` for it would let a dead socket pass a silence assertion.
async fn message_within(
    socket: &mut Socket,
    within: Duration,
    describe: &str,
) -> Option<WsMessage> {
    let deadline = Instant::now() + within;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(remaining, socket.next()).await {
            Ok(Some(Ok(WsMessage::Ping(_) | WsMessage::Pong(_)))) => continue,
            Ok(Some(Ok(message))) => return Some(message),
            Ok(Some(Err(error))) => panic!("{describe}: the socket failed: {error}"),
            Ok(None) => panic!("{describe}: the socket ended with no frame"),
            Err(_) => return None,
        }
    }
}

/// The next message off a socket, or a panic naming what was being waited for.
async fn next_frame(socket: &mut Socket, within: Duration, describe: &str) -> WsMessage {
    match message_within(socket, within, describe).await {
        Some(message) => message,
        None => panic!("{describe}: nothing arrived within {within:?}"),
    }
}

/// Whatever message arrived within `within`, or `None` if the socket stayed silent for the whole
/// window.
///
/// The partner of [`next_frame`] for every "receives nothing" assertion: "nothing" needs a bounded
/// wait, not an immediate poll, or it only says that nothing has arrived *yet*.
async fn frame_within(socket: &mut Socket, within: Duration) -> Option<WsMessage> {
    message_within(socket, within, "the socket proving it stays quiet").await
}

/// The text of a text frame, or a panic naming what arrived instead.
fn text_of(message: &WsMessage, describe: &str) -> String {
    match message {
        WsMessage::Text(text) => text.to_string(),
        other => panic!("{describe}: expected a text frame, got {other:?}"),
    }
}

// === Criterion 14: the hop between instances ====================================

/// A client connected to instance B receives a message pushed through instance A's registry
/// (criterion 14).
///
/// Two routers with two registries over one Redis, and the account's only socket is on B. The
/// delivery assertion alone would pass on a single shared registry — which is the arrangement
/// `tests/common/mod.rs` builds and the one every other suite uses — so the two counts afterwards
/// are what make this a statement about the *hop*: the publishing instance holds **no** connection
/// for the account, so nothing it did locally could have produced the frame, and the holding
/// instance holds exactly one, so the frame was written by the registry the payload had to travel
/// Redis to reach.
///
/// The readiness gate uses the publishing instance as the probe's origin: it is a different
/// instance id from the holding one, which is all a probe needs, and it exercises the same
/// publisher the assertion then uses.
#[tokio::test]
async fn a_client_on_one_instance_receives_a_message_pushed_through_another() {
    let cluster = TestCluster::new().await;
    let publishing = cluster.instance(common::test_cache().await).await;
    let holding = cluster.instance(common::test_cache().await).await;
    let account = cluster.account(&publishing, "crossing").await;
    let token = cluster.token(account, ChronoDuration::minutes(15));
    let mut socket = holding.connect(&token).await;
    let mut probe = holding.probe();
    wait_until_subscribed(publishing.realtime.as_ref(), &mut probe).await;

    publishing
        .realtime
        .send_to_user(account, &RealtimeMessage::session_revoked())
        .await;

    let frame = next_frame(
        &mut socket,
        DELIVERY_WINDOW,
        "the message pushed through the other instance",
    )
    .await;
    assert_eq!(
        text_of(&frame, "the cross-instance message"),
        SESSION_REVOKED
    );
    assert_eq!(
        publishing.registry.local_connection_count(account),
        0,
        "the publishing instance holds no connection for this account, so the delivery cannot \
         have been a local one — this is what makes the assertion above about the fanout"
    );
    assert_eq!(
        holding.registry.local_connection_count(account),
        1,
        "the receiving instance holds the account's only connection"
    );

    cluster.teardown().await;
}

// === Criterion 15: exactly once, not twice ======================================

/// A message delivered locally is **not** delivered a second time when the publisher's own
/// subscriber receives it back (criterion 15).
///
/// Local-first (§11.1) means the publishing instance has already written the message to its own
/// sockets before the `PUBLISH`, so every instance including that one then receives the payload;
/// the discard in `FanoutEnvelope::originated_at` is the whole of what stops the second delivery.
/// This test has to be able to fail if that discard is removed, and two things are arranged for
/// that:
///
/// **The subscription is live before the push.** Established through a lone publisher, because
/// this instance cannot probe itself — it would discard its own probe. Without the gate the
/// payload would never come back, and a build with the discard removed would pass here for the
/// same reason a correct one does, which is the worst outcome a test can have.
///
/// **The silence is causal, not merely timed.** After the push under test, the lone publisher
/// sends a marker to the probe. Its `PUBLISH` is issued only after the instance's own `PUBLISH`
/// has been *acknowledged* (the fanout awaits it, §11.1), and Redis fans a message out to
/// subscribers while it is processing that command — so the returning payload was written to this
/// instance's subscriber connection before the marker command was even received, and the
/// subscriber's loop handles messages one at a time in order. The marker arriving at the probe
/// therefore means the returning payload has already been *processed*: discarded, or — on a build
/// without the discard — queued for the socket. Only then is the socket read, and the window is a
/// bound on the socket task's write rather than a guess about the round trip.
#[tokio::test]
async fn a_locally_delivered_message_is_not_delivered_a_second_time_when_it_returns() {
    let cluster = TestCluster::new().await;
    let instance = cluster.instance(common::test_cache().await).await;
    let elsewhere = lone_publisher(&cluster.settings, common::test_cache().await);
    let account = cluster.account(&instance, "once").await;
    let token = cluster.token(account, ChronoDuration::minutes(15));
    let mut socket = instance.connect(&token).await;
    let mut probe = instance.probe();
    wait_until_subscribed(elsewhere.as_ref(), &mut probe).await;
    probe.drain().await;

    instance
        .realtime
        .send_to_user(account, &RealtimeMessage::session_revoked())
        .await;
    elsewhere
        .send_to_user(probe.user_id, &RealtimeMessage::session_revoked())
        .await;

    assert!(
        probe.heard(DELIVERY_WINDOW).await,
        "the marker published after the push under test must come back, or nothing below can \
         claim the returning payload has been seen"
    );
    let delivered = next_frame(&mut socket, DELIVERY_WINDOW, "the local delivery").await;
    assert_eq!(text_of(&delivered, "the local delivery"), SESSION_REVOKED);
    assert!(
        frame_within(&mut socket, QUIET_WINDOW).await.is_none(),
        "the push was delivered locally and then came back through this instance's own \
         subscriber; delivering it again is the double-delivery local-first would otherwise cause"
    );

    cluster.teardown().await;
}

// === Criterion 16: an unreachable Redis costs the local socket nothing ===========

/// With Redis unreachable, a push to a user connected to **this** instance is still delivered and
/// the call still returns promptly; a push to a user on another instance is lost (criterion 16).
///
/// This is the executable form of §11.1's entire argument. Local-first was chosen over the
/// uniform "publish everything and deliver on receipt" precisely so that an outage cannot stop
/// delivery to sockets this process is already holding — a dependency nothing between the registry
/// and the socket actually has — and without this test that choice is a paragraph.
///
/// **The outage is real and deterministic**: the cut-off instance's cache points at a port nothing
/// listens on ([`UNREACHABLE_REDIS_URL`], which also says why `common::tolerant_cache()` is not
/// what that needs), and the ping asserted first is the precondition rather than a formality — a
/// reachable "unreachable" cache would make every assertion below vacuous.
///
/// **Three assertions, and each covers a way the others could pass wrongly:**
///
/// - The local socket receives, which is the criterion's subject.
/// - The call returns inside [`PROMPT_RETURN`]. The push returns `()` by design (D37), so "did not
///   error" is not a thing a caller can observe and not a thing this can assert; what an outage
///   could still do to a caller is *stall* it, and that is what is measured.
/// - The socket on the live instance receives nothing — the criterion's stated loss — and then
///   **does** receive a control push from a live publisher afterwards. The control is what makes
///   the silence mean the outage: without it, a socket that had failed to register, or an instance
///   whose subscriber had died, would produce the same silence and the same green.
#[tokio::test]
async fn a_push_reaches_this_instances_socket_while_redis_is_unreachable() {
    let cluster = TestCluster::new().await;
    let cache = unreachable_cache().await;
    assert!(
        cache.ping().await.is_err(),
        "this test asserts what survives a Redis outage, so its cache must genuinely be \
         unreachable; a reachable one would make every assertion below vacuous"
    );
    let cut_off = cluster.instance(cache).await;
    let live = cluster.instance(common::test_cache().await).await;
    // Through the live instance: the rate limiter fails closed, so a registration driven through
    // the cut-off one would be refused with 429.
    let account = cluster.account(&live, "outage").await;
    let token = cluster.token(account, ChronoDuration::minutes(15));
    let mut here = cut_off.connect(&token).await;
    let mut elsewhere = live.connect(&token).await;
    let publisher = lone_publisher(&cluster.settings, common::test_cache().await);
    let mut probe = live.probe();
    wait_until_subscribed(publisher.as_ref(), &mut probe).await;

    let started = Instant::now();
    cut_off
        .realtime
        .send_to_user(account, &RealtimeMessage::session_revoked())
        .await;
    let returned = started.elapsed();

    let delivered = next_frame(
        &mut here,
        DELIVERY_WINDOW,
        "the local delivery during the outage",
    )
    .await;
    assert_eq!(
        text_of(&delivered, "the local delivery during the outage"),
        SESSION_REVOKED,
        "nothing between the registry and the socket needs Redis, so an outage must cost this \
         delivery nothing"
    );
    assert!(
        returned < PROMPT_RETURN,
        "the push must return promptly with the cache gone, not wait on it; it took {returned:?}"
    );
    assert!(
        frame_within(&mut elsewhere, QUIET_WINDOW).await.is_none(),
        "a push to a connection held by another instance is lost while Redis is unreachable — \
         the stated behaviour (§11.1), not a bug"
    );

    // The control: the same socket, reached from a publisher whose Redis is fine. This is what
    // stops the silence above passing for a socket that was never reachable at all.
    publisher
        .send_to_user(account, &RealtimeMessage::session_revoked())
        .await;
    let control = next_frame(
        &mut elsewhere,
        DELIVERY_WINDOW,
        "the control push from a live publisher",
    )
    .await;
    assert_eq!(
        text_of(&control, "the control push"),
        SESSION_REVOKED,
        "the other instance's socket was reachable throughout; only the cut-off instance's \
         publish was lost"
    );

    cluster.teardown().await;
}
