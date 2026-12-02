//! **The per-request timeout survived the routing change** (spec 2026-08-03-realtime-websocket-push
//! criterion 33; technical-spec §12, §19 risk 1, and §12's 2026-08-04 amendment). **Bare `§`
//! references are to that technical spec.**
//!
//! Task 9 moved the socket surface out from under the shared `ServiceBuilder` by merging it
//! **after** `.layer(middleware)`. The risk that edit carries is not the socket's — it is D49's
//! risk a second time, and §19 states it plainly: *a subtle merge-order mistake silently removes
//! the timeout from more than the socket route*. Move any one of the four `merge(bounded(…))`
//! calls below that `.layer(middleware)` line and every route on that surface loses its deadline,
//! the router still builds, every other test in this repository still passes, and the symptom
//! arrives in production as a request that hangs instead of answering. This file is that edit's
//! only behavioural oracle, so it asserts over **all four** bounded surfaces rather than over one.
//!
//! ## Why the obvious test is not here (§12's 2026-08-04 amendment)
//!
//! The test this criterion invites is "hold a socket open past `request_timeout_secs` and observe
//! that it is still open". It is not written, because it proves nothing: `TimeoutLayer` bounds the
//! **response future** and nothing else — the `Sleep` lives inside the `ResponseFuture` and is
//! dropped with it the moment the inner service yields a response
//! (`tower-http-0.7.0/src/timeout/service.rs:114-151`) — and `WebSocketUpgrade::on_upgrade`
//! `tokio::spawn`s the socket task and then synchronously returns the 101
//! (`axum-0.8.9/src/extract/ws.rs:347-377`). An upgraded socket left that clock in microseconds,
//! before task 9 and after it identically. Criterion 33's *rationale* clause ("a socket that lives
//! longer than that timeout is the point of the move") is therefore false, as are D21's and
//! `spec.md`'s statements of the same claim; the amendment corrects all three and asks for the
//! pointer to sit here, in the test where the next reader meets the criterion.
//!
//! Its **assertion** clause is untouched and is the whole of what this file executes: the
//! per-request timeout still governs every non-socket route, at the configured value.
//!
//! ## Criterion 34 is not here either, and is not missing
//!
//! It is discharged in `tests/body_limits.rs`, whose existing assertions task 9 left
//! byte-for-byte unmodified: `assert_enveloped_refusal` and the three matrix tests over
//! `common::declared_route_paths()` still require every surface to refuse at exactly its
//! configured cap, and box 9 *added* the socket surface's case
//! (`assert_the_socket_surface_answered_405`, `the_socket_surface_carries_no_body_limit_at_any_size`)
//! rather than editing or skipping anything. Restating any of it here would give the matrix a
//! second, drifting copy — the one thing a body-limit assertion must not have.
//!
//! ## How a route is made to run long, and why not the two other candidates
//!
//! Nothing in this tree exposes a "sleep for N seconds" route, so the stall has to come from a
//! request that the server cannot finish answering. Three arrangements were available:
//!
//! 1. **The password-reset response-time floor.** `auth.password_reset_min_duration_ms` is
//!    configurable and `hold_until` sleeps on the response path, so a floor above the timeout does
//!    produce a 408. It was rejected on reach and on dependencies: the floor exists on exactly two
//!    **public** routes, so it could say nothing about the protected, administrator or upload
//!    surfaces — the three whose merge order this file is here to check — and `hold_until` is
//!    skipped for `AppError::RateLimited`, so the arrangement needs a live Redis or the handler
//!    answers 429 in milliseconds and the stall never happens.
//! 2. **`tests/notifications.rs`'s gate.** That suite parks a notice send at a `Semaphore` and
//!    bounds the request with a `RESPONSE_BUDGET` deliberately set *above* `request_timeout_secs`,
//!    so that a response which ever did wait for the send fails as a wrong status rather than as a
//!    hung test. That is the mirror image of what is needed here: the send is detached, so the gate
//!    holds a spawned task and never the response future, and nothing about it can reach the layer.
//! 3. **A request body that never finishes arriving** — what this file does. axum runs an
//!    endpoint's `FromRequestParts` extractors first and its single `FromRequest` extractor last,
//!    so on every route below the `Json` or `Multipart` argument is awaiting a body the client is
//!    still holding back. That await is inside the response future, which is precisely what
//!    `TimeoutLayer` bounds, and it needs no configuration, no Redis and no reachable service: the
//!    public route stalls before its handler runs at all. One byte is withheld, not a large body,
//!    so nothing here is near a body limit and the two surfaces cannot be confused.
//!
//! A dribbled body needs a **real server** — `oneshot` hands the router a body that is already
//! complete — so this file drives raw `TcpStream`s in the shape `tests/realtime.rs` established for
//! criterion 31.
//!
//! ## Isolation is by schema, not by transaction (D26)
//!
//! Three of the four surfaces are behind `require_authenticated`, which performs a real
//! verify-then-load against the database before the body is ever read, so the tokens here have to
//! name live rows. `AppState` holds a [`RepositoryFactory`] over a pooled connection, so a test
//! transaction would be invisible to the router; each test therefore gets a **private Postgres
//! schema** with this file's own prefix, the real [`Migrator`] inside it, `DROP SCHEMA … CASCADE`
//! at the end, and a sweep of same-prefix debris a panicking test left behind — the mechanism
//! `tests/realtime.rs` and `tests/reference_data.rs` use, copied rather than reinvented. Nothing
//! lands in `public`, which `tests/migrations.rs` requires to stay unmigrated.
//!
//! **Redis is not required**, and that is [`common::tolerant_cache`]'s stated purpose: no route
//! driven here reaches the cache or the rate limiter, because every one of them is still inside its
//! body extractor when the deadline fires.
//!
//! ## Short configured values, never the defaults (§18)
//!
//! The production timeout is 30 seconds and `common::mock_settings`'s is 5. This file runs at
//! [`FAST_TIMEOUT`] and [`SLOW_TIMEOUT`], neither of which is either of those, so a build that
//! read some *other* duration out of the configuration could not accidentally agree with an
//! assertion here. Every bound is read back off the [`Settings`] the router was built from and no
//! assertion names a number.
//!
//! ## Ordering and eventual state, never an instant (§19 risk 3)
//!
//! Load can only ever **delay** a timer, so the lower bound — "the answer did not arrive before the
//! configured deadline" — is asserted strictly and is the one a wrong or absent configured value
//! breaks, while every upper bound is generous. Nothing here sleeps for a fixed period and then
//! reads once: a stalled request is read under a bound that fails by name, because the regression
//! this file exists to catch is *a request that never answers*, and an unbounded read of one would
//! hang the binary rather than fail it.
//!
//! There is no `#[ignore]` anywhere in this file and no condition under which a test here is
//! skipped (CLAUDE rule 10).
//!
//! [`RepositoryFactory`]: rust_backend::infrastructure::persistence::RepositoryFactory

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::Duration as ChronoDuration;
use rust_backend::core::entities::user;
use rust_backend::core::enums::UserRole;
use rust_backend::core::settings::config::Settings;
use rust_backend::infrastructure::persistence::RepositoryFactory;
use rust_backend::migrations::Migrator;
use rust_backend::web::extensions::jwt;
use rust_backend::web::startup;
use sea_orm::ActiveValue::Set;
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement,
};
use sea_orm_migration::MigratorTrait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

