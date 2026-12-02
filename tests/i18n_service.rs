//! **Service-tier behaviour** for [`LocalizationService`]: the cache read-through, the
//! fail-open posture when the cache is gone, and the soft-delete invariant end to end
//! (tasks.md Tests box 1, technical-spec §4, §5, §6, §17).
//!
//! Three properties, one per test, and each one needs a *store* — which is exactly why they are
//! not in the service's own `#[cfg(test)]` module. That module already pins everything provable
//! without one: the two key builders, the code-last property, the TTL floor, and the pure fold
//! in every one of its cases. Nothing here repeats any of it.
//!
//! 1. **A miss populates the cache, and the next call issues no query** (§5). The read-through
//!    is the whole reason a `BTreeMap` crosses a wire twice instead of six times.
//! 2. **An unreachable cache still answers, from the database, and says so once** (§6, D21/D22).
//!    The fail-open half is a *correctness* claim; the `WARN` half is an *operability* claim,
//!    and a fail-open cache with no log line is an outage nobody is told about.
//! 3. **A value whose key has been retired is absent from the catalogue** (§4, §15, D16). The
//!    repository-tier suite proves the mechanism on three hand-written reads; this proves the
//!    *service* still has that shape.
//!
//! ## Two stores, two isolation strategies, both deliberate
//!
//! **Postgres — a private schema per test (D26), not a rolled-back transaction.**
//! [`LocalizationService`] holds a [`RepositoryFactory`], which owns a *pooled*
//! [`DatabaseConnection`]; a transaction opened here is invisible to it, so every write a
//! fixture made would land outside the rollback. That is D26's first wall, and the answer is
//! D26's: [`ConnectOptions::set_schema_search_path`] to a per-run name, `CREATE SCHEMA`,
//! [`Migrator::up`] inside it, `DROP SCHEMA … CASCADE` at the end, plus a sweep of any
//! same-prefix schema older than [`STALE_SCHEMA_SECS`] so a panicking test self-heals on the
//! next run. `seaql_migrations` lands in the private schema too, so **`public` stays at zero
//! applied migrations** — which `tests/migrations.rs` asserts and would notice. The harness is
//! `tests/auth.rs`'s, minus the router it does not need.
//!
//! **Redis — a language code no other test can name.** There is no transaction to roll back and
//! no `DEL` on [`RedisHandle`], so isolation has to come from the *key*. Every test here drives
//! `resources`, whose key is `i18n:v1:res:{code}` (§5), and every test invents its code from the
//! clock, the pid and a counter ([`unique_code`]) — so no two tests in this binary, no two
//! parallel binaries, and no two runs of either can collide, and a leftover entry cannot decide
//! an outcome. A dedicated database index was the alternative and is strictly weaker: it
//! isolates this binary from the others but not its own tests from each other, and not this run
//! from the last one 300 seconds ago. The debris is bounded and self-clearing: one entry per
//! test, expiring at the service's `RESOURCE_CACHE_TTL` (300s).
//!
//! **What that leaves uncovered, deliberately:** `languages`, whose key is the *fixed*
//! `i18n:v1:langs` with no variable segment, is not driven here at all. It shares
//! `cached_body` / `put_body` with `resources` byte for byte, so covering it would re-prove the
//! same code through a process-global key that a parallel test or a previous run could poison.
//! Its endpoint belongs to the router-tier box, which will have to face that key — see the
//! handoff.
//!
//! [`ConnectOptions::set_schema_search_path`]: sea_orm::ConnectOptions::set_schema_search_path

mod common;

use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::Utc;
use sea_orm::ActiveValue::Set;
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection,
    IntoActiveModel, MockDatabase, Statement,
};
use sea_orm_migration::MigratorTrait;
use tracing::Level;

