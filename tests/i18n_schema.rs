//! **Migration tier** for the three i18n tables: the constraints the *database* enforces
//! (tasks.md persistence box 4, technical-spec §1 and §17).
//!
//! Every assertion here is that **Postgres refuses a write**, not that the application
//! declines to attempt one. That distinction is the whole reason this tier exists. After
//! this slice the localization service holds no `is_deleted` condition anywhere (CLAUDE
//! rule 5 forbids one; D16's filter in `Repository::filtered_select` is what applies it),
//! it never counts default languages, and it never writes at all — the reference-data CRUD
//! slice owns the writer. So there is no application code that could catch a second live
//! default, a mixed-case code, or two live translations of one key: if an index or a check
//! is spelled wrong, nothing else in the process notices, and the wrongness surfaces as
//! data rather than as an error. These nine tests are the only thing standing there.
//!
//! ## The harness, and why the schema vanishes
//!
//! Same shape as `tests/user_repository.rs` and `tests/password_reset_code_guards.rs`: the
//! **real** migration set ([`Migrator::up`]) is applied inside a transaction that is always
//! rolled back, so every statement runs against the exact tables, partial indexes, check
//! constraint and foreign keys a deployment gets — the mitigation for SeaORM having no
//! compile-time SQL verification (D14). Postgres has transactional DDL, so the three tables
//! and every row written against them disappear when the transaction drops; there is no
//! teardown and no ordering dependency, and `app_dev` stays at zero applied migrations
//! (testing.md [HARD], `tests/common`). This suite does not drive the assembled router, so
//! D26's private-schema exception does not apply — the transaction is the isolation.
//!
//! ## Why this is not `tests/migrations.rs`, and not through `Repository<E>`
//!
//! `tests/migrations.rs` tests the migration **runner** — `status`, `up`, `down`, and the
//! binary's exit code — and is indifferent to what the migrations contain. This file tests
//! what three specific migrations **produced**. Different subject, so a separate binary,
//! which also keeps the runner suite from slowly becoming a schema suite. `tests/i18n.rs`
//! (router tier) arrives later in the same spec; this is its schema-tier sibling.
//!
//! And every statement below is raw SQL through [`ConnectionTrait::query_one_raw`] /
//! [`execute_raw`](ConnectionTrait::execute_raw) rather than a repository call, because at
//! this point in the spec **the entities do not exist yet** — they are the next three boxes.
//! That is a happy accident rather than a compromise: a repository write would route through
//! `Repository::add`'s audit stamping and `delete`'s soft-delete path, and a bug in either
//! could mask or manufacture a constraint violation. Speaking SQL directly to the connection
//! means the only thing that can refuse a write here is the schema.
//!
//! Values are **bound**, never interpolated (security §6). Table and column names cannot be
//! bound, so they are fixed literals inside the `const` statements — no test-supplied string
//! reaches an identifier position.
//!
//! ## A failed statement poisons a Postgres transaction
//!
//! Once a statement raises an error, every later statement in the same transaction gets
//! `current transaction is aborted, commands ignored until end of transaction block` — which
//! would make any follow-up assertion pass or fail for reasons that have nothing to do with
//! the schema. So the shape here is deliberate and uniform: **a test that provokes a
//! violation provokes exactly one, asserts on it, and then touches the transaction no
//! further.** No `SAVEPOINT` is needed anywhere, and the read-back a reuse test would
//! otherwise want is unnecessary — the reuse cases provoke nothing, so their `Ok` *is* the
//! assertion.
//!
//! ## Nine cases: five refusals and four reuses
//!
//! §17 names three refusals by hand — a non-lower-case code, a second live default, a duplicate
//! live `(language_id, resource_key_id)` — and then asks for "the reuse case for **each**
//! partial unique". §1 declares **four** partial unique indexes, not three: `ux_languages_code`,
//! `ux_languages_single_default`, `ux_resource_keys_key` and `ux_resource_values_language_key`.
//! So the refusal for each of the two §17 does not name individually (`ux_languages_code`,
//! `ux_resource_keys_key`) is here too, and there are four reuse cases rather than three.
//!
//! **Each partial unique needs both halves, and this is why.** A refusal test cannot see the
//! predicate: an index spelled without `WHERE "is_deleted" = false` refuses the duplicate
//! exactly as the correct one does, and every refusal test stays green — while a soft-deleted
//! row now occupies its value permanently, so soft delete is not soft and the only lifecycle
//! these tables have is a one-way door. Nothing fails, nothing logs; a code, a key or a
//! `(language, key)` pair simply becomes unusable. The reuse case is the only test that can
//! tell the two spellings apart.

