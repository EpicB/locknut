//! A fixture entity that exercises the full repository surface: soft delete, both
//! audit column pairs, and a sort allowlist.
//!
//! It lives in the test harness rather than in `src/` (technical-spec §13, decision 9):
//! a `#[cfg(test)]` entity is invisible to integration tests, and a feature-gated one
//! leaves test-only tables that a release build could be talked into compiling. A
//! harness entity whose table is created and rolled back inside a doomed transaction
//! cannot exist in a production binary at all.
//!
//! The [DDL builder][create_table_statement] is deliberately colocated with the model:
//! the repository stamps `created_on` / `updated_on` / `deleted_on` as `DateTime<Utc>`,
//! so the timestamp columns must be `TIMESTAMPTZ`, and keeping the two next to each
//! other makes any drift between the entity mapping and its schema a one-file diff.

use sea_orm::entity::prelude::*;
use sea_orm::sea_query::{ColumnDef, Table, TableCreateStatement};

/// The `fixture_widget` row: an id, two sortable columns, a soft-delete pair, and both
/// audit pairs. `deleted_on`, `updated_on`, and `updated_by` are nullable because they
/// are unset until the row is soft-deleted or first updated.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "fixture_widget")]
pub struct Model {
    /// Auto-increment primary key.
    #[sea_orm(primary_key)]
    pub id: i32,
    /// A sortable text column, allowlisted as `"name"`.
    pub name: String,
    /// A second sortable column, allowlisted as `"position"`.
    pub position: i32,
    /// `true` once the row is soft-deleted. Defaults to `false` in the schema.
    pub is_deleted: bool,
    /// Stamped with the deletion time on soft delete; `NULL` otherwise.
    pub deleted_on: Option<DateTimeUtc>,
    /// Stamped by `add`. Non-null.
    pub created_on: DateTimeUtc,
    /// The creating session's actor id; the empty string when anonymous. Non-null.
    pub created_by: String,
    /// Stamped by the first `update`; `NULL` until then.
    pub updated_on: Option<DateTimeUtc>,
    /// The updating session's actor id; `NULL` until the first `update`.
    pub updated_by: Option<String>,
}

/// No relations — the fixture stands alone.
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

// Declares the soft-delete pair, both audit pairs, and a two-key sort allowlist keyed
// on the wire (camelCase) spelling — the same macro production entities use, so this
// exercises the real `RepositoryEntity` / `SoftDeletable` / `Creatable` / `Updatable`
// generation rather than a hand-written stand-in.
rust_backend::impl_repository_entity! {
    Entity,
    soft_delete: (Column::IsDeleted, Column::DeletedOn),
    created:     (Column::CreatedOn, Column::CreatedBy),
    updated:     (Column::UpdatedOn, Column::UpdatedBy),
    sortable:    { "name" => Column::Name, "position" => Column::Position },
}

/// The `CREATE TABLE fixture_widget` statement, built with the same `sea_query`
/// builder a real migration uses (technical-spec §13).
///
/// The column types mirror the model exactly: `TEXT NOT NULL` for `name` / `created_by`,
/// `INTEGER NOT NULL` for `position`, `BOOLEAN NOT NULL DEFAULT false` for `is_deleted`,
/// and `TIMESTAMPTZ` — nullable where the model's field is `Option` — for the three
/// audit/deletion timestamps. Postgres has transactional DDL, so a table created inside
/// the test transaction vanishes on rollback; there is no teardown.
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
        .col(ColumnDef::new(Column::Position).integer().not_null())
        .col(
            ColumnDef::new(Column::IsDeleted)
                .boolean()
                .not_null()
                .default(false),
        )
        .col(
            ColumnDef::new(Column::DeletedOn)
                .timestamp_with_time_zone()
                .null(),
        )
        .col(
            ColumnDef::new(Column::CreatedOn)
                .timestamp_with_time_zone()
                .not_null(),
        )
        .col(ColumnDef::new(Column::CreatedBy).text().not_null())
        .col(
            ColumnDef::new(Column::UpdatedOn)
                .timestamp_with_time_zone()
                .null(),
        )
        .col(ColumnDef::new(Column::UpdatedBy).text().null())
        .to_owned()
}
