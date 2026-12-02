//! The real-Postgres tier of the required repository tests (tasks.md §8).
//!
//! Every test opens a doomed transaction, lays the fixture schema inside it, and runs the
//! **real** [`Repository`] over a [`DatabaseExecutor`] borrowing that transaction — the
//! same method bodies production runs over a pooled connection, exercised against a
//! rolled-back transaction (D14, testing.md "Database tests"). Nothing here commits; the
//! transaction drops at the end of each test and Postgres discards its work, fixture
//! tables and all.
//!
//! Scope: §8 boxes 1, 2, 3, 4, 5, 6, 7, 10, 11. The generated-SQL assertions (box 9,
//! `MockDatabase`), the sort-key-in-statement guarantee (box 8), and the `UnitOfWork`
//! lifecycle (box 12) are a separate task and deliberately not here.

mod common;

use chrono::Utc;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, DatabaseExecutor,
    DatabaseTransaction, FromQueryResult, IntoActiveModel,
};

use common::{fixture_plain, fixture_widget};
use fixture_plain::Entity as Plain;
use fixture_widget::{Column, Entity as Widget, Model as WidgetModel};
use rust_backend::core::settings::error::AppError;
use rust_backend::core::settings::session::SessionContext;
use rust_backend::infrastructure::persistence::{Q, Repository, RepositoryEntity, SortDirection};

// === Harness helpers ===========================================================

/// Connects, opens a doomed transaction, and lays down the fixture schema inside it.
///
/// The connection is returned alongside the transaction so the caller keeps it alive for
/// the transaction's whole life; every test binds it to `_conn` and lets both drop, which
/// rolls the transaction back (no teardown, no commit).
async fn fixtures() -> (DatabaseConnection, DatabaseTransaction) {
    let conn = common::test_connection().await;
    let txn = common::begin(&conn).await;
    common::create_fixture_tables(&txn).await;
    (conn, txn)
}

/// A repository for `E` bound to `txn`, stamping writes as `session`. The connection kind
/// is [`DatabaseExecutor`], exactly as `UnitOfWork::repository` hands out in production, so
/// the body under test is the transactional one.
fn make_repo<'t, E: RepositoryEntity>(
    txn: &'t DatabaseTransaction,
    session: SessionContext,
) -> Repository<E, DatabaseExecutor<'t>> {
    Repository::new(DatabaseExecutor::from(txn), session)
}

/// A `fixture_widget` `ActiveModel` for a repository write: only the caller's columns are
/// set, so `add`/`bulk_insert` are what stamp `created_on` / `created_by` (never set here).
fn widget(name: &str, position: i32) -> fixture_widget::ActiveModel {
    fixture_widget::ActiveModel {
        name: Set(name.to_owned()),
        position: Set(position),
        ..Default::default()
    }
}

/// A `fixture_plain` `ActiveModel` for a repository write.
fn plain(name: &str) -> fixture_plain::ActiveModel {
    fixture_plain::ActiveModel {
        name: Set(name.to_owned()),
        ..Default::default()
    }
}

/// Directly inserts a **visible** `fixture_widget` row, bypassing the repository so the
/// D16 seed does not depend on `add`'s or `delete`'s behaviour.
async fn seed_visible(txn: &DatabaseTransaction, name: &str, position: i32) -> WidgetModel {
    fixture_widget::ActiveModel {
        name: Set(name.to_owned()),
        position: Set(position),
        is_deleted: Set(false),
        created_on: Set(Utc::now()),
        created_by: Set(String::new()),
        ..Default::default()
    }
    .insert(txn)
    .await
    .expect("seed a visible fixture_widget row")
}

/// Directly inserts a **soft-deleted** `fixture_widget` row, bypassing the repository so
/// the D16 seed does not depend on `delete`'s behaviour.
async fn seed_deleted(txn: &DatabaseTransaction, name: &str, position: i32) -> WidgetModel {
    fixture_widget::ActiveModel {
        name: Set(name.to_owned()),
        position: Set(position),
        is_deleted: Set(true),
        deleted_on: Set(Some(Utc::now())),
        created_on: Set(Utc::now()),
        created_by: Set(String::new()),
        ..Default::default()
    }
    .insert(txn)
    .await
    .expect("seed a soft-deleted fixture_widget row")
}

// === Box 1: the five reads exclude soft-deleted rows by default (D16) ==========

