//! **Resource keys, service and router tiers** — the administrator write surface for the strings
//! `GET /api/resources/{lang}` serves, and the invalidation that keeps the two agreeing
//! (reference-data-crud technical-spec §5, §6, §7, §12, §14, Amendment 2; tasks.md box 23). **Bare
//! `§` references in this file are to that spec.**
//!
//! ## Why a fourth file, and why it needs no lock
//!
//! `tests/languages.rs` is the harness this file copies, and its central constraint does **not**
//! apply here — which is the reason for a separate binary rather than more tests in that one.
//! Every key this suite reads, plants or invalidates ends in a variable segment:
//! `i18n:v1:res:{code}` with a [`unique_code`] per test, and `lookup:v1:{category}` with a
//! [`unique_category`]. The three snapshot tests at the foot of this file are the one exception:
//! a generated code inside a pinned literal would be a value that changes every run, so they use
//! fixed `de`, `en` and `pt-br`. They only ever *forget* those keys and never assert on them, and
//! forgetting a key nobody planted is a no-op — nothing anywhere in the suite plants
//! `i18n:v1:res:en`. A test that wanted to *assert* on one of the three would need a lock of its
//! own, and would be the point at which this paragraph stops being true.
//! Nothing here touches `i18n:v1:langs`, the one localization key with no
//! variable segment: no resource-key write forgets it (§7), and no test below reads
//! `GET /api/languages`, which is the only route that would put it back. So there is no
//! `LANGUAGE_LIST_LOCK` in this file and nothing to serialize; two tests here can run in parallel,
//! and so can this binary and that one.
//!
//! That is a property worth keeping rather than an accident. A test added here that read the
//! public language list would need `tests/languages.rs`'s lock, and could not have it across a
//! process boundary — so such a test belongs in that file instead.
//!
//! ## Postgres: a private schema per test (D26)
//!
//! `AppState.db` is a [`RepositoryFactory`] over a *pooled* connection, so a test transaction is
//! invisible to both the router and the service and every fixture write would land outside the
//! rollback. Each test gets [`ConnectOptions::set_schema_search_path`] to a per-run name,
//! `CREATE SCHEMA`, [`Migrator::up`] inside it, `DROP SCHEMA … CASCADE` at the end, plus a sweep of
//! any same-prefix schema older than [`STALE_SCHEMA_SECS`] so a panicking test self-heals on the
//! next run. `seaql_migrations` lands in the private schema too, so `public` stays at zero applied
//! migrations, which `tests/migrations.rs` asserts and would notice.
//!
//! ## The two tiers
//!
//! The **service tier** calls `state.reference_data` — the same instance the router holds — for the
//! properties that are about *which* rows and *which* keys, where a wire assertion would be too
//! coarse to see the difference:
//!
//! - the search term is matched **literally**, wildcards and escape character included;
//! - a page past the end still reports the whole match count;
//! - a replace forgets §7's **union** — the body's languages and the ones it dropped;
//! - a retire forgets **every** live language's catalogue, asserted across two of them;
//! - a replace that fails partway leaves the previous translations exactly as they were.
//!
//! The **router tier** drives the real router `startup::build` assembles, for the properties that are
//! only true if two services agree through a live cache: a create visible in both catalogues on the
//! very next request, a replace that adds, updates and retires in one call, a retirement gone from
//! every catalogue at once, and §12's two boundary refusals and §6's collision as the client sees
//! them.
//!
//! Neither tier repeats what is already pinned below it. `src/services/general/reference_data.rs`'s own
//! `MockDatabase` tests pin the emitted SQL — the escape clause, the bound pattern, the clamped
//! page size, the update-in-place — and `src/web/controllers/resource_keys.rs`'s pin the handler's shapes
//! against a mocked service. What neither tier can reach is a **real Postgres** deciding what
//! `LIKE` matches and a **real Redis** deciding what the next reader sees. That is this file.
//!
//! The administrator authorization matrix for these four routes is box 25's, not this file's.
//!
//! [`ConnectOptions::set_schema_search_path`]: sea_orm::ConnectOptions::set_schema_search_path
//! [`Migrator::up`]: sea_orm_migration::MigratorTrait::up
//! [`RepositoryFactory`]: rust_backend::infrastructure::persistence::RepositoryFactory

mod common;

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use sea_orm::ActiveValue::Set;
use sea_orm::{
    ColumnTrait, ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection,
    Statement, TransactionTrait,
};
use sea_orm_migration::MigratorTrait;
use serde_json::{Value, json};
use tower::ServiceExt;

use rust_backend::core::entities::{language, resource_key, resource_value, user};
use rust_backend::core::enums::UserRole;
use rust_backend::core::language_code::LanguageCode;
use rust_backend::core::settings::error::AppError;
use rust_backend::core::translation::Translation;
use rust_backend::infrastructure::persistence::Q;
use rust_backend::migrations::Migrator;
use rust_backend::web::extensions::jwt;
use rust_backend::web::middlewares::current_user::{AdminActor, CurrentUser};
use rust_backend::web::startup::{self, AppState};

// === Fixture values ============================================================

/// The name every per-test schema starts with, and the sweep's `LIKE` pattern.
const SCHEMA_PREFIX: &str = "test_resource_keys_";

/// How old a leftover schema must be before the sweep drops it. Longer than a whole `cargo test`
/// run, so a concurrently running suite's live schema is never taken out from under it; short
/// enough that the next run cleans up after a crashed one.
const STALE_SCHEMA_SECS: u64 = 600;

/// The literal part of the catalogue key (§7). The code goes last, which is what makes it
/// isolatable per test — and spelling it here rather than importing `resources_cache_key` (which is
/// `pub(crate)` to the localization service, and invisible from an integration binary anyway) is
/// what keeps the assertion honest: this suite asserts from *outside* that the documented key is
/// the one the store actually holds.
const RESOURCES_NAMESPACE: &str = "i18n:v1:res:";

/// The literal part of the lookup key (§7) — a different family entirely, and this suite's foreign
/// [`Bystanders`] entry.
const LOOKUPS_NAMESPACE: &str = "lookup:v1:";

/// The body planted under a bystander key. Arbitrary, and asserted back **verbatim**: a survivor
/// that was overwritten rather than deleted is a different bug with the same symptom.
const BYSTANDER_BODY: &str = "{\"planted\":true}";

/// How long a planted bystander lives. Long enough for any test here, short enough that a crashed
/// run leaves nothing behind for more than a minute.
const BYSTANDER_TTL: Duration = Duration::from_secs(60);

/// The lifetime of every token this suite mints. Long enough that no test can outrun it; the expiry
/// path belongs to `tests/auth.rs`.
const TOKEN_TTL_MINUTES: i64 = 15;

/// The account each test seeds as an administrator, and the one every write below acts as.
const ADMIN_EMAIL: &str = "admin@example.com";

/// A syntactically-plausible Argon2id PHC string. This suite tests reference data, not hashing, so
/// the value only has to round-trip as an opaque `TEXT` column.
const A_PASSWORD_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHR2YWx1ZQ$YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4";

/// The actor the service-tier writes below are performed by. A concrete id rather than an anonymous
/// session, because `add` and `update` stamp `created_by` / `updated_by` from it (CLAUDE rule 6).
const ADMIN_ACTOR: i64 = 7;

/// How long a blocked statement waits before Postgres refuses it, as
/// [`TestApp::arm_the_lock_timeout`] sets it. Long enough that no scheduling hiccup fires it by
/// accident, short enough that the one test using it costs a quarter of a second.
const LOCK_TIMEOUT: &str = "250ms";

/// §12's ceiling on one translation's text, in characters. The refusal test submits one more.
const MAX_VALUE_CHARS: usize = 4096;

/// §12's ceiling on how many translations one body may carry. The refusal test submits one more.
const MAX_TRANSLATIONS: usize = 100;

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

