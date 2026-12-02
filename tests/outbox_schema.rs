//! **Migration tier** for `outbox_messages`: what the *schema* is and what the *database*
//! refuses (tasks.md box 5, technical-spec §3 and §17 tier 2, `spec.md` criterion 16).
//! **Bare `§` references in this file are to
//! `.agent-os/specs/2026-09-21-background-task-runner/technical-spec.md`.**
//!
//! Three things live here, and none of them is a statement about the application:
//!
//! - **The column census** (criterion 16) — the instrument that keeps the table structurally
//!   unable to hold a secret. Its reasoning is below, because the person this test fails for is
//!   the person about to add a payload column, and they must be able to read the argument from
//!   the failure rather than by opening a spec folder.
//! - **The foreign key**, which refuses a message addressed to an account that does not exist.
//! - **`down`**, which removes the table and takes the partial index created by raw DDL with it.
//!
//! Everything the *entity* and the *repository* do with this table — the migration-backed round
//! trip, the stamped creation audit, the settles — is `tests/outbox_message_repository.rs`, and
//! nothing below repeats any of it. Claiming is `tests/outbox_claim.rs`.
//!
//! # The census, and the column it exists to stop
//!
//! **There is no payload column, no address column and no body column in `outbox_messages`, and
//! that is the design rather than an omission** (§3). What to send is derived from `kind`; whom
//! to send it to is derived from `user_id` at send time, by reading `users.email` (§7.4). The
//! row is therefore *structurally unable* to hold a reset code, an email address or a rendered
//! message — D54's trick of making the dangerous thing unrepresentable, applied to a table
//! rather than to a type.
//!
//! That is also what keeps the reset **code** email off this queue entirely (§2b): security §3
//! hashes reset codes at rest, the plaintext exists only in the email by design, and a queue row
//! able to carry one would make this table the single exception to that rule. A table that
//! cannot express the value cannot become the exception by accident.
//!
//! So the census is a list of exactly nine names, each with the one line that says why it cannot
//! hold a secret, checked against `information_schema.columns` — and it fails in **both**
//! directions. A tenth column fails CI until somebody classifies it, which is the moment this
//! paragraph gets re-read (D62); and a classified name that has disappeared fails too, because a
//! list allowed to drift out of date stops being evidence about the live schema and becomes a
//! description of a table that no longer exists.
//!
//! # The harness, and why the schema vanishes
//!
//! Same shape as `tests/uploads_schema.rs` and `tests/lookups_schema.rs`: the **real** migration
//! set ([`Migrator::up`]) is applied inside a transaction that is always rolled back, so every
//! statement runs against the exact table, foreign key and partial index a deployment gets — the
//! mitigation for SeaORM having no compile-time SQL verification (D14). Postgres has
//! transactional DDL, so the table and every row written against it disappear when the
//! transaction drops; there is no teardown and no ordering dependency, and the test database
//! stays at zero applied migrations (testing.md `[HARD]`, `tests/common`). This suite drives no
//! router, so D26's private-schema exception does not apply: the rolled-back transaction is the
//! isolation. §17's concurrency tiers are the ones that cannot use it, and they are tasks 7 and
//! 17.
//!
//! Writes go in as **raw SQL against the transaction**, as in `tests/uploads_schema.rs`: nothing
//! validates first, no repository stamps anything, and the only thing that can refuse a
//! statement here is the schema. Values are bound, never interpolated (security §6). Table,
//! column and index names cannot be bound, so they are fixed literals inside the `const`
//! statements — no test-supplied string reaches an identifier position.
//!
//! # A failed statement poisons a Postgres transaction
//!
//! Once a statement raises an error, every later statement in the same transaction gets
//! `current transaction is aborted, commands ignored until end of transaction block`. So the
//! shape here is the one `tests/uploads_schema.rs` uses: **a test that provokes a violation
//! provokes exactly one, asserts on it, and then touches the transaction no further** — every
//! arrangement happens before the violating statement.
//!
//! [`Migrator::up`]: sea_orm_migration::MigratorTrait::up

mod common;

use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbErr, SqlErr, Statement, Value,
};
use sea_orm_migration::MigratorTrait;

use rust_backend::migrations::Migrator;

// === The census ================================================================