#[tokio::test]
async fn get_single_excludes_soft_deleted_rows_by_default() {
    let (_conn, txn) = fixtures().await;
    let visible = seed_visible(&txn, "keep", 1).await;
    seed_deleted(&txn, "gone", 2).await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let found = repo
        .get_single(Q::<Widget>::new())
        .await
        .expect("the read succeeds");

    assert_eq!(found.expect("the visible row is returned").id, visible.id);
}

#[tokio::test]
async fn get_list_excludes_soft_deleted_rows_by_default() {
    let (_conn, txn) = fixtures().await;
    let visible = seed_visible(&txn, "keep", 1).await;
    seed_deleted(&txn, "gone", 2).await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let list = repo
        .get_list(Q::<Widget>::new())
        .await
        .expect("the read succeeds");

    let ids: Vec<i32> = list.iter().map(|w| w.id).collect();
    assert_eq!(ids, vec![visible.id]);
}

#[tokio::test]
async fn get_data_table_excludes_soft_deleted_rows_by_default() {
    let (_conn, txn) = fixtures().await;
    seed_visible(&txn, "keep", 1).await;
    seed_deleted(&txn, "gone", 2).await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let table = repo
        .get_data_table::<WidgetModel>(Q::<Widget>::new())
        .await
        .expect("the read succeeds");

    assert_eq!((table.data.len(), table.total_count), (1, 1));
}

#[tokio::test]
async fn any_excludes_soft_deleted_rows_by_default() {
    let (_conn, txn) = fixtures().await;
    seed_visible(&txn, "keep", 1).await;
    let deleted = seed_deleted(&txn, "gone", 2).await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let exists = repo
        .any(Q::<Widget>::new().filter(Column::Id.eq(deleted.id)))
        .await
        .expect("the read succeeds");

    assert!(!exists);
}

#[tokio::test]
async fn count_excludes_soft_deleted_rows_by_default() {
    let (_conn, txn) = fixtures().await;
    seed_visible(&txn, "keep", 1).await;
    seed_deleted(&txn, "gone", 2).await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let count = repo
        .count(Q::<Widget>::new())
        .await
        .expect("the read succeeds");

    assert_eq!(count, 1);
}

// === Box 2: .include_deleted() returns the soft-deleted rows from all five ======

#[tokio::test]
async fn get_single_with_include_deleted_returns_a_soft_deleted_row() {
    let (_conn, txn) = fixtures().await;
    seed_visible(&txn, "keep", 1).await;
    let deleted = seed_deleted(&txn, "gone", 2).await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let found = repo
        .get_single(
            Q::<Widget>::new()
                .include_deleted()
                .filter(Column::Id.eq(deleted.id)),
        )
        .await
        .expect("the read succeeds");

    assert_eq!(
        found
            .expect("the soft-deleted row is visible with include_deleted")
            .id,
        deleted.id
    );
}

#[tokio::test]
async fn get_list_with_include_deleted_returns_soft_deleted_rows() {
    let (_conn, txn) = fixtures().await;
    seed_visible(&txn, "keep", 1).await;
    let deleted = seed_deleted(&txn, "gone", 2).await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let list = repo
        .get_list(Q::<Widget>::new().include_deleted())
        .await
        .expect("the read succeeds");

    assert!(list.iter().any(|w| w.id == deleted.id));
}

#[tokio::test]
async fn get_data_table_with_include_deleted_counts_soft_deleted_rows() {
    let (_conn, txn) = fixtures().await;
    seed_visible(&txn, "keep", 1).await;
    seed_deleted(&txn, "gone", 2).await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let table = repo
        .get_data_table::<WidgetModel>(Q::<Widget>::new().include_deleted())
        .await
        .expect("the read succeeds");

    assert_eq!(table.total_count, 2);
}

#[tokio::test]
async fn any_with_include_deleted_matches_a_soft_deleted_row() {
    let (_conn, txn) = fixtures().await;
    seed_visible(&txn, "keep", 1).await;
    let deleted = seed_deleted(&txn, "gone", 2).await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let exists = repo
        .any(
            Q::<Widget>::new()
                .include_deleted()
                .filter(Column::Id.eq(deleted.id)),
        )
        .await
        .expect("the read succeeds");

    assert!(exists);
}

