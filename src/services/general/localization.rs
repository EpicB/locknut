//! `LocalizationService` — the [`ILocalizationService`] impl behind the two public i18n reads
//! (db-driven-i18n technical-spec §4, §5, §8). **Bare `§` references in this module are to that
//! spec.**

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use async_trait::async_trait;
use sea_orm::{ColumnTrait, FromQueryResult};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::core::dtos::localization::LanguageSummary;
use crate::core::entities::{language, resource_key, resource_value};
use crate::core::language_code::LanguageCode;
use crate::core::services::general::localization::ILocalizationService;
use crate::core::settings::error::AppError;
use crate::core::settings::session::SessionContext;
use crate::infrastructure::persistence::{Q, RepositoryFactory};
use crate::utilities::redis::RedisHandle;

/// The language-list body's key. No variable part at all — the endpoint takes no parameters (§9),
/// so there is one entry for the whole process.
pub(crate) const LANGUAGES_CACHE_KEY: &str = "i18n:v1:langs";

/// How long a cached body lives (§5).
pub(crate) const RESOURCE_CACHE_TTL: Duration = Duration::from_secs(300);

/// The `read` field value on this module's own log lines for the language list.
const LANGUAGES_READ: &str = "languages";

/// The `read` field value for one language's catalogue. As [`LANGUAGES_READ`], and it carries no
/// code: the label names the *read*, never its subject.
const RESOURCES_READ: &str = "resources";

/// The cache key holding `code`'s catalogue body: `i18n:v1:res:{code}`.
pub(crate) fn resources_cache_key(code: &LanguageCode) -> String {
    format!("i18n:v1:res:{code}")
}

/// §4 read 2's projection: every live key's id and the identifier client code looks up.
#[derive(Debug, FromQueryResult)]
struct KeyRow {
    resource_key_id: i64,
    key: String,
}

/// §4 read 3's projection: one language's live translations, addressed by the key they belong to.
#[derive(Debug, FromQueryResult)]
struct ValueRow {
    resource_key_id: i64,
    value: String,
}

/// The localization service: the pool factory, and the process cache handle.
pub struct LocalizationService {
    /// The pool factory. Every read builds a fresh repository from it against an anonymous
    /// session, so persistence is reached only through `Repository<E>` (CLAUDE rule 7).
    db: RepositoryFactory,
    /// The one cache handle the process owns. `Arc`-backed and cheap to clone; it connects
    /// lazily and tolerates an unreachable server, so holding it costs nothing at boot and an
    /// outage surfaces as a fail-open miss (§6).
    cache: RedisHandle,
}

impl LocalizationService {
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
    /// failure.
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
}

#[async_trait]
impl ILocalizationService for LocalizationService {
    async fn languages(&self) -> Result<Vec<LanguageSummary>, AppError> {
        if let Some(cached) = self
            .cached_body::<Vec<LanguageSummary>>(LANGUAGES_CACHE_KEY, LANGUAGES_READ)
            .await
        {
            return Ok(cached);
        }

        let session = SessionContext::anonymous();

        let languages = self
            .db
            .repository::<language::Entity>(&session)
            .get_list_as::<LanguageSummary>(
                Q::<language::Entity>::new().order_asc(language::Column::Code),
            )
            .await?;

        self.put_body(LANGUAGES_CACHE_KEY, &languages, LANGUAGES_READ)
            .await;

        Ok(languages)
    }

    async fn resources(&self, code: &LanguageCode) -> Result<BTreeMap<String, String>, AppError> {
        let key = resources_cache_key(code);

        if let Some(cached) = self
            .cached_body::<BTreeMap<String, String>>(&key, RESOURCES_READ)
            .await
        {
            return Ok(cached);
        }

        let session = SessionContext::anonymous();

        let language = self
            .db
            .repository::<language::Entity>(&session)
            .get_single(
                Q::<language::Entity>::new().filter(language::Column::Code.eq(code.as_str())),
            )
            .await?
            .ok_or(AppError::NotFound)?;

        let keys = self
            .db
            .repository::<resource_key::Entity>(&session)
            .get_list_as::<KeyRow>(Q::<resource_key::Entity>::new())
            .await?;

        let values = self
            .db
            .repository::<resource_value::Entity>(&session)
            .get_list_as::<ValueRow>(
                Q::<resource_value::Entity>::new()
                    .filter(resource_value::Column::LanguageId.eq(language.language_id)),
            )
            .await?;

        let catalogue = join_catalogue(keys, values);

        self.put_body(&key, &catalogue, RESOURCES_READ).await;

        Ok(catalogue)
    }
}

/// §4's in-memory join: the flat identifier → text map the catalogue endpoint serves.
fn join_catalogue(keys: Vec<KeyRow>, values: Vec<ValueRow>) -> BTreeMap<String, String> {
    let identifiers: HashMap<i64, String> = keys
        .into_iter()
        .map(|row| (row.resource_key_id, row.key))
        .collect();

    values
        .into_iter()
        .filter_map(|row| {
            identifiers
                .get(&row.resource_key_id)
                .map(|key| (key.clone(), row.value))
        })
        .collect()
}

#[cfg(test)]
#[path = "../../../tests/services/general/localization.rs"]
mod tests;
