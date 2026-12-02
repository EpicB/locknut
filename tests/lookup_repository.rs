//! **Entity and repository tiers** for `lookup` (tasks.md persistence boxes 4 and 5,
//! technical-spec §19 **[HARD]** for the first of them).
//!
//! Two groups, in two sections, matching the two boxes:
//!
//! - **Box A — the migration-backed round-trip.** A row is written through [`Repository`]
//!   against a **real migrated database**, read back, and compared column by column, including
//!   the audit columns the caller never sets (CLAUDE rule 6). This is the specific, named
//!   mitigation for SeaORM having no compile-time SQL verification (D14, testing.md [HARD]):
//!   an entity whose column mapping disagrees with its migration compiles clean, passes every
//!   unit test, and fails the first time production writes to it. Every assertion is made
//!   against the value **read back**, never against what the write returned — a mapping that
//!   never reached the database would satisfy the latter perfectly.
//! - **Box B — the reads the category endpoint will issue.** Technical-spec §5's read, at the
//!   repository tier, one slice before the service that issues it: the retired row is missing,
//!   the neighbouring category is missing, and the `(name, lookup_id)` ordering is the same on
//!   two consecutive reads. Asserting them here says they hold for *any* caller, including the
//!   one written next week, because each is a property of `Repository::filtered_select` and of
//!   the query, not of the service wrapped around them.
//!
//! ## The harness, and why the schema vanishes
//!
//! `tests/i18n_repository.rs` is the precedent this file follows — the closer of the two
//! candidates, because it is the file that puts a round-trip tier and a read tier for the same
//! slice in one binary, which is exactly the shape of these two boxes. (The other candidate,
//! `tests/user_repository.rs`, is one entity's round-trip alone.) The **real** migration set
//! ([`Migrator::up`]) is applied inside a transaction that is always rolled back, so every
//! statement runs against the exact table, partial index and check constraints a deployment
//! gets. Postgres has transactional DDL, so the table and every row written against it
//! disappear when the transaction drops — no teardown, no ordering dependency between tests,
//! and `app_dev` stays at zero applied migrations, which `tests/migrations.rs` asserts and
//! would notice (testing.md [HARD], `tests/common`). This suite does not drive the assembled
//! router, so D26's private-schema exception does not apply: the rolled-back transaction is
//! the isolation, exactly as D26 says it stays for this tier.
//!
//! Repositories are built with [`Repository::new`] over a [`DatabaseExecutor`] borrowing that
//! transaction — the same constructor `UnitOfWork::repository` uses in production — never a
//! [`RepositoryFactory`](rust_backend::infrastructure::persistence::RepositoryFactory), which owns a *different*,
//! pooled connection that would not see this transaction's schema and whose writes would
//! escape the rollback (the reasoning in `tests/user_repository.rs`).
//!
//! ## What is deliberately not here
//!
//! `tests/lookups_schema.rs` is the migration tier for this same table and it owns everything
//! the **database** refuses: the duplicate live `(lookup_type, code)`, the retired row
//! releasing its pair, and the two lower-case checks. Nothing below repeats any of it. These
//! two boxes are about what the **repository** does — what it stamps without being asked, and
//! what it excludes without being told.
//!
//! There is **no hand-written `is_deleted` condition anywhere in this file** (CLAUDE rule 5,
//! D16). The one test that has to *see* a retired row — case 3, which inspects the very
//! columns the delete stamped — reaches it through the greppable `.include_deleted()` and says
//! so. Every exclusion asserted in Box B is a **default** read.
//!
//! ## The cases
//!
//! Box A:
//!
//! 1. A `lookup` round-trips every column, with `created_on` / `created_by` stamped by `add`
//!    and `updated_*`, `deleted_on` still `NULL` and `is_deleted` still `false`.
//! 2. An update stamps `updated_on` / `updated_by` **from the editing session** and leaves the
//!    creation audit alone — the columns case 1 could only ever read back as `NULL`.
//! 3. A soft delete stamps `is_deleted` **and** `deleted_on`, and changes nothing else the
//!    caller did not ask it to.
//! 4. The `lookups` table has exactly the ten columns the entity maps — beyond the box's
//!    letter, and flagged as such in the handoff, because it is the only assertion here that
//!    catches the *reverse* disagreement: a column the migration creates and the entity does
//!    not know about is invisible to every round-trip above.
//!
//! Box B:
//!
//! 5. A soft-deleted lookup is absent from the category read, from between two live rows.
//! 6. The category read returns its own category only, with a code that exists in both.
//! 7. The `(name, lookup_id)` ordering is stable across two reads when two rows share a
//!    `name` — the test that justifies the secondary sort key.

