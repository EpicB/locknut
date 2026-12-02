//! **Languages, both tiers** — the four administrator write paths and the two public reads they
//! invalidate (reference-data-crud technical-spec §6, §7, §12, §14, §17; tasks.md box 19). **Bare
//! `§` references in this file are to that spec.**
//!
//! Ten router-tier properties and five service-tier ones, all in one binary. The reason they share
//! a binary rather than joining `tests/reference_data.rs` and `tests/reference_data_service.rs`
//! beside their lookup counterparts is the whole of the next section, and it is the only reason:
//! nothing about a language write is *conceptually* far from a lookup write.
//!
//! ## Why a third file: `i18n:v1:langs` has no variable segment
//!
//! Both lookup suites build their Redis isolation on `lookup:v1:{type}`'s last segment — every test
//! invents a category, so no two tests, binaries or runs can share a key. `tests/reference_data.rs`
//! says so in as many words, and adds that `i18n:v1:langs` "cannot be made unique per test and …
//! a parallel binary could poison it".
//!
//! Every language write in §7's map forgets exactly that key, and the property this box exists to
//! pin — a create visible in the public list on the **very next** request — is only assertable
//! against a **live** cache holding it. So the key cannot be avoided and cannot be uniquified. What
//! is left is to serialize: [`LANGUAGE_LIST_LOCK`] is taken by every test here that reads or
//! invalidates `i18n:v1:langs`, and acquiring it also **clears the key**, so no test inherits a
//! body describing a schema that has since been dropped.
//!
//! A process-wide lock is only sufficient if every writer of that key is in this process. That is
//! what forces one file: split across two binaries, the same tests would need a lock the process
//! boundary cannot provide. Today the residue is small and worth stating plainly —
//!
//! - `tests/i18n.rs` points at a **dead** Redis and writes nothing anywhere;
//! - `tests/reference_data.rs` drives lookups only, and its bystander keys deliberately avoid
//!   `i18n:v1:langs` for exactly this reason;
//! - `tests/reference_data_service.rs` plants `i18n:v1:res:{unique}` and never the list key.
//!
//! — so this binary is the only live writer of `i18n:v1:langs` in the suite. **Two concurrent
//! `cargo test` runs against one Redis would still collide**, as would a future binary that drove a
//! language write against a live cache. That is a real hole, not a covered one; the fix if it ever
//! bites is a `pg_advisory_xact_lock` on the shared test database, which is cross-process where a
//! `Mutex` is not.
//!
//! Catalogue keys need none of this: `i18n:v1:res:{code}` puts the code last, and [`unique_code`]
//! invents one per test from the clock, the pid and a counter.
//!
//! ## Postgres: a private schema per test (D26)
//!
//! The harness of `tests/auth.rs`, `tests/i18n.rs` and both lookup suites, for D26's reason:
//! `AppState.db` is a [`RepositoryFactory`] over a *pooled* connection, so a test transaction is
//! invisible to the router and every fixture write would land outside the rollback. Each test gets
//! [`ConnectOptions::set_schema_search_path`] to a per-run name, `CREATE SCHEMA`, [`Migrator::up`]
//! inside it, `DROP SCHEMA … CASCADE` at the end, plus a sweep of any same-prefix schema older than
//! [`STALE_SCHEMA_SECS`] so a panicking test self-heals on the next run. `seaql_migrations` lands in
//! the private schema too, so **`public` stays at zero applied migrations** — which
//! `tests/migrations.rs` asserts and would notice.
//!
//! No migration seeds a language, so every schema starts with an empty `languages` table and an
//! empty public list. That is what lets a test assert on the *whole* list rather than on membership.
//!
//! ## The two tiers, and why both are here
//!
//! The **router tier** drives the real router `startup::build` assembles: the guard matrix over the four
//! new administrator paths, and the four cross-tier properties the box names — a create visible in
//! the list at once, a retirement making the catalogue 404 at once, a retire-then-recreate yielding
//! an empty one, and 409 on a colliding code. Only this tier can show that the key the
//! reference-data service *forgets* is the key the localization service *reads*: two services, two
//! modules, one string constant that is `pub(crate)` to both and spelled from a literal here.
//!
//! The **service tier** calls `state.reference_data` — the same instance the router holds — for
//! §7's four language rows, each asserting the forget hit exactly its own keys and no others
//! ([`Bystanders`]), and for the one assertion inherited from box 16: a `set_default_language`
//! whose transaction **rolls back** must leave `i18n:v1:langs` cached. Box 16 reported that
//! assertion as having no referent on the lookup side, every lookup write being a single statement
//! under autocommit; `set_default_language` is the one path in the slice that opens a
//! [`UnitOfWork`], and its forget sits outside the `match` that commits or rolls back. It is
//! discharged here — see that test for how the rollback is induced without a test hook in `src/`.
//!
//! ## Two behaviours pinned as they are, not as they ought to be
//!
//! `retiring_the_default_language_leaves_the_process_with_no_default` records what the code does
//! today. §6 permits it, `ux_languages_single_default` is partial over live rows so nothing refuses
//! it, and §18 reports the absence of a rule as a gap. If a rule ever lands, that test changes with
//! it — deliberately, and visibly.
//!
//! Likewise `a_default_transition_leaves_exactly_one_default_and_repeating_it_changes_nothing`
//! pins the **success** of a repeated nomination. Two *concurrent* transitions are a different
//! story the service's own contract already tells: the loser's `UPDATE` is refused by
//! `ux_languages_single_default` and surfaces as a 409 that §14's table does not list. Nothing here
//! races two callers, so nothing here asserts it.
//!
//! [`ConnectOptions::set_schema_search_path`]: sea_orm::ConnectOptions::set_schema_search_path
//! [`RepositoryFactory`]: rust_backend::infrastructure::persistence::RepositoryFactory
//! [`UnitOfWork`]: rust_backend::infrastructure::persistence::UnitOfWork

mod common;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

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
use tokio::sync::{Mutex, MutexGuard};
use tower::ServiceExt;

use rust_backend::core::entities::{language, resource_key, resource_value, user};
use rust_backend::core::enums::UserRole;
use rust_backend::core::language_code::LanguageCode;
use rust_backend::core::settings::error::AppError;
use rust_backend::infrastructure::persistence::Q;
use rust_backend::migrations::Migrator;
use rust_backend::web::extensions::jwt;
use rust_backend::web::middlewares::current_user::{AdminActor, CurrentUser};
use rust_backend::web::startup::{self, AppState};

// === Fixture values ============================================================

/// The name every per-test schema starts with, and the sweep's `LIKE` pattern.
const SCHEMA_PREFIX: &str = "test_languages_";

/// How old a leftover schema must be before the sweep drops it. Longer than a whole `cargo test`
/// run, so a concurrently running suite's live schema is never taken out from under it; short
/// enough that the next run cleans up after a crashed one.
const STALE_SCHEMA_SECS: u64 = 600;

