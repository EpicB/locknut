//! The migration runner's observable behaviour (tasks.md §9, box 1).
//!
//! The set is no longer empty: Phase 2 (spec 2026-07-24-user-authentication) added the
//! first migration, `m20260724_000001_create_users`. These tests exercise the runner
//! against that real set — `status` and listing pending migrations succeed against a
//! fresh database, `up` applies every registered migration and leaves nothing pending,
//! `down` reverts what `up` applied — and that a `migrate` command whose database is
//! unreachable exits non-zero rather than silently. Every one of those calls, the real
//! `CREATE TABLE` and partial-index DDL included, runs inside a transaction that is
//! always rolled back.
//!
//! ## Every library-level call runs inside a rolled-back transaction
//!
//! [`MigratorTrait::up`] / [`down`](MigratorTrait::down) take the connection as
//! `IntoSchemaManagerConnection`, and [`status`](MigratorTrait::status) /
//! [`get_pending_migrations`](MigratorTrait::get_pending_migrations) take it as
//! `&C: ConnectionTrait`. A `&DatabaseTransaction` satisfies both, so — exactly like the
//! rest of the harness (`tests/common/mod.rs`) — each call runs inside a doomed
//! transaction. The `seaql_migrations` bookkeeping table the migrator installs is created
//! inside that transaction and vanishes on rollback: no pollution, no teardown, and no
//! ordering dependency between these tests or with the rest of the suite.
//!
//! ## The runbook's revert and re-apply
//!
//! Two tests here are the library half of what the deploy runbook tells an operator (spec
//! 2026-09-23-deploy-runbook-and-cold-start-budget §4, criteria 3 and 4): one `migrate down`
//! leaves ten migrations applied with only the two `session_version` columns gone, and a second
//! `migrate up` succeeds and applies nothing. The runbook's handoff records the process-level
//! run; these pin the same outcome inside the rolled-back transaction, by migration, table and
//! column name.

mod common;

use locknut::migrations::Migrator;
use sea_orm::{ConnectionTrait, DatabaseTransaction, Statement, Value};
use sea_orm_migration::{Migration, MigratorTrait};

/// The migration a one-step `migrate down` reverts today, and the two columns its `down` drops.
///
/// Named rather than read off the tail of the set, because the runbook's revert is written
/// against exactly this migration: one registered after it changes what `migrate down`
/// reverts, and the precondition in the test below fails naming this one, which is the moment
/// the runbook's migration table and this test both need re-reading.
const NEWEST_MIGRATION: &str = "m20261123_000011_add_session_versions";

/// The (table, column) pairs [`NEWEST_MIGRATION`] adds.
const NEWEST_COLUMNS: [(&str, &str); 2] = [
    ("users", "session_version"),
    ("refresh_tokens", "session_version"),
];

/// Every table the ten migrations before [`NEWEST_MIGRATION`] create, oldest first, read from
/// `src/migrations/`.
///
/// **Nine, not ten.** `m20260726_000003_canonical_lowercase_email` creates no table: it
/// rewrites `users.email` and re-keys the index on it. So ten surviving migrations leave nine
/// tables. `seaql_migrations` is the migrator's own bookkeeping, not the set's, and is not
/// listed.
const SURVIVING_TABLES: [&str; 9] = [
    "users",
    "refresh_tokens",
    "password_reset_codes",
    "languages",
    "resource_keys",
    "resource_values",
    "lookups",
    "uploads",
    "outbox_messages",
];

/// The names of `migrations`, in the order the migrator returned them (registration order,
/// oldest first).
fn migration_names(migrations: Vec<Migration>) -> Vec<String> {
    migrations
        .iter()
        .map(|migration| migration.name().to_owned())
        .collect()
}

/// Whether `table` exists in the schema this transaction's DDL lands in.
///
/// `current_schema()` is the first schema on the connection's `search_path` that exists. On
/// [`common::test_connection`] that is `public`, and it is where every migration's unqualified
/// `CREATE TABLE` puts its table. Filtering on it keeps out tables that other suites have
/// committed in schemas of their own (`tests/auth.rs`'s per-test schemas, `tests/worker.rs`'s),
/// so a leftover `outbox_messages` elsewhere can neither fake a presence nor hide an absence.
/// Same read as `tests/outbox_schema.rs::table_exists`; `table` is bound, never interpolated
/// (security §6).
async fn table_exists(txn: &DatabaseTransaction, table: &str) -> bool {
    const SQL: &str = r#"
        SELECT count(*)::bigint AS "present"
        FROM "information_schema"."tables"
        WHERE "table_name" = $1 AND "table_schema" = current_schema()
    "#;

    let statement =
        Statement::from_sql_and_values(txn.get_database_backend(), SQL, vec![Value::from(table)]);

    txn.query_one_raw(statement)
        .await
        .expect("the information_schema read succeeds")
        .expect("count(*) always returns a row")
        .try_get::<i64>("", "present")
        .expect("the count decodes as a bigint")
        > 0
}

