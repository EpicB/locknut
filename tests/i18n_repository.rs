//! **Migration-backed round-trips** for the three i18n entities: `language`, `resource_key`
//! and `resource_value` (tasks.md persistence box 8, technical-spec §17 **[HARD]**).
//!
//! Each entity is written through [`Repository`] against a **real migrated database**, read
//! back, and compared column by column — including the audit columns the repository stamps
//! and the caller never sets (CLAUDE rule 6). This is the specific, named mitigation for
//! SeaORM having no compile-time SQL verification (D14, testing.md [HARD]): an entity whose
//! column mapping disagrees with its migration compiles clean, passes every unit test, and
//! fails in production. Nothing else in the process is watching. After this slice the
//! localization service only *reads* these tables — the reference-data CRUD slice owns the
//! writer — so `Repository::add` and `Repository::update` are exercised here and nowhere
//! else, which is precisely where they should be exercised, *before* a writer depends on the
//! columns being declared correctly (technical-spec §3).
//!
//! ## The harness, and why the schema vanishes
//!
//! Identical to `tests/user_repository.rs`, `tests/refresh_token_repository.rs`,
//! `tests/password_reset_code_repository.rs` and `tests/i18n_schema.rs`: the **real**
//! migration set ([`Migrator::up`]) is applied inside a transaction that is always rolled
//! back, so every statement runs against the exact tables, partial indexes, check constraint
//! and foreign keys a deployment gets. Postgres has transactional DDL, so the three tables
//! and every row written against them disappear when the transaction drops — no teardown, no
//! ordering dependency between tests, and `app_dev` stays at zero applied migrations, which
//! `tests/migrations.rs` asserts and would notice (testing.md, `tests/common`). This suite
//! does not drive the assembled router, so D26's private-schema exception does not apply: the
//! rolled-back transaction is the isolation, exactly as D26 says it stays for this tier.
//!
//! Repositories are built with [`Repository::new`] over a [`DatabaseExecutor`] borrowing that
//! transaction — the same constructor `UnitOfWork::repository` uses in production — never a
//! [`RepositoryFactory`], which owns a *different*, pooled connection that would not see this
//! transaction's schema and whose writes would escape the rollback (the reasoning in
//! `tests/user_repository.rs`).
//!
//! ## One binary for three entities, where the precedent is one per entity
//!
//! The three existing round-trip suites are one file per entity, and this file is not. The
//! divergence is deliberate and it is the *closer* precedent that decides it:
//! `tests/i18n_schema.rs`, the migration-tier sibling from earlier in this same spec, covers
//! all three tables in one binary because they arrived in one slice and their constraints
//! interlock. The same holds here, and more strongly:
//!
//! - **`resource_value` cannot be tested alone.** Both its foreign keys are `NOT NULL` and
//!   `ON DELETE RESTRICT`, so its fixture needs a live `languages` row *and* a live
//!   `resource_keys` row on the same transaction. A per-entity split would put the language
//!   and key fixtures in two files and then duplicate them into a third.
//! - **The repository-tier box is cross-entity.** tasks.md's next box asserts that a
//!   soft-deleted *key* removes its strings while a live *value* row still points at it
//!   (technical-spec §15). That test belongs beside these, in this binary — it is case 11
//!   below, and it reads two of the three tables and writes to a third.
//! - Each integration binary is its own crate and links its own copy of `common`, so three
//!   near-identical `migrated()` / `make_repo()` harnesses would cost compile time and buy
//!   nothing.
//!
//! The `*_repository.rs` suffix is kept, so the file still sorts and reads as what it is: the
//! repository tier for the i18n entities.
//!
//! ## Thirteen cases, in two halves
//!
//! Cases 1–7 are **writes**, one per entity plus the update contrast (tasks.md box 8): a row
//! through the repository, a read back, every column compared. Cases 8–13 are the **read
//! path** (box 9) — the same three tables asked the questions technical-spec §4 will ask,
//! one slice before the service that asks them exists. Each of those imitates a §4 read at
//! the repository tier and asserts that the row a soft delete retired is missing **because
//! the repository excludes it**, not because the test's query said so: there is no
//! hand-written `is_deleted` condition anywhere in this file (CLAUDE rule 5, D16), and the one
//! case that has to *see* a retired row — case 13, which inspects the columns the delete
//! stamped — reaches it through the greppable `.include_deleted()` and says why.
//!
//! 1. A `language` round-trips every column, with `created_on` / `created_by` stamped by
//!    `add` and `updated_*` still `None`.
//! 2. Updating a `language` stamps `updated_on` / `updated_by` **from the editing session**
//!    and leaves the creation audit alone.
//! 3. A `resource_key` round-trips all six of its columns.
//! 4. The `resource_keys` **table** has no update columns and the entity declares none — the
//!    static half of "there are no update columns to stamp" (technical-spec §1, §2).
//! 5. An `update` to a `resource_key` therefore records nothing: the changed column changes
//!    and *no other column does*, including `created_by`, which still names the original
//!    author rather than the editor.
//! 6. A `resource_value` round-trips every column, both foreign keys included.
//! 7. Updating a `resource_value` stamps its update audit — the entity next door to
//!    `resource_key` that *does* declare `Updatable`, so the two opposite answers are both
//!    asserted rather than one being assumed.
//! 8. A soft-deleted `language` is absent from §4's ordered list read, from between two live
//!    rows.
//! 9. A soft-deleted `language` is not found by §4's `code` lookup — and produces the *same*
//!    `None` as a code that never existed, which is what makes the endpoint's 404 identical
//!    for a retired locale and a typo (technical-spec §4, §10).
//! 10. A soft-deleted `resource_value` is absent from §4's per-language read.
//! 11. **A soft-deleted `resource_key` removes its strings even though a live value row still
//!     points at it** — the invariant technical-spec §15 names as fragile, asserted from both
//!     ends: the value row is untouched and still live, and the catalogue §4 builds from it is
//!     empty of it.
//! 12. The **single joined read** that would replace §4's three still returns that retired
//!     key's string. Case 11's invariant is a property of the read *shape*, so the hazard is
//!     pinned rather than only commented.
//! 13. A soft delete through the repository stamps `is_deleted` **and `deleted_on`** on all
//!     three tables — the nullable timestamp cases 1–7 only ever saw as `NULL`.

mod common;

use std::collections::BTreeMap;