mod common;

use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbErr, SqlErr, Statement, Value,
};
use sea_orm_migration::MigratorTrait;

use rust_backend::migrations::Migrator;

// === Harness ===================================================================

/// Connects, opens a doomed transaction, and applies the **real** migration set inside it.
///
/// The connection is returned alongside the transaction so the caller keeps it alive for the
/// transaction's whole life; every test binds it to `_conn` and lets both drop, which rolls
/// back (no commit anywhere in the suite).
async fn migrated() -> (DatabaseConnection, DatabaseTransaction) {
    let conn = common::test_connection().await;
    let txn = common::begin(&conn).await;
    Migrator::up(&txn, None)
        .await
        .expect("apply the real migration set inside the test transaction");
    (conn, txn)
}

/// Inserts one **live** `languages` row and returns the id the database assigned.
///
/// Only `code`, `name` and `is_default` are supplied. `is_deleted` takes its `DEFAULT false`,
/// `deleted_on` and both `updated_*` stay null, and `created_on` / `created_by` are stamped
/// here the way the repository would (`''` is the anonymous author) — this suite has no
/// repository to stamp them, since the entities do not exist yet.
///
/// Returns `Result` rather than panicking: the violating call site in each refusal test *wants*
/// the error, and every arranging call site adds its own `.expect`.
async fn insert_language(
    txn: &DatabaseTransaction,
    code: &str,
    is_default: bool,
) -> Result<i64, DbErr> {
    const SQL: &str = r#"
        INSERT INTO "languages"
            ("code", "name", "is_rtl", "is_default", "created_on", "created_by")
        VALUES ($1, $2, false, $3, now(), '')
        RETURNING "language_id"
    "#;

    let name = format!("Language {code}");
    let values: Vec<Value> = vec![code.into(), name.into(), is_default.into()];

    query_returning_id(txn, SQL, values, "language_id").await
}

/// Inserts one **live** `resource_keys` row and returns the id the database assigned.
///
/// There are no `updated_*` columns to leave null — that absence is the table's defining
/// feature (technical-spec §1) and it is why the `resource_key` entity declines `Updatable`.
async fn insert_resource_key(txn: &DatabaseTransaction, key: &str) -> Result<i64, DbErr> {
    const SQL: &str = r#"
        INSERT INTO "resource_keys" ("key", "created_on", "created_by")
        VALUES ($1, now(), '')
        RETURNING "resource_key_id"
    "#;

    query_returning_id(txn, SQL, vec![key.into()], "resource_key_id").await
}

/// Inserts one **live** `resource_values` row and returns the id the database assigned.
///
/// Both ids must name existing rows or the foreign keys refuse the insert, which is why every
/// caller inserts a language and a key first and reads their generated ids back.
async fn insert_resource_value(
    txn: &DatabaseTransaction,
    language_id: i64,
    resource_key_id: i64,
    value: &str,
) -> Result<i64, DbErr> {
    const SQL: &str = r#"
        INSERT INTO "resource_values"
            ("language_id", "resource_key_id", "value", "created_on", "created_by")
        VALUES ($1, $2, $3, now(), '')
        RETURNING "resource_value_id"
    "#;

    let values: Vec<Value> = vec![language_id.into(), resource_key_id.into(), value.into()];

    query_returning_id(txn, SQL, values, "resource_value_id").await
}

/// Runs an `INSERT ... RETURNING <id_column>` and reads the assigned key back.
///
/// The backend is taken from the connection rather than hard-coded, so a statement is rendered
/// for the dialect it is actually sent to.
async fn query_returning_id(
    txn: &DatabaseTransaction,
    sql: &str,
    values: Vec<Value>,
    id_column: &str,
) -> Result<i64, DbErr> {
    let statement = Statement::from_sql_and_values(txn.get_database_backend(), sql, values);

    txn.query_one_raw(statement)
        .await?
        .ok_or_else(|| DbErr::Custom("an INSERT ... RETURNING produced no row".to_owned()))?
        .try_get::<i64>("", id_column)
}