#[tokio::test]
async fn count_with_include_deleted_counts_soft_deleted_rows() {
    let (_conn, txn) = fixtures().await;
    seed_visible(&txn, "keep", 1).await;
    seed_deleted(&txn, "gone", 2).await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let count = repo
        .count(Q::<Widget>::new().include_deleted())
        .await
        .expect("the read succeeds");

    assert_eq!(count, 2);
}

// === Box 3: add stamps creation; an anonymous session stamps an empty author ====

#[tokio::test]
async fn add_stamps_created_by_and_created_on_from_the_session() {
    let (_conn, txn) = fixtures().await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let created = repo
        .add(widget("new", 1))
        .await
        .expect("the insert succeeds");
    let now = Utc::now();

    assert_eq!(created.created_by, "alice");
    // Stamped to ~now, asserted within a wide tolerance rather than `>= before`: the
    // round-tripped value is truncated to TIMESTAMPTZ microseconds, so a strict ordering
    // against a nanosecond-precision instant rounds below it at random and is flaky. The
    // window still rejects a default or garbage timestamp while surviving the truncation.
    assert!((now - created.created_on).num_seconds().abs() < 60);
}

#[tokio::test]
async fn add_with_an_anonymous_session_stamps_an_empty_author_and_succeeds() {
    let (_conn, txn) = fixtures().await;
    let repo = make_repo::<Widget>(&txn, common::anonymous_session());

    let created = repo.add(widget("anon", 1)).await;

    let row = created.expect("an anonymous add succeeds — it is never a panic");
    assert_eq!(row.created_by, "");
}

// === Box 4: update stamps updation and names only the changed columns ===========

#[tokio::test]
async fn update_stamps_updated_by_and_updated_on() {
    let (_conn, txn) = fixtures().await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));
    let created = repo
        .add(widget("orig", 7))
        .await
        .expect("the insert succeeds");

    let mut active = created.into_active_model();
    active.name = Set("renamed".to_owned());
    let updated = repo.update(active).await.expect("the update succeeds");

    assert_eq!(updated.updated_by, Some("alice".to_owned()));
    assert!(updated.updated_on.is_some());
}

#[tokio::test]
async fn update_names_only_the_changed_column_leaving_a_concurrent_change_intact() {
    let (_conn, txn) = fixtures().await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));
    let created = repo
        .add(widget("orig", 7))
        .await
        .expect("the insert succeeds");
    let id = created.id;

    // A concurrent writer moves `position` to 99 behind the repository's back. The
    // repository then updates only `name` from its now-stale model. If `update` named
    // every column it would clobber `position` back to the stale 7; it must not.
    fixture_widget::ActiveModel {
        id: Set(id),
        position: Set(99),
        ..Default::default()
    }
    .update(&txn)
    .await
    .expect("the concurrent position change applies");
    let mut active = created.into_active_model();
    active.name = Set("renamed".to_owned());
    repo.update(active).await.expect("the update succeeds");

    let reread = repo
        .get_single(Q::<Widget>::new().filter(Column::Id.eq(id)))
        .await
        .expect("the read succeeds")
        .expect("the row is present");
    assert_eq!(reread.position, 99);
}

// === Box 5: delete is soft by default; delete(hard: true) removes ===============

#[tokio::test]
async fn delete_soft_deletes_by_default_removing_the_row_from_ordinary_reads() {
    let (_conn, txn) = fixtures().await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));
    let created = repo
        .add(widget("doomed", 1))
        .await
        .expect("the insert succeeds");

    let affected = repo
        .delete(created.into_active_model(), false)
        .await
        .expect("the delete succeeds");

    assert!(affected);
    let remaining = repo
        .get_list(Q::<Widget>::new())
        .await
        .expect("the read succeeds");
    assert!(remaining.is_empty());
}

#[tokio::test]
async fn a_soft_deleted_row_stays_reachable_with_include_deleted_and_is_marked_deleted() {
    let (_conn, txn) = fixtures().await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));
    let created = repo
        .add(widget("doomed", 1))
        .await
        .expect("the insert succeeds");
    let id = created.id;

    repo.delete(created.into_active_model(), false)
        .await
        .expect("the soft delete succeeds");

    let found = repo
        .get_single(
            Q::<Widget>::new()
                .include_deleted()
                .filter(Column::Id.eq(id)),
        )
        .await
        .expect("the read succeeds")
        .expect("the soft-deleted row is still present with include_deleted");
    assert!(found.is_deleted && found.deleted_on.is_some());
}