// === Harness ===================================================================

/// The name every per-test schema starts with — this file's own, distinct from every other suite's,
/// so the sweeps can never collect each other's live schemas. Also the sweep's `LIKE` pattern, so
/// it must not collide with anything a human would create.
const SCHEMA_PREFIX: &str = "test_reqtimeout_";

/// How old a leftover schema must be before the sweep drops it. Comfortably longer than a whole
/// `cargo test` run, so a concurrently running suite's live schemas are never taken out from under
/// it, and short enough that the next run cleans up after a crashed one.
const STALE_SCHEMA_SECS: u64 = 600;

/// The configured per-request timeout every test here runs at, except the one that is about the
/// value itself.
///
/// Two seconds: the shortest value the rest of the configuration admits, since
/// `validate_database` refuses a `database.acquire_timeout_secs` that is not strictly below
/// `server.request_timeout_secs` and an acquire timeout of zero is refused in its own right — so
/// [`timeout_settings`] lowers the acquire timeout to one second beside it and this cannot go
/// lower. It is deliberately neither the production 30 nor `common::mock_settings`'s 5.
const FAST_TIMEOUT: Duration = Duration::from_secs(2);

/// The second configured value, for the one test that has to show the deadline is *read* rather
/// than fixed (see [`the_deadline_is_the_configured_value_and_not_a_number_in_the_layer`]).
///
/// Six seconds: three times [`FAST_TIMEOUT`], so the two windows cannot overlap under any load this
/// machine is likely to be under, and — like it — neither the production default nor the harness's.
const SLOW_TIMEOUT: Duration = Duration::from_secs(6);