/// Soft-deletes one `languages` row, exactly as `Repository::delete(_, false)` will: the row
/// stays, `is_deleted` flips, `deleted_on` is stamped. This is the *only* way a row leaves the
/// partial indexes' predicates, so it is the arrangement every reuse test needs.
async fn soft_delete_language(txn: &DatabaseTransaction, language_id: i64) {
    const SQL: &str = r#"
        UPDATE "languages" SET "is_deleted" = true, "deleted_on" = now()
        WHERE "language_id" = $1
    "#;

    execute_by_id(txn, SQL, language_id).await;
}

/// Soft-deletes one `resource_keys` row. See [`soft_delete_language`].
async fn soft_delete_resource_key(txn: &DatabaseTransaction, resource_key_id: i64) {
    const SQL: &str = r#"
        UPDATE "resource_keys" SET "is_deleted" = true, "deleted_on" = now()
        WHERE "resource_key_id" = $1
    "#;

    execute_by_id(txn, SQL, resource_key_id).await;
}

/// Soft-deletes one `resource_values` row. See [`soft_delete_language`].
async fn soft_delete_resource_value(txn: &DatabaseTransaction, resource_value_id: i64) {
    const SQL: &str = r#"
        UPDATE "resource_values" SET "is_deleted" = true, "deleted_on" = now()
        WHERE "resource_value_id" = $1
    "#;

    execute_by_id(txn, SQL, resource_value_id).await;
}

/// Runs a single-row `UPDATE ... WHERE <pk> = $1` and asserts it touched exactly one row.
///
/// The row count is checked here rather than at each call site: a soft delete that matched
/// nothing would leave the *original* row live, and a reuse test would then be asserting that
/// the database permits an outright duplicate — passing while proving the opposite of its name.
async fn execute_by_id(txn: &DatabaseTransaction, sql: &str, id: i64) {
    let statement =
        Statement::from_sql_and_values(txn.get_database_backend(), sql, vec![Value::from(id)]);

    let result = txn
        .execute_raw(statement)
        .await
        .expect("the soft-delete UPDATE runs");

    assert_eq!(
        result.rows_affected(),
        1,
        "the soft delete must flip exactly the one row it addressed; nothing left live"
    );
}

// === Assertions ================================================================

/// Asserts `error` is a unique-constraint violation raised by the index named `index`.
///
/// Naming the index is the point. "The insert failed" would also be satisfied by a NOT NULL, a
/// foreign key, a `varchar` overflow, or a type mismatch — every one of which would make a test
/// pass while the index it claims to be about had been dropped. So the classification (SQLSTATE
/// 23505, which sea-orm maps to [`SqlErr::UniqueConstraintViolation`]) *and* the index name in
/// the driver's message are both required, and the failure message says which index was
/// expected and what invariant it carries.
#[track_caller]
fn assert_unique_violation(error: &DbErr, index: &str, invariant: &str) {
    match error.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(message)) => assert!(
            message.contains(index),
            "expected the database to refuse this write with `{index}` ({invariant}), but the \
             violation names some other constraint: {message}"
        ),
        _ => panic!(
            "expected a unique-constraint violation on `{index}` ({invariant}); the write was \
             refused, but not by that index — a NOT NULL, a foreign key or a type error would \
             make this test pass for the wrong reason, so it fails instead. Actual error: {error}"
        ),
    }
}

/// Asserts `error` is a check-constraint violation raised by the constraint named `constraint`.
///
/// [`DbErr::sql_err`] classifies only unique and foreign-key violations — sea-orm 2.0's own doc
/// on that method says so and points anything else at the driver error — so a CHECK is
/// recognised from the message instead. The **name** is what is matched, not the wording around
/// it: nothing else in the schema is called `ck_languages_code_lowercase`, so no other refusal
/// of the same insert can satisfy this, and Postgres's phrasing is free to change.
#[track_caller]
fn assert_check_violation(error: &DbErr, constraint: &str, invariant: &str) {
    let text = error.to_string();

    assert!(
        text.contains(constraint),
        "expected the database to refuse this write with `{constraint}` ({invariant}); it was \
         refused, but not by that constraint. Actual error: {text}"
    );
}

// === languages: ck_languages_code_lowercase =====================================