mod common;

use chrono::Utc;
use sea_orm::{
    ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseExecutor,
    DatabaseTransaction, FromQueryResult, IntoActiveModel, Statement, Value,
};
use sea_orm_migration::MigratorTrait;

use rust_backend::core::entities::lookup;
use rust_backend::core::settings::session::SessionContext;
use rust_backend::infrastructure::persistence::{Q, Repository, RepositoryEntity};
use rust_backend::migrations::Migrator;

// === Fixture values ============================================================

/// The actor every row in this suite is created by. A `VARCHAR(64) NOT NULL` audit column, so
/// a bare id is what production will put there (technical-spec §1).
const AUTHOR: &str = "11";

/// A **different** actor for every update and every soft delete, which is the point:
/// `updated_by` stamped as this cannot be mistaken for a copy of `created_by`, and cases 2 and
/// 3 are the assertions that it is not one.
const EDITOR: &str = "22";

/// The category cases 1 through 3 write into, and the one case 6 reads back out of a database
/// that also holds another. Lower case because `ck_lookups_type_lowercase` requires it — the
/// `LookupType` newtype canonicalises at the boundary in production, and this tier is below
/// that boundary, so the literals here are already canonical.
const COUNTRIES: &str = "supported_countries";

/// A **second**, unrelated category. It is what stops case 6 from passing vacuously: a read
/// that returned nothing at all would satisfy "the other category's rows are absent" just as
/// well as the correct behaviour does.
const CURRENCIES: &str = "currencies";

/// Every column `m20260727_000008_create_lookups` creates, sorted, and **nothing else**
/// (technical-spec §1). Case 4's expectation, written out rather than derived from the entity,
/// because an expectation derived from the entity could only ever agree with itself.
const LOOKUP_COLUMNS: [&str; 10] = [
    "code",
    "created_by",
    "created_on",
    "deleted_on",
    "is_deleted",
    "lookup_id",
    "lookup_type",
    "name",
    "updated_by",
    "updated_on",
];

// === Harness ===================================================================

/// Connects, opens a doomed transaction, and applies the **real** migration set inside it.
///
/// The connection is returned alongside the transaction so the caller keeps it alive for the
/// transaction's whole life; every test binds it to `_conn` and lets both drop, which rolls
/// back (no commit anywhere in this suite).
async fn migrated() -> (DatabaseConnection, DatabaseTransaction) {
    let conn = common::test_connection().await;
    let txn = common::begin(&conn).await;
    Migrator::up(&txn, None)
        .await
        .expect("apply the real migration set inside the test transaction");
    (conn, txn)
}

/// A repository for `E` bound to `txn`, stamping writes as `session` — exactly as
/// `UnitOfWork::repository` hands out in production, so the transactional body is the one
/// under test.
fn make_repo<E: RepositoryEntity>(
    txn: &DatabaseTransaction,
    session: SessionContext,
) -> Repository<E, DatabaseExecutor<'_>> {
    Repository::new(DatabaseExecutor::from(txn), session)
}