/// How far past a configured deadline an answer is still accepted.
///
/// Generous on purpose and in the only direction load can move a timer: a late 408 is a loaded
/// machine, an early one is a wrong configured value and is asserted strictly. Finite rather than
/// absent because the regression this file catches is *no answer at all*, and an unbounded read of
/// a request the server will never finish hangs the whole binary — CI then burns to its job limit
/// and reports "cancelled" with no failing test named.
const LATENESS_ALLOWANCE: Duration = Duration::from_secs(8);

/// A syntactically-plausible Argon2id PHC string. Nothing here verifies a password — every token is
/// signed directly — so the value only has to round-trip as an opaque `TEXT` column
/// (`tests/reference_data.rs`, `tests/grant_admin.rs`).
const A_PASSWORD_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHR2YWx1ZQ$YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4";

/// The password the public surface's stalled body carries — never parsed, since that body is
/// never completed. Named rather than inline; [`stall_public`] says why.
const FIXTURE_PASSWORD: &str = "correct-horse-battery-staple";

/// The multipart boundary the upload surface's stalled request declares. Any token will do; the
/// body is never completed, so nothing ever parses past the first part's headers.
const BOUNDARY: &str = "----rustbackendtimeoutboundary";

/// Distinguishes concurrently-running tests within one process.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Seconds since the epoch, or 0 if the clock is before it.
fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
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

/// [`common::mock_settings`] with the per-request timeout set to `timeout` — the one value every
/// assertion in this file is made of, and the one it reads back rather than restates.
///
/// `database.acquire_timeout_secs` comes down with it. `Settings::validate` refuses an acquire
/// timeout at or above the request timeout — waiting longer for a pool connection than the request
/// is allowed to live is a stall with no possible outcome — and while nothing calls `validate` on a
/// hand-built fixture, a harness that quietly held an incoherent pair would be asserting against a
/// configuration the process would refuse to boot on.
///
/// `database.statement_timeout_secs` comes down with it for the same reason. `Settings::validate`
/// refuses a statement timeout at or above the request timeout too (D106), and
/// `common::mock_settings` carries 3, which is above [`FAST_TIMEOUT`]. The value reaches no pool
/// here: this file opens its own.
fn timeout_settings(timeout: Duration) -> Settings {
    let mut settings = common::mock_settings();
    settings.server.request_timeout_secs = timeout.as_secs();
    settings.database.acquire_timeout_secs = 1;
    settings.database.statement_timeout_secs = 1;
    settings
}