/// **Every column `outbox_messages` has, and the one-line reason each cannot hold a secret**
/// (criterion 16, §3). Sorted, because the read below sorts.
///
/// This is the classified list the census compares against the live schema. It is written out
/// here rather than derived from the entity, because a list derived from the entity could only
/// ever agree with itself — and the disagreement worth catching is between the *migration* and
/// this argument.
///
/// Nine entries. Adding a tenth is not a formality: the reason column is the test. If the one
/// line cannot be written for a new column, that column is exactly what the module docs above
/// describe, and the answer is §7.4's recipient snapshot rather than an entry here.
const CLASSIFIED_COLUMNS: [(&str, &str); 9] = [
    (
        "attempts",
        "an INTEGER claim counter the database increments; a number has no room for text",
    ),
    (
        "created_by",
        "the acting actor's id, stamped by the repository from the session — an account id, \
         never an address",
    ),
    (
        "created_on",
        "an instant: when the row was queued, stamped by the repository",
    ),
    (
        "delivered_at",
        "an instant: when the relay accepted the message. It records that a send happened, not \
         what was sent",
    ),
    (
        "failed_at",
        "an instant: when the message was judged undeliverable. Again a fact about the attempt, \
         not its content",
    ),
    (
        "kind",
        "a closed OutboxKind discriminant in a SMALLINT. It selects a message whose text is \
         compiled into this repository; it cannot carry one",
    ),
    (
        "next_attempt_at",
        "an instant: when the row is next due, or when its lease expires",
    ),
    (
        "outbox_message_id",
        "a BIGINT surrogate key the database assigns; it never crosses the wire",
    ),
    (
        "user_id",
        "who the message is about — **not** where it goes. The address is read from this \
         account's users row at send time (§7.4)",
    ),
];

// === Harness ===================================================================

/// Connects, opens a doomed transaction, and applies the **real** migration set inside it.
///
/// The connection is returned alongside the transaction so the caller keeps it alive for the
/// transaction's whole life; every test binds it to `_conn` and lets both drop, which rolls back
/// (there is no commit anywhere in this suite).
async fn migrated() -> (DatabaseConnection, DatabaseTransaction) {
    let conn = common::test_connection().await;
    let txn = common::begin(&conn).await;
    Migrator::up(&txn, None)
        .await
        .expect("apply the real migration set inside the test transaction");
    (conn, txn)
}

/// The column names `table` actually has, according to the database, sorted.
///
/// Read from `information_schema` rather than from the entity, because the point is to learn
/// what the *migration* produced (the reasoning in `tests/upload_repository.rs`, which reads the
/// same view for the same reason). `table` is bound, never interpolated (security §6 `[HARD]`),
/// and the result is cast to `text` so it decodes as a `String` rather than as the
/// `information_schema.sql_identifier` domain. Sorting happens in Rust, so the order is Rust's
/// byte comparison and not the database's collation.
async fn column_names(txn: &DatabaseTransaction, table: &str) -> Vec<String> {
    const SQL: &str = r#"
        SELECT "column_name"::text AS "column_name"
        FROM "information_schema"."columns"
        WHERE "table_name" = $1 AND "table_schema" = current_schema()
    "#;

    let statement =
        Statement::from_sql_and_values(txn.get_database_backend(), SQL, vec![Value::from(table)]);

    let mut names: Vec<String> = txn
        .query_all_raw(statement)
        .await
        .expect("the information_schema read succeeds")
        .iter()
        .map(|row| {
            row.try_get::<String>("", "column_name")
                .expect("every information_schema row carries a column_name")
        })
        .collect();

    names.sort();
    names
}

/// Whether `table` exists in the current schema at all.
///
/// A separate read from [`column_names`] on purpose: a dropped table and a table with no columns
/// are both an empty column list, and only one of them is what `down` is supposed to produce.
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

/// The `CREATE INDEX` statement Postgres holds for `index` in the current schema, or `None` when
/// there is no such index.
///
/// `pg_indexes` rather than `information_schema`: the standard view has no place for a **partial**
/// index's predicate, and the predicate is the whole point of this one (§3).
async fn index_definition(txn: &DatabaseTransaction, index: &str) -> Option<String> {
    const SQL: &str = r#"
        SELECT "indexdef"::text AS "indexdef"
        FROM "pg_indexes"
        WHERE "indexname" = $1 AND "schemaname" = current_schema()
    "#;

    let statement =
        Statement::from_sql_and_values(txn.get_database_backend(), SQL, vec![Value::from(index)]);

    txn.query_one_raw(statement)
        .await
        .expect("the pg_indexes read succeeds")
        .map(|row| {
            row.try_get::<String>("", "indexdef")
                .expect("a pg_indexes row carries an indexdef")
        })
}

