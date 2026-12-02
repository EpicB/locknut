//! `password_reset_code` — the emailed reset credential over the
//! `password_reset_codes` table (technical-spec §1, §3).

use sea_orm::entity::prelude::*;

/// A `password_reset_codes` row: the hashed code, its owner, its attempt budget, its
/// lifetime, the death marker, and the creation audit the repository stamps.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "password_reset_codes")]
pub struct Model {
    /// `BIGSERIAL` surrogate key; the database assigns it, so it is left unset on insert.
    #[sea_orm(primary_key)]
    pub password_reset_code_id: i64,
    /// The owning account, a foreign key onto `users.user_id`
    /// (`fk_password_reset_codes_user_id`), and **the lookup key**: every read of this
    /// table is by owner, over the non-unique `ix_password_reset_codes_user_id`. A reset
    /// request carries both an email and a code, so the account resolves first by canonical
    /// email (D27) and the code row is found from it (technical-spec §2).
    pub user_id: i64,
    /// The SHA-256 hex of the six-digit code — 64 chars. The plaintext is never stored
    /// (security §3), and this column is neither unique nor indexed: it is **compared, never
    /// searched by**, and six-digit codes collide across users constantly, so a unique index
    /// would turn a coincidence into a failed reset for a stranger (technical-spec §2). The
    /// comparison is constant-time, in the repository, for the timing reason D32 states.
    pub code_hash: String,
    /// Failed presentations charged against this row; at the cap the row is consumed rather
    /// than the attempt refused, so a person who mistypes five times must request a new code
    /// (technical-spec §14 decision 4). `SMALLINT NOT NULL DEFAULT 0` — the one column whose
    /// correct starting value the schema states, so an insert that leaves it unset still
    /// begins with a full budget.
    pub attempts: i16,
    /// When the code expires. Every credential expires — a `NULL` here would be a permanent
    /// one — so the column is non-null (security §3).
    pub expires_at: DateTimeUtc,
    /// When the code died; `NULL` while it is live. Set on a successful reset, on
    /// supersession by a newer code, and on reaching the attempt cap. Together with
    /// `expires_at > now` this is the whole liveness test, which is why the entity is not
    /// [`SoftDeletable`](crate::infrastructure::persistence::SoftDeletable) (module docs, technical-spec §3).
    pub consumed_at: Option<DateTimeUtc>,
    /// `Creatable` — the issued-at time, stamped by
    /// [`Repository::add`](crate::infrastructure::persistence::Repository::add). Non-null.
    pub created_on: DateTimeUtc,
    /// `Creatable` — the acting actor id, stamped from the session. `""` on every row this
    /// table will ever hold: a reset request arrives unauthenticated, so there is no actor,
    /// exactly as self-registration stamps an empty author (technical-spec §1, §6).
    pub created_by: String,
}

/// No relations declared. The foreign key onto `users` is enforced by the database
/// (`fk_password_reset_codes_user_id`); typed eager loading of the owning account is out of
/// scope because the account is already loaded before this table is read at all — it is
/// what supplies the `user_id` (technical-spec §2), exactly as [`super::refresh_token`]
/// leaves its `Relation` empty.
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

crate::impl_repository_entity! {
    Entity,
    created:  (Column::CreatedOn, Column::CreatedBy),
    sortable: {
        "createdOn" => Column::CreatedOn,
    },
}
