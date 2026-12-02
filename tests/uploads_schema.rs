//! **Migration tier** for `uploads`: the constraints the *database* enforces (tasks.md box 4,
//! technical-spec §10.1 and §19). **Bare `§` references in this file are to
//! `.agent-os/specs/2026-07-28-file-upload-endpoint/technical-spec.md`.**
//!
//! Every assertion here is that **Postgres refuses a write**, not that the application declines
//! to attempt one. `tests/lookups_schema.rs` is this suite's immediate sibling and states the
//! general case; `uploads` is the table where it matters most, because §8 puts *three*
//! independent guarantees behind one property — the stored name is built from randomness and a
//! compile-time extension, the `UploadFilename` newtype rejects both separators before the service
//! is reached, and `ck_uploads_storage_name_format` refuses anything else whatever the application
//! believes. **This file owns the third one**, and the third one is the only one of the three that
//! holds for a write that did not come through the application at all: an import, a `psql`
//! session, a later endpoint that forgets the newtype. That is the write no service-tier or
//! router-tier test can reach.
//!
//! So the tests below go in as **raw SQL against the transaction**: nothing validates first, and
//! the only thing that can refuse a statement here is the schema.
//!
//! ## The harness, and why the schema vanishes
//!
//! Same shape as `tests/lookups_schema.rs` and `tests/i18n_schema.rs`: the **real** migration set
//! ([`Migrator::up`]) is applied inside a transaction that is always rolled back, so every
//! statement runs against the exact table, unique index and check constraints a deployment gets —
//! the mitigation for SeaORM having no compile-time SQL verification (D14). Postgres has
//! transactional DDL, so the table and every row written against it disappear when the transaction
//! drops; there is no teardown and no ordering dependency, and the test database stays at zero
//! applied migrations (testing.md `[HARD]`, `tests/common`). This suite does not drive the
//! assembled router, so D26's private-schema exception does not apply: the transaction is the
//! isolation.
//!
//! Values are **bound**, never interpolated (security §6). Table and column names cannot be bound,
//! so they are fixed literals inside the `const` statements — no test-supplied string reaches an
//! identifier position.
//!
//! ## A failed statement poisons a Postgres transaction
//!
//! Once a statement raises an error, every later statement in the same transaction gets
//! `current transaction is aborted, commands ignored until end of transaction block` — which would
//! make any follow-up assertion pass or fail for reasons that have nothing to do with the schema.
//! So the shape here is `tests/i18n_schema.rs`'s: **a test that provokes a violation provokes
//! exactly one, asserts on it, and then touches the transaction no further.** That is also why
//! each `storage_name` spelling is its own `#[tokio::test]` rather than a row in a loop — a loop
//! would report one failure for the whole set and could only ever run its first case anyway
//! (testing.md's argument for `rstest`, which is not a dev-dependency of this crate).
//!
//! ## The cases
//!
//! `ck_uploads_storage_name_format`, one spelling each: a `/`, a `\`, a `..`, an upper-case hex
//! digit, and no extension at all. Two of them do double duty — the `/` and the `..` cases both
//! fail an *unanchored* regex as well as a permissive one, and the `..` case is refused with no
//! separator anywhere in the string, so a check written as "contains no separator" fails it.
//!
//! `ux_uploads_storage_name`, twice: a live duplicate, and **a duplicate of a soft-deleted row**.
//! The second is the load-bearing test of this file and the reason it exists at all. Every other
//! unique index in this schema is partial on `is_deleted = false`, so retiring a row releases its
//! value; this one is plain, because the value names a file on a disk that outlives the row's
//! retirement and nothing unlinks it (§10.1). A partial index passes every other test here and
//! fails only that one.
//!
//! `ck_uploads_byte_size_positive`, twice: zero and negative.
//!
//! And the `original_filename` column width, which is the case §19 states loosely enough to get
//! wrong — see [`an_original_filename_of_256_characters_is_refused_by_the_column_width`] and the
//! test after it.
//!
//! ## `NUL` is not tested, and this is why
//!
//! §19 lists a `NUL` in `storage_name` among the spellings `ck_uploads_storage_name_format`
//! refuses, and §8 says the same. The constraint would indeed refuse one — but **no write can get
//! a `NUL` far enough for it to be asked**. PostgreSQL rejects `0x00` in any `text`/`varchar`
//! value during encoding validation, before any constraint runs:
//!
//! ```text
//! ERROR:  invalid byte sequence for encoding "UTF8": 0x00   -- SQLSTATE 22021
//! ```
//!
//! Confirmed against this schema through this suite's own harness: the error comes back with
//! `where: Some("unnamed portal parameter $1")` — the parameter is refused while the portal is
//! being bound, so the `INSERT` never runs and no constraint on the table is consulted. It holds
//! for a literal too. A test written for this case would therefore be green while naming the wrong
//! refusal, and would stay green with `ck_uploads_storage_name_format` dropped. Asserting the
//! encoding error instead would pin a property of PostgreSQL's `text` type that has nothing to do
//! with this table. Either way the test would pass for the wrong reason, so it is not written;
//! §8's guarantee about `NUL` is real and is carried by the type system one layer up
//! (`UploadFilename`, §9) and by the storage name being generated rather than parsed. Recorded
//! here rather than silently omitted.
//!
//! [`Migrator::up`]: sea_orm_migration::MigratorTrait::up

