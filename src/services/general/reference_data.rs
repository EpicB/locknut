//! `ReferenceDataService` — the [`IReferenceDataService`] impl behind the reference-data reads
//! and writes (reference-data-crud technical-spec §5, §6, §7, §8, §10). **Bare `§` references in
//! this module are to that spec.**

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use async_trait::async_trait;
use sea_orm::sea_query::LikeExpr;
use sea_orm::{ColumnTrait, ConnectionTrait, IntoActiveModel, Set, SqlErr};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::core::dtos::localization::LanguageSummary;
use crate::core::dtos::lookup::LookupSummary;
use crate::core::dtos::resource::ResourceKeyDetail;
use crate::core::entities::{language, lookup, resource_key, resource_value};
use crate::core::language_code::{self, LanguageCode};
use crate::core::lookup_type::LookupType;
use crate::core::services::general::reference_data::IReferenceDataService;
use crate::core::settings::error::AppError;
use crate::core::settings::session::SessionContext;
use crate::core::translation::Translation;
use crate::infrastructure::persistence::{DataTable, Q, Repository, RepositoryFactory, UnitOfWork};
use crate::services::general::localization::{
    LANGUAGES_CACHE_KEY, RESOURCE_CACHE_TTL, resources_cache_key,
};
use crate::utilities::redis::RedisHandle;
use crate::web::middlewares::current_user::AdminActor;

/// The `read` field value on this module's own log lines. A static label rather than the key,
/// because the primitives already log *where* a failure happened through their own redacting
/// `namespace_of`, and nothing here should be a second, unguarded way for a key to reach a log
/// line. Shared by the get, the put and the forget of one read so they cannot drift into naming it
/// differently.
const LOOKUPS_READ: &str = "lookups";

/// The cache key holding `category`'s entries: `lookup:v1:{category}`.
fn lookups_cache_key(category: &LookupType) -> String {
    format!("lookup:v1:{category}")
}

/// The active model a create writes: the category, the code, the name, and nothing else (§6).
fn creation_model(category: &LookupType, code: &str, name: &str) -> lookup::ActiveModel {
    lookup::ActiveModel {
        lookup_type: Set(category.as_str().to_owned()),
        code: Set(code.to_owned()),
        name: Set(name.to_owned()),
        ..Default::default()
    }
}

/// The sparse active model an edit writes: the key, the two editable columns, and — critically —
/// **no `lookup_type`** (§6, §16 decision 4).
fn update_model(id: i64, code: &str, name: &str) -> lookup::ActiveModel {
    lookup::ActiveModel {
        lookup_id: Set(id),
        code: Set(code.to_owned()),
        name: Set(name.to_owned()),
        ..Default::default()
    }
}

/// The wire shape of a stored language (§12).
fn language_summary(model: language::Model) -> LanguageSummary {
    LanguageSummary {
        code: model.code,
        name: model.name,
        is_rtl: model.is_rtl,
        is_default: model.is_default,
    }
}

/// The active model a language create writes: the code, the name, the direction, and
/// **`is_default` forced to `false`** (§6, §16 decision 3).
fn language_creation_model(code: &LanguageCode, name: &str, is_rtl: bool) -> language::ActiveModel {
    language::ActiveModel {
        code: Set(code.as_str().to_owned()),
        name: Set(name.to_owned()),
        is_rtl: Set(is_rtl),
        is_default: Set(false),
        ..Default::default()
    }
}

/// The sparse active model a language edit writes: the key, the two editable columns, and —
/// critically — **neither `code` nor `is_default`** (§6, §16 decisions 3 and 4).
fn language_update_model(id: i64, name: &str, is_rtl: bool) -> language::ActiveModel {
    language::ActiveModel {
        language_id: Set(id),
        name: Set(name.to_owned()),
        is_rtl: Set(is_rtl),
        ..Default::default()
    }
}

