//! A fixture entity with no audit columns, no soft-delete pair, and no sort allowlist.
//!
//! It is the counterpart to [`fixture_widget`](super::fixture_widget): where the widget
//! exercises every rule, this exercises their *absence*. It backs the D16 corner the
//! repository states in its `delete` doc — an entity that does not soft-delete has
//! `delete(.., false)` remove the row for real — and the fail-closed sort default, where
//! an entity that declares no allowlist rejects every key. Invoked through the same
//! macro with no clauses, so it gets [`RepositoryEntity`]'s defaults and none of the
//! three markers.
//!
//! [`RepositoryEntity`]: rust_backend::infrastructure::persistence::RepositoryEntity

use sea_orm::entity::prelude::*;
use sea_orm::sea_query::{ColumnDef, Table, TableCreateStatement};

/// The `fixture_plain` row: an id and a name, nothing more.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "fixture_plain")]
pub struct Model {
    /// Auto-increment primary key.
    #[sea_orm(primary_key)]
    pub id: i32,
    /// A plain text column. Not allowlisted for sorting — this entity declares no
    /// `sortable` clause, so every sort key must fail closed.
    pub name: String,
}

/// No relations.
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

// No clauses: defaults for every `RepositoryEntity` hook and none of the marker traits.
rust_backend::impl_repository_entity!(Entity);

/// The `CREATE TABLE fixture_plain` statement — two columns, built with the same
/// `sea_query` builder a real migration uses (technical-spec §13).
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
