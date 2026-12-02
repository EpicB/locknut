//! `upload` — one accepted file, over the `uploads` table (technical-spec §10, §10.3).

use sea_orm::entity::prelude::*;

/// An `uploads` row: the generated name on disk, the sender's display label, the decided
/// content type, the size, and the creation-audit and soft-delete bookkeeping the
/// repository maintains.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "uploads")]
pub struct Model {
    /// `BIGSERIAL` surrogate key; the database assigns it, so it is left unset on insert.
    #[sea_orm(primary_key)]
    pub upload_id: i64,
    /// The filename on disk, `VARCHAR(64)`: `{32 lower-case hex}.{allowlisted extension}`.
    pub storage_name: String,
    /// The label the sender called it, `VARCHAR(255)`. **Display only.**
    pub original_filename: String,
    /// The content type, `VARCHAR(64)` — **decided by the server from the leading bytes**.
    pub content_type: String,
    /// Size in bytes as written, positive by `ck_uploads_byte_size_positive`.
    pub byte_size: i64,
    /// `Creatable` — stamped by [`Repository::add`](crate::infrastructure::persistence::Repository::add). Non-null.
    pub created_on: DateTimeUtc,
    /// `Creatable` — the acting actor id, and **this is the owner** (technical-spec §10.2).
    pub created_by: String,
    /// `SoftDeletable` — `true` once the record is retired. Defaults to `false`, and
    /// **nothing in this slice sets it** (module docs). D16's unconditional filter is
    /// already in force on every read regardless, which is the whole reason the pair is
    /// here before a delete path is.
    pub is_deleted: bool,
    /// `SoftDeletable` — stamped with the retirement time on soft delete; `NULL` otherwise,
    /// which today is always.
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