/// The active model each half of a default transition writes: the key and the flag, nothing else.
fn default_flag_model(id: i64, is_default: bool) -> language::ActiveModel {
    language::ActiveModel {
        language_id: Set(id),
        is_default: Set(is_default),
        ..Default::default()
    }
}

/// What [`ReferenceDataService::set_default_language`] did, which decides whether there is anything
/// to invalidate.
#[derive(Debug, PartialEq, Eq)]
enum DefaultTransition {
    /// The nominated language already held the flag. **No statement was issued**, so no cached
    /// body can be stale and the forget is skipped — a skip that is a consequence of writing
    /// nothing, not an optimization applied to a write.
    Unchanged,
    /// The flag moved. `i18n:v1:langs` describes the old state and must be forgotten.
    Moved,
}

/// The live language with that `code`, or [`AppError::NotFound`] (§6).
async fn live_language<C: ConnectionTrait>(
    repository: &Repository<language::Entity, C>,
    code: &LanguageCode,
) -> Result<language::Model, AppError> {
    repository
        .get_single(Q::<language::Entity>::new().filter(language::Column::Code.eq(code.as_str())))
        .await?
        .ok_or(AppError::NotFound)
}

/// The character the `ESCAPE` clause names, and the one [`key_search_pattern`] escapes with (§5).
const LIKE_ESCAPE: char = '\\';

/// The `LIKE` pattern for a `search` term, with every wildcard in it neutralised (§5, security §6
/// \[HARD\]).
fn key_search_pattern(term: &str) -> String {
    let mut pattern = String::with_capacity(term.len() + 2);
    pattern.push('%');

    for character in term.chars() {
        if character == LIKE_ESCAPE || character == '%' || character == '_' {
            pattern.push(LIKE_ESCAPE);
        }
        pattern.push(character);
    }

    pattern.push('%');
    pattern
}

/// The live languages, indexed both ways, read once per operation that needs them (§6, §7).
struct LiveLanguages {
    /// Code → `language_id`. Keyed by the lowercased `&str` a [`LanguageCode`] yields rather than
    /// by the newtype, which derives no `Hash` — deliberately, so it cannot be used as a map key
    /// without someone deciding which of its two representations is being keyed on.
    by_code: HashMap<String, i64>,
    /// `language_id` → code. A [`BTreeMap`] so iteration is in id order and therefore
    /// deterministic: [`IReferenceDataService::delete_resource_key`] forgets one key per live
    /// language in a loop over this, and a hash seed deciding the order would make the assertion
    /// on that loop flaky rather than protective.
    by_id: BTreeMap<i64, LanguageCode>,
}

impl LiveLanguages {
    /// The `language_id` a validated code names, or `None` when no live language has it — which is
    /// the 422 in [`resolve_translations`].
    fn id_of(&self, code: &LanguageCode) -> Option<i64> {
        self.by_code.get(code.as_str()).copied()
    }

    /// The code a `language_id` names, or `None` when that language is not live.
    fn code_of(&self, language_id: i64) -> Option<&LanguageCode> {
        self.by_id.get(&language_id)
    }

    /// Every live code, in `language_id` order — the delete path's invalidation set (§7).
    fn codes(&self) -> impl Iterator<Item = &LanguageCode> {
        self.by_id.values()
    }
}

/// Read every live language and index it both ways (§6).
async fn live_languages<C: ConnectionTrait>(
    repository: &Repository<language::Entity, C>,
) -> Result<LiveLanguages, AppError> {
    let rows = repository.get_list(Q::<language::Entity>::new()).await?;

    let mut by_code = HashMap::with_capacity(rows.len());
    let mut by_id = BTreeMap::new();

    for row in rows {
        match LanguageCode::parse(&row.code) {
            Ok(code) => {
                by_code.insert(code.as_str().to_owned(), row.language_id);
                by_id.insert(row.language_id, code);
            }
            Err(_) => tracing::warn!(
                language_id = row.language_id,
                "a stored language code did not re-validate, so it was left out of translation \
                 resolution and out of the invalidation set; the operation itself continues. The \
                 row predates the validator or was edited outside the API"
            ),
        }
    }

    Ok(LiveLanguages { by_code, by_id })
}