/// Inserts one `users` row and returns the id the database assigned, so an `outbox_messages` row
/// has a parent for `fk_outbox_messages_user_id` to be satisfied by.
///
/// Raw SQL rather than a repository write, for this suite's reason: a repository write routes
/// through audit stamping and D16's filter, either of which could mask or manufacture the
/// refusal a test here is about. `tests/outbox_message_repository.rs` is where the repository's
/// own behaviour is asserted.
async fn insert_user(txn: &DatabaseTransaction, email: &str) -> i64 {
    const SQL: &str = r#"
        INSERT INTO "users"
            ("email", "password_hash", "full_name", "user_type", "created_on", "created_by")
        VALUES ($1, 'not-a-real-hash', 'Outbox Recipient', 1, now(), '')
        RETURNING "user_id"
    "#;

    let statement =
        Statement::from_sql_and_values(txn.get_database_backend(), SQL, vec![Value::from(email)]);

    txn.query_one_raw(statement)
        .await
        .expect("the parent user insert succeeds")
        .expect("an INSERT ... RETURNING produces a row")
        .try_get::<i64>("", "user_id")
        .expect("the assigned key decodes as a bigint")
}

/// Inserts one pending `outbox_messages` row for `user_id`, due now.
///
/// `kind` is the literal `1` — `OutboxKind::PasswordChanged`'s persisted discriminant — because
/// this tier is below the enum: what is under test is the column, not the mapping.
///
/// Returns `Result` rather than panicking: the violating call site wants the error, and every
/// arranging call site adds its own `.expect`.
async fn insert_outbox_message(txn: &DatabaseTransaction, user_id: i64) -> Result<i64, DbErr> {
    const SQL: &str = r#"
        INSERT INTO "outbox_messages"
            ("kind", "user_id", "next_attempt_at", "created_on", "created_by")
        VALUES (1, $1, now(), now(), $2)
        RETURNING "outbox_message_id"
    "#;

    let values: Vec<Value> = vec![user_id.into(), user_id.to_string().into()];
    let statement = Statement::from_sql_and_values(txn.get_database_backend(), SQL, values);

    txn.query_one_raw(statement)
        .await?
        .ok_or_else(|| DbErr::Custom("an INSERT ... RETURNING produced no row".to_owned()))?
        .try_get::<i64>("", "outbox_message_id")
}

// === Assertions ================================================================

/// Asserts `error` is a foreign-key violation raised by the constraint named `constraint`.
///
/// Naming the constraint is the point. "The insert failed" would also be satisfied by a
/// `NOT NULL`, a type error or a `varchar` overflow — every one of which would make this test
/// pass while `fk_outbox_messages_user_id` had been dropped. So the classification (SQLSTATE
/// 23503, which sea-orm maps to [`SqlErr::ForeignKeyConstraintViolation`]) *and* the constraint
/// name in the driver's message are both required, exactly as `tests/uploads_schema.rs` requires
/// both for its unique indexes.
#[track_caller]
fn assert_foreign_key_violation(error: &DbErr, constraint: &str, invariant: &str) {
    match error.sql_err() {
        Some(SqlErr::ForeignKeyConstraintViolation(message)) => assert!(
            message.contains(constraint),
            "expected the database to refuse this write with `{constraint}` ({invariant}), but \
             the violation names some other constraint: {message}"
        ),
        _ => panic!(
            "expected a foreign-key violation on `{constraint}` ({invariant}); the write may have \
             been refused, but not by that key — a NOT NULL or a type error would make this test \
             pass for the wrong reason, so it fails instead. Actual error: {error}"
        ),
    }
}

// === Criterion 16: the column census ===========================================