/// The stored `code` is canonical because the **database** says so, not because a writer
/// remembers to lowercase (technical-spec §1, §11). That is what lets the catalogue lookup be
/// one `to_lowercase` on the input and a plain-equality hit on `ux_languages_code`, instead of
/// a `lower()` on the column that no bare-column index can answer — the lesson
/// `m20260726_000003_canonical_lowercase_email` had to learn on `users.email`.
#[tokio::test]
async fn a_language_code_that_is_not_lower_case_is_refused() {
    let (_conn, txn) = migrated().await;

    // `pt-BR` is the realistic mistake: a correctly-cased BCP 47 tag, which is exactly what a
    // writer copying from a spec or an `Accept-Language` header would hand over.
    let error = insert_language(&txn, "pt-BR", false)
        .await
        .expect_err("a code that is not already lower case violates the check constraint");

    assert_check_violation(
        &error,
        "ck_languages_code_lowercase",
        "codes are stored lower case, so the lookup never needs lower() on the column",
    );

    // Nothing further runs against `txn`: the failed statement above has aborted it (module
    // docs), so any follow-up read would fail for that reason rather than for a schema one.
}

// === languages: ux_languages_code ===============================================

/// One live row per code. The index is also the access path the catalogue lookup uses, so its
/// absence would be both a correctness and a plan regression.
#[tokio::test]
async fn a_second_live_language_with_the_same_code_is_refused() {
    let (_conn, txn) = migrated().await;

    insert_language(&txn, "en", false)
        .await
        .expect("the first live language inserts");

    // Not a default, so `ux_languages_single_default` cannot fire and steal the attribution:
    // the only index the second row can violate is the one on `code`.
    let error = insert_language(&txn, "en", false)
        .await
        .expect_err("a second live row with the same code violates the partial unique index");

    assert_unique_violation(
        &error,
        "ux_languages_code",
        "at most one live language per code",
    );
}

/// The **predicate** on `ux_languages_code`, which the refusal test above cannot see: a plain
/// unique index would refuse the duplicate too, and would also make a retired code unusable
/// forever, so soft delete would not be soft. Retirement-and-recreation is the flow, and it has
/// to work.
#[tokio::test]
async fn a_live_language_may_reuse_the_code_of_a_soft_deleted_one() {
    let (_conn, txn) = migrated().await;
    let retired = insert_language(&txn, "en", false)
        .await
        .expect("the first live language inserts");
    soft_delete_language(&txn, retired).await;

    let recreated = insert_language(&txn, "en", false).await;

    let recreated = recreated.expect(
        "a soft-deleted language releases its code: `ux_languages_code` is partial on \
         `is_deleted = false`, so a live row may take the code back",
    );
    assert_ne!(
        recreated, retired,
        "the reused code belongs to a genuinely new row, not to the retired one"
    );
}

// === languages: ux_languages_single_default =====================================

/// "At most one default language" is a database invariant rather than a rule a future writer has
/// to remember (technical-spec §1) — and there is no writer yet, so the index is the only place
/// the rule can live. `GET /api/languages` promises at most one element carries `isDefault: true`
/// (§9); this is what makes that a fact about the data instead of a hope about the editor.
#[tokio::test]
async fn a_second_live_default_language_is_refused() {
    let (_conn, txn) = migrated().await;

    insert_language(&txn, "en", true)
        .await
        .expect("the first live default language inserts");

    // A *different* code, so `ux_languages_code` cannot fire: the second row is refused for
    // claiming the default slot and for nothing else, which is what the assertion below pins.
    let error = insert_language(&txn, "pt", true)
        .await
        .expect_err("a second live default violates the single-default index");

    assert_unique_violation(
        &error,
        "ux_languages_single_default",
        "at most one live default language",
    );
}

/// The `is_deleted = false` half of `ux_languages_single_default`'s predicate. Without it a
/// soft-deleted default would occupy the slot forever and no live row could ever be marked
/// default again — the migration's module doc names this as the second reason the index is
/// partial, and this is the test that would go red if the clause were dropped while the refusal
/// test above stayed green.
#[tokio::test]
async fn a_live_language_may_become_default_once_the_previous_default_is_soft_deleted() {
    let (_conn, txn) = migrated().await;
    let retired = insert_language(&txn, "en", true)
        .await
        .expect("the first live default language inserts");
    soft_delete_language(&txn, retired).await;

    let replacement = insert_language(&txn, "pt", true).await;

    replacement.expect(
        "a soft-deleted default releases the default slot: `ux_languages_single_default` is \
         partial on `is_deleted = false`, so changing the default language is possible",
    );
}

