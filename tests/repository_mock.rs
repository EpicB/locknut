//! The generated-SQL tier of the required repository tests (tasks.md §8, boxes 8 & 9).
//!
//! These run with **no database**. A [`MockDatabase`] records the statement the repository
//! builds without executing it, so the assertions are about the SQL *shape* — the half of
//! boxes 4 and 9 the rolled-back-transaction tier in `repository.rs` cannot observe: that
//! the D16 predicate reaches the `WHERE`, that `ORDER BY` names the resolved column rather
//! than the client's wire string, and that an oversized page size is clamped in the
//! `LIMIT`. Box 8 — a rejected sort key never becomes a statement at all — needs no mock:
//! the builder returns `Err` before any SQL exists.

mod common;

use common::fixture_widget::{self, Entity as Widget};
use rust_backend::core::settings::error::AppError;
use rust_backend::core::settings::session::SessionContext;
use rust_backend::infrastructure::persistence::{Q, Repository, SortDirection};
use sea_orm::{DatabaseBackend, EntityTrait, MockDatabase, RelationDef, Statement, Value};

/// Runs `query` as a `get_list` over a mock Postgres connection that returns one empty
/// result set, and hands back the single [`Statement`] the repository generated.
///
/// The mock records the statement without running it, so `sql` and `values` are the real
/// production entity's generated SQL. A clone of the connection is handed to the repository
/// and the original retained, because [`into_transaction_log`] consumes the connection but
/// both share the same `Arc`-backed log.
///
/// [`into_transaction_log`]: sea_orm::DatabaseConnection::into_transaction_log
async fn list_statement(query: Q<Widget>) -> Statement {
    let conn = MockDatabase::new(DatabaseBackend::Postgres)
        .append_query_results([Vec::<fixture_widget::Model>::new()])
        .into_connection();

    let repo = Repository::<Widget, _>::new(conn.clone(), SessionContext::anonymous());
    repo.get_list(query)
        .await
        .expect("the mock returns the empty result set");

    let log = conn.into_transaction_log();
    log[0].statements()[0].clone()
}

/// The query boxes 9.1–9.3 share: a client sort key resolved through the allowlist, and a
/// page size well over [`MAX_PAGE_SIZE`](rust_backend::infrastructure::persistence::MAX_PAGE_SIZE) so the clamp
/// fires.
fn ordered_and_clamped() -> Q<Widget> {
    Q::<Widget>::new()
        .order_by_key("name", SortDirection::Ascending)
        .expect("`name` is allowlisted")
        .take(10_000)
}

// === Box 9: the generated SQL carries the invariants ===========================

#[tokio::test]
async fn a_read_filters_soft_deleted_rows_in_the_generated_sql() {
    let statement = list_statement(ordered_and_clamped()).await;

    assert!(
        statement.sql.contains(r#""fixture_widget"."is_deleted""#),
        "the D16 soft-delete predicate is absent from the generated SQL:\n{}",
        statement.sql
    );
}

#[tokio::test]
async fn a_bare_read_with_no_order_or_limit_still_filters_soft_deleted_rows() {
    let statement = list_statement(Q::<Widget>::new()).await;

    assert!(
        statement.sql.contains(r#""fixture_widget"."is_deleted""#),
        "a bare read dropped the D16 predicate:\n{}",
        statement.sql
    );
}

#[tokio::test]
async fn order_by_names_the_resolved_column_never_the_wire_string() {
    let statement = list_statement(ordered_and_clamped()).await;

    assert!(
        statement
            .sql
            .contains(r#"ORDER BY "fixture_widget"."name""#),
        "ORDER BY did not name the resolved column:\n{}",
        statement.sql
    );
}

#[tokio::test]
async fn an_oversized_take_is_clamped_in_the_bound_limit() {
    let statement = list_statement(ordered_and_clamped()).await;

    // Observed rendering: Postgres parameterises the limit as `LIMIT $2`, and the clamped
    // value rides in `values` as `BigUnsigned(200)` — never an inline literal, and never
    // the requested 10_000. It is the only unsigned integer this query binds, so its
    // presence is an unambiguous proof of the clamp.
    let values = statement.values.expect("the read binds parameters");
    assert!(
        values.0.contains(&Value::BigUnsigned(Some(200))),
        "the oversized take was not clamped to 200 in the bound LIMIT:\nsql={}\nvalues={:?}",
        statement.sql,
        values,
    );
}

#[tokio::test]
async fn a_joined_read_emits_the_relation_as_an_inner_join() {
    // The fixture declares no relations, so a self-referential `RelationDef` stands in:
    // the repository applies whatever the builder collected, and the assertion is on the
    // generated SQL, not on any real foreign key. This is the only tier that observes the
    // join at all — `join()` (query.rs) and the join loop (repository.rs) run for a read
    // whose result set is empty, so a rolled-back-transaction test would see nothing.
    let relation: RelationDef = Widget::belongs_to(Widget)
        .from(fixture_widget::Column::Position)
        .to(fixture_widget::Column::Id)
        .into();

    let statement = list_statement(Q::<Widget>::new().join(relation)).await;

    assert!(
        statement.sql.contains("INNER JOIN"),
        "a joined read did not emit an INNER JOIN:\n{}",
        statement.sql
    );
    // The join must not cost the D16 predicate — the two features compose.
    assert!(
        statement.sql.contains(r#""fixture_widget"."is_deleted""#),
        "the join dropped the soft-delete predicate:\n{}",
        statement.sql
    );
}

// === Box 8: a rejected sort key never becomes a statement ======================

#[tokio::test]
async fn a_malicious_sort_key_is_rejected_and_never_becomes_a_statement() {
    let injection = "name); DROP TABLE widgets;--";

    // The builder rejects before any SQL is generated, so there is no statement in which
    // the client string could appear — that Err *is* "no part of the client string reaches
    // the statement." The key round-trips into the error unchanged.
    let result = Q::<Widget>::new().order_by_key(injection, SortDirection::Ascending);

    let error = result.err().expect("an unallowlisted key must be rejected");
    assert!(matches!(error, AppError::InvalidSortKey { key } if key == injection));
}
