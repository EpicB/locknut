//! The reference-data contract: the public category read and the administrator writes.

use async_trait::async_trait;

use crate::core::dtos::localization::LanguageSummary;
use crate::core::dtos::lookup::LookupSummary;
use crate::core::dtos::resource::ResourceKeyDetail;
use crate::core::language_code::LanguageCode;
use crate::core::lookup_type::LookupType;
use crate::core::settings::error::AppError;
use crate::core::translation::Translation;
use crate::infrastructure::persistence::DataTable;
use crate::web::middlewares::current_user::AdminActor;

/// Reference data: the public category read, and the administrator writes behind it
/// (reference-data-crud technical-spec §10). **Bare `§` references in this doc and in its methods
/// are to that spec**, not to the auth one that `IAuthService` and `IUserService` cite or the
/// i18n one that `ILocalizationService` cites.
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait IReferenceDataService: Send + Sync {
    /// Every live entry in one category, ordered by `name` then `lookup_id` (§5).
    ///
    /// # Errors
    /// [`AppError::Database`] (500) for a persistence fault. Nothing else: the input is already
    /// validated, no row has to exist, and no cache failure is visible from here (§8).
    async fn lookups(&self, category: &LookupType) -> Result<Vec<LookupSummary>, AppError>;

    /// Add one entry to a category, and return it as the client will see it (§6).
    ///
    /// # Errors
    /// [`AppError::Conflict`] (409) when the code is already live in that category;
    /// [`AppError::Database`] (500) for any other persistence fault.
    async fn create_lookup(
        &self,
        actor: &AdminActor,
        category: &LookupType,
        code: &str,
        name: &str,
    ) -> Result<LookupSummary, AppError>;

    /// Edit one entry's `code` and `name`, addressed by id (§6).
    ///
    /// # Errors
    /// [`AppError::NotFound`] (404) when no live row has that id; [`AppError::Conflict`] (409)
    /// when the new code is already live in the row's category; [`AppError::Database`] (500)
    /// otherwise.
    async fn update_lookup(
        &self,
        actor: &AdminActor,
        id: i64,
        code: &str,
        name: &str,
    ) -> Result<LookupSummary, AppError>;

    /// Retire one entry (§6).
    ///
    /// # Errors
    /// [`AppError::NotFound`] (404) when no live row has that id — including a row already
    /// retired, so a repeated delete is a 404 rather than a silent success;
    /// [`AppError::Database`] (500) for a persistence fault.
    async fn delete_lookup(&self, actor: &AdminActor, id: i64) -> Result<(), AppError>;

    /// Add one language, and return it as the client will see it (§6).
    ///
    /// # Errors
    /// [`AppError::Conflict`] (409) when a live language already has that code;
    /// [`AppError::Database`] (500) for any other persistence fault.
    async fn create_language(
        &self,
        actor: &AdminActor,
        code: &LanguageCode,
        name: &str,
        is_rtl: bool,
    ) -> Result<LanguageSummary, AppError>;

    /// Edit one language's display `name` and writing direction, addressed by `code` (§6).
    ///
    /// # Errors
    /// [`AppError::NotFound`] (404) when no live language has that code — a soft-deleted one is
    /// indistinguishable from one that never existed (D16, CLAUDE rule 5);
    /// [`AppError::Database`] (500) for a persistence fault. **No 409**: neither column this
    /// method writes is under a unique index, so there is nothing here to collide with.
    async fn update_language(
        &self,
        actor: &AdminActor,
        code: &LanguageCode,
        name: &str,
        is_rtl: bool,
    ) -> Result<LanguageSummary, AppError>;

    /// Retire one language (§6).
    ///
    /// # Errors
    /// [`AppError::NotFound`] (404) when no live language has that code, including one already
    /// retired; [`AppError::Database`] (500) for a persistence fault.
    async fn delete_language(
        &self,
        actor: &AdminActor,
        code: &LanguageCode,
    ) -> Result<(), AppError>;

    /// Make one language the default, clearing whichever language currently holds it (§6).
    ///
    /// # Errors
    /// [`AppError::NotFound`] (404) when no live language has that code; [`AppError::Conflict`]
    /// (409) when a concurrent transition leaves a second live default at the moment this one
    /// commits — the index refusing, translated, and the reason the pair is a transaction rather
    /// than two writes; [`AppError::Database`] (500) for a persistence fault.
    async fn set_default_language(
        &self,
        actor: &AdminActor,
        code: &LanguageCode,
    ) -> Result<(), AppError>;

    /// One page of resource keys with their live translations, ordered by `key` ascending (§5).
    ///
    /// # Errors
    /// [`AppError::Database`] (500) for a persistence fault. Nothing else: `search` is already
    /// bounded, the page size cannot be out of range because it is clamped rather than checked,
    /// and an empty page is a success.
    ///
    /// The `'s` lifetime is named rather than elided because `mockall` cannot elide a reference
    /// *nested* inside another type — `Option<&str>` needs the name, `&str` does not. It is the
    /// only method on any trait here that carries one, and it changes nothing about how the method
    /// is called.
    async fn list_resource_keys<'s>(
        &self,
        actor: &AdminActor,
        search: Option<&'s str>,
        page_index: u64,
        page_size: u64,
    ) -> Result<DataTable<ResourceKeyDetail>, AppError>;

    /// Add one resource key together with its translations, in a single transaction (§6).
    ///
    /// # Errors
    /// [`AppError::Validation`] (422) naming `lang` when a code is well-formed but names no live
    /// language — the one rejection on this path the database is needed to detect, and it happens
    /// before any row is written. The same 422 answers a body carrying **two entries that resolve
    /// to one language**, which is possible because `en` and `EN` fold to one
    /// [`LanguageCode`]: writing both would mean one of them silently winning, so neither is
    /// written. [`AppError::Conflict`] (409) when a live key already has that spelling, translated
    /// from `ux_resource_keys_key` with no pre-check (§6); reusing a *retired* key's spelling
    /// succeeds, because that index is partial over live rows. [`AppError::Database`] (500) for a
    /// persistence fault.
    async fn create_resource_key(
        &self,
        actor: &AdminActor,
        key: &str,
        translations: &[Translation],
    ) -> Result<ResourceKeyDetail, AppError>;

    /// Replace one key's whole translation set with `translations`, in a single transaction (§6).
    ///
    /// # Errors
    /// [`AppError::NotFound`] (404) when no live key has that id, including one already retired
    /// (D16). [`AppError::Validation`] (422) naming `lang` for a well-formed code that names no
    /// live language, or for two entries resolving to one language —
    /// [`create_resource_key`](IReferenceDataService::create_resource_key) has both arguments.
    /// [`AppError::Conflict`] (409) only under concurrency: two administrators replacing the same
    /// key's values can both see no live row for a language and both insert, and the index refuses
    /// the loser. **§14's error column for this endpoint does not list 409** — it is a state
    /// conflict rather than a bad request, and reporting it as a 500 would tell an administrator
    /// nothing they could act on (reported as a gap). [`AppError::Database`] (500) otherwise.
    async fn replace_resource_values(
        &self,
        actor: &AdminActor,
        id: i64,
        translations: &[Translation],
    ) -> Result<ResourceKeyDetail, AppError>;

    /// Retire one resource key (§6).
    ///
    /// # Errors
    /// [`AppError::NotFound`] (404) when no live key has that id — including one already retired,
    /// so a repeated delete is a 404 rather than a silent success; [`AppError::Database`] (500)
    /// for a persistence fault, including one raised by the live-language read that precedes the
    /// write, which therefore fails before anything is retired.
    async fn delete_resource_key(&self, actor: &AdminActor, id: i64) -> Result<(), AppError>;
}

/// Compile-time proof that [`IReferenceDataService`] is dyn-compatible (object-safe).
const _ASSERT_DYN: fn(&dyn IReferenceDataService) = |_| {};

#[cfg(test)]
#[path = "../../../../tests/core/services/general/reference_data.rs"]
mod tests;