/// The rejection both translation-entry failures share: 422, naming `lang` (§6, Amendment 2 §C.4).
fn rejected_language() -> AppError {
    AppError::Validation {
        fields: vec![language_code::FIELD],
    }
}

/// Resolve every entry's language to a live `language_id`, or fail **before the first write** (§6).
///
/// # Errors
/// [`AppError::Validation`] naming `lang` for a code that is well-formed but names no live
/// language, and for a second entry resolving to a language already seen.
fn resolve_translations<'a>(
    languages: &LiveLanguages,
    translations: &'a [Translation],
) -> Result<Vec<(i64, &'a str)>, AppError> {
    let mut resolved = Vec::with_capacity(translations.len());
    let mut seen = HashSet::with_capacity(translations.len());

    for entry in translations {
        let language_id = languages.id_of(&entry.lang).ok_or_else(rejected_language)?;

        if !seen.insert(language_id) {
            return Err(rejected_language());
        }

        resolved.push((language_id, entry.value.as_str()));
    }

    Ok(resolved)
}

/// The **union** §7's replace row requires: the body's languages and the ones that had a live
/// value before the call.
fn affected_languages(
    resolved: &[(i64, &str)],
    existing: &[resource_value::Model],
    languages: &LiveLanguages,
) -> Vec<LanguageCode> {
    let mut affected: BTreeSet<i64> = resolved
        .iter()
        .map(|(language_id, _)| *language_id)
        .collect();
    affected.extend(existing.iter().map(|row| row.language_id));

    affected
        .iter()
        .filter_map(|language_id| languages.code_of(*language_id).cloned())
        .collect()
}

/// The response body for a write, built from the body that was just written (§12).
fn detail_of(id: i64, key: String, translations: &[Translation]) -> ResourceKeyDetail {
    ResourceKeyDetail {
        id,
        key,
        values: translations
            .iter()
            .map(|entry| (entry.lang.as_str().to_owned(), entry.value.clone()))
            .collect(),
    }
}

/// Attach each page row's live translations, keyed by language code (§5).
fn assemble_details(
    keys: Vec<resource_key::Model>,
    values: Vec<resource_value::Model>,
    languages: &LiveLanguages,
) -> Vec<ResourceKeyDetail> {
    let mut by_key: HashMap<i64, BTreeMap<String, String>> = HashMap::new();

    for value in values {
        if let Some(code) = languages.code_of(value.language_id) {
            by_key
                .entry(value.resource_key_id)
                .or_default()
                .insert(code.as_str().to_owned(), value.value);
        }
    }

    keys.into_iter()
        .map(|row| ResourceKeyDetail {
            id: row.resource_key_id,
            values: by_key.remove(&row.resource_key_id).unwrap_or_default(),
            key: row.key,
        })
        .collect()
}

/// The active model for a new resource key (§6).
fn key_creation_model(key: &str) -> resource_key::ActiveModel {
    resource_key::ActiveModel {
        key: Set(key.to_owned()),
        ..Default::default()
    }
}

/// The active model for a new translation (§6).
fn value_creation_model(
    resource_key_id: i64,
    language_id: i64,
    value: &str,
) -> resource_value::ActiveModel {
    resource_value::ActiveModel {
        resource_key_id: Set(resource_key_id),
        language_id: Set(language_id),
        value: Set(value.to_owned()),
        ..Default::default()
    }
}

/// The sparse active model an in-place replace writes: the primary key, the text, and **neither
/// foreign key** (§6).
fn value_update_model(resource_value_id: i64, value: &str) -> resource_value::ActiveModel {
    resource_value::ActiveModel {
        resource_value_id: Set(resource_value_id),
        value: Set(value.to_owned()),
        ..Default::default()
    }
}

