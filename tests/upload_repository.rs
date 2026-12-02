//! **Entity and repository tiers** for `upload` (tasks.md boxes 3 and 5, technical-spec §19
//! **[HARD]** for the first of them). **Bare `§` references in this file are to
//! `.agent-os/specs/2026-07-28-file-upload-endpoint/technical-spec.md`.**
//!
//! Two groups, in two sections, matching the two boxes:
//!
//! - **Box A — the migration-backed round-trip.** A row is written through [`Repository`] against
//!   a **real migrated database**, read back, and compared column by column. This is the specific,
//!   named mitigation for SeaORM having no compile-time SQL verification (D14, testing.md
//!   `[HARD]`): an entity whose column mapping disagrees with its migration compiles clean, passes
//!   every unit test, and fails the first time production writes to it. Every assertion is made
//!   against the value **read back**, never against what the write returned — a column the write
//!   never sent and the model merely carried in memory would round-trip perfectly through the
//!   write's return value and be `NULL` here.
//! - **Box B — what the repository does without being asked.** `add` stamps the creation audit
//!   from the acting session with nothing hand-set (CLAUDE rule 6), and a retired row leaves every
//!   default read and comes back only under the greppable `.include_deleted()` (D16, CLAUDE rule
//!   5). Box A asserts that the columns *map*; Box B asserts what is *written into* and *read out
//!   of* them, which is a different claim about the same nine columns.
//!
//! `tests/lookup_repository.rs` is the file this one copies, for its reason: it is the most
//! recent suite that puts a round-trip tier and a repository tier for the same slice in one
//! binary, which is exactly the shape of these two boxes. Where `upload` diverges from every
//! entity that came before it, the divergence is what the cases below are arranged around.
//!
//! ## The harness, and why the schema vanishes
//!
//! The **real** migration set ([`Migrator::up`]) is applied inside a transaction that is always
//! rolled back, so every statement runs against the exact table, unique index and check
//! constraints a deployment gets. Postgres has transactional DDL, so the table and every row
//! written against it disappear when the transaction drops — no teardown, no ordering dependency
//! between tests, and `app_test` stays at zero applied migrations, which `tests/migrations.rs`
//! asserts and would notice (testing.md `[HARD]`, `tests/common`). This suite drives no router,
//! so D26's private-schema exception does not apply: the rolled-back transaction is the
//! isolation, exactly as D26 says it stays for this tier.
//!
//! Repositories are built with [`Repository::new`] over a [`DatabaseExecutor`] borrowing that
//! transaction — the same constructor `UnitOfWork::repository` uses in production — never a
//! [`RepositoryFactory`](rust_backend::infrastructure::persistence::RepositoryFactory), which owns a *different*, pooled
//! connection that would not see this transaction's schema and whose writes would escape the
//! rollback (the reasoning in `tests/user_repository.rs`).
//!
//! ## What is deliberately not here
//!
//! `tests/uploads_schema.rs` is the migration tier for this same table and it owns everything the
//! **database** refuses: the `storage_name` format check, the duplicate `storage_name` (live and
//! retired), the non-positive `byte_size`, and the over-wide `original_filename`. Nothing below
//! repeats any of it.
//!
//! There is **no hand-written `is_deleted` condition anywhere in this file** (CLAUDE rule 5, D16),
//! and no fixture sets an audit or soft-delete column (CLAUDE rule 6). Every retirement goes
//! through `Repository::delete(.., false)`. The two cases that have to *see* a retired row reach
//! it through the greppable `.include_deleted()` and say so; every exclusion asserted in Box B is
//! a **default** read.
//!
//! ## The cases
//!
//! Box A:
//!
//! 1. An `upload` round-trips every column it can hold a value in, with `created_on` /
//!    `created_by` stamped by `add` and the soft-delete pair still at its migration default.
//! 2. A retired `upload` round-trips `deleted_on` — the one column case 1 can only ever read
//!    back as `NULL`, and therefore the one column case 1 proves nothing about.
//! 3. The `uploads` table has exactly the nine columns the entity maps. **Beyond the box's
//!    letter**, and flagged as such in the handoff: it is the only assertion here that catches the
//!    *reverse* disagreement, a column the migration creates and the entity does not know about.
//!
//! Box B:
//!
//! 4. `add` stamps `created_on` and `created_by` from the **acting session**, with two sessions
//!    writing two rows so a stamp that came from anywhere else fails.
//! 5. A retired `upload` is absent from all five default reads — `get_single`, `get_list`,
//!    `get_data_table`, `any` and `count` — with a live row beside it, so "excludes the retired
//!    row" is distinguishable from "returns nothing".
//! 6. `.include_deleted()` returns exactly the row those five dropped, and returns it marked
//!    deleted.
//!
//! [`Migrator::up`]: sea_orm_migration::MigratorTrait::up