mod common;

use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbErr, SqlErr, Statement, Value,
};
use sea_orm_migration::MigratorTrait;

use rust_backend::migrations::Migrator;

// === Fixture values ============================================================

/// A stored name of exactly the shape `ck_uploads_storage_name_format` admits: 32 lower-case hex
/// characters, a dot, and an allowlisted extension (§8). Every refusal below is a one-property
/// mutation of this string, so the constraint is the only thing that can be refusing them.
const VALID_STORAGE_NAME: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0.pdf";

/// A **second** valid stored name that does not collide with [`VALID_STORAGE_NAME`]. Its extension
/// is three characters and a different three, which is what keeps the `{2,4}` in the pattern
/// exercised by more than one spelling.
const OTHER_STORAGE_NAME: &str = "9a8b7c6d5e4f30211302f4e5d6c7b8a9.png";

/// The sender's display label. No constraint in this table concerns it except the column width,
/// so every test that is not about the width supplies this and varies something else.
const FILENAME: &str = "quarterly report.pdf";

/// A legal size. Positive, and otherwise unremarkable: only the two `byte_size` tests vary it.
const BYTE_SIZE: i64 = 4_096;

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

/// Inserts one **live** `uploads` row and returns the id the database assigned.
///
/// Only the three columns any test varies are parameters. `content_type` is a literal because no
/// constraint pins it — §10.1 declines a check there while the allowlist is provisional (D8) —
/// `is_deleted` takes its `DEFAULT false`, `deleted_on` stays null, and `created_on` /
/// `created_by` are stamped here the way `Repository::add` would (`''` is the anonymous author).
///
/// This suite has no repository to stamp them, and deliberately so: a repository write would route
/// through the audit stamping and the D16 filter, either of which could mask or manufacture a
/// constraint violation. `tests/upload_repository.rs` is where the repository's own behaviour is
/// asserted.
///
/// Returns `Result` rather than panicking: the violating call site in each refusal test *wants*
/// the error, and every arranging call site adds its own `.expect`.
async fn insert_upload(
    txn: &DatabaseTransaction,
    storage_name: &str,
    original_filename: &str,
    byte_size: i64,
) -> Result<i64, DbErr> {
    const SQL: &str = r#"
        INSERT INTO "uploads"
            ("storage_name", "original_filename", "content_type", "byte_size",
             "created_on", "created_by")
        VALUES ($1, $2, 'application/pdf', $3, now(), '')
        RETURNING "upload_id"
    "#;

    let values: Vec<Value> = vec![
        storage_name.into(),
        original_filename.into(),
        byte_size.into(),
    ];

    // The backend is taken from the connection rather than hard-coded, so the statement is
    // rendered for the dialect it is actually sent to.
    let statement = Statement::from_sql_and_values(txn.get_database_backend(), SQL, values);

    txn.query_one_raw(statement)
        .await?
        .ok_or_else(|| DbErr::Custom("an INSERT ... RETURNING produced no row".to_owned()))?
        .try_get::<i64>("", "upload_id")
}