/// The live resource key with that id, or [`AppError::NotFound`] (§6).
async fn live_key<C: ConnectionTrait>(
    repository: &Repository<resource_key::Entity, C>,
    id: i64,
) -> Result<resource_key::Model, AppError> {
    repository
        .get_single(
            Q::<resource_key::Entity>::new().filter(resource_key::Column::ResourceKeyId.eq(id)),
        )
        .await?
        .ok_or(AppError::NotFound)
}

/// The reference-data service: the pool factory, and the process cache handle.
pub struct ReferenceDataService {
    /// The pool factory. Every operation builds a fresh repository from it — against an anonymous
    /// session for the public read, against the actor's for a write — so persistence is reached
    /// only through `Repository<E>` (CLAUDE rule 7).
    db: RepositoryFactory,
    /// The one cache handle the process owns. `Arc`-backed and cheap to clone; it connects lazily
    /// and tolerates an unreachable server, so holding it costs nothing at boot and an outage
    /// surfaces as a fail-open miss on the read and a fail-open no-op on the invalidation (§8).
    cache: RedisHandle,
}

impl ReferenceDataService {
    /// Build the service over the pool factory and the process cache handle.
    #[must_use]
    pub fn new(db: RepositoryFactory, cache: RedisHandle) -> Self {
        Self { db, cache }
    }

    /// Read `key` and parse the body it holds, treating **anything** other than a usable entry as
    /// a miss.
    async fn cached_body<T: DeserializeOwned>(&self, key: &str, read: &'static str) -> Option<T> {
        let body = self.cache.cached_get(key).await?;

        match serde_json::from_str::<T>(&body) {
            Ok(parsed) => Some(parsed),
            Err(error) => {
                tracing::warn!(
                    read,
                    error = %error,
                    "a cached body did not parse into the current response shape; rebuilding \
                     from the source of truth. If this follows a deploy, the v1 key segment \
                     needed bumping"
                );
                None
            }
        }
    }

    /// Serialize `body` and store it at `key` for [`RESOURCE_CACHE_TTL`], swallowing every
    /// failure. The twin of `LocalizationService::put_body`; see [`cached_body`](Self::cached_body)
    /// for why it is a copy.
    async fn put_body<T: Serialize>(&self, key: &str, body: &T, read: &'static str) {
        match serde_json::to_string(body) {
            Ok(serialized) => {
                self.cache
                    .cached_put(key, &serialized, RESOURCE_CACHE_TTL)
                    .await
            }
            Err(error) => {
                tracing::warn!(
                    read,
                    error = %error,
                    "a response body could not be serialized for the cache; it was served but \
                     not stored"
                );
            }
        }
    }

    /// Discard the cached body of the category the **stored row** belongs to (§7).
    async fn forget_category(&self, stored_category: &str, lookup_id: i64) {
        match LookupType::parse(stored_category) {
            Ok(category) => {
                self.cache
                    .cached_forget(&lookups_cache_key(&category))
                    .await
            }
            Err(_) => {
                tracing::warn!(
                    read = LOOKUPS_READ,
                    lookup_id,
                    "a stored lookup category did not re-validate, so its cached entry was not \
                     discarded; the write itself committed. The row predates the validator or was \
                     edited outside the API"
                );
            }
        }
    }

    /// Move the default flag onto `code`, inside `uow` (§6).
    async fn retarget_default(
        uow: &UnitOfWork,
        session: &SessionContext,
        code: &LanguageCode,
    ) -> Result<DefaultTransition, AppError> {
        let repository = uow.repository::<language::Entity>(session);

        let nominee = live_language(&repository, code).await?;

        let current = repository
            .get_single(Q::<language::Entity>::new().filter(language::Column::IsDefault.eq(true)))
            .await?;

        match current {
            Some(current) if current.language_id == nominee.language_id => {
                return Ok(DefaultTransition::Unchanged);
            }
            Some(current) => {
                repository
                    .update(default_flag_model(current.language_id, false))
                    .await?;
            }
            None => {}
        }

        repository
            .update(default_flag_model(nominee.language_id, true))
            .await
            .map_err(map_unique_violation)?;

        Ok(DefaultTransition::Moved)
    }