mod common;

use chrono::Utc;
use sea_orm::{
    ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseExecutor,
    DatabaseTransaction, IntoActiveModel, Statement, Value,
};
use sea_orm_migration::MigratorTrait;

use rust_backend::core::entities::upload;
use rust_backend::core::settings::session::SessionContext;
use rust_backend::infrastructure::persistence::{Q, Repository, RepositoryEntity};
use rust_backend::migrations::Migrator;

// === Fixture values ============================================================

/// The actor every row in this suite is created by. `created_by` is a `VARCHAR(64) NOT NULL`
/// audit column and — on this table specifically — **it is the owner** (§10.2), so a bare account
/// id is what production will put there.
const AUTHOR: &str = "11";

/// A **different** actor for the retirement in case 2. It is here to make one absence visible
/// rather than assumed: `upload` declares no `Updatable` marker (§10.1), so retiring a row stamps
/// **no** `updated_by`, and there is no column in which this id could turn up. Retiring an upload
/// is unattributable, which is a consequence of the table's shape and not an oversight of this
/// test.
const RETIRER: &str = "22";

/// A **third** actor, for case 4 alone. Two sessions writing two rows in one transaction is what
/// makes `created_by` a statement about the session rather than about anything else: a stamp
/// hard-coded, taken from the first session the repository saw, or copied off the row would agree
/// with the correct implementation on one row and disagree on the other.
const OTHER_AUTHOR: &str = "33";

/// A stored name of exactly the shape `ck_uploads_storage_name_format` admits: 32 lower-case hex
/// characters, a dot, and an allowlisted extension (§8). Server-generated in production from 128
/// bits of randomness and a `&'static str`; a literal here, because this tier is below the
/// generator.
const STORAGE_NAME: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0.pdf";

/// A **second** valid stored name, for the cases that need two rows. `ux_uploads_storage_name` is
/// plain rather than partial (§10.1), so two rows in one transaction must differ here even when
/// one of them is retired — `tests/uploads_schema.rs` is where that is the assertion rather than
/// the arrangement.
const OTHER_STORAGE_NAME: &str = "9a8b7c6d5e4f30211302f4e5d6c7b8a9.png";

/// One of the three `&'static str` constants `UploadKind::content_type` returns (§7.1). Decided
/// by the server from the leading bytes, never taken from the multipart part's declared type.
const CONTENT_TYPE: &str = "application/pdf";

/// The label the sender called it. Non-ASCII on purpose, and that is the whole reason this value
/// is not `"file.pdf"`: `original_filename` is a `VARCHAR(255)` holding prose-adjacent display
/// text, and a column that only ever saw ASCII would not prove it round-trips text. It carries an
/// accent, an em dash, an apostrophe and spaces — every class of character §9 admits and the
/// stored name (§8) cannot contain.
const ORIGINAL_FILENAME: &str = "Côte d'Ivoire — bilan 2026 (final).pdf";

/// 3 GiB, chosen because it is **above `i32::MAX`**.
///
/// The migration takes `BIGINT` rather than `INTEGER` deliberately — "a size is not a count of
/// things that fit in 2 GiB by nature", and the cap that bounds an upload today is a setting
/// (`upload.max_bytes`, §16) rather than a property of the column. A round-trip that only ever
/// wrote a small number would pass unchanged against an `INTEGER` column and an `i32` field, so
/// this value is what makes the width part of the mapping assertion. No cap applies at this tier:
/// the repository enforces none, and `ck_uploads_byte_size_positive` is the only rule the column
/// carries.
const BYTE_SIZE: i64 = 3_221_225_472;

