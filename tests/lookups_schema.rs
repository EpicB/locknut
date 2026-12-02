//! **Migration tier** for `lookups`: the constraints the *database* enforces (tasks.md
//! persistence box 2, technical-spec §1 and §19).
//!
//! Every assertion here is that **Postgres refuses a write**, not that the application
//! declines to attempt one. `tests/i18n_schema.rs` is this suite's older sibling and states
//! the general case; `lookups` differs from the three i18n tables in one respect that makes
//! the tier easier to talk yourself out of and no less necessary: this table *is* created in
//! the same slice as its writer. There will shortly be a `LookupType` newtype lower-casing the
//! category at the boundary (§4), a validator on the code, and a service translating a
//! collision into `AppError::Conflict` without a pre-check (§6). None of that is what these
//! four constraints defend.
//!
//! What they defend is the write that did **not** come through the application — an import, a
//! `psql` session, a later endpoint that forgets the newtype — which the migration's module doc
//! names as the only kind of write this table had until this slice, and which is exactly the
//! write no service-tier or router-tier test can reach. A row that got in as `("Currencies",
//! "USD")` would be invisible to every read for `"currencies"` and, because the category read
//! caches under `lookup:v1:{type}`, would quietly occupy a second cache entry that no
//! invalidation ever forgets. So the tests below go in as **raw SQL against the transaction**:
//! nothing validates first, and the only thing that can refuse a statement here is the schema.
//!
//! ## The harness, and why the schema vanishes
//!
//! Same shape as `tests/i18n_schema.rs`, `tests/user_repository.rs` and
//! `tests/password_reset_code_guards.rs`: the **real** migration set ([`Migrator::up`]) is
//! applied inside a transaction that is always rolled back, so every statement runs against the
//! exact table, partial index and check constraints a deployment gets — the mitigation for
//! SeaORM having no compile-time SQL verification (D14). Postgres has transactional DDL, so the
//! table and every row written against it disappear when the transaction drops; there is no
//! teardown and no ordering dependency, and the test database stays at zero applied migrations
//! (testing.md [HARD], `tests/common`). This suite does not drive the assembled router, so
//! D26's private-schema exception does not apply — the transaction is the isolation.
//!
//! Values are **bound**, never interpolated (security §6). Table and column names cannot be
//! bound, so they are fixed literals inside the `const` statements — no test-supplied string
//! reaches an identifier position.
//!
//! ## A failed statement poisons a Postgres transaction
//!
//! Once a statement raises an error, every later statement in the same transaction gets
//! `current transaction is aborted, commands ignored until end of transaction block` — which
//! would make any follow-up assertion pass or fail for reasons that have nothing to do with the
//! schema. So the shape here is the one `tests/i18n_schema.rs` established: **a test that
//! provokes a violation provokes exactly one, asserts on it, and then touches the transaction
//! no further.** No `SAVEPOINT` is needed anywhere, and the reuse test needs no read-back — it
//! provokes nothing, so its `Ok` *is* the assertion.
//!
//! ## The cases
//!
//! Four are the box's, and the reuse case is the load-bearing one:
//!
//! 1. a second **live** row with the same `(lookup_type, code)` is refused by
//!    `ux_lookups_type_code`;
//! 2. a soft-deleted row does **not** block a live one reusing its pair — the only test that
//!    can see the `WHERE "is_deleted" = false` predicate, because a plain unique index passes
//!    the other three and fails only this one;
//! 3. a non-lower-case `lookup_type` is refused by `ck_lookups_type_lowercase`;
//! 4. a non-lower-case `code` is refused by `ck_lookups_code_lowercase`.
//!
//! A fifth is here beyond the box's four, flagged in the handoff rather than slipped in: two
//! categories may both hold a `us`. The migration states that claim in as many words beside the
//! index — "Uniqueness ... holds over `(lookup_type, code)`, never over `code` alone" — and no
//! other test in this file can tell a composite key from a key on `code` alone. Cases 1 and 2
//! pass either way; cases 3 and 4 never touch the index at all.
//!
//! Each refusal test names the **constraint** that must have fired, never merely that the write
//! failed. Three constraints and four `NOT NULL`s guard this table, so "the insert errored"
//! would be satisfied by any of them and would keep passing after the one under test was
//! dropped. That is why case 3 supplies a lower-case `code` and case 4 a lower-case
//! `lookup_type`: each provokes exactly one of the two checks, so a schema that collapsed them
//! into a single constraint over both columns fails case 4 rather than passing both.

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
/// transaction's whole life; every test binds it to `_conn` and lets both drop, which rolls back
/// (no commit anywhere in the suite).
async fn migrated() -> (DatabaseConnection, DatabaseTransaction) {
    let conn = common::test_connection().await;
    let txn = common::begin(&conn).await;
    Migrator::up(&txn, None)
        .await
        .expect("apply the real migration set inside the test transaction");
    (conn, txn)
}