use rust_backend::core::LanguageCode;
use rust_backend::core::entities::{language, resource_key, resource_value};
use rust_backend::core::services::general::localization::ILocalizationService;
use rust_backend::core::settings::config::RedisSettings;
use rust_backend::infrastructure::persistence::RepositoryFactory;
use rust_backend::migrations::Migrator;
use rust_backend::services::general::localization::LocalizationService;
use rust_backend::utilities::redis::RedisHandle;

// === Fixture values ============================================================

/// The name every per-test schema starts with, and the sweep's `LIKE` pattern.
const SCHEMA_PREFIX: &str = "test_i18n_service_";

/// How old a leftover schema must be before the sweep drops it. Longer than a whole
/// `cargo test` run, so a concurrently running suite's live schema is never taken out from
/// under it; short enough that the next run cleans up after a crashed one.
const STALE_SCHEMA_SECS: u64 = 600;

/// A plausible resource key, in the shape client source writes it: `SCREAMING_SNAKE_CASE`,
/// matched by exact equality and never lowercased (`resource_key`'s module doc).
const SAVE_KEY: &str = "GENERAL_SAVE";

/// A **second**, unrelated identifier, and the survivor in the soft-delete case.
///
/// It is what stops that assertion from passing vacuously: a catalogue that came back empty
/// would satisfy "the retired string is gone" just as well as the correct behaviour does.
const CANCEL_KEY: &str = "GENERAL_CANCEL";

/// [`SAVE_KEY`]'s text in the cache-hit case, where the rows are a mock's and nothing is
/// asserted about the log.
const SAVE_TEXT: &str = "Enregistrer";

/// [`CANCEL_KEY`]'s text in the same case.
const CANCEL_TEXT: &str = "Annuler";

/// [`SAVE_KEY`]'s text in the unreachable-cache case, and a **sentinel**: a string no other
/// test, suite or crate uses, so "this text is nowhere in the log" is a claim about *this*
/// test's data and cannot be satisfied or falsified by a line another test wrote (security §2
/// **[HARD]** — a cached body must never reach a log line).
const UNLOGGABLE_TEXT: &str = "sentinelle-que-le-journal-ne-doit-jamais-voir";

/// The `WARN` [`RedisHandle::cached_get`] emits when the store cannot be reached. Matched as a
/// substring, so the surrounding rendering is free to change; the *message* is the contract an
/// operator greps for.
const FALLBACK_WARNING: &str = "falling back to the source of truth";

/// The namespace prefix of a resources key: everything `cached_get` may log of it (§5).
///
/// The variable segment — the language code — goes last precisely so `namespace_of` can cut it,
/// and the assertion below is that the cut happened.
const RESOURCES_NAMESPACE: &str = "i18n:v1:res:";

/// Distinguishes concurrently-running tests within one process.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// The process-wide log buffer, installed as the global `tracing` subscriber by whichever test
/// gets there first.
static LOGS: OnceLock<common::LogCapture> = OnceLock::new();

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

/// A language code no other test will name — this suite's whole Redis isolation strategy
/// (module docs).
///
/// `zz-xxxxxxxx`: `zz` is unassigned in ISO 639, so it can never be mistaken for a real locale,
/// and the eight hex digits are a [`nonce`]. It satisfies [`LanguageCode`]'s grammar
/// (`[A-Za-z]{2,3}` plus one `-[A-Za-z0-9]{2,8}` subtag, 16 characters at most) with exactly 11
/// characters, and it is already lower case, which `ck_languages_code_lowercase` requires of the
/// stored side (technical-spec §1).
fn unique_code() -> LanguageCode {
    LanguageCode::parse(&format!("zz-{:08x}", nonce()))
        .expect("the generated code is a well-formed language tag")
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

/// The global log subscriber, installed exactly once per process.
///
/// It must be *global*: `tracing` caches per-callsite interest against the global dispatcher, so
/// a callsite first reached with no subscriber installed caches "never enabled" for the whole
/// process. Every test in this file calls this before it touches the service — including the two
/// that assert nothing about logs — so the `WARN` callsite in `cached_get` can never be reached
/// first by a test that had no subscriber.
///
/// `WARN` rather than `tests/auth.rs`'s `DEBUG`: the only positive claim here is about a `WARN`,
/// and a lower ceiling keeps the mock's own trace instrumentation and any statement logging out
/// of the buffer the negative assertions scan.
fn log_capture() -> &'static common::LogCapture {
    LOGS.get_or_init(|| {
        let capture = common::LogCapture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(capture.clone())
            .with_max_level(Level::WARN)
            .with_ansi(false)
            .finish();
        tracing::subscriber::set_global_default(subscriber)
            .expect("no subscriber has been installed in this binary yet");
        capture
    })
}