#[tokio::test]
async fn delete_with_hard_true_removes_the_row_entirely() {
    let (_conn, txn) = fixtures().await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));
    let created = repo
        .add(widget("doomed", 1))
        .await
        .expect("the insert succeeds");
    let id = created.id;

    let affected = repo
        .delete(created.into_active_model(), true)
        .await
        .expect("the hard delete succeeds");

    assert!(affected);
    let found = repo
        .get_single(
            Q::<Widget>::new()
                .include_deleted()
                .filter(Column::Id.eq(id)),
        )
        .await
        .expect("the read succeeds");
    assert!(found.is_none());
}

// === Box 6: fixture_plain has no soft-delete/audit/sort — unaffected ============

#[tokio::test]
async fn add_on_a_plain_entity_inserts_without_audit_stamping() {
    let (_conn, txn) = fixtures().await;
    let repo = make_repo::<Plain>(&txn, common::actor_session("alice"));

    let created = repo
        .add(plain("plain"))
        .await
        .expect("an add on an entity with no audit columns succeeds");

    assert_eq!(created.name, "plain");
}

#[tokio::test]
async fn get_list_returns_a_plain_row() {
    let (_conn, txn) = fixtures().await;
    let repo = make_repo::<Plain>(&txn, common::actor_session("alice"));
    repo.add(plain("visible"))
        .await
        .expect("the insert succeeds");

    let list = repo
        .get_list(Q::<Plain>::new())
        .await
        .expect("the read succeeds");

    assert_eq!(list.len(), 1);
}

#[tokio::test]
async fn delete_on_a_plain_entity_removes_the_row_even_without_hard() {
    let (_conn, txn) = fixtures().await;
    let repo = make_repo::<Plain>(&txn, common::actor_session("alice"));
    let created = repo
        .add(plain("doomed"))
        .await
        .expect("the insert succeeds");

    // No soft-delete columns, so hard = false behaves as a real DELETE.
    let affected = repo
        .delete(created.into_active_model(), false)
        .await
        .expect("the delete succeeds");

    assert!(affected);
    let remaining = repo
        .get_list(Q::<Plain>::new())
        .await
        .expect("the read succeeds");
    assert!(remaining.is_empty());
}

#[tokio::test]
async fn a_sort_key_on_a_plain_entity_is_rejected_because_it_declares_no_allowlist() {
    // Fail-closed default: an entity with no `sortable` clause rejects every key, even
    // one naming a column it actually has. No database needed — this is the builder.
    let result = Q::<Plain>::new().order_by_key("name", SortDirection::Ascending);

    let error = result
        .err()
        .expect("a no-allowlist entity rejects every key");
    assert!(matches!(error, AppError::InvalidSortKey { key } if key == "name"));
}

// === Box 7: get_data_table's total_count is computed before pagination ==========

#[tokio::test]
async fn get_data_table_counts_all_visible_rows_before_pagination() {
    let (_conn, txn) = fixtures().await;
    for i in 0..5 {
        seed_visible(&txn, &format!("v{i}"), i).await;
    }
    for i in 0..2 {
        seed_deleted(&txn, &format!("d{i}"), i).await;
    }
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let table = repo
        .get_data_table::<WidgetModel>(Q::<Widget>::new().take(2))
        .await
        .expect("the read succeeds");

    // The page is bounded by `take(2)`, but the count is over every visible row, and the
    // two soft-deleted rows are excluded from it.
    assert_eq!((table.data.len(), table.total_count), (2, 5));
}

// === Box 10: projections map correctly and honour D16 ==========================

/// A projection of `fixture_widget` onto its `name` column alone.
#[derive(Debug, FromQueryResult, PartialEq)]
struct WidgetName {
    name: String,
}

#[tokio::test]
async fn get_single_as_maps_the_projected_column() {
    let (_conn, txn) = fixtures().await;
    seed_visible(&txn, "only-name", 3).await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let projected = repo
        .get_single_as::<WidgetName>(Q::<Widget>::new())
        .await
        .expect("the read succeeds");

    assert_eq!(
        projected,
        Some(WidgetName {
            name: "only-name".to_owned()
        })
    );
}

