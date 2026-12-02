//! The authentication slice end to end, against the assembled router and a real database
//! (spec 2026-07-24-user-authentication, §Acceptance criteria).
//!
//! Every test here drives `startup::build`'s router through `oneshot` — the real guard, the
//! real DTO validation, the real services, the real Argon2 and JWT — over a real Postgres
//! and a real Redis. Nothing is mocked. That is the point: the unit tiers already prove
//! each piece in isolation, and what only this tier can show is that they compose (the
//! registration race resolving at the index, a refresh rotation surviving a concurrent
//! replay, the unknown-email path costing the same as a wrong password).
//!
//! ## Isolation is by schema, not by transaction
//!
//! testing.md asks for a rolled-back transaction, and the rest of `tests/` obeys. This
//! file cannot, for three independent reasons:
//!
//! 1. `AppState.db` is a [`RepositoryFactory`], which owns a pooled `DatabaseConnection`
//!    and cannot be built over a `DatabaseTransaction` (`src/infrastructure/persistence/repositories/repository.rs`). A
//!    factory-built repository would not see a test transaction's schema, and its writes
//!    would escape the rollback — the same wall `tests/user_repository.rs` documents.
//! 2. The registration-race criterion needs two genuinely concurrent requests, which
//!    cannot share one transaction.
//! 3. `AuthService::refresh` opens its own transaction (D17). An inner `BEGIN` on a
//!    connection already inside one is a Postgres no-op, and the inner `COMMIT` would
//!    commit the outer transaction — so the rollback would not happen anyway.
//!
//! So each test gets a **private Postgres schema** instead: a connection whose
//! `search_path` is set to a unique name ([`ConnectOptions::set_schema_search_path`]),
//! `CREATE SCHEMA`, the real [`Migrator`] applied inside it, and `DROP SCHEMA … CASCADE`
//! at the end. The isolation guarantee is the same — no test sees another's rows — and
//! nothing lands in `public`, which `tests/migrations.rs` requires to stay unmigrated.
//! A panicking test skips its own teardown, so [`TestApp::new`] also sweeps any
//! same-prefix schema older than [`STALE_SCHEMA_SECS`]: a crashed run self-heals on the
//! next one rather than leaving debris to accumulate.
//!
//! ## Two other harness details that are load-bearing
//!
//! - **`ConnectInfo` is inserted by hand.** The server path installs it with
//!   `into_make_service_with_connect_info` (`main.rs`), which `oneshot` does not run.
//!   Same extension, same extractor — see `tests/rate_limit.rs`.
//! - **The rate limit is real but effectively disabled.** `tests/rate_limit.rs` owns the
//!   429 criterion; here the budgets are set far above anything this file sends so the
//!   limiter can never be what refuses a request a test expects to land.
//!
//! [`ConnectOptions::set_schema_search_path`]: sea_orm::ConnectOptions::set_schema_search_path
//! [`RepositoryFactory`]: rust_backend::infrastructure::persistence::RepositoryFactory

mod common;

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration as StdDuration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use axum::routing::get;
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt;
use rust_backend::core::entities::{refresh_token, user};
use rust_backend::core::enums::UserRole;
use rust_backend::core::settings::config::Settings;
use rust_backend::core::settings::error::AppError;
use rust_backend::core::settings::session::SessionContext;
use rust_backend::infrastructure::persistence::Q;
use rust_backend::migrations::Migrator;
use rust_backend::web::extensions::{jwt, refresh_token as refresh};
use rust_backend::web::middlewares::current_user::CurrentUser;
use rust_backend::web::startup::{self, AppState};
use sea_orm::ActiveValue::Set;
use sea_orm::{
    ColumnTrait, ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection,
    IntoActiveModel, Statement,
};
use sea_orm_migration::MigratorTrait;
use serde_json::{Value, json};
use tower::ServiceExt;
use tracing::Level;

// === Harness ===================================================================

/// The name every per-test schema starts with. Also the sweep's `LIKE` pattern, so it
/// must not collide with anything a human would create in the dev database.
const SCHEMA_PREFIX: &str = "test_auth_";

/// How old a leftover schema must be before the sweep drops it. Comfortably longer than a
/// whole `cargo test` run, so a *concurrently running* suite's live schemas are never
/// taken out from under it, and short enough that the next run cleans up after a crashed
/// one.
const STALE_SCHEMA_SECS: u64 = 600;

/// The password every fixture account is registered with. Long enough to clear the DTO's
/// 8-character floor and distinctive enough that a leak test scanning for it cannot match
/// something incidental.
const FIXTURE_PASSWORD: &str = "correct-horse-battery-staple";

/// Distinguishes concurrently-running tests within one process.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// The process-wide log buffer, installed as the global `tracing` subscriber the first
/// time a [`TestApp`] is built.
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

/// An email nobody else will use. The schema already isolates the `users` row; this also
/// keeps the shared Redis rate-limit counter behind `rl:acct:{email}` this call's alone.
fn unique_email(label: &str) -> String {
    format!("auth-{label}-{}@example.com", nonce())
}

/// The same address as a person might actually type it: the domain shouted, the local part
/// left alone, and the whole thing padded with the whitespace a paste or an autofill leaves
/// behind.
///
/// It is the *same* address, and that is the property the tests using it pin (D27). The DTO
/// layer canonicalises `email` as it deserializes — trimmed, lowercased — so nothing below
/// the wire ever sees this spelling: not the row registration writes, not the needle
/// `Column::Email.eq(...)` carries, not the key the per-account rate limiter counts against.
/// The database says the same thing independently, `ux_users_email_active` being keyed on
/// `lower("email")`.
fn as_typed(email: &str) -> String {
    let (local, domain) = email
        .split_once('@')
        .expect("a fixture address has a domain part");

    format!("  {local}@{}  ", domain.to_uppercase())
}

/// A peer address nobody else will use, so the `rl:src:{endpoint}:{ip}` counter behind it
/// is this test's alone. Drawn from the IPv6 documentation prefix (RFC 3849).
///
/// The nonce is in the network half, `2001:db8:{x}:{y}::1`, because a per-source limit counts
/// an IPv6 client by its /64 (D101): with the nonce below the /64 every address this returned
/// would be the one key `2001:db8::`.
fn unique_source() -> SocketAddr {
    let n = nonce();
    let ip: IpAddr = format!("2001:db8:{:x}:{:x}::1", (n >> 16) & 0xffff, n & 0xffff)
        .parse()
        .expect("a valid documentation address");

    SocketAddr::new(ip, 54_321)
}