/// Inserts one **live** `lookups` row and returns the id the database assigned.
///
/// Only `lookup_type`, `code` and `name` are supplied. `is_deleted` takes its `DEFAULT false`,
/// `deleted_on` and both `updated_*` stay null, and `created_on` / `created_by` are stamped here
/// the way `Repository::add` would (`''` is the anonymous author) — this suite has no repository
/// to stamp them, and deliberately so: a repository write would route through the audit stamping
/// and the D16 filter, either of which could mask or manufacture a constraint violation.
///
/// `name` is derived rather than taken as a parameter because no constraint in this table
/// concerns it; every test that varies something varies the two columns that are constrained.
///
/// Returns `Result` rather than panicking: the violating call site in each refusal test *wants*
/// the error, and every arranging call site adds its own `.expect`.
async fn insert_lookup(
    txn: &DatabaseTransaction,
    lookup_type: &str,
    code: &str,
) -> Result<i64, DbErr> {
    const SQL: &str = r#"
        INSERT INTO "lookups" ("lookup_type", "code", "name", "created_on", "created_by")
        VALUES ($1, $2, $3, now(), '')
        RETURNING "lookup_id"
    "#;

    let name = format!("Lookup {code}");
    let values: Vec<Value> = vec![lookup_type.into(), code.into(), name.into()];

    // The backend is taken from the connection rather than hard-coded, so the statement is
    // rendered for the dialect it is actually sent to.
    let statement = Statement::from_sql_and_values(txn.get_database_backend(), SQL, values);

    txn.query_one_raw(statement)
        .await?
        .ok_or_else(|| DbErr::Custom("an INSERT ... RETURNING produced no row".to_owned()))?
        .try_get::<i64>("", "lookup_id")
}

/// Soft-deletes one `lookups` row, exactly as `Repository::delete(_, false)` will: the row stays,
/// `is_deleted` flips, `deleted_on` is stamped. This is the *only* way a row leaves
/// `ux_lookups_type_code`'s predicate, so it is the arrangement the reuse test needs.
///
/// The row count is asserted here rather than at the call site: a soft delete that matched
/// nothing would leave the *original* row live, and the reuse test would then be asserting that
/// the database permits an outright duplicate — passing while proving the opposite of its name.
async fn soft_delete_lookup(txn: &DatabaseTransaction, lookup_id: i64) {
    const SQL: &str = r#"
        UPDATE "lookups" SET "is_deleted" = true, "deleted_on" = now()
        WHERE "lookup_id" = $1
    "#;

    let statement = Statement::from_sql_and_values(
        txn.get_database_backend(),
        SQL,
        vec![Value::from(lookup_id)],
    );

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
/// Naming the index is the point. "The insert failed" would also be satisfied by a `NOT NULL`,
/// either check constraint, or a `varchar(64)` overflow — every one of which would make a test
/// pass while the index it claims to be about had been dropped. So the classification (SQLSTATE
/// 23505, which sea-orm maps to [`SqlErr::UniqueConstraintViolation`]) *and* the index name in
/// the driver's message are both required, and the failure message says which index was expected
/// and what invariant it carries. Same helper, same reasoning, as `tests/i18n_schema.rs`.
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
             refused, but not by that index — a NOT NULL, a check constraint or a type error \
             would make this test pass for the wrong reason, so it fails instead. Actual error: \
             {error}"
        ),
    }
}

/// Asserts `error` is a check-constraint violation raised by the constraint named `constraint`.
///
/// [`DbErr::sql_err`] classifies only unique and foreign-key violations — sea-orm 2.0's own doc
/// on that method says so and points anything else at the driver error — so **the error shape
/// carries no variant for a CHECK** and the constraint is recognised from the message instead.
/// The *name* is what is matched, not the wording around it: nothing else in the schema is called
/// `ck_lookups_type_lowercase` or `ck_lookups_code_lowercase`, so no other refusal of the same
/// insert can satisfy this, the two checks cannot stand in for each other, and Postgres's
/// phrasing is free to change.
#[track_caller]
fn assert_check_violation(error: &DbErr, constraint: &str, invariant: &str) {
    let text = error.to_string();

    assert!(
        text.contains(constraint),
        "expected the database to refuse this write with `{constraint}` ({invariant}); it was \
         refused, but not by that constraint. Actual error: {text}"
    );
}

// === ux_lookups_type_code =======================================================

/// One live row per `(lookup_type, code)` pair. Nothing in the application will check this before
/// writing — §6 fixes the shape as the database's refusal translated to `AppError::Conflict`, with
/// **no pre-check**, because a pre-check is a race — so a create colliding with a live entry
/// returns 409 only if this index exists to raise the collision in the first place.
#[tokio::test]
async fn a_second_live_lookup_with_the_same_type_and_code_is_refused() {
    let (_conn, txn) = migrated().await;

    insert_lookup(&txn, "currencies", "usd")
        .await
        .expect("the first live lookup inserts");

    let error = insert_lookup(&txn, "currencies", "usd")
        .await
        .expect_err("a second live row with the same (lookup_type, code) violates the index");

    assert_unique_violation(
        &error,
        "ux_lookups_type_code",
        "at most one live lookup per category and code",
    );
}