    /// Insert the key and its translations inside `uow` (§6).
    async fn insert_key_with_values(
        uow: &UnitOfWork,
        session: &SessionContext,
        key: &str,
        translations: &[Translation],
    ) -> Result<ResourceKeyDetail, AppError> {
        let languages = live_languages(&uow.repository::<language::Entity>(session)).await?;
        let resolved = resolve_translations(&languages, translations)?;

        let created = uow
            .repository::<resource_key::Entity>(session)
            .add(key_creation_model(key))
            .await
            .map_err(map_unique_violation)?;

        uow.repository::<resource_value::Entity>(session)
            .add_range(
                resolved
                    .iter()
                    .map(|(language_id, value)| {
                        value_creation_model(created.resource_key_id, *language_id, value)
                    })
                    .collect(),
            )
            .await
            .map_err(map_unique_violation)?;

        Ok(detail_of(
            created.resource_key_id,
            created.key,
            translations,
        ))
    }

    /// Make `translations` the key's live set inside `uow`, and report which catalogues changed
    /// (§6 steps 1–5, §7).
    async fn rewrite_values(
        uow: &UnitOfWork,
        session: &SessionContext,
        id: i64,
        translations: &[Translation],
    ) -> Result<(ResourceKeyDetail, Vec<LanguageCode>), AppError> {
        let stored = live_key(&uow.repository::<resource_key::Entity>(session), id).await?;

        let languages = live_languages(&uow.repository::<language::Entity>(session)).await?;
        let resolved = resolve_translations(&languages, translations)?;

        let repository = uow.repository::<resource_value::Entity>(session);
        let existing = repository
            .get_list(
                Q::<resource_value::Entity>::new()
                    .filter(resource_value::Column::ResourceKeyId.eq(stored.resource_key_id)),
            )
            .await?;

        let invalidate = affected_languages(&resolved, &existing, &languages);

        let mut current: BTreeMap<i64, resource_value::Model> = existing
            .into_iter()
            .map(|row| (row.language_id, row))
            .collect();

        for (language_id, value) in &resolved {
            match current.remove(language_id) {
                Some(row) => {
                    repository
                        .update(value_update_model(row.resource_value_id, value))
                        .await?;
                }
                None => {
                    repository
                        .add(value_creation_model(
                            stored.resource_key_id,
                            *language_id,
                            value,
                        ))
                        .await
                        .map_err(map_unique_violation)?;
                }
            }
        }

        for (_, row) in current {
            repository.delete(row.into_active_model(), false).await?;
        }

        Ok((
            detail_of(stored.resource_key_id, stored.key, translations),
            invalidate,
        ))
    }
}

#[async_trait]
impl IReferenceDataService for ReferenceDataService {
    async fn lookups(&self, category: &LookupType) -> Result<Vec<LookupSummary>, AppError> {
        let key = lookups_cache_key(category);

        if let Some(cached) = self
            .cached_body::<Vec<LookupSummary>>(&key, LOOKUPS_READ)
            .await
        {
            return Ok(cached);
        }

        let session = SessionContext::anonymous();

        let entries: Vec<LookupSummary> = self
            .db
            .repository::<lookup::Entity>(&session)
            .get_list(
                Q::<lookup::Entity>::new()
                    .filter(lookup::Column::LookupType.eq(category.as_str()))
                    .order_asc(lookup::Column::Name)
                    .order_asc(lookup::Column::LookupId),
            )
            .await?
            .into_iter()
            .map(LookupSummary::from)
            .collect();

        self.put_body(&key, &entries, LOOKUPS_READ).await;

        Ok(entries)
    }