/// Soft-deletes one `uploads` row, exactly as `Repository::delete(_, false)` does: the row stays,
/// `is_deleted` flips, `deleted_on` is stamped.
///
/// This is the arrangement the load-bearing duplicate test needs, and the row count is asserted
/// here rather than at the call site: a soft delete that matched nothing would leave the
/// *original* row live, and that test would then be asserting that the database refuses an
/// outright live duplicate — passing while proving something weaker than its name.
async fn soft_delete_upload(txn: &DatabaseTransaction, upload_id: i64) {
    const SQL: &str = r#"
        UPDATE "uploads" SET "is_deleted" = true, "deleted_on" = now()
        WHERE "upload_id" = $1
    "#;

    let statement = Statement::from_sql_and_values(
        txn.get_database_backend(),
        SQL,
        vec![Value::from(upload_id)],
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
/// either check constraint, or a `varchar` overflow — every one of which would make a test pass
/// while the index it claims to be about had been dropped. So the classification (SQLSTATE 23505,
/// which sea-orm maps to [`SqlErr::UniqueConstraintViolation`]) *and* the index name in the
/// driver's message are both required. Same helper, same reasoning, as `tests/lookups_schema.rs`.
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
             refused, but not by that index — a NOT NULL, a check constraint or a type error would \
             make this test pass for the wrong reason, so it fails instead. Actual error: {error}"
        ),
    }
}

/// Asserts `error` is a check-constraint violation raised by the constraint named `constraint`.
///
/// [`DbErr::sql_err`] classifies only unique and foreign-key violations — sea-orm 2.0's own doc on
/// that method says so and points anything else at the driver error — so **the error shape carries
/// no variant for a CHECK** and the constraint is recognised from the message instead. The *name*
/// is what is matched, not the wording around it: nothing else in the schema is called
/// `ck_uploads_storage_name_format` or `ck_uploads_byte_size_positive`, so no other refusal of the
/// same insert can satisfy this, the two checks cannot stand in for each other, and Postgres's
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

/// Asserts `error` is a `varchar` overflow on a column declared `character varying(width)`.
///
/// **PostgreSQL names the type, not the column or the table**, in a `22001` message — `value too
/// long for type character varying(255)` — so unlike the two helpers above there is no constraint
/// name to match on. Matching the rendered type is the strongest available substitute and it is
/// enough here for one reason worth stating: `uploads` has exactly one `character varying(255)`
/// column. `storage_name`, `content_type` and `created_by` are all `varchar(64)`, so a refusal
/// naming `(255)` cannot have come from any of them, and a migration that widened or narrowed
/// `original_filename` would fail this assertion rather than pass it.
#[track_caller]
fn assert_length_violation(error: &DbErr, width: u32, invariant: &str) {
    let text = error.to_string();
    let expected = format!("character varying({width})");

    assert!(
        text.contains(&expected),
        "expected the database to refuse this write as too long for `{expected}` ({invariant}); it \
         was refused, but not by that column's width. Actual error: {text}"
    );
}

// === ck_uploads_storage_name_format =============================================