/// A `lookups` `ActiveModel` with only the three caller-supplied columns set.
///
/// The primary key, both audit pairs and the soft-delete pair are left unset, so the database
/// assigns the key and applies its defaults and the **repository** stamps the audit — never
/// this helper (CLAUDE rule 6). That omission is what makes case 1's assertions about
/// `created_on` / `created_by` statements about `Repository::add` rather than about this
/// function.
///
/// `lookup_type` and `code` must already be lower case or the two check constraints refuse the
/// insert; `tests/lookups_schema.rs` owns the assertions that they do.
fn new_lookup(lookup_type: &str, code: &str, name: &str) -> lookup::ActiveModel {
    lookup::ActiveModel {
        lookup_type: Set(lookup_type.to_owned()),
        code: Set(code.to_owned()),
        name: Set(name.to_owned()),
        ..Default::default()
    }
}

/// Reads one row back by its primary key, through a **default** read.
///
/// Every assertion in Box A is made against what this returns rather than against what the
/// write returned, which is the whole point of the tier: a column mapped to a name the table
/// does not have would make the write fail, but a column the write never sent and the model
/// merely carried in memory would round-trip perfectly through the write's return value and be
/// `NULL` here.
async fn read_back(
    repo: &Repository<lookup::Entity, DatabaseExecutor<'_>>,
    lookup_id: i64,
) -> Option<lookup::Model> {
    repo.get_single(Q::<lookup::Entity>::new().filter(lookup::Column::LookupId.eq(lookup_id)))
        .await
        .expect("the primary-key read succeeds")
}

// ===============================================================================
// === Box A — the migration-backed round-trip (tasks.md persistence box 4) ======
// ===============================================================================

// === Case 1: add round-trips every column and stamps the creation audit =========

/// Every column of `m20260727_000008_create_lookups` survives a write through the repository
/// and a read back, and the seven the caller never touched hold exactly what the migration and
/// the repository put there.
///
/// The three the caller did set are asserted verbatim, including a `name` carrying a space and
/// a non-ASCII character: `name` is `VARCHAR(128)` for prose-adjacent display text, and a
/// column that only ever saw a lower-case ASCII token would not prove it round-trips text
/// (technical-spec §1). `code` is *not* the row's address — `lookup_id` is, because `code` is
/// editable (§16 decision 5) — so both are read back and compared.
///
/// The four columns that have not happened yet are the ones this case can only pin as absent:
/// `updated_on` / `updated_by` are `NULL` until case 2's update and `deleted_on` until case 3's
/// delete, which is precisely why those two cases exist. A nullable column that only ever holds
/// `NULL` decodes as `None` whatever its declared type is.
#[tokio::test]
async fn a_lookup_round_trips_through_the_repository_with_its_creation_audit_stamped() {
    let (_conn, txn) = migrated().await;
    let repo = make_repo::<lookup::Entity>(&txn, common::actor_session(AUTHOR));

    let created = repo
        .add(new_lookup(COUNTRIES, "ci", "Côte d'Ivoire"))
        .await
        .expect("the insert succeeds against the real lookups table");
    let now = Utc::now();

    let found = read_back(&repo, created.lookup_id)
        .await
        .expect("the just-inserted lookup round-trips");

    // The database assigned the key; the repository stamped the creation audit from the
    // session actor. Neither came from `new_lookup` (CLAUDE rule 6).
    assert!(found.lookup_id > 0, "the database assigned a surrogate key");
    assert_eq!(found.created_by, AUTHOR, "add stamped the session actor");
    // A wide tolerance rather than a strict ordering against `now`: the stored value is
    // truncated to TIMESTAMPTZ microseconds, so a nanosecond comparison is flaky (the note in
    // tests/user_repository.rs).
    assert!(
        (now - found.created_on).num_seconds().abs() < 60,
        "created_on was stamped at about now, not left at an epoch default"
    );

    // The caller's three columns, unchanged — the category, the code within it, and the
    // display name through VARCHAR(128) with an accent and an apostrophe in it.
    assert_eq!(found.lookup_type, COUNTRIES, "the category round-trips");
    assert_eq!(found.code, "ci", "the code round-trips");
    assert_eq!(found.name, "Côte d'Ivoire", "the display name round-trips");

    // The columns that exist but have not happened yet: no edit, no retirement.
    assert!(found.updated_on.is_none(), "no update has happened yet");
    assert!(found.updated_by.is_none(), "no update has happened yet");
    assert!(!found.is_deleted, "a fresh row is live");
    assert!(
        found.deleted_on.is_none(),
        "a live row has no retirement time"
    );

    // The guard against this test going stale: comparing the whole model means a column added
    // to the entity later is compared whether or not anyone remembers to add an assertion for
    // it above.
    assert_eq!(
        found, created,
        "every column of the persisted row must match what the insert returned"
    );
}