/// A schema name carrying its own creation time, so the sweep can tell a live one from
/// debris without any shared state between processes.
fn unique_schema() -> String {
    format!(
        "{SCHEMA_PREFIX}{}_{}_{}",
        epoch_secs(),
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// The global log subscriber, installed exactly once per process.
///
/// It must be *global*: `tracing` caches per-callsite interest against the global
/// dispatcher, so a callsite first reached with no subscriber installed caches "never
/// enabled" for the process. `OnceLock::get_or_init` gives the exactly-once guarantee, and
/// every test calls it through [`TestApp::new`] before it drives a request — so no callsite
/// is ever reached first without it.
///
/// DEBUG rather than INFO: the non-leakage criterion is about *any* log line, and DEBUG is
/// the lowest level application code here emits (`AppError`'s 4xx branch). SQL statement
/// logging stays off, matching `persistence::context::pool`'s `sqlx_logging(settings.statement_logging)`.
fn log_capture() -> &'static common::LogCapture {
    LOGS.get_or_init(|| {
        let capture = common::LogCapture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(capture.clone())
            .with_max_level(Level::DEBUG)
            .with_ansi(false)
            .finish();
        tracing::subscriber::set_global_default(subscriber)
            .expect("no subscriber has been installed in this binary yet");
        capture
    })
}

/// Settings for this binary: the shared inert defaults, with the rate limit lifted out of
/// the way and the KDF cost chosen deliberately.
fn auth_settings() -> Settings {
    let mut settings = common::mock_settings();

    // `tests/rate_limit.rs` owns the 429 criterion. Here the limiter must never be what
    // refuses a request a test expects to land, so both budgets sit far above anything
    // this file sends and the window is short enough that leftovers age out in a minute.
    settings.auth.rate_per_account_max_attempts = 10_000;
    settings.auth.rate_per_account_window_secs = 60;
    settings.auth.rate_per_source_max_attempts = 10_000;
    settings.auth.rate_per_source_window_secs = 60;

    // The escalating backoff is lifted out of reach by the same amount and for the same
    // reason (spec 2026-07-26-escalating-auth-backoff). It is a *second* way for the limiter
    // to refuse, and it counts deliberate **failures** rather than attempts — which is
    // exactly what this file produces in quantity:
    // [`an_unknown_email_and_a_wrong_password_take_indistinguishable_time`] fires sixteen
    // wrong passwords from one source and eight against one account to prove that an unknown
    // email costs the same as a wrong one. At the production thresholds of ten and five it
    // would be backed off partway through the series and measure a 429 rather than the two
    // 401 paths it exists to compare. Neither threshold is what this file is about;
    // `tests/rate_limit.rs` owns the escalation criterion as it owns the flat one.
    settings.auth.backoff_source_failure_threshold = 10_000;
    settings.auth.backoff_account_failure_threshold = 10_000;

    // Below the production cost, well above the floor. The timing-parity test needs one
    // Argon2 verification to dominate a local round trip — at the 8 KiB floor
    // `tests/rate_limit.rs` uses it would not, and the test would be measuring Postgres.
    settings.auth.argon2_memory_kib = 8_192;
    settings.auth.argon2_iterations = 2;

    settings
}

/// Drops any same-prefix schema older than [`STALE_SCHEMA_SECS`] — best effort.
///
/// This is the self-heal for a panicking test, which never reaches its own
/// [`TestApp::teardown`]. Every failure is swallowed: two concurrent tests may pick the
/// same victim, and losing that race is not a test failure. The `\_` escapes are real —
/// `_` is a single-character wildcard in `LIKE`, so the unescaped pattern would match
/// names that merely resemble the prefix.
async fn drop_stale_schemas(conn: &DatabaseConnection) {
    let listing = Statement::from_string(
        DatabaseBackend::Postgres,
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_auth\_%'",
    );
    let Ok(rows) = conn.query_all_raw(listing).await else {
        return;
    };

    let now = epoch_secs();
    for row in rows {
        let Ok(name) = row.try_get::<String>("", "nspname") else {
            continue;
        };
        // Defence in depth on an identifier that came back from the database rather than
        // from `unique_schema`: a name carrying a quote could not be interpolated safely.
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

/// One test's world: a private schema, the real router over it, and the state behind that
/// router so a test can read rows back and mint tokens.
struct TestApp {
    state: AppState,
    router: Router,
    conn: DatabaseConnection,
    schema: String,
    source: SocketAddr,
    logs: &'static common::LogCapture,
}

impl TestApp {
    /// A migrated private schema and the assembled router over it.
    ///
    /// One connection serves as both the admin connection and the application pool: `SET
    /// search_path` to a schema that does not exist yet is legal in Postgres, so the pool
    /// can be opened before the `CREATE SCHEMA` that its own connection then runs.
    async fn new() -> Self {
        Self::with_settings(auth_settings()).await
    }

    /// The same world over settings the caller has adjusted further.
    ///
    /// Only the escalating-backoff tests at the bottom of this file need it: they are the
    /// one group here that wants the limiter to refuse something, and everything above
    /// needs [`auth_settings`] exactly as it stands.
    async fn with_settings(settings: Settings) -> Self {
        let logs = log_capture();
        let schema = unique_schema();

        let mut options = ConnectOptions::new(common::test_database_url());
        options
            .set_schema_search_path(schema.clone())
            // More than one, because the concurrency tests need two requests in flight.
            .max_connections(8)
            .min_connections(1)
            // Matches `persistence::context::pool`, which sets it from `statement_logging` (false in the
            // committed tomls). Also keeps the non-leakage scan honest: SQL text in the
            // log would be production behaviour only if an operator turned it on.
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

        let state = common::app_state(settings, conn.clone(), common::test_cache().await).await;
        let router = startup::build(state.clone()).expect("router builds");

        Self {
            state,
            router,
            conn,
            schema,
            source: unique_source(),
            logs,
        }
    }

    /// A second app over this one's store, assembled from `settings`: a restart with changed
    /// configuration, as far as one process can stage one.
    ///
    /// Settings are read once at boot and never reloaded, so from the application's side a
    /// restart is exactly this: a new [`AppState`], with every service built from the new
    /// settings, and a new router, over the database and cache the old process used. The pool,
    /// the schema and the peer address are carried over from `self`. Nothing in the state
    /// remembers a token between requests, so a shared pool changes nothing a test here can
    /// observe. Because the schema is shared, tear down exactly one of the pair.
    async fn restarted_with(&self, settings: Settings) -> Self {
        let state =
            common::app_state(settings, self.conn.clone(), common::test_cache().await).await;
        let router = startup::build(state.clone()).expect("router builds");

        Self {
            state,
            router,
            conn: self.conn.clone(),
            schema: self.schema.clone(),
            source: self.source,
            logs: self.logs,
        }
    }

    /// Drops this test's schema and everything in it. Best effort: a panicking test never
    /// gets here, which is what [`drop_stale_schemas`] exists for.
    async fn teardown(self) {
        let _ = self
            .conn
            .execute_unprepared(&format!("DROP SCHEMA \"{}\" CASCADE", self.schema))
            .await;
    }

    /// One request through the whole router, from this test's peer address.
    async fn send(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<String>,
    ) -> (StatusCode, String) {
        call(&self.router, method, path, token, body, self.source).await
    }

    /// `POST /api/auth/register`.
    async fn register_raw(&self, email: &str, password: &str, name: &str) -> (StatusCode, String) {
        let body = json!({"email": email, "password": password, "fullName": name}).to_string();
        self.send("POST", "/api/auth/register", None, Some(body))
            .await
    }

    /// `POST /api/auth/login`.
    async fn login(&self, email: &str, password: &str) -> (StatusCode, String) {
        let body = json!({"email": email, "password": password}).to_string();
        self.send("POST", "/api/auth/login", None, Some(body)).await
    }

    /// `POST /api/auth/refresh`.
    async fn refresh(&self, token: &str) -> (StatusCode, String) {
        let body = json!({"refreshToken": token}).to_string();
        self.send("POST", "/api/auth/refresh", None, Some(body))
            .await
    }

    /// `POST /api/auth/logout`.
    async fn logout(&self, token: &str) -> (StatusCode, String) {
        let body = json!({"refreshToken": token}).to_string();
        self.send("POST", "/api/auth/logout", None, Some(body))
            .await
    }

    /// A registered account plus the pair its registration returned — the fixture almost
    /// every test starts from.
    async fn account(&self, label: &str) -> Account {
        let email = unique_email(label);
        let (status, body) = self
            .register_raw(&email, FIXTURE_PASSWORD, "A Person")
            .await;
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
            access_token: text(&pair, "accessToken"),
            refresh_token: text(&pair, "refreshToken"),
        }
    }

    /// The live account with this email, through the repository — so D16's soft-delete
    /// filter applies and a deleted account reads as `None` (CLAUDE rule 5).
    async fn user(&self, email: &str) -> Option<user::Model> {
        self.state
            .db
            .repository::<user::Entity>(&SessionContext::anonymous())
            .get_single(Q::<user::Entity>::new().filter(user::Column::Email.eq(email)))
            .await
            .expect("the account lookup succeeds")
    }

    /// The account with this email whether or not it is soft-deleted.
    async fn user_including_deleted(&self, email: &str) -> Option<user::Model> {
        self.state
            .db
            .repository::<user::Entity>(&SessionContext::anonymous())
            .get_single(
                Q::<user::Entity>::new()
                    .filter(user::Column::Email.eq(email))
                    .include_deleted(),
            )
            .await
            .expect("the account lookup succeeds")
    }

    /// Soft-deletes an account through the repository — `hard = false`, so the row stays
    /// and only `is_deleted` / `deleted_on` change.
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

    /// Raises an account to [`UserRole::Admin`] out of band.
    ///
    /// There is no in-band way to do it: registration always writes `UserRole::User`
    /// (`src/services/general/auth.rs`), and **no endpoint on any path changes a role** — the
    /// profile update drops a `role` field on the floor, which
    /// [`a_profile_update_carrying_a_role_field_is_rejected`] exists to guarantee. The one
    /// production way to promote an account is the `grant-admin` subcommand, which requires
    /// shell access to the host and is therefore never reachable over the network
    /// (reference-data-crud technical-spec §21; `tests/grant_admin.rs` owns it). So a test
    /// that needs an account which genuinely *is* an admin, rather than one merely holding a
    /// token that claims to be, writes the row itself — the same repository write that
    /// subcommand makes, without a process boundary in the middle.
    ///
    /// Through the repository, not raw SQL, so the update audit is stamped on the real
    /// production path and D16 still applies to the read behind it (CLAUDE rules 5 and 6).
    /// The session is anonymous, as in [`soft_delete`](Self::soft_delete): with no admin
    /// endpoint there is no acting operator to name.
    async fn promote_to_admin(&self, user_id: i64) {
        let row = user::ActiveModel {
            user_id: Set(user_id),
            user_type: Set(UserRole::Admin),
            ..Default::default()
        };

        self.state
            .db
            .repository::<user::Entity>(&SessionContext::anonymous())
            .update(row)
            .await
            .expect("the promotion to admin succeeds");
    }

    /// Moves an account's session version on by one, out of band, through the repository's
    /// one increment: the move that retires every token issued before it (D108, D109).
    async fn bump_session_version(&self, user_id: i64) {
        let bumped = self
            .state
            .db
            .repository::<user::Entity>(&SessionContext::anonymous())
            .bump_session_version(user_id)
            .await
            .expect("the session-version bump succeeds");

        assert_eq!(bumped, 1, "the bump moves exactly the one account");
    }

    /// The stored row behind a refresh-token plaintext, looked up by its SHA-256 exactly
    /// as the refresh path does.
    async fn refresh_row(&self, plaintext: &str) -> Option<refresh_token::Model> {
        self.state
            .db
            .repository::<refresh_token::Entity>(&SessionContext::anonymous())
            .get_single(
                Q::<refresh_token::Entity>::new()
                    .filter(refresh_token::Column::TokenHash.eq(refresh::hash(plaintext))),
            )
            .await
            .expect("the refresh-token lookup succeeds")
    }

    /// Stores a refresh token for `user_id` with a chosen expiry — the only way to get an
    /// *already expired* one without waiting out a 30-day TTL.
    async fn store_refresh_token(&self, user_id: i64, plaintext: &str, expires_at: DateTime<Utc>) {
        let row = refresh_token::ActiveModel {
            token_hash: Set(refresh::hash(plaintext)),
            user_id: Set(user_id),
            expires_at: Set(expires_at),
            ..Default::default()
        };

        self.state
            .db
            .repository::<refresh_token::Entity>(&SessionContext::for_actor(user_id.to_string()))
            .add(row)
            .await
            .expect("the refresh-token row is written");
    }

    /// An access token signed with this app's real key, for a chosen role and lifetime, at
    /// session version 0: the version an account holds until something moves it on (D108).
    ///
    /// A negative `ttl` yields an already-expired token, which is how the expiry path is
    /// exercised without sleeping (`src/web/extensions/jwt.rs`).
    fn token(&self, user_id: i64, role: UserRole, ttl: Duration) -> String {
        let auth = &self.state.settings.auth;
        jwt::sign(
            user_id,
            role,
            0,
            auth.jwt_secret.as_bytes(),
            &auth.jwt_issuer,
            &auth.jwt_audience,
            ttl,
        )
        .expect("signing a test token succeeds")
    }

    /// The one surviving test-only guarded route (see [`always_forbidden`]), mounted through
    /// the real [`startup::guarded`] over this app's state.
    ///
    /// It held two routes until this slice. `/test/admin-only` retired with the arrival of
    /// real administrator routes (reference-data-crud technical-spec §15) and its assertions
    /// now run against [`ADMIN_ROUTE`] on the real router; `/test/never` stays for the reason
    /// [`always_forbidden`] gives.
    fn role_gate(&self) -> Router {
        let routes = Router::new().route("/test/never", get(always_forbidden));

        startup::guarded(routes, self.state.clone()).with_state(self.state.clone())
    }
}

/// A registered fixture account and the credentials its registration returned.
struct Account {
    user_id: i64,
    email: String,
    access_token: String,
    refresh_token: String,
}

/// One request through `router`, with `ConnectInfo` installed by hand.
async fn call(
    router: &Router,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<String>,
    source: SocketAddr,
) -> (StatusCode, String) {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let body = match body {
        Some(json) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(json)
        }
        None => Body::empty(),
    };

    let mut request = builder.body(body).expect("a valid request");
    request.extensions_mut().insert(ConnectInfo(source));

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

/// A guarded handler that refuses for a reason no production route has, so "every 403 looks
/// the same" is asserted between two genuinely different denials rather than one against
/// itself ([`every_403_carries_the_same_body`]).
///
/// Its sibling `admin_only` **retired with this slice** (reference-data-crud technical-spec
/// §15). That one stood in for a role check with no production caller; the caller arrived —
/// every route under `/api/admin/` — so the four assertions it carried moved onto
/// [`ADMIN_ROUTE`] above, where they additionally prove the layer composition and the real
/// mounting that a hand-built test router cannot.
///
/// This one could not go with it. After that slice production has **exactly one** source of
/// a 403 — the role check, at both of its enforcement points — so a uniformity test that
/// dropped `/test/never` would be comparing the role check's refusal against the role
/// check's refusal and asserting nothing.
///
/// **Retirement condition: a second production source of a 403 exists.** That is Phase 5's
/// per-resource ownership check — the "may this caller have *that row*" question that
/// `require_role` and `AdminActor` both document themselves as deliberately not answering.
/// On the day one lands, this handler and `/test/never` are deleted together and
/// [`every_403_carries_the_same_body`] compares an ownership refusal against a role refusal,
/// both from the real router. Not before, and not on sight: deleting it earlier does not
/// remove scaffolding, it removes the comparison.
///
/// Nothing it exercises is test-only either way: [`startup::guarded`] mounts the real
/// `require_authenticated`, the real [`CurrentUser`] extractor produces the identity, and
/// the real [`AppError::Forbidden`] renders the envelope.
async fn always_forbidden(_current: CurrentUser) -> Result<StatusCode, AppError> {
    Err(AppError::Forbidden)
}

/// A response body as JSON. Panics with the body when it is not JSON, so a surprise
/// (an HTML error page, an empty body) reads as itself rather than as a parse failure.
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

/// Replaces each named field with a fixed marker.
///
/// Snapshots pin the *shape* of a response — which fields exist, and nothing more; the
/// volatile values (ids, timestamps, tokens, and the run-unique email) are asserted
/// separately, by value, in the same test. A snapshot over unredacted values would fail on
/// every run for no reason, which is how a suite learns to accept diffs blind.
fn redact(mut value: Value, keys: &[&str]) -> Value {
    if let Some(object) = value.as_object_mut() {
        for key in keys {
            if let Some(field) = object.get_mut(*key) {
                // Angle brackets rather than insta's conventional `[key]`: the pre-commit
                // secret scanner treats `<…>` as placeholder syntax and a bracketed value as
                // a literal, so `"accessToken": "<accessToken>"` in a snapshot reads to it as
                // a committed token. Same redaction, no standing false positive.
                *field = Value::String(format!("<{key}>"));
            }
        }
    }
    value
}

/// A JSON object's shape: every key it carries, mapped to the JSON type of the value under it.
///
/// What a client written against one response relies on in the next: which fields exist and
/// what kind of value each holds. The values are left out, because a token pair's values differ
/// on every call by design.
fn shape(value: &Value) -> BTreeMap<String, &'static str> {
    value
        .as_object()
        .unwrap_or_else(|| panic!("expected a JSON object: {value}"))
        .iter()
        .map(|(key, field)| {
            let kind = match field {
                Value::Null => "null",
                Value::Bool(_) => "boolean",
                Value::Number(_) => "number",
                Value::String(_) => "string",
                Value::Array(_) => "array",
                Value::Object(_) => "object",
            };
            (key.clone(), kind)
        })
        .collect()
}

/// The middle sample of a series — robust to the one outlier a shared CI box produces.
fn median(mut samples: Vec<StdDuration>) -> StdDuration {
    samples.sort_unstable();
    samples[samples.len() / 2]
}

// === Registration ==============================================================

#[tokio::test]
async fn registering_with_a_fresh_email_returns_201_and_a_token_pair() {
    let app = TestApp::new().await;
    let email = unique_email("register-fresh");

    let (status, body) = app.register_raw(&email, FIXTURE_PASSWORD, "A Person").await;

    assert_eq!(status, StatusCode::CREATED, "{body}");
    let pair = parse(&body);
    assert!(!text(&pair, "accessToken").is_empty());
    assert!(!text(&pair, "refreshToken").is_empty());
    assert_eq!(pair["expiresIn"], json!(900));

    let row = app.user(&email).await.expect("the account was written");
    assert_eq!(row.email, email);
    assert_eq!(row.full_name, "A Person");
    assert_eq!(
        row.user_type,
        UserRole::User,
        "a new account is never Admin"
    );
    assert!(
        row.password_hash.starts_with("$argon2id$"),
        "the stored credential must be an Argon2id PHC string, not the password"
    );
    assert_eq!(
        row.created_by, "",
        "self-registration has no prior actor (technical-spec §9)"
    );

    // The wire shape of the pair. `expiresIn` stays unredacted: it is configuration, not a
    // volatile value, and pinning it is the point.
    insta::assert_json_snapshot!(redact(pair, &["accessToken", "refreshToken"]), @r###"
    {
      "accessToken": "<accessToken>",
      "expiresIn": 900,
      "refreshToken": "<refreshToken>"
    }
    "###);

    app.teardown().await;
}

#[tokio::test]
async fn a_registration_stores_the_canonical_address_and_either_casing_signs_in() {
    // D27 end to end. The stored value is asserted rather than the status, deliberately: a
    // test that stopped at the 201 would pass just as happily against a row that kept the
    // shouted spelling, which is precisely the state the DTO's `canonical_email` exists to
    // make impossible. And storing canonically is only half the property — the other half
    // is that the sign-in lookup, a plain `Column::Email.eq(...)` with no `lower()` on
    // either side, still finds that row whichever casing the same person types next.
    let app = TestApp::new().await;
    let canonical = unique_email("register-canonical");
    let submitted = as_typed(&canonical);

    let (status, body) = app
        .register_raw(&submitted, FIXTURE_PASSWORD, "A Person")
        .await;

    assert_eq!(status, StatusCode::CREATED, "{body}");
    let row = app
        .user(&canonical)
        .await
        .expect("the account is readable under the canonical address");
    assert_eq!(
        row.email, canonical,
        "the row must hold the canonical address, not the spelling that was submitted"
    );

    let (as_registered, as_registered_body) = app.login(&submitted, FIXTURE_PASSWORD).await;
    let (as_canonical, as_canonical_body) = app.login(&canonical, FIXTURE_PASSWORD).await;

    assert_eq!(
        as_registered,
        StatusCode::OK,
        "the spelling the account was registered under must sign in: {as_registered_body}"
    );
    assert_eq!(
        as_canonical,
        StatusCode::OK,
        "and so must its canonical form — one address, one account: {as_canonical_body}"
    );

    app.teardown().await;
}

#[tokio::test]
async fn registering_an_email_that_already_exists_returns_409_email_exists() {
    let app = TestApp::new().await;
    let account = app.account("register-duplicate").await;

    let (status, body) = app
        .register_raw(&account.email, FIXTURE_PASSWORD, "Someone Else")
        .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body,
        r#"{"error":{"code":"EMAIL_EXISTS","message":"email already registered"}}"#
    );
    // The constraint name is the one thing the backstop must not leak (technical-spec §15).
    assert!(
        !body.contains("ux_users_email_active") && !body.contains("duplicate key"),
        "the conflict must not surface the index that detected it: {body}"
    );

    app.teardown().await;
}

#[tokio::test]
async fn registering_an_email_that_differs_only_in_case_returns_409_email_exists() {
    // The duplicate above, spelled differently — and it has to be the same 409, or "one
    // address" would be a claim the API makes about casing it happens to have seen before
    // (D27). Two mechanisms agree on refusing it: the DTO folds the second submission onto
    // the first, and `ux_users_email_active`, re-keyed on `lower("email")`, would reject it
    // even from a writer that never crossed the DTO boundary. The row count is what
    // distinguishes "refused" from "refused *and* nothing was written" — a second account
    // beside the first is the failure this endpoint is guarding, not the status code.
    let app = TestApp::new().await;
    let account = app.account("register-case-duplicate").await;
    let submitted = as_typed(&account.email);

    let (status, body) = app
        .register_raw(&submitted, FIXTURE_PASSWORD, "Someone Else")
        .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body,
        r#"{"error":{"code":"EMAIL_EXISTS","message":"email already registered"}}"#
    );
    // Same bar as the same-spelling duplicate above: whichever mechanism caught it, the
    // index that names the rule stays out of the response (technical-spec §15).
    assert!(
        !body.contains("ux_users_email_active") && !body.contains("duplicate key"),
        "the conflict must not surface the index that detected it: {body}"
    );

    // Counted across *both* spellings, and with `.include_deleted()`, so a second row
    // written under the shouted address — the exact defect this guards — is caught rather
    // than filtered out of the count that was meant to find it.
    let count = app
        .state
        .db
        .repository::<user::Entity>(&SessionContext::anonymous())
        .count(
            Q::<user::Entity>::new()
                .filter(
                    user::Column::Email.is_in([account.email.clone(), submitted.trim().to_owned()]),
                )
                .include_deleted(),
        )
        .await
        .expect("counting accounts succeeds");
    assert_eq!(count, 1, "one address is one row, however it was spelled");

    app.teardown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_concurrent_registrations_of_one_email_yield_one_201_and_one_409() {
    // The criterion behind "no TOCTOU pre-check": both requests believe the email is free,
    // both reach the INSERT, and the partial unique index decides. Never two accounts,
    // never a 500.
    let app = TestApp::new().await;
    let email = unique_email("register-race");

    let (first, second) = tokio::join!(
        app.register_raw(&email, FIXTURE_PASSWORD, "First"),
        app.register_raw(&email, FIXTURE_PASSWORD, "Second"),
    );

    let mut statuses = [first.0, second.0];
    statuses.sort_by_key(StatusCode::as_u16);
    assert_eq!(
        statuses,
        [StatusCode::CREATED, StatusCode::CONFLICT],
        "exactly one registration wins; got {first:?} and {second:?}"
    );

    let count = app
        .state
        .db
        .repository::<user::Entity>(&SessionContext::anonymous())
        .count(
            Q::<user::Entity>::new()
                .filter(user::Column::Email.eq(email.as_str()))
                .include_deleted(),
        )
        .await
        .expect("counting accounts succeeds");
    assert_eq!(count, 1, "the race must leave exactly one row behind");

    app.teardown().await;
}

#[tokio::test]
async fn registering_with_a_malformed_email_returns_422_and_writes_no_row() {
    let app = TestApp::new().await;

    let (status, body) = app
        .register_raw("not-an-email", FIXTURE_PASSWORD, "A Person")
        .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body,
        r#"{"error":{"code":"VALIDATION","message":"validation failed"}}"#
    );
    assert!(
        app.user_including_deleted("not-an-email").await.is_none(),
        "a rejected registration must write nothing"
    );

    app.teardown().await;
}