/// The **predicate** on `ux_lookups_type_code`, which the refusal test above cannot see: a plain
/// unique index refuses the duplicate too, and would also make a retired code unusable forever,
/// so soft delete would not be soft. The migration's module doc states the cost in as many words
/// — retiring `("currencies", "usd")` would burn `usd` for good — and the spec's acceptance
/// criteria promise the opposite: "Creating an entry whose code matches a *retired* entry in the
/// same category succeeds." Nothing un-deletes (spec.md, Scope/Out), so retire-then-recreate is
/// the only correction this table offers and it has to work.
#[tokio::test]
async fn a_live_lookup_may_reuse_the_type_and_code_of_a_soft_deleted_one() {
    let (_conn, txn) = migrated().await;
    let retired = insert_lookup(&txn, "currencies", "usd")
        .await
        .expect("the first live lookup inserts");
    soft_delete_lookup(&txn, retired).await;

    let recreated = insert_lookup(&txn, "currencies", "usd").await;

    let recreated = recreated.expect(
        "a soft-deleted lookup releases its (lookup_type, code) pair: `ux_lookups_type_code` is \
         partial on `is_deleted = false`, so a live row may take the code back",
    );
    assert_ne!(
        recreated, retired,
        "the reused code belongs to a genuinely new row, not to a resurrected one — re-creating \
         a retired code produces a new row, it does not un-delete the old one"
    );
}

/// Uniqueness is over the **pair**, never over `code` alone. Beyond the box's four cases and
/// named in the handoff as such, because it is the only test in this file that can tell
/// `("lookup_type", "code")` from `("code")`: both refusal tests above and both checks below pass
/// under either spelling, while an index on `code` alone would make the first category to claim
/// `us` the only one that ever could — supported countries and US states could not coexist.
#[tokio::test]
async fn two_categories_may_each_hold_a_live_row_with_the_same_code() {
    let (_conn, txn) = migrated().await;
    insert_lookup(&txn, "supported_countries", "us")
        .await
        .expect("the first category's entry inserts");

    let second = insert_lookup(&txn, "currencies", "us").await;

    second.expect(
        "`ux_lookups_type_code` keys on (lookup_type, code), so one code may appear once in each \
         category",
    );
}

// === ck_lookups_type_lowercase ==================================================

/// The stored `lookup_type` is canonical because the **database** says so, not because a writer
/// remembers to lower-case (technical-spec §1). This column is a segment of the `lookup:v1:{type}`
/// cache key, so a mixed-case row would be invisible to every read for its lower-case spelling
/// *and* would occupy a second cache entry that no invalidation ever forgets. It is also what
/// keeps `ux_lookups_type_code` keyed on the bare columns rather than on `lower(...)`, so plain
/// equality uses it — the lesson `m20260726_000003_canonical_lowercase_email` learned on
/// `users.email` the expensive way.
#[tokio::test]
async fn a_lookup_type_that_is_not_lower_case_is_refused() {
    let (_conn, txn) = migrated().await;

    // `code` is lower case on purpose: the *only* constraint this row can violate is the check on
    // `lookup_type`, so the assertion below is about that constraint and cannot be satisfied by
    // its neighbour. A schema that collapsed the two checks into one over both columns would
    // still pass here — and would fail the next test, which is where the collapse is caught.
    let error = insert_lookup(&txn, "Currencies", "usd")
        .await
        .expect_err("a category that is not already lower case violates the check constraint");

    assert_check_violation(
        &error,
        "ck_lookups_type_lowercase",
        "categories are stored lower case, so equality and the cache key agree on one spelling",
    );

    // Nothing further runs against `txn`: the failed statement above has aborted it (module
    // docs), so any follow-up read would fail for that reason rather than for a schema one.
}

// === ck_lookups_code_lowercase ==================================================

/// The stored `code` is canonical for the same reason, one column over: it is half of
/// `ux_lookups_type_code`'s key and it is compared by exact equality, so `"USD"` and `"usd"` would
/// be two live entries the index is content with and every read disagrees about.
#[tokio::test]
async fn a_lookup_code_that_is_not_lower_case_is_refused() {
    let (_conn, txn) = migrated().await;

    // `lookup_type` is lower case on purpose, mirroring the test above: only the check on `code`
    // can fire. This is the half of the pair that catches the two constraints being collapsed
    // into one — a single check named for the type would refuse this row under the wrong name.
    let error = insert_lookup(&txn, "currencies", "USD")
        .await
        .expect_err("a code that is not already lower case violates the check constraint");

    assert_check_violation(
        &error,
        "ck_lookups_code_lowercase",
        "codes are stored lower case, so the category read never needs lower() on the column",
    );
}