// === Case 2: update stamps the update audit ====================================

/// `updated_on` / `updated_by` are stamped by `update` and by nothing else, from the session
/// that performed the update, and the creation audit is left exactly as inserted.
///
/// The edit runs through a **second** repository on the same transaction with a different
/// actor, so an `updated_by` that had merely copied `created_by` would fail here. This is the
/// column pair `HappyCompany`'s `Lookup` does not have — it exposes `PUT` while implementing
/// no updation interface, so an edit there is real and unattributable — and the reason this
/// entity declares `Updatable` is that a lookup's `code` and `name` are genuinely editable, so
/// "who last changed this, and when" is a real question (the entity's module doc,
/// technical-spec §2).
///
/// **`lookup_type` is not in the active model**, and its absence is deliberate rather than
/// incidental: the category is set once at create and never edited, because it is a cache-key
/// segment and moving a row between categories strands two cached arrays at once. Nothing but
/// the entity's module doc enforces that — the database cannot, and the type system cannot —
/// so the sparse literal below is the shape every production update path must copy.
#[tokio::test]
async fn updating_a_lookup_stamps_the_update_audit_and_leaves_the_creation_audit_intact() {
    let (_conn, txn) = migrated().await;
    let author = make_repo::<lookup::Entity>(&txn, common::actor_session(AUTHOR));
    let created = author
        .add(new_lookup(COUNTRIES, "cd", "Zaire"))
        .await
        .expect("the insert succeeds");

    // Correct a country that was renamed, and correct its code with it — a realistic edit, and
    // one that touches both editable columns so both reach the UPDATE. `lookup_type` stays out
    // of the literal.
    let editor = make_repo::<lookup::Entity>(&txn, common::actor_session(EDITOR));
    let updated = editor
        .update(lookup::ActiveModel {
            lookup_id: Set(created.lookup_id),
            code: Set("cod".to_owned()),
            name: Set("Democratic Republic of the Congo".to_owned()),
            ..Default::default()
        })
        .await
        .expect("the update succeeds");
    let now = Utc::now();

    let found = read_back(&editor, created.lookup_id)
        .await
        .expect("the updated lookup is still present");

    assert_eq!(found.code, "cod", "the edit to the code took");
    assert_eq!(
        found.name, "Democratic Republic of the Congo",
        "the edit to the display name took"
    );
    assert_eq!(
        found.updated_by.as_deref(),
        Some(EDITOR),
        "updated_by names the session that performed the update, not the original author"
    );
    assert!(
        found
            .updated_on
            .is_some_and(|stamped| (now - stamped).num_seconds().abs() < 60),
        "updated_on was stamped at about now — the nullable TIMESTAMPTZ case 1 could only ever \
         read back as NULL"
    );
    assert_eq!(
        found.created_by, created.created_by,
        "update must not touch created_by"
    );
    assert_eq!(
        found.created_on, created.created_on,
        "update must not touch created_on"
    );
    assert_eq!(
        found.lookup_type, COUNTRIES,
        "an edit that names neither column must not move the row to another category"
    );
    assert!(
        !found.is_deleted && found.deleted_on.is_none(),
        "an edit must not retire the row"
    );

    // Every column, again: the stamped pair is written to the migration's TIMESTAMPTZ and
    // VARCHAR(64) and read back, which is what proves those two mappings agree with the table.
    assert_eq!(
        found, updated,
        "every column of the persisted row must match what the update returned"
    );
}