#[tokio::test]
async fn registering_with_a_short_password_returns_422_and_writes_no_row() {
    let app = TestApp::new().await;
    let email = unique_email("register-short-password");

    let (status, body) = app.register_raw(&email, "1234567", "A Person").await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        app.user_including_deleted(&email).await.is_none(),
        "a rejected registration must write nothing"
    );

    app.teardown().await;
}

#[tokio::test]
async fn registering_with_an_over_long_full_name_returns_422_and_writes_no_row() {
    let app = TestApp::new().await;
    let email = unique_email("register-long-name");

    let (status, body) = app
        .register_raw(&email, FIXTURE_PASSWORD, &"n".repeat(201))
        .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        app.user_including_deleted(&email).await.is_none(),
        "a rejected registration must write nothing"
    );

    app.teardown().await;
}

// === Sign-in ===================================================================

#[tokio::test]
async fn signing_in_with_correct_credentials_returns_a_pair_and_stamps_last_login() {
    let app = TestApp::new().await;
    let account = app.account("login-success").await;
    let before = app
        .user(&account.email)
        .await
        .expect("the account exists")
        .last_login;

    let (status, body) = app.login(&account.email, FIXTURE_PASSWORD).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        before, None,
        "a freshly registered account has never signed in"
    );
    let pair = parse(&body);
    assert!(!text(&pair, "accessToken").is_empty());
    assert_ne!(
        text(&pair, "refreshToken"),
        account.refresh_token,
        "each sign-in issues a fresh refresh token"
    );
    assert!(
        app.user(&account.email)
            .await
            .expect("the account exists")
            .last_login
            .is_some(),
        "a successful sign-in stamps last_login"
    );

    insta::assert_json_snapshot!(redact(pair, &["accessToken", "refreshToken"]), @r###"
    {
      "accessToken": "<accessToken>",
      "expiresIn": 900,
      "refreshToken": "<refreshToken>"
    }
    "###);

    app.teardown().await;
}