/// Drops any same-prefix schema older than [`STALE_SCHEMA_SECS`] — best effort.
///
/// The self-heal for a panicking test, which never reaches its own [`TestApp::teardown`]. Every
/// failure is swallowed: two concurrent tests may pick the same victim, and losing that race is not
/// a test failure. The `\_` escapes are real — `_` is a single-character wildcard in `LIKE`, so the
/// unescaped pattern would match names that merely resemble the prefix.
async fn drop_stale_schemas(conn: &DatabaseConnection) {
    let listing = Statement::from_string(
        DatabaseBackend::Postgres,
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_reqtimeout\_%'",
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
/// router `startup::build` assembles, and a credential for each guarded surface.
///
/// The [`AppState`] is built, its useful parts are cloned out, and then it is moved into
/// `startup::build` and never held again — `tests/realtime.rs` explains why in full (a surviving state
/// is a surviving socket-drain sender). Nothing here opens a socket, but the harness copies the
/// shape rather than inventing a second one.
///
/// [`AppState`]: rust_backend::web::startup::AppState
struct TestApp {
    /// The admin connection, used for the schema DDL and shared with the application pool.
    conn: DatabaseConnection,
    schema: String,
    /// Where the server is listening. Every request in this file goes here.
    addr: SocketAddr,
    /// The settings the router was built from. **Every deadline asserted below is read off this**,
    /// which is the difference between pinning the configured value and pinning a literal that
    /// happens to match it today.
    settings: Arc<Settings>,
    /// A bearer for a live account holding `UserRole::User` — the protected and upload surfaces.
    user_token: String,
    /// A bearer for a live account holding `UserRole::Admin` — the administrator surface. The row
    /// is the authority, not the claim (D28), so the account is seeded with the role rather than
    /// the token merely asserting it.
    admin_token: String,
    server: Option<JoinHandle<()>>,
}

impl TestApp {
    /// A migrated private schema and a real server over it, at the given configured timeout.
    async fn with(timeout: Duration) -> Self {
        let schema = unique_schema();

        let mut options = ConnectOptions::new(common::test_database_url());
        options
            .set_schema_search_path(schema.clone())
            // More than one: the four stalled requests below are genuinely concurrent, and each
            // guarded one holds a connection for its verify-then-load.
            .max_connections(5)
            .min_connections(1)
            // Matches `persistence::context::pool`, which sets it from `statement_logging` (false in the committed
            // tomls), so the tested path is the shipped one.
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

        // `tolerant_cache`, not `test_cache`: no request here gets past its body extractor, so
        // none reaches the cache or the rate limiter, and a binary that demanded a running Redis
        // for state it never consults would be a binary people skip (module doc).
        let state = common::app_state(
            timeout_settings(timeout),
            conn.clone(),
            common::tolerant_cache().await,
        )
        .await;

        let db = state.db.clone();
        let settings = Arc::clone(&state.settings);

        let ordinary = seed_account(&db, "member@example.com", UserRole::User).await;
        let administrator = seed_account(&db, "admin@example.com", UserRole::Admin).await;
        let user_token = token(&settings, ordinary, UserRole::User);
        let admin_token = token(&settings, administrator, UserRole::Admin);

        let router = startup::build(state).expect("router builds");

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind an ephemeral port");
        let addr = listener.local_addr().expect("resolve the bound address");

        // `into_make_service_with_connect_info` is `main.rs`'s, and it is load-bearing here for the
        // same reason it is there: `/api/auth/register` names `ConnectInfo<SocketAddr>`, which is a
        // `FromRequestParts` extractor and therefore runs *before* the body — without it that
        // request would be answered 500 immediately and would never reach the stall.
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .expect("serve");
        });

        Self {
            conn,
            schema,
            addr,
            settings,
            user_token,
            admin_token,
            server: Some(server),
        }
    }

    /// The per-request timeout this app was configured with, read back off its own [`Settings`].
    fn configured_timeout(&self) -> Duration {
        Duration::from_secs(self.settings.server.request_timeout_secs)
    }

    /// Stops the server and drops this test's schema and everything in it. Best effort: a panicking
    /// test never gets here, which is what [`drop_stale_schemas`] exists for.
    async fn teardown(mut self) {
        if let Some(server) = self.server.take() {
            server.abort();
        }
        let _ = self
            .conn
            .execute_unprepared(&format!("DROP SCHEMA \"{}\" CASCADE", self.schema))
            .await;
    }
}

/// Writes one live account holding `role`, through the repository the guard itself reads with — so
/// the audit columns are stamped by `add` and never here (CLAUDE rule 6).
///
/// Out of band by necessity, exactly as `tests/reference_data.rs` records: registration always
/// writes `UserRole::User` and no endpoint changes a role, so an account that genuinely *is* an
/// administrator has to be written rather than obtained.
async fn seed_account(db: &RepositoryFactory, email: &str, role: UserRole) -> i64 {
    db.repository::<user::Entity>(&common::anonymous_session())
        .add(user::ActiveModel {
            email: Set(email.to_owned()),
            password_hash: Set(A_PASSWORD_HASH.to_owned()),
            full_name: Set("Seeded Account".to_owned()),
            user_type: Set(role),
            ..Default::default()
        })
        .await
        .expect("the account inserts")
        .user_id
}

/// An access token signed with this app's real key. The lifetime is far longer than any deadline
/// here, so no assertion below can be about an expiry by accident.
fn token(settings: &Settings, user_id: i64, role: UserRole) -> String {
    let auth = &settings.auth;

    jwt::sign(
        user_id,
        role,
        0,
        auth.jwt_secret.as_bytes(),
        &auth.jwt_issuer,
        &auth.jwt_audience,
        ChronoDuration::minutes(15),
    )
    .expect("signing a test token succeeds")
}

// === The stalled request =======================================================