/// Every column `m20260728_000009_create_uploads` creates, sorted, and **nothing else** (§10.1).
///
/// Case 3's expectation, written out rather than derived from the entity, because an expectation
/// derived from the entity could only ever agree with itself. Nine, not eleven: there is no
/// `updated_on` / `updated_by` pair on this table (§10.1).
const UPLOAD_COLUMNS: [&str; 9] = [
    "byte_size",
    "content_type",
    "created_by",
    "created_on",
    "deleted_on",
    "is_deleted",
    "original_filename",
    "storage_name",
    "upload_id",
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

/// A repository for `E` bound to `txn`, stamping writes as `session` — exactly as
/// `UnitOfWork::repository` hands out in production, so the transactional body is the one under
/// test.
fn make_repo<E: RepositoryEntity>(
    txn: &DatabaseTransaction,
    session: SessionContext,
) -> Repository<E, DatabaseExecutor<'_>> {
    Repository::new(DatabaseExecutor::from(txn), session)
}

/// An `uploads` `ActiveModel` with only the four caller-supplied columns set.
///
/// The primary key, the creation-audit pair and the soft-delete pair are left unset, so the
/// database assigns the key and applies its defaults and the **repository** stamps the audit —
/// never this helper (CLAUDE rule 6). That omission is what makes case 1's assertions about
/// `created_on` / `created_by` statements about `Repository::add` rather than about this
/// function.
///
/// `storage_name` must already match `ck_uploads_storage_name_format` or the insert is refused;
/// `tests/uploads_schema.rs` owns the assertions that it is.
fn new_upload(storage_name: &str) -> upload::ActiveModel {
    upload::ActiveModel {
        storage_name: Set(storage_name.to_owned()),
        original_filename: Set(ORIGINAL_FILENAME.to_owned()),
        content_type: Set(CONTENT_TYPE.to_owned()),
        byte_size: Set(BYTE_SIZE),
        ..Default::default()
    }
}

/// Reads one row back by its primary key, through a **default** read.
///
/// Every assertion in this file is made against what this returns rather than against what the
/// write returned, which is the whole point of the tier: a column mapped to a name the table does
/// not have makes the write fail, but a column the write never sent and the model merely carried
/// in memory round-trips perfectly through the write's return value and is `NULL` here.
async fn read_back(
    repo: &Repository<upload::Entity, DatabaseExecutor<'_>>,
    upload_id: i64,
) -> Option<upload::Model> {
    repo.get_single(Q::<upload::Entity>::new().filter(upload::Column::UploadId.eq(upload_id)))
        .await
        .expect("the primary-key read succeeds")
}

/// The column names `table` actually has, according to the database, sorted.
///
/// Read from `information_schema` rather than from the entity, because the point is to learn what
/// the *migration* produced (the reasoning in `tests/lookup_repository.rs`, which reads the same
/// view for the same reason). `table` is bound, never interpolated (security §6 `[HARD]`), and
/// the result is cast to `text` so it decodes as a `String` rather than as the
/// `information_schema.sql_identifier` domain. Sorting happens in Rust, so the expected list is
/// ordered by Rust's byte comparison and not by the database's collation.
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

// ===============================================================================
// === Box A — the migration-backed round-trip (tasks.md box 3) ==================
// ===============================================================================

// === Case 1: add round-trips every column and stamps the creation audit =========

