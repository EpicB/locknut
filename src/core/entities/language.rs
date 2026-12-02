//! `language` — the locale catalogue entity over the `languages` table
//! (technical-spec §1, §2).

use sea_orm::entity::prelude::*;

/// A `languages` row: the locale code the client addresses, its display name, its layout
/// direction, the default-language flag, and the audit and soft-delete bookkeeping the
/// repository maintains.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "languages")]
pub struct Model {
    /// `BIGSERIAL` surrogate key; the database assigns it, so it is left unset on insert.
    /// Internal only — it joins `resource_values` and never appears in a response body
    /// (technical-spec §9).
    #[sea_orm(primary_key)]
    pub language_id: i64,
    /// The locale tag the client addresses, `VARCHAR(16)`: `en`, `pt-BR`, `zh-Hant`.
    pub code: String,
    /// Display name for a picker, `VARCHAR(64)`. The endonym — "Deutsch", not "German" —
    /// because the picker is read by someone who does not yet have a language they can
    /// read the list in.
    pub name: String,
    /// Layout direction, so the SPA can set `dir` without a table of its own that would
    /// have to be kept in step with this one. `DEFAULT false`.
    pub is_rtl: bool,
    /// The default locale. At most one **live** row may be `true`, and
    /// `ux_languages_single_default` — a partial unique index over exactly the rows where
    /// this is `true` and the row is live — is what enforces it, so it is a database
    /// invariant rather than a rule a future writer has to remember (technical-spec §1).
    pub is_default: bool,
    /// `Creatable` — stamped by [`Repository::add`](crate::infrastructure::persistence::Repository::add). Non-null.
    pub created_on: DateTimeUtc,
    /// `Creatable` — the acting actor id, or `""` when the writer is unauthenticated.
    /// Non-null, and `VARCHAR(64)` in the migration rather than the unbounded `varchar`
    /// technical-spec §1 tabulates: the audit columns are one shape across every table in
    /// this codebase. The bound is not expressible in a `String`, so it is the database
    /// that refuses an over-long author, loudly, rather than anything here silently
    /// truncating one.
    pub created_by: String,
    /// `Updatable` — stamped by [`Repository::update`](crate::infrastructure::persistence::Repository::update);
    /// `NULL` until the first update.
    pub updated_on: Option<DateTimeUtc>,
    /// `Updatable` — the updating actor id; `NULL` until the first update. `VARCHAR(64)`,
    /// as `created_by`.
    pub updated_by: Option<String>,
    /// `SoftDeletable` — `true` once the locale is retired. Defaults to `false`, and D16's
    /// unconditional filter is what keeps a retired row out of every read
    /// (technical-spec §4).
    pub is_deleted: bool,
    /// `SoftDeletable` — stamped with the retirement time on soft delete; `NULL`
    /// otherwise.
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
    updated:     (Column::UpdatedOn, Column::UpdatedBy),
}