/// A cache handle pointed at a port nothing listens on, so every operation through it fails.
///
/// Deliberately **not** `common::tolerant_cache()`, which targets `redis://localhost:6379`: that
/// is dead in this repo's compose setup (Redis is remapped to 6380) and alive on any machine
/// running a default Redis, so a test resting on it would quietly stop testing anything. Port 1
/// is refused rather than dropped, so the failure is immediate and this test does not wait out a
/// timeout. Same construction as `src/utilities/redis/operations.rs`'s own unreachable-server cases.
async fn unreachable_cache() -> RedisHandle {
    let settings = RedisSettings {
        url: "redis://127.0.0.1:1/".to_owned(),
        connect_timeout_secs: 1,
    };

    RedisHandle::connect(&settings)
        .await
        .expect("connect hands back a handle even when the server is unreachable")
}

/// One test's private, migrated schema and a pooled connection whose `search_path` is it.
struct PrivateSchema {
    name: String,
    conn: DatabaseConnection,
}

impl PrivateSchema {
    /// Opens the pool, creates the schema and applies the **real** migration set inside it.
    ///
    /// One connection serves as both admin and application pool: `SET search_path` to a schema
    /// that does not exist yet is legal in Postgres, so the pool can be opened before the
    /// `CREATE SCHEMA` its own connection then runs (`tests/auth.rs`).
    async fn migrated() -> Self {
        let name = unique_schema();

        let mut options = ConnectOptions::new(common::test_database_url());
        options
            .set_schema_search_path(name.clone())
            .max_connections(4)
            .min_connections(1)
            // Matches `persistence::context::pool`, which sets it from `statement_logging` (false in the committed
            // tomls). Also keeps the log scan honest: SQL text in the log would be production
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
        conn.execute_unprepared(&format!("CREATE SCHEMA \"{name}\""))
            .await
            .expect("create this test's private schema");
        Migrator::up(&conn, None)
            .await
            .expect("apply the real migration set inside this test's schema");

        Self { name, conn }
    }

    /// The service under test over this schema and `cache`.
    fn service(&self, cache: RedisHandle) -> LocalizationService {
        LocalizationService::new(RepositoryFactory::new(self.conn.clone()), cache)
    }

    /// Drops this test's schema and everything in it. Best effort: a panicking test never gets
    /// here, which is what [`drop_stale_schemas`] exists for.
    async fn teardown(self) {
        let _ = self
            .conn
            .execute_unprepared(&format!("DROP SCHEMA \"{}\" CASCADE", self.name))
            .await;
    }
}