/// Every column of `m20260728_000009_create_uploads` survives a write through the repository and
/// a read back, and the five the caller never touched hold exactly what the migration and the
/// repository put there.
///
/// The four the caller did set are asserted verbatim: the generated stored name, the sender's
/// label through `VARCHAR(255)` with an accent and an em dash in it, the server-decided content
/// type, and a `byte_size` above `i32::MAX` — which is what makes the assertion about the column's
/// width and not merely about its presence.
///
/// The creation audit is stamped by `Repository::add` from the session actor and by nothing in
/// [`new_upload`] (CLAUDE rule 6). On this table `created_by` is not bookkeeping beside the real
/// answer, it **is** the owner (§10.2), so a stamp that failed to reach the column would not be a
/// missing audit trail — it would be a file nobody owns.
///
/// `deleted_on` is the one column this case cannot prove anything about: it is `NULL` until a
/// retirement, and a nullable `TIMESTAMPTZ` that only ever holds `NULL` decodes as `None`
/// whatever its declared type is. That is precisely why case 2 exists.
#[tokio::test]
async fn an_upload_round_trips_through_the_repository_with_its_creation_audit_stamped() {
    let (_conn, txn) = migrated().await;
    let repo = make_repo::<upload::Entity>(&txn, common::actor_session(AUTHOR));

    let created = repo
        .add(new_upload(STORAGE_NAME))
        .await
        .expect("the insert succeeds against the real uploads table");
    let now = Utc::now();

    let found = read_back(&repo, created.upload_id)
        .await
        .expect("the just-inserted upload round-trips");

    // The database assigned the key; the repository stamped the creation audit from the session
    // actor. Neither came from `new_upload` (CLAUDE rule 6).
    assert!(found.upload_id > 0, "the database assigned a surrogate key");
    assert_eq!(
        found.created_by, AUTHOR,
        "add stamped the session actor, which on this table is the file's owner (§10.2)"
    );
    // A wide tolerance rather than a strict ordering against `now`: the stored value is truncated
    // to TIMESTAMPTZ microseconds, so a nanosecond comparison is flaky (the note in
    // tests/user_repository.rs).
    assert!(
        (now - found.created_on).num_seconds().abs() < 60,
        "created_on was stamped at about now, not left at an epoch default"
    );

    // The caller's four columns, unchanged.
    assert_eq!(
        found.storage_name, STORAGE_NAME,
        "the generated on-disk name round-trips"
    );
    assert_eq!(
        found.original_filename, ORIGINAL_FILENAME,
        "the sender's label round-trips through VARCHAR(255), accent and em dash included"
    );
    assert_eq!(
        found.content_type, CONTENT_TYPE,
        "the server-decided content type round-trips"
    );
    assert_eq!(
        found.byte_size, BYTE_SIZE,
        "a size above i32::MAX round-trips, which is what BIGINT and i64 are for"
    );

    // The soft-delete pair, at the migration's default: nothing in this slice retires an upload.
    assert!(!found.is_deleted, "a fresh row is live");
    assert!(
        found.deleted_on.is_none(),
        "a live row has no retirement time"
    );

    // The guard against this test going stale: comparing the whole model means a column added to
    // the entity later is compared whether or not anyone remembers to add an assertion for it
    // above.
    assert_eq!(
        found, created,
        "every column of the persisted row must match what the insert returned"
    );
}

// === Case 2: a retired upload round-trips deleted_on ============================

/// `deleted_on` holds a real `TIMESTAMPTZ` and reads back as one, and retiring a row changes
/// nothing else.
///
/// This closes the gap case 1 leaves: `deleted_on` was `NULL` there, and a nullable column that
/// only ever holds `NULL` decodes as `None` whatever its declared type is — so case 1 proved
/// nothing at all about that column's mapping. Here it holds a value, which is what a
/// migration-backed round-trip of *every* column requires (§19, testing.md `[HARD]`).
///
/// The retirement goes through `Repository::delete(.., false)`, which is the only way this suite
/// can set the soft-delete pair without writing it by hand (CLAUDE rule 6). Nothing in this slice
/// deletes an upload — there is no `DELETE /api/uploads/{id}` and no service method (§10.1) — so
/// this is the mapping being exercised ahead of the writer, which is exactly the order the entity
/// declares `SoftDeletable` in for D16's benefit.
///
/// It runs as [`RETIRER`] where the insert was [`AUTHOR`], and the whole-model comparison at the
/// end is what makes that visible: `upload` declares no `Updatable` marker, so there is **no
/// `updated_by` column for the retiring actor to land in** and the retirement is unattributable.
/// On `lookup`, which does declare it, the same call records who retired the row. This is that
/// divergence, asserted rather than described.
#[tokio::test]
async fn a_retired_upload_round_trips_the_deleted_on_timestamp_a_live_row_cannot() {
    let (_conn, txn) = migrated().await;
    let author = make_repo::<upload::Entity>(&txn, common::actor_session(AUTHOR));
    let created = author
        .add(new_upload(STORAGE_NAME))
        .await
        .expect("the insert succeeds");

    let retirer = make_repo::<upload::Entity>(&txn, common::actor_session(RETIRER));
    let affected = retirer
        .delete(created.clone().into_active_model(), false)
        .await
        .expect("the soft delete succeeds");
    let now = Utc::now();

    assert!(
        affected,
        "the soft delete must affect the row, or every assertion below is vacuous"
    );

    // `.include_deleted()` is needed here for the reason that makes the opt-in worth having: the
    // default read excludes precisely the row whose deletion column is under inspection (D16,
    // CLAUDE rule 5). Case 6 is the one that asserts *that* exclusion; this one is about the
    // column's mapping and reaches past the filter to inspect it.
    let retired = retirer
        .get_single(
            Q::<upload::Entity>::new()
                .include_deleted()
                .filter(upload::Column::UploadId.eq(created.upload_id)),
        )
        .await
        .expect("the read succeeds")
        .expect("the retired upload is visible under include_deleted");

    assert!(
        retired
            .deleted_on
            .is_some_and(|stamped| (now - stamped).num_seconds().abs() < 60),
        "deleted_on holds a TIMESTAMPTZ stamped at about now — the column case 1 could only ever \
         read back as NULL"
    );

    // The whole row, functional-update style, so a column that changed without anyone meaning it
    // to fails here. `deleted_on` is carried over from the row itself: its exact microseconds are
    // not knowable in the test, and it is already pinned above to `Some(..)` at about now, so
    // comparing it to itself is the only part of this assertion that asserts nothing —
    // deliberately, and only because something else asserts it.
    assert_eq!(
        retired,
        upload::Model {
            is_deleted: true,
            deleted_on: retired.deleted_on,
            ..created
        },
        "retiring an upload changes the soft-delete pair and nothing else: the stored name, the \
         label, the content type, the size and the creation audit are all as inserted, and there \
         is no updated_by for the retiring actor to land in because this entity declares no \
         Updatable marker (§10.1)"
    );
}