// === Case 3: a soft delete stamps is_deleted and deleted_on ====================

/// `Repository::delete` stamps `is_deleted` **and `deleted_on`**, and the caller sets neither
/// (CLAUDE rule 6).
///
/// This closes the gap cases 1 and 2 leave: `deleted_on` was `NULL` in both, and a nullable
/// `TIMESTAMPTZ` that only ever holds `NULL` decodes as `None` whatever its declared type is —
/// so neither round-trip proved anything about that column. Here it holds a value.
///
/// This is the file's **only** use of `.include_deleted()`, and it needs one for the reason
/// that makes the opt-in worth having: the default read excludes precisely the row whose
/// deletion columns are under inspection (D16). Every exclusion asserted in Box B is a default
/// read, deliberately, and the fact that the retired row is *unreachable* without this call is
/// asserted here too rather than left implied.
///
/// The delete runs as [`EDITOR`] where the insert was [`AUTHOR`], which exposes a consequence
/// of `delete` routing through `update`: retiring a lookup is attributable, unlike retiring a
/// `resource_key`, because this entity declares update columns for the audit to land in.
#[tokio::test]
async fn a_soft_deleted_lookup_is_stamped_with_both_deletion_columns_and_nothing_else_changes() {
    let (_conn, txn) = migrated().await;
    let author = make_repo::<lookup::Entity>(&txn, common::actor_session(AUTHOR));
    let created = author
        .add(new_lookup(CURRENCIES, "usd", "US Dollar"))
        .await
        .expect("the insert succeeds");

    let editor = make_repo::<lookup::Entity>(&txn, common::actor_session(EDITOR));
    let affected = editor
        .delete(created.clone().into_active_model(), false)
        .await
        .expect("the soft delete succeeds");
    let now = Utc::now();

    assert!(
        affected,
        "the soft delete must affect the row, or every assertion below is vacuous"
    );
    assert!(
        read_back(&editor, created.lookup_id).await.is_none(),
        "a retired lookup must be unreachable through a default read, which is why the \
         inspection below needs include_deleted (D16)"
    );

    let retired = editor
        .get_single(
            Q::<lookup::Entity>::new()
                .include_deleted()
                .filter(lookup::Column::LookupId.eq(created.lookup_id)),
        )
        .await
        .expect("the read succeeds")
        .expect("the retired lookup is visible under include_deleted");

    assert!(retired.is_deleted, "the row is marked deleted");
    assert!(
        retired
            .deleted_on
            .is_some_and(|stamped| (now - stamped).num_seconds().abs() < 60),
        "deleted_on was stamped at about now, not left NULL beside the flag"
    );
    assert_eq!(
        retired.updated_by.as_deref(),
        Some(EDITOR),
        "a soft delete routes through update, so an Updatable entity also records who retired \
         the row"
    );

    // The whole row, functional-update style, so a column that changed without anyone meaning
    // it to fails here. `deleted_on` and `updated_on` are carried over from the row itself:
    // their exact microseconds are not knowable in the test, and both are already pinned above
    // to `Some(..)` at about now, so comparing them to themselves is the only part of this
    // assertion that asserts nothing — deliberately, and only because something else asserts
    // it.
    assert_eq!(
        retired,
        lookup::Model {
            is_deleted: true,
            deleted_on: retired.deleted_on,
            updated_on: retired.updated_on,
            updated_by: Some(EDITOR.to_owned()),
            ..created
        },
        "retiring a lookup changes the soft-delete pair and the update audit and nothing else: \
         the category, the code, the display name and the creation audit are all as inserted, \
         because nothing un-deletes and a retired row is still the historical record"
    );
}

// === Case 4: the table has exactly the columns the entity maps ==================

