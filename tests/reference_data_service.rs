//! **Service-tier behaviour** for the lookup half of `ReferenceDataService`: the read-through, the
//! invalidation map, and the fail-open posture when the store is gone (reference-data-crud
//! technical-spec §5, §7, §8; tasks.md box 16). **Bare `§` references in this file are to that
//! spec.**
//!
//! Five properties, one per test, and every one of them needs a *reachable* Redis — which is
//! exactly why they are not in the service's own `#[cfg(test)]` module. That module runs against a
//! handle pointed at a dead port on purpose and says so in as many words: "the behaviour with a
//! *reachable* cache — a miss populating it, a second call issuing no query, each write forgetting
//! exactly its own key — needs a real store and is the test-agent box". This is that box. Nothing
//! here repeats what a `MockDatabase` alone already pins over there (the key literal, the category
//! last, the emitted SQL, the two active models).
//!
//! 1. **A miss populates the cache and the next call issues no query** (§5). The read-through is
//!    the entire reason a category's rows are read once instead of on every dropdown render.
//! 2. **A create discards its own category key and nothing else** (§7).
//! 3. **An update discards the stored row's category key and nothing else** (§7).
//! 4. **A delete discards the stored row's category key and nothing else** (§7).
//! 5. **An unreachable cache still commits the write, and says so once** (§8, D37/D21). The
//!    fail-open half is a *correctness* claim — `cached_forget` returns `()`, so a cache fault
//!    cannot become an `AppError` — and the `WARN` half is an *operability* one: a category left
//!    stale until its TTL with no log line is a support ticket nobody can answer.
//!
//! ## What is deliberately **not** here: "a rolled-back write invalidates nothing"
//!
//! The box asks for it and it has no referent on this side. Every lookup write is a **single
//! statement** under autocommit — `create_lookup` is one `INSERT`, `update_lookup` and
//! `delete_lookup` are one `SELECT` then one `UPDATE` with the `SELECT` unable to fail *after* the
//! write — so there is no transaction to roll back and therefore no state in which the write fails
//! and an eviction still fires. `ReferenceDataService`'s own module doc says the same thing from
//! the production side: "six of the seven writes below are a single statement, so their own
//! autocommit *is* the commit". Manufacturing a rollback here would mean inventing a transaction
//! the production path does not open, and the test would then be asserting a property of the
//! fixture.
//!
//! The real version of the assertion lives on `set_default_language`, the one path in the slice
//! that opens a [`UnitOfWork`] and whose forget sits **outside** the `match` that commits or rolls
//! back. It belongs to the language-tests box, and it is left there. Reported rather than faked.
//!
//! ## Two stores, two isolation strategies, both deliberate
//!
//! **Postgres — a private schema per test (D26), not a rolled-back transaction.**
//! `ReferenceDataService` holds a [`RepositoryFactory`] over a *pooled* [`DatabaseConnection`], so
//! a transaction opened here is invisible to it and every fixture write would land outside the
//! rollback. The answer is D26's, and the harness is `tests/i18n_service.rs`'s:
//! [`ConnectOptions::set_schema_search_path`] to a per-run name, `CREATE SCHEMA`,
//! [`Migrator::up`] inside it, `DROP SCHEMA … CASCADE` at the end, plus a sweep of any same-prefix
//! schema older than [`STALE_SCHEMA_SECS`] so a panicking test self-heals on the next run.
//! `seaql_migrations` lands in the private schema too, so **`public` stays at zero applied
//! migrations** — which `tests/migrations.rs` asserts and would notice.
//!
//! **Redis — a category no other test can name.** There is no transaction to roll back, no `DEL`
//! on [`RedisHandle`] outside `cached_forget`, and no per-test database index that would help
//! anyway (it would isolate this binary from the others but not its own tests from each other, nor
//! this run from the last one four minutes ago). So isolation comes from the *key*: `lookup:v1:{type}`
//! puts the category last (§7), and [`unique_category`] invents one from the clock, the pid and a
//! counter. No two tests here, no two parallel binaries and no two runs can collide, and a leftover
//! entry cannot decide an outcome. The debris is bounded and self-clearing: a handful of entries per
//! test, expiring at the service's `RESOURCE_CACHE_TTL` (300s).
//!
//! That same property is what makes "and no others" assertable at all — see [`Bystanders`].
//!
//! [`ConnectOptions::set_schema_search_path`]: sea_orm::ConnectOptions::set_schema_search_path
//! [`RepositoryFactory`]: rust_backend::infrastructure::persistence::RepositoryFactory
//! [`UnitOfWork`]: rust_backend::infrastructure::persistence::UnitOfWork