use chrono::Utc;
use sea_orm::{
    ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseExecutor,
    DatabaseTransaction, FromQueryResult, IntoActiveModel, RelationTrait, Statement, Value,
};
use sea_orm_migration::MigratorTrait;

use rust_backend::core::entities::{language, resource_key, resource_value};
use rust_backend::core::settings::session::SessionContext;
use rust_backend::infrastructure::persistence::{Q, Repository, RepositoryEntity};
use rust_backend::migrations::Migrator;

// === Fixture values ============================================================

/// The actor every row in this suite is created by. A `VARCHAR(64) NOT NULL` audit column, so
/// a bare id is what production will put there (technical-spec §1).
const AUTHOR: &str = "11";

/// A **different** actor for every update, which is the point: `updated_by` stamped as this
/// cannot be mistaken for a copy of `created_by`, and a `resource_key` edit that left no
/// trace of this actor anywhere is the assertion case 5 makes.
const EDITOR: &str = "22";

/// The Arabic endonym — a display name for a picker read by someone who does not yet have a
/// language they can read the list in (technical-spec §1).
///
/// It is also this suite's UTF-8 half. `languages.name` is `VARCHAR(64)`, whose limit is
/// characters and not bytes, and a non-Latin name is what proves the column round-trips text
/// rather than ASCII; it pairs with `is_rtl = true`, which is the only realistic reason that
/// column exists.
const ARABIC_ENDONYM: &str = "العربية";

/// A plausible resource key, in the shape client source writes: `SCREAMING_SNAKE_CASE`,
/// matched by exact equality and never lowercased (`resource_key`'s module doc).
const ORIGINAL_KEY: &str = "GENERAL_SAVE";

/// What a renamer would rename [`ORIGINAL_KEY`] to. Used by case 5, which performs the very
/// operation `resource_key`'s module doc argues must never happen — see that test's own note
/// for why doing it here is the argument for not doing it in production.
const RENAMED_KEY: &str = "COMMON_SAVE";

/// A **second**, unrelated identifier, and the survivor in every read case below.
///
/// It is what stops the soft-delete assertions from passing vacuously: a catalogue that came
/// back empty, or a list read that returned nothing at all because the filter was wrong, would
/// satisfy "the retired string is gone" just as well as the correct behaviour does. Every
/// exclusion below is therefore asserted against a non-empty result that still holds this key.
const OTHER_KEY: &str = "GENERAL_CANCEL";

/// [`ORIGINAL_KEY`]'s French text — the string cases 10 through 12 retire, one way or another.
const SAVE_FR: &str = "Enregistrer";

/// [`OTHER_KEY`]'s French text — the string that must survive every one of them.
const CANCEL_FR: &str = "Annuler";