/// A `storage_name` carrying a POSIX path separator cannot be recorded, whatever the application
/// believes (§8, third guarantee).
///
/// This is the shape the whole of §8 is arranged against: a stored name that is a *path* rather
/// than a *name* is the one failure that is catastrophic rather than merely wrong, because
/// everything downstream joins it onto the upload directory. The application cannot produce one —
/// the name is 32 hex characters from `rand` and a `&'static str` extension, and no byte of the
/// sender's filename is an input to it — so this constraint is what covers the write that did not
/// come from the application.
///
/// The separator is a **prefix** here rather than an interior character, which makes this case do
/// double duty: a regex written without its `^` anchor would match the valid tail of this string
/// and accept it.
#[tokio::test]
async fn a_storage_name_containing_a_forward_slash_is_refused() {
    let (_conn, txn) = migrated().await;

    let error = insert_upload(
        &txn,
        "uploads/0f1e2d3c4b5a69788796a5b4c3d2e1f0.pdf",
        FILENAME,
        BYTE_SIZE,
    )
    .await
    .expect_err("a stored name carrying a path separator violates the format check");

    assert_check_violation(
        &error,
        "ck_uploads_storage_name_format",
        "a stored name is a name, never a path: nothing that is joined onto the upload directory \
         may contain a separator",
    );

    // Nothing further runs against `txn`: the failed statement above has aborted it (module docs),
    // so any follow-up read would fail for that reason rather than for a schema one.
}

/// A `storage_name` carrying a Windows separator is refused too, and it is a separate case because
/// Linux does not treat `\` as one.
///
/// A backslash is an ordinary character in a POSIX path, so a Rust `Path` built from this string on
/// the deployment target would be one harmless filename — which is exactly what makes it worth
/// refusing at the database. The row outlives the host: a name recorded here is later read by
/// whatever serves, syncs, archives or mounts the directory, and some of those do treat `\` as a
/// separator. The constraint answers the question once, for every consumer, instead of once per
/// consumer.
#[tokio::test]
async fn a_storage_name_containing_a_backslash_is_refused() {
    let (_conn, txn) = migrated().await;

    let error = insert_upload(
        &txn,
        r"uploads\0f1e2d3c4b5a69788796a5b4c3d2e1f0.pdf",
        FILENAME,
        BYTE_SIZE,
    )
    .await
    .expect_err("a stored name carrying a backslash violates the format check");

    assert_check_violation(
        &error,
        "ck_uploads_storage_name_format",
        "a backslash is not a separator on this host and is one elsewhere; the name outlives the \
         host, so the database refuses it either way",
    );
}

/// A `storage_name` containing `..` is refused **with no separator anywhere in the string**.
///
/// The traversal-shaped `../{name}` is already refused by the forward-slash case above, and would
/// be by any check that merely banned separators. This spelling is the one that distinguishes
/// `ck_uploads_storage_name_format` from such a check: `..0f1e…f0.pdf` contains no `/` and no `\`,
/// and is refused because the constraint states what a stored name **is** — 32 lower-case hex
/// characters, a dot, and a two-to-four character extension — rather than enumerating what it must
/// not contain. An allowlist has nothing to forget; a denylist does (security §7's own argument
/// about extensions, one layer down).
#[tokio::test]
async fn a_storage_name_containing_a_dot_dot_is_refused_even_without_a_separator() {
    let (_conn, txn) = migrated().await;

    let error = insert_upload(
        &txn,
        "..0f1e2d3c4b5a69788796a5b4c3d2e1f0.pdf",
        FILENAME,
        BYTE_SIZE,
    )
    .await
    .expect_err("a stored name carrying a dot-dot violates the format check");

    assert_check_violation(
        &error,
        "ck_uploads_storage_name_format",
        "the check states what a stored name is rather than what it may not contain, so a dot-dot \
         with no separator beside it is refused as well",
    );
}

