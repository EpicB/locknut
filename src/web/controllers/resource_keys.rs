//! Resource keys over HTTP: the four administrator routes that make the localization catalogue
//! editable (reference-data-crud technical-spec §5, §6, §9, §12, §13, §14, and Amendment 2 §C,
//! §F, §G). **Bare `§` references in this module are to that spec**, not to the i18n one
//! `controllers/localization.rs` cites — both documents have a §12 and a §14 and they are about
//! different things.

use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;

use super::{docs, validated, validated_query};
use crate::core::dtos::page::Page;
use crate::core::dtos::resource::{
    CreateResourceKeyRequest, ReplaceTranslationsRequest, ResourceKeyDetail, ResourceKeyQuery,
    TranslationInput,
};
use crate::core::language_code::{self, LanguageCode};
use crate::core::services::general::reference_data::IReferenceDataService;
use crate::core::settings::error::AppError;
use crate::core::translation::Translation;
use crate::web::middlewares::current_user::{AdminActor, CurrentUser};

/// The name of the path parameter the two by-id routes address a row with, and the only field
/// name [`resource_key_id`]'s rejection reports.
const ID_FIELD: &str = "id";

/// Turns the `{id}` path segment into the `i64` the service addresses a key by (§16 decision 5),
/// or a 422 naming `id`.
///
/// # Errors
/// [`AppError::Validation`] naming `id`. The segment itself goes nowhere: it reaches neither the
/// response body nor a log line.
fn resource_key_id(raw: &str) -> Result<i64, AppError> {
    raw.parse().map_err(|_| AppError::Validation {
        fields: vec![ID_FIELD],
    })
}

/// Turns a request body's translation entries into the validated pairs the service takes
/// (Amendment 2 §C, §E, §G) — **the whole list, before any of it is written**.
///
/// # Errors
/// [`AppError::Validation`] naming `lang`, for either cause. Neither the rejected tag nor the
/// duplicated one reaches the response body or a log line.
fn translations(entries: Vec<TranslationInput>) -> Result<Vec<Translation>, AppError> {
    let parsed = entries
        .into_iter()
        .map(|entry| {
            Ok(Translation {
                lang: LanguageCode::parse(&entry.lang)?,
                value: entry.value,
            })
        })
        .collect::<Result<Vec<Translation>, AppError>>()?;

    let mut seen = HashSet::with_capacity(parsed.len());
    if parsed
        .iter()
        .any(|translation| !seen.insert(translation.lang.as_str()))
    {
        return Err(AppError::Validation {
            fields: vec![language_code::FIELD],
        });
    }

    Ok(parsed)
}