/// The `lookups` table carries exactly the ten columns of `m20260727_000008_create_lookups`,
/// read from the database rather than from the entity.
///
/// **Beyond the box's letter**, and named as such in the handoff, for one reason: every
/// assertion above catches an entity column the *table* does not have — the write fails — and
/// none of them catches a table column the *entity* does not have. That direction is silent.
/// A later migration adding a column the entity does not map leaves every round-trip above
/// passing while the column sits there, never written by `add`, never read by `get_single`,
/// and `NOT NULL` without a default the day somebody adds one — which is an insert failure in
/// production and a green suite here.
#[tokio::test]
async fn the_lookups_table_carries_exactly_the_columns_the_entity_maps() {
    let (_conn, txn) = migrated().await;

    let columns = column_names(&txn, "lookups").await;

    assert_eq!(
        columns, LOOKUP_COLUMNS,
        "the lookups table must carry exactly these ten columns; one the entity does not map \
         is invisible to every round-trip in this file"
    );
}

/// The column names `table` actually has, according to the database, sorted.
///
/// Read from `information_schema` rather than from the entity, because the point is to learn
/// what the *migration* produced (the reasoning in `tests/i18n_repository.rs`, which reads the
/// same view for the same reason). `table` is bound, never interpolated (security §6 [HARD]),
/// and the result is cast to `text` so it decodes as a `String` rather than as the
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
// === Box B — the category read, at the repository tier (persistence box 5) =====
// ===============================================================================
//
// The reference-data service does not exist yet — it lands in the Lookups section — so the
// three cases below issue technical-spec §5's read, with the projection and the ordering §5
// specifies, straight through `Repository`. That is deliberate rather than a stopgap: the
// exclusion the endpoint depends on is a property of `Repository::filtered_select` and the
// ordering is a property of the query, so asserting them here says they hold for any caller.
// When the service arrives, its own tier tests cover the cache and the invalidation; these
// stay as the statement that the retired row never reached either.

/// The three columns `GET /api/lookups/{type}` puts on the wire (technical-spec §12), as §5's
/// read projects them through `get_list_as`.
///
/// A test-local imitation of the `LookupSummary` DTO the HTTP section will add, and it stays
/// local on purpose: nothing here should start depending on a wire type that does not exist
/// yet, and the column names are what this projection is asserting. `lookup_type` is absent
/// because the response does not carry it — it is already the path segment the client asked
/// with — and so are the audit and soft-delete columns.
#[derive(Debug, FromQueryResult, PartialEq)]
struct LookupSummaryRow {
    lookup_id: i64,
    code: String,
    name: String,
}

/// §5's read, imitated: every live entry in one category, ordered `(name, lookup_id)`.
///
/// One filter on one column and **nothing about `is_deleted`** — the retired row is excluded by
/// `Repository::filtered_select`, which is the entire assertion of case 5 (CLAUDE rule 5, D16).
/// Both orderings go through [`Q::order_asc`](rust_backend::infrastructure::persistence::QueryOptions::order_asc), which
/// takes a typed `Column` and no string at all: this entity declares no sort allowlist, so
/// `order_by_key` would reject every key, and no client string reaches `ORDER BY` because no
/// client string reaches this entity (CLAUDE rule 8, the entity's module doc).
///
/// Written as a helper so the identical statement runs before and after a soft delete, and
/// twice within case 7 — two reads that differ in their text could not tell a stable ordering
/// from a lucky one.
async fn category_read(
    repo: &Repository<lookup::Entity, DatabaseExecutor<'_>>,
    lookup_type: &str,
) -> Vec<LookupSummaryRow> {
    repo.get_list_as::<LookupSummaryRow>(
        Q::<lookup::Entity>::new()
            .filter(lookup::Column::LookupType.eq(lookup_type))
            .order_asc(lookup::Column::Name)
            .order_asc(lookup::Column::LookupId),
    )
    .await
    .expect("the category read succeeds")
}

// === Case 5: a soft-deleted lookup leaves the category read ====================