/// Every column `m20260727_000006_create_resource_keys` creates, sorted, and **nothing else**
/// (technical-spec §1).
///
/// The absence of `updated_on` and `updated_by` from this list is the whole reason the list is
/// written out rather than derived: it is the table's defining feature, and case 4 is what
/// fails if a later migration adds either column.
const RESOURCE_KEY_COLUMNS: [&str; 6] = [
    "created_by",
    "created_on",
    "deleted_on",
    "is_deleted",
    "key",
    "resource_key_id",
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

/// A `languages` `ActiveModel` with only the caller-supplied columns set.
///
/// The primary key, both audit pairs and the soft-delete pair are left unset, so the database
/// assigns the key and applies its defaults and the **repository** stamps the audit — never
/// this helper (CLAUDE rule 6). `code` must already be lower case or
/// `ck_languages_code_lowercase` refuses the insert (technical-spec §1).
fn new_language(code: &str, name: &str, is_rtl: bool, is_default: bool) -> language::ActiveModel {
    language::ActiveModel {
        code: Set(code.to_owned()),
        name: Set(name.to_owned()),
        is_rtl: Set(is_rtl),
        is_default: Set(is_default),
        ..Default::default()
    }
}

/// A `resource_keys` `ActiveModel` with only `key` set. There are no `updated_*` columns to
/// leave unset — that absence is the table's defining feature (technical-spec §1).
fn new_resource_key(key: &str) -> resource_key::ActiveModel {
    resource_key::ActiveModel {
        key: Set(key.to_owned()),
        ..Default::default()
    }
}

/// A `resource_values` `ActiveModel` for one `(language_id, resource_key_id)` pair.
///
/// Both ids must name existing rows or the foreign keys refuse the insert, which is why every
/// caller goes through [`insert_parents`] first.
fn new_resource_value(
    language_id: i64,
    resource_key_id: i64,
    value: &str,
) -> resource_value::ActiveModel {
    resource_value::ActiveModel {
        language_id: Set(language_id),
        resource_key_id: Set(resource_key_id),
        value: Set(value.to_owned()),
        ..Default::default()
    }
}

/// Inserts the `languages` and `resource_keys` rows a `resource_values` row needs, returning
/// their assigned ids in that order.
///
/// Stamped from an **anonymous** session — the empty author, never a panic — because these
/// rows are arrangement rather than subject: their own audit stamping is what cases 1 and 3
/// assert, and using a session distinct from [`AUTHOR`] keeps the value row's `created_by`
/// unambiguous.
async fn insert_parents(txn: &DatabaseTransaction, code: &str, key: &str) -> (i64, i64) {
    let languages = make_repo::<language::Entity>(txn, common::anonymous_session());
    let language_id = languages
        .add(new_language(code, "Parent Language", false, false))
        .await
        .expect("the parent language inserts")
        .language_id;

    let keys = make_repo::<resource_key::Entity>(txn, common::anonymous_session());
    let resource_key_id = keys
        .add(new_resource_key(key))
        .await
        .expect("the parent resource key inserts")
        .resource_key_id;

    (language_id, resource_key_id)
}

/// The column names `table` actually has, according to the database, sorted.
///
/// Read from `information_schema` rather than from the entity, because the point is to learn
/// what the *migration* produced: an assertion derived from the entity could only ever agree
/// with itself. `table` is bound, never interpolated (security §6 [HARD]), and the result is
/// cast to `text` so it decodes as a `String` rather than as the
/// `information_schema.sql_identifier` domain. Sorting happens in Rust, so the expected list
/// is ordered by Rust's byte comparison and not by the database's collation.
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

// === Case 1: language — add round-trips every column, creation audit stamped =====

/// Every column of `m20260727_000005_create_languages` survives a write through the
/// repository and a read back, and the two the caller never touched were stamped by `add`.
///
/// `is_rtl` and `is_default` are both written as `true`, against a schema that defaults both
/// to `false`: a mapping that silently dropped either would read back as the default and a
/// test that wrote `false` could not tell the difference (technical-spec §1).
#[tokio::test]
async fn a_language_round_trips_through_the_repository_with_its_creation_audit_stamped() {
    let (_conn, txn) = migrated().await;
    let repo = make_repo::<language::Entity>(&txn, common::actor_session(AUTHOR));

    let created = repo
        .add(new_language("ar", ARABIC_ENDONYM, true, true))
        .await
        .expect("the insert succeeds against the real languages table");
    let now = Utc::now();

    let found = repo
        .get_single(
            Q::<language::Entity>::new()
                .filter(language::Column::LanguageId.eq(created.language_id)),
        )
        .await
        .expect("the read succeeds")
        .expect("the just-inserted language round-trips");

    // The database assigned the key; the repository stamped the creation audit from the
    // session actor. Neither came from `new_language` (CLAUDE rule 6).
    assert!(
        found.language_id > 0,
        "the database assigned a surrogate key"
    );
    assert_eq!(found.created_by, AUTHOR, "add stamped the session actor");
    // A wide tolerance rather than a strict ordering against `now`: the stored value is
    // truncated to TIMESTAMPTZ microseconds, so a nanosecond comparison is flaky (the note in
    // tests/user_repository.rs).
    assert!(
        (now - found.created_on).num_seconds().abs() < 60,
        "created_on was stamped at about now, not left at an epoch default"
    );

    // The caller's four columns, unchanged, including a non-Latin name through VARCHAR(64)
    // and two booleans written against a `DEFAULT false`.
    assert_eq!(found.code, "ar");
    assert_eq!(found.name, ARABIC_ENDONYM);
    assert!(found.is_rtl, "is_rtl was written true, not left at DEFAULT");
    assert!(
        found.is_default,
        "is_default was written true, not left at DEFAULT"
    );

    // The columns that exist but have not happened yet: no update, no deletion.
    assert!(found.updated_on.is_none(), "no update has happened yet");
    assert!(found.updated_by.is_none(), "no update has happened yet");
    assert!(!found.is_deleted, "a fresh row is live");
    assert!(
        found.deleted_on.is_none(),
        "a live row has no deletion time"
    );

    // The guard against this test going stale: comparing the whole model means a column
    // added to the entity later is compared whether or not anyone remembers to add an
    // assertion for it above.
    assert_eq!(
        found, created,
        "every column of the persisted row must match what the insert returned"
    );
}

// === Case 2: language — update stamps the update audit ==========================

/// `updated_on` / `updated_by` are stamped by `update` and by nothing else, from the session
/// that performed the update, and the creation audit is left exactly as inserted.
///
/// The edit runs through a **second** repository on the same transaction with a different
/// actor, so a `updated_by` that had merely copied `created_by` would fail here. `language`
/// declares `Updatable` because a display name and the default flag are genuinely editable in
/// place — its module doc has the argument, and case 5 is the opposite answer next door.
#[tokio::test]
async fn updating_a_language_stamps_the_update_audit_and_leaves_the_creation_audit_intact() {
    let (_conn, txn) = migrated().await;
    let author = make_repo::<language::Entity>(&txn, common::actor_session(AUTHOR));
    let created = author
        .add(new_language("de", "Deutch", false, false))
        .await
        .expect("the insert succeeds");

    // Correct the misspelled endonym and promote the row to default — a realistic edit, and
    // one that touches a `String` column and a `bool` column so both reach the UPDATE.
    let editor = make_repo::<language::Entity>(&txn, common::actor_session(EDITOR));
    let mut active = created.clone().into_active_model();
    active.name = Set("Deutsch".to_owned());
    active.is_default = Set(true);
    let updated = editor.update(active).await.expect("the update succeeds");
    let now = Utc::now();

    assert_eq!(updated.name, "Deutsch", "the edit took");
    assert!(updated.is_default, "the edit took");
    assert_eq!(
        updated.updated_by.as_deref(),
        Some(EDITOR),
        "updated_by names the session that performed the update, not the original author"
    );
    assert!(
        updated
            .updated_on
            .is_some_and(|stamped| (now - stamped).num_seconds().abs() < 60),
        "updated_on was stamped at about now"
    );
    assert_eq!(
        updated.created_by, created.created_by,
        "update must not touch created_by"
    );
    assert_eq!(
        updated.created_on, created.created_on,
        "update must not touch created_on"
    );

    let found = editor
        .get_single(
            Q::<language::Entity>::new()
                .filter(language::Column::LanguageId.eq(created.language_id)),
        )
        .await
        .expect("the read succeeds")
        .expect("the updated language is still present");

    // Every column, again: the stamped `updated_*` pair is written to the migration's
    // TIMESTAMPTZ and VARCHAR(64) and read back, which a row that had never been updated
    // could not prove — a nullable column only ever holding NULL decodes as `None` whatever
    // its type is.
    assert_eq!(
        found, updated,
        "every column of the persisted row must match what the update returned"
    );
}

// === Case 3: resource_key — add round-trips all six columns ======================

/// All six columns of `m20260727_000006_create_resource_keys` survive a write and a read
/// back, with `created_on` / `created_by` stamped by `add`.
///
/// `key` is asserted byte-for-byte in its original case: unlike `languages.code` it is
/// matched by exact equality against a literal in client source, so it carries no lowercase
/// check and a normalisation applied anywhere would be a bug rather than a tidy-up
/// (`resource_key`'s module doc).
#[tokio::test]
async fn a_resource_key_round_trips_through_the_repository_with_its_creation_audit_stamped() {
    let (_conn, txn) = migrated().await;
    let repo = make_repo::<resource_key::Entity>(&txn, common::actor_session(AUTHOR));

    let created = repo
        .add(new_resource_key(ORIGINAL_KEY))
        .await
        .expect("the insert succeeds against the real resource_keys table");
    let now = Utc::now();

    let found = repo
        .get_single(
            Q::<resource_key::Entity>::new()
                .filter(resource_key::Column::ResourceKeyId.eq(created.resource_key_id)),
        )
        .await
        .expect("the read succeeds")
        .expect("the just-inserted resource key round-trips");

    assert!(
        found.resource_key_id > 0,
        "the database assigned a surrogate key"
    );
    assert_eq!(
        found.key, ORIGINAL_KEY,
        "the identifier is stored exactly as written, in its original case"
    );
    assert_eq!(found.created_by, AUTHOR, "add stamped the session actor");
    assert!(
        (now - found.created_on).num_seconds().abs() < 60,
        "created_on was stamped at about now, not left at an epoch default"
    );
    assert!(!found.is_deleted, "a fresh row is live");
    assert!(
        found.deleted_on.is_none(),
        "a live row has no deletion time"
    );

    assert_eq!(
        found, created,
        "every column of the persisted row must match what the insert returned"
    );
}

// === Case 4: resource_key — there are no update columns to stamp =================

/// **There are no update columns to stamp**, stated against both places it could stop being
/// true: the schema and the entity's declaration (technical-spec §1, §2).
///
/// This is the static half of the box's requirement, and each assertion catches a different
/// future writer:
///
/// - The **table** having exactly six columns is what fails if a later migration adds
///   `updated_on` / `updated_by`. Nothing else would notice: the entity would not declare
///   them, so every read-back in this file would keep passing while the columns sat there
///   unstamped and always null.
/// - [`RepositoryEntity::updation_columns`] returning `None` is what fails if someone adds an
///   `updated:` clause to the `impl_repository_entity!` invocation. That hook is exactly what
///   `Repository::update` consults before stamping, so `None` is not a proxy for the
///   behaviour — it *is* the switch.
///
/// The reason it must stay true is not economy. The key **is** the identity client code
/// references, so a rename is a delete plus a create; an `UPDATE` that rewrote `key` in place
/// would leave the database consistent and every caller in the SPA broken, with the audit
/// columns faithfully recording who did it. Declining the columns and the marker is how that
/// argument is made structural instead of remembered (`resource_key`'s module doc).
#[tokio::test]
async fn the_resource_keys_table_has_no_update_columns_and_the_entity_declares_none() {
    let (_conn, txn) = migrated().await;

    let columns = column_names(&txn, "resource_keys").await;

    assert_eq!(
        columns, RESOURCE_KEY_COLUMNS,
        "the resource_keys table must carry exactly these six columns; an added updated_on / \
         updated_by would be an editable identifier, which is a delete plus a create instead"
    );
    assert!(
        <resource_key::Entity as RepositoryEntity>::updation_columns().is_none(),
        "resource_key must not declare update audit columns: Repository::update reads this \
         hook to decide whether to stamp, so a Some(..) here would mean the entity claims two \
         columns the table does not have"
    );
}

// === Case 5: resource_key — an update therefore records nothing =================

/// An `update` through the repository changes the column the caller set and **no other
/// column**, because there is no update audit to stamp — the behavioural half of case 4.
///
/// A note on what this test does, because read quickly it looks like an endorsement: it
/// performs the rename `resource_key`'s module doc argues must never happen, deliberately,
/// and the assertion is that the repository **cannot record it**. The edit runs as
/// [`EDITOR`], and afterwards no column anywhere in the row names that actor or that moment.
/// A future admin UI offering an "edit key" field is editing something the audit trail is
/// structurally unable to describe — which is the signal that the operation should be a
/// retire plus a create, not a gap to close by adding the columns.
#[tokio::test]
async fn an_update_to_a_resource_key_stamps_nothing_and_leaves_every_other_column_as_written() {
    let (_conn, txn) = migrated().await;
    let author = make_repo::<resource_key::Entity>(&txn, common::actor_session(AUTHOR));
    let created = author
        .add(new_resource_key(ORIGINAL_KEY))
        .await
        .expect("the insert succeeds");

    let editor = make_repo::<resource_key::Entity>(&txn, common::actor_session(EDITOR));
    let mut active = created.clone().into_active_model();
    active.key = Set(RENAMED_KEY.to_owned());
    let updated = editor.update(active).await.expect("the update succeeds");

    // The functional update is the whole assertion: `key` differs from the inserted row and
    // *nothing else* does — `created_by` still names AUTHOR rather than EDITOR, and there is
    // no third column that could have recorded the edit.
    assert_eq!(
        updated,
        resource_key::Model {
            key: RENAMED_KEY.to_owned(),
            ..created.clone()
        },
        "an update to a non-Updatable entity must change only what the caller set and leave \
         no audit trail at all"
    );

    let found = editor
        .get_single(
            Q::<resource_key::Entity>::new()
                .filter(resource_key::Column::ResourceKeyId.eq(created.resource_key_id)),
        )
        .await
        .expect("the read succeeds")
        .expect("the updated resource key is still present");

    assert_eq!(
        found, updated,
        "every column of the persisted row must match what the update returned"
    );
}

// === Case 6: resource_value — add round-trips every column, both FKs included ====

/// Every column of `m20260727_000007_create_resource_values` survives a write and a read
/// back, including the two foreign keys that address the row.
///
/// The parents are inserted first because both keys are `NOT NULL` with `ON DELETE RESTRICT`:
/// a translation with no language or no key cannot exist, which is what makes
/// `(language_id, resource_key_id)` the addressing identity of a row whose primary key is a
/// surrogate (technical-spec §1).
#[tokio::test]
async fn a_resource_value_round_trips_through_the_repository_with_both_foreign_keys() {
    let (_conn, txn) = migrated().await;
    let (language_id, resource_key_id) = insert_parents(&txn, "fr", ORIGINAL_KEY).await;
    let repo = make_repo::<resource_value::Entity>(&txn, common::actor_session(AUTHOR));

    // Accents and an apostrophe, through an unbounded TEXT column: `value` is deliberately
    // not a bounded varchar because a UI string may be a word, a sentence or a paragraph of
    // legal copy (technical-spec §1), and the quote is bound rather than interpolated.
    let text = "Enregistrer l'élément";
    let created = repo
        .add(new_resource_value(language_id, resource_key_id, text))
        .await
        .expect("the insert succeeds against the real resource_values table");
    let now = Utc::now();

    let found = repo
        .get_single(
            Q::<resource_value::Entity>::new()
                .filter(resource_value::Column::ResourceValueId.eq(created.resource_value_id)),
        )
        .await
        .expect("the read succeeds")
        .expect("the just-inserted resource value round-trips");

    assert!(
        found.resource_value_id > 0,
        "the database assigned a surrogate key"
    );
    assert_eq!(
        found.language_id, language_id,
        "the language foreign key round-trips"
    );
    assert_eq!(
        found.resource_key_id, resource_key_id,
        "the resource key foreign key round-trips"
    );
    assert_eq!(found.value, text, "the translated string round-trips");
    assert_eq!(found.created_by, AUTHOR, "add stamped the session actor");
    assert!(
        (now - found.created_on).num_seconds().abs() < 60,
        "created_on was stamped at about now, not left at an epoch default"
    );
    assert!(found.updated_on.is_none(), "no edit has happened yet");
    assert!(found.updated_by.is_none(), "no edit has happened yet");
    assert!(!found.is_deleted, "a fresh row is live");
    assert!(
        found.deleted_on.is_none(),
        "a live row has no deletion time"
    );

    assert_eq!(
        found, created,
        "every column of the persisted row must match what the insert returned"
    );
}

// === Case 7: resource_value — update stamps the update audit =====================

/// `resource_value` declares `Updatable` where its sibling `resource_key` declines it, so the
/// stamp is asserted here rather than assumed from case 2.
///
/// Two things only an update can prove, and they are the reason this is not redundant with
/// case 6: that the entity's `updated_on` / `updated_by` agree with the migration's
/// `TIMESTAMPTZ` and `VARCHAR(64)` — a nullable column that only ever holds NULL decodes as
/// `None` whatever its declared type is — and that the marker is really declared, since
/// without it `update` would emit the changed column and record nothing about who changed it.
/// A translated string is editable in place because nothing outside the row references it
/// (`resource_value`'s module doc).
#[tokio::test]
async fn updating_a_resource_value_stamps_the_update_audit_and_leaves_the_creation_audit_intact() {
    let (_conn, txn) = migrated().await;
    let (language_id, resource_key_id) = insert_parents(&txn, "fr", ORIGINAL_KEY).await;
    let author = make_repo::<resource_value::Entity>(&txn, common::actor_session(AUTHOR));
    let created = author
        .add(new_resource_value(
            language_id,
            resource_key_id,
            "Enregistrer",
        ))
        .await
        .expect("the insert succeeds");

    let editor = make_repo::<resource_value::Entity>(&txn, common::actor_session(EDITOR));
    let mut active = created.clone().into_active_model();
    active.value = Set("Sauvegarder".to_owned());
    let updated = editor.update(active).await.expect("the update succeeds");
    let now = Utc::now();

    assert_eq!(updated.value, "Sauvegarder", "the edit took");
    assert_eq!(
        updated.updated_by.as_deref(),
        Some(EDITOR),
        "updated_by names the session that performed the edit, not the original author"
    );
    assert!(
        updated
            .updated_on
            .is_some_and(|stamped| (now - stamped).num_seconds().abs() < 60),
        "updated_on was stamped at about now"
    );
    assert_eq!(
        updated.created_by, created.created_by,
        "update must not touch created_by"
    );
    assert_eq!(
        updated.created_on, created.created_on,
        "update must not touch created_on"
    );
    assert_eq!(
        updated.language_id, language_id,
        "an edit to the text must not move the row to another language"
    );
    assert_eq!(
        updated.resource_key_id, resource_key_id,
        "an edit to the text must not move the row to another key"
    );

    let found = editor
        .get_single(
            Q::<resource_value::Entity>::new()
                .filter(resource_value::Column::ResourceValueId.eq(created.resource_value_id)),
        )
        .await
        .expect("the read succeeds")
        .expect("the updated resource value is still present");

    assert_eq!(
        found, updated,
        "every column of the persisted row must match what the update returned"
    );
}

// === §4's reads, imitated at the repository tier ================================
//
// The localization service does not exist yet — it lands in the Service section — so cases 8
// through 13 issue the reads technical-spec §4 specifies, with the projections it specifies,
// straight through `Repository`. That is deliberate rather than a stopgap: the exclusions the
// endpoint depends on are properties of `Repository::filtered_select`, and asserting them here
// says they hold for *any* caller, including the one written next week. When the service
// arrives, its own tier tests (tasks.md's Tests section) cover the cache and the fold; these
// stay as the statement that the rows never reached it.

/// The four columns `GET /api/languages` puts on the wire (technical-spec §9), as §4's list
/// read projects them through `get_list_as`.
///
/// A test-local imitation of the DTO the HTTP section will add, and it stays local on purpose:
/// nothing here should start depending on a wire type that does not exist yet, and the column
/// names are what this projection is asserting. `language_id` is absent because the response
/// does not carry it.
#[derive(Debug, FromQueryResult, PartialEq)]
struct LanguageSummaryRow {
    code: String,
    name: String,
    is_rtl: bool,
    is_default: bool,
}

/// §4 read 2's projection: every live key's id and identifier.
#[derive(Debug, FromQueryResult, PartialEq)]
struct KeyRow {
    resource_key_id: i64,
    key: String,
}

/// §4 read 3's projection: one language's live translations, addressed by the key they belong
/// to. No `language_id` — the read filters by it, so every row carries the same one.
#[derive(Debug, FromQueryResult, PartialEq)]
struct ValueRow {
    resource_key_id: i64,
    value: String,
}

/// One language, two keys, and one live translation for each.
///
/// The smallest arrangement in which "the retired thing is gone" and "the live thing is still
/// here" are two different assertions (see [`OTHER_KEY`]). Everything is inserted as
/// [`AUTHOR`], so a later [`EDITOR`]-stamped soft delete is distinguishable from the insert.
struct SmallCatalogue {
    /// The `fr` row every value below hangs off. The whole model rather than the id, because
    /// case 13 retires it and needs an `ActiveModel` to do that with.
    language: language::Model,
    /// [`ORIGINAL_KEY`]'s row — the key cases 11 and 12 retire.
    save_key: resource_key::Model,
    /// [`SAVE_FR`]'s row, pointing at [`Self::save_key`] — the value case 10 retires, and the
    /// row case 11 asserts is *still live* after its key is retired.
    save_value: resource_value::Model,
    /// [`OTHER_KEY`]'s row. Nothing retires it; it is the survivor every assertion checks for.
    cancel_key: resource_key::Model,
}

/// Inserts a [`SmallCatalogue`] on `txn` — five rows through three repositories.
///
/// Order matters: both of `resource_values`' foreign keys are `NOT NULL`, so the language and
/// the keys exist before any translation does (the reasoning in [`insert_parents`], which cases
/// 6 and 7 use because they need only the ids).
async fn small_catalogue(txn: &DatabaseTransaction) -> SmallCatalogue {
    let languages = make_repo::<language::Entity>(txn, common::actor_session(AUTHOR));
    let language = languages
        .add(new_language("fr", "Français", false, false))
        .await
        .expect("the language inserts");

    let keys = make_repo::<resource_key::Entity>(txn, common::actor_session(AUTHOR));
    let save_key = keys
        .add(new_resource_key(ORIGINAL_KEY))
        .await
        .expect("the save key inserts");
    let cancel_key = keys
        .add(new_resource_key(OTHER_KEY))
        .await
        .expect("the cancel key inserts");

    let values = make_repo::<resource_value::Entity>(txn, common::actor_session(AUTHOR));
    let save_value = values
        .add(new_resource_value(
            language.language_id,
            save_key.resource_key_id,
            SAVE_FR,
        ))
        .await
        .expect("the save translation inserts");
    values
        .add(new_resource_value(
            language.language_id,
            cancel_key.resource_key_id,
            CANCEL_FR,
        ))
        .await
        .expect("the cancel translation inserts");

    SmallCatalogue {
        language,
        save_key,
        save_value,
        cancel_key,
    }
}

/// §4 read 1, imitated: the live language whose `code` is `code`, or `None`.
///
/// One filter on one column and **nothing about `is_deleted`** — the retired row is excluded by
/// `Repository::filtered_select`, which is the entire assertion of case 9. Written as a helper
/// so the same statement runs before and after the soft delete and the two `Option`s are
/// comparable by construction.
async fn lookup_by_code(
    repo: &Repository<language::Entity, DatabaseExecutor<'_>>,
    code: &str,
) -> Option<language::Model> {
    repo.get_single(Q::<language::Entity>::new().filter(language::Column::Code.eq(code)))
        .await
        .expect("the code lookup succeeds")
}

/// §4's in-memory join: the flat `key → text` map `GET /api/resources/{lang}` returns.
///
/// The fold, exactly as §4 states it — **values whose key is absent from the key read are
/// dropped** — and that single `filter_map` is the whole mechanism case 11 exists to pin. A
/// [`BTreeMap`] because the response is one (technical-spec §9), so a test comparing maps is
/// comparing what the endpoint would serialize.
fn join_in_memory(keys: Vec<KeyRow>, values: Vec<ValueRow>) -> BTreeMap<String, String> {
    let identifiers: BTreeMap<i64, String> = keys
        .into_iter()
        .map(|row| (row.resource_key_id, row.key))
        .collect();

    values
        .into_iter()
        .filter_map(|row| {
            identifiers
                .get(&row.resource_key_id)
                .map(|key| (key.clone(), row.value))
        })
        .collect()
}

// === Case 8: a soft-deleted language leaves the list read ========================

/// A retired locale is absent from `GET /api/languages`, and the read that proves it names no
/// column but `code` (technical-spec §4, D16).
///
/// Three languages, with the retired one in the **middle** of the `code` ordering: a two-row
/// arrangement could pass with an off-by-one or a `LIMIT`, and the ordered comparison here
/// cannot. The order itself is §4's — `order_asc(Column::Code)`, a typed column and no client
/// string anywhere near `ORDER BY` (`language`'s module doc, CLAUDE rule 8).
#[tokio::test]
async fn a_soft_deleted_language_is_absent_from_the_list_read() {
    let (_conn, txn) = migrated().await;
    let repo = make_repo::<language::Entity>(&txn, common::actor_session(AUTHOR));
    repo.add(new_language("ar", ARABIC_ENDONYM, true, true))
        .await
        .expect("the first language inserts");
    let retired = repo
        .add(new_language("de", "Deutsch", false, false))
        .await
        .expect("the language to be retired inserts");
    repo.add(new_language("en", "English", false, false))
        .await
        .expect("the third language inserts");
    let affected = repo
        .delete(retired.into_active_model(), false)
        .await
        .expect("the soft delete succeeds");
    assert!(
        affected,
        "the soft delete must affect the row, or every assertion below is vacuous"
    );

    let listed = repo
        .get_list_as::<LanguageSummaryRow>(
            Q::<language::Entity>::new().order_asc(language::Column::Code),
        )
        .await
        .expect("the list read succeeds");

    assert_eq!(
        listed,
        vec![
            LanguageSummaryRow {
                code: "ar".to_owned(),
                name: ARABIC_ENDONYM.to_owned(),
                is_rtl: true,
                is_default: true,
            },
            LanguageSummaryRow {
                code: "en".to_owned(),
                name: "English".to_owned(),
                is_rtl: false,
                is_default: false,
            },
        ],
        "the retired locale must be missing from the list while both live ones remain, in code \
         order — and the read that drops it says nothing about is_deleted (D16)"
    );
}

// === Case 9: a soft-deleted language is not found by the code lookup =============

/// A retired locale is not found by `code`, and the lookup returns the **same** `None` a code
/// that never existed does.
///
/// That equality is the point, not a flourish: it is what makes
/// `GET /api/resources/{lang}` answer 404 identically for a retired locale and a typo, because
/// the two are the same query result rather than two branches someone kept in step
/// (technical-spec §4, §10). The live lookup runs first so the `None` afterwards cannot be
/// produced by a filter that never matched anything.
#[tokio::test]
async fn a_soft_deleted_language_is_not_found_by_the_code_lookup() {
    let (_conn, txn) = migrated().await;
    let repo = make_repo::<language::Entity>(&txn, common::actor_session(AUTHOR));
    let created = repo
        .add(new_language("de", "Deutsch", false, false))
        .await
        .expect("the insert succeeds");
    assert!(
        lookup_by_code(&repo, "de").await.is_some(),
        "the live locale must be found by its code first, or the None below proves nothing"
    );

    let affected = repo
        .delete(created.into_active_model(), false)
        .await
        .expect("the soft delete succeeds");
    assert!(affected, "the soft delete affected the row");

    let retired = lookup_by_code(&repo, "de").await;
    let never_existed = lookup_by_code(&repo, "zz").await;

    assert_eq!(
        (retired, never_existed),
        (None, None),
        "a retired locale and a locale that never existed must be the same query result, so \
         the endpoint has one 404 rather than two branches to keep in step"
    );
}

// === Case 10: a soft-deleted value leaves the per-language read ==================

/// A retired translation is absent from §4 read 3 — every live value for one language.
///
/// The read is filtered by `language_id` and asks for **no order at all**, exactly as §4
/// specifies, because the result folds into a `BTreeMap` whose own ordering is what makes two
/// responses byte-identical (`resource_value`'s module doc, technical-spec §9). The surviving
/// row is compared in full, so a read that returned the wrong row would fail here rather than
/// merely counting to one.
#[tokio::test]
async fn a_soft_deleted_value_is_absent_from_the_per_language_read() {
    let (_conn, txn) = migrated().await;
    let catalogue = small_catalogue(&txn).await;
    let values = make_repo::<resource_value::Entity>(&txn, common::actor_session(EDITOR));
    let affected = values
        .delete(catalogue.save_value.into_active_model(), false)
        .await
        .expect("the soft delete succeeds");
    assert!(affected, "the soft delete affected the row");

    let read = values
        .get_list_as::<ValueRow>(
            Q::<resource_value::Entity>::new()
                .filter(resource_value::Column::LanguageId.eq(catalogue.language.language_id)),
        )
        .await
        .expect("the per-language read succeeds");

    assert_eq!(
        read,
        vec![ValueRow {
            resource_key_id: catalogue.cancel_key.resource_key_id,
            value: CANCEL_FR.to_owned(),
        }],
        "the retired translation must be missing from the language's values while the live one \
         remains — excluded by the repository, since this read names only language_id (D16)"
    );
}

// === Case 11: a soft-deleted key removes its strings, live value row and all =====

/// **A retired key removes its strings from every catalogue even though its value row is
/// untouched and still live.** The invariant technical-spec §15 names as fragile, asserted from
/// both ends.
///
/// Why it is fragile, stated precisely, because the failure mode is a string that keeps being
/// served rather than an error anyone sees:
///
/// - Nothing has happened to the `resource_values` row. It is live, its `is_deleted` is
///   `false`, and a **default** read — no `.include_deleted()`, and that is the point of not
///   needing one here — still returns it. D16 did not touch it, and could not: the delete was
///   applied to a different table.
/// - It disappears from the catalogue only because §4 reads keys and values **separately** and
///   joins them in memory. `Repository::filtered_select` applies the soft-delete predicate to
///   `E` and not to the tables `E` is joined to, so the retired key is simply missing from read
///   2 and [`join_in_memory`]'s `filter_map` finds no partner for its text.
/// - Collapsing the three reads into one join would therefore **silently start serving retired
///   text**, and closing that gap inside a join would take a hand-written `is_deleted`
///   condition on the joined table, which CLAUDE rule 5 forbids (`resource_value`'s module
///   doc). Case 12 is that counterfactual, run.
///
/// So the invariant is not a property of any statement in the service — it is a property of the
/// read *shape*, which is exactly the kind of thing a later optimisation removes without
/// noticing. This test is what turns that into a failing suite instead of a review comment.
#[tokio::test]
async fn a_soft_deleted_key_removes_its_strings_even_though_its_value_row_is_still_live() {
    let (_conn, txn) = migrated().await;
    let catalogue = small_catalogue(&txn).await;
    let keys = make_repo::<resource_key::Entity>(&txn, common::actor_session(EDITOR));
    // The **key** is retired. Nothing is done to the value row that points at it.
    let affected = keys
        .delete(catalogue.save_key.into_active_model(), false)
        .await
        .expect("the soft delete of the key succeeds");
    assert!(affected, "the soft delete affected the key row");

    // §4 reads 2 and 3, then the fold: every live key, every live value for the language, joined
    // on resource_key_id.
    let values = make_repo::<resource_value::Entity>(&txn, common::actor_session(EDITOR));
    let live_keys = keys
        .get_list_as::<KeyRow>(Q::<resource_key::Entity>::new())
        .await
        .expect("the key read succeeds");
    let live_values = values
        .get_list_as::<ValueRow>(
            Q::<resource_value::Entity>::new()
                .filter(resource_value::Column::LanguageId.eq(catalogue.language.language_id)),
        )
        .await
        .expect("the per-language value read succeeds");
    let built = join_in_memory(live_keys, live_values);

    // Half one: the value row is still there and still live, read straight back through a
    // default read. No `.include_deleted()`, because none is needed — asserting that is what
    // makes half two a statement about the read shape rather than about this row.
    let orphaned = values
        .get_single(Q::<resource_value::Entity>::new().filter(
            resource_value::Column::ResourceValueId.eq(catalogue.save_value.resource_value_id),
        ))
        .await
        .expect("the read succeeds")
        .expect("the value row is returned by a default read: nothing ever deleted it");
    assert!(
        !orphaned.is_deleted,
        "retiring the key must not have touched the value row's soft-delete flag"
    );
    assert!(
        orphaned.deleted_on.is_none(),
        "retiring the key must not have stamped a deletion time on the value row"
    );
    assert_eq!(
        orphaned.value, SAVE_FR,
        "the text is still stored, verbatim — it is unreachable, not gone"
    );

    // Half two: and it is nowhere in the catalogue the endpoint would return.
    assert_eq!(
        built,
        BTreeMap::from([(OTHER_KEY.to_owned(), CANCEL_FR.to_owned())]),
        "a retired key's string must be absent from the catalogue while the live key's string \
         remains, and the only mechanism dropping it is the in-memory join (technical-spec §15)"
    );
    assert!(
        !built.values().any(|text| text == SAVE_FR),
        "the retired key's text must not reach the response under any identifier"
    );
}

// === Case 12: the joined read that would replace §4's three, run =================

/// The **single joined statement** an optimiser would replace §4's three reads with still
/// returns the retired key's string. Case 11's mitigation, shown to be load-bearing.
///
/// This asserts current, intended repository behaviour, not a defect: `filtered_select` applies
/// D16's predicate to `E` alone, and the inner join it adds for
/// [`QueryOptions::join`](rust_backend::infrastructure::persistence::QueryOptions::join) carries no predicate of its own,
/// so a soft-deleted `resource_keys` row is invisible through the join. The statement below is
/// one `SELECT`, it is the shape that saves two round trips, and it serves text that has been
/// retired.
///
/// **If this test ever fails**, read it before changing it. Either the repository has started
/// filtering joined tables — a real improvement, in which case this case and the note in
/// `resource_value`'s module doc both need rewriting — or a join has crept into the catalogue
/// read, in which case case 11 is the failure that matters and this one is the explanation.
#[tokio::test]
async fn a_single_joined_read_still_returns_a_retired_keys_string() {
    let (_conn, txn) = migrated().await;
    let catalogue = small_catalogue(&txn).await;
    let keys = make_repo::<resource_key::Entity>(&txn, common::actor_session(EDITOR));
    let affected = keys
        .delete(catalogue.save_key.into_active_model(), false)
        .await
        .expect("the soft delete of the key succeeds");
    assert!(affected, "the soft delete affected the key row");

    let values = make_repo::<resource_value::Entity>(&txn, common::actor_session(EDITOR));
    let joined = values
        .get_list_as::<ValueRow>(
            Q::<resource_value::Entity>::new()
                .join(resource_value::Relation::ResourceKey.def())
                .filter(resource_value::Column::LanguageId.eq(catalogue.language.language_id)),
        )
        .await
        .expect("the joined read succeeds");

    assert_eq!(
        joined.len(),
        2,
        "one joined statement returns both translations, the retired key's included: the \
         soft-delete predicate reaches resource_values and not the table it is joined to"
    );
    assert!(
        joined.iter().any(|row| row.value == SAVE_FR),
        "this is the hazard technical-spec §15 names — the retired key's text is still in the \
         result set, so the three-read shape in case 11 is what excludes it, not the database"
    );
}

// === Case 13: a soft delete stamps is_deleted and deleted_on, on all three =======

/// `Repository::delete` stamps `is_deleted` **and `deleted_on`** on each of the three tables,
/// and the caller sets neither (CLAUDE rule 6).
///
/// This closes a gap cases 1–7 left: `deleted_on` was `NULL` in every one of them, and a
/// nullable `TIMESTAMPTZ` that only ever holds `NULL` decodes as `None` whatever its declared
/// type is — so those seven round-trips proved nothing about this column on any of the three
/// tables. Here it holds a value, on all three, which is the assertion that its mapping agrees
/// with the migration (D14, the reason this file exists).
///
/// The three reads use `.include_deleted()`, and this is the file's only use of it: the default
/// read excludes precisely the rows whose deletion columns are under inspection, so the
/// greppable opt-in is the only way to see them (D16). Every exclusion asserted in cases 8
/// through 11 is a *default* read, deliberately.
///
/// The deletes run as [`EDITOR`] where the inserts were [`AUTHOR`], which exposes the contrast
/// cases 4 and 5 set up: a soft delete routes through `update`, so `language` and
/// `resource_value` also record **who** retired the row, while `resource_key` — which declares
/// no update columns — records only *when*. Retiring a key is auditable to the minute and
/// anonymous, and that is the shape of the table rather than an oversight.
#[tokio::test]
async fn a_soft_delete_stamps_is_deleted_and_deleted_on_on_all_three_tables() {
    let (_conn, txn) = migrated().await;
    let catalogue = small_catalogue(&txn).await;
    let languages = make_repo::<language::Entity>(&txn, common::actor_session(EDITOR));
    let keys = make_repo::<resource_key::Entity>(&txn, common::actor_session(EDITOR));
    let values = make_repo::<resource_value::Entity>(&txn, common::actor_session(EDITOR));

    // All three retired, in a transaction where a live value still points at the language and
    // the key: `ON DELETE RESTRICT` guards hard deletes, and a soft delete is an `UPDATE`, so
    // none of the three refuses.
    for affected in [
        languages
            .delete(catalogue.language.clone().into_active_model(), false)
            .await
            .expect("the language soft delete succeeds"),
        keys.delete(catalogue.save_key.clone().into_active_model(), false)
            .await
            .expect("the key soft delete succeeds"),
        values
            .delete(catalogue.save_value.clone().into_active_model(), false)
            .await
            .expect("the value soft delete succeeds"),
    ] {
        assert!(affected, "each soft delete affected its row");
    }
    let now = Utc::now();

    let language = languages
        .get_single(
            Q::<language::Entity>::new()
                .include_deleted()
                .filter(language::Column::LanguageId.eq(catalogue.language.language_id)),
        )
        .await
        .expect("the read succeeds")
        .expect("the retired language is visible under include_deleted");
    let key = keys
        .get_single(
            Q::<resource_key::Entity>::new()
                .include_deleted()
                .filter(resource_key::Column::ResourceKeyId.eq(catalogue.save_key.resource_key_id)),
        )
        .await
        .expect("the read succeeds")
        .expect("the retired key is visible under include_deleted");
    let value = values
        .get_single(Q::<resource_value::Entity>::new().include_deleted().filter(
            resource_value::Column::ResourceValueId.eq(catalogue.save_value.resource_value_id),
        ))
        .await
        .expect("the read succeeds")
        .expect("the retired value is visible under include_deleted");

    // The flag and the timestamp, on all three tables. The tolerance is wide for the reason
    // case 1 gives: the stored value is truncated to TIMESTAMPTZ microseconds.
    for (table, is_deleted, deleted_on) in [
        ("languages", language.is_deleted, language.deleted_on),
        ("resource_keys", key.is_deleted, key.deleted_on),
        ("resource_values", value.is_deleted, value.deleted_on),
    ] {
        assert!(is_deleted, "{table}: the row is marked deleted");
        assert!(
            deleted_on.is_some_and(|stamped| (now - stamped).num_seconds().abs() < 60),
            "{table}: deleted_on was stamped at about now — the nullable TIMESTAMPTZ cases 1 \
             through 7 only ever read back as NULL"
        );
    }

    // Who retired it, where there is a column to say so — and where there is not.
    assert_eq!(
        language.updated_by.as_deref(),
        Some(EDITOR),
        "a soft delete routes through update, so an Updatable entity also records the actor"
    );
    assert_eq!(
        value.updated_by.as_deref(),
        Some(EDITOR),
        "a soft delete routes through update, so an Updatable entity also records the actor"
    );
    // The whole row, functional-update style, so a column that changed without anyone meaning
    // it to fails here. `deleted_on` is the one field carried over from the row itself: its
    // exact microsecond is not knowable in the test, and the loop above already pinned it to
    // `Some(..)` at about now, so comparing it to itself here is the only field that asserts
    // nothing — deliberately, and only because something else asserts it.
    assert_eq!(
        key,
        resource_key::Model {
            is_deleted: true,
            deleted_on: key.deleted_on,
            ..catalogue.save_key
        },
        "retiring a key changes the soft-delete pair and nothing else: created_by still names \
         AUTHOR, `key` is unrewritten, and there is no column that could name EDITOR (case 4)"
    );
}