// === Case 3: the table has exactly the columns the entity maps ==================

/// The `uploads` table carries exactly the nine columns of `m20260728_000009_create_uploads`,
/// read from the database rather than from the entity.
///
/// **Beyond the box's letter**, and named as such in the handoff, for one reason: the two cases
/// above catch an entity column the *table* does not have — the write fails — and neither catches
/// a table column the *entity* does not have. That direction is silent. A later migration adding a
/// column the entity does not map leaves both round-trips passing while the column sits there,
/// never written by `add`, never read by `get_single`, and `NOT NULL` without a default the day
/// somebody adds one — which is an insert failure in production and a green suite here.
///
/// It is also where the absent `updated_on` / `updated_by` pair is pinned. Nothing else in this
/// file can notice the pair arriving: `Repository::update` on this entity stamps **nothing**
/// (§10.1), so two columns could appear in the table and every assertion above would still pass.
#[tokio::test]
async fn the_uploads_table_carries_exactly_the_columns_the_entity_maps() {
    let (_conn, txn) = migrated().await;

    let columns = column_names(&txn, "uploads").await;

    assert_eq!(
        columns, UPLOAD_COLUMNS,
        "the uploads table must carry exactly these nine columns; one the entity does not map is \
         invisible to every round-trip in this file, and the absent updated_on/updated_by pair is \
         the table's shape rather than an omission (§10.1)"
    );
}

// ===============================================================================
// === Box B — what the repository does without being asked (tasks.md box 5) =====
// ===============================================================================

// === Case 4: add stamps the creation audit from the acting session ==============