/// A language code no other test will name — this suite's catalogue-key isolation (module docs).
fn unique_code() -> String {
    let code = format!("zz-{:08x}", nonce());
    assert!(
        LanguageCode::parse(&code).is_ok(),
        "the generated code must match §11's grammar, or every request below is a 422"
    );
    code
}

/// A lookup category no other test will name, for the foreign [`Bystanders`] entry. Underscores
/// rather than hyphens because a *category* admits no `-` (§4).
fn unique_category() -> String {
    format!("zz_test_{:08x}", nonce())
}

/// `raw` as the newtype the service signatures take. Parsing here *is* §11's boundary check; there
/// is no other constructor, so a service-tier test cannot skip it any more than a handler can.
fn lang(raw: &str) -> LanguageCode {
    LanguageCode::parse(raw).expect("the generated code parses")
}

/// One entry of a service-tier body — the **domain** type, already past the boundary parse the
/// handler performs (Amendment 2 §B).
fn translation(code: &str, value: &str) -> Translation {
    Translation {
        lang: lang(code),
        value: value.to_owned(),
    }
}

/// The administrator proof every service-tier write below needs. Building it *is* the authorization
/// check (§9): there is no other constructor, so a test cannot reach a write path without
/// performing it.
fn admin() -> AdminActor {
    AdminActor::elevate(&CurrentUser {
        user_id: ADMIN_ACTOR,
        role: UserRole::Admin,
    })
    .expect("an administrator elevates")
}