/// Whether `table` has `column`, in the same schema [`table_exists`] reads and for the same
/// reason, over `information_schema.columns`. Both names are bound, never interpolated
/// (security §6).
async fn column_exists(txn: &DatabaseTransaction, table: &str, column: &str) -> bool {
    const SQL: &str = r#"
        SELECT count(*)::bigint AS "present"
        FROM "information_schema"."columns"
        WHERE "table_name" = $1 AND "column_name" = $2 AND "table_schema" = current_schema()
    "#;

    let statement = Statement::from_sql_and_values(
        txn.get_database_backend(),
        SQL,
        vec![Value::from(table), Value::from(column)],
    );

    txn.query_one_raw(statement)
        .await
        .expect("the information_schema read succeeds")
        .expect("count(*) always returns a row")
        .try_get::<i64>("", "present")
        .expect("the count decodes as a bigint")
        > 0
}

#[tokio::test]
async fn status_on_a_fresh_database_succeeds() {
    let conn = common::test_connection().await;
    let txn = common::begin(&conn).await;

    let result = Migrator::status(&txn).await;

    result.expect("status on a fresh database succeeds");
}

#[tokio::test]
async fn a_fresh_database_reports_all_registered_migrations_pending() {
    let conn = common::test_connection().await;
    let txn = common::begin(&conn).await;

    // `get_pending_migrations` installs the bookkeeping table itself before reading it,
    // so no separate `install` call is needed (sea-orm-migration 2.0.0 migrator.rs). A
    // fresh database has applied none, so every registered migration is pending —
    // asserting against `migrations().len()` rather than a literal count keeps this true
    // as the set grows.
    let before = Migrator::get_pending_migrations(&txn)
        .await
        .expect("listing pending migrations on a fresh database succeeds");

    assert_eq!(
        before.len(),
        Migrator::migrations().len(),
        "a fresh database reports every registered migration as pending"
    );
    assert!(
        !before.is_empty(),
        "the set is non-empty: Phase 2 added the first migration"
    );

    Migrator::up(&txn, None)
        .await
        .expect("applying every pending migration succeeds");

    let after = Migrator::get_pending_migrations(&txn)
        .await
        .expect("listing pending migrations after `up` succeeds");

    assert!(
        after.is_empty(),
        "after applying every migration nothing remains pending"
    );
}

#[tokio::test]
async fn up_applies_the_registered_migration_set() {
    let conn = common::test_connection().await;
    let txn = common::begin(&conn).await;

    // `None` applies every pending migration. The set now carries the `users` migration,
    // which creates the table and — via a raw `execute_unprepared` on the same
    // connection, which here is this rolled-back transaction — its partial unique index.
    // Postgres DDL is transactional, so both apply inside the doomed transaction and
    // vanish on rollback; this is the end-to-end proof that `up` runs cleanly there.
    let result = Migrator::up(&txn, None).await;

    result.expect("applying the registered migration set succeeds");
}

#[tokio::test]
async fn down_reverts_the_registered_migration_set() {
    let conn = common::test_connection().await;
    let txn = common::begin(&conn).await;

    // `down` only reverts migrations that were applied, so the set is applied first: the
    // `up` -> `down` round-trip is what proves each migration's `down` actually reverses
    // its `up` (the `users` migration drops the table, and its partial index with it).
    // All of it runs inside the rolled-back transaction.
    Migrator::up(&txn, None)
        .await
        .expect("applying the registered migration set succeeds");

    let result = Migrator::down(&txn, None).await;

    result.expect("reverting the registered migration set succeeds");
}

