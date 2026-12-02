//! `resource_value` — one translated string, for one key, in one language, over the
//! `resource_values` table (technical-spec §1, §2).

use sea_orm::entity::prelude::*;

/// A `resource_values` row: the two foreign keys that address it, the translated text, and
/// the audit and soft-delete bookkeeping the repository maintains.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "resource_values")]
pub struct Model {
    /// `BIGSERIAL` surrogate key; the database assigns it, so it is left unset on insert.
    /// Internal only, and nothing references it — no table points here and it never crosses
    /// the wire, because the catalogue is a flat map keyed by the sibling's `key`
    /// (technical-spec §9). The *addressing* identity of a translation is the
    /// `(language_id, resource_key_id)` pair (module docs).
    #[sea_orm(primary_key)]
    pub resource_value_id: i64,
    /// The locale this text is in: `BIGINT`, foreign key onto `languages.language_id`
    /// (`fk_resource_values_language_id`, `ON DELETE RESTRICT`).
    pub language_id: i64,
    /// The identifier this text translates: `BIGINT`, foreign key onto
    /// `resource_keys.resource_key_id` (`fk_resource_values_resource_key_id`,
    /// `ON DELETE RESTRICT`).
    pub resource_key_id: i64,
    /// The translated string, `TEXT`: unbounded where the sibling's `key` is
    /// `VARCHAR(128)`, because a UI string may be one word, a sentence, or a paragraph of
    /// legal copy and any limit picked today would be picked wrong (technical-spec §1).
    pub value: String,
    /// `Creatable` — stamped by [`Repository::add`](crate::infrastructure::persistence::Repository::add). Non-null.
    pub created_on: DateTimeUtc,
    /// `Creatable` — the acting actor id, or `""` when the writer is unauthenticated.
    /// Non-null, and `VARCHAR(64)` in the migration rather than the unbounded `varchar`
    /// technical-spec §1 tabulates: the audit columns are one shape across every table in
    /// this codebase. The bound is not expressible in a `String`, so the database is what
    /// refuses an over-long author rather than anything here silently truncating one.
    pub created_by: String,
    /// `Updatable` — stamped by [`Repository::update`](crate::infrastructure::persistence::Repository::update);
    /// `NULL` until the first edit. Present here and absent from [`super::resource_key`]
    /// because a string is edited in place and an identifier is not (module docs).
    pub updated_on: Option<DateTimeUtc>,
    /// `Updatable` — the editing actor id; `NULL` until the first edit. `VARCHAR(64)`, as
    /// `created_by`.
    pub updated_by: Option<String>,
    /// `SoftDeletable` — `true` once the translation is retired. Defaults to `false`, and
    /// D16's unconditional filter is what removes a retired string from the catalogue with
    /// no statement anywhere naming this column (technical-spec §4, CLAUDE rule 5). Because
    /// `ux_resource_values_language_key` is partial, setting this frees the row's
    /// `(language_id, resource_key_id)` pair for a re-translation (module docs).
    pub is_deleted: bool,
    /// `SoftDeletable` — stamped with the retirement time on soft delete; `NULL` otherwise.
    pub deleted_on: Option<DateTimeUtc>,
}

/// Both foreign keys, declared — the first non-empty `Relation` in this codebase.
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    /// `fk_resource_values_language_id` → `languages(language_id)`. The locale side: many
    /// values per language, so this is the `belongs_to` end.
    #[sea_orm(
        belongs_to = "super::language::Entity",
        from = "Column::LanguageId",
        to = "super::language::Column::LanguageId",
        on_delete = "Restrict"
    )]
    Language,
    /// `fk_resource_values_resource_key_id` → `resource_keys(resource_key_id)`. The
    /// identifier side: many values per key, at most one live one per language.
    #[sea_orm(
        belongs_to = "super::resource_key::Entity",
        from = "Column::ResourceKeyId",
        to = "super::resource_key::Column::ResourceKeyId",
        on_delete = "Restrict"
    )]
    ResourceKey,
}

impl ActiveModelBehavior for ActiveModel {}

crate::impl_repository_entity! {
    Entity,
    soft_delete: (Column::IsDeleted, Column::DeletedOn),
    created:     (Column::CreatedOn, Column::CreatedBy),
    updated:     (Column::UpdatedOn, Column::UpdatedBy),
}
