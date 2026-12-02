//! `resource_key` — the stable identifier client code looks up, over the `resource_keys`
//! table (technical-spec §1, §2).

use sea_orm::entity::prelude::*;

/// A `resource_keys` row: the identifier, the creation audit the repository stamps, and the
/// soft-delete bookkeeping.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "resource_keys")]
pub struct Model {
    /// `BIGSERIAL` surrogate key; the database assigns it, so it is left unset on insert.
    /// Internal only — it is the target of `fk_resource_values_resource_key_id` and the
    /// column the catalogue read joins on in memory, and it never crosses the wire, because
    /// the response map is keyed by `key` (technical-spec §4, §9).
    #[sea_orm(primary_key)]
    pub resource_key_id: i64,
    /// The identifier client code looks up, `VARCHAR(128)`: bounded because a key follows a
    /// naming convention, where `resource_values.value` is `text` because a translated
    /// string follows nothing.
    pub key: String,
    /// `Creatable` — stamped by [`Repository::add`](crate::infrastructure::persistence::Repository::add). Non-null.
    pub created_on: DateTimeUtc,
    /// `Creatable` — the acting actor id, or `""` when the writer is unauthenticated.
    /// Non-null, and `VARCHAR(64)` in the migration rather than the unbounded `varchar`
    /// technical-spec §1 tabulates: the audit columns are one shape across every table in
    /// this codebase. The bound is not expressible in a `String`, so the database is what
    /// refuses an over-long author rather than anything here silently truncating one.
    pub created_by: String,
    /// `SoftDeletable` — `true` once the identifier is retired. Defaults to `false`, and
    /// D16's unconditional filter is what makes a retired key's strings disappear from every
    /// language's catalogue (technical-spec §4).
    pub is_deleted: bool,
    /// `SoftDeletable` — stamped with the retirement time on soft delete; `NULL` otherwise.
    pub deleted_on: Option<DateTimeUtc>,
}

/// No relations declared, and the empty enum exists only because `DeriveEntityModel`
/// requires a `Relation` type to derive against.
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

crate::impl_repository_entity! {
    Entity,
    soft_delete: (Column::IsDeleted, Column::DeletedOn),
    created:     (Column::CreatedOn, Column::CreatedBy),
}