/// **The census.** `outbox_messages` carries exactly the nine columns
/// [`CLASSIFIED_COLUMNS`] classifies — no tenth, and none of the nine missing.
///
/// This is criterion 16, and it is the instrument behind §3's guarantee that the row is
/// *structurally* unable to hold a reset code, an address or a rendered body. The module docs
/// above carry the argument in full, and so does the failure message below, because the reader
/// who needs it is the one watching this test go red rather than the one browsing this file.
///
/// **It fails in both directions, and both matter.**
///
/// - *A column the list does not classify* is the direction the criterion is written for: a
///   payload column added by somebody fixing what looks like an oversight. CI stays red until
///   they write the line that says why it cannot hold a secret, and writing that line is the
///   point — it is the moment the design gets re-read (D62).
/// - *A classified name that is gone* is the direction that keeps the first one honest. A list
///   permitted to drift out of date stops being evidence about the live schema, and the next
///   unclassified column gets waved through on the grounds that the list was stale anyway.
///
/// The reasons are asserted to be non-empty before the comparison. That guard is on the
/// arrangement rather than a second behaviour under test: it stops `("payload", "")` from
/// satisfying the census, which would turn "each with its one-line reason" back into a
/// convention nobody is held to.
#[tokio::test]
async fn the_outbox_messages_table_has_exactly_the_nine_columns_the_census_classifies() {
    let (_conn, txn) = migrated().await;
    assert!(
        CLASSIFIED_COLUMNS
            .iter()
            .all(|(_, reason)| !reason.trim().is_empty()),
        "every classified column must carry the one line that says why it cannot hold an \
         address, a code or a body — an entry with a blank reason classifies nothing and would \
         let the census be satisfied by typing a name"
    );

    let actual = column_names(&txn, "outbox_messages").await;

    let unclassified: Vec<&str> = actual
        .iter()
        .map(String::as_str)
        .filter(|name| !CLASSIFIED_COLUMNS.iter().any(|(known, _)| known == name))
        .collect();
    assert!(
        unclassified.is_empty(),
        "`outbox_messages` has a column this census does not classify: {unclassified:?}.\n\n\
         There is no payload column, no address column and no body column in this table, and \
         that is the design rather than an omission (spec 2026-09-21-background-task-runner §3). \
         What to send is derived from `kind`; whom to send it to is derived from `user_id` at \
         send time, by reading `users.email`. The row is structurally unable to hold a reset \
         code, an email address or a rendered message — which is what keeps the reset-code email \
         off this queue at all: security §3 hashes reset codes at rest, the plaintext exists \
         only in the email by design, and a table able to carry one would make this the single \
         exception to that rule.\n\n\
         What to do: if the new column genuinely cannot hold an address, a code or a body, add \
         it to CLASSIFIED_COLUMNS in this file with the one line that says why, and this test \
         goes green. If that line cannot be written, the column is the thing this test exists to \
         stop. The address is not needed here — it is read from the account row at send time — \
         and the day `users.email` becomes mutable the answer is §7.4's recipient snapshot taken \
         inside the reset's transaction, not a payload column on this table."
    );

    let vanished: Vec<&str> = CLASSIFIED_COLUMNS
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| !actual.iter().any(|present| present == name))
        .collect();
    assert!(
        vanished.is_empty(),
        "this census classifies columns `outbox_messages` no longer has: {vanished:?}.\n\n\
         The census is a statement about the live schema in both directions, and this is the \
         direction that keeps the other one honest: a list allowed to drift out of date stops \
         being evidence about the table and becomes a description of one that no longer exists, \
         after which the next unclassified column gets waved through because the list was stale \
         anyway.\n\n\
         What to do: the migration that drops or renames one of these columns removes its entry \
         here in the same commit, and says in that commit why the column is no longer needed."
    );
}

// === fk_outbox_messages_user_id ================================================

/// A message addressed to an account that does not exist cannot be recorded.
///
/// The worker resolves the recipient by reading the `users` row named by `user_id` at send time
/// (§7.4), so a row pointing at no account is a message with nowhere to go. §7.2 step 3 keeps an
/// arm for it — bury, one ERROR line, no send, and never an `.unwrap()` — but that arm exists
/// for the case the foreign key cannot cover (a row deleted between the claim and the read), not
/// as the first line of defence. **This is the first line**, and it holds for a write that did
/// not come through the application at all: an import, a `psql` session, a later enqueue that
/// takes an id from somewhere it should not.
///
/// A **valid** row goes in first, and it is not decoration: without it a table that refused every
/// insert — a missing column, a stray `NOT NULL` — would satisfy this test's name perfectly.
#[tokio::test]
async fn a_message_addressed_to_an_account_that_does_not_exist_is_refused_by_the_foreign_key() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_user(&txn, "recipient@example.com").await;
    insert_outbox_message(&txn, user_id)
        .await
        .expect("a message addressed to a real account inserts");

    let error = insert_outbox_message(&txn, user_id + 9_000_000)
        .await
        .expect_err("a message addressed to no account violates the foreign key");

    assert_foreign_key_violation(
        &error,
        "fk_outbox_messages_user_id",
        "the recipient is resolved from the users row at send time, so a row naming no account \
         is a message with nowhere to go",
    );

    // Nothing further runs against `txn`: the failed statement above has aborted it (module
    // docs), so any follow-up read would fail for that reason rather than for a schema one.
}