/// The fixed key §7 gives the public language list, spelled out rather than imported.
///
/// `LANGUAGES_CACHE_KEY` is `pub(crate)` to the localization service — the right visibility, and
/// invisible from an integration binary anyway. Spelling it here is also what keeps the assertion
/// honest: this suite asserts from *outside* that the documented key is the one the store actually
/// holds, and importing the builder would make that circular. The two services' own tests pin the
/// literal from the inside; a `v1` bump has to be made here too, which is a compile-clean change
/// this suite catches on its next run.
const LANGUAGES_KEY: &str = "i18n:v1:langs";

/// The literal part of the catalogue key (§7). The code goes last, which is what makes it
/// isolatable per test and redactable from a log line.
const RESOURCES_NAMESPACE: &str = "i18n:v1:res:";

/// The literal part of the lookup key (§7) — a different family entirely, and this suite's
/// foreign [`Bystanders`] entry.
const LOOKUPS_NAMESPACE: &str = "lookup:v1:";

/// The lifetime of every token this suite mints. Long enough that no test can outrun it, short
/// enough to be obviously a test value; the expiry path belongs to `tests/auth.rs`.
const TOKEN_TTL_MINUTES: i64 = 15;

/// The account each test seeds as an administrator, and the one every successful write below acts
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

/// The actor the service-tier writes below are performed by. A concrete id rather than an anonymous
/// session, because `add` and `update` stamp `created_by` / `updated_by` from it (CLAUDE rule 6).
const ADMIN_ACTOR: i64 = 7;

/// How long a blocked statement waits before Postgres refuses it, as
/// [`TestApp::arm_the_lock_timeout`] sets it. Long enough that no scheduling hiccup fires it by
/// accident, short enough that the one test using it costs a quarter of a second.
const LOCK_TIMEOUT: &str = "250ms";

/// Serializes every test that reads or invalidates [`LANGUAGES_KEY`] (module docs).
///
/// `tokio::sync::Mutex` rather than `std::sync::Mutex` because the guard is held across `await`
/// points — every assertion in the critical section is an HTTP request or a Redis round trip. It
/// also does not poison, so a panicking test releases it and the rest of the file still runs
/// rather than deadlocking behind the failure.
static LANGUAGE_LIST_LOCK: Mutex<()> = Mutex::const_new(());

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
///
/// `zz-xxxxxxxx`: two ASCII letters, a hyphen and an eight-character alphanumeric subtag, which is
/// §11's grammar at its widest, eleven of the column's sixteen characters, and already lower case
/// so `LanguageCode` folds nothing.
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
/// `into_make_service_with_connect_info` (`main.rs`), which `oneshot` does not run. A router-tier
/// request without it is not the request the server would see, so it is installed here too.
fn test_source() -> SocketAddr {
    SocketAddr::new(
        "2001:db8::1"
            .parse()
            .expect("a valid documentation address"),
        54_321,
    )
}

/// A well-formed create body — every field inside §12's bounds — so a test that is about one thing
/// states only that thing.
fn create_body(code: &str, name: &str, is_rtl: bool) -> String {
    json!({ "code": code, "name": name, "isRtl": is_rtl }).to_string()
}

/// A well-formed edit body, for the same reason. It carries no `code` and no `isDefault`: the
/// first is immutable (§16 decision 4) and the second moves only through `PUT …/default`
/// (§16 decision 3), and `deny_unknown_fields` makes either a 422.
fn update_body(name: &str, is_rtl: bool) -> String {
    json!({ "name": name, "isRtl": is_rtl }).to_string()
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
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_languages\_%'",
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

    /// The `code` of every entry in a language list that holds the default flag.
    ///
    /// A `Vec` rather than an `Option` on purpose: "exactly one default" is a claim about the
    /// **count**, and a helper that returned the first match would pass just as happily against two.
    fn default_codes(&self) -> Vec<String> {
        self.json()
            .as_array()
            .unwrap_or_else(|| panic!("the language list is an array: {}", self.text()))
            .iter()
            .filter(|entry| entry["isDefault"] == json!(true))
            .map(|entry| {
                entry["code"]
                    .as_str()
                    .unwrap_or_else(|| panic!("every entry carries its code: {}", self.text()))
                    .to_owned()
            })
            .collect()
    }
}