/// One request whose declared body is **one byte short of arriving**, and the connection it is
/// still holding open.
///
/// The one byte is the whole mechanism, and its size is chosen to be uninteresting: a body limit
/// reads the declared `Content-Length` (`tower-http-0.7.0/src/limit/service.rs:48-55`) and every
/// declaration below is a couple of hundred bytes, far under both configured caps, so nothing here
/// can be confused with criterion 34's surface. What the server is waiting on is the body
/// extractor's next poll, which is inside the response future and is therefore exactly what
/// `TimeoutLayer` is watching.
struct Stalled {
    stream: TcpStream,
    /// When the head and the incomplete body finished being written — the instant every elapsed
    /// time below is measured from.
    sent_at: Instant,
}

impl Stalled {
    /// Opens a connection and writes `method path`, its headers, and all but the last byte of a
    /// body of `partial.len() + 1` bytes.
    ///
    /// `token` is the bearer for the three guarded surfaces; the public one passes `None`. The
    /// guard is a `route_layer` and so answers **before** any body is read, which is why a request
    /// without a credential could not stall a guarded route at all — it would be a prompt 401 and
    /// the assertion would pass for a reason that has nothing to do with a deadline.
    async fn open(
        addr: SocketAddr,
        method: &str,
        path: &str,
        content_type: &str,
        token: Option<&str>,
        partial: &str,
    ) -> Self {
        let mut stream = TcpStream::connect(addr)
            .await
            .expect("connect to the test server");

        let authorization = match token {
            Some(token) => format!("Authorization: Bearer {token}\r\n"),
            None => String::new(),
        };
        // `Connection: close` so the answer can be read to its blank line without keep-alive
        // framing getting in the way; the request is never completed, so the connection has no
        // second life in any case.
        let head = format!(
            "{method} {path} HTTP/1.1\r\n\
             Host: {addr}\r\n\
             Content-Type: {content_type}\r\n\
             Content-Length: {}\r\n\
             Connection: close\r\n\
             {authorization}\
             \r\n\
             {partial}",
            partial.len() + 1
        );
        stream
            .write_all(head.as_bytes())
            .await
            .expect("write the head and all but the last byte of the body");

        Self {
            stream,
            sent_at: Instant::now(),
        }
    }

    /// Sends the byte that was being withheld, completing the body.
    ///
    /// The byte is a closing brace, so every JSON partial below is written exactly one `}` short of
    /// a body its DTO accepts. Only [`a_request_that_finishes_inside_the_deadline_is_answered_normally`]
    /// calls this — the stalled requests are never completed at all — but the partials are kept
    /// one brace short throughout, so which of them is completed is a choice the test makes rather
    /// than a property of the fixture. The upload surface's multipart body is the exception and is
    /// never finished; a brace would not complete it.
    async fn finish(&mut self) {
        self.stream
            .write_all(b"}")
            .await
            .expect("write the withheld byte");
    }

    /// The status the server eventually answered with, and how long after the request was sent.
    ///
    /// # Panics
    /// Panics after `within` naming `describe`. That bound is not decoration: the failure this file
    /// exists to catch — a surface that lost its timeout — is a request that is *never* answered,
    /// and an unbounded read of one would hang the test binary instead of failing it.
    async fn answer(&mut self, within: Duration, describe: &str) -> (u16, Duration) {
        let (status, elapsed, _) = self.answer_with_head(within, describe).await;

        (status, elapsed)
    }

    /// [`Self::answer`], keeping the raw response head it was parsed from.
    async fn answer_with_head(
        &mut self,
        within: Duration,
        describe: &str,
    ) -> (u16, Duration, String) {
        let head = read_head(&mut self.stream, within, describe).await;
        let elapsed = self.sent_at.elapsed();

        let status: u16 = head
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse().ok())
            .unwrap_or_else(|| panic!("{describe}: no status code in the response head: {head}"));

        (status, elapsed, head)
    }
}

/// Asserts a raw response head carries exactly one `x-request-id` of the drawn shape
/// (correlation-ids criterion 1). Read off the wire rather than through a client, because the 408
/// is the timeout layer's own response and the claim is that the id layer outside it still stamps
/// it.
#[track_caller]
fn assert_one_request_id(surface: &str, head: &str) {
    let ids: Vec<&str> = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.trim().eq_ignore_ascii_case("x-request-id"))
        .map(|(_, value)| value.trim())
        .collect();

    assert!(
        matches!(ids.as_slice(), [id] if common::is_request_id(id)),
        "{surface}'s 408 does not carry exactly one 32-hex x-request-id: {head}"
    );
}