/// A retired entry is absent from `GET /api/lookups/{type}`, and the read that proves it names
/// no column but `lookup_type` (technical-spec §5, D16).
///
/// Three entries, with the retired one in the **middle** of the `name` ordering: a two-row
/// arrangement could pass with an off-by-one or a stray `LIMIT`, and the ordered comparison
/// here cannot. The live read runs first, so the absence afterwards cannot be produced by a
/// filter that never matched anything — without that, a category read that had simply broken
/// would satisfy this test's name perfectly.
///
/// This is what makes "no such id" and "already retired" the same 404 on the write paths, and
/// what keeps a retired entry out of the array the SPA renders a dropdown from, with no
/// condition written anywhere.
#[tokio::test]
async fn a_soft_deleted_lookup_is_absent_from_the_category_read() {
    let (_conn, txn) = migrated().await;
    let repo = make_repo::<lookup::Entity>(&txn, common::actor_session(AUTHOR));
    let belgium = repo
        .add(new_lookup(COUNTRIES, "be", "Belgium"))
        .await
        .expect("the first entry inserts");
    let retired = repo
        .add(new_lookup(COUNTRIES, "cd", "Congo"))
        .await
        .expect("the entry to be retired inserts");
    let denmark = repo
        .add(new_lookup(COUNTRIES, "dk", "Denmark"))
        .await
        .expect("the third entry inserts");
    assert_eq!(
        category_read(&repo, COUNTRIES).await.len(),
        3,
        "all three entries must be readable first, or the absence below proves nothing"
    );

    let affected = make_repo::<lookup::Entity>(&txn, common::actor_session(EDITOR))
        .delete(retired.into_active_model(), false)
        .await
        .expect("the soft delete succeeds");
    assert!(affected, "the soft delete affected the row");

    let listed = category_read(&repo, COUNTRIES).await;

    assert_eq!(
        listed,
        vec![
            LookupSummaryRow {
                lookup_id: belgium.lookup_id,
                code: "be".to_owned(),
                name: "Belgium".to_owned(),
            },
            LookupSummaryRow {
                lookup_id: denmark.lookup_id,
                code: "dk".to_owned(),
                name: "Denmark".to_owned(),
            },
        ],
        "the retired entry must be missing from its category while both live ones remain, in \
         name order — and the read that drops it says nothing about is_deleted (D16)"
    );
}

// === Case 6: the category read returns only its own category ===================

/// The category read returns the entries of the category it asked for and no others, with the
/// same `code` present in both — the arrangement that separates a filter on `lookup_type` from
/// no filter at all and from a filter on `code`.
///
/// `us` in two categories is legal and expected: uniqueness holds over `(lookup_type, code)`
/// and never over `code` alone, which `tests/lookups_schema.rs` asserts the database permits.
/// This is the half of that fact the *reads* have to honour — a category read that leaked its
/// neighbour would put "US Dollar" in a country dropdown — and it is also why the cache key is
/// `lookup:v1:{type}`: one array per category, each invalidated on its own.
///
/// The other category is asserted in full too, rather than only the first: a filter that
/// matched the wrong side would still return exactly one row of exactly one category, and a
/// one-sided assertion would pass.
#[tokio::test]
async fn the_category_read_returns_only_its_own_category() {
    let (_conn, txn) = migrated().await;
    let repo = make_repo::<lookup::Entity>(&txn, common::actor_session(AUTHOR));
    let united_states = repo
        .add(new_lookup(COUNTRIES, "us", "United States"))
        .await
        .expect("the country inserts");
    let dollar = repo
        .add(new_lookup(CURRENCIES, "us", "US Dollar"))
        .await
        .expect("the currency sharing that code inserts");
    let euro = repo
        .add(new_lookup(CURRENCIES, "eur", "Euro"))
        .await
        .expect("the second currency inserts");

    let countries = category_read(&repo, COUNTRIES).await;
    let currencies = category_read(&repo, CURRENCIES).await;

    assert_eq!(
        countries,
        vec![LookupSummaryRow {
            lookup_id: united_states.lookup_id,
            code: "us".to_owned(),
            name: "United States".to_owned(),
        }],
        "a category read must return its own entries only: the currency sharing the code `us` \
         belongs to another array and another cache key"
    );
    assert_eq!(
        currencies,
        vec![
            LookupSummaryRow {
                lookup_id: euro.lookup_id,
                code: "eur".to_owned(),
                name: "Euro".to_owned(),
            },
            LookupSummaryRow {
                lookup_id: dollar.lookup_id,
                code: "us".to_owned(),
                name: "US Dollar".to_owned(),
            },
        ],
        "and the neighbouring category holds its own `us` and is otherwise complete, so the \
         read above selected a category rather than happening to select one row, and neither \
         read borrowed from the other"
    );
}