#[tokio::test]
async fn signing_in_with_a_wrong_password_returns_401_invalid_credentials() {
    let app = TestApp::new().await;
    let account = app.account("login-wrong-password").await;

    let (status, body) = app.login(&account.email, "not-the-password").await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // The most common error in the slice, pinned whole: an opaque code and a message that
    // says nothing about which half of the credential was wrong (security §4).
    insta::assert_json_snapshot!(parse(&body), @r###"
    {
      "error": {
        "code": "INVALID_CREDENTIALS",
        "message": "invalid credentials"
      }
    }
    "###);

    app.teardown().await;
}

#[tokio::test]
async fn an_unknown_email_returns_a_byte_identical_body_to_a_wrong_password() {
    // The account-enumeration criterion. Anything that differs — a code, a message, a
    // header, a length — tells an attacker which emails are registered.
    let app = TestApp::new().await;
    let account = app.account("login-enumeration").await;

    let (wrong_status, wrong_body) = app.login(&account.email, "not-the-password").await;
    let (unknown_status, unknown_body) = app
        .login(
            &unique_email("login-enumeration-absent"),
            "not-the-password",
        )
        .await;

    assert_eq!(wrong_status, unknown_status);
    assert_eq!(
        wrong_body, unknown_body,
        "an unknown email must be indistinguishable from a wrong password"
    );
    assert_eq!(
        wrong_body,
        r#"{"error":{"code":"INVALID_CREDENTIALS","message":"invalid credentials"}}"#
    );

    app.teardown().await;
}

#[tokio::test]
async fn an_unknown_email_and_a_wrong_password_take_indistinguishable_time() {
    // The other half of the enumeration criterion: a byte-identical body still leaks if the
    // unknown-email path skips the KDF and answers in a fraction of the time. The
    // load-bearing direction is the *lower* bound — an unknown email must not be faster —
    // and the upper bound is a sanity net.
    //
    // Medians of interleaved samples, not means of batches: interleaving makes a machine
    // that gets busy mid-run slow both series equally, and the median absorbs the single
    // outlier a shared CI box produces. The tolerance is deliberately loose (a factor of
    // two) because the property under test is "same order of work", not "same nanoseconds":
    // one Argon2 verification at 8 MiB dominates a local round trip by an order of
    // magnitude, so a path that skipped it would come in far outside this band.
    const SAMPLES: usize = 7;
    const FLOOR: StdDuration = StdDuration::from_millis(1);

    let app = TestApp::new().await;
    let account = app.account("login-timing").await;

    // Warm the pool and the blocking thread so the first sample is not paying setup.
    let _ = app.login(&account.email, "not-the-password").await;
    let _ = app.login(&unique_email("login-timing-warm"), "x").await;

    let mut wrong_password = Vec::with_capacity(SAMPLES);
    let mut unknown_email = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let started = Instant::now();
        let (status, _) = app.login(&account.email, "not-the-password").await;
        wrong_password.push(started.elapsed());
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let started = Instant::now();
        let (status, _) = app
            .login(&unique_email("login-timing"), "not-the-password")
            .await;
        unknown_email.push(started.elapsed());
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    let known = median(wrong_password);
    let absent = median(unknown_email);
    let ratio = absent.as_secs_f64() / known.as_secs_f64();

    assert!(
        known > FLOOR && absent > FLOOR,
        "both paths must actually run a verification; got {known:?} known / {absent:?} absent"
    );
    assert!(
        (0.5..=2.0).contains(&ratio),
        "the unknown-email path must cost the same as a wrong password: \
         {absent:?} against {known:?} (ratio {ratio:.2})"
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_soft_deleted_account_cannot_sign_in() {
    // D16 does this for free: `AuthService::login` writes no `is_deleted` predicate
    // (CLAUDE rule 5), the repository's default read drops the row, and the account
    // collapses onto the same unknown-email answer.
    let app = TestApp::new().await;
    let account = app.account("login-soft-deleted").await;

    app.soft_delete(account.user_id).await;
    let (status, body) = app.login(&account.email, FIXTURE_PASSWORD).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        body,
        r#"{"error":{"code":"INVALID_CREDENTIALS","message":"invalid credentials"}}"#
    );
    assert!(
        app.user_including_deleted(&account.email)
            .await
            .is_some_and(|row| row.is_deleted),
        "the row must still be there and flagged — a soft delete, not a purge"
    );

    app.teardown().await;
}

// === Profile ===================================================================

#[tokio::test]
async fn a_valid_access_token_returns_the_callers_own_profile() {
    let app = TestApp::new().await;
    let account = app.account("profile-read").await;

    let (status, body) = app
        .send("GET", "/api/users/me", Some(&account.access_token), None)
        .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let profile = parse(&body);
    assert_eq!(profile["id"], json!(account.user_id));
    assert_eq!(text(&profile, "email"), account.email);
    assert_eq!(text(&profile, "fullName"), "A Person");
    assert_eq!(text(&profile, "role"), "user");
    assert!(
        !body.contains("passwordHash") && !body.contains("password"),
        "the profile must not carry the credential: {body}"
    );

    insta::assert_json_snapshot!(redact(profile, &["id", "email", "createdOn"]), @r###"
    {
      "createdOn": "<createdOn>",
      "email": "<email>",
      "fullName": "A Person",
      "id": "<id>",
      "role": "user"
    }
    "###);

    app.teardown().await;
}

#[tokio::test]
async fn updating_the_profile_changes_the_display_name_and_records_the_author() {
    let app = TestApp::new().await;
    let account = app.account("profile-update").await;

    let (status, body) = app
        .send(
            "PUT",
            "/api/users/me",
            Some(&account.access_token),
            Some(json!({"fullName": "Renamed Person"}).to_string()),
        )
        .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let profile = parse(&body);
    assert_eq!(text(&profile, "fullName"), "Renamed Person");

    let row = app.user(&account.email).await.expect("the account exists");
    assert_eq!(row.full_name, "Renamed Person");
    assert_eq!(
        row.updated_by,
        Some(account.user_id.to_string()),
        "the update must be stamped with the acting caller (technical-spec §9)"
    );
    assert!(
        row.updated_on.is_some(),
        "the update must be stamped with a time"
    );

    insta::assert_json_snapshot!(redact(profile, &["id", "email", "createdOn"]), @r###"
    {
      "createdOn": "<createdOn>",
      "email": "<email>",
      "fullName": "Renamed Person",
      "id": "<id>",
      "role": "user"
    }
    "###);

    app.teardown().await;
}

#[tokio::test]
async fn a_profile_update_carrying_a_role_field_is_rejected() {
    // Privilege escalation by request body. `deny_unknown_fields` rejects the whole
    // request at deserialization, so nothing — not even the name — is applied.
    let app = TestApp::new().await;
    let account = app.account("profile-role").await;

    let (status, body) = app
        .send(
            "PUT",
            "/api/users/me",
            Some(&account.access_token),
            Some(json!({"fullName": "Escalated", "role": "admin"}).to_string()),
        )
        .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body,
        r#"{"error":{"code":"VALIDATION","message":"validation failed"}}"#
    );

    let row = app.user(&account.email).await.expect("the account exists");
    assert_eq!(row.user_type, UserRole::User, "the role must be unchanged");
    assert_eq!(
        row.full_name, "A Person",
        "a rejected update applies nothing at all"
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_profile_update_carrying_an_email_field_is_rejected() {
    let app = TestApp::new().await;
    let account = app.account("profile-email").await;

    let (status, body) = app
        .send(
            "PUT",
            "/api/users/me",
            Some(&account.access_token),
            Some(json!({"fullName": "Renamed", "email": "taken-over@example.com"}).to_string()),
        )
        .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body,
        r#"{"error":{"code":"VALIDATION","message":"validation failed"}}"#
    );

    let row = app.user(&account.email).await.expect("the account exists");
    assert_eq!(row.email, account.email, "the email must be unchanged");
    assert_eq!(
        row.full_name, "A Person",
        "a rejected update applies nothing at all"
    );

    app.teardown().await;
}

// === Refresh ===================================================================

#[tokio::test]
async fn a_valid_refresh_token_returns_a_new_pair_and_spends_the_presented_one() {
    let app = TestApp::new().await;
    let account = app.account("refresh-rotate").await;

    let (status, body) = app.refresh(&account.refresh_token).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let pair = parse(&body);
    assert_ne!(
        text(&pair, "refreshToken"),
        account.refresh_token,
        "rotation must issue a different token"
    );
    assert!(
        app.refresh_row(&account.refresh_token)
            .await
            .expect("the presented row still exists")
            .consumed_at
            .is_some(),
        "the presented token must be marked spent"
    );
    assert!(
        app.refresh_row(&text(&pair, "refreshToken"))
            .await
            .expect("the replacement row was written")
            .consumed_at
            .is_none(),
        "the replacement must be live"
    );

    insta::assert_json_snapshot!(redact(pair, &["accessToken", "refreshToken"]), @r###"
    {
      "accessToken": "<accessToken>",
      "expiresIn": 900,
      "refreshToken": "<refreshToken>"
    }
    "###);

    app.teardown().await;
}

#[tokio::test]
async fn a_replayed_refresh_token_returns_401_invalid_refresh_token() {
    let app = TestApp::new().await;
    let account = app.account("refresh-replay").await;

    let (first, _) = app.refresh(&account.refresh_token).await;
    let (status, body) = app.refresh(&account.refresh_token).await;

    assert_eq!(first, StatusCode::OK);
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        body,
        r#"{"error":{"code":"INVALID_REFRESH_TOKEN","message":"invalid refresh token"}}"#
    );

    app.teardown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_concurrent_refreshes_of_one_token_yield_one_200_and_one_401() {
    // The atomicity criterion. `consume_if_live` is a single guarded UPDATE … RETURNING
    // inside the rotation transaction (D17), so of two simultaneous redemptions exactly one
    // can see the row live. A read-then-write would let both through and mint two families
    // of tokens from one stolen credential.
    let app = TestApp::new().await;
    let account = app.account("refresh-concurrent").await;

    let (first, second) = tokio::join!(
        app.refresh(&account.refresh_token),
        app.refresh(&account.refresh_token),
    );

    let mut statuses = [first.0, second.0];
    statuses.sort_by_key(StatusCode::as_u16);
    assert_eq!(
        statuses,
        [StatusCode::OK, StatusCode::UNAUTHORIZED],
        "exactly one redemption wins; got {first:?} and {second:?}"
    );

    app.teardown().await;
}

#[tokio::test]
async fn an_expired_refresh_token_returns_401_invalid_refresh_token() {
    let app = TestApp::new().await;
    let account = app.account("refresh-expired").await;
    let expired = refresh::generate().expect("draw a refresh token").plaintext;
    app.store_refresh_token(account.user_id, &expired, Utc::now() - Duration::hours(1))
        .await;

    let (status, body) = app.refresh(&expired).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        body,
        r#"{"error":{"code":"INVALID_REFRESH_TOKEN","message":"invalid refresh token"}}"#
    );
    assert!(
        app.refresh_row(&expired)
            .await
            .expect("the row still exists")
            .consumed_at
            .is_none(),
        "an expired token must not be marked spent — the guard rejected it, nothing consumed it"
    );

    app.teardown().await;
}

#[tokio::test]
async fn an_unknown_refresh_token_returns_401_invalid_refresh_token() {
    let app = TestApp::new().await;
    let _account = app.account("refresh-unknown").await;
    // A well-formed token that was simply never stored — the shape a forgery takes.
    let unknown = refresh::generate().expect("draw a refresh token").plaintext;

    let (status, body) = app.refresh(&unknown).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        body,
        r#"{"error":{"code":"INVALID_REFRESH_TOKEN","message":"invalid refresh token"}}"#
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_refresh_token_behind_its_accounts_session_version_is_refused() {
    // The row carries the version it was issued under and rotation compares it with the
    // account's (D109). The refusal rolls back, so the row is left unconsumed (§13.8).
    let app = TestApp::new().await;
    let account = app.account("refresh-stale-version").await;
    let unknown = refresh::generate().expect("draw a refresh token").plaintext;
    let (unknown_status, unknown_body) = app.refresh(&unknown).await;

    app.bump_session_version(account.user_id).await;
    let (status, body) = app.refresh(&account.refresh_token).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(status, unknown_status);
    assert_eq!(
        body, unknown_body,
        "a stale refresh token must be indistinguishable from an unknown one"
    );
    assert!(
        app.refresh_row(&account.refresh_token)
            .await
            .expect("the row still exists")
            .consumed_at
            .is_none(),
        "the refused rotation must roll back, leaving the row unconsumed"
    );

    app.teardown().await;
}

#[tokio::test]
async fn after_a_bump_a_fresh_sign_in_is_accepted_and_its_refresh_token_rotates() {
    // A sign-in stamps both tokens with the version of the row whose hash it verified, and a
    // rotation stamps the replacement with its own account read's (D109, §13.7). A refresh row
    // stamped with no version would carry the column's default, 0, and fail to rotate here.
    let app = TestApp::new().await;
    let account = app.account("refresh-after-bump").await;
    app.bump_session_version(account.user_id).await;

    let (signed_in, body) = app.login(&account.email, FIXTURE_PASSWORD).await;
    assert_eq!(signed_in, StatusCode::OK, "the sign-in succeeds: {body}");
    let pair = parse(&body);

    let access = text(&pair, "accessToken");
    let (me, body) = app.send("GET", "/api/users/me", Some(&access), None).await;
    assert_eq!(me, StatusCode::OK, "the sign-in's access token: {body}");

    let (rotated, body) = app.refresh(&text(&pair, "refreshToken")).await;
    assert_eq!(
        rotated,
        StatusCode::OK,
        "the sign-in's refresh token rotates: {body}"
    );

    let rotated_access = text(&parse(&body), "accessToken");
    let (me, body) = app
        .send("GET", "/api/users/me", Some(&rotated_access), None)
        .await;
    assert_eq!(me, StatusCode::OK, "the rotated access token: {body}");

    app.teardown().await;
}

// === Sign-out ==================================================================

#[tokio::test]
async fn signing_out_answers_204_and_the_refresh_token_is_then_refused() {
    let app = TestApp::new().await;
    let account = app.account("logout-live").await;

    let (status, body) = app.logout(&account.refresh_token).await;

    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert!(body.is_empty(), "a sign-out has no body at all: {body}");
    assert!(
        app.refresh_row(&account.refresh_token)
            .await
            .expect("the row still exists")
            .consumed_at
            .is_some(),
        "the signed-out token must be marked spent"
    );

    let (status, body) = app.refresh(&account.refresh_token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        body,
        r#"{"error":{"code":"INVALID_REFRESH_TOKEN","message":"invalid refresh token"}}"#
    );

    app.teardown().await;
}

#[tokio::test]
async fn signing_out_a_spent_unknown_or_expired_token_answers_the_same_204() {
    // One answer for every state of the token (D110): a 401 for a dead one would be a liveness
    // oracle with a second door, and nothing a client could act on.
    let app = TestApp::new().await;
    let account = app.account("logout-dead").await;

    let (rotated, body) = app.refresh(&account.refresh_token).await;
    assert_eq!(rotated, StatusCode::OK, "spent by rotating it: {body}");
    let unknown = refresh::generate().expect("draw a refresh token").plaintext;
    let expired = refresh::generate().expect("draw a refresh token").plaintext;
    app.store_refresh_token(account.user_id, &expired, Utc::now() - Duration::hours(1))
        .await;

    for (state, token) in [
        ("spent", &account.refresh_token),
        ("unknown", &unknown),
        ("expired", &expired),
    ] {
        let answer = app.logout(token).await;
        assert_eq!(
            answer,
            (StatusCode::NO_CONTENT, String::new()),
            "a {state} token gets the live token's answer"
        );
    }

    app.teardown().await;
}

#[tokio::test]
async fn the_access_token_outlives_its_signed_out_refresh_token() {
    // D62's instrument for a stated limit. Sign-out ends the refresh token only, and the
    // operation's description says the access token "is accepted until it expires". The day
    // sign-out ends access tokens this fails, and that description has to change with it.
    let app = TestApp::new().await;
    let account = app.account("logout-access").await;

    let (signed_out, body) = app.logout(&account.refresh_token).await;
    assert_eq!(signed_out, StatusCode::NO_CONTENT, "{body}");

    let (status, body) = app
        .send("GET", "/api/users/me", Some(&account.access_token), None)
        .await;
    assert_eq!(status, StatusCode::OK, "accepted until it expires: {body}");

    app.teardown().await;
}

#[tokio::test]
async fn signing_out_one_device_leaves_another_signed_in() {
    // One device, not the account: the version does not move and no other token is revoked.
    let app = TestApp::new().await;
    let account = app.account("logout-one-device").await;

    let (first, body) = app.login(&account.email, FIXTURE_PASSWORD).await;
    assert_eq!(first, StatusCode::OK, "the first device signs in: {body}");
    let first = parse(&body);
    let (second, body) = app.login(&account.email, FIXTURE_PASSWORD).await;
    assert_eq!(second, StatusCode::OK, "the second device signs in: {body}");
    let second = parse(&body);

    let (signed_out, body) = app.logout(&text(&first, "refreshToken")).await;
    assert_eq!(signed_out, StatusCode::NO_CONTENT, "{body}");

    let (rotated, body) = app.refresh(&text(&second, "refreshToken")).await;
    assert_eq!(
        rotated,
        StatusCode::OK,
        "the other device still rotates: {body}"
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_sign_out_without_a_token_is_422_and_needs_no_bearer() {
    let app = TestApp::new().await;
    let account = app.account("logout-no-bearer").await;

    let (missing, body) = app
        .send("POST", "/api/auth/logout", None, Some("{}".to_owned()))
        .await;
    assert_eq!(missing, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    let (blank, body) = app.logout("").await;
    assert_eq!(blank, StatusCode::UNPROCESSABLE_ENTITY);
    // The endpoint's most common error, pinned whole (testing.md:155). Its success is an
    // empty body, which the first test in this section asserts.
    insta::assert_json_snapshot!(parse(&body), @r###"
    {
      "error": {
        "code": "VALIDATION",
        "message": "validation failed"
      }
    }
    "###);

    // No `CurrentUser` is extracted, so a malformed `Authorization` header changes nothing.
    let live = json!({"refreshToken": account.refresh_token}).to_string();
    let (status, body) = app
        .send("POST", "/api/auth/logout", Some("junk"), Some(live))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert!(
        app.refresh_row(&account.refresh_token)
            .await
            .expect("the row still exists")
            .consumed_at
            .is_some(),
        "the junk bearer was ignored and the token consumed"
    );

    app.teardown().await;
}

// === Signing-key rotation ======================================================

/// The signing key the rotation test restarts onto: a second test-only HS256 key, different
/// from [`common::TEST_JWT_SECRET`]. A bare constant for the same reason that one is (the
/// pre-commit secret scanner).
const ROTATED_SIGNING_KEY: &str = "rotated-test-hs256-signing-key-fedcba9876543210";

// `validate_auth` refuses a key under 32 bytes at boot, but `common::app_state` builds the state
// without validating, so nothing at run time would stop a short key here. A key production could
// never start with would make this test about a configuration that cannot exist, so the floor is
// checked where it cannot be skipped: at compile time.
const _: () = assert!(ROTATED_SIGNING_KEY.len() >= 32);

#[tokio::test]
async fn a_signing_key_rotation_refuses_old_access_tokens_and_honours_old_refresh_tokens() {
    // Criterion 7 of spec 2026-09-23-deploy-runbook-and-cold-start-budget: the effect of
    // rotating `APP__AUTH__JWT_SECRET` (technical-spec §6). Settings are read once at boot, so
    // "change the key and restart" is, in one process, a second app state built from settings
    // that differ in the key alone, over the same schema and the same Redis
    // ([`TestApp::restarted_with`]).
    //
    // An access token is HS256 under one key, with no `kid`, so every token signed before the
    // rotation must fail verification after it. It must fail with the same opaque 401 as any
    // other bad token; a distinct refusal would tell a client which tokens used to be good. A
    // refresh token is stored as an unkeyed SHA-256 (`src/web/extensions/refresh_token.rs`), so the key
    // cannot reach it and the exchange must keep working. That is what keeps the cost of a
    // rotation at one refresh per client rather than a sign-in.
    //
    // Two pairs, for two jobs. The registration's pair is spent on app A to capture a refresh
    // response from before the rotation, which the one after it is compared against. The
    // login's pair is carried across the rotation, so the access token refused and the refresh
    // token honoured below were issued together.
    let before = TestApp::new().await;
    let account = before.account("key-rotation").await;
    let (login_status, login_body) = before.login(&account.email, FIXTURE_PASSWORD).await;
    assert_eq!(login_status, StatusCode::OK, "{login_body}");
    let issued = parse(&login_body);
    let old_access = text(&issued, "accessToken");
    let old_refresh = text(&issued, "refreshToken");
    let (pre_rotation_status, pre_rotation_body) = before.refresh(&account.refresh_token).await;
    let (accepted_status, accepted_body) = before
        .send("GET", "/api/users/me", Some(&old_access), None)
        .await;
    let mut rotated = auth_settings();
    rotated.auth.jwt_secret = ROTATED_SIGNING_KEY.to_owned();
    let after = before.restarted_with(rotated).await;

    let (garbage_status, garbage_body) = after
        .send("GET", "/api/users/me", Some("not.a.jwt"), None)
        .await;
    let (old_status, old_body) = after
        .send("GET", "/api/users/me", Some(&old_access), None)
        .await;
    let (refreshed_status, refreshed_body) = after.refresh(&old_refresh).await;

    assert_eq!(
        pre_rotation_status,
        StatusCode::OK,
        "the refresh before the rotation must succeed, or there is no shape to compare against: \
         {pre_rotation_body}"
    );
    assert_eq!(
        accepted_status,
        StatusCode::OK,
        "the old access token must work under the key that signed it, or its refusal below \
         proves nothing about the rotation: {accepted_body}"
    );
    assert_eq!(
        garbage_status,
        StatusCode::UNAUTHORIZED,
        "a garbage token is the baseline refusal: {garbage_body}"
    );
    assert_eq!(
        old_status, garbage_status,
        "an access token signed under the old key must be refused after the rotation: {old_body}"
    );
    assert_eq!(
        old_body, garbage_body,
        "and refused with the same bytes a garbage token gets: a distinct refusal would tell a \
         client its token used to be good (security §4)"
    );
    assert_eq!(
        refreshed_status,
        StatusCode::OK,
        "a refresh token issued before the rotation must still exchange: its stored form is an \
         unkeyed hash the key cannot reach: {refreshed_body}"
    );

    let refreshed = parse(&refreshed_body);
    let (profile_status, profile_body) = after
        .send(
            "GET",
            "/api/users/me",
            Some(&text(&refreshed, "accessToken")),
            None,
        )
        .await;

    assert_eq!(
        profile_status,
        StatusCode::OK,
        "the access token the exchange minted must be accepted under the new key: {profile_body}"
    );
    assert_eq!(
        parse(&profile_body)["id"],
        json!(account.user_id),
        "and it must identify the same account the rotated refresh token belonged to"
    );
    assert_eq!(
        shape(&refreshed),
        shape(&parse(&pre_rotation_body)),
        "the refresh response after a rotation must have the shape it had before (the same keys \
         and the same JSON types), so a client's refresh path needs nothing new"
    );

    before.teardown().await;
}

// === Authorization matrix ======================================================

#[tokio::test]
async fn an_absent_token_on_a_protected_route_returns_401_unauthenticated() {
    let app = TestApp::new().await;

    let (status, body) = app.send("GET", "/api/users/me", None, None).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        body,
        r#"{"error":{"code":"UNAUTHENTICATED","message":"unauthenticated"}}"#
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_malformed_token_returns_the_same_401_as_an_absent_one() {
    let app = TestApp::new().await;
    let (absent, absent_body) = app.send("GET", "/api/users/me", None, None).await;

    let (status, body) = app
        .send("GET", "/api/users/me", Some("not.a.jwt"), None)
        .await;

    assert_eq!(status, absent);
    assert_eq!(
        body, absent_body,
        "a forged token and a missing one must be indistinguishable (security §4)"
    );

    app.teardown().await;
}

#[tokio::test]
async fn an_expired_token_returns_401_unauthenticated() {
    // A negative TTL signs an already-expired token, so expiry is exercised without
    // sleeping out the 15-minute access lifetime (`src/web/extensions/jwt.rs`).
    let app = TestApp::new().await;
    let account = app.account("token-expired").await;
    let expired = app.token(account.user_id, UserRole::User, Duration::seconds(-60));

    let (status, body) = app.send("GET", "/api/users/me", Some(&expired), None).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        body,
        r#"{"error":{"code":"UNAUTHENTICATED","message":"unauthenticated"}}"#
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_still_valid_token_for_a_soft_deleted_account_is_refused() {
    // The guard's account load runs through the repository, so D16 drops the row and a
    // token that is cryptographically fine is still refused (CLAUDE rule 5, security §4).
    let app = TestApp::new().await;
    let account = app.account("token-soft-deleted").await;

    let (before, _) = app
        .send("GET", "/api/users/me", Some(&account.access_token), None)
        .await;
    app.soft_delete(account.user_id).await;
    let (status, body) = app
        .send("GET", "/api/users/me", Some(&account.access_token), None)
        .await;

    assert_eq!(before, StatusCode::OK, "the token worked before the delete");
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        body,
        r#"{"error":{"code":"UNAUTHENTICATED","message":"unauthenticated"}}"#
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_token_behind_its_accounts_session_version_is_refused_like_a_token_for_no_account() {
    // The guard compares the token's version with the account row it already loads, for
    // equality, and refuses a mismatch with the error a token for no account gets (D108).
    let app = TestApp::new().await;
    let account = app.account("token-stale-version").await;
    // An id no row in this freshly migrated schema can hold.
    let no_account = app.token(9_999_999, UserRole::User, Duration::minutes(15));
    let (absent, absent_body) = app
        .send("GET", "/api/users/me", Some(&no_account), None)
        .await;

    let (before, _) = app
        .send("GET", "/api/users/me", Some(&account.access_token), None)
        .await;
    app.bump_session_version(account.user_id).await;
    let (status, body) = app
        .send("GET", "/api/users/me", Some(&account.access_token), None)
        .await;

    let version = app
        .user(&account.email)
        .await
        .expect("the account is readable")
        .session_version;
    let auth = &app.state.settings.auth;
    let current = jwt::sign(
        account.user_id,
        UserRole::User,
        version,
        auth.jwt_secret.as_bytes(),
        &auth.jwt_issuer,
        &auth.jwt_audience,
        Duration::minutes(15),
    )
    .expect("signing a test token succeeds");
    let (accepted, accepted_body) = app.send("GET", "/api/users/me", Some(&current), None).await;

    assert_eq!(absent, StatusCode::UNAUTHORIZED, "{absent_body}");
    assert_eq!(before, StatusCode::OK, "the token worked before the bump");
    assert_eq!(status, absent);
    assert_eq!(
        body, absent_body,
        "a stale version must be indistinguishable from no account"
    );
    assert_eq!(version, 1, "the bump moved the version from 0 to 1");
    assert_eq!(accepted, StatusCode::OK, "{accepted_body}");

    app.teardown().await;
}

/// The real administrator route the four guard assertions below are made against.
///
/// They rode a test-only `/test/admin-only` handler from Phase 2 until this slice, because the
/// authorization seam shipped before any endpoint was naturally role-gated. Every route under
/// `/api/admin/` now is, so the handler is gone and these four run against one of them
/// (reference-data-crud technical-spec §15).
///
/// **One representative route, chosen for having nothing to do with any of it.** These tests are
/// about the *guard* — who the role is read off, and when — so the route under them should
/// contribute as little as possible: this one is a read, takes no body, needs no seeded row,
/// writes nothing, and is the one administrator route that neither reads through the cache nor
/// invalidates it (§5), so a failure here can only be the guard. Its response shape belongs to
/// the resource-key suite and is deliberately not asserted below.
///
/// **The per-path enumeration is somewhere else, on purpose.** That every administrator path is
/// 401 without a credential and 403 with an ordinary one is asserted route by route in
/// `tests/reference_data.rs` and `tests/languages.rs`, and an administrator matrix over the
/// whole router arrives with the next box of this spec. Repeating it here would be a third copy
/// that drifts; what only this file has is the fixture that can promote an account and mint a
/// token that disagrees with it.
const ADMIN_ROUTE: &str = "/api/admin/resource-keys";

#[tokio::test]
async fn a_caller_with_the_required_role_passes_the_guard() {
    // Row and claim are arranged to agree, deliberately: which of the two authorizes is the
    // subject of the two tests below, and this one asserts only that the right role passes.
    // Making the account genuinely *be* an admin rather than merely hold a token that says so
    // is what keeps that assertion honest whichever source the guard reads.
    let app = TestApp::new().await;
    let account = app.account("role-admin").await;
    app.promote_to_admin(account.user_id).await;
    let admin = app.token(account.user_id, UserRole::Admin, Duration::minutes(15));

    let (status, body) = app.send("GET", ADMIN_ROUTE, Some(&admin), None).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "an administrator must reach an administrator route: {body}"
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_caller_without_the_required_role_returns_403_forbidden() {
    // The account is live and its token is valid, so the role check is the only thing that can
    // account for the refusal — which is the whole distinction 401 and 403 exist to draw.
    let app = TestApp::new().await;
    let account = app.account("role-user").await;

    let (status, body) = app
        .send("GET", ADMIN_ROUTE, Some(&account.access_token), None)
        .await;

    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "an authenticated caller with the wrong role is 403, not 401: {body}"
    );
    assert_eq!(
        body,
        r#"{"error":{"code":"FORBIDDEN","message":"forbidden"}}"#
    );

    app.teardown().await;
}

#[tokio::test]
async fn an_admin_claim_over_a_user_row_is_forbidden() {
    // The direction that matters if the signing key ever leaks (D28). The token is minted by
    // hand as `UserRole::Admin` for an account whose row was left at the default `User`, so
    // the two disagree and the answer says which one authorizes.
    //
    // A valid signature proves *identity* and never *entitlement*: it says only that
    // whoever held the key asserted these claims, and `role` among them is an assertion the
    // holder chose. Entitlement is a property of the account, which lives in the row the
    // guard already loads for the liveness check. Under the old behaviour this request was a
    // 204 — which is to say anyone who could mint a token named their own role.
    let app = TestApp::new().await;
    let account = app.account("role-claim-over-row").await;
    let claims_admin = app.token(account.user_id, UserRole::Admin, Duration::minutes(15));
    let row_role = app
        .user(&account.email)
        .await
        .expect("the account exists")
        .user_type;

    let (status, body) = app
        .send("GET", ADMIN_ROUTE, Some(&claims_admin), None)
        .await;

    assert_eq!(
        row_role,
        UserRole::User,
        "the arrangement only means anything if the row was left at the default role"
    );
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "an `Admin` claim over a `User` row must not authorize: {body}"
    );
    assert_eq!(
        body, r#"{"error":{"code":"FORBIDDEN","message":"forbidden"}}"#,
        "and the refusal must be the ordinary one — a token that named its own role learns \
         nothing from being told so"
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_token_minted_before_a_promotion_authorizes_on_the_row_role() {
    // The revocation-window direction, and the mirror of the test above — a guard that
    // merely intersected the row with the claim would satisfy one of the two and fail this
    // one, because here the *claim* is the narrower of the pair and must still lose.
    //
    // A token is a snapshot taken at signing time, and only a password reset retires one
    // inside its life (D108): a 900-second access TTL with zero leeway, no `jti`, and no
    // denylist anywhere. A promotion moves no session version, so its
    // `role` can only ever describe the account as it stood at the moment of issue, and the
    // row is what the guard has to read to answer for the account as it is now. The
    // demotion case is this same mechanism pointed the other way — a stale claim outliving
    // the authority it names — and this is the cheaper half to assert, because a promotion
    // is expressible against the one fixture account rather than needing a second one to
    // stand in for the role that was taken away.
    let app = TestApp::new().await;
    let account = app.account("role-promoted-after-mint").await;
    let minted_as_user = app.token(account.user_id, UserRole::User, Duration::minutes(15));
    let (before, before_body) = app
        .send("GET", ADMIN_ROUTE, Some(&minted_as_user), None)
        .await;

    app.promote_to_admin(account.user_id).await;
    let (status, body) = app
        .send("GET", ADMIN_ROUTE, Some(&minted_as_user), None)
        .await;

    assert_eq!(
        before,
        StatusCode::FORBIDDEN,
        "the same token must be refused before the promotion, or the assertion below could \
         pass against a route that was never guarded: {before_body}"
    );
    assert_eq!(
        status,
        StatusCode::OK,
        "an already-issued token must authorize on the role its account holds now, with no \
         re-issue: {body}"
    );

    app.teardown().await;
}

#[tokio::test]
async fn every_403_carries_the_same_body() {
    // Two guarded routes refusing for two different reasons must be indistinguishable on
    // the wire: a 403 that explained itself would say which resources exist.
    //
    // The two denials are now as different as this application can make them. One is a real
    // administrator route on the real router, refused by `require_role` in a layer that runs
    // before any handler is constructed; the other is [`always_forbidden`], a handler that
    // returns `AppError::Forbidden` from its body on a route the production tree does not
    // have. Different router, different mechanism, different place in the request's life —
    // and the same bytes, which is the property.
    //
    // `/test/never` is what keeps that comparison honest, and is why it did not retire beside
    // `/test/admin-only` (technical-spec §15): production has exactly one source of a 403
    // today, so without it this test would compare the role check against itself and pass
    // however the envelope changed. Its doc carries the condition for retiring it.
    let app = TestApp::new().await;
    let account = app.account("role-uniform").await;

    let (role_status, role_body) = app
        .send("GET", ADMIN_ROUTE, Some(&account.access_token), None)
        .await;
    let (other_status, other_body) = call(
        &app.role_gate(),
        "GET",
        "/test/never",
        Some(&account.access_token),
        None,
        app.source,
    )
    .await;

    assert_eq!(role_status, StatusCode::FORBIDDEN, "{role_body}");
    assert_eq!(other_status, StatusCode::FORBIDDEN, "{other_body}");
    assert_eq!(
        role_body, other_body,
        "two different denials must render the same 403"
    );
    assert_eq!(
        role_body, r#"{"error":{"code":"FORBIDDEN","message":"forbidden"}}"#,
        "and both must be the one envelope — equal to each other is only half of it, since \
         two identically-wrong bodies would satisfy that alone"
    );

    app.teardown().await;
}

// === Non-leakage ===============================================================

#[tokio::test]
async fn no_credential_reaches_a_response_body_or_a_log_line() {
    // The whole slice's credentials, driven through every shape a response takes — a
    // success, each failure path, and a rotation — then scanned for.
    //
    // The bar differs by credential, on purpose. The password and its stored Argon2 hash
    // may appear *nowhere*: not in any body, not in any log line. The tokens are what the
    // credential endpoints exist to hand out, so they are barred from every log line and
    // from every body except the pair that issued them.
    //
    // The log buffer is process-wide and shared with the other tests in this binary, so
    // this scan is a superset: a leak anywhere in the file fails here.
    let app = TestApp::new().await;
    let account = app.account("leakage").await;

    let (_, profile) = app
        .send("GET", "/api/users/me", Some(&account.access_token), None)
        .await;
    let (_, wrong_password) = app.login(&account.email, "not-the-password").await;
    let (_, unknown_email) = app
        .login(&unique_email("leakage-absent"), "not-the-password")
        .await;
    let (_, duplicate) = app
        .register_raw(&account.email, FIXTURE_PASSWORD, "A Person")
        .await;
    let (_, unauthenticated) = app.send("GET", "/api/users/me", None, None).await;
    let (_, rotated) = app.refresh(&account.refresh_token).await;
    let (_, replayed) = app.refresh(&account.refresh_token).await;

    let stored_hash = app
        .user(&account.email)
        .await
        .expect("the account exists")
        .password_hash;

    let credential_free = [
        ("profile", &profile),
        ("wrong password", &wrong_password),
        ("unknown email", &unknown_email),
        ("duplicate registration", &duplicate),
        ("unauthenticated", &unauthenticated),
        ("replayed refresh", &replayed),
    ];
    for (name, body) in credential_free {
        assert!(
            !body.contains(&account.access_token),
            "the {name} body carries an access token: {body}"
        );
        assert!(
            !body.contains(&account.refresh_token),
            "the {name} body carries a refresh token: {body}"
        );
    }

    for (name, body) in credential_free.iter().chain(&[("rotation", &rotated)]) {
        assert!(
            !body.contains(FIXTURE_PASSWORD),
            "the {name} body carries the password: {body}"
        );
        assert!(
            !body.contains(&stored_hash) && !body.contains("$argon2"),
            "the {name} body carries a password hash: {body}"
        );
    }

    let logged = app.logs.contents();
    // Proof the capture is live. Without it every assertion below would pass against an
    // empty buffer — the classic vacuous log test.
    assert!(
        logged.contains("finished processing request"),
        "nothing was captured, so the scan below proves nothing:\n{logged}"
    );

    let rotated_pair = parse(&rotated);
    for (what, secret) in [
        ("the password", FIXTURE_PASSWORD.to_owned()),
        ("a password hash", stored_hash),
        ("an access token", account.access_token.clone()),
        ("a refresh token", account.refresh_token.clone()),
        ("a rotated access token", text(&rotated_pair, "accessToken")),
        (
            "a rotated refresh token",
            text(&rotated_pair, "refreshToken"),
        ),
        // Not a credential, but a submitted email in a log line is the same enumeration
        // surface the response bodies are written to close (security §2).
        ("the submitted email", account.email.clone()),
    ] {
        assert!(
            !logged.contains(&secret),
            "{what} reached a log line:\n{logged}"
        );
    }
    assert!(
        !logged.contains("$argon2"),
        "an Argon2 PHC string reached a log line:\n{logged}"
    );

    app.teardown().await;
}

// The escalating backoff's two success-dependent claims — escalating-backoff technical-spec
// §7, §8, and D34.
//
// `tests/rate_limit.rs` owns the escalation criterion and holds every other test in the
// suite, including the four this pair belongs beside. These two are here because they need
// something that file structurally cannot produce: a sign-in that *succeeds*. Its world is a
// `MockDatabase` whose user reads all come back empty, so every admitted sign-in there is a
// 401 and there is no way to clear anything. Here a real account exists in a real schema.
// (The spec's verification section says "same file"; it was wrong, and this is the split.)

/// Higher than either test below sends, for the dimension it is not about.
const UNREACHABLE_THRESHOLD: u32 = 1_000;

/// [`auth_settings`] with the escalation put back within reach.
///
/// Both dimensions escalate on their `threshold`th failure inside the window, and the base
/// delay is long enough that a penalty earned in one request is certainly still being served
/// by the next — nothing below waits for one to end, which is `tests/rate_limit.rs`'s job.
fn backoff_settings(source_threshold: u32, account_threshold: u32) -> Settings {
    let mut settings = auth_settings();

    settings.auth.backoff_source_failure_threshold = source_threshold;
    settings.auth.backoff_account_failure_threshold = account_threshold;
    settings.auth.backoff_base_secs = 60;
    settings.auth.backoff_max_secs = 60;

    settings
}

#[tokio::test]
async fn a_successful_sign_in_clears_the_accounts_escalation() {
    // Half of D34, and the half that keeps this mechanism usable: someone who mistypes their
    // password, remembers it, and signs in must not be carrying that mistake around. Their
    // tally is emptied, so the next slip starts the count from one rather than finishing it.
    //
    // Two failures earn a penalty here, so the sequence is fail, succeed, fail, fail — and
    // the clear is the whole difference between the third request being counted as the
    // second failure or the first. The last pair is the control: the same two failures with
    // no success between them do earn the refusal, so a green test cannot mean the limiter
    // was simply switched off.
    let app = TestApp::with_settings(backoff_settings(UNREACHABLE_THRESHOLD, 2)).await;
    let account = app.account("clears-on-success").await;

    let (first_slip, _) = app.login(&account.email, "not-the-password").await;
    let (remembered, remembered_body) = app.login(&account.email, FIXTURE_PASSWORD).await;
    let (second_slip, _) = app.login(&account.email, "not-the-password").await;
    let (after_one_failure, after_one_body) = app.login(&account.email, "not-the-password").await;
    let (after_two_failures, _) = app.login(&account.email, FIXTURE_PASSWORD).await;

    assert_eq!(first_slip, StatusCode::UNAUTHORIZED, "a mistyped password");
    assert_eq!(
        remembered,
        StatusCode::OK,
        "the account must still be admitted below the threshold: {remembered_body}"
    );
    assert_eq!(second_slip, StatusCode::UNAUTHORIZED, "a later mistype");
    assert_eq!(
        after_one_failure,
        StatusCode::UNAUTHORIZED,
        "one failure since the success is not two, so this must be admitted and refused on \
         the merits — a 429 here means the success left the tally standing: {after_one_body}"
    );
    assert_eq!(
        after_two_failures,
        StatusCode::TOO_MANY_REQUESTS,
        "and two failures since the success must escalate, or this test proves nothing"
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_successful_sign_in_does_not_clear_the_sources_escalation() {
    // The other half of D34, and the reason the asymmetry exists: clearing the *source* on a
    // successful sign-in would hand a complete bypass to anyone holding one valid account of
    // their own. Guess, guess, sign in as yourself, guess again — the source tally never
    // reaches its threshold and the address is never delayed, however long the run.
    //
    // So the success below empties the attacker's own account tally and leaves the address
    // exactly where it was: one failure in, one short of the threshold. The next failure
    // finishes the count, and the request after it is refused — including, as the last
    // assertion pins, a sign-in with credentials that are perfectly valid. That is the point.
    // A penalised address is penalised for everyone behind it, the attacker included.
    let app = TestApp::with_settings(backoff_settings(2, UNREACHABLE_THRESHOLD)).await;
    let attacker = app.account("holds-a-valid-account").await;

    let (first_guess, _) = app
        .login(&unique_email("guessed-at"), "not-the-password")
        .await;
    let (signed_in, signed_in_body) = app.login(&attacker.email, FIXTURE_PASSWORD).await;
    let (second_guess, _) = app
        .login(&unique_email("guessed-at"), "not-the-password")
        .await;
    let (refused, _) = app.login(&attacker.email, FIXTURE_PASSWORD).await;

    assert_eq!(first_guess, StatusCode::UNAUTHORIZED, "one wrong password");
    assert_eq!(
        signed_in,
        StatusCode::OK,
        "the attacker's own credentials are valid and below the threshold: {signed_in_body}"
    );
    assert_eq!(second_guess, StatusCode::UNAUTHORIZED, "a second one");
    assert_eq!(
        refused,
        StatusCode::TOO_MANY_REQUESTS,
        "two failures from this address must escalate it whatever succeeded between them — a \
         200 here is the bypass, and it would make the source dimension decorative"
    );

    app.teardown().await;
}

#[tokio::test]
async fn no_email_reaches_a_log_line_on_an_escalation_path() {
    // security §2 [HARD] applied to the new code paths: an address may be a Redis key and must
    // never be a log field. The escalation paths are where that is most tempting — an operator
    // reading "backed off alice@example.com for 600s" would find it genuinely useful, and it
    // would turn the log into the enumeration oracle every response body in this file is
    // written to avoid. Whoever can read logs is not always whoever may know who has an
    // account here.
    //
    // Both dimensions are walked, and both refusals are asserted first: a scan over a log that
    // never saw an escalation would pass for the wrong reason, and this test's only real
    // failure mode is vacuity.
    let app = TestApp::with_settings(backoff_settings(3, 2)).await;
    let account = app.account("no-email-in-logs").await;

    let (first_slip, _) = app.login(&account.email, "not-the-password").await;
    let (second_slip, _) = app.login(&account.email, "not-the-password").await;
    let (account_refused, _) = app.login(&account.email, FIXTURE_PASSWORD).await;
    // A third failure from the same address, on an account that is not backed off, so the
    // source's own tally reaches its threshold — the request that earns a penalty is itself
    // admitted, so the refusal is the one after it, and that is the one walked here.
    let (third_slip, _) = app
        .login(&unique_email("uninvolved"), "not-the-password")
        .await;
    let (source_refused, _) = app
        .login(&unique_email("uninvolved"), "not-the-password")
        .await;

    assert_eq!(first_slip, StatusCode::UNAUTHORIZED);
    assert_eq!(second_slip, StatusCode::UNAUTHORIZED);
    assert_eq!(third_slip, StatusCode::UNAUTHORIZED);
    assert_eq!(
        account_refused,
        StatusCode::TOO_MANY_REQUESTS,
        "the account must be backed off, or the scan below never saw that path"
    );
    assert_eq!(
        source_refused,
        StatusCode::TOO_MANY_REQUESTS,
        "and the source too, for the same reason"
    );

    let logged = app.logs.contents();
    assert!(
        logged.contains("finished processing request"),
        "nothing was captured, so the scan below proves nothing:\n{logged}"
    );
    assert!(
        !logged.contains(&account.email),
        "the backed-off address reached a log line:\n{logged}"
    );
    assert!(
        !logged.contains(FIXTURE_PASSWORD) && !logged.contains("not-the-password"),
        "a submitted password reached a log line:\n{logged}"
    );

    app.teardown().await;
}