/// The cache key §7 gives one language's catalogue.
fn resources_key(code: &str) -> String {
    format!("{RESOURCES_NAMESPACE}{code}")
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
/// None of these routes reads it, but the server path installs it for *every* request via
/// `into_make_service_with_connect_info` (`main.rs`), which `oneshot` does not run.
fn test_source() -> SocketAddr {
    SocketAddr::new(
        "2001:db8::1"
            .parse()
            .expect("a valid documentation address"),
        54_321,
    )
}

/// A well-formed create body — `key` and a translation per pair, every field inside §12's bounds.
fn create_body(key: &str, values: &[(&str, &str)]) -> String {
    json!({ "key": key, "values": translation_array(values) }).to_string()
}

/// A well-formed replace body. It carries no `key`: the spelling is immutable and
/// `deny_unknown_fields` makes naming it a 422 (§16 decision 5).
fn replace_body(values: &[(&str, &str)]) -> String {
    json!({ "values": translation_array(values) }).to_string()
}

/// The wire form of a translation set (Amendment 2 §B): `lang` as a string, not a parsed code.
fn translation_array(values: &[(&str, &str)]) -> Value {
    Value::Array(
        values
            .iter()
            .map(|(lang, value)| json!({ "lang": lang, "value": value }))
            .collect(),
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
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_resource\_keys\_%'",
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
    ///
    /// `ResourceKeyDetail` and `Page<T>` are `Serialize`-only by design, so every router-tier
    /// assertion below reads the wire form through this rather than round-tripping into the type —
    /// which is also the stronger assertion, since it sees the field *names* a typed parse would
    /// silently accept renamed.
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

    /// The `id` out of a `ResourceKeyDetail` body — the address every later request uses.
    fn detail_id(&self) -> i64 {
        self.json()["id"]
            .as_i64()
            .unwrap_or_else(|| panic!("the detail carries a numeric id: {}", self.text()))
    }
}

/// One test's world: a private migrated schema, the real router over it, a **live** cache, and a
/// seeded administrator with a valid token.
struct TestApp {
    state: AppState,
    router: Router,
    conn: DatabaseConnection,
    schema: String,
    /// A valid bearer for a **live account whose row holds `UserRole::Admin`**. The row is the
    /// authority, not the claim (D28).
    admin_token: String,
}

impl TestApp {
    /// A migrated private schema, the assembled router over it against a live cache, and the seeded
    /// administrator.
    async fn new() -> Self {
        Self::with_pool_size(4).await
    }

    /// As [`new`](Self::new), with the connection pool's ceiling chosen by the caller.
    ///
    /// Only `a_replace_that_fails_partway_leaves_the_previous_translations_exactly_as_they_were`
    /// passes anything but the default: it needs `SET lock_timeout` to apply to the connection the
    /// service will actually use, and a pool of one is the only arrangement in which "the
    /// connection" is a well-defined phrase.
    async fn with_pool_size(max_connections: u32) -> Self {
        let schema = unique_schema();

        let mut options = ConnectOptions::new(common::test_database_url());
        options
            .set_schema_search_path(schema.clone())
            .max_connections(max_connections)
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
        };

        let administrator = app.seed_account(ADMIN_EMAIL, UserRole::Admin).await;
        app.admin_token = app.token(administrator, UserRole::Admin);

        app
    }

    /// Bounds how long a statement on this app's connection waits for a lock before Postgres
    /// refuses it, which is how the rollback test induces a failure *after* the first write without
    /// a hook in `src/` (see that test).
    ///
    /// A session-level `SET`, so it applies to the transaction the service opens later. That is
    /// sound only because the pool holds exactly one connection — hence
    /// [`with_pool_size`](Self::with_pool_size).
    async fn arm_the_lock_timeout(&self) {
        self.conn
            .execute_unprepared(&format!("SET lock_timeout = '{LOCK_TIMEOUT}'"))
            .await
            .expect("the session lock timeout is set");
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
    /// Out of band by necessity: registration always writes `UserRole::User` and no endpoint in
    /// this slice changes a role.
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
    fn token(&self, user_id: i64, role: UserRole) -> String {
        let auth = &self.state.settings.auth;
        jwt::sign(
            user_id,
            role,
            0,
            auth.jwt_secret.as_bytes(),
            &auth.jwt_issuer,
            &auth.jwt_audience,
            chrono::Duration::minutes(TOKEN_TTL_MINUTES),
        )
        .expect("signing a test token succeeds")
    }

    /// Writes one live language through the repository the router itself reads with — so the audit
    /// columns are stamped by `add` and never here (CLAUDE rule 6), and no fixture names
    /// `is_deleted` (CLAUDE rule 5).
    ///
    /// `code` must already be lower case: `ck_languages_code_lowercase` is a database check and a
    /// fixture is not the place to discover it. No row here is ever the default — nothing in this
    /// suite reads the flag, and `ux_languages_single_default` would refuse a second one.
    async fn seed_language(&self, code: &str) -> language::Model {
        self.state
            .db
            .repository::<language::Entity>(&common::anonymous_session())
            .add(language::ActiveModel {
                code: Set(code.to_owned()),
                name: Set(format!("Language {code}")),
                is_rtl: Set(false),
                is_default: Set(false),
                ..Default::default()
            })
            .await
            .expect("the language inserts")
    }

    /// Writes one identifier with no translations, returning its row.
    async fn seed_key(&self, key: &str) -> resource_key::Model {
        self.state
            .db
            .repository::<resource_key::Entity>(&common::anonymous_session())
            .add(resource_key::ActiveModel {
                key: Set(key.to_owned()),
                ..Default::default()
            })
            .await
            .expect("the resource key inserts")
    }

    /// Writes one identifier and its text in each of `values`, returning the key row.
    ///
    /// Both of `resource_values`' foreign keys are `NOT NULL`, so the key row is created before the
    /// translations that point at it.
    async fn seed_key_with(&self, key: &str, values: &[(i64, &str)]) -> resource_key::Model {
        let row = self.seed_key(key).await;
        for (language_id, text) in values {
            self.seed_value(row.resource_key_id, *language_id, text)
                .await;
        }
        row
    }

    /// Writes one translation, returning its row — the `resource_value_id` is what the rollback
    /// test takes a row lock on.
    async fn seed_value(&self, key_id: i64, language_id: i64, text: &str) -> resource_value::Model {
        self.state
            .db
            .repository::<resource_value::Entity>(&common::anonymous_session())
            .add(resource_value::ActiveModel {
                language_id: Set(language_id),
                resource_key_id: Set(key_id),
                value: Set(text.to_owned()),
                ..Default::default()
            })
            .await
            .expect("the translation inserts")
    }

    /// Every **live** translation of one identifier, keyed by language code — through the
    /// repository, so D16's filter applies and a retired value reads as absent (CLAUDE rule 5).
    async fn translations_of(&self, key_id: i64) -> BTreeMap<String, String> {
        let session = common::anonymous_session();
        let values = self
            .state
            .db
            .repository::<resource_value::Entity>(&session)
            .get_list(
                Q::<resource_value::Entity>::new()
                    .filter(resource_value::Column::ResourceKeyId.eq(key_id)),
            )
            .await
            .expect("the translation read-back succeeds");
        let codes: HashMap<i64, String> = self
            .state
            .db
            .repository::<language::Entity>(&session)
            .get_list(Q::<language::Entity>::new())
            .await
            .expect("the language read-back succeeds")
            .into_iter()
            .map(|row| (row.language_id, row.code))
            .collect();

        values
            .into_iter()
            .filter_map(|row| {
                codes
                    .get(&row.language_id)
                    .map(|code| (code.clone(), row.value))
            })
            .collect()
    }

    /// One live translation row, by identifier and language — the read the rollback test makes to
    /// see whether an `UPDATE` left its audit stamp behind.
    async fn value_row(&self, key_id: i64, language_id: i64) -> Option<resource_value::Model> {
        self.state
            .db
            .repository::<resource_value::Entity>(&common::anonymous_session())
            .get_single(
                Q::<resource_value::Entity>::new()
                    .filter(resource_value::Column::ResourceKeyId.eq(key_id))
                    .filter(resource_value::Column::LanguageId.eq(language_id)),
            )
            .await
            .expect("the translation read-back succeeds")
    }

    /// How many **live** identifiers exist in this schema — the count a refused write must not
    /// change.
    async fn key_count(&self) -> u64 {
        self.state
            .db
            .repository::<resource_key::Entity>(&common::anonymous_session())
            .count(Q::<resource_key::Entity>::new())
            .await
            .expect("the key count succeeds")
    }

    /// One language's catalogue as the public route serves it, asserted to be a 200.
    async fn catalogue(&self, code: &str) -> Value {
        let response = self.get(&format!("/api/resources/{code}")).await;
        assert_eq!(
            response.status,
            StatusCode::OK,
            "the catalogue for {code} must read: {}",
            response.text()
        );
        response.json()
    }

    /// [`catalogue`](Self::catalogue), plus the assertion that the read left an entry in the store.
    ///
    /// **Every arrangement that a later invalidation assertion depends on goes through this**, and
    /// the second half is the load-bearing one. Against a dead or empty cache the read still answers
    /// correctly from the database, so a test that merely called `catalogue` would arrange nothing,
    /// assert nothing about invalidation, and pass — the exact shape of a suite that has quietly
    /// stopped testing what it claims to.
    async fn warm_catalogue(&self, code: &str) -> Value {
        let body = self.catalogue(code).await;
        assert!(
            self.state
                .cache
                .cached_get(&resources_key(code))
                .await
                .is_some(),
            "arrangement: {code}'s catalogue must be cached after reading it, or nothing that \
             follows is a claim about invalidation — is Redis running? (`docker compose up -d`)"
        );
        body
    }

    /// One `GET` through the whole router — every layer, the real handler, the real service.
    async fn get(&self, path: &str) -> Response {
        self.send("GET", path, None, None).await
    }

    /// One authenticated administrator request through the whole router.
    async fn as_admin(&self, method: &str, path: &str, body: Option<String>) -> Response {
        let token = self.admin_token.clone();
        self.send(method, path, Some(&token), body).await
    }

    /// One request through the whole router, with [`ConnectInfo`] installed by hand.
    ///
    /// The one place a request is built, so no two call sites can drift in what they install on it.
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

/// The two cache entries a resource-key write must leave **alone**, and the reason "exactly its own
/// keys" is a testable claim rather than an aspiration.
///
/// A write that discarded the whole key space would satisfy "the catalogue is gone" perfectly. So
/// each invalidation test plants two survivors first and asserts they are still there afterwards:
///
/// - **A sibling**, `i18n:v1:res:{code}` for a code **no language row in this schema uses**. The
///   same family, differing only in the final segment — what a pattern delete (`SCAN i18n:v1:*`)
///   would take out. It is the sharper of the two on the retire path, where forgetting every *live*
///   language's catalogue is correct and forgetting a key outside that enumeration is not: it is
///   the assertion that the codes came from the repository rather than from a namespace sweep.
///   Planted rather than warmed, because a code with no language row cannot be warmed — the public
///   read 404s, which is exactly what makes it a key production would never invalidate.
/// - **A foreigner**, `lookup:v1:{category}` — a different family entirely, standing in for every
///   key in the store that is not localization's. Warmed through the real read, so it is a genuine
///   entry a production path wrote. A `FLUSHDB` in an invalidation path is absurd until somebody
///   writes one; the rate limiter's `rl:` counters live in the same store, and clearing those under
///   an attack in progress is the failure this guards against.
///
/// `i18n:v1:langs` — the *fixed* localization key — is deliberately **not** used, for the reason
/// the module docs give: it has no variable segment, so a parallel binary driving a language write
/// would delete it legitimately and this suite would report a bug that did not exist.
struct Bystanders {
    /// `i18n:v1:res:{a code with no language row}`.
    sibling: String,
    /// `lookup:v1:{category}`.
    foreign: String,
}

impl Bystanders {
    /// Plants the sibling and warms the foreigner, asserting both are present before the act — a
    /// survivor that was never there survives everything.
    async fn arrange(app: &TestApp) -> Self {
        let sibling = resources_key(&unique_code());
        app.state
            .cache
            .cached_put(&sibling, BYSTANDER_BODY, BYSTANDER_TTL)
            .await;

        let category = unique_category();
        let listed = app.get(&format!("/api/lookups/{category}")).await;
        assert_eq!(
            listed.status,
            StatusCode::OK,
            "arrangement: the foreign category must read: {}",
            listed.text()
        );
        let foreign = format!("{LOOKUPS_NAMESPACE}{category}");

        assert_eq!(
            app.state.cache.cached_get(&sibling).await.as_deref(),
            Some(BYSTANDER_BODY),
            "arrangement: the sibling entry must be present before the act, or its survival proves \
             nothing"
        );
        assert!(
            app.state.cache.cached_get(&foreign).await.is_some(),
            "arrangement: the foreign category must be cached before the act, or its survival \
             proves nothing"
        );

        Self { sibling, foreign }
    }

    /// Both entries are still exactly where they were.
    async fn assert_intact(&self, app: &TestApp) {
        assert_eq!(
            app.state.cache.cached_get(&self.sibling).await.as_deref(),
            Some(BYSTANDER_BODY),
            "the write reached a catalogue key outside the live languages it enumerated: §7 names \
             the codes the repository returned, and a namespace sweep would take out every \
             catalogue in the store"
        );
        assert!(
            app.state.cache.cached_get(&self.foreign).await.is_some(),
            "the write reached outside the `i18n:` family — the same store holds the rate \
             limiter's counters, and clearing those under an attack in progress is what this \
             forbids"
        );
    }
}

/// A second, independent connection into `schema`.
///
/// The only way a test can hold a row lock *while* the service under test tries to write that row:
/// the app's own pool would hand back the same connection the service is about to use, and a
/// transaction never blocks on itself.
async fn second_connection(schema: &str) -> DatabaseConnection {
    let mut options = ConnectOptions::new(common::test_database_url());
    options
        .set_schema_search_path(schema.to_owned())
        .max_connections(2)
        .min_connections(1)
        .sqlx_logging(false);

    Database::connect(options)
        .await
        .expect("the second connection opens")
}

// === Service tier: the paged read (§5, §12) =====================================

/// The six identifiers the search cases below are seeded with. Four of them exist only to be
/// **wrongly** matched by an unescaped `LIKE`, which is the whole point: this suite asserts on the
/// rows that came back, so a trap row has to be there to be caught.
const SEARCH_FIXTURE: [&str; 6] = [
    // Holds a literal `%`, at the end.
    "DISCOUNT_100%",
    // The trap for `100%`: an unescaped `%100%%` matches anything containing "100".
    "DISCOUNT_1000",
    // Holds a literal `_`.
    "PROMO_A_B",
    // The trap for `A_B`: an unescaped `%A_B%` matches any single character between A and B.
    "PROMO_AXB",
    // Holds a literal backslash — the trap for a term containing the escape character itself.
    "PATH\\HOME",
    // A row no correct search below returns, so "the search matched everything" cannot pass.
    "PLAIN",
];

/// **A search term is matched literally — `%`, `_` and the escape character included** (§5,
/// security §6 [HARD]).
///
/// The box's headline property, and the one that decides whether the administrator listing's search
/// box is a search box or a way to dump the table. `key_search_pattern` escapes `\`, `%` and `_` and
/// the query names an explicit `ESCAPE` clause; if either half goes, `LIKE` reads the client's text
/// as a pattern.
///
/// **Asserted on the rows, never on the generated SQL.** The service's own `MockDatabase` tests pin
/// the emitted statement, and that is the right tier for it — but a statement assertion passes
/// against a future SeaORM that renders the same escape differently while breaking the behaviour,
/// and it cannot see Postgres's own reading of the pattern at all. So each case here seeds rows
/// that an unescaped `LIKE` would wrongly return and asserts they are **absent**:
///
/// | term | escaped, matches | unescaped, would also match |
/// |---|---|---|
/// | `%` | the one key holding a literal `%` | **every row in the table** |
/// | `100%` | `DISCOUNT_100%` | `DISCOUNT_1000` |
/// | `A_B` | `PROMO_A_B` | `PROMO_AXB` |
/// | `\` | `PATH\HOME` | `DISCOUNT_100%` — `%\%` reads as "ends with a literal `%`" |
///
/// The last row is why the escape character is escaped *first* and tested at all: a pattern builder
/// that escaped `%` and `_` but not `\` turns a search for a backslash into a search for a percent
/// sign, silently.
///
/// A loop rather than a case per spelling, and rather than `rstest`: it is not a dev-dependency of
/// this crate (the note in `tests/i18n.rs`), and one schema serves all four cases. `total_count` is
/// asserted alongside, because a count that ignored the filter is the same defect wearing a
/// different hat.
#[tokio::test]
async fn a_search_term_matches_its_wildcards_and_escape_character_literally() {
    let app = TestApp::new().await;
    for key in SEARCH_FIXTURE {
        app.seed_key(key).await;
    }

    for (term, expected) in [
        ("%", vec!["DISCOUNT_100%"]),
        ("100%", vec!["DISCOUNT_100%"]),
        ("A_B", vec!["PROMO_A_B"]),
        ("\\", vec!["PATH\\HOME"]),
    ] {
        let page = app
            .state
            .reference_data
            .list_resource_keys(&admin(), Some(term), 0, 50)
            .await
            .expect("the paged read succeeds");

        assert_eq!(
            page.data
                .iter()
                .map(|detail| detail.key.clone())
                .collect::<Vec<_>>(),
            expected,
            "searching for {term:?} returned the wrong rows: the term is text, not a pattern, and \
             a row that only matches when `LIKE` reads it as one is the bug this test exists for"
        );
        assert_eq!(
            page.total_count,
            expected.len() as u64,
            "searching for {term:?} counted rows the page did not return"
        );
    }

    app.teardown().await;
}

/// **A page past the end reports the whole match count and no rows** (§5, §14).
///
/// `tests/resource_key_repository.rs` pins this for `get_data_table`; the service adds a short
/// circuit above it — an empty page returns early, without the second read for translations — and
/// that early return builds its own `DataTable`. A count dropped there is invisible to the
/// repository tier and fatal to a pager: the client is told the set is empty and stops asking.
///
/// The last populated page is asserted alongside, so "the count survived" is not satisfied by a
/// listing that returns nothing at all.
#[tokio::test]
async fn a_page_past_the_end_still_reports_the_whole_match_count() {
    let app = TestApp::new().await;
    for key in ["MENU.HELP", "MENU.HOME", "MENU.LOGOUT"] {
        app.seed_key(key).await;
    }

    let last = app
        .state
        .reference_data
        .list_resource_keys(&admin(), None, 1, 2)
        .await
        .expect("the paged read succeeds");
    let past_the_end = app
        .state
        .reference_data
        .list_resource_keys(&admin(), None, 5, 2)
        .await
        .expect("the paged read succeeds");

    assert_eq!(
        last.data
            .iter()
            .map(|detail| detail.key.clone())
            .collect::<Vec<_>>(),
        vec!["MENU.LOGOUT"],
        "the second page of a three-row set holds the last row"
    );
    assert_eq!(last.total_count, 3, "the count is the match count");
    assert!(
        past_the_end.data.is_empty(),
        "a page past the end holds no rows: {:?}",
        past_the_end.data
    );
    assert_eq!(
        past_the_end.total_count, 3,
        "the page past the end reported {} matches: the early return for an empty page dropped \
         the count, and a client's pager reads that as an empty set",
        past_the_end.total_count
    );

    app.teardown().await;
}

// === Service tier: invalidation (§7, §8) ========================================

/// **A replace forgets the union of the body's languages and the ones it dropped** (§7).
///
/// The trap row of §7's map, and the one an implementation gets wrong by reading only the request:
/// a language whose translation the body **omits** has its text retired, so its catalogue is stale
/// the moment the transaction commits — and its code appears nowhere in the request that made it
/// so. The union is computed inside the transaction from rows already read, and this is the test
/// that would notice it shrinking to "the codes in the body".
///
/// Four languages, one of each kind, which is what makes "union" distinguishable from every cheaper
/// rule:
///
/// | language | before | in the body | forgotten |
/// |---|---|---|---|
/// | updated | has text | yes | yes — both halves |
/// | dropped | has text | **no** | yes — the previously-live half alone |
/// | added | none | yes | yes — the body half alone |
/// | untouched | none | no | **no** |
///
/// The untouched language is a live one whose catalogue was warmed through the public read, so it
/// is the sharpest survivor available: an implementation that forgot every live language's
/// catalogue on every write would pass every other assertion here.
#[tokio::test]
async fn a_replace_forgets_the_union_of_the_bodys_languages_and_the_ones_it_dropped() {
    let app = TestApp::new().await;
    let bystanders = Bystanders::arrange(&app).await;
    let (updated, dropped, added, untouched) =
        (unique_code(), unique_code(), unique_code(), unique_code());
    let updated_row = app.seed_language(&updated).await;
    let dropped_row = app.seed_language(&dropped).await;
    app.seed_language(&added).await;
    app.seed_language(&untouched).await;
    let key = app
        .seed_key_with(
            "GENERAL.SAVE",
            &[
                (updated_row.language_id, "Save"),
                (dropped_row.language_id, "Guardar"),
            ],
        )
        .await;
    for code in [&updated, &dropped, &added, &untouched] {
        app.warm_catalogue(code).await;
    }

    app.state
        .reference_data
        .replace_resource_values(
            &admin(),
            key.resource_key_id,
            &[
                translation(&updated, "Save changes"),
                translation(&added, "Enregistrer"),
            ],
        )
        .await
        .expect("the replace lands");

    for (code, why) in [
        (&updated, "its text changed"),
        (
            &dropped,
            "its text was retired — and its code is nowhere in the request that retired it",
        ),
        (&added, "it gained text it did not have"),
    ] {
        assert!(
            app.state
                .cache
                .cached_get(&resources_key(code))
                .await
                .is_none(),
            "the replace left {code}'s catalogue cached, and {why}: every reader of it is served \
             the previous translation set for a full TTL (§7)"
        );
    }
    assert!(
        app.state
            .cache
            .cached_get(&resources_key(&untouched))
            .await
            .is_some(),
        "the replace discarded the catalogue of a language it never touched: the union is the \
         body's codes and the previously-live ones, not every live language"
    );
    bystanders.assert_intact(&app).await;
    assert_eq!(
        app.translations_of(key.resource_key_id).await,
        BTreeMap::from([
            (updated.clone(), "Save changes".to_owned()),
            (added.clone(), "Enregistrer".to_owned()),
        ]),
        "the invalidation was right about a write that did not happen"
    );

    app.teardown().await;
}

/// **Retiring an identifier forgets every live language's catalogue** — asserted across two of
/// them (§7).
///
/// The request names no language and the key may have been translated into any of them, so the
/// invalidation is over the whole live set. An implementation that forgot only the first, or only
/// the one that happened to be the default, passes a single-language test and leaves every other
/// language serving a string that no longer exists for a full TTL. Hence two languages, both
/// carrying the key's text, both asserted.
///
/// A **third** live language with no translation of this key is also arranged, and its catalogue is
/// expected to be forgotten as well: the codes come from the repository's live set, not from the
/// key's own values, and this pins that as the deliberate behaviour it is. The forget it must
/// *not* perform is [`Bystanders`]' sibling — a catalogue key for a code no language row uses,
/// which no enumeration of live languages can reach and a namespace sweep would take out.
#[tokio::test]
async fn a_key_retire_forgets_every_live_languages_catalogue() {
    let app = TestApp::new().await;
    let bystanders = Bystanders::arrange(&app).await;
    let (first, second, untranslated) = (unique_code(), unique_code(), unique_code());
    let first_row = app.seed_language(&first).await;
    let second_row = app.seed_language(&second).await;
    app.seed_language(&untranslated).await;
    let key = app
        .seed_key_with(
            "GENERAL.CANCEL",
            &[
                (first_row.language_id, "Cancel"),
                (second_row.language_id, "Cancelar"),
            ],
        )
        .await;
    for code in [&first, &second, &untranslated] {
        app.warm_catalogue(code).await;
    }

    app.state
        .reference_data
        .delete_resource_key(&admin(), key.resource_key_id)
        .await
        .expect("the retire lands");

    for code in [&first, &second] {
        assert!(
            app.state
                .cache
                .cached_get(&resources_key(code))
                .await
                .is_none(),
            "the retire left {code}'s catalogue cached: the string is gone from the database and \
             still served to every reader of that language (§7)"
        );
    }
    assert!(
        app.state
            .cache
            .cached_get(&resources_key(&untranslated))
            .await
            .is_none(),
        "the retire skipped a live language that happened to have no translation of this key: §7 \
         says every live language, and the service does not read the key's values to decide"
    );
    bystanders.assert_intact(&app).await;

    app.teardown().await;
}

/// **A replace that fails partway leaves the previous translations exactly as they were** (D17, §6,
/// §8).
///
/// A replace is up to N updates, N inserts and M retirements, and a partial application is a key
/// whose translation set is neither the old one nor the new one — invisible to the administrator
/// who made the call, and served to every client until somebody notices. The unit of work is what
/// prevents it, and this is the test that would notice the writes leaving it.
///
/// ## Inducing the failure without a hook in `src/`
///
/// The easy inducer proves nothing: an unknown language code is refused by step 2, *before* the
/// first write, so the transaction has nothing to roll back. `tests/languages.rs` documents the
/// technique used instead, and this is its second application:
///
/// 1. the pool holds exactly one connection and its session `lock_timeout` is armed, so a statement
///    that blocks is refused rather than waited on ([`TestApp::arm_the_lock_timeout`]);
/// 2. a second connection takes a row lock on the translation the **second** body entry updates;
/// 3. `rewrite_values` updates in body order, so the first `UPDATE` succeeds against an unlocked
///    row and the second blocks until the timeout refuses it. Step 5's retirement of the dropped
///    language is never reached.
///
/// The plain `SELECT`s in steps 1 to 3 never block on a `FOR UPDATE` under MVCC, so the refusal can
/// only come from one of the two `UPDATE`s — and the assertion on the message keeps that honest,
/// since every other assertion below would pass just as well if the call had failed earlier for
/// some unrelated reason.
///
/// The rollback is then asserted by its **effect**, which is stronger than asserting a `ROLLBACK`
/// was issued: all three previous translations are byte for byte what they were, the row the first
/// `UPDATE` touched still has a `NULL` `updated_on` (a surviving write would have stamped it,
/// CLAUDE rule 6), and the dropped language's text is still live. The cached catalogue is asserted
/// intact for the same reason `tests/languages.rs` asserts it: the forget sits outside the `match`
/// that commits, so a failure returns before it, and a write that never happened must not cost
/// every reader a round trip.
#[tokio::test]
async fn a_replace_that_fails_partway_leaves_the_previous_translations_exactly_as_they_were() {
    let app = TestApp::with_pool_size(1).await;
    app.arm_the_lock_timeout().await;
    let (first, blocked, dropped) = (unique_code(), unique_code(), unique_code());
    let first_row = app.seed_language(&first).await;
    let blocked_row = app.seed_language(&blocked).await;
    let dropped_row = app.seed_language(&dropped).await;
    let key = app
        .seed_key_with(
            "GENERAL.DELETE",
            &[
                (first_row.language_id, "Delete"),
                (blocked_row.language_id, "Eliminar"),
                (dropped_row.language_id, "Supprimer"),
            ],
        )
        .await;
    let before = app.translations_of(key.resource_key_id).await;
    app.warm_catalogue(&first).await;
    let cached_before = app.state.cache.cached_get(&resources_key(&first)).await;
    assert!(
        cached_before.is_some(),
        "arrangement: the catalogue must be cached before the failed replace, or 'still cached' is \
         not a claim"
    );
    let contended = app
        .value_row(key.resource_key_id, blocked_row.language_id)
        .await
        .expect("the second body entry's translation exists");

    let holder = second_connection(&app.schema).await;
    let lock = holder.begin().await.expect("the holding transaction opens");
    lock.execute_unprepared(&format!(
        "SELECT resource_value_id FROM resource_values WHERE resource_value_id = {} FOR UPDATE",
        contended.resource_value_id
    ))
    .await
    .expect("the contended translation is locked");

    let error = app
        .state
        .reference_data
        .replace_resource_values(
            &admin(),
            key.resource_key_id,
            &[
                translation(&first, "Remove"),
                translation(&blocked, "Quitar"),
            ],
        )
        .await
        .expect_err("the second update blocks on the held row and the lock timeout refuses it");

    lock.rollback().await.expect("the holding lock is released");

    assert!(
        matches!(error, AppError::Database(_)),
        "a refused statement is a 500, not a translated 409: {error:?}"
    );
    // Keeps the inducer honest. Every assertion below would pass just as well if the call had
    // failed for some *other* reason before ever reaching the first write — a pool timeout, say —
    // and the test would then be asserting nothing about a rollback. Postgres reports the arranged
    // refusal as 55P03 `canceling statement due to lock timeout`. (Observed while writing this
    // test: `while updating tuple (0,2) in relation "resource_values"` — the second of the three
    // seeded translations, which is the one held, reached after the first update had succeeded.)
    assert!(
        format!("{error:?}").contains("lock timeout"),
        "the failure must be the arranged lock timeout on the second update, not something that \
         went wrong before the first one: {error:?}"
    );
    assert_eq!(
        app.translations_of(key.resource_key_id).await,
        before,
        "the failed replace left the key with a translation set that is neither the old one nor \
         the new one: the first update committed on its own (D17)"
    );
    assert!(
        app.value_row(key.resource_key_id, first_row.language_id)
            .await
            .expect("the first translation is still live")
            .updated_on
            .is_none(),
        "the first update's audit stamp survived the rollback, so it committed: the writes are not \
         in one transaction"
    );
    assert_eq!(
        app.state.cache.cached_get(&resources_key(&first)).await,
        cached_before,
        "the rolled-back replace discarded a cached catalogue: the forget must sit outside the \
         match that commits, so a failure returns before it (§8)"
    );

    app.teardown().await;
}

// === Router tier: the cross-service properties (§7, §14) ========================

/// **A created identifier is in both languages' catalogues on the very next request** (§6, §7,
/// §14).
///
/// The cross-service property, and the one only this tier can state. Two modules are involved and
/// they never call each other: `reference_data::create_resource_key` forgets
/// `i18n:v1:res:{code}` for each code in the body, and `localization::resources` reads it. Nothing
/// in the type system connects them — the key is a `pub(crate)` builder each has its own unit test
/// for — so the only place their agreement is observable is here, over HTTP, with a live store
/// between them.
///
/// The first two `GET`s are the arrangement, not a formality: they are what populate the entries the
/// create must then discard. Against a dead cache the final reads would be misses, would answer
/// correctly, and would pass while asserting nothing whatsoever about invalidation; the explicit
/// cache assertion between them is the line that fails instead.
///
/// Two languages rather than one because §7 gives the create a key **per code in the body**, and a
/// loop that forgot only the first would serve the new string in one language and not the other.
#[tokio::test]
async fn a_created_key_is_visible_in_both_languages_catalogues_on_the_very_next_request() {
    let app = TestApp::new().await;
    let (english, spanish) = (unique_code(), unique_code());
    app.seed_language(&english).await;
    app.seed_language(&spanish).await;
    assert_eq!(app.warm_catalogue(&english).await, json!({}));
    assert_eq!(app.warm_catalogue(&spanish).await, json!({}));

    let created = app
        .as_admin(
            "POST",
            "/api/admin/resource-keys",
            Some(create_body(
                "GENERAL.SAVE",
                &[(&english, "Save"), (&spanish, "Guardar")],
            )),
        )
        .await;

    assert_eq!(
        created.status,
        StatusCode::CREATED,
        "the create must be a 201: {}",
        created.text()
    );
    assert_eq!(
        created.json()["values"],
        json!({ english.clone(): "Save", spanish.clone(): "Guardar" }),
        "the 201 body carries the set that was written, keyed by code: {}",
        created.text()
    );
    for code in [&english, &spanish] {
        assert!(
            app.state
                .cache
                .cached_get(&resources_key(code))
                .await
                .is_none(),
            "the create left {code}'s catalogue cached: the next reader is served a hit that \
             predates the string, and the two reads below would pass on a dead cache without \
             asserting anything (§7)"
        );
    }
    assert_eq!(
        app.catalogue(&english).await,
        json!({ "GENERAL.SAVE": "Save" }),
        "the new string is not in the first catalogue on the very next request"
    );
    assert_eq!(
        app.catalogue(&spanish).await,
        json!({ "GENERAL.SAVE": "Guardar" }),
        "the new string is not in the second catalogue on the very next request"
    );

    app.teardown().await;
}

/// **One replace adds, updates and retires** (§6 steps 4 and 5, §14).
///
/// The body is the whole set, not a patch: a language it names gains or keeps text, and a language
/// it omits loses the text it had. All three transitions in one call, seen where a client sees
/// them — the 200 body and the three catalogues on the next request.
///
/// The retirement is the half that a `PUT` implemented as "upsert what I was given" would get
/// wrong, and it is invisible from the response body of the updated language alone. So the dropped
/// language's catalogue is read back too, and asserted **empty** rather than merely changed: its
/// only string was the one that was retired.
#[tokio::test]
async fn a_replace_adds_updates_and_retires_in_one_call() {
    let app = TestApp::new().await;
    let (updated, dropped, added) = (unique_code(), unique_code(), unique_code());
    let updated_row = app.seed_language(&updated).await;
    let dropped_row = app.seed_language(&dropped).await;
    app.seed_language(&added).await;
    let key = app
        .seed_key_with(
            "GENERAL.SAVE",
            &[
                (updated_row.language_id, "Save"),
                (dropped_row.language_id, "Guardar"),
            ],
        )
        .await;
    for code in [&updated, &dropped, &added] {
        app.warm_catalogue(code).await;
    }

    let replaced = app
        .as_admin(
            "PUT",
            &format!("/api/admin/resource-keys/{}/values", key.resource_key_id),
            Some(replace_body(&[
                (&updated, "Save changes"),
                (&added, "Enregistrer"),
            ])),
        )
        .await;

    assert_eq!(
        replaced.status,
        StatusCode::OK,
        "the replace must be a 200: {}",
        replaced.text()
    );
    assert_eq!(
        replaced.json()["values"],
        json!({ updated.clone(): "Save changes", added.clone(): "Enregistrer" }),
        "the 200 body carries the new set, and the dropped language is absent from it: {}",
        replaced.text()
    );
    assert_eq!(
        app.catalogue(&updated).await,
        json!({ "GENERAL.SAVE": "Save changes" }),
        "the updated language still serves the previous text"
    );
    assert_eq!(
        app.catalogue(&added).await,
        json!({ "GENERAL.SAVE": "Enregistrer" }),
        "the added language does not serve the new text"
    );
    assert_eq!(
        app.catalogue(&dropped).await,
        json!({}),
        "the dropped language still serves a string the replace retired: a PUT is the whole set, \
         not an upsert of the entries it names (§6 step 5)"
    );

    app.teardown().await;
}

/// **A retired identifier's text is gone from every language's catalogue on the next request** —
/// asserted across two of them (§6, §7, §14).
///
/// The wire half of the every-language invalidation the service tier pins on cache keys. Both
/// languages held a translation of the retired key and a translation of a **second** key, which is
/// what makes the assertion "that string is gone" rather than "the catalogue is empty": a
/// retirement that took the whole catalogue with it would satisfy the weaker claim perfectly.
///
/// The values are left in the database on purpose (§6): only the key is soft-deleted, and the
/// catalogue read drops every value whose key is not live. That the strings disappear anyway is the
/// property, and it is a join's behaviour rather than a delete's.
#[tokio::test]
async fn a_retired_keys_text_is_absent_from_every_languages_catalogue_on_the_next_request() {
    let app = TestApp::new().await;
    let (first, second) = (unique_code(), unique_code());
    let first_row = app.seed_language(&first).await;
    let second_row = app.seed_language(&second).await;
    let retiring = app
        .seed_key_with(
            "GENERAL.CANCEL",
            &[
                (first_row.language_id, "Cancel"),
                (second_row.language_id, "Cancelar"),
            ],
        )
        .await;
    app.seed_key_with(
        "GENERAL.SAVE",
        &[
            (first_row.language_id, "Save"),
            (second_row.language_id, "Guardar"),
        ],
    )
    .await;
    for code in [&first, &second] {
        assert!(
            app.warm_catalogue(code).await["GENERAL.CANCEL"].is_string(),
            "arrangement: {code} must serve the string before it is retired"
        );
    }

    let retired = app
        .as_admin(
            "DELETE",
            &format!("/api/admin/resource-keys/{}", retiring.resource_key_id),
            None,
        )
        .await;

    assert_eq!(
        retired.status,
        StatusCode::NO_CONTENT,
        "the retire must be a 204: {}",
        retired.text()
    );
    assert!(
        retired.body.is_empty(),
        "a 204 carries no body at all: {:?}",
        retired.text()
    );
    assert_eq!(
        app.catalogue(&first).await,
        json!({ "GENERAL.SAVE": "Save" }),
        "the first language still serves the retired string"
    );
    assert_eq!(
        app.catalogue(&second).await,
        json!({ "GENERAL.SAVE": "Guardar" }),
        "the second language still serves the retired string: forgetting one catalogue is not \
         forgetting every catalogue (§7)"
    );

    app.teardown().await;
}

// === Router tier: the refusals (§6, §12) ========================================

/// **A body carrying more than a hundred translations is a 422, and writes nothing** (§12).
///
/// The bound exists to stop one request opening a transaction that issues an unbounded number of
/// statements, so it is checked at the **boundary, before any transaction** — and the test that
/// says so is the one asserting nothing was written. Every entry is individually well formed and
/// every language code is distinct, so the count is the only thing wrong with the body; a refusal
/// for any other reason would be a passing test asserting the wrong bound.
///
/// The codes name languages that do not exist, which is deliberate: they are never resolved,
/// because the boundary refuses the body before the service sees it.
#[tokio::test]
async fn a_body_with_more_than_a_hundred_translations_is_422_and_writes_nothing() {
    let app = TestApp::new().await;
    let codes: Vec<String> = (0..=MAX_TRANSLATIONS)
        .map(|index| format!("zz-{index:08x}"))
        .collect();
    let oversized: Vec<(&str, &str)> = codes.iter().map(|code| (code.as_str(), "Save")).collect();

    let refused = app
        .as_admin(
            "POST",
            "/api/admin/resource-keys",
            Some(create_body("GENERAL.SAVE", &oversized)),
        )
        .await;

    assert_eq!(
        refused.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{} translations must be refused at the boundary: {}",
        oversized.len(),
        refused.text()
    );
    assert_eq!(refused.error_code(), "VALIDATION");
    assert_eq!(
        app.key_count().await,
        0,
        "the refused create wrote a key: the entry count is checked before the transaction opens \
         (§12), and a key with no strings is visible to every client of the catalogue"
    );

    app.teardown().await;
}

/// **A translation longer than the cap is a 422, and writes nothing** (§12).
///
/// `resource_values.value` is `text` and takes anything; the bound is the application's, which is
/// what makes it a boundary check rather than a database error surfacing as a 500. One character
/// over, so the test fails if the comparison is ever written the wrong way round — and the language
/// is a real, live one, so nothing but the length can account for the refusal.
#[tokio::test]
async fn a_translation_longer_than_the_cap_is_422_and_writes_nothing() {
    let app = TestApp::new().await;
    let code = unique_code();
    app.seed_language(&code).await;
    let too_long = "x".repeat(MAX_VALUE_CHARS + 1);

    let refused = app
        .as_admin(
            "POST",
            "/api/admin/resource-keys",
            Some(create_body("GENERAL.SAVE", &[(&code, &too_long)])),
        )
        .await;

    assert_eq!(
        refused.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "a {}-character translation must be refused: {}",
        too_long.len(),
        refused.text()
    );
    assert_eq!(refused.error_code(), "VALIDATION");
    assert_eq!(
        app.key_count().await,
        0,
        "the refused create wrote a key: the bound is checked before the transaction opens (§12)"
    );

    app.teardown().await;
}

/// **A create colliding with a live identifier is a 409, and changes nothing** (§6, §11).
///
/// There is no pre-check: the collision surfaces from `ux_resource_keys_key` and is translated,
/// which is the only implementation that is correct under a concurrent create. The refusal must
/// therefore also be a rollback — the second call's transaction had already resolved its languages
/// and would have written its own values.
///
/// The first key's translation is read back afterwards through the catalogue, because "changes
/// nothing" is the half a status-code assertion cannot see: a collision that overwrote the incumbent
/// would still be a 409.
#[tokio::test]
async fn a_create_colliding_with_a_live_key_is_409_and_changes_nothing() {
    let app = TestApp::new().await;
    let code = unique_code();
    app.seed_language(&code).await;
    let first = app
        .as_admin(
            "POST",
            "/api/admin/resource-keys",
            Some(create_body("GENERAL.SAVE", &[(&code, "Save")])),
        )
        .await;
    assert_eq!(
        first.status,
        StatusCode::CREATED,
        "arrangement: the first create must land: {}",
        first.text()
    );
    let incumbent = first.detail_id();

    let collided = app
        .as_admin(
            "POST",
            "/api/admin/resource-keys",
            Some(create_body("GENERAL.SAVE", &[(&code, "Store")])),
        )
        .await;

    assert_eq!(
        collided.status,
        StatusCode::CONFLICT,
        "a second live key with the same spelling must be a 409, not a 500 naming an index: {}",
        collided.text()
    );
    assert_eq!(collided.error_code(), "CONFLICT");
    assert_eq!(
        app.key_count().await,
        1,
        "the refused create left a second key behind: the insert is refused by \
         ux_resource_keys_key and the transaction rolls back"
    );
    assert_eq!(
        app.translations_of(incumbent).await,
        BTreeMap::from([(code.clone(), "Save".to_owned())]),
        "the collision changed the incumbent's text: a 409 is a refusal, not an upsert"
    );

    app.teardown().await;
}

// === Each success body, spelled out where a reviewer will read it (§14) =========
//
// Why a snapshot on top of assertions that already compare whole bodies, why
// `assert_snapshot!` on the body **string** rather than `assert_json_snapshot!` on a parsed
// `Value`, why the literal is inline rather than in a `snapshots/` directory, and why it is written
// by hand rather than accepted from a diff: all four are argued in `tests/i18n.rs`, in the block
// above `the_language_list_success_body_is_the_pinned_wire_shape` ("Property 9"). **Read it
// there.** The `Value` clause is the load-bearing one for the listing below in particular: a round
// trip through `serde_json::Value` sorts object keys alphabetically, and `{"data":…,"totalCount":…}`
// would come back out of that in the same order by luck rather than by contract, which is a test
// that agrees with the wrapper for the wrong reason.
//
// **The wrapper is pinned twice, and deliberately.** `src/core/dtos/page.rs` already pins these bytes at
// the DTO tier — including that the key set is exactly `["data","totalCount"]` and nothing the
// client sent comes back — over a hand-built `DataTable`. The claim below is a different one: the
// same shape **over the wire, out of the real router, built from rows a real Postgres counted and
// paginated**. A `DataTable` whose `total_count` never reached the wrapper, or an axum `Json`
// response that wrapped the wrapper, would pass there and fail here. Neither literal makes the
// other redundant; the DTO one is where a wrapper change is argued, this one is where it is felt.
//
// **The one 204 is not snapshotted, and that is not an omission.**
// `DELETE /api/admin/resource-keys/{id}` answers 204 with an empty body (§14) — nothing to pin, and
// `a_retired_key_disappears_from_every_catalogue_at_once` already asserts the body is empty.
//
// **What is redacted:** the `id`, and nothing else. [`redact_ids`] says what that costs.

/// Replaces each sequence-assigned `id` in a response body with a fixed marker.
///
/// `ResourceKeyDetail` carries the id because it is the address `PUT …/{id}/values` and
/// `DELETE …/{id}` are written against (§14), and it is the one value in these bodies no fixture
/// chose: it comes from the table's identity sequence. Each test runs in its own migrated schema
/// (D26), so the numbers are in fact reproducible — but only for as long as nobody seeds one more
/// arrangement row, and a snapshot diff reading `2` → `3` is noise in the one artifact whose entire
/// value is that every line of its diff means something.
///
/// The needle is the exact bytes the body is expected to carry, `"id":{n},`, which is what keeps
/// this from hiding the shape along with the value:
///
/// - a **renamed** field (`id` → `resourceKeyId`) does not match, so the new name reaches the
///   snapshot;
/// - a **re-typed** field (`2` → `"2"`) does not match, so the quotes reach the snapshot;
/// - a **moved** field — `id` after `key` rather than before it — has no trailing comma and does
///   not match;
/// - and that same trailing comma is why `"id":1,` cannot eat the leading `1` of `"id":11,`.
///
/// Each replacement asserts it matched exactly once, so a needle that stopped matching fails here
/// with the body rather than silently leaving an un-redacted id in the literal.
///
/// **What it can no longer catch is the value.** A listing that paired the right `key` with the
/// wrong row's id would produce a byte-identical snapshot. So every caller below asserts the id by
/// value in the same test, against the seeded row or the id the request was addressed at — which is
/// `tests/auth.rs`'s convention for the same problem, and testing.md's instruction: snapshot the
/// shape, assert the volatile values separately.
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

/// `GET /api/admin/resource-keys`' 200 body, byte for byte — the paged wrapper on the wire (§14).
///
/// This route had no router-tier test before this one: every other assertion about the listing in
/// this file calls `list_resource_keys` and reads a `DataTable`, which never meets `Page` at all. So
/// the literal below is the **first** statement anywhere that the wrapper a client parses is the
/// wrapper the DTO describes.
///
/// The arrangement exists to make each of its parts say something a smaller one could not:
///
/// - **`totalCount` is 3 while `data` holds 2.** A wrapper that reported `data.len()` — the easy
///   mistake, and the one that silently breaks every pager — is a one-character diff here. Three
///   keys are seeded and `pageSize=2` cuts the page.
/// - **The order is `CANCEL`, `DELETE`, and `SAVE` is on the next page**, though they are seeded
///   `SAVE`, `CANCEL`, `DELETE`. That is §6's `ORDER BY key ASC` and not insertion order. The three
///   differ at the character after a shared `GENERAL.` prefix, so the ordering is the same under
///   any database collation — a snapshot that turned on `datcollate` would be a snapshot of this
///   machine.
/// - **`GENERAL.CANCEL`'s `values` is `{}`, not `null` and not absent.** A key with no live
///   translations is a legitimate state (`ResourceKeyDetail::values` says so), and an empty
///   `BTreeMap` serializes to an empty object — a client can iterate it without a null check.
/// - **`GENERAL.DELETE` carries three**, seeded `pt-br`, `de`, `en` and returned `de`, `en`,
///   `pt-br`: the `BTreeMap` orders them, so two responses for one key are byte-identical and the
///   entry is cacheable at all. One translation could not show that; three can.
/// - **`Löschen` is UTF-8 on the wire**, not a `\u` escape.
#[tokio::test]
async fn the_paged_listings_success_body_is_the_pinned_wire_shape() {
    let app = TestApp::new().await;
    let german = app.seed_language("de").await;
    let english = app.seed_language("en").await;
    let brazilian = app.seed_language("pt-br").await;
    app.seed_key_with("GENERAL.SAVE", &[(english.language_id, "Save")])
        .await;
    let cancel = app.seed_key("GENERAL.CANCEL").await;
    let delete = app
        .seed_key_with(
            "GENERAL.DELETE",
            &[
                (brazilian.language_id, "Excluir"),
                (german.language_id, "Löschen"),
                (english.language_id, "Delete"),
            ],
        )
        .await;

    let listed = app
        .as_admin(
            "GET",
            "/api/admin/resource-keys?pageIndex=0&pageSize=2",
            None,
        )
        .await;

    assert_eq!(
        listed.status,
        StatusCode::OK,
        "the snapshot below must be of a success body: {}",
        listed.text()
    );
    assert_eq!(
        listed.json()["data"][0]["id"],
        json!(cancel.resource_key_id),
        "the first element must be the row the ordering puts first — the redaction below can no \
         longer say which row is which, so these two lines do"
    );
    assert_eq!(
        listed.json()["data"][1]["id"],
        json!(delete.resource_key_id),
        "the second element must be the row the ordering puts second"
    );
    insta::assert_snapshot!(
        redact_ids(&listed.text(), &[cancel.resource_key_id, delete.resource_key_id]),
        @r###"{"data":[{"id":<id>,"key":"GENERAL.CANCEL","values":{}},{"id":<id>,"key":"GENERAL.DELETE","values":{"de":"Löschen","en":"Delete","pt-br":"Excluir"}}],"totalCount":3}"###
    );

    app.teardown().await;
}

/// `POST /api/admin/resource-keys`' 201 body, byte for byte (§12, §14, Amendment 2).
///
/// The request and the response disagree about the shape of a translation set, and this literal is
/// where that is visible. **In** goes Amendment 2's wire form — an *array* of `{lang, value}`
/// objects, ordered as the client happened to write them, `pt-br` first. **Out** comes an *object*
/// keyed by code and sorted by it. That asymmetry is deliberate (an array is the only form that can
/// carry a duplicate `lang` far enough to be refused as one; a map is the only form a client can
/// index) and it is not written down anywhere a client reads except here.
///
/// The body is echoed back with an id rather than re-fetched, so this also pins that the 201 names
/// the row that was just written — nothing else in the create path would notice if it answered with
/// the request instead.
#[tokio::test]
async fn the_created_identifiers_success_body_is_the_pinned_wire_shape() {
    let app = TestApp::new().await;
    app.seed_language("de").await;
    app.seed_language("en").await;
    app.seed_language("pt-br").await;

    let created = app
        .as_admin(
            "POST",
            "/api/admin/resource-keys",
            Some(create_body(
                "GENERAL.DELETE",
                &[("pt-br", "Excluir"), ("de", "Löschen"), ("en", "Delete")],
            )),
        )
        .await;

    assert_eq!(
        created.status,
        StatusCode::CREATED,
        "the snapshot below must be of a success body: {}",
        created.text()
    );
    assert_eq!(
        app.translations_of(created.detail_id()).await,
        BTreeMap::from([
            ("de".to_owned(), "Löschen".to_owned()),
            ("en".to_owned(), "Delete".to_owned()),
            ("pt-br".to_owned(), "Excluir".to_owned()),
        ]),
        "the id in the body must address the row that was written — the redaction below can no \
         longer say so, so this line does"
    );
    insta::assert_snapshot!(
        redact_ids(&created.text(), &[created.detail_id()]),
        @r###"{"id":<id>,"key":"GENERAL.DELETE","values":{"de":"Löschen","en":"Delete","pt-br":"Excluir"}}"###
    );

    app.teardown().await;
}

/// `PUT /api/admin/resource-keys/{id}/values`' 200 body, byte for byte (§12, §14).
///
/// The same shape as the create's 201, which is the point of pinning both: §14 gives the replace no
/// body of its own, and a client that had to parse two answers to one question would be paying for
/// a divergence nobody chose.
///
/// What the replace adds over the create is the **absence**. The key is seeded with three
/// translations and the body names two, so `pt-br` is retired — and the proof is that it is simply
/// not in the literal below. A response that reported the pre-replace set, or that merged rather
/// than replaced, would show a third pair here. `de` is corrected in place and `en` is resubmitted
/// unchanged, so all three of §6's outcomes — update, keep, retire — are in one body.
#[tokio::test]
async fn the_replaced_translation_sets_success_body_is_the_pinned_wire_shape() {
    let app = TestApp::new().await;
    let german = app.seed_language("de").await;
    let english = app.seed_language("en").await;
    let brazilian = app.seed_language("pt-br").await;
    let seeded = app
        .seed_key_with(
            "GENERAL.DELETE",
            &[
                (german.language_id, "Loeschen"),
                (english.language_id, "Delete"),
                (brazilian.language_id, "Excluir"),
            ],
        )
        .await;

    let replaced = app
        .as_admin(
            "PUT",
            &format!("/api/admin/resource-keys/{}/values", seeded.resource_key_id),
            Some(replace_body(&[("en", "Delete"), ("de", "Löschen")])),
        )
        .await;

    assert_eq!(
        replaced.status,
        StatusCode::OK,
        "the snapshot below must be of a success body: {}",
        replaced.text()
    );
    assert_eq!(
        replaced.detail_id(),
        seeded.resource_key_id,
        "the replace must answer with the row it was addressed at — the redaction below can no \
         longer say so, so this line does"
    );
    insta::assert_snapshot!(
        redact_ids(&replaced.text(), &[seeded.resource_key_id]),
        @r###"{"id":<id>,"key":"GENERAL.DELETE","values":{"de":"Löschen","en":"Delete"}}"###
    );

    app.teardown().await;
}