/// One upper-case character in an otherwise perfect stored name is refused: the class is
/// `[0-9a-f]`, not `[0-9a-fA-F]`.
///
/// A single flipped digit, so nothing else about the string can be what fails. It matters beyond
/// tidiness because the uniqueness of `storage_name` is enforced by a **byte-exact** index while
/// the resource it names — a file — lives on a filesystem that may or may not be case-sensitive.
/// On a case-insensitive one, two names differing only in case are one file and two rows, and the
/// second write silently overwrites the first record's bytes. Refusing upper case at the database
/// removes the possibility rather than relying on the generator's `{:032x}` staying lower case.
#[tokio::test]
async fn a_storage_name_containing_an_upper_case_hex_digit_is_refused() {
    let (_conn, txn) = migrated().await;

    let error = insert_upload(
        &txn,
        "0f1e2d3c4b5a69788796a5b4c3d2E1f0.pdf",
        FILENAME,
        BYTE_SIZE,
    )
    .await
    .expect_err("a stored name carrying an upper-case hex digit violates the format check");

    assert_check_violation(
        &error,
        "ck_uploads_storage_name_format",
        "stored names are lower-case hex, so two names cannot differ only in case and collide on \
         a case-insensitive filesystem while the index considers them distinct",
    );
}

/// A `storage_name` with no extension is refused, though it is otherwise 32 valid hex characters.
///
/// The extension is not decoration: it comes from `UploadKind::extension()`, a `&'static str`
/// chosen by the server from the file's leading bytes (§7.1), and it is the only part of the
/// stored name that says what the bytes are. A name without one is a record whose type is knowable
/// only from `content_type`, which is a different column that nothing keeps in step with the file.
///
/// This is also the half of the pattern the four cases above never reach: each of them fails the
/// `^[0-9a-f]{32}` prefix, so a constraint that had lost its `\.[a-z0-9]{2,4}$` tail entirely would
/// pass all four and fail only this one.
#[tokio::test]
async fn a_storage_name_with_no_extension_is_refused() {
    let (_conn, txn) = migrated().await;

    let error = insert_upload(
        &txn,
        "0f1e2d3c4b5a69788796a5b4c3d2e1f0",
        FILENAME,
        BYTE_SIZE,
    )
    .await
    .expect_err("a stored name with no extension violates the format check");

    assert_check_violation(
        &error,
        "ck_uploads_storage_name_format",
        "the extension is server-chosen from the leading bytes and is the only part of the stored \
         name that says what the file is",
    );
}

// === ux_uploads_storage_name ====================================================

/// Two rows cannot name the same file.
///
/// Nothing in the application checks this before writing — the name is 128 bits of server-chosen
/// randomness and the write path never pre-checks it, because the index is the authority and a
/// `SELECT` before an `INSERT` is check-then-act under concurrency (D44). A collision is therefore
/// a bug or an entropy failure rather than a client condition, which is why §14.2 keeps it a `500`
/// and never translates it to `AppError::Conflict`. It is still the index that has to raise it.
///
/// A **second, non-colliding** row goes in between the two, and it is not decoration: without it a
/// table that refused every insert after the first would satisfy this test's name perfectly. It
/// also carries the same `original_filename`, so the refusal below is about `storage_name` and
/// cannot be about the label two senders happened to share — there is no unique index on that
/// column and this is what says so.
#[tokio::test]
async fn a_second_row_with_the_same_storage_name_is_refused() {
    let (_conn, txn) = migrated().await;
    insert_upload(&txn, VALID_STORAGE_NAME, FILENAME, BYTE_SIZE)
        .await
        .expect("the first row inserts");
    insert_upload(&txn, OTHER_STORAGE_NAME, FILENAME, BYTE_SIZE)
        .await
        .expect("a second row with a different stored name and the same label inserts");

    let error = insert_upload(&txn, VALID_STORAGE_NAME, "another.pdf", BYTE_SIZE)
        .await
        .expect_err("a second row naming the same file violates the unique index");

    assert_unique_violation(
        &error,
        "ux_uploads_storage_name",
        "one record per file on the disk",
    );
}

