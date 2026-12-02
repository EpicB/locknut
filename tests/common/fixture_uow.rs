//! A third fixture entity, used **only** by the `UnitOfWork` lifecycle test (tasks.md §8,
//! box 12).
//!
//! It is shaped exactly like [`fixture_plain`](super::fixture_plain) — an id and a name,
//! no audit columns, no soft-delete pair, no sort allowlist — but carries a *distinct*
//! table name, `fixture_uow`, for one reason: box 12 is the sole test in the suite that
//! **commits**. It cannot prove commit/rollback visibility inside a doomed transaction (a
//! fresh pooled read never sees another transaction's uncommitted DDL), so it creates its
//! table for real, commits through it, and drops it in teardown. A unique name keeps that
//! committed table from ever colliding with the `fixture_widget` / `fixture_plain` tables
//! the other binaries create-and-roll-back in parallel.
//!
//! Deliberately **not** wired into [`create_fixture_tables`](super::create_fixture_tables):
//! box 12 owns this table's whole lifecycle itself.

use sea_orm::entity::prelude::*;
use sea_orm::sea_query::{ColumnDef, Table, TableCreateStatement};

/// The `fixture_uow` row: an id and a name, nothing more.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "fixture_uow")]
pub struct Model {
    /// Auto-increment primary key.
    #[sea_orm(primary_key)]
    pub id: i32,
    /// A plain text column.
    pub name: String,
}

/// No relations.
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

// No clauses: defaults for every `RepositoryEntity` hook and none of the marker traits —
// like `fixture_plain`, this entity neither soft-deletes nor audits nor sorts.
rust_backend::impl_repository_entity!(Entity);

/// The `CREATE TABLE fixture_uow` statement — two columns, built with the same `sea_query`
/// builder a real migration uses (technical-spec §13).
///
/// Unlike the other fixtures' DDL, box 12 runs this against a **committed** connection, so
/// the table outlives the statement and must be dropped explicitly in that test's teardown.
pub fn create_table_statement() -> TableCreateStatement {
    Table::create()
        .table(Entity)
        .col(
            ColumnDef::new(Column::Id)
                .integer()
                .not_null()
                .auto_increment()
                .primary_key(),
        )
        .col(ColumnDef::new(Column::Name).text().not_null())
        .to_owned()
}