/// Asserts a raw response head carries each of the three security headers exactly once, with its
/// one value (edge-hardening criterion 14). The 408 is the timeout layer's own response, and the
/// claim is that the three header layers outside it still set them.
#[track_caller]
fn assert_security_headers(surface: &str, head: &str) {
    for (name, value) in [
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("strict-transport-security", "max-age=31536000"),
    ] {
        let values: Vec<&str> = head
            .lines()
            .filter_map(|line| line.split_once(':'))
            .filter(|(field, _)| field.trim().eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim())
            .collect();

        assert_eq!(values, [value], "{surface}'s 408, {name}: {head}");
    }
}

/// Reads an HTTP head (everything up to the blank line) off a stream, one byte at a time.
///
/// One byte at a time so nothing of the body is swallowed into a buffer this test would then have
/// to manage; the heads read here are a few hundred bytes, so the cost is irrelevant and the
/// simplicity is not. The shape is `tests/realtime.rs`'s, for the same reasons.
///
/// # Panics
/// Panics after `within` naming `describe`, and if the server closes mid-head.
async fn read_head(stream: &mut TcpStream, within: Duration, describe: &str) -> String {
    let whole_head = async {
        let mut head = Vec::new();
        let mut byte = [0_u8; 1];

        while !head.ends_with(b"\r\n\r\n") {
            let read = stream.read(&mut byte).await.expect("read from the server");
            assert!(
                read == 1,
                "{describe}: the server closed before finishing its response"
            );
            head.push(byte[0]);
        }

        String::from_utf8_lossy(&head).into_owned()
    };

    match tokio::time::timeout(within, whole_head).await {
        Ok(head) => head,
        Err(_) => panic!(
            "{describe}: the server never answered within {within:?}. A request that is never \
             answered is what this file exists to catch: the surface it was sent to has lost its \
             per-request timeout (technical-spec §19 risk 1)"
        ),
    }
}

/// A stalled `POST /api/auth/register` — the **public** surface.
///
/// Public in the sense that matters here: no guard runs, so the first thing that touches this
/// request is `Json`'s body extractor and nothing in the process has yet read a row or a key.
///
/// The password is a named constant rather than a literal in the body for the reason
/// `tests/realtime.rs` uses one: an inline `"password":"…"` in a diff is what the pre-commit
/// secret scan exists to catch, and a scanner that has to be argued with once gets argued with
/// every time. Its value is doubly irrelevant here — the body is never completed, so no DTO ever
/// parses it.
async fn stall_public(app: &TestApp) -> Stalled {
    Stalled::open(
        app.addr,
        "POST",
        "/api/auth/register",
        "application/json",
        None,
        &format!(
            r#"{{"email":"nobody@example.com","password":"{FIXTURE_PASSWORD}","fullName":"A Person""#
        ),
    )
    .await
}

/// A stalled `PUT /api/users/me` — the **protected** surface, behind `guarded`.
async fn stall_protected(app: &TestApp) -> Stalled {
    Stalled::open(
        app.addr,
        "PUT",
        "/api/users/me",
        "application/json",
        Some(&app.user_token),
        r#"{"fullName":"A New Name""#,
    )
    .await
}

/// A stalled `POST /api/admin/lookups` — the **administrator** surface, behind `admin_guarded`.
async fn stall_admin(app: &TestApp) -> Stalled {
    Stalled::open(
        app.addr,
        "POST",
        "/api/admin/lookups",
        "application/json",
        Some(&app.admin_token),
        r#"{"lookupType":"country","code":"zz","name":"Nowhere""#,
    )
    .await
}

/// A stalled `POST /api/uploads` — the **upload** surface, the one bounded by `upload.max_bytes`.
///
/// The body is a multipart part whose content is cut off mid-way. `Multipart` is a `FromRequest`
/// extractor that constructs without reading anything, so the await that never returns is the
/// handler's own `next_field()` — one step further in than the other three, and still inside the
/// response future.
async fn stall_upload(app: &TestApp) -> Stalled {
    Stalled::open(
        app.addr,
        "POST",
        "/api/uploads",
        &format!("multipart/form-data; boundary={BOUNDARY}"),
        Some(&app.user_token),
        &format!(
            "--{BOUNDARY}\r\n\
             Content-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\n\
             Content-Type: text/plain\r\n\
             \r\n\
             a partial file that never ends"
        ),
    )
    .await
}