/// **The load-bearing test of this file.** A retired row keeps its `storage_name` forever: a
/// second row may not take the name back.
///
/// `ux_uploads_storage_name` is the **first unique index in this schema on a soft-deletable table
/// that is not partial**, and the divergence is deliberate (§10.1). Every other one is partial on
/// `is_deleted = false`, because retiring a row should release its value — `tests/lookups_schema.rs`
/// asserts the opposite of this test one table over, and is right to: re-creating a retired
/// `("currencies", "usd")` must succeed or retire-then-recreate is not a correction.
///
/// Here the value names a file on a disk that **outlives the row's retirement**. Soft-deleting a
/// record unlinks nothing — §11 has no delete path at all, and when one lands the row is
/// transactional while the file is not — so releasing the name for reuse would let a second record
/// claim a name a first record's bytes still occupy. The uniqueness has to be absolute because the
/// resource it names is.
///
/// **No other test in this file can see the difference.** A partial index passes every format case,
/// both `byte_size` cases, the width case and the live-duplicate case above; it fails only this
/// one. And getting it backwards is silent in production: the schema would accept the duplicate,
/// the second insert would succeed, and the two records would disagree about whose bytes are on the
/// disk under that name.
#[tokio::test]
async fn a_duplicate_storage_name_is_refused_even_when_the_first_row_is_soft_deleted() {
    let (_conn, txn) = migrated().await;
    let retired = insert_upload(&txn, VALID_STORAGE_NAME, FILENAME, BYTE_SIZE)
        .await
        .expect("the first row inserts");
    soft_delete_upload(&txn, retired).await;

    let error = insert_upload(&txn, VALID_STORAGE_NAME, "another.pdf", BYTE_SIZE)
        .await
        .expect_err(
            "a soft-deleted upload does NOT release its storage_name: `ux_uploads_storage_name` \
             is plain, not partial on `is_deleted = false`, because the file it names is still on \
             the disk",
        );

    assert_unique_violation(
        &error,
        "ux_uploads_storage_name",
        "retiring a record does not unlink its file, so its name is never available again",
    );
}

// === ck_uploads_byte_size_positive ==============================================

/// A zero-byte upload cannot be recorded.
///
/// It is unreachable through the application — every allowlist signature is three to eight bytes
/// (§7.1), so an empty file is a `415` long before the service would insert anything — which is
/// exactly why the constraint is worth having: the row that would get here is one no request
/// produced. A `byte_size` of `0` is either a truncated write or a record of a file that was never
/// written, and both are worth refusing rather than storing.
///
/// The `storage_name` is valid, so the only constraint this row can violate is the one under test
/// and the assertion cannot be satisfied by its neighbour.
#[tokio::test]
async fn a_byte_size_of_zero_is_refused() {
    let (_conn, txn) = migrated().await;

    let error = insert_upload(&txn, VALID_STORAGE_NAME, FILENAME, 0)
        .await
        .expect_err("a zero byte_size violates the check constraint");

    assert_check_violation(
        &error,
        "ck_uploads_byte_size_positive",
        "a zero-byte upload matches no signature in the allowlist, so a row claiming one is not a \
         record of anything a request produced",
    );
}

/// A negative `byte_size` cannot be recorded either — the other half of `> 0`.
///
/// Separate from the zero case because a constraint written `>= 0` passes that one and fails this
/// one, and that is the only way to tell the two spellings apart. A negative size is not a size.
#[tokio::test]
async fn a_negative_byte_size_is_refused() {
    let (_conn, txn) = migrated().await;

    let error = insert_upload(&txn, VALID_STORAGE_NAME, FILENAME, -1)
        .await
        .expect_err("a negative byte_size violates the check constraint");

    assert_check_violation(
        &error,
        "ck_uploads_byte_size_positive",
        "the constraint is `> 0` and not `>= 0`; a negative size is not a size",
    );
}