mod common;

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::Utc;
use sea_orm::{
    ColumnTrait, ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection,
    MockDatabase, Statement,
};
use sea_orm_migration::MigratorTrait;
use tracing::Level;

use rust_backend::core::entities::lookup;
use rust_backend::core::enums::UserRole;
use rust_backend::core::lookup_type::LookupType;
use rust_backend::core::services::general::reference_data::IReferenceDataService;
use rust_backend::core::settings::config::RedisSettings;
use rust_backend::infrastructure::persistence::{Q, RepositoryFactory};
use rust_backend::migrations::Migrator;
use rust_backend::services::general::reference_data::ReferenceDataService;
use rust_backend::utilities::redis::RedisHandle;
use rust_backend::web::middlewares::current_user::{AdminActor, CurrentUser};

// === Fixture values ============================================================

/// The name every per-test schema starts with, and the sweep's `LIKE` pattern.
const SCHEMA_PREFIX: &str = "test_refdata_service_";

/// How old a leftover schema must be before the sweep drops it. Longer than a whole `cargo test`
/// run, so a concurrently running suite's live schema is never taken out from under it; short
/// enough that the next run cleans up after a crashed one.
const STALE_SCHEMA_SECS: u64 = 600;

/// The literal part of the category key, as §7 spells it — everything `cached_forget` may log of
/// it, and the prefix every key this suite reads is built from.
///
/// Written out rather than imported because `lookups_cache_key` is private to the service, which is
/// the right place for it: this suite is asserting from *outside* that the documented key is the
/// one the store actually holds, and importing the builder would make that assertion circular. The
/// service's own tests pin the literal from the inside.
const LOOKUPS_NAMESPACE: &str = "lookup:v1:";

/// A **localization** key, in the family §7 says a lookup write must never reach. See
/// [`Bystanders`] for why it is spelled here rather than imported (it cannot be — the localization
/// service keeps its key builders `pub(crate)`).
const RESOURCES_NAMESPACE: &str = "i18n:v1:res:";

/// How long a planted bystander entry lives. The service's own TTL, so a leftover expires on the
/// same schedule as the entries the service itself writes.
const BYSTANDER_TTL: Duration = Duration::from_secs(300);

/// The body planted at a bystander key: recognisable, and not JSON any response shape here would
/// parse into, so it can never be mistaken for a cached lookup body.
const BYSTANDER_BODY: &str = "a bystander entry no lookup write may discard";

/// The actor every write below is performed by. A concrete id rather than an anonymous session,
/// because `add` and `update` stamp `created_by` / `updated_by` from it (CLAUDE rule 6) — and a
/// write whose author is empty would hide a service that dropped the session on the floor.
const ADMIN_ACTOR: i64 = 7;

/// The `WARN` [`RedisHandle::cached_forget`] emits when the store cannot be reached. Matched as a
/// substring, so the surrounding rendering is free to change; the *message* is what an operator
/// greps for.
const DISCARD_WARNING: &str = "a cached entry could not be discarded";