/// `created_on` and `created_by` are written by `Repository::add` **from the session it was built
/// with**, and by nothing else (CLAUDE rule 6).
///
/// On every other table in this schema that would be an audit trail. Here it is the **owner
/// record**: §10.2 declines an `uploaded_by BIGINT REFERENCES users(user_id)` column precisely
/// because `created_by` already holds that fact, and a second column holding the same fact is a
/// column that can disagree with the first. So a stamp that reached the wrong value is not a
/// cosmetic defect — it is a file attributed to the wrong account, and the retrieval endpoint §10
/// exists to make possible would answer "may this caller see this file" from it.
///
/// **Two sessions, two rows, one transaction.** A stamp that was hard-coded, or taken from the
/// first session the repository ever saw, or copied off the row would agree with the correct
/// implementation on one of these and disagree on the other. A single-row test cannot tell those
/// apart, which is why this one is not a single-row test.
///
/// The arrangement is guarded rather than assumed: [`new_upload`] leaves both audit columns
/// `NotSet` and the assertion below says so, so a later edit that "helpfully" set `created_on` in
/// the fixture would fail here instead of silently turning the two stamping assertions into
/// tautologies. That guard is on the arrangement, not a second behaviour under test.
#[tokio::test]
async fn add_stamps_the_creation_audit_from_the_acting_session_and_nothing_hand_sets_it() {
    let (_conn, txn) = migrated().await;
    let model = new_upload(STORAGE_NAME);
    assert!(
        model.created_on.is_not_set() && model.created_by.is_not_set(),
        "the fixture must leave the creation audit unset, or the stamps asserted below could have \
         come from it rather than from the repository (CLAUDE rule 6)"
    );

    let first = make_repo::<upload::Entity>(&txn, common::actor_session(AUTHOR))
        .add(model)
        .await
        .expect("the first session's insert succeeds");
    let second = make_repo::<upload::Entity>(&txn, common::actor_session(OTHER_AUTHOR))
        .add(new_upload(OTHER_STORAGE_NAME))
        .await
        .expect("the second session's insert succeeds");
    let now = Utc::now();

    // Read back through a third repository, so the assertions are about what is in the table and
    // not about what either write returned.
    let reader = make_repo::<upload::Entity>(&txn, common::actor_session(AUTHOR));
    let stored_first = read_back(&reader, first.upload_id)
        .await
        .expect("the first row is present");
    let stored_second = read_back(&reader, second.upload_id)
        .await
        .expect("the second row is present");

    assert_eq!(
        (
            stored_first.created_by.as_str(),
            stored_second.created_by.as_str()
        ),
        (AUTHOR, OTHER_AUTHOR),
        "each row's created_by is the id of the session that wrote it — which on this table is the \
         file's owner (§10.2), so a stamp shared between the two sessions would hand one account's \
         file to another"
    );
    assert!(
        (now - stored_first.created_on).num_seconds().abs() < 60
            && (now - stored_second.created_on).num_seconds().abs() < 60,
        "created_on was stamped at about now on both rows, not left at an epoch default"
    );
}

// === Case 5: a retired upload is absent from every default read =================

/// A soft-deleted `upload` is excluded from **all five** reads by default: `get_single`,
/// `get_list`, `get_data_table`, `any` and `count` (D16, CLAUDE rule 5).
///
/// These are the five entry points D16 makes unconditional, and they are five separate statements —
/// an implementation could filter one and not another, and `tests/repository.rs` asserts that for
/// the generic repository against its fixture entities. This is the same claim for *this* entity,
/// against the real `uploads` table, and it is worth restating here because **nothing in this
/// slice deletes an upload**: there is no `DELETE /api/uploads/{id}` and no service method (§10.1),
/// so the marker's only effect today is that the filter is already in force for the retrieval
/// endpoint somebody writes next. That endpoint cannot be written against a table where retired
/// rows are visible by default, and this is what makes that true rather than intended.
///
/// **A live row sits beside the retired one throughout.** Without it, a read that had simply broken
/// and returned nothing would satisfy every assertion below; with it, each read must return exactly
/// one row and it must be the right one. The before-and-after count is the same guard from the
/// other side: both rows are visible first, so the absence afterwards cannot be produced by a filter
/// that never matched anything.
///
/// No condition on `is_deleted` is written anywhere in this test. That is the point of D16 — the
/// exclusion is a property of `Repository::filtered_select`, so it holds for every caller including
/// the one written next week.
#[tokio::test]
async fn a_soft_deleted_upload_is_absent_from_every_default_read() {
    let (_conn, txn) = migrated().await;
    let repo = make_repo::<upload::Entity>(&txn, common::actor_session(AUTHOR));
    let kept = repo
        .add(new_upload(STORAGE_NAME))
        .await
        .expect("the row that stays live inserts");
    let doomed = repo
        .add(new_upload(OTHER_STORAGE_NAME))
        .await
        .expect("the row to be retired inserts");
    assert_eq!(
        repo.count(Q::<upload::Entity>::new())
            .await
            .expect("the count succeeds"),
        2,
        "both rows must be visible first, or the absence below proves nothing"
    );

    let affected = repo
        .delete(doomed.clone().into_active_model(), false)
        .await
        .expect("the soft delete succeeds");

    assert!(affected, "the soft delete affected the row");

    let doomed_only =
        || Q::<upload::Entity>::new().filter(upload::Column::UploadId.eq(doomed.upload_id));

    assert!(
        repo.get_single(doomed_only())
            .await
            .expect("the read succeeds")
            .is_none(),
        "a retired upload must not come back from a default get_single (D16)"
    );
    assert_eq!(
        repo.get_list(Q::<upload::Entity>::new())
            .await
            .expect("the read succeeds"),
        vec![kept.clone()],
        "a default get_list must return the live row and only the live row — not nothing, which is \
         what a read that had simply broken would return"
    );

    let page = repo
        .get_data_table::<upload::Model>(Q::<upload::Entity>::new().page(0, 10))
        .await
        .expect("the paged read succeeds");
    assert_eq!(
        page.data,
        vec![kept],
        "a default get_data_table must return the live row only"
    );
    assert_eq!(
        page.total_count, 1,
        "and its total_count must exclude the retired row too: a count that saw it would report a \
         total the caller can never page to"
    );

    assert!(
        !repo.any(doomed_only()).await.expect("the read succeeds"),
        "a retired upload must not satisfy a default any (D16)"
    );
    assert!(
        repo.any(Q::<upload::Entity>::new())
            .await
            .expect("the read succeeds"),
        "while the live row still does — without this, an `any` that had broken outright would \
         satisfy the assertion above"
    );
    assert_eq!(
        repo.count(Q::<upload::Entity>::new())
            .await
            .expect("the read succeeds"),
        1,
        "and a default count must count the live row alone"
    );
}