/// Drops any same-prefix schema older than [`STALE_SCHEMA_SECS`] — best effort.
///
/// Every failure is swallowed: two concurrent tests may pick the same victim, and losing that
/// race is not a test failure. The `\_` escapes are real — `_` is a single-character wildcard in
/// `LIKE`, so the unescaped pattern would match names that merely resemble the prefix.
async fn drop_stale_schemas(conn: &DatabaseConnection) {
    let listing = Statement::from_string(
        DatabaseBackend::Postgres,
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_i18n\_service\_%'",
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

/// Writes one language, two identifiers and one string for each, through the repository the
/// service itself reads with — so the audit columns are stamped by `add` and never here
/// (CLAUDE rule 6).
///
/// Order matters: both of `resource_values`' foreign keys are `NOT NULL`, so the language and
/// the keys exist before any translation does. The session is anonymous because these rows are
/// arrangement rather than subject — `tests/i18n_repository.rs` owns the audit-stamping
/// assertions.
///
/// Returns [`SAVE_KEY`]'s row, which is the one the soft-delete case retires.
async fn seed_catalogue(
    schema: &PrivateSchema,
    code: &LanguageCode,
    save_text: &str,
    cancel_text: &str,
) -> resource_key::Model {
    let factory = RepositoryFactory::new(schema.conn.clone());
    let session = common::anonymous_session();

    let language = factory
        .repository::<language::Entity>(&session)
        .add(language::ActiveModel {
            code: Set(code.as_str().to_owned()),
            name: Set("Zzz Test Locale".to_owned()),
            is_rtl: Set(false),
            is_default: Set(false),
            ..Default::default()
        })
        .await
        .expect("the language inserts");

    let keys = factory.repository::<resource_key::Entity>(&session);
    let save_key = keys
        .add(resource_key::ActiveModel {
            key: Set(SAVE_KEY.to_owned()),
            ..Default::default()
        })
        .await
        .expect("the save key inserts");
    let cancel_key = keys
        .add(resource_key::ActiveModel {
            key: Set(CANCEL_KEY.to_owned()),
            ..Default::default()
        })
        .await
        .expect("the cancel key inserts");

    let values = factory.repository::<resource_value::Entity>(&session);
    for (resource_key_id, text) in [
        (save_key.resource_key_id, save_text),
        (cancel_key.resource_key_id, cancel_text),
    ] {
        values
            .add(resource_value::ActiveModel {
                language_id: Set(language.language_id),
                resource_key_id: Set(resource_key_id),
                value: Set(text.to_owned()),
                ..Default::default()
            })
            .await
            .expect("the translation inserts");
    }

    save_key
}

// === Case 1: the read-through ==================================================

/// A miss reads the database, stores the response, and **the next call issues no query at all**
/// (technical-spec §5).
///
/// "Issues no query" is asserted twice, by two independent mechanisms, because it is the one
/// claim here that a test can appear to make without making it — calling `resources` twice and
/// comparing the two maps would pass identically against a service with no cache in it.
///
/// 1. **The statement log.** [`MockDatabase`] records every statement, and
///    `into_transaction_log` *drains* what it records (it is a `mem::take` behind the mock's
///    mutex), so calling it on a clone of the same handle after each call yields that call's
///    statements alone. Three after the miss — §4's language lookup, key read and value read —
///    and, the assertion that matters, **zero** after the hit.
/// 2. **The exhausted result buffer.** The mock is loaded with exactly three result sets. A
///    fourth query would be answered with "query_results buffer is empty", which surfaces as an
///    `AppError::Database` and fails the second `expect` below. So even if the drain semantics
///    ever changed, a stray query could not pass this test quietly.
///
/// The cache is real because a hit cannot be faked: there is no in-memory seam, and the entry
/// the first call wrote is the input the second call reads.
#[tokio::test]
async fn a_cache_miss_populates_the_cache_and_the_next_call_issues_no_query() {
    let _logs = log_capture();
    let code = unique_code();
    let cache = common::test_cache().await;
    // The three result sets §4's three reads consume, in order. Types differ per read, so each
    // needs its own `append_query_results` call.
    let conn = MockDatabase::new(DatabaseBackend::Postgres)
        .append_query_results([vec![language_row(&code)]])
        .append_query_results([vec![key_row(1, SAVE_KEY), key_row(2, CANCEL_KEY)]])
        .append_query_results([vec![value_row(1, SAVE_TEXT), value_row(2, CANCEL_TEXT)]])
        .into_connection();
    let service = LocalizationService::new(RepositoryFactory::new(conn.clone()), cache.clone());

    let from_database = service
        .resources(&code)
        .await
        .expect("the miss is served from the mocked rows");
    let after_miss = conn.clone().into_transaction_log();
    let from_cache = service
        .resources(&code)
        .await
        .expect("the second call is served without touching the database");
    let after_hit = conn.into_transaction_log();

    assert_eq!(
        after_miss.len(),
        3,
        "a miss issues §4's three reads and nothing else, got: {after_miss:?}"
    );
    assert!(
        after_hit.is_empty(),
        "a hit must issue no statement at all — the cached body *is* the response body (§5), \
         got: {after_hit:?}"
    );
    assert_eq!(
        from_cache, from_database,
        "the cached response must be the response the database produced"
    );
    assert_eq!(
        cache
            .cached_get(&format!("{RESOURCES_NAMESPACE}{}", code.as_str()))
            .await
            .expect("the miss stored the catalogue under the key §5 documents"),
        serde_json::to_string(&from_database).expect("the catalogue serializes"),
        "the stored entry must be the serialized response body, so a hit is a parse and not a \
         rebuild"
    );

    // No teardown: there is no schema, and the one Redis entry is under a code no other test
    // can name and expires with the 300s TTL (module docs).
}

/// The one `languages` row §4's first read resolves, with the audit columns a real row would
/// carry. `language_id` is what the value read filters on below.
fn language_row(code: &LanguageCode) -> language::Model {
    language::Model {
        language_id: 7,
        code: code.as_str().to_owned(),
        name: "Zzz Test Locale".to_owned(),
        is_rtl: false,
        is_default: false,
        created_on: Utc::now(),
        created_by: String::new(),
        updated_on: None,
        updated_by: None,
        is_deleted: false,
        deleted_on: None,
    }
}

/// A `resource_keys` row for §4's second read. The service projects it into two columns, so only
/// `resource_key_id` and `key` are load-bearing.
fn key_row(resource_key_id: i64, key: &str) -> resource_key::Model {
    resource_key::Model {
        resource_key_id,
        key: key.to_owned(),
        created_on: Utc::now(),
        created_by: String::new(),
        is_deleted: false,
        deleted_on: None,
    }
}

/// A `resource_values` row for §4's third read, pointing at `resource_key_id`.
fn value_row(resource_key_id: i64, value: &str) -> resource_value::Model {
    resource_value::Model {
        resource_value_id: resource_key_id,
        language_id: 7,
        resource_key_id,
        value: value.to_owned(),
        created_on: Utc::now(),
        created_by: String::new(),
        updated_on: None,
        updated_by: None,
        is_deleted: false,
        deleted_on: None,
    }
}

// === Case 2: the cache is gone =================================================

/// An unreachable cache serves the **correct** catalogue from the database and leaves **one
/// `WARN`** behind, carrying the key's namespace and neither the value nor the code
/// (technical-spec §6, D21/D22, security §2 **[HARD]**).
///
/// One behaviour — "a cache outage is a miss an operator is told about" — and it takes both
/// halves to be that behaviour. Correct data alone would also describe a service that returns
/// the right thing while an outage goes unnoticed for a week; a `WARN` alone would also describe
/// one that logs and then 500s. The fail-open posture is D21's, expressed in `cached_get`'s
/// return type: an `Option`, so there is no error for the service to propagate and no `Cache`
/// variant in `AppError`.
///
/// The third assertion is the security one. `cached_get` logs `namespace_of(key)` — everything
/// up to and including the last `:` — and the code goes *last* in the key precisely so that cut
/// removes it. Both negative scans run against sentinels unique to this test, so a line another
/// test wrote can neither satisfy nor falsify them.
#[tokio::test]
async fn an_unreachable_cache_answers_from_the_database_and_warns_without_leaking_the_key() {
    let logs = log_capture();
    let code = unique_code();
    let schema = PrivateSchema::migrated().await;
    let save_key = seed_catalogue(&schema, &code, UNLOGGABLE_TEXT, CANCEL_TEXT).await;
    let service = schema.service(unreachable_cache().await);

    let catalogue = service.resources(&code).await;

    assert_eq!(
        catalogue.as_ref().ok(),
        Some(&BTreeMap::from([
            (SAVE_KEY.to_owned(), UNLOGGABLE_TEXT.to_owned()),
            (CANCEL_KEY.to_owned(), CANCEL_TEXT.to_owned()),
        ])),
        "an unreachable cache must not change the answer: the database is the source of truth \
         and it is still reachable (§6), got: {catalogue:?}"
    );

    let logged = logs.contents();
    let fallbacks: Vec<&str> = logged
        .lines()
        .filter(|line| line.contains(FALLBACK_WARNING))
        .collect();
    assert!(
        fallbacks
            .iter()
            .any(|line| line.contains("WARN") && line.contains(RESOURCES_NAMESPACE)),
        "a failed cached read must leave a WARN naming the key's namespace, or the outage is \
         invisible to an operator (§6); the matching lines were: {fallbacks:?}"
    );
    assert!(
        !logged.contains(UNLOGGABLE_TEXT),
        "no log line may carry a cached body: the value is response data and belongs in the \
         response only (security §2)"
    );
    assert!(
        !logged.contains(code.as_str()),
        "no log line may carry the key's final segment: it is caller-influenced, which is why \
         `namespace_of` cuts everything after the last ':' and why the code goes last (§5)"
    );

    // The value row is untouched by all this — the retirement case is next, and this one must
    // not be read as having proved anything about it.
    assert!(
        !save_key.is_deleted,
        "the arrangement wrote a live key; nothing here retires one"
    );

    schema.teardown().await;
}

// === Case 3: a retired key, through the service ================================

/// A string whose **key** has been soft-deleted is absent from what `resources` returns, even
/// though its own row is still live (technical-spec §4, §15, D16).
///
/// `tests/i18n_repository.rs` case 11 proves the *mechanism* on three hand-written reads and
/// case 12 proves it is load-bearing by running the joined statement that breaks it. Neither
/// touches the service, and that is the gap this closes: the invariant is a property of the read
/// *shape* — three reads plus an in-memory join — and nothing in `resources` names `is_deleted`
/// (CLAUDE rule 5), so an optimiser collapsing the three into one join would keep every
/// repository-tier test green and start serving retired text. This test is what fails instead.
///
/// The database is real because that is the whole point: D16's filter lives in
/// `Repository::filtered_select`, which needs a statement and a server to be the thing under
/// test. A cache would let the assertion pass on a stale entry, so the live handle is used with
/// a code no other test can name, and the entry it writes at the end is written *after* the read
/// that matters.
#[tokio::test]
async fn a_string_whose_key_is_soft_deleted_is_absent_from_the_catalogue() {
    let _logs = log_capture();
    let code = unique_code();
    let schema = PrivateSchema::migrated().await;
    let save_key = seed_catalogue(&schema, &code, SAVE_TEXT, CANCEL_TEXT).await;
    let service = schema.service(common::test_cache().await);
    let retired = RepositoryFactory::new(schema.conn.clone())
        .repository::<resource_key::Entity>(&common::anonymous_session())
        .delete(save_key.into_active_model(), false)
        .await
        .expect("the soft delete of the key succeeds");

    let catalogue = service
        .resources(&code)
        .await
        .expect("the catalogue read succeeds with a retired key in the table");

    assert!(retired, "the soft delete affected the key row");
    assert_eq!(
        catalogue,
        BTreeMap::from([(CANCEL_KEY.to_owned(), CANCEL_TEXT.to_owned())]),
        "a retired key's string must be gone while the live key's string remains — an empty \
         map would satisfy the first half for the wrong reason (§15)"
    );
    assert!(
        !catalogue.values().any(|text| text == SAVE_TEXT),
        "the retired key's text must not reach the response under any identifier"
    );

    schema.teardown().await;
}