/// Asserts one stalled request was answered `408` no earlier than `deadline` and not much later.
///
/// **Both bounds, and they are asserted differently on purpose.** `408` is the only status this
/// tree can produce from a timeout — `AppError` has no timeout variant at all, which §12's
/// amendment records as open question §17.6 — so the status alone says the layer answered; the
/// *lower* bound is what says it answered at the **configured** value, and it is exact because load
/// can only ever delay a timer, never advance one. A layer left on the surface but wired to some
/// other duration, or a deadline hard-coded shorter than the configuration, fails here rather than
/// passing as a green 408. The upper bound is deliberately generous.
///
/// `#[track_caller]` so a failure points at the assertion in the test rather than at this line.
#[track_caller]
fn assert_timed_out_at(surface: &str, status: u16, elapsed: Duration, deadline: Duration) {
    assert_eq!(
        status, 408,
        "{surface} answered {status} rather than the per-request timeout's 408 after {elapsed:?}"
    );
    assert!(
        elapsed >= deadline,
        "{surface} answered after {elapsed:?}, before its configured {deadline:?} deadline — the \
         408 came from something other than `server.request_timeout_secs`"
    );
    assert!(
        elapsed < deadline + LATENESS_ALLOWANCE,
        "{surface} took {elapsed:?} to answer a request whose configured deadline is {deadline:?}"
    );
}

// === Criterion 33 ==============================================================

#[tokio::test]
async fn every_bounded_surface_still_times_out_at_the_configured_value() {
    // Criterion 33, and the reason task 15 exists: after the socket surface was merged **outside**
    // `.layer(middleware)`, everything else must still be inside it. All four `merge(bounded(…))`
    // surfaces are driven, not one, because the failure §19 risk 1 names is per-surface — moving a
    // single merge below the `.layer(middleware)` line takes the deadline off that surface alone
    // and leaves the other three, and every other test in this repository green.
    //
    // The four requests run concurrently rather than one after another. That is not only for the
    // running time: it also means one shared server answers four stalled connections at once, so a
    // regression that took the timeout off *one* surface is reported against that surface by name
    // while the other three still pass, rather than being whichever assertion happened to run
    // first.
    let app = TestApp::with(FAST_TIMEOUT).await;
    let deadline = app.configured_timeout();

    let (mut public, mut protected, mut admin, mut upload) = tokio::join!(
        stall_public(&app),
        stall_protected(&app),
        stall_admin(&app),
        stall_upload(&app),
    );
    let within = deadline + LATENESS_ALLOWANCE;
    let (public_status, public_elapsed, public_head) =
        public.answer_with_head(within, "the public surface").await;
    let (protected_status, protected_elapsed, protected_head) = protected
        .answer_with_head(within, "the protected surface")
        .await;
    let (admin_status, admin_elapsed, admin_head) = admin
        .answer_with_head(within, "the administrator surface")
        .await;
    let (upload_status, upload_elapsed, upload_head) =
        upload.answer_with_head(within, "the upload surface").await;

    assert_timed_out_at(
        "POST /api/auth/register (public)",
        public_status,
        public_elapsed,
        deadline,
    );
    assert_timed_out_at(
        "PUT /api/users/me (protected)",
        protected_status,
        protected_elapsed,
        deadline,
    );
    assert_timed_out_at(
        "POST /api/admin/lookups (administrator)",
        admin_status,
        admin_elapsed,
        deadline,
    );
    assert_timed_out_at(
        "POST /api/uploads (upload)",
        upload_status,
        upload_elapsed,
        deadline,
    );
    // Correlation-ids criterion 1, on the four 408s this test already waits for rather than on a
    // fifth stall that would add its own deadline to the run. Edge-hardening criterion 14's 408 is
    // read off the same four heads for the same reason.
    for (surface, head) in [
        ("the public surface", &public_head),
        ("the protected surface", &protected_head),
        ("the administrator surface", &admin_head),
        ("the upload surface", &upload_head),
    ] {
        assert_one_request_id(surface, head);
        assert_security_headers(surface, head);
    }

    app.teardown().await;
}