// === ix_outbox_messages_due ====================================================

/// The due index exists, is keyed on `next_attempt_at`, and is **partial** on the rows that are
/// still deliverable.
///
/// The predicate is the whole reason this index is raw DDL rather than an `Index::create()` —
/// `sea_query` cannot express a `WHERE` — and it is also the whole reason the index is
/// affordable: it holds the **backlog** rather than the history, a row leaves it the moment it
/// is settled, and on a healthy system it is empty (§3). An index that lost its predicate in a
/// later edit would still answer the claim's candidate read correctly and would still pass every
/// other test in this repository, while growing without bound beside the table the sweep exists
/// to keep small.
///
/// The three fragments are matched separately rather than as one rendered statement: Postgres
/// normalises `indexdef` — schema-qualifying the table, adding `USING btree`, parenthesising the
/// predicate — and pinning that rendering byte for byte would make this test a statement about a
/// Postgres version instead of about the migration.
///
/// It is also the arrangement the test below depends on, which is why the presence half is
/// asserted here rather than assumed there.
#[tokio::test]
async fn the_due_index_is_partial_on_the_messages_that_are_still_deliverable() {
    let (_conn, txn) = migrated().await;

    let definition = index_definition(&txn, "ix_outbox_messages_due")
        .await
        .expect("the migration creates ix_outbox_messages_due");

    assert!(
        definition.contains("next_attempt_at"),
        "the due index must be keyed on next_attempt_at, which is what the claim's candidate \
         read orders and filters by (§5). Actual definition: {definition}"
    );
    assert!(
        definition.contains("delivered_at IS NULL") && definition.contains("failed_at IS NULL"),
        "the due index must be partial on the rows still worth looking at: a settled row leaves \
         it, so it stays the size of the backlog rather than the size of history (§3). Actual \
         definition: {definition}"
    );
}

/// `down` removes `outbox_messages`, and the partial index goes with it.
///
/// `Some(2)` reverts the last two migrations in the set: `m20261123_000011_add_session_versions`,
/// which is registered after this one, and then this one. That migration drops two columns and
/// no table, so the assertions below are still about *this* migration's `down` and not about the
/// set's. That the older tables survive is asserted for that reason: without it, a `down` that
/// reverted everything would satisfy the first assertion and prove nothing about the box.
///
/// The index assertion is not a corollary worth skipping. Dropping a table in Postgres drops the
/// indexes **on that table in that schema**, and `ix_outbox_messages_due` is created by
/// `execute_unprepared` with an unqualified name — so it lands wherever the search path points
/// when the migration runs. This is what makes "the index was created beside its table, and
/// therefore dies with it" a checked fact rather than an assumed one; an index left behind in
/// another schema would fail here and would collide with the next `up`.
#[tokio::test]
async fn down_removes_the_outbox_messages_table_and_the_due_index_with_it() {
    let (_conn, txn) = migrated().await;
    assert!(
        table_exists(&txn, "outbox_messages").await,
        "the table must be there first, or its absence below proves nothing"
    );

    Migrator::down(&txn, Some(2))
        .await
        .expect("reverting the last two migrations succeeds");

    assert!(
        !table_exists(&txn, "outbox_messages").await,
        "down must drop outbox_messages: a down that leaves the table behind makes the next up \
         fail on a deployment that ever reverted"
    );
    assert!(
        index_definition(&txn, "ix_outbox_messages_due")
            .await
            .is_none(),
        "the partial due index must go with the table — it is created by raw DDL with an \
         unqualified name, so an index surviving here is one that was never beside its table"
    );
    assert!(
        table_exists(&txn, "users").await && table_exists(&txn, "uploads").await,
        "reverting two steps must revert this migration and the one after it only: if the tables \
         before it are gone too, the assertions above are about the whole set rather than this box"
    );
}
