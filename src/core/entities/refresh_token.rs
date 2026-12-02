//! `refresh_token` — the account entity over the `refresh_tokens` table
//! (technical-spec §2, §4).

use sea_orm::entity::prelude::*;

/// A `refresh_tokens` row: the hashed token, its owner, its lifetime, the redemption
/// marker, and the creation audit the repository stamps.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "refresh_tokens")]
pub struct Model {
    /// `BIGSERIAL` surrogate key; the database assigns it, so it is left unset on insert.
    #[sea_orm(primary_key)]
    pub refresh_token_id: i64,
    /// The SHA-256 hex of the opaque token — 64 chars, unique via the plain index
    /// `ux_refresh_tokens_token_hash`. The plaintext is never stored; the lookup is by
    /// this hash (technical-spec §8, security §3).
    pub token_hash: String,
    /// The owning account, a foreign key onto `users.user_id`
    /// (`fk_refresh_tokens_user_id`).
    pub user_id: i64,
    /// When the token expires. Every token expires — a `NULL` here would be a permanent
    /// credential — so the column is non-null (technical-spec §1, security §3).
    pub expires_at: DateTimeUtc,
    /// When the token was redeemed; `NULL` until it is. A non-null value on presentation
    /// is a replay, which the refresh path maps to 401 (technical-spec §8).
    pub consumed_at: Option<DateTimeUtc>,
    /// `Creatable` — the issued-at time, stamped by
    /// [`Repository::add`](crate::infrastructure::persistence::Repository::add). Non-null.
    pub created_on: DateTimeUtc,
    /// `Creatable` — the owning user's id, stamped from the acting session. Non-null.
    pub created_by: String,
    /// The account's session version this token was issued under (D109). Written once, on
    /// insert; a row inserted without it takes the column's default, `0`.
    pub session_version: i32,
}

/// No relations declared. The foreign key onto `users` is enforced by the database
/// (`fk_refresh_tokens_user_id`); typed eager loading of the owning account is out of
/// scope until a read needs it, exactly as [`super::user`] leaves its `Relation` empty
/// (technical-spec §4).
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

crate::impl_repository_entity! {
    Entity,
    created: (Column::CreatedOn, Column::CreatedBy),
}