#[tokio::test]
async fn get_list_as_maps_each_row_and_excludes_soft_deleted() {
    let (_conn, txn) = fixtures().await;
    seed_visible(&txn, "keep", 1).await;
    seed_deleted(&txn, "gone", 2).await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let list = repo
        .get_list_as::<WidgetName>(Q::<Widget>::new())
        .await
        .expect("the read succeeds");

    assert_eq!(
        list,
        vec![WidgetName {
            name: "keep".to_owned()
        }]
    );
}

// === Box 11: add_range / delete_range / bulk_insert / bulk_update, incl. empty ==

#[tokio::test]
async fn add_range_with_empty_input_returns_an_empty_vec() {
    let (_conn, txn) = fixtures().await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let inserted = repo
        .add_range(vec![])
        .await
        .expect("an empty add_range succeeds");

    assert!(inserted.is_empty());
}

#[tokio::test]
async fn add_range_inserts_every_model_and_stamps_each_with_the_actor() {
    let (_conn, txn) = fixtures().await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let inserted = repo
        .add_range(vec![widget("a", 1), widget("b", 2), widget("c", 3)])
        .await
        .expect("add_range succeeds");
    let now = Utc::now();

    assert_eq!(inserted.len(), 3);
    // Each stamped with the actor and to ~now — the tolerance window, not `>= before`,
    // survives the TIMESTAMPTZ microsecond truncation on the round trip (see the note on
    // `add_stamps_created_by_and_created_on_from_the_session`).
    assert!(
        inserted
            .iter()
            .all(|w| w.created_by == "alice" && (now - w.created_on).num_seconds().abs() < 60)
    );
}

#[tokio::test]
async fn bulk_insert_with_empty_input_returns_zero() {
    let (_conn, txn) = fixtures().await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let count = repo
        .bulk_insert(vec![])
        .await
        .expect("an empty bulk_insert succeeds");

    assert_eq!(count, 0);
}

#[tokio::test]
async fn bulk_insert_writes_every_row_and_stamps_each_with_the_actor() {
    let (_conn, txn) = fixtures().await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let count = repo
        .bulk_insert(vec![widget("a", 1), widget("b", 2), widget("c", 3)])
        .await
        .expect("bulk_insert succeeds");

    assert_eq!(count, 3);
    let rows = repo
        .get_list(Q::<Widget>::new())
        .await
        .expect("the read succeeds");
    assert!(rows.len() == 3 && rows.iter().all(|w| w.created_by == "alice"));
}

#[tokio::test]
async fn delete_range_with_empty_input_returns_zero() {
    let (_conn, txn) = fixtures().await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let affected = repo
        .delete_range(vec![], false)
        .await
        .expect("an empty delete_range succeeds");

    assert_eq!(affected, 0);
}

#[tokio::test]
async fn delete_range_soft_deletes_each_row() {
    let (_conn, txn) = fixtures().await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));
    let inserted = repo
        .add_range(vec![widget("a", 1), widget("b", 2), widget("c", 3)])
        .await
        .expect("add_range succeeds");
    let models = inserted
        .into_iter()
        .map(|m| m.into_active_model())
        .collect();

    let affected = repo
        .delete_range(models, false)
        .await
        .expect("delete_range succeeds");

    assert_eq!(affected, 3);
    let remaining = repo
        .get_list(Q::<Widget>::new())
        .await
        .expect("the read succeeds");
    assert!(remaining.is_empty());
}

#[tokio::test]
async fn bulk_update_with_empty_input_returns_zero() {
    let (_conn, txn) = fixtures().await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));

    let affected = repo
        .bulk_update(vec![])
        .await
        .expect("an empty bulk_update succeeds");

    assert_eq!(affected, 0);
}

#[tokio::test]
async fn bulk_update_stamps_updation_on_every_row() {
    let (_conn, txn) = fixtures().await;
    let repo = make_repo::<Widget>(&txn, common::actor_session("alice"));
    let inserted = repo
        .add_range(vec![widget("a", 1), widget("b", 2), widget("c", 3)])
        .await
        .expect("add_range succeeds");
    let models = inserted
        .into_iter()
        .map(|m| m.into_active_model())
        .collect();

    let affected = repo
        .bulk_update(models)
        .await
        .expect("bulk_update succeeds");

    assert_eq!(affected, 3);
    let rows = repo
        .get_list(Q::<Widget>::new())
        .await
        .expect("the read succeeds");
    assert!(
        rows.iter()
            .all(|w| w.updated_by == Some("alice".to_owned()) && w.updated_on.is_some())
    );
}
