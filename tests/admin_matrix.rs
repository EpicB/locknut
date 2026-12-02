//! **The administrator matrix** — every administrator path in the router, three postures each
//! (reference-data-crud technical-spec §9, §19; tasks.md box 25; spec.md's first five authorization
//! criteria). **Bare `§` references in this file are to that spec.**
//!
//! `tests/auth.rs` owns the *guard's* four assertions against one representative route — who the
//! role is read off, and when. `tests/reference_data.rs` and `tests/languages.rs` own the same three
//! postures per route for the routes they are about. What only this file has is the **enumeration**:
//! the claim that the set of paths asserted on is the set of paths the router actually mounts, so a
//! new administrator route mounted outside `admin_guarded` fails a test rather than shipping.
//!
//! # The enumeration, and exactly what it does and does not catch
//!
//! A hand-written list of paths cannot make that claim. Whoever mounts `/api/admin/whatever` outside
//! the guarded group also does not add it to the list, and the suite stays green with the hole open —
//! which is precisely the failure this file exists to catch. So the enumeration is derived, from two
//! sources, neither of which is a list anybody maintains:
//!
//! 1. **The paths come from `src/web/startup.rs` itself**, read at compile time through [`include_str!`] and
//!    scanned for every string literal handed to `Router::route` ([`declared_route_paths`]). axum 0.8
//!    exposes no route table — `Router`'s entire public surface is `route`, `route_service`, `nest`,
//!    `merge`, `layer`, `route_layer`, `fallback`, `has_routes`, `with_state` and the four
//!    `into_*_service` conversions, and `PathRouter` is private with no `pub` item on it — so the
//!    router cannot be asked what it holds. That was checked in the vendored source rather than
//!    assumed. A text scan is the ugly answer; it is also the only one that fails when a route is
//!    added and nothing else is.
//! 2. **The methods come from the router at runtime**, by issuing *every* method in the CORS
//!    allow-list against every derived path rather than a hand-listed one per path. A method added to
//!    an existing path — `.get(…)` bolted onto a `put(…).delete(…)` — is therefore covered without
//!    anything here being edited, because the unregistered methods are already being asserted on.
//!
//! On top of that, [`every_route_literal_in_app_rs_is_classified`] partitions **every** route literal
//! in `src/web/startup.rs` — not only the administrator ones — across three lists in this file. Adding any
//! route of any kind fails that test until somebody says out loud which surface it belongs on. That
//! is the drift guard: it converts "silently absent from the matrix" into "red until classified".
//!
//! ## What this still cannot catch
//!
//! Named here rather than left to be discovered, because a matrix that quietly covers only the routes
//! somebody remembered is worth less than it looks:
//!
//! - **An administrator route mounted from another file.** The scan reads `src/web/startup.rs` and nothing
//!   else. A sub-router built elsewhere and `nest`ed, or a route added in `main.rs`, is invisible to
//!   it. Nothing in the tree does that today and `startup::build` is the only assembler; that is a
//!   convention, not an enforced property.
//! - **A route that *should* be administrator-only and was mounted public.** No test can know the
//!   intent. What the partition guard buys is that the mistake has to be made *explicitly* — the
//!   author must add the path to [`PUBLIC_PATHS`] and write the word "public" next to it — rather
//!   than by omission.
//! - **`TRACE` and `CONNECT`.** [`EVERY_METHOD`] is the five verbs `startup::build`'s CORS layer allows
//!   plus `HEAD`. axum's `MethodRouter` can route the other two; no route here does.
//! - **`OPTIONS`, which no guard in this application can reach.** `tower_http::cors::Cors`
//!   short-circuits every `OPTIONS` request before the inner service runs, and it sits above the
//!   router, so an anonymous `OPTIONS /api/admin/anything` is 200. That is the CORS contract rather
//!   than a hole — a browser sends a preflight without credentials by construction — and
//!   [`an_options_request_never_reaches_the_router`] asserts the property that makes it harmless:
//!   the answer is byte-identical to the one a path that does not exist gets, so it discloses
//!   nothing. It is stated here because the matrix would otherwise look as though it had simply
//!   forgotten a method.
//! - **A guard reversed for one group only.** The matrix asserts the composed behaviour, so it would
//!   catch that — but only for paths under `/api/admin/`, since that prefix is what selects the
//!   administrator set out of the scan. A guarded group mounted at another prefix is caught by the
//!   partition guard as an unclassified route, not by the matrix.
//!
//! # The three postures
//!
//! - **401 with no credential** is the column that catches a reversed layer composition.
//!   [`require_role`] answers a request with no identity in its extensions with a deliberate coarse
//!   500, so the two layers composed the other way round give **500 where 401 belongs** while the
//!   router still type-checks and every route still looks correctly mounted (`startup::admin_guarded`).
//!   `tests/reference_data.rs` and `tests/languages.rs` assert it per route; this asserts it for the
//!   whole administrator surface at once, including for methods no route registers.
//! - **403 with an ordinary-role credential.** The account is live and its token is valid, so nothing
//!   but the role check can account for the refusal — and the role is read off the row, never the
//!   claim (D28).
//! - **Neither, with an elevated one.** Deliberately *not* a specific success code: with no body and
//!   a placeholder path segment an administrator legitimately earns 200, 404, 405, 415 or 422
//!   depending on the path. Any of those proves the request reached the handler, which is the
//!   property. 5xx is excluded too — an elevated caller getting through to a fault is not the guard
//!   working, and letting it pass would hide one.
//!
//! # A forbidden request writes no row and reads no row
//!
//! Two halves, two mechanisms, because they are observable in different places.
//!
//! The **write** half is a raw `count(*)` over the table either side of a refused create that carries
//! a body the endpoint would otherwise accept — with the same request under an elevated credential as
//! the control, so "the count did not move" is known to be the guard rather than a body the handler
//! would have rejected anyway.
//!
//! The **read** half cannot be observed against Postgres from out here: the router holds a pooled
//! connection, and "no statement ran" is not a thing a later query can see. So it is observed
//! directly, against a [`MockDatabase`] whose transaction log **is** the statement counter
//! (`tests/repository_mock.rs` uses the same seam for generated SQL). One query result is queued —
//! the identity lookup `require_authenticated` has to make before any role can be known — and the
//! assertion is that the log holds exactly that one statement and that it names `users`. The control
//! is the same request with an administrator row queued: the log then holds more, which is what makes
//! "exactly one" a statement about the guard instead of about a mock that records nothing.
//!
//! **The identity lookup is not "no row read" being violated.** The refusal happens before any
//! statement *of the operation* runs; the one statement that precedes it is what turns a token into
//! the role the decision is made on, and there is no ordering in which it could come second.
//!
//! # What this binary needs
//!
//! **Postgres, and no Redis.** Router-tier suites isolate by private schema (D26) — a test
//! transaction is invisible to a router holding a pooled connection — so each test here creates a
//! schema, migrates into it, and drops it, with a sweep for the ones a panicking test left behind.
//! The cache is a handle pointed at a port nothing listens on ([`dead_cache`], as `tests/i18n.rs`):
//! every request in this file is refused at a guard or at the boundary, so no cache operation is
//! reached at all, and a suite that needed Redis to assert a 401 would be a suite asserting the wrong
//! thing.
//!
//! That stayed true when the three public reads gained a rate limit at their mounting (public-read
//! technical-spec §3, D72), and it is worth saying which way: every request below is an
//! administrator path, which carries no public-read charge, so nothing here touches `rl:pub:{ip}`
//! and this binary is blind to that limiter's posture in either direction. The three read paths
//! appear in this file only as literals in [`PUBLIC_PATHS`], where the census classifies them;
//! `tests/rate_limit.rs` is where they are classified more finely and driven, and `tests/i18n.rs`
//! is where the fail-open posture is pinned over a dead store.
//!
//! [`MockDatabase`]: sea_orm::MockDatabase
//! [`require_role`]: rust_backend::web::middlewares::current_user::require_role

