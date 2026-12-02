//! **Router tier** for the four lookup routes, against the real router `startup::build` assembles
//! (reference-data-crud technical-spec §9, §12, §13, §14; tasks.md box 16). **Bare `§` references
//! in this file are to that spec.**
//!
//! What only this tier can show is that the routes are reachable *as mounted*: the read outside any
//! guard, the three writes inside `admin_guarded`'s pair of layers, each answering over real HTTP
//! with the status and the bytes a client will actually see. The handler unit tests in
//! `src/web/controllers/lookups.rs` pin what each handler does with an identity it has been *handed*; only
//! this file can pin who gets handed one.
//!
//! 1. **The administrator matrix, three postures over three paths** (§9). No credential is **401**,
//!    an ordinary credential is **403**, an elevated one succeeds — asserted on `POST`, `PUT` and
//!    `DELETE` alike, because the guard is at the *mounting* and a route added to the wrong list
//!    would be caught nowhere else. The 401 is worth its own sentence: `require_role` answers an
//!    absent identity with a coarse 500 by design, so the two layers composed in the wrong order
//!    would give 500 where 401 belongs while the router still type-checks (`startup::admin_guarded`).
//! 2. **A colliding create is 409** (§6, §14) — the partial unique index refusing an insert, with no
//!    pre-check anywhere and no constraint name in the body.
//! 3. **A create reusing a *retired* entry's code succeeds**, which is the same index seen from the
//!    other side: `ux_lookups_type_code` is partial over live rows, so a retirement releases the
//!    code. This is the acceptance criterion that would silently fail if the delete were ever
//!    "simplified" into a hard one.
//! 4. **A write against an absent or retired id is 404** (D16). Absent and retired are one answer by
//!    construction, because the repository's default read returns neither and no filter is written
//!    anywhere to make it so (CLAUDE rule 5).
//! 5. **Every §12 boundary case is 422** — the category segment's grammar, both request bodies'
//!    bounds, the smuggled `lookupType`, malformed JSON, and the non-numeric `{id}` that would
//!    otherwise be axum's own `text/plain` 400 outside this API's envelope.
//! 6. **The empty category is 200 `[]`, and its first entry is visible on the very next read** (§5,
//!    §7) — over HTTP, with no waiting and no cache warm-up, which is the whole user-visible point
//!    of the invalidation seam.
//!
//! ## Postgres: a private schema per test (D26)
//!
//! Same harness as `tests/auth.rs` and `tests/i18n.rs`, for D26's reasons: `AppState.db` is a
//! [`RepositoryFactory`] over a *pooled* connection, so a test transaction is invisible to the
//! router and every fixture write would land outside the rollback. Each test gets
//! [`ConnectOptions::set_schema_search_path`] to a per-run name, `CREATE SCHEMA`, [`Migrator::up`]
//! inside it, `DROP SCHEMA … CASCADE` at the end, plus a sweep of any same-prefix schema older than
//! [`STALE_SCHEMA_SECS`] so a panicking test self-heals on the next run. `seaql_migrations` lands in
//! the private schema too, so **`public` stays at zero applied migrations** — which
//! `tests/migrations.rs` asserts and would notice.
//!
//! ## Redis: a **live** cache, unlike `tests/i18n.rs` — and the difference is the key
//!
//! That suite points at a dead port because `GET /api/languages` is keyed by the fixed, process-wide
//! `i18n:v1:langs`, which cannot be made unique per test and which a parallel binary could poison.
//! `lookup:v1:{type}` has no such problem: §7 puts the category last precisely so the caller-shaped
//! segment can be redacted from a log line, and the same property makes it isolatable — every test
//! here invents a category from the clock, the pid and a counter ([`unique_category`]), so no two
//! tests, no two parallel binaries and no two runs share a key.
//!
//! That is what makes property 6 assertable at all. Against a dead cache "the first entry is visible
//! on the next read" would pass for the wrong reason — every read is a miss when there is no store —
//! and the invalidation the criterion is *about* would never run. A live store is the only
//! arrangement in which failing to forget is visible.
//!
//! Redis is therefore required for this binary, exactly as Postgres is; `common::test_cache` pings
//! and fails loudly rather than degrading, because a silently skipped cache assertion is worse than
//! a red suite (testing.md).
//!
//! [`ConnectOptions::set_schema_search_path`]: sea_orm::ConnectOptions::set_schema_search_path
//! [`RepositoryFactory`]: rust_backend::infrastructure::persistence::RepositoryFactory

mod common;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use chrono::Duration;
use http_body_util::BodyExt;
use sea_orm::ActiveValue::Set;
use sea_orm::{
    ColumnTrait, ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection,
    IntoActiveModel, Statement,
};
use sea_orm_migration::MigratorTrait;
use serde_json::{Value, json};
use tower::ServiceExt;

use rust_backend::core::entities::{lookup, user};
use rust_backend::core::enums::UserRole;
use rust_backend::core::lookup_type::LookupType;
use rust_backend::infrastructure::persistence::Q;
use rust_backend::migrations::Migrator;
use rust_backend::web::extensions::jwt;
use rust_backend::web::startup::{self, AppState};

// === Fixture values ============================================================

/// The name every per-test schema starts with, and the sweep's `LIKE` pattern.
const SCHEMA_PREFIX: &str = "test_refdata_router_";

/// How old a leftover schema must be before the sweep drops it. Longer than a whole `cargo test`
/// run, so a concurrently running suite's live schema is never taken out from under it; short
/// enough that the next run cleans up after a crashed one.
const STALE_SCHEMA_SECS: u64 = 600;

/// The lifetime of every token this suite mints. Long enough that no test can outrun it, short
/// enough to be obviously a test value; the expiry path belongs to `tests/auth.rs`.
const TOKEN_TTL_MINUTES: i64 = 15;

/// The account each suite seeds as an administrator, and the one every successful write below acts
/// as.
const ADMIN_EMAIL: &str = "admin@example.com";