// === resource_keys: ux_resource_keys_key ========================================

/// One live row per key. The reference indexes this column not at all, so two rows may share a
/// key there and which one wins a catalogue is whatever order the planner returned — an
/// inconsistency this port deliberately does not mirror (the migration's module doc).
#[tokio::test]
async fn a_second_live_resource_key_with_the_same_key_is_refused() {
    let (_conn, txn) = migrated().await;

    insert_resource_key(&txn, "GENERAL_SAVE")
        .await
        .expect("the first live resource key inserts");

    let error = insert_resource_key(&txn, "GENERAL_SAVE")
        .await
        .expect_err("a second live row with the same key violates the partial unique index");

    assert_unique_violation(
        &error,
        "ux_resource_keys_key",
        "at most one live resource key per key",
    );
}

/// The predicate on `ux_resource_keys_key`, and it is load-bearing here in a way it is not
/// elsewhere: this table has **no update path at all** (no `updated_*` columns, and the entity
/// declines `Updatable`), so retire-then-recreate is the *only* lifecycle its rows have. A plain
/// unique index would make the first soft delete a one-way door.
#[tokio::test]
async fn a_live_resource_key_may_reuse_the_key_of_a_soft_deleted_one() {
    let (_conn, txn) = migrated().await;
    let retired = insert_resource_key(&txn, "GENERAL_SAVE")
        .await
        .expect("the first live resource key inserts");
    soft_delete_resource_key(&txn, retired).await;

    let recreated = insert_resource_key(&txn, "GENERAL_SAVE").await;

    let recreated = recreated.expect(
        "a soft-deleted key releases its spelling: `ux_resource_keys_key` is partial on \
         `is_deleted = false`, so the one lifecycle this table has is not a one-way door",
    );
    assert_ne!(
        recreated, retired,
        "the reused key belongs to a genuinely new row, not to the retired one"
    );
}

// === resource_values: ux_resource_values_language_key ===========================

/// One live translation per key per language. Without it a key could hold two live values in one
/// language and which one the catalogue served would be whatever order the planner returned
/// (technical-spec §1) — the same class of bug as two rows sharing a key, one table down.
#[tokio::test]
async fn a_second_live_value_for_one_language_and_key_is_refused() {
    let (_conn, txn) = migrated().await;
    let language = insert_language(&txn, "en", false)
        .await
        .expect("the parent language inserts");
    let key = insert_resource_key(&txn, "GENERAL_SAVE")
        .await
        .expect("the parent resource key inserts");

    insert_resource_value(&txn, language, key, "Save")
        .await
        .expect("the first live value for the pair inserts");

    // A different `value`, so this is unmistakably a second *translation* of one key rather
    // than a byte-identical row: the pair is what the index keys on, and the text is irrelevant
    // to it.
    let error = insert_resource_value(&txn, language, key, "Store")
        .await
        .expect_err("a second live value for one (language, key) violates the unique index");

    assert_unique_violation(
        &error,
        "ux_resource_values_language_key",
        "at most one live translation per key per language",
    );
}

/// The predicate on `ux_resource_values_language_key`. Correcting a translation by retiring the
/// old row and inserting a new one is the obvious shape for the future writer, and under a plain
/// unique index the *first* soft delete would burn the `(language, key)` pair forever — the trap
/// the reference's non-partial index actually has (the migration's module doc). This is the test
/// that catches the predicate going missing while the refusal test above still passes.
#[tokio::test]
async fn a_live_value_may_reuse_the_language_and_key_of_a_soft_deleted_one() {
    let (_conn, txn) = migrated().await;
    let language = insert_language(&txn, "en", false)
        .await
        .expect("the parent language inserts");
    let key = insert_resource_key(&txn, "GENERAL_SAVE")
        .await
        .expect("the parent resource key inserts");
    let retired = insert_resource_value(&txn, language, key, "Save")
        .await
        .expect("the first live value for the pair inserts");
    soft_delete_resource_value(&txn, retired).await;

    let recreated = insert_resource_value(&txn, language, key, "Store").await;

    let recreated = recreated.expect(
        "a soft-deleted value releases its (language, key) pair: the index is partial on \
         `is_deleted = false`, so a translation can be corrected by retire-then-insert",
    );
    assert_ne!(
        recreated, retired,
        "the corrected translation is a genuinely new row, not the retired one"
    );
}
