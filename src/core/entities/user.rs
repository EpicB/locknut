//! `user` — the account entity over the `users` table (technical-spec §4).

use sea_orm::entity::prelude::*;

use crate::core::enums::UserRole;

/// A `users` row: the account, its Argon2id PHC hash, its role, and the audit and
/// soft-delete bookkeeping the repository maintains.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "users")]
pub struct Model {
    /// `BIGSERIAL` surrogate key; the database assigns it, so it is left unset on insert.
    #[sea_orm(primary_key)]
    pub user_id: i64,
    /// The account email, stored canonically: trimmed and lowercase, because the DTO
    /// layer normalises it at deserialization so nothing else has to.
    pub email: String,
    /// The Argon2id PHC string (D7, D12). Never serialized, never returned to a client.
    pub password_hash: String,
    /// Display name.
    pub full_name: String,
    /// The account role, stored as the [`UserRole`] discriminant in the `SMALLINT`
    /// `user_type` column.
    pub user_type: UserRole,
    /// Stamped on each successful sign-in; `NULL` until the first.
    pub last_login: Option<DateTimeUtc>,
    /// `Creatable` — stamped by [`Repository::add`](crate::infrastructure::persistence::Repository::add). Non-null.
    pub created_on: DateTimeUtc,
    /// `Creatable` — the acting actor id, or `""` for a self-registration. Non-null.
    pub created_by: String,
    /// `Updatable` — stamped by [`Repository::update`](crate::infrastructure::persistence::Repository::update);
    /// `NULL` until the first update.
    pub updated_on: Option<DateTimeUtc>,
    /// `Updatable` — the updating actor id; `NULL` until the first update.
    pub updated_by: Option<String>,
    /// `SoftDeletable` — `true` once the row is soft-deleted. Defaults to `false`.
    pub is_deleted: bool,
    /// `SoftDeletable` — stamped with the deletion time on soft delete; `NULL` otherwise.
    pub deleted_on: Option<DateTimeUtc>,
    /// The account's session version (D108), `0` until it first moves. Only
    /// [`Repository::bump_session_version`](crate::infrastructure::persistence::Repository::bump_session_version) moves it.
    pub session_version: i32,
}

/// No relations yet — `refresh_tokens` owns the foreign key, and typed eager loading is
/// out of scope until a read needs it (technical-spec §4).
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

crate::impl_repository_entity! {
    Entity,
    soft_delete: (Column::IsDeleted, Column::DeletedOn),
    created:     (Column::CreatedOn, Column::CreatedBy),
    updated:     (Column::UpdatedOn, Column::UpdatedBy),
    sortable:    {
        "email" => Column::Email,
        "fullName" => Column::FullName,
        "createdOn" => Column::CreatedOn,
    },
}