/// The account seeded with the ordinary role — the 403 half of the matrix. It is a *real, live*
/// account holding a *valid* token, which is what makes its refusal a statement about the role
/// check rather than about authentication.
const ORDINARY_EMAIL: &str = "member@example.com";

/// A syntactically-plausible Argon2id PHC string. This suite tests authorization, not hashing, so
/// the value only has to round-trip as an opaque `TEXT` column (`tests/grant_admin.rs`).
const A_PASSWORD_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHR2YWx1ZQ$YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4";

/// Distinguishes concurrently-running tests within one process.
static COUNTER: AtomicU64 = AtomicU64::new(0);

// === Harness ===================================================================

/// Seconds since the epoch, or 0 if the clock is before it.
fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// A discriminator unique across tests in this binary and across runs of it, as 32 bits.
fn nonce() -> u128 {
    let within_run = u128::from(COUNTER.fetch_add(1, Ordering::Relaxed));
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());

    (since_epoch ^ (within_run << 40) ^ u128::from(std::process::id())) % (1 << 32)
}

/// A category name no other test will name — this suite's whole Redis isolation strategy (module
/// docs).
///
/// `zz_test_xxxxxxxx`: eighteen characters of `[a-z0-9_]`, which is §4's grammar, well inside the
/// 64-character bound, and already lower case so nothing is folded. Underscores rather than hyphens
/// because a *category* admits no `-`; the `code` alphabet is the wider one (§12).
fn unique_category() -> String {
    let category = format!("zz_test_{:08x}", nonce());
    assert!(
        LookupType::parse(&category).is_ok(),
        "the generated category must match §4's grammar, or every read below is a 422"
    );
    category
}

/// The §7 key a category's cached response body lives at, spelled out here rather than imported
/// because `lookups_cache_key` is private to the service. That is the right visibility — an
/// integration test that could call it would be asserting the key against itself — and the cost is
/// that a future `v1` bump has to be made here too, which is a compile-clean change this suite
/// would catch on its next run.
fn lookups_key(category: &str) -> String {
    format!("lookup:v1:{category}")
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

/// The peer address every request in this binary arrives from, from the IPv6 documentation prefix
/// (RFC 3849).
///
/// **The public read of the four does derive a key from it.** `startup::public_read_limited` wraps the
/// sub-router `GET /api/lookups/{type}` is declared in, `limit_public_read` extracts `ConnectInfo`,
/// and every read below is charged against `rl:pub:{ip}` — one flat bucket shared with
/// `GET /api/languages` and `GET /api/resources/{lang}`, per source (public-read technical-spec §3,
/// D72). The three administrator routes are not charged and still read nothing from it. A 422 is
/// charged like a 200: the counter is in front of the handler, so the seven malformed segments in
/// `a_category_segment_outside_its_grammar_is_422` each spend one (criterion 3).
///
/// One fixed address is still enough here, and for a different reason than in the dead-cache suite:
/// this binary runs against a **live** cache, so the charge is real and the count is really stored.
/// It is `common::mock_settings()`' production budget of 600 per 60 seconds that makes it
/// immaterial — this binary sends a few dozen reads at most in a run, and the bucket is shared
/// with the other suites that fix the same address (`tests/languages.rs`,
/// `tests/resource_keys.rs`), which
/// together do not approach it. `tests/rate_limit.rs` is where that arithmetic is spelled out and
/// where any suite that means to exhaust a bucket takes a unique source instead. If the reads here
/// ever start answering 429, the bucket and not the handler is where to look.
///
/// It is inserted by hand because the server path installs it for *every* request via
/// `into_make_service_with_connect_info` (`main.rs`), which `oneshot` does not run. A router-tier
/// request without it is not the request the server would see — and the layer in front of the read
/// would now answer its absence with a 500 rather than with the status under test (`tests/i18n.rs`).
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
/// Every failure is swallowed: two concurrent tests may pick the same victim, and losing that race
/// is not a test failure. The `\_` escapes are real — `_` is a single-character wildcard in `LIKE`,
/// so the unescaped pattern would match names that merely resemble the prefix.
async fn drop_stale_schemas(conn: &DatabaseConnection) {
    let listing = Statement::from_string(
        DatabaseBackend::Postgres,
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_refdata\_router\_%'",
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

/// One response, kept as the **raw bytes** the client would receive — which is what a 204's "and
/// nothing else" assertion needs, and what keeps a surprise (an HTML error page, an empty body)
/// readable as itself.
struct Response {
    status: StatusCode,
    body: Bytes,
}

impl Response {
    /// The body as text, for an exact-literal assertion or a failure message.
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The body as JSON. Panics with the body when it is not JSON, so an unexpected shape reads as
    /// itself rather than as a parse failure.
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|error| panic!("body is not JSON ({error}): {}", self.text()))
    }

    /// The stable wire code out of the error envelope — `{"error":{"code":…}}` — or a panic naming
    /// the body, because a failure that is not the envelope is worth seeing in full.
    fn error_code(&self) -> String {
        self.json()
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("not an error envelope: {}", self.text()))
            .to_owned()
    }
}

/// One test's world: a private migrated schema, the real router over it, a live cache, and two
/// seeded accounts — one administrator and one ordinary member — with a valid token each.
struct TestApp {
    state: AppState,
    router: Router,
    conn: DatabaseConnection,
    schema: String,
    /// A valid bearer for a **live account whose row holds `UserRole::Admin`**. The row is the
    /// authority, not the claim (D28), so an account seeded with the ordinary role could not be
    /// promoted by signing a different token.
    admin_token: String,
    /// A valid bearer for a live account holding `UserRole::User`.
    ordinary_token: String,
}