/// One test's world: a private migrated schema, the real router over it, a **live** cache, and two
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
    /// A migrated private schema, the assembled router over it against a live cache, and the two
    /// seeded accounts.
    async fn new() -> Self {
        Self::with_pool_size(4).await
    }

    /// As [`new`](Self::new), with the connection pool's ceiling chosen by the caller.
    ///
    /// Only `a_set_default_that_rolls_back_leaves_the_language_list_cached` passes anything but the
    /// default: it needs `SET lock_timeout` to apply to the connection the service will actually
    /// use, and a pool of one is the only arrangement in which "the connection" is a well-defined
    /// phrase.
    ///
    /// One connection serves as both admin and application pool: `SET search_path` to a schema that
    /// does not exist yet is legal in Postgres, so the pool can be opened before the `CREATE SCHEMA`
    /// its own connection then runs (`tests/auth.rs`).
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
            ordinary_token: String::new(),
        };

        let administrator = app.seed_account(ADMIN_EMAIL, UserRole::Admin).await;
        let member = app.seed_account(ORDINARY_EMAIL, UserRole::User).await;
        app.admin_token = app.token(administrator, UserRole::Admin);
        app.ordinary_token = app.token(member, UserRole::User);

        app
    }

    /// Takes [`LANGUAGE_LIST_LOCK`] and clears [`LANGUAGES_KEY`], returning the guard.
    ///
    /// **Bind the result to a named variable.** `let _ = app.lock_language_list().await;` drops the
    /// guard immediately and silently unserializes the test; `let _list_lock = …` holds it to the
    /// end of the scope, which is what every caller below does.
    ///
    /// The clear is half the point. The key survives a test by its 300-second TTL, so without it a
    /// test could open against a body listing the languages of a schema that has already been
    /// dropped — and the arrangement guards would then be asserting on somebody else's state.
    async fn lock_language_list(&self) -> MutexGuard<'static, ()> {
        let guard = LANGUAGE_LIST_LOCK.lock().await;
        self.state.cache.cached_forget(LANGUAGES_KEY).await;
        guard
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
    /// Out of band by necessity: registration always writes `UserRole::User` and no endpoint in this
    /// slice changes a role, so an account that genuinely *is* an administrator has to be written
    /// rather than obtained.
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
            chrono::Duration::minutes(TOKEN_TTL_MINUTES),
        )
        .expect("signing a test token succeeds")
    }

    /// Writes one live language through the repository the router itself reads with — so the audit
    /// columns are stamped by `add` and never here (CLAUDE rule 6), and no fixture names
    /// `is_deleted` (CLAUDE rule 5).
    ///
    /// `code` must already be lower case: `ck_languages_code_lowercase` is a database check and a
    /// fixture is not the place to discover it (`tests/i18n_schema.rs` owns that assertion). At most
    /// one row per schema may carry `is_default`, because `ux_languages_single_default` is a partial
    /// unique index over the live rows that set it.
    async fn seed_language(
        &self,
        code: &str,
        name: &str,
        is_rtl: bool,
        is_default: bool,
    ) -> language::Model {
        self.state
            .db
            .repository::<language::Entity>(&common::anonymous_session())
            .add(language::ActiveModel {
                code: Set(code.to_owned()),
                name: Set(name.to_owned()),
                is_rtl: Set(is_rtl),
                is_default: Set(is_default),
                ..Default::default()
            })
            .await
            .expect("the language inserts")
    }

    /// Writes one identifier and its text for `language_id`, in the given order.
    ///
    /// Both of `resource_values`' foreign keys are `NOT NULL`, so the key row is created before the
    /// translation that points at it. Identifiers are global rather than per language
    /// (`ux_resource_keys_key`), and each schema here is private, so no two tests can collide.
    async fn seed_strings(&self, language_id: i64, strings: &[(&str, &str)]) {
        let session = common::anonymous_session();
        let keys = self.state.db.repository::<resource_key::Entity>(&session);
        let values = self.state.db.repository::<resource_value::Entity>(&session);

        for (key, text) in strings {
            let row = keys
                .add(resource_key::ActiveModel {
                    key: Set((*key).to_owned()),
                    ..Default::default()
                })
                .await
                .expect("the resource key inserts");

            values
                .add(resource_value::ActiveModel {
                    language_id: Set(language_id),
                    resource_key_id: Set(row.resource_key_id),
                    value: Set((*text).to_owned()),
                    ..Default::default()
                })
                .await
                .expect("the translation inserts");
        }
    }

    /// The **live** language with that code, or `None` — through the repository, so D16's filter
    /// applies and a retired row reads as absent (CLAUDE rule 5).
    async fn language_row(&self, code: &str) -> Option<language::Model> {
        self.state
            .db
            .repository::<language::Entity>(&common::anonymous_session())
            .get_single(Q::<language::Entity>::new().filter(language::Column::Code.eq(code)))
            .await
            .expect("the language read-back succeeds")
    }

    /// Every live language holding the default flag, by code, in no particular order.
    ///
    /// The database-side counterpart of [`Response::default_codes`], and a `Vec` for the same
    /// reason: "exactly one" is a claim about the count.
    async fn default_rows(&self) -> Vec<String> {
        self.state
            .db
            .repository::<language::Entity>(&common::anonymous_session())
            .get_list(Q::<language::Entity>::new().filter(language::Column::IsDefault.eq(true)))
            .await
            .expect("the default read-back succeeds")
            .into_iter()
            .map(|row| row.code)
            .collect()
    }

    /// How many live translations point at `language_id` — the count that makes "retirement does not
    /// cascade" a claim about rows rather than about an absence of code.
    async fn translation_count(&self, language_id: i64) -> u64 {
        self.state
            .db
            .repository::<resource_value::Entity>(&common::anonymous_session())
            .count(
                Q::<resource_value::Entity>::new()
                    .filter(resource_value::Column::LanguageId.eq(language_id)),
            )
            .await
            .expect("the translation count succeeds")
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

/// The two cache entries a language write must leave **alone**, and the reason "exactly its own
/// keys" is a testable claim rather than an aspiration.
///
/// §7 gives every language write one key, and the retire two. "Exactly" has a second half that a
/// suite usually forgets: a write that discarded the whole key space would satisfy "the list is
/// gone" perfectly. So each invalidation test plants two survivors first and asserts they are still
/// there afterwards:
///
/// - **A sibling**, `i18n:v1:res:{another language}` — the *same* family, differing only in the
///   final segment. This is what a pattern delete (`SCAN i18n:v1:*`) would take out, and it is the
///   sharpest of the two on the retire path, where forgetting one catalogue is correct and
///   forgetting every catalogue is not. Warmed through the public read rather than planted, so it is
///   a genuine entry the production path wrote.
/// - **A foreigner**, `lookup:v1:{category}` — a different family entirely, standing in for every
///   key in the store that is not localization's. A `FLUSHDB` in an invalidation path is absurd
///   until somebody writes one; the rate limiter's `rl:` counters live in the same store, and
///   clearing those under an attack in progress is the failure this guards against.
struct Bystanders {
    /// `i18n:v1:res:{sibling code}`, and the language row it belongs to.
    sibling: String,
    /// `lookup:v1:{category}`.
    foreign: String,
}

impl Bystanders {
    /// Warms a second language's catalogue and an unrelated lookup category through the router,
    /// asserting both are cached before the act — a survivor that was never there survives
    /// everything.
    async fn arrange(app: &TestApp) -> Self {
        let code = unique_code();
        let row = app.seed_language(&code, "Bystander", false, false).await;
        app.seed_strings(row.language_id, &[("bystander.title", "Bystander")])
            .await;
        let catalogue = app.get(&format!("/api/resources/{code}")).await;
        assert_eq!(
            catalogue.status,
            StatusCode::OK,
            "arrangement: the sibling catalogue must read: {}",
            catalogue.text()
        );
        let sibling = format!("{RESOURCES_NAMESPACE}{code}");

        let category = unique_category();
        let listed = app.get(&format!("/api/lookups/{category}")).await;
        assert_eq!(
            listed.status,
            StatusCode::OK,
            "arrangement: the foreign category must read: {}",
            listed.text()
        );
        let foreign = format!("{LOOKUPS_NAMESPACE}{category}");

        assert!(
            app.state.cache.cached_get(&sibling).await.is_some(),
            "arrangement: the sibling catalogue must be cached before the act, or its survival \
             proves nothing"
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
        assert!(
            app.state.cache.cached_get(&self.sibling).await.is_some(),
            "the write discarded another language's catalogue: §7 names one code, and every other \
             language's readers now pay for a write that had nothing to do with them"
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

// === Router tier: the administrator matrix (§9) =================================

/// **No credential at all is 401 on every administrator language path** — not 403, and above all
/// not 500.
///
/// The four language routes are new mountings, and this is the tier that can tell a route inside
/// `admin_guarded` from one that merely looks like it. The failure mode is invisible from the call
/// site: `require_role` answers a request with no identity in its extensions with a coarse 500
/// (`missing_guard_fault`), deliberately, so that a route which named `CurrentUser` without the
/// authentication layer fails loudly. That means the two layers composed in the wrong order — role
/// outside authentication — give **500 where 401 belongs**, while the router still type-checks.
///
/// The arranged row is live and the bodies are valid, so nothing but the missing credential can
/// account for the refusal — and the row is re-read afterwards to show that a refused write is also
/// a write that did not happen.
#[tokio::test]
async fn no_credential_is_401_on_every_administrator_language_path() {
    let app = TestApp::new().await;
    let code = unique_code();
    app.seed_language(&code, "Zulu", false, false).await;

    for (method, path, body) in [
        (
            "POST",
            "/api/admin/languages".to_owned(),
            Some(create_body(&unique_code(), "Another", false)),
        ),
        (
            "PUT",
            format!("/api/admin/languages/{code}"),
            Some(update_body("Renamed", true)),
        ),
        ("DELETE", format!("/api/admin/languages/{code}"), None),
        ("PUT", format!("/api/admin/languages/{code}/default"), None),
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

    let after = app.language_row(&code).await;
    assert_eq!(
        after.map(|row| (row.name, row.is_rtl, row.is_default)),
        Some(("Zulu".to_owned(), false, false)),
        "a refused write must also be a write that did not happen"
    );

    app.teardown().await;
}

/// **An ordinary credential is 403 on every administrator language path** (§9, security §4 [HARD]).
///
/// The account is real, live and holds a *valid* token, so the only thing standing between it and
/// the row is the role check — which is the distinction 401 and 403 exist to draw. The role is read
/// from the account row rather than from the token's claim (D28), so this cannot be defeated by
/// signing a different one.
#[tokio::test]
async fn an_ordinary_credential_is_403_on_every_administrator_language_path() {
    let app = TestApp::new().await;
    let code = unique_code();
    app.seed_language(&code, "Zulu", false, false).await;

    for (method, path, body) in [
        (
            "POST",
            "/api/admin/languages".to_owned(),
            Some(create_body(&unique_code(), "Another", false)),
        ),
        (
            "PUT",
            format!("/api/admin/languages/{code}"),
            Some(update_body("Renamed", true)),
        ),
        ("DELETE", format!("/api/admin/languages/{code}"), None),
        ("PUT", format!("/api/admin/languages/{code}/default"), None),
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

    let after = app.language_row(&code).await;
    assert_eq!(
        after.map(|row| (row.name, row.is_rtl, row.is_default)),
        Some(("Zulu".to_owned(), false, false)),
        "a refused write must also be a write that did not happen"
    );

    app.teardown().await;
}

// === Router tier: the four cross-tier properties ================================

/// **A created language is in the public list on the very next request** (§6, §7, §14) — and it is
/// **not** the default.
///
/// The cross-service property, and the one this binary's whole locking apparatus exists for. Two
/// modules are involved and they never call each other: `reference_data::create_language` forgets
/// `i18n:v1:langs`, and `localization::languages` reads it. Nothing in the type system connects the
/// two — the key is a `pub(crate)` constant each has its own unit test for — so the only place
/// their agreement is observable is here, over HTTP, with a live store between them.
///
/// The first `GET` is the arrangement, not a formality: it is what populates the entry the create
/// must then discard. Against a dead cache the final read would be a miss, would answer correctly,
/// and would pass while asserting nothing whatsoever about invalidation; the explicit cache
/// assertion after it is the line that fails instead.
///
/// The 201 body carries `isDefault: false` on a create into an **empty** table, which is the wire
/// half of §16 decision 3: the flag moves only through `PUT …/default`, so not even the first
/// language becomes the default by existing. The unit tier pins the active model that omits it;
/// this pins what a client sees.
#[tokio::test]
async fn a_created_language_is_visible_in_the_public_list_on_the_very_next_request() {
    let app = TestApp::new().await;
    let _list_lock = app.lock_language_list().await;
    let code = unique_code();

    let before = app.get("/api/languages").await;
    assert_eq!(
        before.status,
        StatusCode::OK,
        "the empty list is an answer, not an error: {}",
        before.text()
    );
    assert_eq!(before.text(), "[]", "arrangement: the schema starts empty");
    assert_eq!(
        app.state.cache.cached_get(LANGUAGES_KEY).await.as_deref(),
        Some("[]"),
        "arrangement: the empty list must be cached before the create, or the assertion below is \
         vacuous"
    );

    let created = app
        .send(
            "POST",
            "/api/admin/languages",
            Some(&app.admin_token),
            Some(create_body(&code, "Zulu", false)),
        )
        .await;

    assert_eq!(
        created.status,
        StatusCode::CREATED,
        "a create answers 201: {}",
        created.text()
    );
    assert_eq!(
        created.json(),
        json!({ "code": code, "name": "Zulu", "isRtl": false, "isDefault": false }),
        "a create never makes a default, not even into an empty table (§16 decision 3)"
    );

    let listed = app.get("/api/languages").await;

    assert_eq!(listed.status, StatusCode::OK);
    assert_eq!(
        listed.json(),
        json!([{ "code": code, "name": "Zulu", "isRtl": false, "isDefault": false }]),
        "the new language must be in the list on the very next request — the cached `[]` was \
         discarded by the create, not left to expire (§7, §8)"
    );

    app.teardown().await;
}

/// A create whose `code` already names a **live** language is **409** (§6, §14).
///
/// No pre-check runs: `ux_languages_code` refuses the insert and the service translates the
/// violation (§16 decision 6), which is why the body carries the stable `CONFLICT` code and no
/// constraint name (§11, security §11). 409 rather than 422 because the input is well formed and
/// conflicts with *state*.
///
/// The second half keeps the refusal from being a blanket one: a *different* code in the same
/// request shape is accepted, so the collision is about the code and not about the endpoint having
/// stopped working.
#[tokio::test]
async fn a_create_colliding_with_a_live_code_is_409() {
    let app = TestApp::new().await;
    let _list_lock = app.lock_language_list().await;
    let taken = unique_code();
    let free = unique_code();
    app.seed_language(&taken, "Zulu", false, false).await;

    let colliding = app
        .send(
            "POST",
            "/api/admin/languages",
            Some(&app.admin_token),
            Some(create_body(&taken, "A Different Name", true)),
        )
        .await;

    assert_eq!(
        colliding.status,
        StatusCode::CONFLICT,
        "a duplicate live code is 409, not 422: {}",
        colliding.text()
    );
    assert_eq!(colliding.error_code(), "CONFLICT");
    assert!(
        !colliding.text().contains("ux_languages"),
        "the constraint name must not reach the body (§11): {}",
        colliding.text()
    );
    assert_eq!(
        app.language_row(&taken).await.map(|row| row.name),
        Some("Zulu".to_owned()),
        "the refused create must not have edited the language it collided with"
    );

    let accepted = app
        .send(
            "POST",
            "/api/admin/languages",
            Some(&app.admin_token),
            Some(create_body(&free, "Zulu", false)),
        )
        .await;
    assert_eq!(
        accepted.status,
        StatusCode::CREATED,
        "an unused code is not a collision: {}",
        accepted.text()
    );

    app.teardown().await;
}

/// **Retiring a language makes its catalogue 404 on the very next request** (§7's trap row).
///
/// The regression test for a short-circuited 404, and the reason `delete_language` forgets *two*
/// keys. `localization::resources` answers a cache hit **without resolving the language at all** —
/// it says so in its own comment — so a catalogue cached before the retirement keeps being served
/// for a full `RESOURCE_CACHE_TTL` after the language is gone from every dropdown. Forgetting only
/// `i18n:v1:langs` would leave this test's final request answering 200 with the strings of a
/// language that no longer exists, and anyone holding the address would keep reading them.
///
/// The arrangement is what makes that assertable: the catalogue is read *first*, and the explicit
/// cache assertion proves the entry is really there. Against a dead or absent store the final 404
/// would be right for the wrong reason.
///
/// The last assertion is the sharp one. A 404 status could be produced by many things; a 404 whose
/// body does not contain the translation proves the *cached copy* is not what answered.
#[tokio::test]
async fn retiring_a_language_makes_its_catalogue_404_on_the_very_next_request() {
    let app = TestApp::new().await;
    let _list_lock = app.lock_language_list().await;
    let code = unique_code();
    let path = format!("/api/resources/{code}");
    let seeded = app.seed_language(&code, "Zulu", false, false).await;
    app.seed_strings(seeded.language_id, &[("app.save", "Londoloza")])
        .await;

    let served = app.get(&path).await;
    assert_eq!(
        served.status,
        StatusCode::OK,
        "arrangement: the catalogue reads before the retirement: {}",
        served.text()
    );
    assert_eq!(served.json(), json!({ "app.save": "Londoloza" }));
    assert!(
        app.state
            .cache
            .cached_get(&format!("{RESOURCES_NAMESPACE}{code}"))
            .await
            .is_some(),
        "arrangement: the catalogue must be cached before the retirement, or the 404 below proves \
         nothing"
    );

    let retired = app
        .send(
            "DELETE",
            &format!("/api/admin/languages/{code}"),
            Some(&app.admin_token),
            None,
        )
        .await;
    assert_eq!(
        retired.status,
        StatusCode::NO_CONTENT,
        "a retire answers 204: {}",
        retired.text()
    );
    assert!(retired.body.is_empty(), "a 204 carries no body");

    let after = app.get(&path).await;

    assert_eq!(
        after.status,
        StatusCode::NOT_FOUND,
        "a retired language's catalogue must be 404 on the very next request, not the cached copy \
         for a further five minutes (§7): {}",
        after.text()
    );
    assert_eq!(after.error_code(), "NOT_FOUND");
    assert!(
        !after.text().contains("Londoloza"),
        "the retired language's strings were served after its retirement: {}",
        after.text()
    );

    app.teardown().await;
}

/// **Retiring a language and re-creating its code yields an empty catalogue** (§6, §17 risk 2).
///
/// The cost of the no-cascade decision, pinned so that it is documented and tested rather than
/// discovered. Retirement leaves the translations alone — they are unreachable, not deleted,
/// because the catalogue read resolves the language first — and the re-created row is a **new row
/// with a new id**, so the old values point at a language that is no longer live. There is no
/// undelete, and this test is what the acceptance criterion asks for: the recreated language's
/// catalogue is `{}`.
///
/// Three assertions carry it. The new id differs from the old, which is the *mechanism*. The
/// catalogue is empty, which is the *consequence*. And the old translations are still in the table,
/// which is the part a hard delete or a cascade would break while leaving the other two intact —
/// they are stranded, and "stranded" is a claim about rows that still exist.
#[tokio::test]
async fn retiring_and_recreating_a_code_yields_an_empty_catalogue() {
    let app = TestApp::new().await;
    let _list_lock = app.lock_language_list().await;
    let code = unique_code();
    let path = format!("/api/resources/{code}");
    let original = app.seed_language(&code, "Zulu", false, false).await;
    app.seed_strings(original.language_id, &[("app.save", "Londoloza")])
        .await;

    let served = app.get(&path).await;
    assert_eq!(
        served.json(),
        json!({ "app.save": "Londoloza" }),
        "arrangement: the original catalogue reads and is cached"
    );

    let retired = app
        .send(
            "DELETE",
            &format!("/api/admin/languages/{code}"),
            Some(&app.admin_token),
            None,
        )
        .await;
    assert_eq!(retired.status, StatusCode::NO_CONTENT, "{}", retired.text());

    let recreated = app
        .send(
            "POST",
            "/api/admin/languages",
            Some(&app.admin_token),
            Some(create_body(&code, "Zulu Again", false)),
        )
        .await;
    assert_eq!(
        recreated.status,
        StatusCode::CREATED,
        "a retired language's code is free again — `ux_languages_code` covers live rows only: {}",
        recreated.text()
    );

    let live = app
        .language_row(&code)
        .await
        .expect("the recreated language is live");
    assert_ne!(
        live.language_id, original.language_id,
        "the create must write a new row, not resurrect the retired one — the new id is why the \
         old translations are stranded (§17 risk 2)"
    );

    let catalogue = app.get(&path).await;

    assert_eq!(catalogue.status, StatusCode::OK, "{}", catalogue.text());
    assert_eq!(
        catalogue.text(),
        "{}",
        "the recreated code must answer an empty catalogue, byte for byte: its translations \
         belong to a row that is no longer live, and nothing recovers them (§6, §17 risk 2)"
    );
    assert_eq!(
        app.translation_count(original.language_id).await,
        1,
        "the retirement must not have deleted the translations — they are stranded, which is only \
         a meaningful word about rows that are still there (§6: no cascade)"
    );

    app.teardown().await;
}

// === Router tier: the default flag ==============================================

/// **A nomination leaves exactly one default, and repeating it changes nothing** (§6, §14).
///
/// The whole transition seen from the wire, in the order that makes each step's arrangement the
/// previous step's result:
///
/// 1. the list is read, so `i18n:v1:langs` holds a body naming the *incumbent* as default;
/// 2. the nomination answers 204 and **discards that body** — asserted directly, because a list
///    left cached is a picker that keeps highlighting the old default for five minutes;
/// 3. the next read shows exactly one default and it is the nominee — one, because
///    `ux_languages_single_default` is checked per statement rather than at commit, so a clear that
///    did not happen is not a second default in the table but a *failed transition*, and the count
///    is what tells those apart;
/// 4. nominating the **same** language again is a success that writes nothing — and therefore
///    invalidates nothing. The still-cached list is the observable form of that: `Unchanged` skips
///    the forget because no statement was issued, so there is no state for the cached body to be
///    stale against. A forget here would be an eviction for a write that never happened.
#[tokio::test]
async fn a_default_transition_leaves_exactly_one_default_and_repeating_it_changes_nothing() {
    let app = TestApp::new().await;
    let _list_lock = app.lock_language_list().await;
    let incumbent = unique_code();
    let nominee = unique_code();
    app.seed_language(&incumbent, "Incumbent", false, true)
        .await;
    app.seed_language(&nominee, "Nominee", false, false).await;
    let path = format!("/api/admin/languages/{nominee}/default");

    let before = app.get("/api/languages").await;
    assert_eq!(
        before.default_codes(),
        vec![incumbent.clone()],
        "arrangement: the incumbent holds the flag: {}",
        before.text()
    );
    assert!(
        app.state.cache.cached_get(LANGUAGES_KEY).await.is_some(),
        "arrangement: the list must be cached before the transition, or the forget below is \
         unobservable"
    );

    let moved = app.send("PUT", &path, Some(&app.admin_token), None).await;

    assert_eq!(
        moved.status,
        StatusCode::NO_CONTENT,
        "a transition answers 204: {}",
        moved.text()
    );
    assert!(moved.body.is_empty(), "a 204 carries no body");
    assert!(
        app.state.cache.cached_get(LANGUAGES_KEY).await.is_none(),
        "the transition left the pre-move list cached; every picker keeps highlighting the old \
         default until the TTL (§7)"
    );

    let after = app.get("/api/languages").await;
    assert_eq!(
        after.default_codes(),
        vec![nominee.clone()],
        "exactly one language holds the flag, and it is the nominee: {}",
        after.text()
    );

    let repeated = app.send("PUT", &path, Some(&app.admin_token), None).await;

    assert_eq!(
        repeated.status,
        StatusCode::NO_CONTENT,
        "nominating the current default is a success, so a double-submitted form is harmless: {}",
        repeated.text()
    );
    assert!(
        app.state.cache.cached_get(LANGUAGES_KEY).await.is_some(),
        "the no-op discarded a cached list that still describes the database: nothing was written, \
         so there is nothing for it to be stale against"
    );
    assert_eq!(
        app.get("/api/languages").await.default_codes(),
        vec![nominee],
        "the repeat must leave exactly one default, unmoved"
    );

    app.teardown().await;
}

/// **Retiring the default language succeeds and leaves the process with no default at all.**
///
/// Pinned as implemented, and flagged rather than endorsed. §6 says retirement "does not cascade
/// and is not refused"; `ux_languages_single_default` is partial over live rows, so nothing in the
/// schema objects; and §18 reports the absence of a rule as an open gap rather than deciding one
/// here. The service's own doc says the same in the same words.
///
/// So this test records the behaviour a client sees today: a 204, a list with no default in it, and
/// a system whose "the default is …" question now has no answer until an administrator nominates
/// one. If a rule ever lands — refuse it, or move the flag — this test changes with that rule, and
/// changing it is how the decision gets noticed.
#[tokio::test]
async fn retiring_the_default_language_leaves_the_process_with_no_default() {
    let app = TestApp::new().await;
    let _list_lock = app.lock_language_list().await;
    let default = unique_code();
    let other = unique_code();
    app.seed_language(&default, "Default", false, true).await;
    app.seed_language(&other, "Other", false, false).await;

    let before = app.get("/api/languages").await;
    assert_eq!(
        before.default_codes(),
        vec![default.clone()],
        "arrangement: the language about to be retired holds the flag: {}",
        before.text()
    );

    let retired = app
        .send(
            "DELETE",
            &format!("/api/admin/languages/{default}"),
            Some(&app.admin_token),
            None,
        )
        .await;

    assert_eq!(
        retired.status,
        StatusCode::NO_CONTENT,
        "retiring the default is **not** refused (§6, §18 gap): {}",
        retired.text()
    );

    let after = app.get("/api/languages").await;
    assert_eq!(
        after.json(),
        json!([{ "code": other, "name": "Other", "isRtl": false, "isDefault": false }]),
        "the retired language is gone from the list on the next request (D16, §7)"
    );
    assert!(
        after.default_codes().is_empty(),
        "no live language holds the flag any more — the process has no default, which is what §18 \
         reports as a gap rather than a rule: {}",
        after.text()
    );
    assert!(
        app.default_rows().await.is_empty(),
        "the table agrees with the wire: nothing live carries the flag"
    );

    app.teardown().await;
}

// === Service tier: §7's four language rows ======================================
//
// One test per row of §7's invalidation map, each asserting both halves of "exactly its own keys":
// the key is gone, and the two [`Bystanders`] are not. Four tests rather than one loop because the
// arrangements genuinely differ — a create needs no row, an edit and a transition need one and two,
// and a retire needs a catalogue as well — and a loop would have to build the union and then explain
// which parts each case ignores.

/// A create discards the language list and nothing else (§7).
#[tokio::test]
async fn a_language_create_discards_the_language_list_and_leaves_every_other_key_alone() {
    let app = TestApp::new().await;
    let _list_lock = app.lock_language_list().await;
    let bystanders = Bystanders::arrange(&app).await;
    app.get("/api/languages").await;
    assert!(
        app.state.cache.cached_get(LANGUAGES_KEY).await.is_some(),
        "arrangement: the list is cached before the create"
    );

    app.state
        .reference_data
        .create_language(&admin(), &lang(&unique_code()), "Zulu", false)
        .await
        .expect("the create lands");

    assert!(
        app.state.cache.cached_get(LANGUAGES_KEY).await.is_none(),
        "the create left the old list cached; the new language is invisible until the TTL (§7, §8)"
    );
    bystanders.assert_intact(&app).await;

    app.teardown().await;
}

/// An edit discards the language list and nothing else (§7).
///
/// **One key suffices only because the code cannot change** (§16 decision 4). The edited row's
/// catalogue is addressed by that code and holds translations this operation does not touch, so
/// `i18n:v1:res:{code}` is deliberately *not* forgotten — which is why the sibling bystander below
/// carries a real claim rather than a decorative one.
#[tokio::test]
async fn a_language_update_discards_the_language_list_and_leaves_every_other_key_alone() {
    let app = TestApp::new().await;
    let _list_lock = app.lock_language_list().await;
    let code = unique_code();
    app.seed_language(&code, "Zulu", false, false).await;
    let bystanders = Bystanders::arrange(&app).await;
    app.get("/api/languages").await;
    assert!(
        app.state.cache.cached_get(LANGUAGES_KEY).await.is_some(),
        "arrangement: the list is cached before the edit"
    );

    let updated = app
        .state
        .reference_data
        .update_language(&admin(), &lang(&code), "isiZulu", true)
        .await
        .expect("the edit lands");

    assert_eq!(updated.name, "isiZulu");
    assert!(updated.is_rtl, "the edit changed the direction");
    assert!(
        app.state.cache.cached_get(LANGUAGES_KEY).await.is_none(),
        "the edit left the pre-edit list cached; the old name serves until the TTL (§7)"
    );
    bystanders.assert_intact(&app).await;

    app.teardown().await;
}

/// A default transition discards the language list and nothing else, and leaves **exactly one**
/// default in the table (§6, §7).
///
/// The database-side counterpart of the router-tier transition test: that one asserts what a client
/// reads, this one asserts what the table holds and which keys were touched. The count is the
/// assertion — `ux_languages_single_default` makes two live defaults impossible, so what a broken
/// clear produces is *zero* or a failed transition, and only counting tells those from success.
#[tokio::test]
async fn a_default_transition_discards_the_language_list_and_leaves_every_other_key_alone() {
    let app = TestApp::new().await;
    let _list_lock = app.lock_language_list().await;
    let incumbent = unique_code();
    let nominee = unique_code();
    app.seed_language(&incumbent, "Incumbent", false, true)
        .await;
    app.seed_language(&nominee, "Nominee", false, false).await;
    let bystanders = Bystanders::arrange(&app).await;
    app.get("/api/languages").await;
    assert!(
        app.state.cache.cached_get(LANGUAGES_KEY).await.is_some(),
        "arrangement: the list is cached before the transition"
    );

    app.state
        .reference_data
        .set_default_language(&admin(), &lang(&nominee))
        .await
        .expect("the transition commits");

    assert!(
        app.state.cache.cached_get(LANGUAGES_KEY).await.is_none(),
        "the transition left the pre-move list cached (§7)"
    );
    bystanders.assert_intact(&app).await;
    assert_eq!(
        app.default_rows().await,
        vec![nominee],
        "exactly one live row holds the flag, and it is the nominee"
    );

    app.teardown().await;
}

/// A retire discards **both** the language list and that language's catalogue, and nothing else
/// (§7's two-key row).
///
/// The one row in the map with two keys, and the sibling bystander is what makes the second one a
/// claim about `i18n:v1:res:{that code}` rather than about `i18n:v1:res:*`: another language's
/// catalogue is cached throughout and must survive. A `SCAN`-and-delete implementation would satisfy
/// every other assertion in this file and fail this one.
#[tokio::test]
async fn a_language_retire_discards_both_the_list_and_that_languages_catalogue() {
    let app = TestApp::new().await;
    let _list_lock = app.lock_language_list().await;
    let code = unique_code();
    let catalogue_key = format!("{RESOURCES_NAMESPACE}{code}");
    let seeded = app.seed_language(&code, "Zulu", false, false).await;
    app.seed_strings(seeded.language_id, &[("app.save", "Londoloza")])
        .await;
    let bystanders = Bystanders::arrange(&app).await;
    app.get(&format!("/api/resources/{code}")).await;
    app.get("/api/languages").await;
    assert!(
        app.state.cache.cached_get(&catalogue_key).await.is_some(),
        "arrangement: the retiring language's catalogue is cached"
    );
    assert!(
        app.state.cache.cached_get(LANGUAGES_KEY).await.is_some(),
        "arrangement: the list is cached before the retire"
    );

    app.state
        .reference_data
        .delete_language(&admin(), &lang(&code))
        .await
        .expect("the retire lands");

    assert!(
        app.state.cache.cached_get(LANGUAGES_KEY).await.is_none(),
        "the retire left the list cached; a retired language keeps appearing in every picker (§7)"
    );
    assert!(
        app.state.cache.cached_get(&catalogue_key).await.is_none(),
        "the retire left the catalogue cached; the read short-circuits its 404 on a hit, so the \
         strings of a language that is gone keep being served for a full TTL (§7's trap row)"
    );
    bystanders.assert_intact(&app).await;

    app.teardown().await;
}

// === Service tier: the assertion inherited from box 16 ==========================

/// **A `set_default_language` whose transaction rolls back leaves `i18n:v1:langs` still cached.**
///
/// Box 16 reported this assertion as having no referent on the lookup side: every lookup write is a
/// single statement under autocommit, so there is no transaction to roll back and manufacturing one
/// would have meant testing the fixture. `set_default_language` is the one path in the slice that
/// opens a [`UnitOfWork`], and the forget sits **outside** the `match` that commits or rolls back —
/// so a failure `return`s before it. This is the test that would notice the forget moving inside.
///
/// The claim is narrow and worth stating exactly: a rollback must not evict a key whose body still
/// describes the database. The cached list here was written by a real `GET /api/languages` before
/// the act, the transition fails, the database is unchanged — and a body that was correct before a
/// no-op is correct after it. An eviction would not be *wrong* so much as free staleness: every
/// reader pays a database round trip for a write that never happened.
///
/// ## Inducing the rollback without a hook in `src/`
///
/// §19 asks for "a write failing **after its first statement**", which rules out the easy inducer:
/// an absent code 404s before any write. So the failure is arranged where it actually belongs — on
/// the *second* of the two writes:
///
/// 1. the pool holds exactly one connection and its session `lock_timeout` is armed, so a statement
///    that blocks is refused rather than waited on ([`TestApp::arm_the_lock_timeout`]);
/// 2. a second connection opens a transaction and takes a row lock on the **nominee** — the row the
///    *second* write touches, never the first;
/// 3. `set_default_language` then resolves both rows, clears the incumbent (which succeeds — the
///    incumbent is not locked), and blocks on the nominee until the timeout refuses it.
///
/// Nothing in `src/` is touched, nothing is mocked, and the interleaving needs no sleep: the lock is
/// held for the whole call, so the timeout is certain rather than likely.
///
/// The rollback is then asserted by its *effect*, which is stronger than asserting a `ROLLBACK`
/// statement was issued: the incumbent still holds the flag **and its `updated_on` is still unset**.
/// A clear that survived would have stamped both (CLAUDE rule 6), so the null is the proof that the
/// first write was undone rather than never attempted.
#[tokio::test]
async fn a_set_default_that_rolls_back_leaves_the_language_list_cached() {
    let app = TestApp::with_pool_size(1).await;
    app.arm_the_lock_timeout().await;
    let _list_lock = app.lock_language_list().await;
    let incumbent_code = unique_code();
    let nominee_code = unique_code();
    let incumbent = app
        .seed_language(&incumbent_code, "Incumbent", false, true)
        .await;
    let nominee = app
        .seed_language(&nominee_code, "Nominee", false, false)
        .await;

    let listed = app.get("/api/languages").await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.text());
    let cached_before = app.state.cache.cached_get(LANGUAGES_KEY).await;
    assert!(
        cached_before.is_some(),
        "arrangement: the list must be cached before the failed transition, or 'still cached' is \
         not a claim"
    );

    let holder = second_connection(&app.schema).await;
    let lock = holder.begin().await.expect("the holding transaction opens");
    lock.execute_unprepared(&format!(
        "SELECT language_id FROM languages WHERE language_id = {} FOR UPDATE",
        nominee.language_id
    ))
    .await
    .expect("the nominee row is locked");

    let error = app
        .state
        .reference_data
        .set_default_language(&admin(), &lang(&nominee_code))
        .await
        .expect_err("the second write blocks on the held row and the lock timeout refuses it");

    lock.rollback().await.expect("the holding lock is released");

    assert!(
        matches!(error, AppError::Database(_)),
        "a refused statement is a 500, not a translated 409: {error:?}"
    );
    // Keeps the inducer honest. Every other assertion below would pass just as well if the call
    // had failed for some *other* reason before ever reaching the second write — a pool timeout,
    // say — and the test would then be asserting nothing about a rollback. Postgres reports the
    // arranged refusal as 55P03 `canceling statement due to lock timeout`, and a plain `SELECT`
    // never blocks on a `FOR UPDATE` under MVCC, so this string can only come from one of the two
    // `UPDATE`s. (Observed while writing this test: `while updating tuple (0,2)`, the nominee —
    // the second one, after the clear had already succeeded.)
    assert!(
        format!("{error:?}").contains("lock timeout"),
        "the failure must be the arranged lock timeout on the second write, not something that \
         went wrong earlier: {error:?}"
    );
    assert_eq!(
        app.state.cache.cached_get(LANGUAGES_KEY).await,
        cached_before,
        "the rolled-back transition discarded the cached list: the forget must sit outside the \
         match that commits, so a failure returns before it (§8)"
    );

    let incumbent_after = app
        .language_row(&incumbent_code)
        .await
        .expect("the incumbent is still live");
    assert!(
        incumbent_after.is_default,
        "the clear was not rolled back — the process is left with no default at all, which is \
         exactly what the transaction exists to prevent (D17)"
    );
    assert!(
        incumbent_after.updated_on.is_none(),
        "the clear's audit stamp survived the rollback, so the first write committed: the two \
         writes are not in one transaction"
    );
    assert_eq!(
        app.default_rows().await,
        vec![incumbent_code],
        "exactly one live row holds the flag, and it is still the incumbent"
    );
    assert!(
        !app.language_row(&nominee_code)
            .await
            .expect("the nominee is still live")
            .is_default,
        "the failed transition left the flag on the nominee"
    );
    assert_eq!(
        incumbent.is_default, incumbent_after.is_default,
        "the row is exactly as it was seeded"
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
// there** — this file does not restate the argument, and the clause that matters most here is the
// `Value` one, since a round trip through `serde_json::Value` sorts object keys and re-indents,
// which would let the bytes move while the test stayed green.
//
// The two bodies below are the **write** halves. The read half — `GET /api/languages`, the body §5
// caches under `i18n:v1:langs` — is already pinned in `tests/i18n.rs`, and is deliberately not
// pinned twice: two literals for one shape is two places to update and one place to forget.
//
// **Nothing is redacted here, because there is nothing volatile to redact.** `LanguageSummary` is
// `{ code, name, isRtl, isDefault }` — no `language_id`, no audit stamps — so every byte below is a
// fixture literal and the snapshot has no blind spot at all. That is itself worth pinning: the id
// is absent because §12 addresses a language by its immutable `code`, and an id appearing in one of
// these literals would mean that decision had quietly reversed. Contrast `tests/reference_data.rs`,
// where `LookupSummary` does carry one and has to redact it.
//
// **The two 204s have no body and are not snapshotted.** `DELETE /api/admin/languages/{code}` and
// `PUT /api/admin/languages/{code}/default` both answer 204 empty (§14);
// `an_elevated_credential_succeeds_on_every_administrator_language_path` asserts the bodies are
// empty, which is the whole of that contract.

/// `POST /api/admin/languages`' 201 body, byte for byte (§12, §14).
///
/// Three things this literal pins that no other assertion in this file would catch:
///
/// - **`isDefault` comes back `false` and the request never mentioned it.** The create body carries
///   three fields; the response carries four. A newly created language is never the default (§16
///   decision 3 routes that through `PUT …/default` alone), and the client learns it from a field
///   it could not set. `deny_unknown_fields` makes sending it a 422 — asserted separately.
/// - **`pt-br`, not `pt_BR`.** The hyphen and the lower case survive the round trip verbatim, which
///   is what a client matching against `navigator.language` depends on.
/// - **`Português (Brasil)` is UTF-8 on the wire**, not `\u` escapes — a claim about bytes, and so
///   about what any client or proxy stores.
///
/// A fixed code rather than `unique_code()`: a generated code would put a varying value straight
/// into the snapshot, which is the trap `tests/i18n.rs` names. It is safe because each test owns a
/// private schema (D26), and the one genuinely shared resource — `i18n:v1:langs` — is held by
/// `lock_language_list`.
#[tokio::test]
async fn the_created_languages_success_body_is_the_pinned_wire_shape() {
    let app = TestApp::new().await;
    let _list_lock = app.lock_language_list().await;

    let created = app
        .send(
            "POST",
            "/api/admin/languages",
            Some(&app.admin_token),
            Some(create_body("pt-br", "Português (Brasil)", false)),
        )
        .await;

    assert_eq!(
        created.status,
        StatusCode::CREATED,
        "the snapshot below must be of a success body: {}",
        created.text()
    );
    insta::assert_snapshot!(created.text(), @r###"{"code":"pt-br","name":"Português (Brasil)","isRtl":false,"isDefault":false}"###);

    app.teardown().await;
}

/// `PUT /api/admin/languages/{code}`' 200 body, byte for byte (§12, §14).
///
/// The edit body names two fields, `name` and `isRtl`. The response names four, and the two it was
/// not given are the reason this snapshot exists: **`code` is echoed unchanged** because §16
/// decision 4 makes it immutable and the client needs the row back under the address it used, and
/// **`isDefault` survives the edit** — the row below is seeded holding the flag, the request cannot
/// mention it, and it is still `true` afterwards. An `update` that built its model from the DTO
/// alone would clear it, and the resulting process would have no default language at all. That is a
/// one-word diff here.
///
/// The row is `ar` with `isRtl` corrected `false` → `true`, so the body carries an RTL language:
/// `tests/i18n.rs` notes a language list is not worth snapshotting without one, and the same is
/// true of a single summary, since `false` in both positions cannot show which flag is which. The
/// name stays the exonym `Arabic` for that file's reason — RTL text renders ambiguously in a
/// terminal diff, and a snapshot nobody can read is a snapshot nobody checks.
#[tokio::test]
async fn the_edited_languages_success_body_is_the_pinned_wire_shape() {
    let app = TestApp::new().await;
    let _list_lock = app.lock_language_list().await;
    let seeded = app.seed_language("ar", "Arabic (draft)", false, true).await;

    let updated = app
        .send(
            "PUT",
            "/api/admin/languages/ar",
            Some(&app.admin_token),
            Some(update_body("Arabic", true)),
        )
        .await;

    assert_eq!(
        updated.status,
        StatusCode::OK,
        "the snapshot below must be of a success body: {}",
        updated.text()
    );
    assert!(
        seeded.is_default,
        "arrangement: the edited row must hold the default flag, or 'the edit preserves it' is not \
         a claim"
    );
    insta::assert_snapshot!(updated.text(), @r###"{"code":"ar","name":"Arabic","isRtl":true,"isDefault":true}"###);

    app.teardown().await;
}