mod common;

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use sea_orm::ActiveValue::Set;
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, MockDatabase,
    Statement, TryGetable,
};
use sea_orm_migration::MigratorTrait;
use serde_json::json;
use tower::ServiceExt;

use rust_backend::core::entities::user;
use rust_backend::core::enums::UserRole;
use rust_backend::core::settings::config::RedisSettings;
use rust_backend::migrations::Migrator;
use rust_backend::utilities::redis::RedisHandle;
use rust_backend::web::extensions::jwt;
use rust_backend::web::startup::{self, AppState};

// === The router's own declaration of what it mounts =============================

/// Every path literal `src/web/startup.rs` hands to `Router::route`, in source order.
///
/// The scan itself lives in `tests/common` — `tests/body_limits.rs` sends an oversized body at
/// every entry and the two must not drift into scanning differently. The source is embedded
/// there at **compile** time, so it depends on no working directory and cannot read a file that
/// is not the one the binary under test was built from.
///
/// It is a comment-aware scanner rather than a line filter, which matters here for a reason
/// specific to `src/web/startup.rs`: that file's mounting notes quote `.route("…")` literals, including
/// ones that are **not** mounted, so a scanner that could not tell code from comment would
/// enumerate a path the router does not serve. The four tests at the bottom of this file are
/// where that is pinned.
fn declared_route_paths() -> Vec<String> {
    common::declared_route_paths()
}