impl TestApp {
    /// A migrated private schema, the assembled router over it against a **live** cache, and the two
    /// seeded accounts.
    ///
    /// One connection serves as both admin and application pool: `SET search_path` to a schema that
    /// does not exist yet is legal in Postgres, so the pool can be opened before the `CREATE SCHEMA`
    /// its own connection then runs (`tests/auth.rs`).
    ///
    /// Settings are `common::mock_settings()` untouched, and that is now a choice rather than a
    /// don't-care: the public read holds a tunable, `rate_limit.public_read_*`, and leaving it at
    /// the production 600 per 60 seconds is what keeps the charge on every read below real and
    /// never refusing ([`test_source`]). The three administrator routes read no setting. The JWT
    /// secret, issuer and audience come from this same state, so a token minted here is one the
    /// guard will actually accept.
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

        let state = common::app_state(
            common::mock_settings(),
            conn.clone(),
            common::test_cache().await,
        )
        .await;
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

    /// Drops this test's schema and everything in it. Best effort: a panicking test never gets
    /// here, which is what [`drop_stale_schemas`] exists for.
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
    /// slice changes a role (`tests/auth.rs` records the same), so an account that genuinely *is* an
    /// administrator has to be written rather than obtained.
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

    /// Writes one live lookup through the repository the router itself reads with — arrangement
    /// rows, so no fixture names `is_deleted` (CLAUDE rule 5) and the audit columns are `add`'s.
    ///
    /// `category` and `code` must already be lower case: `ck_lookups_type_lowercase` and
    /// `ck_lookups_code_lowercase` are database checks, and a fixture is not the place to discover
    /// them (`tests/lookup_schema.rs` owns those assertions).
    async fn seed_lookup(&self, category: &str, code: &str, name: &str) -> lookup::Model {
        self.state
            .db
            .repository::<lookup::Entity>(&common::anonymous_session())
            .add(lookup::ActiveModel {
                lookup_type: Set(category.to_owned()),
                code: Set(code.to_owned()),
                name: Set(name.to_owned()),
                ..Default::default()
            })
            .await
            .expect("the lookup inserts")
    }

    /// Retires a row the way the service does — `delete(model, hard = false)`, so `is_deleted` and
    /// `deleted_on` are set and the row survives for audit.
    async fn retire(&self, id: i64) {
        let repository = self
            .state
            .db
            .repository::<lookup::Entity>(&common::anonymous_session());
        let row = self
            .row(id)
            .await
            .expect("the row to retire exists and is live");

        repository
            .delete(row.into_active_model(), false)
            .await
            .expect("the soft delete succeeds");
    }

    /// The **live** row with that id, or `None` — through the repository, so D16's filter applies
    /// and a retired row reads as absent (CLAUDE rule 5).
    async fn row(&self, id: i64) -> Option<lookup::Model> {
        self.state
            .db
            .repository::<lookup::Entity>(&common::anonymous_session())
            .get_single(Q::<lookup::Entity>::new().filter(lookup::Column::LookupId.eq(id)))
            .await
            .expect("the lookup read-back succeeds")
    }

    /// One `GET` through the whole router — every layer, the real handler, the real service.
    async fn get(&self, path: &str) -> Response {
        self.send("GET", path, None, None).await
    }