#[tokio::test]
async fn the_deadline_is_the_configured_value_and_not_a_number_in_the_layer() {
    // The other half of "at the configured value", and what the test above cannot say on its own: a
    // single app can only show that *some* deadline fired at or after the value it was configured
    // with, which a layer holding a fixed number close to it would also satisfy. Two servers built
    // from two different `Settings` and driven identically can, and the argument is a
    // contradiction rather than a measurement: the shorter server's answer must land **at or after
    // its own deadline and before the longer one's**, and the longer server's **at or after the
    // longer deadline**. No single fixed duration `c` satisfies `2s <= c < 6s` and `c >= 6s` at
    // once, so a deadline that is anything but each app's own configured value fails one of the two.
    //
    // It is the same shape `tests/realtime.rs` uses for criterion 25's pair of token lifetimes, and
    // for the same reason: a single measurement bounded loosely enough to survive a loaded machine
    // is also a measurement a wrong constant passes.
    //
    // Both apps run concurrently, so the pair costs the slower deadline rather than their sum.
    let (fast, slow) = tokio::join!(TestApp::with(FAST_TIMEOUT), TestApp::with(SLOW_TIMEOUT));
    let fast_deadline = fast.configured_timeout();
    let slow_deadline = slow.configured_timeout();
    assert!(
        slow_deadline > fast_deadline,
        "the two configured values must differ for this test to say anything"
    );

    let (mut fast_request, mut slow_request) =
        tokio::join!(stall_public(&fast), stall_public(&slow));
    let (fast_status, fast_elapsed) = fast_request
        .answer(
            fast_deadline + LATENESS_ALLOWANCE,
            "the shorter configured timeout",
        )
        .await;
    let (slow_status, slow_elapsed) = slow_request
        .answer(
            slow_deadline + LATENESS_ALLOWANCE,
            "the longer configured timeout",
        )
        .await;

    assert_timed_out_at(
        "the shorter configured timeout",
        fast_status,
        fast_elapsed,
        fast_deadline,
    );
    assert_timed_out_at(
        "the longer configured timeout",
        slow_status,
        slow_elapsed,
        slow_deadline,
    );
    // The statement neither app makes alone: each answered on *its own* clock. The shorter one had
    // to answer before the longer one's deadline, and (asserted just above) the longer one had to
    // still be waiting then. Together with the two lower bounds already asserted, that is the
    // contradiction — no duration fixed in the layer, and no deadline read from some other setting
    // these two fixtures share, is both under `slow_deadline` and at or after it.
    //
    // Deliberately no assertion on the *gap* between the two elapsed times: the two servers start
    // their request clocks microseconds apart, so `slow - fast` is only approximately the
    // difference between the configured values and an exact comparison is flaky by construction.
    // The bounds above carry the whole argument without measuring a difference of measurements.
    assert!(
        fast_elapsed < slow_deadline,
        "the {fast_deadline:?} server took {fast_elapsed:?}, past the other server's \
         {slow_deadline:?} — the two are not answering on their own configured values"
    );

    fast.teardown().await;
    slow.teardown().await;
}

#[tokio::test]
async fn a_request_that_finishes_inside_the_deadline_is_answered_normally() {
    // The control, and without it every assertion above is equally green against a server that
    // answers 408 to everything — including one whose routes are broken in some way that has
    // nothing to do with a deadline.
    //
    // The same route, the same dribbled body, the same withheld byte: the only difference is that
    // this one is completed well inside the configured deadline. The 200 that comes back says three
    // things the timeout tests need and cannot say themselves: the withheld byte really is what
    // stalls the handler (finish it and the handler runs), the deadline does **not** fire early on
    // an ordinary request, and the route was answering normally all along — so the 408s above are
    // the timeout firing rather than the route being unreachable.
    //
    // `PUT /api/users/me` because it is behind `require_authenticated` and reaches a real service:
    // this also pins that the guarded surfaces' credentials and rows are genuinely good, which is
    // what makes their stalls a statement about the deadline rather than about a refused request.
    let app = TestApp::with(FAST_TIMEOUT).await;
    let deadline = app.configured_timeout();

    let mut request = stall_protected(&app).await;
    // Comfortably short of the deadline, and long enough that the server has certainly parsed the
    // head and is waiting on the body rather than racing it.
    tokio::time::sleep(deadline / 4).await;
    request.finish().await;
    let (status, elapsed) = request
        .answer(deadline + LATENESS_ALLOWANCE, "the completed request")
        .await;

    assert_eq!(
        status, 200,
        "a request completed inside the deadline must be answered by its handler, not by the \
         timeout layer; it answered {status} after {elapsed:?}"
    );
    assert!(
        elapsed < deadline,
        "the completed request took {elapsed:?}, at or past the {deadline:?} deadline — this \
         control is only a control if it finishes inside it"
    );

    app.teardown().await;
}