// === Case 6: include_deleted returns exactly the row the defaults dropped =======

/// `.include_deleted()` returns the retired row the five default reads dropped, marked deleted.
///
/// The other half of case 5, and deliberately a separate test: "the default reads exclude it" and
/// "the opt-in returns it" are two behaviours, and an implementation that had lost the *filter*
/// fails the first while an implementation that had lost the *opt-in* fails only this one.
///
/// The call is greppable on purpose. It is the one way a retired row is reachable, so
/// `git grep include_deleted` is the complete list of places in this codebase that can see one —
/// which is the property D16 buys by making the filter unconditional rather than a flag every read
/// remembers to pass (CLAUDE rule 5).
///
/// Both rows are asserted, not just the retired one: an `.include_deleted()` that had degenerated
/// into "return only deleted rows" would pass a one-sided assertion. It suspends the filter; it
/// does not invert it.
#[tokio::test]
async fn include_deleted_returns_the_retired_upload_the_default_reads_dropped() {
    let (_conn, txn) = migrated().await;
    let repo = make_repo::<upload::Entity>(&txn, common::actor_session(AUTHOR));
    let kept = repo
        .add(new_upload(STORAGE_NAME))
        .await
        .expect("the row that stays live inserts");
    let doomed = repo
        .add(new_upload(OTHER_STORAGE_NAME))
        .await
        .expect("the row to be retired inserts");
    repo.delete(doomed.clone().into_active_model(), false)
        .await
        .expect("the soft delete succeeds");

    // `order_asc` because the assertion below compares an ordered `Vec`: a read with no `ORDER BY`
    // returns rows in whatever order the plan produces, which can change with the plan, the
    // statistics or the version, and a two-row comparison against it would be flaky rather than
    // protective. The key is a typed `Column` and no string at all — this entity declares no sort
    // allowlist, so `order_by_key` would reject every key (CLAUDE rule 8, §10.3).
    let visible = repo
        .get_list(
            Q::<upload::Entity>::new()
                .include_deleted()
                .order_asc(upload::Column::UploadId),
        )
        .await
        .expect("the read succeeds");

    let ids: Vec<i64> = visible.iter().map(|row| row.upload_id).collect();
    assert_eq!(
        ids,
        vec![kept.upload_id, doomed.upload_id],
        "include_deleted suspends the soft-delete filter, so both the live row and the retired one \
         come back — it does not invert the filter and return the retired row alone"
    );
    assert!(
        visible
            .iter()
            .find(|row| row.upload_id == doomed.upload_id)
            .is_some_and(|row| row.is_deleted && row.deleted_on.is_some()),
        "and the row it restored is the retired one, marked deleted with the timestamp \
         Repository::delete stamped"
    );
}