    /// One request through the whole router, with [`ConnectInfo`] installed by hand.
    ///
    /// The one place a request is built, so no two call sites can drift in what they install on it.
    /// `bearer` is `None` for a request with **no `Authorization` header at all**, which is the
    /// arrangement the 401 case turns on; `Some(_)` sets the header verbatim.
    /// `Content-Type: application/json` is set exactly when a body is given, because axum's `Json`
    /// extractor refuses a body without it.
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

/// A well-formed create body — every field inside §12's bounds — so a test that is about one thing
/// states only that thing.
fn create_body(category: &str, code: &str, name: &str) -> String {
    json!({ "lookupType": category, "code": code, "name": name }).to_string()
}

/// A well-formed update body, for the same reason.
fn update_body(code: &str, name: &str) -> String {
    json!({ "code": code, "name": name }).to_string()
}

// === The administrator matrix (§9) ==============================================

/// **No credential at all is 401 on every administrator path** — not 403, and above all not 500.
///
/// The first criterion in spec.md, and the one whose failure mode is invisible from the call site:
/// `require_role` answers a request with no identity in its extensions with a coarse 500
/// (`missing_guard_fault`), deliberately, so that a route which named `CurrentUser` without the
/// authentication layer fails loudly. That means the two layers composed in the wrong order — role
/// outside authentication — give **500 where 401 belongs**, while the router still type-checks and
/// every route still looks correctly mounted. `admin_guarded` writes the ordering once; this is what
/// notices if it is ever unwritten.
///
/// The arranged row is live and the bodies are valid, so nothing but the missing credential can
/// account for the refusal — and the row is re-read afterwards to show that a refused write is also
/// a write that did not happen.
#[tokio::test]
async fn no_credential_is_401_on_every_administrator_lookup_path() {
    let app = TestApp::new().await;
    let category = unique_category();
    let seeded = app.seed_lookup(&category, "pt", "Portugal").await;

    for (method, path, body) in [
        (
            "POST",
            "/api/admin/lookups".to_owned(),
            Some(create_body(&category, "gb", "United Kingdom")),
        ),
        (
            "PUT",
            format!("/api/admin/lookups/{}", seeded.lookup_id),
            Some(update_body("pt", "Renamed")),
        ),
        (
            "DELETE",
            format!("/api/admin/lookups/{}", seeded.lookup_id),
            None,
        ),
    ] {
        let response = app.send(method, &path, None, body).await;

        assert_eq!(
            response.status,
            StatusCode::UNAUTHORIZED,
            "{method} {path} with no credential must be 401 (a 500 here means the two guards are \
             composed in the wrong order): {}",
            response.text()
        );
        assert_eq!(response.error_code(), "UNAUTHENTICATED");
    }

    let after = app.row(seeded.lookup_id).await;
    assert_eq!(
        after.map(|row| row.name),
        Some("Portugal".to_owned()),
        "a refused write must also be a write that did not happen"
    );

    app.teardown().await;
}

/// **An ordinary credential is 403 on every administrator path** (§9, security §4 [HARD]).
///
/// The account is real, live and holds a *valid* token, so the only thing standing between it and
/// the row is the role check — which is the distinction 401 and 403 exist to draw. The role is read
/// from the account row rather than from the token's claim (D28), so this cannot be defeated by
/// signing a different one.
#[tokio::test]
async fn an_ordinary_credential_is_403_on_every_administrator_lookup_path() {
    let app = TestApp::new().await;
    let category = unique_category();
    let seeded = app.seed_lookup(&category, "pt", "Portugal").await;

    for (method, path, body) in [
        (
            "POST",
            "/api/admin/lookups".to_owned(),
            Some(create_body(&category, "gb", "United Kingdom")),
        ),
        (
            "PUT",
            format!("/api/admin/lookups/{}", seeded.lookup_id),
            Some(update_body("pt", "Renamed")),
        ),
        (
            "DELETE",
            format!("/api/admin/lookups/{}", seeded.lookup_id),
            None,
        ),
    ] {
        let response = app
            .send(method, &path, Some(&app.ordinary_token), body)
            .await;

        assert_eq!(
            response.status,
            StatusCode::FORBIDDEN,
            "{method} {path} with an ordinary credential must be 403: {}",
            response.text()
        );
        assert_eq!(response.error_code(), "FORBIDDEN");
    }

    let after = app.row(seeded.lookup_id).await;
    assert_eq!(
        after.map(|row| row.name),
        Some("Portugal".to_owned()),
        "a refused write must also be a write that did not happen"
    );

    app.teardown().await;
}

/// **An elevated credential succeeds on every administrator path**, with §14's three distinct
/// statuses: 201 for the create, 200 for the edit, 204 and an **empty body** for the retire.
///
/// One test rather than three because the three requests are one story — the create hands over the
/// id the other two address (§16 decision 5), and splitting it would mean seeding that id by hand
/// and testing the fixture instead of the endpoint. Each response body is checked as JSON, so a
/// handler that answered the right status with the wrong shape fails here.
#[tokio::test]
async fn an_elevated_credential_succeeds_on_every_administrator_lookup_path() {
    let app = TestApp::new().await;
    let category = unique_category();

    let created = app
        .send(
            "POST",
            "/api/admin/lookups",
            Some(&app.admin_token),
            Some(create_body(&category, "pt", "Portugal")),
        )
        .await;
    assert_eq!(
        created.status,
        StatusCode::CREATED,
        "a create answers 201, not 200 — a row now exists at the id in this body: {}",
        created.text()
    );
    let id = created.json()["id"]
        .as_i64()
        .unwrap_or_else(|| panic!("the created entry carries its id: {}", created.text()));
    assert_eq!(created.json()["code"], json!("pt"));
    assert_eq!(created.json()["name"], json!("Portugal"));

    let updated = app
        .send(
            "PUT",
            &format!("/api/admin/lookups/{id}"),
            Some(&app.admin_token),
            Some(update_body("pt", "Portuguese Republic")),
        )
        .await;
    assert_eq!(
        updated.status,
        StatusCode::OK,
        "an edit answers 200 with the updated entry: {}",
        updated.text()
    );
    assert_eq!(updated.json()["id"], json!(id));
    assert_eq!(updated.json()["name"], json!("Portuguese Republic"));

    let deleted = app
        .send(
            "DELETE",
            &format!("/api/admin/lookups/{id}"),
            Some(&app.admin_token),
            None,
        )
        .await;
    assert_eq!(
        deleted.status,
        StatusCode::NO_CONTENT,
        "a retire answers 204: {}",
        deleted.text()
    );
    assert!(
        deleted.body.is_empty(),
        "a 204 carries no body, and returning the retired entry would invite a client to keep \
         showing it: {}",
        deleted.text()
    );

    assert_eq!(
        app.row(id).await.map(|row| row.name),
        None,
        "the retired row is absent from a default read (D16), with no filter written anywhere to \
         make it so"
    );

    app.teardown().await;
}

// === Collisions, and the retired code that is free again (§6) ===================

/// A create whose `(lookupType, code)` already names a **live** entry is **409** (§6, §14).
///
/// No pre-check runs: `ux_lookups_type_code` refuses the insert and the service translates the
/// violation, which is why the body carries the stable `CONFLICT` code and no constraint name
/// (§11, security §11). The second assertion is what keeps the index honest about its *scope* — the
/// same code in a different category is accepted, so the collision is about the pair and not about
/// the code alone.
#[tokio::test]
async fn a_create_colliding_with_a_live_code_in_its_category_is_409() {
    let app = TestApp::new().await;
    let category = unique_category();
    let other_category = unique_category();
    app.seed_lookup(&category, "pt", "Portugal").await;

    let colliding = app
        .send(
            "POST",
            "/api/admin/lookups",
            Some(&app.admin_token),
            Some(create_body(&category, "pt", "A Different Name")),
        )
        .await;

    assert_eq!(
        colliding.status,
        StatusCode::CONFLICT,
        "a duplicate code in a live category is 409, not 422 — the input is well formed and \
         conflicts with *state*: {}",
        colliding.text()
    );
    assert_eq!(colliding.error_code(), "CONFLICT");
    assert!(
        !colliding.text().contains("ux_lookups"),
        "the constraint name must not reach the body (§11): {}",
        colliding.text()
    );

    let elsewhere = app
        .send(
            "POST",
            "/api/admin/lookups",
            Some(&app.admin_token),
            Some(create_body(&other_category, "pt", "Portugal")),
        )
        .await;
    assert_eq!(
        elsewhere.status,
        StatusCode::CREATED,
        "the same code in another category is not a collision — the index is over the pair: {}",
        elsewhere.text()
    );

    app.teardown().await;
}

/// A create reusing a **retired** entry's code **succeeds** (§6, D16).
///
/// The same index from the other side: `ux_lookups_type_code` is partial over live rows, so
/// retiring an entry *releases* its code rather than reserving it forever. This is the acceptance
/// criterion that a hard delete would satisfy for the wrong reason and that a *non-partial* index
/// would break outright — and neither failure would be visible in any other test, because both leave
/// every read correct.
///
/// The new row's id differs from the retired one's, which is the sharper half: a create that
/// "succeeded" by resurrecting the old row would answer 201 with the same id and leave an entry
/// whose audit trail says it was created by whoever retired it.
#[tokio::test]
async fn a_create_reusing_a_retired_entrys_code_succeeds() {
    let app = TestApp::new().await;
    let category = unique_category();
    let retired = app.seed_lookup(&category, "pt", "Portugal").await;
    app.retire(retired.lookup_id).await;

    let recreated = app
        .send(
            "POST",
            "/api/admin/lookups",
            Some(&app.admin_token),
            Some(create_body(&category, "pt", "Portugal Again")),
        )
        .await;

    assert_eq!(
        recreated.status,
        StatusCode::CREATED,
        "a retired entry's code is free again — the unique index covers live rows only: {}",
        recreated.text()
    );
    let id = recreated.json()["id"]
        .as_i64()
        .unwrap_or_else(|| panic!("the created entry carries its id: {}", recreated.text()));
    assert_ne!(
        id, retired.lookup_id,
        "the create must write a new row, not resurrect the retired one"
    );

    let listed = app.get(&format!("/api/lookups/{category}")).await;
    assert_eq!(listed.status, StatusCode::OK);
    assert_eq!(
        listed.json(),
        json!([{ "id": id, "code": "pt", "name": "Portugal Again" }]),
        "the category shows the new entry and not the retired one"
    );

    app.teardown().await;
}

// === Absent and retired ids are one answer (D16) ================================

/// A write against an id no row has ever carried is **404** on both by-id routes.
#[tokio::test]
async fn a_write_against_an_absent_id_is_404() {
    let app = TestApp::new().await;

    for (method, body) in [
        ("PUT", Some(update_body("pt", "Portugal"))),
        ("DELETE", None),
    ] {
        let response = app
            .send(
                method,
                "/api/admin/lookups/987654321",
                Some(&app.admin_token),
                body,
            )
            .await;

        assert_eq!(
            response.status,
            StatusCode::NOT_FOUND,
            "{method} against an absent id must be 404: {}",
            response.text()
        );
        assert_eq!(response.error_code(), "NOT_FOUND");
    }

    app.teardown().await;
}

/// A write against a **retired** id is the same 404 — and no `is_deleted` condition is written
/// anywhere to make it one (D16, CLAUDE rule 5).
///
/// The row is still in the table, which is the point: the repository's default read does not return
/// it, so the service cannot tell it apart from one that never existed and does not try. A repeated
/// `DELETE` is therefore a 404 rather than an idempotent 204, which is stated in the handler doc and
/// asserted here so the choice cannot drift.
#[tokio::test]
async fn a_write_against_a_retired_id_is_404() {
    let app = TestApp::new().await;
    let category = unique_category();
    let seeded = app.seed_lookup(&category, "pt", "Portugal").await;
    app.retire(seeded.lookup_id).await;

    for (method, body) in [
        ("PUT", Some(update_body("pt", "Portugal"))),
        ("DELETE", None),
    ] {
        let response = app
            .send(
                method,
                &format!("/api/admin/lookups/{}", seeded.lookup_id),
                Some(&app.admin_token),
                body,
            )
            .await;

        assert_eq!(
            response.status,
            StatusCode::NOT_FOUND,
            "{method} against a retired id must be the same 404 as an absent one: {}",
            response.text()
        );
        assert_eq!(response.error_code(), "NOT_FOUND");
    }

    app.teardown().await;
}

// === §12's boundary cases, all 422 ==============================================

/// Every category segment outside §4's grammar is **422**, on the public read (§12).
///
/// Each case is a distinct way to be wrong: too long by one character for the `varchar(64)` column,
/// a `:` — the one character that would reach another subsystem's Redis key space (§7) — whitespace,
/// a percent-encoded newline that axum hands the handler *decoded*, a hyphen (which a `code` may
/// carry and a category may not, §12 against §4), and a slash-free empty-ish `.` case for a segment
/// that is neither.
///
/// The response body is checked for the sentinel too: `AppError::Validation` carries `&'static str`
/// field names, so the caller's text can reach neither the body nor a log line (security §2 [HARD]),
/// and this route is reachable by an unauthenticated visitor.
#[tokio::test]
async fn a_category_segment_outside_its_grammar_is_422() {
    let app = TestApp::new().await;
    let over_long = "a".repeat(65);

    for segment in [
        over_long.as_str(),
        "coun%3Atries",
        "coun%20tries",
        "countries%0A",
        "coun-tries",
        "countries.",
        "pa%C3%ADses",
    ] {
        let response = app.get(&format!("/api/lookups/{segment}")).await;

        assert_eq!(
            response.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{segment:?} is not a category name and must be 422, not 400 or 200: {}",
            response.text()
        );
        assert_eq!(response.error_code(), "VALIDATION");
    }

    app.teardown().await;
}

/// Every create body outside §12's bounds is **422**, and one 422 for every reason at once.
///
/// The table is the §12 row for `code` (1..=64 of `[a-z0-9_-]`), the row for `name` (1..=128,
/// non-blank after trim), the `lookupType` whose grammar is `LookupType`'s, and the three shapes
/// `controllers::validated` folds into the same answer: a missing field, an unknown one, and JSON that
/// does not parse at all (i18n Amendment 1). They are one test because they are one contract — every
/// boundary failure is one 422 `VALIDATION` — and separate tests would be twelve names for it.
///
/// The credential is the **administrator's**: `AdminActor::elevate` runs before the body is looked
/// at, so an ordinary caller gets 403 for all of these and would prove nothing about the bounds.
#[tokio::test]
async fn a_create_body_outside_its_bounds_is_422() {
    let app = TestApp::new().await;
    let category = unique_category();
    let over_long_code = "a".repeat(65);
    let over_long_name = "a".repeat(129);

    for (case, body) in [
        ("an empty code", create_body(&category, "", "Portugal")),
        (
            "a code one character over the column width",
            create_body(&category, &over_long_code, "Portugal"),
        ),
        (
            "a code outside the alphabet",
            create_body(&category, "pt!", "Portugal"),
        ),
        (
            "a code carrying a colon",
            create_body(&category, "pt:rl", "Portugal"),
        ),
        ("a blank name", create_body(&category, "pt", "   ")),
        (
            "a name one character over the column width",
            create_body(&category, "pt", &over_long_name),
        ),
        (
            "a category outside its grammar",
            create_body("coun tries", "pt", "Portugal"),
        ),
        (
            "a missing name",
            json!({ "lookupType": category, "code": "pt" }).to_string(),
        ),
        (
            "a missing category",
            json!({ "code": "pt", "name": "Portugal" }).to_string(),
        ),
        (
            "the snake_case spelling of the category",
            json!({ "lookup_type": category, "code": "pt", "name": "Portugal" }).to_string(),
        ),
        (
            "a smuggled id",
            json!({ "lookupType": category, "code": "pt", "name": "Portugal", "id": 7 })
                .to_string(),
        ),
        (
            "a smuggled isDeleted",
            json!({ "lookupType": category, "code": "pt", "name": "Portugal", "isDeleted": true })
                .to_string(),
        ),
        (
            "a name of the wrong type",
            json!({ "lookupType": category, "code": "pt", "name": 7 }).to_string(),
        ),
        ("malformed JSON", "{".to_owned()),
    ] {
        let response = app
            .send(
                "POST",
                "/api/admin/lookups",
                Some(&app.admin_token),
                Some(body),
            )
            .await;

        assert_eq!(
            response.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{case} must be 422: {}",
            response.text()
        );
        assert_eq!(response.error_code(), "VALIDATION", "{case}");
    }

    assert!(
        app.get(&format!("/api/lookups/{category}"))
            .await
            .json()
            .as_array()
            .is_some_and(Vec::is_empty),
        "not one rejected body may have written a row"
    );

    app.teardown().await;
}

/// Every update body outside §12's bounds is **422**, including the **smuggled `lookupType`**.
///
/// That last case is the one worth the extra request: `UpdateLookupRequest` has no such field and
/// refuses unknown ones, so a client trying to move a row between categories is told 422. Without
/// `deny_unknown_fields` it would get 200 and a silently unmoved row — the API appearing to accept
/// an operation it does not perform — and the cache key of the category it claimed to move to would
/// never be forgotten (§16 decision 4, §7).
#[tokio::test]
async fn an_update_body_outside_its_bounds_is_422() {
    let app = TestApp::new().await;
    let category = unique_category();
    let seeded = app.seed_lookup(&category, "pt", "Portugal").await;
    let path = format!("/api/admin/lookups/{}", seeded.lookup_id);
    let over_long_name = "a".repeat(129);

    for (case, body) in [
        ("an empty code", update_body("", "Portugal")),
        (
            "a code outside the alphabet",
            update_body("pt!", "Portugal"),
        ),
        ("a blank name", update_body("pt", "\t")),
        (
            "a name one character over the column width",
            update_body("pt", &over_long_name),
        ),
        (
            "a smuggled lookupType",
            json!({ "lookupType": "regions", "code": "pt", "name": "Portugal" }).to_string(),
        ),
        (
            "a smuggled id",
            json!({ "id": 7, "code": "pt", "name": "Portugal" }).to_string(),
        ),
        ("a missing code", json!({ "name": "Portugal" }).to_string()),
        ("malformed JSON", "{".to_owned()),
    ] {
        let response = app
            .send("PUT", &path, Some(&app.admin_token), Some(body))
            .await;

        assert_eq!(
            response.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{case} must be 422: {}",
            response.text()
        );
        assert_eq!(response.error_code(), "VALIDATION", "{case}");
    }

    assert_eq!(
        app.row(seeded.lookup_id).await.map(|row| row.name),
        Some("Portugal".to_owned()),
        "not one rejected body may have edited the row"
    );

    app.teardown().await;
}

/// A non-numeric `{id}` is **422 in this API's envelope**, not axum's own `text/plain` 400 (§16
/// decision 5).
///
/// Why the segment is taken as a `String` and parsed by hand: `Path<i64>` would answer these with a
/// status §14 does not list for these routes, in a body no client of this API knows how to read. The
/// over-long case is the sharp one — `i64::from_str` refuses a value that would overflow the
/// column's `BIGINT`, so an absurd id is a 422 here rather than a truncated one addressing some
/// other row.
///
/// A **negative** id is deliberately absent from the table: it parses, so the boundary's job is
/// done and the service answers 404. That split is asserted at the handler tier, where the two
/// layers can be told apart without a database.
#[tokio::test]
async fn a_non_numeric_id_is_422_rather_than_axums_own_400() {
    let app = TestApp::new().await;

    for raw in ["abc", "1.5", "9999999999999999999999", "-", "7%20"] {
        for (method, body) in [
            ("PUT", Some(update_body("pt", "Portugal"))),
            ("DELETE", None),
        ] {
            let response = app
                .send(
                    method,
                    &format!("/api/admin/lookups/{raw}"),
                    Some(&app.admin_token),
                    body,
                )
                .await;

            assert_eq!(
                response.status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{method} /api/admin/lookups/{raw} must be a 422 naming `id`: {}",
                response.text()
            );
            assert_eq!(response.error_code(), "VALIDATION");
        }
    }

    app.teardown().await;
}

// === The empty category, and the entry that appears at once (§5, §7) ============

/// **An unknown category is 200 `[]`**, and the first entry created in it is visible on the **very
/// next read**, with no waiting (§5, §7, §14).
///
/// The two halves are one behaviour and neither is safe alone. §5 caches the empty array on purpose
/// — "the alternative is that every empty category pays for Postgres on every request forever" —
/// and that decision is exactly what creates the obligation the second half discharges: without the
/// create's forget, this test's final `GET` would answer `[]` for a full 300-second TTL while the
/// row sat in the table, and the administrator who just created it would be told their save did
/// nothing.
///
/// The cache is **live** in this binary (module docs), which is what makes the second half mean
/// anything: against a dead store every read is a miss and the invalidation could be deleted
/// entirely without failing a test. The first `GET` is what populates the entry the create must then
/// discard, so the order of the three requests here is the arrangement, not a formality.
///
/// The 200 is also the deliberate divergence from `GET /api/resources/{lang}`, whose unknown
/// language *is* a 404: a language is a row, a category is a filter, and there is no table of legal
/// categories to check a name against (§16 decision 1).
#[tokio::test]
async fn an_empty_category_is_an_empty_array_and_its_first_entry_is_visible_on_the_next_read() {
    let app = TestApp::new().await;
    let category = unique_category();
    let path = format!("/api/lookups/{category}");

    let empty = app.get(&path).await;
    assert_eq!(
        empty.status,
        StatusCode::OK,
        "an unknown category is an answer, not an error: {}",
        empty.text()
    );
    assert_eq!(
        empty.text(),
        "[]",
        "the empty category is a bare empty array, byte for byte"
    );
    // A guard on this test's own arrangement, not a second test of §7. Everything below turns on
    // that first `GET` having actually *stored* something: against a cache that is absent, dead or
    // no longer consulted, the final read would be a miss, would answer correctly, and would pass
    // while asserting nothing whatsoever about invalidation. This is the line that fails instead.
    assert_eq!(
        app.state.cache.cached_get(&lookups_key(&category)).await,
        Some("[]".to_owned()),
        "the empty array must be in the cache before the create, or the assertion below is vacuous"
    );

    let created = app
        .send(
            "POST",
            "/api/admin/lookups",
            Some(&app.admin_token),
            Some(create_body(&category, "pt", "Portugal")),
        )
        .await;
    assert_eq!(
        created.status,
        StatusCode::CREATED,
        "the create lands: {}",
        created.text()
    );
    let id = created.json()["id"]
        .as_i64()
        .unwrap_or_else(|| panic!("the created entry carries its id: {}", created.text()));

    let listed = app.get(&path).await;

    assert_eq!(listed.status, StatusCode::OK);
    assert_eq!(
        listed.json(),
        json!([{ "id": id, "code": "pt", "name": "Portugal" }]),
        "the first entry in a previously empty category must be visible on the very next read — \
         the cached `[]` was discarded by the create, not left to expire (§7, §8)"
    );

    app.teardown().await;
}

// === Each success body, spelled out where a reviewer will read it (§14) =========
//
// Four questions this section does not re-derive, because `tests/i18n.rs` argues all four at
// length in the block above `the_language_list_success_body_is_the_pinned_wire_shape` (its
// "Property 9" section): why a snapshot on top of assertions that already compare whole bodies;
// why `assert_snapshot!` on the body **string** rather than `assert_json_snapshot!` on a parsed
// `Value`; why the literal is inline rather than in a `snapshots/` directory; and why it is
// written by hand rather than accepted from a diff. **Read it there.** The clause that carries the
// most weight here is the `Value` one: a round trip through `serde_json::Value` sorts object keys
// alphabetically and re-indents, so a `Value` snapshot keeps passing while the bytes a client
// caches and diffs change underneath it.
//
// **And here the wire shape is not only the wire shape.** §5 caches the *serialized response body*
// of `GET /api/lookups/{type}` under `lookup:v1:{category}`, so a change to `LookupSummary`
// silently reinterprets every entry already in Redis under a `v1` key. The service's key builder
// carries a comment saying to bump `v1` when the shape changes and nothing in the process can
// enforce it — an array that gained a field still parses. These three snapshots are the trigger
// for reading that comment: the shape cannot change without a diff here.
//
// **The one 204 is not snapshotted, and that is not an omission.** `DELETE /api/admin/lookups/{id}`
// answers 204 with an empty body (§14); there is nothing to pin, and
// `an_elevated_credential_succeeds_on_every_administrator_lookup_path` already asserts
// `deleted.body.is_empty()` — which is the whole of that contract.
//
// **What is redacted:** the `id`, and nothing else. Every other byte below is a fixture literal.
// [`redact_ids`] says what that costs.

/// Replaces each sequence-assigned `id` in a response body with a fixed marker.
///
/// `LookupSummary` carries an id on purpose — §12 puts it there because a lookup's `code` is
/// editable and therefore cannot be its address — and the id is the one value in these bodies that
/// no fixture chose: it comes from the table's identity sequence. Each test runs in its own
/// migrated schema (D26), so the numbers are in fact reproducible; they are reproducible only for
/// as long as nobody inserts one more arrangement row, and a snapshot diff reading `1` → `2` is
/// noise in the one artifact whose entire value is that every line of its diff means something.
///
/// The needle is the exact bytes the body is expected to carry, `"id":{n},`, which is what keeps
/// this from hiding the shape along with the value:
///
/// - a **renamed** field (`id` → `lookupId`) does not match, so the new name reaches the snapshot;
/// - a **re-typed** field (`1` → `"1"`) does not match, so the quotes reach the snapshot;
/// - a **moved** field — `id` last rather than first — has no trailing comma and does not match;
/// - and that same trailing comma is why `"id":1,` cannot eat the leading `1` of `"id":11,`.
///
/// Each replacement asserts it matched exactly once, so a needle that stopped matching fails here
/// with the body rather than silently leaving an un-redacted id in the literal.
///
/// **What it can no longer catch is the value.** A handler that answered with some *other* row's id
/// would produce a byte-identical snapshot. So every caller below asserts the id by value in the
/// same test — against the row the repository holds, or against the id the request was addressed
/// at. That division is `tests/auth.rs`'s convention for the same problem and testing.md's
/// instruction: snapshot the shape, assert the volatile values separately.
fn redact_ids(body: &str, ids: &[i64]) -> String {
    let mut redacted = body.to_owned();

    for id in ids {
        let needle = format!("\"id\":{id},");
        assert_eq!(
            redacted.matches(needle.as_str()).count(),
            1,
            "expected exactly one `{needle}` to redact in {body} — a needle that no longer matches \
             is a wire shape that changed, and the snapshot must show it rather than this helper \
             swallowing it"
        );
        redacted = redacted.replace(&needle, "\"id\":<id>,");
    }

    redacted
}

/// `POST /api/admin/lookups`' 201 body, byte for byte (§12, §14).
///
/// The sharpest thing this literal says is what is **not** in it. The request names three fields
/// and the response carries two of them plus the assigned id: `lookupType` is dropped, because the
/// caller supplied it and §12 keeps it off a summary whose only other appearance is under a cache
/// key already named after the category. A `From<lookup::Model>` that stopped narrowing, or a
/// column appended to `LookupSummary`, arrives here as a diff and nowhere else — every other
/// assertion in this file reads named fields out of a parsed body and is blind to the ones it does
/// not name.
///
/// The non-ASCII name is doing a second job: `São Tomé e Príncipe` reaches the client as UTF-8
/// rather than as `\u` escapes, which is a claim about the **bytes** and therefore about what §5
/// stores.
#[tokio::test]
async fn the_created_entrys_success_body_is_the_pinned_wire_shape() {
    let app = TestApp::new().await;
    let category = unique_category();

    let created = app
        .send(
            "POST",
            "/api/admin/lookups",
            Some(&app.admin_token),
            Some(create_body(&category, "st", "São Tomé e Príncipe")),
        )
        .await;

    assert_eq!(
        created.status,
        StatusCode::CREATED,
        "the snapshot below must be of a success body: {}",
        created.text()
    );
    let id = created.json()["id"]
        .as_i64()
        .unwrap_or_else(|| panic!("the created entry carries its id: {}", created.text()));
    assert_eq!(
        app.row(id).await.map(|row| row.code),
        Some("st".to_owned()),
        "the id in the body must address the row that was written — the redaction below can no \
         longer say so, so this line does"
    );
    insta::assert_snapshot!(redact_ids(&created.text(), &[id]), @r###"{"id":<id>,"code":"st","name":"São Tomé e Príncipe"}"###);

    app.teardown().await;
}

/// `PUT /api/admin/lookups/{id}`' 200 body, byte for byte (§12, §14).
///
/// The same three fields as the create, which is the point: §14 gives the edit no shape of its own,
/// so a divergence between the two literals below and above would be a client having to parse two
/// answers to one question. The edit changes **both** editable fields at once — `st` becomes
/// `st-pr` and the name is corrected — so the body shows the thing that forced the id onto the wire
/// in the first place: the code the client used to know this row by is not the code it gets back,
/// and the id is.
#[tokio::test]
async fn the_edited_entrys_success_body_is_the_pinned_wire_shape() {
    let app = TestApp::new().await;
    let category = unique_category();
    let seeded = app.seed_lookup(&category, "st", "Sao Tome").await;

    let updated = app
        .send(
            "PUT",
            &format!("/api/admin/lookups/{}", seeded.lookup_id),
            Some(&app.admin_token),
            Some(update_body("st-pr", "São Tomé e Príncipe")),
        )
        .await;

    assert_eq!(
        updated.status,
        StatusCode::OK,
        "the snapshot below must be of a success body: {}",
        updated.text()
    );
    assert_eq!(
        updated.json()["id"],
        json!(seeded.lookup_id),
        "the edit must answer with the row it was addressed at — the redaction below can no longer \
         say so, so this line does"
    );
    insta::assert_snapshot!(redact_ids(&updated.text(), &[seeded.lookup_id]), @r###"{"id":<id>,"code":"st-pr","name":"São Tomé e Príncipe"}"###);

    app.teardown().await;
}

/// `GET /api/lookups/{type}`' 200 body, byte for byte — the bytes §5 actually caches.
///
/// Three rows and not one, because one row shows neither the separator between elements nor the
/// order the endpoint imposes. They are **seeded `gb`, `br`, `st` and come back `br`, `st`, `gb`**:
/// that is §5's `(name, lookup_id)` ordering — Brasil, São Tomé, United Kingdom — and not insertion
/// order, and the three names begin with distinct ASCII letters so the ordering is the same under
/// any database collation. A snapshot that depended on `datcollate` would be a snapshot of this
/// machine.
///
/// The empty case is pinned elsewhere and deliberately not repeated here:
/// `an_empty_category_is_an_empty_array_and_its_first_entry_is_visible_on_the_next_read` asserts
/// the body is `[]` byte for byte, and asserts it is those same bytes that reached Redis.
#[tokio::test]
async fn the_category_reads_success_body_is_the_pinned_wire_shape() {
    let app = TestApp::new().await;
    let category = unique_category();
    let kingdom = app.seed_lookup(&category, "gb", "United Kingdom").await;
    let brasil = app.seed_lookup(&category, "br", "Brasil").await;
    let principe = app
        .seed_lookup(&category, "st", "São Tomé e Príncipe")
        .await;

    let listed = app.get(&format!("/api/lookups/{category}")).await;

    assert_eq!(
        listed.status,
        StatusCode::OK,
        "the snapshot below must be of a success body: {}",
        listed.text()
    );
    assert_eq!(
        listed.json()[0]["id"],
        json!(brasil.lookup_id),
        "the first element must be the row the ordering puts first — the redaction below can no \
         longer say which row is which, so this line does"
    );
    insta::assert_snapshot!(
        redact_ids(
            &listed.text(),
            &[brasil.lookup_id, principe.lookup_id, kingdom.lookup_id],
        ),
        @r###"[{"id":<id>,"code":"br","name":"Brasil"},{"id":<id>,"code":"st","name":"São Tomé e Príncipe"},{"id":<id>,"code":"gb","name":"United Kingdom"}]"###
    );

    app.teardown().await;
}