/// The administrator surface, derived: every declared path under `/api/admin/`.
///
/// This — not [`ADMINISTRATOR_PATHS`] — is what the matrix below iterates. The hand-written list is
/// the drift guard's *expectation*, checked against this in
/// [`every_route_literal_in_app_rs_is_classified`], so the two disagree loudly rather than the matrix
/// quietly shrinking.
fn declared_administrator_paths() -> Vec<String> {
    let mut paths: Vec<String> = declared_route_paths()
        .into_iter()
        .filter(|path| path.starts_with(ADMIN_PREFIX))
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

/// The one prefix every administrator route lives under (§13). It is what selects the administrator
/// set out of the scan, and the reason `startup::build`'s comment says "show me every route requiring an
/// administrator is a prefix search".
const ADMIN_PREFIX: &str = "/api/admin/";

/// The routes `startup::build` mounts on the **public** surface: no credential required, by explicit
/// decision, each with its reason written at the mounting.
///
/// Listed here so that adding a route and not classifying it is a failing test. A route that lands in
/// this list is a deliberate act with the word "public" next to it — which is the most a test can ask
/// for, since no test can know that a new endpoint was *meant* to be guarded.
const PUBLIC_PATHS: &[&str] = &[
    "/health",
    "/health/ready",
    "/ws",
    "/api/auth/register",
    "/api/auth/login",
    "/api/auth/refresh",
    "/api/auth/logout",
    "/api/auth/forgot-password",
    "/api/auth/reset-password",
    "/api/languages",
    "/api/resources/{lang}",
    "/api/lookups/{type}",
    "/openapi.json",
    "/docs",
];

// The other two surfaces' lists — `AUTHENTICATED_PATHS` (`startup::guarded`: authenticated, any
// role) and `ADMINISTRATOR_PATHS` (`startup::admin_guarded`: authenticated **and**
// [`UserRole::Admin`]) — are imported rather than declared here.
//
// They were declared in this file *and* in `tests/rate_limit.rs`, each file guarding its own
// copy against the same scan, because an integration test is its own crate root and neither can
// import from the other. Both can import from `tests/common`, and a third binary —
// `tests/openapi.rs`, which asks these same two lists which statuses an operation must document
// (openapi-document technical-spec §9) — is what made a third copy the wrong answer. What the
// import does not change: the matrix still does not *iterate* `ADMINISTRATOR_PATHS`, it reads
// the router's source (see [`declared_administrator_paths`]) and checks it against the list, so
// a route removed from the tree or moved off the administrator surface is as loud as one added.
//
// [`PUBLIC_PATHS`] above stays here, hand-written, and that is deliberate: it is this file's own
// question, and every entry is an author writing the word "public" next to a path. Deriving it
// from the union of `common`'s three public lists would turn that deliberate act into a
// consequence of a route being dropped from somewhere else.
use common::{ADMINISTRATOR_PATHS, AUTHENTICATED_PATHS};

/// Every method the matrix issues against every administrator path.
///
/// The five in `startup::build`'s CORS allow-list, plus `HEAD`, which axum answers off the `GET` route on
/// its own terms and which therefore has to be shown to be refused too. Issuing methods a path does
/// *not* register is the point rather than an accident: it is what makes the enumeration
/// method-complete without a hand-written method per route, so `.get(…)` added to an existing
/// `put(…).delete(…)` is already covered.
///
/// **`OPTIONS` is deliberately absent, and it is the one method that does not belong here.** It never
/// reaches the router: `tower_http::cors::Cors` short-circuits *every* `OPTIONS` request, preflight or
/// not, before the inner service is called, so an anonymous `OPTIONS` on an administrator path is 200
/// — as it is on a path that does not exist.
/// [`an_options_request_never_reaches_the_router`] pins that, and pins why it is not a hole rather
/// than leaving a reader to wonder why a method is missing from a list called "every method".
const EVERY_METHOD: &[&str] = &["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"];

/// Substitutes a concrete segment for every `{…}` placeholder in a path template.
///
/// Shared with `tests/body_limits.rs`, which sends a request at every scanned path for a different
/// reason and needs the same substitution; `common::concrete_path` carries the argument for the
/// value it picks.
fn concrete(template: &str) -> String {
    common::concrete_path(template)
}

// === Fixture values ============================================================

/// The name every per-test schema starts with, and the sweep's `LIKE` pattern.
const SCHEMA_PREFIX: &str = "test_admin_matrix_";

/// How old a leftover schema must be before the sweep drops it. Longer than a whole `cargo test` run,
/// so a concurrently running suite's live schema is never taken out from under it; short enough that
/// the next run cleans up after a crashed one.
const STALE_SCHEMA_SECS: u64 = 600;

/// The lifetime of every token this suite mints. Long enough that no test can outrun it, short enough
/// to be obviously a test value; the expiry path belongs to `tests/auth.rs`.
const TOKEN_TTL_MINUTES: i64 = 15;

/// The account seeded with [`UserRole::Admin`] — the third column of the matrix.
const ADMIN_EMAIL: &str = "matrix-admin@example.com";

/// The account seeded with [`UserRole::User`] — the 403 column. A *real, live* account holding a
/// *valid* token, which is what makes its refusal a statement about the role check rather than about
/// authentication.
const ORDINARY_EMAIL: &str = "matrix-member@example.com";

/// A syntactically-plausible Argon2id PHC string. This suite tests authorization, not hashing, so the
/// value only has to round-trip as an opaque `TEXT` column.
const A_PASSWORD_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHR2YWx1ZQ$YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4";

/// A cache target nothing listens on, so every cache operation fails immediately rather than after a
/// connect timeout (`tests/i18n.rs`). Deliberately not `common::tolerant_cache()`, whose
/// `redis://localhost:6379` is dead in this repo's compose setup but alive on any machine running a
/// default Redis — a suite resting on that would quietly stop testing what it thinks it tests.
const DEAD_CACHE_URL: &str = "redis://127.0.0.1:1/";

/// Distinguishes concurrently-running tests within one process.
static COUNTER: AtomicU64 = AtomicU64::new(0);

// === Harness ===================================================================

/// Seconds since the epoch, or 0 if the clock is before it.
fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// A schema name unique per run and per test in it. Digits, an underscore and the prefix only —
/// nothing here can carry a quote, which is what makes the interpolation below safe.
fn unique_schema() -> String {
    format!(
        "{SCHEMA_PREFIX}{}_{}_{}",
        epoch_secs(),
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// A cache handle pointed at a port nothing listens on, so every cache operation fails and every
/// read is a miss (module docs). No request in this binary reaches one.
async fn dead_cache() -> RedisHandle {
    RedisHandle::connect(&RedisSettings {
        url: DEAD_CACHE_URL.to_owned(),
        connect_timeout_secs: 1,
    })
    .await
    .expect("the tolerant connect returns Ok even with nothing listening")
}

/// The peer address every request in this binary arrives from, from the IPv6 documentation prefix
/// (RFC 3849).
///
/// No administrator route reads it — none is rate-limited and none derives a key from it — but the
/// server path installs it for *every* request via `into_make_service_with_connect_info`
/// (`main.rs`), which `oneshot` does not run. A router-tier request without it is not the request the
/// server would see.
fn test_source() -> SocketAddr {
    SocketAddr::new(
        "2001:db8::1"
            .parse()
            .expect("a valid documentation address"),
        54_321,
    )
}

/// Drops any same-prefix schema older than [`STALE_SCHEMA_SECS`] — best effort.
///
/// This is the self-heal for a panicking test, which never reaches its own [`TestApp::teardown`].
/// Every failure is swallowed: two concurrent tests may pick the same victim, and losing that race is
/// not a test failure. The `\_` escapes are real — `_` is a single-character wildcard in `LIKE`, so
/// the unescaped pattern would match names that merely resemble the prefix.
async fn drop_stale_schemas(conn: &DatabaseConnection) {
    let listing = Statement::from_string(
        DatabaseBackend::Postgres,
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_admin\_matrix\_%'",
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

/// One response, kept as the raw bytes the client would receive, so a surprise reads as itself.
struct Response {
    status: StatusCode,
    body: Bytes,
}

impl Response {
    /// The body as text, for a failure message.
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// One test's world: a private migrated schema, the real router over it, a dead cache, and two seeded
/// accounts — one administrator and one ordinary member — with a valid token each.
struct TestApp {
    state: AppState,
    router: Router,
    conn: DatabaseConnection,
    schema: String,
    /// A valid bearer for a **live account whose row holds `UserRole::Admin`**. The row is the
    /// authority, not the claim (D28).
    admin_token: String,
    /// A valid bearer for a live account holding `UserRole::User`.
    ordinary_token: String,
}

impl TestApp {
    /// A migrated private schema, the assembled router over it, and the two seeded accounts.
    ///
    /// One connection serves as both admin and application pool: `SET search_path` to a schema that
    /// does not exist yet is legal in Postgres, so the pool can be opened before the `CREATE SCHEMA`
    /// its own connection then runs (`tests/auth.rs`).
    async fn new() -> Self {
        let schema = unique_schema();

        let mut options = ConnectOptions::new(common::test_database_url());
        options
            .set_schema_search_path(schema.clone())
            .max_connections(4)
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

        let state =
            common::app_state(common::mock_settings(), conn.clone(), dead_cache().await).await;
        let router = startup::build(state.clone()).expect("router builds");

        let mut app = Self {
            state,
            router,
            conn,
            schema,
            admin_token: String::new(),
            ordinary_token: String::new(),
        };

        let administrator = app.seed_account(ADMIN_EMAIL, UserRole::Admin).await;
        let member = app.seed_account(ORDINARY_EMAIL, UserRole::User).await;
        app.admin_token = app.token(administrator, UserRole::Admin);
        app.ordinary_token = app.token(member, UserRole::User);

        app
    }

    /// Drops this test's schema and everything in it. Best effort: a panicking test never gets here,
    /// which is what [`drop_stale_schemas`] exists for.
    async fn teardown(self) {
        let _ = self
            .conn
            .execute_unprepared(&format!("DROP SCHEMA \"{}\" CASCADE", self.schema))
            .await;
    }

    /// Writes one live account holding `role`, through the repository the guard itself reads with —
    /// so the audit columns are stamped by `add` and never here (CLAUDE rule 6).
    ///
    /// Out of band by necessity: registration always writes `UserRole::User` and no endpoint in this
    /// slice changes a role, so an account that genuinely *is* an administrator has to be written.
    async fn seed_account(&self, email: &str, role: UserRole) -> i64 {
        self.state
            .db
            .repository::<user::Entity>(&common::anonymous_session())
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

    /// An access token signed with this app's real key, for a chosen account and role.
    ///
    /// The `role` claim is a copy of the row's at signing time and the guard ignores it in favour of
    /// the row (D28); it is set correctly anyway so no test rests on that divergence by accident.
    fn token(&self, user_id: i64, role: UserRole) -> String {
        let auth = &self.state.settings.auth;
        jwt::sign(
            user_id,
            role,
            0,
            auth.jwt_secret.as_bytes(),
            &auth.jwt_issuer,
            &auth.jwt_audience,
            Duration::minutes(TOKEN_TTL_MINUTES),
        )
        .expect("signing a test token succeeds")
    }

    /// How many rows `table` holds in this test's schema — **every** row, soft-deleted ones included.
    ///
    /// Raw and unfiltered on purpose: the repository's read would hide a row that was inserted and
    /// then retired, and "no row written" has to mean no row at all.
    async fn total_rows(&self, table: &str) -> i64 {
        let statement = Statement::from_string(
            DatabaseBackend::Postgres,
            format!("SELECT count(*) AS total FROM {table}"),
        );
        let row = self
            .conn
            .query_one_raw(statement)
            .await
            .expect("the count query runs")
            .expect("count(*) always returns a row");

        i64::try_get(&row, "", "total").expect("count(*) is a bigint")
    }

    /// One request through the whole router, with [`ConnectInfo`] installed by hand.
    ///
    /// The one place a request is built, so no two call sites can drift in what they install on it.
    /// `bearer` is `None` for a request with **no `Authorization` header at all**, which is the
    /// arrangement the 401 column turns on. `Content-Type: application/json` is set exactly when a
    /// body is given, because axum's `Json` extractor refuses a body without it.
    async fn send(
        &self,
        method: &str,
        path: &str,
        bearer: Option<&str>,
        body: Option<String>,
    ) -> Response {
        let mut builder = Request::builder().method(method).uri(path);
        if let Some(bearer) = bearer {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        }
        let body = match body {
            Some(json) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(json)
            }
            None => Body::empty(),
        };

        let mut request = builder.body(body).expect("a valid request");
        request.extensions_mut().insert(ConnectInfo(test_source()));

        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("the router responds");

        let status = response.status();
        let body = response
            .into_body()
            .collect()
            .await
            .expect("the body collects")
            .to_bytes();

        Response { status, body }
    }
}

// === The drift guard ===========================================================

#[tokio::test]
async fn every_route_literal_in_app_rs_is_classified() {
    // The test that makes the matrix's claim true. A new route — of any kind, on any surface — fails
    // here until somebody adds it to one of the three lists, so "not in the matrix" can no longer
    // happen by omission. It also fires in the other direction: a route deleted or moved off the
    // administrator surface leaves a list entry with nothing behind it, which is equally worth
    // knowing.
    let declared: BTreeSet<String> = declared_route_paths().into_iter().collect();

    let classified: BTreeSet<String> = PUBLIC_PATHS
        .iter()
        .chain(AUTHENTICATED_PATHS)
        .chain(ADMINISTRATOR_PATHS)
        .map(|path| (*path).to_owned())
        .collect();

    assert_eq!(
        declared,
        classified,
        "src/web/startup.rs and this file's three surface lists disagree.\n\
         Mounted but unclassified: {:?}\n\
         Classified but not mounted: {:?}\n\
         Add each mounted path to PUBLIC_PATHS, AUTHENTICATED_PATHS or ADMINISTRATOR_PATHS — an \
         administrator route that is not in the third list is not in the matrix below.",
        declared.difference(&classified).collect::<Vec<_>>(),
        classified.difference(&declared).collect::<Vec<_>>(),
    );
}

#[tokio::test]
async fn the_administrator_surface_is_exactly_the_paths_under_the_admin_prefix() {
    // The matrix reads the scan, not the list; this is what ties the two together. A route the author
    // classified as administrator but mounted at another prefix would pass the partition guard above
    // and never be issued below — this is where that shows up.
    let derived = declared_administrator_paths();

    let declared: Vec<String> = {
        let mut sorted: Vec<String> = ADMINISTRATOR_PATHS
            .iter()
            .map(|path| (*path).to_owned())
            .collect();
        sorted.sort();
        sorted
    };

    assert_eq!(
        derived, declared,
        "the paths under `{ADMIN_PREFIX}` in src/web/startup.rs are not the ones ADMINISTRATOR_PATHS names"
    );
    assert!(
        !derived.is_empty(),
        "the source scan found no administrator route at all, which would make every assertion \
         below vacuous"
    );
}

// === The matrix ================================================================

#[tokio::test]
async fn no_credential_is_401_on_every_administrator_path_and_method() {
    // The column that catches a reversed layer composition. `require_role` answers an absent identity
    // with a coarse 500 by design (`missing_guard_fault`), so role-outside-authentication gives 500
    // where 401 belongs while the router still type-checks — invisible from the call site, and
    // invisible to every test that only asks an authenticated caller what it gets.
    //
    // Every method, not only the registered ones: axum layers a `route_layer` over the method
    // router's own 405 branch as well as its handlers, so an unregistered method on a guarded path is
    // refused by the guard rather than answered 405. That is the correct behaviour — a 405 would tell
    // an anonymous caller which verbs a path serves — and asserting it here is what makes the
    // enumeration method-complete without a hand-written method list per route.
    let app = TestApp::new().await;
    let paths = declared_administrator_paths();

    for template in &paths {
        let path = concrete(template);
        for method in EVERY_METHOD {
            let response = app.send(method, &path, None, None).await;

            assert_eq!(
                response.status,
                StatusCode::UNAUTHORIZED,
                "{method} {path} (from `{template}`) with no credential must be 401 — a 500 here \
                 means the two guards are composed in the wrong order, a 403 means the role layer \
                 ran first, and a 2xx means the path is mounted outside admin_guarded: {}",
                response.text()
            );
        }
    }

    app.teardown().await;
}

#[tokio::test]
async fn an_ordinary_credential_is_403_on_every_administrator_path_and_method() {
    // The account is live and its token is valid, so the role check is the only thing that can
    // account for the refusal — which is the distinction 401 and 403 exist to draw. The role is read
    // from the account row rather than from the token's claim (D28), so this cannot be defeated by
    // signing a different one.
    let app = TestApp::new().await;
    let paths = declared_administrator_paths();

    for template in &paths {
        let path = concrete(template);
        for method in EVERY_METHOD {
            let response = app
                .send(method, &path, Some(&app.ordinary_token), None)
                .await;

            assert_eq!(
                response.status,
                StatusCode::FORBIDDEN,
                "{method} {path} (from `{template}`) with an ordinary credential must be 403: {}",
                response.text()
            );
        }
    }

    app.teardown().await;
}

#[tokio::test]
async fn an_elevated_credential_is_neither_401_nor_403_on_every_administrator_path() {
    // The column that keeps the two above from passing for the wrong reason: a group mounted behind a
    // guard nobody can satisfy would be 401 and 403 exactly as asserted, and useless.
    //
    // Not a specific success code, deliberately. These requests carry no body and a placeholder path
    // segment, so an administrator legitimately earns 200, 404, 405, 415 or 422 depending on the
    // path and the method — every one of which proves the request reached the handler, which is the
    // property under test. 5xx is excluded because an elevated caller reaching a fault is not the
    // guard working and letting it pass would hide one. What a *successful* administrator write looks
    // like belongs to `tests/reference_data.rs`, `tests/languages.rs` and the resource-key suite.
    let app = TestApp::new().await;
    let paths = declared_administrator_paths();
    let mut reached_a_handler = false;

    for template in &paths {
        let path = concrete(template);
        for method in EVERY_METHOD {
            let response = app.send(method, &path, Some(&app.admin_token), None).await;

            assert_ne!(
                response.status,
                StatusCode::UNAUTHORIZED,
                "{method} {path} (from `{template}`) refused a valid administrator credential as \
                 unauthenticated: {}",
                response.text()
            );
            assert_ne!(
                response.status,
                StatusCode::FORBIDDEN,
                "{method} {path} (from `{template}`) refused an administrator by role: {}",
                response.text()
            );
            assert!(
                !response.status.is_server_error(),
                "{method} {path} (from `{template}`) answered an administrator with a fault; \
                 `require_role`'s missing-guard 500 renders exactly like this: {}",
                response.text()
            );

            reached_a_handler |= response.status.is_success();
        }
    }

    assert!(
        reached_a_handler,
        "no administrator path answered 2xx, so `neither 401 nor 403` may be holding because \
         every request is refused earlier rather than because the guard admits an administrator"
    );

    app.teardown().await;
}

#[tokio::test]
async fn an_options_request_never_reaches_the_router() {
    // The one method the matrix above does not issue, and the reason it does not.
    //
    // `tower_http::cors::Cors` returns its preflight answer for *every* `OPTIONS` request — the check
    // is `parts.method == Method::OPTIONS` and nothing else, so neither an `Origin` header nor an
    // `Access-Control-Request-Method` is required — and it does so **before** calling the inner
    // service. The CORS layer sits in `startup::build`'s outermost `ServiceBuilder`, above the router
    // entirely, so no `route_layer` guard can run and `OPTIONS /api/admin/anything` is 200 to an
    // anonymous caller.
    //
    // That is not an authorization hole, and this is the assertion that says why rather than asserting
    // the 200 and leaving it looking like one: the same request against a path the router does not
    // have gets the identical answer, so the response is the layer's and carries nothing about what
    // exists behind it. It is also what a browser requires — a preflight is sent without credentials
    // by construction, so a preflight that demanded one would make every cross-origin administrator
    // call impossible.
    //
    // If this ever stops being true — a CORS layer moved inside the router, or replaced by one that
    // honours only real preflights — `OPTIONS` belongs back in `EVERY_METHOD` and this test is what
    // will say so.
    let app = TestApp::new().await;

    let on_an_administrator_path = app
        .send("OPTIONS", "/api/admin/languages", None, None)
        .await;
    let on_a_path_that_does_not_exist = app
        .send("OPTIONS", "/api/admin/no-such-route", None, None)
        .await;

    assert_eq!(
        on_an_administrator_path.status, on_a_path_that_does_not_exist.status,
        "an OPTIONS on an administrator path answered differently from one on a path that does not \
         exist, so it is being answered by the router and belongs in the matrix"
    );
    assert_eq!(
        on_an_administrator_path.body, on_a_path_that_does_not_exist.body,
        "the two OPTIONS bodies differ, so something behind the CORS layer is contributing to them"
    );
    assert!(
        on_an_administrator_path.body.is_empty(),
        "the preflight answer carries a body: {}",
        on_an_administrator_path.text()
    );

    app.teardown().await;
}

// === A forbidden request writes no row and reads no row ========================

#[tokio::test]
async fn a_forbidden_write_leaves_no_row_written() {
    // The body is one the endpoint would accept, so "the count did not move" is attributable to the
    // guard and not to a boundary rejection that would have happened anyway. The same request under
    // the administrator credential is the control: without it, this test would pass just as happily
    // against a create endpoint that was broken for everybody.
    let app = TestApp::new().await;
    let body =
        json!({ "lookupType": "matrix_countries", "code": "pt", "name": "Portugal" }).to_string();
    let before = app.total_rows("lookups").await;

    let refused = app
        .send(
            "POST",
            "/api/admin/lookups",
            Some(&app.ordinary_token),
            Some(body.clone()),
        )
        .await;
    let after_refusal = app.total_rows("lookups").await;

    let accepted = app
        .send(
            "POST",
            "/api/admin/lookups",
            Some(&app.admin_token),
            Some(body),
        )
        .await;
    let after_acceptance = app.total_rows("lookups").await;

    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text());
    assert_eq!(
        after_refusal, before,
        "a forbidden create wrote a row — counted raw, so a row inserted and then retired would \
         still show here"
    );
    assert_eq!(
        accepted.status,
        StatusCode::CREATED,
        "the control must succeed, or the assertion above says nothing about the guard: {}",
        accepted.text()
    );
    assert_eq!(
        after_acceptance,
        before + 1,
        "the control did not write a row either, so the count is not observing what this test \
         claims it observes"
    );

    app.teardown().await;
}

/// An [`AppState`] over a [`MockDatabase`] that answers the identity lookup with one account holding
/// `role`, and nothing else — plus the connection handle whose transaction log **is** the statement
/// counter.
///
/// The mock records every statement before deciding whether it has a result for it, so a query the
/// guard should have prevented appears in the log even though it fails. That is what makes the log an
/// honest counter rather than a record of successful work only.
async fn counted_app(role: UserRole) -> (Router, DatabaseConnection) {
    let now = Utc::now();
    let account = user::Model {
        user_id: 7,
        email: ORDINARY_EMAIL.to_owned(),
        password_hash: A_PASSWORD_HASH.to_owned(),
        full_name: "Seeded Account".to_owned(),
        user_type: role,
        last_login: None,
        created_on: now,
        created_by: String::new(),
        updated_on: None,
        updated_by: None,
        is_deleted: false,
        deleted_on: None,
        session_version: 0,
    };

    let conn = MockDatabase::new(DatabaseBackend::Postgres)
        .append_query_results([vec![account]])
        .into_connection();

    let state = common::app_state(common::mock_settings(), conn.clone(), dead_cache().await).await;
    let router = startup::build(state).expect("router builds");

    (router, conn)
}

/// A signed bearer for user 7 — the account [`counted_app`] answers the identity lookup with.
///
/// The claimed role is `User` in both directions: it is not what the guard reads (D28), and pinning
/// it means the only difference between the two tests below is the *row*, which is the variable under
/// test.
fn counted_token() -> String {
    let settings = common::mock_settings();
    jwt::sign(
        7,
        UserRole::User,
        0,
        settings.auth.jwt_secret.as_bytes(),
        &settings.auth.jwt_issuer,
        &settings.auth.jwt_audience,
        Duration::minutes(TOKEN_TTL_MINUTES),
    )
    .expect("signing a test token succeeds")
}

/// One request through `router`, shaped exactly as [`TestApp::send`] shapes one.
async fn send_counted(router: &Router, body: String, bearer: &str) -> StatusCode {
    let mut request = Request::builder()
        .method("POST")
        .uri("/api/admin/lookups")
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .expect("a valid request");
    request.extensions_mut().insert(ConnectInfo(test_source()));

    router
        .clone()
        .oneshot(request)
        .await
        .expect("the router responds")
        .status()
}

/// Every statement the mock connection was asked to run, flattened out of its transaction log.
fn statements(conn: DatabaseConnection) -> Vec<String> {
    conn.into_transaction_log()
        .iter()
        .flat_map(|transaction| transaction.statements().to_vec())
        .map(|statement| statement.sql)
        .collect()
}

#[tokio::test]
async fn a_forbidden_write_reads_no_row_beyond_the_identity_lookup() {
    // The read half, observed rather than inferred. Postgres cannot be asked "did a statement run",
    // so the connection under the router is a `MockDatabase` whose transaction log records every
    // statement it is handed — including the ones it has no result for, which is what lets a query
    // the guard should have prevented show up here even though it would have failed.
    //
    // One statement is expected and is not a violation: `require_authenticated` has to turn the token
    // into the account row before any role is known, and there is no ordering in which that could
    // come second. What "no row read" means is that nothing of the *operation* ran, and the
    // assertion below is the exact form of that — one statement, naming `users`.
    let (router, conn) = counted_app(UserRole::User).await;
    let body =
        json!({ "lookupType": "matrix_countries", "code": "pt", "name": "Portugal" }).to_string();

    let status = send_counted(&router, body, &counted_token()).await;

    assert_eq!(status, StatusCode::FORBIDDEN);
    drop(router);
    let ran = statements(conn);
    assert_eq!(
        ran.len(),
        1,
        "a forbidden request ran {} statements; only the identity lookup may run before the \
         refusal:\n{ran:#?}",
        ran.len()
    );
    assert!(
        ran[0].contains("\"users\""),
        "the one statement a refused request may run is the identity lookup, and this is not \
         it:\n{}",
        ran[0]
    );
}

#[tokio::test]
async fn an_admitted_write_does_reach_the_database() {
    // The control for the test above, and the only thing that makes "exactly one statement" mean
    // anything: the two requests are identical but for the role on the row the mock answers with, so
    // a second statement here is the operation's, and its absence there is the guard's.
    let (router, conn) = counted_app(UserRole::Admin).await;
    let body =
        json!({ "lookupType": "matrix_countries", "code": "pt", "name": "Portugal" }).to_string();

    let status = send_counted(&router, body, &counted_token()).await;

    assert_ne!(
        status,
        StatusCode::FORBIDDEN,
        "the control must get past the guard"
    );
    drop(router);
    let ran = statements(conn);
    assert!(
        ran.len() > 1,
        "an admitted request ran only {} statement(s), so the counter cannot distinguish a \
         refused operation from an admitted one and the test above proves nothing:\n{ran:#?}",
        ran.len()
    );
}

// === The scanner the enumeration rests on ======================================
//
// Every claim above is only as good as `declared_route_paths`. Tested against input built for
// the purpose rather than only against `src/web/startup.rs`, because the interesting inputs are the ones
// that file does not contain today — and "has never met a commented-out route" is not the same
// property as "handles one".
//
// This replaces a tripwire that panicked on any code line containing `//` on the grounds that a
// trailing comment could not be told from code. That was wrong about strings, and it cost
// `src/web/startup.rs`'s own test module a pair of runtime-assembled URL fixtures to work around. The
// first test below is the one that was impossible before.

#[test]
fn a_route_literal_containing_a_double_slash_is_not_mistaken_for_a_comment() {
    // The false positive that motivated the fix. A URL — in a route literal, a fixture, or a
    // doc attribute — is a string, not a comment, and the old scanner could not say so.
    let source = r#"
        let allowed = "http://localhost:4200";
        let r = Router::new().route("/api/things", get(list));
    "#;

    assert_eq!(common::route_literals(source), vec!["/api/things"]);
}

#[test]
fn a_commented_out_route_is_not_enumerated() {
    // The reason the scanner cannot simply ignore comments' existence: `src/web/startup.rs` quotes real
    // route literals inside its mounting notes, and collecting one would put a path the router
    // does not serve into the matrix — where it would be asserted on and pass, because an
    // unmounted path 404s and 404 is "neither 401 nor 403".
    let source = r#"
        // .route("/api/ghost", get(nothing))
        /* .route("/api/also-ghost", get(nothing)) */
        /* nested /* .route("/api/deep-ghost", get(nothing)) */ still a comment */
        Router::new().route("/api/real", get(real)) // .route("/api/trailing-ghost", get(no))
    "#;

    assert_eq!(common::route_literals(source), vec!["/api/real"]);
}

#[test]
fn a_comment_marker_inside_a_string_does_not_start_a_comment() {
    // The precise inversion of the test above, and the one the old tripwire got backwards. If
    // `//` inside a literal opened a comment, everything after it on the line would vanish —
    // including a route mounted there.
    let source = r#"
        let note = "not a comment: // .route(\"/api/ghost\", get(nothing))";
        Router::new().route("/api/real", get(real))
    "#;

    assert_eq!(common::route_literals(source), vec!["/api/real"]);
}

#[test]
fn raw_strings_and_character_literals_do_not_desynchronise_the_scan() {
    // Two ways a naive quote-counter loses its place: a raw string where a backslash is not an
    // escape, and `'"'`, a quote that is not a string delimiter. Either one leaves the scanner
    // one quote out of phase, after which every literal it reports is garbage — silently.
    let source = r##"
        let pattern = r"C:\path\with\backslashes";
        let hashed = r#"a raw "quoted" string"#;
        let quote = '"';
        let lifetime: &'static str = "not a char literal";
        Router::new().route("/api/real", get(real))
    "##;

    assert_eq!(common::route_literals(source), vec!["/api/real"]);
}

#[test]
fn tokenizing_keeps_code_and_literals_apart_and_drops_comments() {
    // A direct look at the transform, so a failure above reads as "the scan was wrong" rather
    // than "something in the pipeline was wrong". It is also where the distinction the scan
    // rests on is visible: `.route(` in a literal is a `Literal`, not `Code`, so no amount of
    // text matching over the result can mistake it for a call.
    let tokens = common::tokenize("code(); // gone\n/* also gone */ more(\"kept\");");

    let code: String = tokens
        .iter()
        .filter_map(|token| match token {
            common::SourceToken::Code(text) => Some(text.as_str()),
            common::SourceToken::Literal(_) => None,
        })
        .collect();
    let literals: Vec<&str> = tokens
        .iter()
        .filter_map(|token| match token {
            common::SourceToken::Literal(text) => Some(text.as_str()),
            common::SourceToken::Code(_) => None,
        })
        .collect();

    assert!(code.contains("code();"), "{code}");
    assert!(code.contains("more("), "{code}");
    assert!(!code.contains("gone"), "a comment survived: {code}");
    assert_eq!(literals, vec!["kept"]);
}

#[test]
fn the_scan_finds_the_routes_src_app_rs_actually_mounts() {
    // The tests above prove the scanner handles hostile input; this proves it is pointed at the
    // right file and finds something. Without it, a scanner that returned an empty list on
    // every input would pass all four.
    let paths = declared_route_paths();

    assert!(
        paths.contains(&"/health".to_owned()),
        "the scan missed the health route, so it is not reading src/web/startup.rs: {paths:?}"
    );
    assert!(
        paths.len() > 10,
        "the scan found {} route(s), which is fewer than src/web/startup.rs mounts: {paths:?}",
        paths.len()
    );
}