#[tokio::test]
async fn reverting_one_step_leaves_ten_applied_and_only_the_session_version_columns_gone() {
    // The revert the runbook prints. `migrate down` with no `--steps` is
    // `Migrator::down(conn, Some(1))` (`src/main.rs::run_migration`), so this is that command's
    // library half, run against a schema at the newest migration, and the one test of that
    // migration's own `down`. It pins the state the operator is left in: which migrations the
    // bookkeeping reports, that both columns the newest one added are gone, and that every
    // table the other ten created is still there, each checked by name.
    let conn = common::test_connection().await;
    let txn = common::begin(&conn).await;
    Migrator::up(&txn, None)
        .await
        .expect("applying the registered migration set succeeds");
    let registered = migration_names(Migrator::get_migration_files());
    assert_eq!(
        registered.last().map(String::as_str),
        Some(NEWEST_MIGRATION),
        "the runbook's one-step revert is written against `{NEWEST_MIGRATION}` being the newest \
         migration; one registered after it changes what `migrate down` reverts, so the \
         runbook's migration table and this test both need updating"
    );
    for (table, column) in NEWEST_COLUMNS {
        assert!(
            column_exists(&txn, table, column).await,
            "`{table}.{column}` must exist before the revert, or its absence below proves nothing"
        );
    }

    Migrator::down(&txn, Some(1))
        .await
        .expect("reverting one step succeeds");

    let applied = migration_names(
        Migrator::get_applied_migrations(&txn)
            .await
            .expect("listing applied migrations after the revert succeeds"),
    );
    assert_eq!(
        applied,
        &registered[..registered.len() - 1],
        "one step reverts the newest migration and only it: every older one stays applied"
    );
    assert_eq!(
        applied.len(),
        10,
        "after one revert `migrate status` must report ten applied (spec \
         2026-09-23-deploy-runbook-and-cold-start-budget, criterion 4)"
    );
    for (table, column) in NEWEST_COLUMNS {
        assert!(
            !column_exists(&txn, table, column).await,
            "`{table}.{column}` must be gone after reverting `{NEWEST_MIGRATION}`"
        );
    }
    for table in SURVIVING_TABLES {
        assert!(
            table_exists(&txn, table).await,
            "`{table}` must survive a one-step revert: `{NEWEST_MIGRATION}` creates no table"
        );
    }
}

#[tokio::test]
async fn a_second_up_on_a_current_schema_succeeds_and_applies_nothing() {
    // Criterion 3's no-op half. A second `migrate up`, run after the first has finished,
    // against a schema already at the newest migration, must succeed rather than fail on a
    // `CREATE TABLE` that already exists, and must apply nothing. "Nothing" is checked in the
    // table the migrator itself reads: the bookkeeping rows are identical before and after,
    // `applied_at` included, so a re-applied or re-recorded migration shows up here even if
    // its DDL happened to be idempotent.
    let conn = common::test_connection().await;
    let txn = common::begin(&conn).await;
    Migrator::up(&txn, None)
        .await
        .expect("the first up applies the registered migration set");
    let bookkeeping_before = Migrator::get_migration_models(&txn)
        .await
        .expect("reading the bookkeeping after the first up succeeds");

    let second = Migrator::up(&txn, None).await;

    second.expect("a second up against a schema at the newest migration succeeds");
    let pending = migration_names(
        Migrator::get_pending_migrations(&txn)
            .await
            .expect("listing pending migrations after the second up succeeds"),
    );
    assert!(
        pending.is_empty(),
        "nothing may be pending after the second up, but these are: {pending:?}"
    );
    assert_eq!(
        Migrator::get_migration_models(&txn)
            .await
            .expect("reading the bookkeeping after the second up succeeds"),
        bookkeeping_before,
        "the second up must leave the bookkeeping untouched: a changed or added row is a \
         migration applied twice"
    );
}

#[test]
fn a_failing_migrate_command_exits_non_zero() {
    // The real binary is exercised here, not a library call, because "exits non-zero" is a
    // process-level contract (`main`'s `anyhow::Result` becomes the exit code), not one a
    // migrator call inside this process can prove.
    //
    // The URL points at port 1 with nothing listening, so the connection is refused
    // immediately — no long wait — and the two-character password keeps the literal under
    // the secret-scan hook's three-character threshold.
    //
    // The other settings the configuration requires are passed too. Left to a developer's
    // `.env` they are missing on CI, and the process exits non-zero at the configuration
    // instead — this test passing for the wrong reason, which the second assertion catches.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_locknut"))
        .args(["migrate", "status"])
        // `load` reads `config/default.toml` relative to the working directory.
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("APP__DATABASE__URL", "postgres://app:ap@127.0.0.1:1/nope")
        .env("APP__DATABASE__CONNECT_TIMEOUT_SECS", "1")
        .env("APP__REDIS__URL", common::test_redis_url())
        .env("APP__AUTH__JWT_SECRET", common::TEST_JWT_SECRET)
        .output()
        .expect("the locknut binary runs");

    assert!(
        !output.status.success(),
        "migrate status against an unreachable database must exit non-zero"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("connecting to the database"),
        "the process has to fail at the database, not before it:\n{stderr}"
    );
}