    async fn create_lookup(
        &self,
        actor: &AdminActor,
        category: &LookupType,
        code: &str,
        name: &str,
    ) -> Result<LookupSummary, AppError> {
        let session = actor.session();

        let created = self
            .db
            .repository::<lookup::Entity>(&session)
            .add(creation_model(category, code, name))
            .await
            .map_err(map_unique_violation)?;

        self.cache.cached_forget(&lookups_cache_key(category)).await;

        Ok(created.into())
    }

    async fn update_lookup(
        &self,
        actor: &AdminActor,
        id: i64,
        code: &str,
        name: &str,
    ) -> Result<LookupSummary, AppError> {
        let session = actor.session();
        let repository = self.db.repository::<lookup::Entity>(&session);

        let stored = repository
            .get_single(Q::<lookup::Entity>::new().filter(lookup::Column::LookupId.eq(id)))
            .await?
            .ok_or(AppError::NotFound)?;

        let category = stored.lookup_type.clone();

        let updated = repository
            .update(update_model(stored.lookup_id, code, name))
            .await
            .map_err(map_unique_violation)?;

        self.forget_category(&category, updated.lookup_id).await;

        Ok(updated.into())
    }

    async fn delete_lookup(&self, actor: &AdminActor, id: i64) -> Result<(), AppError> {
        let session = actor.session();
        let repository = self.db.repository::<lookup::Entity>(&session);

        let stored = repository
            .get_single(Q::<lookup::Entity>::new().filter(lookup::Column::LookupId.eq(id)))
            .await?
            .ok_or(AppError::NotFound)?;

        let category = stored.lookup_type.clone();
        let lookup_id = stored.lookup_id;

        repository.delete(stored.into_active_model(), false).await?;

        self.forget_category(&category, lookup_id).await;

        Ok(())
    }

    async fn create_language(
        &self,
        actor: &AdminActor,
        code: &LanguageCode,
        name: &str,
        is_rtl: bool,
    ) -> Result<LanguageSummary, AppError> {
        let session = actor.session();

        let created = self
            .db
            .repository::<language::Entity>(&session)
            .add(language_creation_model(code, name, is_rtl))
            .await
            .map_err(map_unique_violation)?;

        self.cache.cached_forget(LANGUAGES_CACHE_KEY).await;

        Ok(language_summary(created))
    }

    async fn update_language(
        &self,
        actor: &AdminActor,
        code: &LanguageCode,
        name: &str,
        is_rtl: bool,
    ) -> Result<LanguageSummary, AppError> {
        let session = actor.session();
        let repository = self.db.repository::<language::Entity>(&session);

        let stored = live_language(&repository, code).await?;

        let updated = repository
            .update(language_update_model(stored.language_id, name, is_rtl))
            .await?;

        self.cache.cached_forget(LANGUAGES_CACHE_KEY).await;

        Ok(language_summary(updated))
    }

    async fn delete_language(
        &self,
        actor: &AdminActor,
        code: &LanguageCode,
    ) -> Result<(), AppError> {
        let session = actor.session();
        let repository = self.db.repository::<language::Entity>(&session);

        let stored = live_language(&repository, code).await?;

        repository.delete(stored.into_active_model(), false).await?;

        self.cache.cached_forget(LANGUAGES_CACHE_KEY).await;
        self.cache.cached_forget(&resources_cache_key(code)).await;

        Ok(())
    }

    async fn set_default_language(
        &self,
        actor: &AdminActor,
        code: &LanguageCode,
    ) -> Result<(), AppError> {
        let session = actor.session();

        let uow = self.db.begin_transaction().await?;

        let transition = match Self::retarget_default(&uow, &session, code).await {
            Ok(transition) => {
                uow.save_changes().await?;
                transition
            }
            Err(err) => {
                uow.rollback().await?;
                return Err(err);
            }
        };

        if transition == DefaultTransition::Moved {
            self.cache.cached_forget(LANGUAGES_CACHE_KEY).await;
        }

        Ok(())
    }