// === Case 7: the (name, lookup_id) ordering is stable across two reads =========

/// Two entries sharing a `name` come back in `lookup_id` order, and in the **same** order on a
/// second identical read. This is the test that justifies the secondary sort key.
///
/// Without it the order of tied rows is unspecified — Postgres is free to return them in
/// whatever order the plan produces, which can change with the plan, the statistics or the
/// version — and a response snapshot over such a read would be flaky rather than protective
/// (technical-spec §5, the entity's module doc). Since the array is also **cached**, a tie
/// broken one way on the write that populated the cache and the other way on the read after it
/// expired would be a diff in the client's payload that nothing in this repository caused.
///
/// The arrangement is built so that the correct answer is distinguishable from the plausible
/// wrong ones. The two `Congo` rows are inserted **`cog` first, `cod` second**, so:
///
/// - `(name, lookup_id)` — the specified order — yields `cog` then `cod`;
/// - an ordering that fell back to `code`, or to the primary key of the index the plan chose,
///   would yield `cod` then `cog` and fail;
/// - `Belgium` is inserted **last** and must come **first**, so an ordering that fell back to
///   insertion order fails too.
///
/// Two reads rather than one because stability is the property under test: a single read
/// asserts the order was right once, and it is being right *again* that the cache depends on.
#[tokio::test]
async fn the_category_read_orders_by_name_then_id_and_is_stable_across_two_reads() {
    let (_conn, txn) = migrated().await;
    let repo = make_repo::<lookup::Entity>(&txn, common::actor_session(AUTHOR));
    let congo_republic = repo
        .add(new_lookup(COUNTRIES, "cog", "Congo"))
        .await
        .expect("the first of the two entries sharing a name inserts");
    let congo_democratic = repo
        .add(new_lookup(COUNTRIES, "cod", "Congo"))
        .await
        .expect("the second of the two entries sharing a name inserts");
    let belgium = repo
        .add(new_lookup(COUNTRIES, "be", "Belgium"))
        .await
        .expect("the entry that sorts first but was written last inserts");

    let first_read = category_read(&repo, COUNTRIES).await;
    let second_read = category_read(&repo, COUNTRIES).await;

    assert_eq!(
        first_read,
        vec![
            LookupSummaryRow {
                lookup_id: belgium.lookup_id,
                code: "be".to_owned(),
                name: "Belgium".to_owned(),
            },
            LookupSummaryRow {
                lookup_id: congo_republic.lookup_id,
                code: "cog".to_owned(),
                name: "Congo".to_owned(),
            },
            LookupSummaryRow {
                lookup_id: congo_democratic.lookup_id,
                code: "cod".to_owned(),
                name: "Congo".to_owned(),
            },
        ],
        "the read is ordered by name ascending and then by lookup_id ascending: Belgium first \
         though it was written last, and the tied Congos in the order they were written rather \
         than in code order"
    );
    assert_eq!(
        first_read, second_read,
        "two identical reads must produce identical arrays — the tie is broken by lookup_id, \
         not by whatever the plan happened to produce, which is what makes a snapshot of this \
         response protective rather than flaky"
    );
}