/// A lookup `code` no other test, suite or crate uses, and a **sentinel**: "this text is nowhere in
/// the log" is then a claim about *this* test's data, which a line another test wrote can neither
/// satisfy nor falsify (security §2 [HARD]). Lower case with hyphens, so §12's `^[a-z0-9_-]+$`
/// admits it unfolded.
const UNLOGGABLE_CODE: &str = "code-that-no-log-line-may-ever-carry";

/// Distinguishes concurrently-running tests within one process.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// The process-wide log buffer, installed as the global `tracing` subscriber by whichever test gets
/// there first.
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

/// A category name no other test will name — this suite's whole Redis isolation strategy (module
/// docs).
///
/// `zz_test_xxxxxxxx`: eighteen characters of `[a-z0-9_]`, which is §4's grammar, well inside the
/// 64-character bound, and already lower case so `LookupType` folds nothing. Underscores rather
/// than hyphens because a *category* admits no `-` — the `code` alphabet is the wider one, and the
/// two are asserted apart in `src/core/dtos/lookup.rs` and `src/core/lookup_type.rs`.
fn unique_category() -> LookupType {
    LookupType::parse(&format!("zz_test_{:08x}", nonce()))
        .expect("the generated category matches §4's grammar")
}

/// `lookup:v1:{category}` — the key §7 gives that category, built from the literal rather than from
/// the service's private builder ([`LOOKUPS_NAMESPACE`] says why).
fn lookups_key(category: &LookupType) -> String {
    format!("{LOOKUPS_NAMESPACE}{}", category.as_str())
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

/// The administrator proof every write below needs. Building it *is* the authorization check (§9):
/// there is no other constructor, so a test cannot reach a write path without performing it, and
/// neither can a handler.
fn admin() -> AdminActor {
    AdminActor::elevate(&CurrentUser {
        user_id: ADMIN_ACTOR,
        role: UserRole::Admin,
    })
    .expect("an administrator elevates")
}

/// The global log subscriber, installed exactly once per process.
///
/// It must be *global*: `tracing` caches per-callsite interest against the global dispatcher, so a
/// callsite first reached with no subscriber installed caches "never enabled" for the whole process.
/// Every test in this file calls this before it touches the service — including the four that assert
/// nothing about logs — so the `WARN` callsite in `cached_forget` can never be reached first by a
/// test that had no subscriber.
///
/// `WARN` rather than a lower ceiling: the only positive claim here is about a `WARN`, and the
/// negative scans are cheaper and sharper with the mock's own instrumentation kept out of the
/// buffer.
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
/// Deliberately **not** `common::tolerant_cache()`, which targets `redis://localhost:6379`: that is
/// dead in this repo's compose setup (Redis is remapped to 6380) and alive on any machine running a
/// default Redis, so a test resting on it would quietly stop testing anything. Port 1 is refused
/// rather than dropped, so the failure is immediate and no test waits out a timeout.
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
    /// One connection serves as both admin and application pool: `SET search_path` to a schema that
    /// does not exist yet is legal in Postgres, so the pool can be opened before the `CREATE SCHEMA`
    /// its own connection then runs (`tests/auth.rs`).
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
    fn service(&self, cache: RedisHandle) -> ReferenceDataService {
        ReferenceDataService::new(RepositoryFactory::new(self.conn.clone()), cache)
    }

    /// The stored row with that id, or `None` — through the repository, so D16's filter applies and
    /// a retired row reads as absent (CLAUDE rule 5).
    async fn row(&self, id: i64) -> Option<lookup::Model> {
        RepositoryFactory::new(self.conn.clone())
            .repository::<lookup::Entity>(&common::anonymous_session())
            .get_single(Q::<lookup::Entity>::new().filter(lookup::Column::LookupId.eq(id)))
            .await
            .expect("the read-back succeeds")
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
/// Every failure is swallowed: two concurrent tests may pick the same victim, and losing that race
/// is not a test failure. The `\_` escapes are real — `_` is a single-character wildcard in `LIKE`,
/// so the unescaped pattern would match names that merely resemble the prefix.
async fn drop_stale_schemas(conn: &DatabaseConnection) {
    let listing = Statement::from_string(
        DatabaseBackend::Postgres,
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_refdata\_service\_%'",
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

/// The two cache entries a lookup write must leave **alone**, and the reason "exactly its own key"
/// is a testable claim rather than an aspiration.
///
/// §7 gives every lookup write one key to forget. "One" has two halves, and the second is the one a
/// suite usually forgets: a write that discarded the whole key space would satisfy "my category is
/// gone" perfectly. So each invalidation test plants two survivors first and asserts they are still
/// there afterwards:
///
/// - **A sibling**, `lookup:v1:{another category}` — the *same* family, differing only in the final
///   segment. This is what a pattern delete (`SCAN lookup:v1:*`) would take out, which is precisely
///   the implementation `src/utilities/redis/operations.rs` refuses to offer and this is the test that would notice
///   it arriving. Warmed through `lookups` itself rather than planted, so it is a genuine entry the
///   production read wrote.
/// - **A foreigner**, `i18n:v1:res:{code}` — a different family entirely, standing in for every key
///   in the store that is not this service's. A `FLUSHDB` in an invalidation path is absurd until
///   somebody writes one; the rate limiter's `rl:` counters live in the same store, and clearing
///   those under an attack in progress is the failure this guards against.
///
/// The localization key is spelled from a literal because the localization service keeps
/// `resources_cache_key` and `LANGUAGES_CACHE_KEY` `pub(crate)` — invisible from an integration
/// binary. The consequence is stated rather than hidden: if that service ever bumps its own `v1`,
/// this key becomes one nothing reads, and the assertion weakens to "the write did not delete an
/// arbitrary foreign key" without failing. The sibling half carries the sharper claim regardless,
/// and it is built from a live production write.
///
/// `i18n:v1:langs` — the *fixed* localization key — is deliberately **not** used: it has no variable
/// segment, so a parallel binary driving a language write would delete it legitimately and this
/// suite would report a lookup bug that did not exist.
struct Bystanders {
    /// `lookup:v1:{sibling category}`.
    sibling: String,
    /// `i18n:v1:res:{unique code}`.
    foreign: String,
}

impl Bystanders {
    /// Warms a second category through the service and plants one localization entry, asserting
    /// both are present before the act — a survivor that was never there survives everything.
    async fn arrange(service: &ReferenceDataService, cache: &RedisHandle) -> Self {
        let sibling_category = unique_category();
        service
            .lookups(&sibling_category)
            .await
            .expect("the sibling category reads");
        let sibling = lookups_key(&sibling_category);

        let foreign = format!("{RESOURCES_NAMESPACE}zz-{:08x}", nonce());
        cache
            .cached_put(&foreign, BYSTANDER_BODY, BYSTANDER_TTL)
            .await;

        assert!(
            cache.cached_get(&sibling).await.is_some(),
            "arrangement: the sibling category must be cached before the act, or its survival \
             proves nothing"
        );
        assert_eq!(
            cache.cached_get(&foreign).await.as_deref(),
            Some(BYSTANDER_BODY),
            "arrangement: the foreign entry must be present before the act, or its survival \
             proves nothing"
        );

        Self { sibling, foreign }
    }

    /// Both entries are still exactly where they were.
    async fn assert_intact(&self, cache: &RedisHandle) {
        assert!(
            cache.cached_get(&self.sibling).await.is_some(),
            "the write discarded another category's entry: §7 gives it one key, and a second \
             category's readers now pay for a write that had nothing to do with them"
        );
        assert_eq!(
            cache.cached_get(&self.foreign).await.as_deref(),
            Some(BYSTANDER_BODY),
            "the write reached outside the `lookup:` family — the same store holds the rate \
             limiter's counters, and clearing those under an attack in progress is what this \
             forbids"
        );
    }
}

/// One row in the shape `get_list` hands the service, for the mocked read. Only `lookup_id`, `code`
/// and `name` survive into `LookupSummary`; the rest is what a real row carries.
fn stored_row(lookup_id: i64, category: &LookupType, code: &str, name: &str) -> lookup::Model {
    lookup::Model {
        lookup_id,
        lookup_type: category.as_str().to_owned(),
        code: code.to_owned(),
        name: name.to_owned(),
        created_on: Utc::now(),
        created_by: ADMIN_ACTOR.to_string(),
        updated_on: None,
        updated_by: None,
        is_deleted: false,
        deleted_on: None,
    }
}

// === Case 1: the read-through ==================================================

/// A miss reads the database, stores the response, and **the next call issues no query at all**
/// (§5).
///
/// "Issues no query" is asserted twice, by two independent mechanisms, because it is the one claim
/// here a test can appear to make without making it — calling `lookups` twice and comparing the two
/// arrays would pass identically against a service with no cache in it.
///
/// 1. **The statement log.** [`MockDatabase`] records every statement, and `into_transaction_log`
///    *drains* what it records (a `mem::take` behind the mock's mutex), so calling it on a clone of
///    the same handle after each call yields that call's statements alone. One after the miss —
///    §5's single ordered read — and, the assertion that matters, **zero** after the hit.
/// 2. **The exhausted result buffer.** The mock is loaded with exactly one result set. A second
///    query would be answered with "query_results buffer is empty", which surfaces as an
///    `AppError::Database` and fails the second `expect` below. So even if the drain semantics ever
///    changed, a stray query could not pass this test quietly.
///
/// The final assertion is the one that makes the cached entry a *response body* rather than some
/// private encoding: what the store holds is byte-for-byte what `serde_json` makes of the array, so
/// a hit is a parse and not a rebuild (§5), and `src/core/dtos/lookup.rs`'s round-trip test is about the
/// same bytes.
#[tokio::test]
async fn a_cache_miss_populates_the_cache_and_the_next_call_issues_no_query() {
    let _logs = log_capture();
    let category = unique_category();
    let cache = common::test_cache().await;
    let conn = MockDatabase::new(DatabaseBackend::Postgres)
        .append_query_results([vec![
            stored_row(1, &category, "pt", "Portugal"),
            stored_row(2, &category, "gb", "United Kingdom"),
        ]])
        .into_connection();
    let service = ReferenceDataService::new(RepositoryFactory::new(conn.clone()), cache.clone());

    let from_database = service
        .lookups(&category)
        .await
        .expect("the miss is served from the mocked rows");
    let after_miss = conn.clone().into_transaction_log();
    let from_cache = service
        .lookups(&category)
        .await
        .expect("the second call is served without touching the database");
    let after_hit = conn.into_transaction_log();

    assert_eq!(
        after_miss.len(),
        1,
        "a miss issues §5's one ordered read and nothing else, got: {after_miss:?}"
    );
    assert!(
        after_hit.is_empty(),
        "a hit must issue no statement at all — the cached body *is* the response body (§5), \
         got: {after_hit:?}"
    );
    assert_eq!(
        from_cache, from_database,
        "the cached response must be the response the database produced, in the same order"
    );
    assert_eq!(
        cache
            .cached_get(&lookups_key(&category))
            .await
            .expect("the miss stored the array under the key §7 documents"),
        serde_json::to_string(&from_database).expect("the array serializes"),
        "the stored entry must be the serialized response body, so a hit is a parse and not a \
         rebuild"
    );

    // No teardown: there is no schema, and the one Redis entry is under a category no other test
    // can name and expires with the 300s TTL (module docs).
}

// === Cases 2-4: §7's three lookup rows ==========================================
//
// One test per row of §7's invalidation table, each asserting both halves of "exactly its own key":
// the category's entry is gone, and the two [`Bystanders`] are not. The three are separate tests
// rather than one loop because the arrangements genuinely differ — a create needs no row, an update
// and a delete need one — and a loop would have to build the union of them and then explain which
// parts each case ignores.

/// A create discards its own category's entry — which is what makes **the first entry in a
/// previously empty category visible on the very next read** instead of after a full TTL (§5, §7).
///
/// The arrangement is the sharp case on purpose: the category is read *while empty*, and §5 caches
/// that empty array deliberately ("the alternative is that every empty category pays for Postgres
/// on every request forever"). That decision is what creates the obligation this test discharges —
/// without the forget, `[]` would be served for 300 seconds after the row landed, and the
/// administrator who just created it would be told their save did nothing.
#[tokio::test]
async fn a_create_discards_its_own_category_and_leaves_every_other_key_alone() {
    let _logs = log_capture();
    let category = unique_category();
    let cache = common::test_cache().await;
    let schema = PrivateSchema::migrated().await;
    let service = schema.service(cache.clone());
    let key = lookups_key(&category);
    let empty = service
        .lookups(&category)
        .await
        .expect("the empty category reads");
    let bystanders = Bystanders::arrange(&service, &cache).await;

    assert!(empty.is_empty(), "arrangement: the category starts empty");
    assert_eq!(
        cache.cached_get(&key).await.as_deref(),
        Some("[]"),
        "arrangement: §5 caches the empty array, which is the whole reason the forget below has \
         to happen"
    );

    let created = service
        .create_lookup(&admin(), &category, "pt", "Portugal")
        .await
        .expect("the create lands");

    assert!(
        cache.cached_get(&key).await.is_none(),
        "the create left the empty array cached; the entry it just wrote is invisible until the \
         TTL expires (§7, §8)"
    );
    bystanders.assert_intact(&cache).await;
    assert_eq!(
        service
            .lookups(&category)
            .await
            .expect("the category re-reads"),
        vec![created],
        "the very next read must show the new entry, with no waiting"
    );

    schema.teardown().await;
}

/// An update discards the entry of the category **the stored row belongs to** (§7).
///
/// The request names no category and cannot: `lookup_type` is immutable (§16 decision 4), so the
/// only authority for which key to forget is the row that was just written. That is why
/// `forget_category` re-reads it from the stored model instead of taking a parameter, and why a
/// single key is enough here at all.
#[tokio::test]
async fn an_update_discards_its_stored_category_and_leaves_every_other_key_alone() {
    let _logs = log_capture();
    let category = unique_category();
    let cache = common::test_cache().await;
    let schema = PrivateSchema::migrated().await;
    let service = schema.service(cache.clone());
    let key = lookups_key(&category);
    let created = service
        .create_lookup(&admin(), &category, "pt", "Portugal")
        .await
        .expect("the arranging create lands");
    service
        .lookups(&category)
        .await
        .expect("the category reads, re-populating the entry the create discarded");
    let bystanders = Bystanders::arrange(&service, &cache).await;

    assert!(
        cache.cached_get(&key).await.is_some(),
        "arrangement: the category is cached before the update"
    );

    let updated = service
        .update_lookup(&admin(), created.id, "pt", "Portuguese Republic")
        .await
        .expect("the update lands");

    assert!(
        cache.cached_get(&key).await.is_none(),
        "the update left the pre-edit array cached; the old name serves until the TTL (§7)"
    );
    bystanders.assert_intact(&cache).await;
    assert_eq!(
        service
            .lookups(&category)
            .await
            .expect("the category re-reads"),
        vec![updated],
        "the very next read must show the edited entry"
    );

    schema.teardown().await;
}

/// A delete discards the retired row's category entry (§7).
///
/// The delete is **soft** — the row survives with `is_deleted` set — so nothing but D16's filter
/// keeps it out of the next read, and nothing but this forget keeps the *cached* array from serving
/// it anyway. The final assertion is therefore about both at once: the re-read is empty, which it
/// could only be if the entry was discarded *and* the filtered read excluded the retired row.
#[tokio::test]
async fn a_delete_discards_its_stored_category_and_leaves_every_other_key_alone() {
    let _logs = log_capture();
    let category = unique_category();
    let cache = common::test_cache().await;
    let schema = PrivateSchema::migrated().await;
    let service = schema.service(cache.clone());
    let key = lookups_key(&category);
    let created = service
        .create_lookup(&admin(), &category, "pt", "Portugal")
        .await
        .expect("the arranging create lands");
    service
        .lookups(&category)
        .await
        .expect("the category reads, re-populating the entry the create discarded");
    let bystanders = Bystanders::arrange(&service, &cache).await;

    assert!(
        cache.cached_get(&key).await.is_some(),
        "arrangement: the category is cached before the delete"
    );

    service
        .delete_lookup(&admin(), created.id)
        .await
        .expect("the retire lands");

    assert!(
        cache.cached_get(&key).await.is_none(),
        "the retire left the array cached; a retired entry keeps appearing in every dropdown \
         until the TTL (§7)"
    );
    bystanders.assert_intact(&cache).await;
    assert!(
        service
            .lookups(&category)
            .await
            .expect("the category re-reads")
            .is_empty(),
        "the very next read must be empty — the entry was discarded and D16's filter excludes \
         the retired row"
    );

    schema.teardown().await;
}

// === Case 5: the cache is gone ==================================================

/// An unreachable cache **still commits the write**, and leaves exactly one kind of `WARN` behind,
/// carrying the key's namespace and neither the category nor the code (§8, D37/D21, security §2
/// [HARD]).
///
/// One behaviour — "a cache outage costs staleness, never a failed save" — and it takes both halves
/// to be that behaviour. A durable row alone would also describe a service that silently stops
/// invalidating and tells nobody; a `WARN` alone would also describe one that logs and then answers
/// 500 to an administrator whose row is already in the table. The fail-open posture is D37's,
/// expressed in `cached_forget`'s return type: `()`, so there is no error for the service to
/// propagate and no `Cache` variant in `AppError` for it to propagate as.
///
/// The row is read back through a **separate** repository over the same schema rather than trusted
/// from the returned `LookupSummary`, because the summary is what the service *built* and the
/// question is what the database *kept*.
///
/// The last two assertions are the security ones. `cached_forget` logs `namespace_of(key)` —
/// everything up to and including the last `:` — and §7 puts the category last precisely so that cut
/// removes it. Both scans run against values unique to this test, so a line another test wrote can
/// neither satisfy nor falsify them.
#[tokio::test]
async fn an_unreachable_cache_still_commits_the_write_and_warns_without_leaking_the_category() {
    let logs = log_capture();
    let category = unique_category();
    let schema = PrivateSchema::migrated().await;
    let service = schema.service(unreachable_cache().await);

    let created = service
        .create_lookup(&admin(), &category, UNLOGGABLE_CODE, "Portugal")
        .await
        .expect("a write must not fail because the cache is unreachable (§8, D37)");

    assert_eq!(
        schema.row(created.id).await.map(|row| row.code),
        Some(UNLOGGABLE_CODE.to_owned()),
        "the row must be in the table: the insert committed before the forget was even attempted"
    );

    let logged = logs.contents();
    let discards: Vec<&str> = logged
        .lines()
        .filter(|line| line.contains(DISCARD_WARNING))
        .collect();
    assert!(
        discards
            .iter()
            .any(|line| line.contains("WARN") && line.contains(LOOKUPS_NAMESPACE)),
        "a failed invalidation must leave a WARN naming the key's namespace, or a category stale \
         for a full TTL is invisible to an operator (§8); the matching lines were: {discards:?}"
    );
    assert!(
        !logged.contains(category.as_str()),
        "no log line may carry the key's final segment: it is caller-influenced, which is why \
         `namespace_of` cuts everything after the last ':' and why §7 puts the category last"
    );
    assert!(
        !logged.contains(UNLOGGABLE_CODE),
        "no log line may carry the written row's data (security §2)"
    );

    schema.teardown().await;
}