    async fn list_resource_keys<'s>(
        &self,
        actor: &AdminActor,
        search: Option<&'s str>,
        page_index: u64,
        page_size: u64,
    ) -> Result<DataTable<ResourceKeyDetail>, AppError> {
        let session = actor.session();

        let mut query = Q::<resource_key::Entity>::new()
            .order_asc(resource_key::Column::Key)
            .page(page_index, page_size);

        if let Some(term) = search {
            query = query.filter(
                resource_key::Column::Key
                    .like(LikeExpr::new(key_search_pattern(term)).escape(LIKE_ESCAPE)),
            );
        }

        let page = self
            .db
            .repository::<resource_key::Entity>(&session)
            .get_data_table::<resource_key::Model>(query)
            .await?;

        if page.data.is_empty() {
            return Ok(DataTable {
                data: Vec::new(),
                total_count: page.total_count,
            });
        }

        let values = self
            .db
            .repository::<resource_value::Entity>(&session)
            .get_list(
                Q::<resource_value::Entity>::new().filter(
                    resource_value::Column::ResourceKeyId
                        .is_in(page.data.iter().map(|row| row.resource_key_id)),
                ),
            )
            .await?;

        let languages = live_languages(&self.db.repository::<language::Entity>(&session)).await?;

        Ok(DataTable {
            data: assemble_details(page.data, values, &languages),
            total_count: page.total_count,
        })
    }

    async fn create_resource_key(
        &self,
        actor: &AdminActor,
        key: &str,
        translations: &[Translation],
    ) -> Result<ResourceKeyDetail, AppError> {
        let session = actor.session();

        let uow = self.db.begin_transaction().await?;

        let detail = match Self::insert_key_with_values(&uow, &session, key, translations).await {
            Ok(detail) => {
                uow.save_changes().await?;
                detail
            }
            Err(err) => {
                uow.rollback().await?;
                return Err(err);
            }
        };

        for entry in translations {
            self.cache
                .cached_forget(&resources_cache_key(&entry.lang))
                .await;
        }

        Ok(detail)
    }

    async fn replace_resource_values(
        &self,
        actor: &AdminActor,
        id: i64,
        translations: &[Translation],
    ) -> Result<ResourceKeyDetail, AppError> {
        let session = actor.session();

        let uow = self.db.begin_transaction().await?;

        let (detail, invalidate) =
            match Self::rewrite_values(&uow, &session, id, translations).await {
                Ok(outcome) => {
                    uow.save_changes().await?;
                    outcome
                }
                Err(err) => {
                    uow.rollback().await?;
                    return Err(err);
                }
            };

        for code in &invalidate {
            self.cache.cached_forget(&resources_cache_key(code)).await;
        }

        Ok(detail)
    }

    async fn delete_resource_key(&self, actor: &AdminActor, id: i64) -> Result<(), AppError> {
        let session = actor.session();
        let repository = self.db.repository::<resource_key::Entity>(&session);

        let stored = live_key(&repository, id).await?;

        let languages = live_languages(&self.db.repository::<language::Entity>(&session)).await?;

        repository.delete(stored.into_active_model(), false).await?;

        for code in languages.codes() {
            self.cache.cached_forget(&resources_cache_key(code)).await;
        }

        Ok(())
    }
}

/// Translate a uniqueness collision to [`AppError::Conflict`], leaving every other error
/// untouched.
fn map_unique_violation(err: AppError) -> AppError {
    if let AppError::Database(ref db_err) = err
        && let Some(SqlErr::UniqueConstraintViolation(_)) = db_err.sql_err()
    {
        return AppError::Conflict;
    }
    err
}

#[cfg(test)]
#[path = "../../../tests/services/general/reference_data.rs"]
mod tests;