// === original_filename column width =============================================

/// An `original_filename` of 256 characters is refused by the `varchar(255)` column width.
///
/// **The filename is ASCII, and that is load-bearing rather than incidental.** §10.1 says the
/// width "ties to `UploadFilename::MAX_LEN` by a test" and §19 asks for "an `original_filename` of
/// 256 **bytes**". Those are two different bounds: **PostgreSQL counts `varchar` in characters and
/// the newtype counts in bytes** (which the entity's own module doc gets right where §19 does
/// not). They coincide only for ASCII, so 256 ASCII characters is the one input for which the
/// spec's sentence and the database's behaviour agree, and it is what this test sends. The test
/// after this one is what the difference actually looks like.
///
/// Nothing that came through the application reaches this constraint: `UploadFilename::parse`
/// bounds the value at 255 bytes, and 255 bytes is at most 255 characters, so the newtype refuses
/// first for every input it sees. The width is the backstop for the write that did not come through
/// the application — and it is a backstop worth having because `original_filename` is the one
/// column on this table holding a value the sender chose.
#[tokio::test]
async fn an_original_filename_of_256_characters_is_refused_by_the_column_width() {
    let (_conn, txn) = migrated().await;

    // 256 ASCII characters: 256 bytes, and 256 characters. The two bounds coincide here and
    // nowhere else.
    let too_long = "a".repeat(256);

    let error = insert_upload(&txn, VALID_STORAGE_NAME, &too_long, BYTE_SIZE)
        .await
        .expect_err("a 256-character original_filename does not fit varchar(255)");

    assert_length_violation(
        &error,
        255,
        "the display label is bounded by the column as well as by the newtype, so a write that did \
         not come through the application cannot store an unbounded string",
    );
}

/// **The column bounds characters where `UploadFilename::MAX_LEN` bounds bytes**, and this is what
/// that difference lets through.
///
/// 128 two-byte characters is 256 **bytes** — the exact input §19 says "is refused by the column
/// width" — and it is 128 **characters**, so `varchar(255)` accepts it without complaint. §19's
/// sentence is therefore true only for ASCII, and this test is here so that nobody later
/// "restores" the missing case by asserting a refusal that will not happen.
///
/// **Nothing is wrong with the schema.** The newtype is the stricter of the two bounds for every
/// non-ASCII name — `UploadFilename::parse` would refuse this value at 256 bytes, before the
/// service is reached (§9) — so the column is never what refuses a value that came through the
/// application, and never what truncates one. What this pins is the size of the gap for a write
/// that did not: up to 255 characters, which is up to 1020 bytes of UTF-8. Widening the column or
/// re-expressing the bound in bytes (`length(original_filename) <= 255` counts characters too;
/// `octet_length` is the function that does not) is a schema decision nobody has made, and this
/// test is the record that it is available rather than accidental.
///
/// Beyond the box's letter, and named as such in the handoff.
#[tokio::test]
async fn an_original_filename_of_256_bytes_but_128_characters_fits_the_column() {
    let (_conn, txn) = migrated().await;

    // 128 × U+00E9, which is two bytes each in UTF-8: 256 bytes, 128 characters.
    let two_byte_name = "é".repeat(128);
    assert_eq!(two_byte_name.len(), 256, "the arrangement is 256 bytes");
    assert_eq!(
        two_byte_name.chars().count(),
        128,
        "and 128 characters, which is what varchar(255) counts"
    );

    let inserted = insert_upload(&txn, VALID_STORAGE_NAME, &two_byte_name, BYTE_SIZE).await;

    inserted.expect(
        "a 256-byte original_filename of two-byte characters is 128 characters and fits \
         varchar(255): the column bounds characters, the newtype bounds bytes, and §19's \
         `256 bytes` case holds only for ASCII",
    );
}