/// `GET /api/admin/resource-keys` — one page of keys with their live translations.
///
/// 200 with `{ data, totalCount }` on success (§14); 422 for a query string that fails §12; 401
/// and 403 from the two guards. No 404: a page past the end is an empty `data` with a truthful
/// `totalCount`, because "there is nothing on page nine hundred" is an answer rather than an
/// error.
///
/// **The only read in this slice behind a guard, and the only one not cached** (§5). Its whole
/// purpose is to show the current state to somebody about to change it, and a cached editing
/// screen is a cache read stale by exactly the person who cannot tolerate it. So unlike
/// `GET /api/resources/{lang}` next door, nothing here is served from Redis and nothing
/// invalidates it.
///
/// **`pageSize` is clamped and never rejected** (§12, security §5 \[HARD\]). The clamp is
/// `Q::page`'s, inside the service; this handler passes the number through unexamined, and
/// [`ResourceKeyQuery`] deliberately carries no `range` rule. A 422 here would teach a client to
/// retry a request the server was happy to serve.
///
/// **The order is the server's and fixed** — `key` ascending (§5, §10). There is no
/// `sortingColumn` parameter, `resource_key` declares no `sortable:` allowlist that could admit
/// one, and [`ResourceKeyQuery`]'s `deny_unknown_fields` turns a ported client's attempt into a
/// 422 rather than a 200 in an order it did not ask for (CLAUDE rule 8, D14).
///
/// The [`Page`] wrapper is applied here rather than in the service, because `DataTable` is the
/// read's result and `Page` is the response — `persistence/` stays ignorant of the wire (code-style §12).
///
/// # Errors
/// [`AppError::Forbidden`] (403) for a caller who is not an administrator;
/// [`AppError::Validation`] (422) for a malformed or over-long query string, produced before the
/// service; [`AppError::Database`] (500 `INTERNAL`) for a persistence fault, logged and never
/// rendered (code-style §3).
#[utoipa::path(
    get,
    path = "/api/admin/resource-keys",
    tag = "resource-keys",
    summary = "Browse the translation catalogue",
    description = "One page of keys, each with every translation it currently has. \
        `search` matches against the key. `pageIndex` is zero-based and `pageSize` is \
        clamped to a ceiling, so asking for a larger page silently gets the ceiling rather \
        than an error. A page past the end is an empty `data` array and a 200, with \
        `totalCount` still reporting every matching key.",
    security(("bearerAuth" = [])),
    params(ResourceKeyQuery),
    responses(
        (status = 200, description = "One page of keys with their translations.", body = Page<ResourceKeyDetail>),
        (status = 401, response = docs::Unauthorized),
        (status = 403, response = docs::Forbidden),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn list_resource_keys(
    current: CurrentUser,
    State(reference_data): State<Arc<dyn IReferenceDataService>>,
    query: Result<Query<ResourceKeyQuery>, QueryRejection>,
) -> Result<Json<Page<ResourceKeyDetail>>, AppError> {
    let actor = AdminActor::elevate(&current)?;
    let query = validated_query(query)?;

    let table = reference_data
        .list_resource_keys(
            &actor,
            query.search.as_deref(),
            query.page_index,
            query.page_size,
        )
        .await?;

    Ok(Json(table.into()))
}

/// `POST /api/admin/resource-keys` — add an identifier together with its translations.
///
/// **201** with the created key on success (§14); 422 for a body that fails §12, for a malformed
/// language tag, for two entries naming one language, or for a well-formed tag naming no live
/// language; 409 `CONFLICT` when a live key already has that spelling; 401 and 403 from the two
/// guards.
///
/// 201 rather than 200 because a new row now exists at an address the body carries — the `id` the
/// client will `PUT` and `DELETE` by. `Location` is deliberately absent: there is no
/// `GET /api/admin/resource-keys/{id}` to point at (§14), and a header naming a route that answers
/// 404 is worse than no header.
///
/// **The key and its strings arrive together** (§6): the service writes both halves in one
/// `UnitOfWork`, so a failure anywhere leaves no bare key visible to every client of
/// `GET /api/resources/{lang}`.
///
/// **The collision is the database's answer, not a pre-check** (§6). No `SELECT` runs first: the
/// partial unique index `ux_resource_keys_key` is the authority, the service translates its
/// violation into [`AppError::Conflict`], and no constraint name reaches the body. Reusing a
/// *retired* key's spelling therefore succeeds, because that index is partial over live rows.
///
/// The `key` is **not** folded, here or anywhere: it is matched by exact equality against a
/// literal in the SPA's source, so lower-casing it would store a key no client can look up (§12,
/// and the entity module doc). That is the deliberate opposite of `dtos/lookup.rs`'s `code`, which
/// folds as it deserializes.
///
/// # Errors
/// [`AppError::Forbidden`] (403); [`AppError::Validation`] (422) — from [`validated`] for a bound,
/// from [`translations`] for a tag or a duplicate, or from the service for a code naming no live
/// language, and in all four cases before any row is written; [`AppError::Conflict`] (409);
/// [`AppError::Database`] (500).
#[utoipa::path(
    post,
    path = "/api/admin/resource-keys",
    tag = "resource-keys",
    summary = "Create a key with its first translations",
    description = "The key and its translations arrive together, so a key never exists \
        with nothing behind it. Every language named in `values` must be a live \
        language, and naming the same language twice is rejected rather than resolved to \
        the last one. A key that already exists is a 409.",
    security(("bearerAuth" = [])),
    request_body(content = CreateResourceKeyRequest, description = "The key and one translation per language."),
    responses(
        (status = 201, description = "The key and its translations were created.", body = ResourceKeyDetail),
        (status = 401, response = docs::Unauthorized),
        (status = 403, response = docs::Forbidden),
        (status = 409, response = docs::Conflict),
        (status = 413, response = docs::PayloadTooLarge),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn create_resource_key(
    current: CurrentUser,
    State(reference_data): State<Arc<dyn IReferenceDataService>>,
    body: Result<Json<CreateResourceKeyRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<ResourceKeyDetail>), AppError> {
    let actor = AdminActor::elevate(&current)?;
    let request = validated(body)?;
    let CreateResourceKeyRequest { key, values } = request;
    let translations = translations(values.0)?;

    let created = reference_data
        .create_resource_key(&actor, &key, &translations)
        .await?;

    Ok((StatusCode::CREATED, Json(created)))
}

/// `PUT /api/admin/resource-keys/{id}/values` — replace a key's whole translation set.
///
/// 200 with the updated key on success; 422 for a non-numeric `id`, a body that fails §12, a
/// malformed language tag, two entries naming one language, or a well-formed tag naming no live
/// language; 404 when no **live** key has that id; 401 and 403 from the two guards.
///
/// **A replace, not a merge** (§14). The submitted set becomes the key's live set exactly, so a
/// language present before and omitted here has its value retired — that omission is the only way
/// to remove a translation. A `PATCH` that merged would need a convention for "delete this one"
/// and would make the invalidation set harder to compute than the write.
///
/// **`{id}/values`, not `{id}`.** The path names what is replaceable because it is the only thing
/// that is: `resource_keys` has no update columns (§3), so there is nothing else this route could
/// have changed. [`ReplaceTranslationsRequest`] has no `key` field and refuses unknown ones, so a
/// client that tries to rename gets a 422 rather than a 200 and a silently unrenamed row.
///
/// A soft-deleted key is a 404 and no filter is written anywhere to make it one: the repository's
/// default read does not return deleted rows (D16, CLAUDE rule 5), so "absent" and "retired" are
/// the same answer by construction.
///
/// §14's error column does not list 409 for this route and the service's doc records why that is a
/// reported gap: two administrators replacing one key's values concurrently can both see no live
/// row for a language and both insert, and the index refuses the loser. Nothing here can produce
/// that, and nothing here hides it — whatever the service returns is what the client gets.
///
/// # Errors
/// [`AppError::Forbidden`] (403); [`AppError::Validation`] (422) from [`resource_key_id`],
/// [`validated`], [`translations`], or the service's live-language resolution;
/// [`AppError::NotFound`] (404); [`AppError::Database`] (500).
#[utoipa::path(
    put,
    path = "/api/admin/resource-keys/{id}/values",
    tag = "resource-keys",
    summary = "Replace a key's whole translation set",
    description = "A replacement, not a merge: a language present today and absent from \
        the body is removed. Send the full set every time. Every language named must be a \
        live language, and naming one twice is rejected. Two administrators replacing the \
        same key at once is a 409 for the one that loses.",
    security(("bearerAuth" = [])),
    params(
        ("id" = String, Path, description = "The key's integer identifier."),
    ),
    request_body(content = ReplaceTranslationsRequest, description = "The complete translation set, one entry per language."),
    responses(
        (status = 200, description = "The key with its new translation set.", body = ResourceKeyDetail),
        (status = 401, response = docs::Unauthorized),
        (status = 403, response = docs::Forbidden),
        (status = 404, response = docs::NotFound),
        (status = 409, response = docs::Conflict),
        (status = 413, response = docs::PayloadTooLarge),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn replace_resource_values(
    current: CurrentUser,
    Path(raw_id): Path<String>,
    State(reference_data): State<Arc<dyn IReferenceDataService>>,
    body: Result<Json<ReplaceTranslationsRequest>, JsonRejection>,
) -> Result<Json<ResourceKeyDetail>, AppError> {
    let actor = AdminActor::elevate(&current)?;
    let id = resource_key_id(&raw_id)?;
    let request = validated(body)?;
    let translations = translations(request.values.0)?;

    let updated = reference_data
        .replace_resource_values(&actor, id, &translations)
        .await?;

    Ok(Json(updated))
}

/// `DELETE /api/admin/resource-keys/{id}` — retire an identifier.
///
/// **204 with an empty body** on success (§14); 422 for a non-numeric `id`; 404 when no live key
/// has that id; 401 and 403 from the two guards. No 409: retiring a key contends with nothing,
/// because `ux_resource_keys_key` is partial and a retirement *releases* the spelling rather than
/// competing for it.
///
/// The delete is **soft** and touches the key **only** — its translations are left alone (§6).
/// They become unreachable rather than deleted, because the catalogue read's in-memory join drops
/// every value whose key is not live. The service invalidates `i18n:v1:res:{code}` for every live
/// language, since the request names none and the key may have been translated into any of them.
///
/// An empty body is the whole response: there is no useful representation of a row that no longer
/// exists, and returning the retired key would invite a client to keep showing it.
///
/// Deleting an already-retired id is a 404 rather than an idempotent 204, for the same
/// construction as the replace: the repository does not return the row, so the service cannot
/// distinguish it from one that never existed, and inventing that distinction would mean the
/// hand-written `is_deleted` filter CLAUDE rule 5 forbids.
///
/// # Errors
/// [`AppError::Forbidden`] (403); [`AppError::Validation`] (422) naming `id`;
/// [`AppError::NotFound`] (404); [`AppError::Database`] (500).
#[utoipa::path(
    delete,
    path = "/api/admin/resource-keys/{id}",
    tag = "resource-keys",
    summary = "Retire a key and every translation under it",
    description = "A soft delete of the key and all of its translations at once, so no \
        translation is left behind pointing at a key that is gone. The key stops appearing \
        in every language's catalogue. A key that is already retired reads as a 404.",
    security(("bearerAuth" = [])),
    params(
        ("id" = String, Path, description = "The key's integer identifier."),
    ),
    responses(
        (status = 204, description = "The key and its translations were retired. Empty body."),
        (status = 401, response = docs::Unauthorized),
        (status = 403, response = docs::Forbidden),
        (status = 404, response = docs::NotFound),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn delete_resource_key(
    current: CurrentUser,
    Path(raw_id): Path<String>,
    State(reference_data): State<Arc<dyn IReferenceDataService>>,
) -> Result<StatusCode, AppError> {
    let actor = AdminActor::elevate(&current)?;
    let id = resource_key_id(&raw_id)?;

    reference_data.delete_resource_key(&actor, id).await?;

    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
#[path = "../../../tests/web/controllers/resource_keys.rs"]
mod tests;
