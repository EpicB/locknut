//! `lookup` — administered reference data over the `lookups` table (technical-spec §1, §2).

use sea_orm::entity::prelude::*;

/// A `lookups` row: the category, the entry's code and display name, and the audit and
/// soft-delete bookkeeping the repository maintains.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "lookups")]
pub struct Model {
    /// `BIGSERIAL` surrogate key; the database assigns it, so it is left unset on insert.
    #[sea_orm(primary_key)]
    pub lookup_id: i64,
    /// The category, `VARCHAR(64)`: `supported_countries`, `document_types`.
    pub lookup_type: String,
    /// Stable identifier within the category, `VARCHAR(64)`, lower-case by
    /// `ck_lookups_code_lowercase`. Editable, unlike [`Self::lookup_type`].
    pub code: String,
    /// Display name for a picker, `VARCHAR(128)`: wider than the code because it is
    /// prose-adjacent — "Bosnia and Herzegovina" — but still bounded, because a display name
    /// has a shape.
    pub name: String,
    /// `Creatable` — stamped by [`Repository::add`](crate::infrastructure::persistence::Repository::add). Non-null.
    pub created_on: DateTimeUtc,
    /// `Creatable` — the acting actor id, or `""` when the writer is unauthenticated.
    /// Non-null, and `VARCHAR(64)` in the migration: the audit columns are one shape across
    /// every table in this codebase. The bound is not expressible in a `String`, so it is the
    /// database that refuses an over-long author, loudly, rather than anything here silently
    /// truncating one.
    pub created_by: String,
    /// `Updatable` — stamped by [`Repository::update`](crate::infrastructure::persistence::Repository::update); `NULL`
    /// until the first edit. Present where the reference's `Lookup` has nothing, so an edit
    /// is attributable (module docs).
    pub updated_on: Option<DateTimeUtc>,
    /// `Updatable` — the updating actor id; `NULL` until the first edit. `VARCHAR(64)`, as
    /// `created_by`.
    pub updated_by: Option<String>,
    /// `SoftDeletable` — `true` once the entry is retired. Defaults to `false`, and D16's
    /// unconditional filter is what keeps a retired entry out of its category's read and out
    /// of the id lookups behind update and delete (technical-spec §5, §6).
    pub is_deleted: bool,
    /// `SoftDeletable` — stamped with the retirement time on soft delete; `NULL` otherwise.
    pub deleted_on: Option<DateTimeUtc>,
}

/// No relations declared, and the empty enum exists only because `DeriveEntityModel` requires
/// a `Relation` type to derive against.
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

crate::impl_repository_entity! {
    Entity,
    soft_delete: (Column::IsDeleted, Column::DeletedOn),
    created:     (Column::CreatedOn, Column::CreatedBy),
    updated:     (Column::UpdatedOn, Column::UpdatedBy),
}
