//! Localization over HTTP: the two public reads — the catalogue of languages and one language's
//! strings — and the four administrator writes over the first of them (db-driven-i18n
//! technical-spec §9, §11, §12; reference-data-crud technical-spec §6, §12, §13, §14).

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;

use super::{docs, validated};
use crate::core::dtos::localization::{
    CreateLanguageRequest, LanguageSummary, UpdateLanguageRequest,
};
use crate::core::language_code::LanguageCode;
use crate::core::services::general::localization::ILocalizationService;
use crate::core::services::general::reference_data::IReferenceDataService;
use crate::core::settings::error::AppError;
use crate::web::middlewares::current_user::{AdminActor, CurrentUser};

/// `GET /api/languages` — every live language, ordered by `code`.
///
/// 200 with the array on success. The order is the server's (`code` ascending, §4) and there is
/// no input to reject: no path parameter, no query string, no body, so no boundary validation
/// applies to this route at all (§11).
///
/// **An empty array is a 200 and not a 404.** Nothing seeds these tables (§14 decision 8), so a
/// freshly migrated database answers `[]` — a correct answer for a system with no content, and
/// one this handler must not convert into an error (§16 open question 3 flags that it may
/// nevertheless read as broken to someone who has not been told).
///
/// # Errors
/// [`AppError::Database`] (500 `INTERNAL`) for a persistence fault, logged and never rendered
/// (§10, code-style §3). A cache fault is not an error and cannot be seen from here — §6's
/// read-through primitives return `Option`/`()`, so there is no `Err` to propagate (D21).
#[utoipa::path(
    get,
    path = "/api/languages",
    tag = "localization",
    summary = "Every live language",
    description = "The list an SPA needs before it can offer a language picker: code, \
        display name, right-to-left flag, and which one is the default. Public, cached, \
        and rate-limited per source address.",
    responses(
        (status = 200, description = "Every live language.", body = Vec<LanguageSummary>),
        (status = 429, response = docs::TooManyRequests),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn languages(
    State(localization): State<Arc<dyn ILocalizationService>>,
) -> Result<Json<Vec<LanguageSummary>>, AppError> {
    Ok(Json(localization.languages().await?))
}

/// `GET /api/resources/{lang}` — one language's strings, as the flat identifier → text map.
///
/// 200 with the map on success; 422 `VALIDATION` for a segment that is not a language tag; 404
/// `NOT_FOUND` when no live language has that code.
///
/// **Validation runs before the service call, and that ordering is the property, not an
/// accident** (§11, security §5 \[HARD\], code-style §12 \[HARD\]). [`LanguageCode::parse`] is the
/// first thing in the body, so a rejected segment reaches neither Redis nor Postgres: it never
/// becomes a cache key (§5 interpolates the code into `i18n:v1:res:{code}`, and the rate
/// limiter's `rl:` / `rlf:` / `rlg:` / `rlp:` families are one `:` away), and it never becomes a
/// query predicate. Holding the newtype *is* the proof the check ran, which is why
/// [`ILocalizationService::resources`] cannot be called with a `&str` at all.
///
/// **The rejection is 422, not 400.** `AppError::Validation` is the project's only
/// boundary-validation variant — the one every DTO rejection already travels on through
/// [`validated`] — and it renders 422 with wire code `VALIDATION`
/// (`src/core/settings/error.rs`). §10's table says 400; Amendment 1 to that document settles 422 and records
/// that the 400 was a factual error about the existing code rather than a statement of intent.
/// This slice adds no `AppError` variant.
///
/// **Nothing echoes the segment.** `AppError::Validation`'s field list is `&'static str`, so the
/// only thing the response and the log line can carry is the name `lang` — never what the caller
/// sent (security §2). That matters more than it looks: axum hands this handler the
/// percent-*decoded* segment, so `%0A` arrives as a real newline, and a handler that put it in a
/// log line would let a caller write their own log records.
///
/// **An empty map is a 200 and not the 404.** `{}` means "this language is live and has no
/// content yet"; the 404 means "no such live language", and the two are deliberately different
/// answers (§9, and the trait doc).
///
/// **One residue, stated rather than left to be found.** The extractor is `Path<String>`, so a
/// segment whose percent-decoding is not valid UTF-8 (`%FF`) is refused by axum *before* this
/// body runs, with axum's own `text/plain` 400 rather than the JSON envelope every other
/// rejection on this API uses. The security property is unaffected — such a request reaches
/// neither the cache nor the database, and axum's message names the parameter and not its value
/// — and the envelope is one line away (`Result<Path<String>, PathRejection>` mapped to
/// `AppError::Validation`), deliberately not taken here: mapping *every* path rejection to 422
/// would also turn a mis-mounted route, whose only symptom is `MissingPathParams`, into a
/// per-request 422 instead of the loud 500 it should be. Carried in the handoff.
///
/// # Errors
/// [`AppError::Validation`] (422 `VALIDATION`) when `lang` is not a language tag §11 admits —
/// produced here, before the service; [`AppError::NotFound`] (404 `NOT_FOUND`) when no live
/// language has that code, which is the unknown-code answer and the soft-deleted-language answer
/// indistinguishably, with no list of valid codes in the body (§10); [`AppError::Database`] (500
/// `INTERNAL`) for a persistence fault. A cache fault is none of them (§6).
#[utoipa::path(
    get,
    path = "/api/resources/{lang}",
    tag = "localization",
    summary = "One language's whole translation catalogue",
    description = "A single flat object of key to translated string — the whole catalogue \
        in one request, because an SPA needs all of it before it paints. Keys are whatever \
        the catalogue holds and are not enumerated here. Public, cached, and rate-limited \
        per source address.",
    params(
        ("lang" = String, Path, description = "A language code, as returned by `GET /api/languages`."),
    ),
    responses(
        (
            status = 200,
            description = "The catalogue, as one flat object of string values.",
            body = BTreeMap<String, String>,
        ),
        (status = 404, response = docs::NotFound),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 429, response = docs::TooManyRequests),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn resources(
    Path(raw): Path<String>,
    State(localization): State<Arc<dyn ILocalizationService>>,
) -> Result<Json<BTreeMap<String, String>>, AppError> {
    let code = LanguageCode::parse(&raw)?;

    Ok(Json(localization.resources(&code).await?))
}

/// `POST /api/admin/languages` — add a locale.
///
/// **201** with the created language on success (reference-data-crud §14); 422 `VALIDATION` for a
/// body that fails a bound in that spec's §12 or whose `code` is not a language tag; 409 `CONFLICT`
/// when a live language already has that code; 401 and 403 from the two guards.
///
/// 201 rather than 200 because a new row now exists at an address the body carries — the `code` the
/// client will `PUT` and `DELETE` by. `Location` is deliberately absent, for `create_lookup`'s
/// reason: there is no `GET /api/admin/languages/{code}` to point at, and a header naming a route
/// that answers 404 is worse than no header.
///
/// **The new language is never the default, whatever the request said** (reference-data-crud §16
/// decision 3), and two independent mechanisms say so. [`CreateLanguageRequest`] has no `isDefault`
/// field and refuses unknown ones, so a body that names the flag is a 422 here rather than a 201
/// whose body contradicts it; and the service writes `Set(false)` with no parameter to override,
/// which covers every caller including the ones that are not this handler. The response still
/// *carries* `isDefault` — it is a field of the language, not of the operation — and it is always
/// `false` on this route.
///
/// **The collision is the database's answer, not a pre-check** (reference-data-crud §6). No
/// `SELECT` runs first: `ux_languages_code` is the authority, the service translates its violation
/// into [`AppError::Conflict`], and no constraint name reaches the body. Because that index is
/// partial over live rows, re-creating a **retired** language's code succeeds — and produces an
/// empty catalogue, because the new row is a new `language_id` and translations do not follow a
/// code (reference-data-crud §6, risk 2).
///
/// # The order of the three steps, which is not arbitrary
///
/// 1. [`AdminActor::elevate`] — **before** the body is looked at, so an ordinary caller who got
///    past no guard at all cannot use the 422s as an oracle for the boundary rules. In routed
///    traffic the layer has already answered 403 and this cannot fail; ordering it first is what
///    makes that true for an unrouted caller too.
/// 2. [`validated`] — every boundary failure, malformed JSON included, as one 422.
/// 3. [`LanguageCode::parse`] — the tag, into the type the service signature requires, so what
///    reaches the cache key `i18n:v1:res:{code}` is a validated, lower-cased value and never the
///    submitted string (§5, §11).
///
/// **A rejected `code` is reported as the field `lang`, not `code`.** That is the newtype's one
/// constant and the spelling `GET /api/resources/{lang}` uses; [`CreateLanguageRequest::code`]'s
/// doc argues why one name for one concept beats a name per surface. The lower-casing happens in
/// step 3 rather than as the body deserializes — the opposite of `dtos/lookup.rs`'s `code`, and for
/// a reason: a language tag has a *grammar*, so the fold belongs with the parser that validates it,
/// while a lookup code has only an alphabet and no newtype to carry the result.
#[utoipa::path(
    post,
    path = "/api/admin/languages",
    tag = "localization",
    summary = "Add a language",
    description = "The code is the identifier and is fixed at creation — it cannot be \
        edited afterwards, only the display name and the right-to-left flag can. A code \
        already in use is a 409.",
    security(("bearerAuth" = [])),
    request_body(content = CreateLanguageRequest, description = "The code, display name, and right-to-left flag."),
    responses(
        (status = 201, description = "The language was created.", body = LanguageSummary),
        (status = 401, response = docs::Unauthorized),
        (status = 403, response = docs::Forbidden),
        (status = 409, response = docs::Conflict),
        (status = 413, response = docs::PayloadTooLarge),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn create_language(
    current: CurrentUser,
    State(reference_data): State<Arc<dyn IReferenceDataService>>,
    body: Result<Json<CreateLanguageRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<LanguageSummary>), AppError> {
    let actor = AdminActor::elevate(&current)?;
    let request = validated(body)?;
    let code = LanguageCode::parse(&request.code)?;

    let created = reference_data
        .create_language(&actor, &code, &request.name, request.is_rtl)
        .await?;

    Ok((StatusCode::CREATED, Json(created)))
}

/// `PUT /api/admin/languages/{code}` — edit a locale's display `name` and writing direction.
///
/// 200 with the updated language on success; 422 for a segment that is not a language tag or a body
/// that fails a bound; 404 when no **live** language has that code; 401 and 403 from the two guards.
///
/// **No 409** (reference-data-crud §14): neither column this route writes is under a unique index,
/// so there is nothing here to collide with.
///
/// **The code is not editable and the body has no way to say otherwise** (reference-data-crud §16
/// decision 4): [`UpdateLanguageRequest`] has no `code` field and refuses unknown fields, so a
/// client that tries gets a 422 rather than a 200 and a silently unrenamed row. That matters beyond
/// tidiness — the code is a cache-key segment, so a rename would have to forget two catalogue keys
/// and would turn every client-held address into a 404. `isDefault` is absent for the same
/// structural reason and a different one: it moves only through [`set_default_language`].
///
/// A soft-deleted language is a 404 and no filter is written anywhere to make it one: the
/// repository's default read does not return deleted rows (D16, CLAUDE rule 5), so "absent" and
/// "retired" are the same answer by construction.
#[utoipa::path(
    put,
    path = "/api/admin/languages/{code}",
    tag = "localization",
    summary = "Edit a language's display name and direction",
    description = "The code is immutable, so only the display name and the right-to-left \
        flag can change; there is nothing here that could collide with another row. To \
        move the default flag, use `PUT /api/admin/languages/{code}/default`.",
    security(("bearerAuth" = [])),
    params(
        ("code" = String, Path, description = "The language code to edit."),
    ),
    request_body(content = UpdateLanguageRequest, description = "The new display name and right-to-left flag."),
    responses(
        (status = 200, description = "The updated language.", body = LanguageSummary),
        (status = 401, response = docs::Unauthorized),
        (status = 403, response = docs::Forbidden),
        (status = 404, response = docs::NotFound),
        (status = 413, response = docs::PayloadTooLarge),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn update_language(
    current: CurrentUser,
    Path(raw): Path<String>,
    State(reference_data): State<Arc<dyn IReferenceDataService>>,
    body: Result<Json<UpdateLanguageRequest>, JsonRejection>,
) -> Result<Json<LanguageSummary>, AppError> {
    let actor = AdminActor::elevate(&current)?;
    let code = LanguageCode::parse(&raw)?;
    let request = validated(body)?;

    let updated = reference_data
        .update_language(&actor, &code, &request.name, request.is_rtl)
        .await?;

    Ok(Json(updated))
}

/// `DELETE /api/admin/languages/{code}` — retire a locale.
///
/// **204 with an empty body** on success (reference-data-crud §14); 422 for a segment that is not a
/// language tag; 404 when no live language has that code; 401 and 403 from the two guards. No 409:
/// retiring contends with nothing, because both language indexes are partial over live rows and a
/// retirement *releases* the code rather than competing for it — including when the retired language
/// was the default, which leaves the process with **no** default and is permitted.
///
/// The delete is **soft** — `delete(model, hard = false)` in the service — so the row survives for
/// audit, and its translations survive with it: retirement does not cascade
/// (reference-data-crud §6). The orphaned values are unreachable rather than deleted, because the
/// catalogue read resolves the language first and a retired language is a 404 before any value is
/// touched. The cost is stated where the decision is: re-creating the same code later yields an
/// **empty** catalogue, because a reused code is a new row with a new id.
///
/// **This is the route that owes two invalidations, not one** (reference-data-crud §7). The service
/// forgets `i18n:v1:langs` *and* `i18n:v1:res:{code}`, because the catalogue read short-circuits its
/// 404 on a cache hit — the language is never resolved — so a catalogue cached before the retirement
/// would keep being served for a full TTL after the language was gone. The comment in
/// `src/services/general/localization.rs` names that bound; this route's write is where it is discharged.
/// Nothing about it is visible here, which is the point of the previous paragraph in the module doc.
///
/// An empty body is the whole response: there is no useful representation of a language that no
/// longer exists, and returning the retired summary would invite a client to keep showing it.
/// Deleting an already-retired code is a 404 rather than an idempotent 204, for the same
/// construction as the update.
#[utoipa::path(
    delete,
    path = "/api/admin/languages/{code}",
    tag = "localization",
    summary = "Retire a language",
    description = "A soft delete: the row stops appearing in `GET /api/languages` and its \
        catalogue stops resolving, but nothing is erased. Retiring a language that is \
        already retired reads as a 404, exactly as one that never existed does.",
    security(("bearerAuth" = [])),
    params(
        ("code" = String, Path, description = "The language code to retire."),
    ),
    responses(
        (status = 204, description = "The language was retired. Empty body."),
        (status = 401, response = docs::Unauthorized),
        (status = 403, response = docs::Forbidden),
        (status = 404, response = docs::NotFound),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn delete_language(
    current: CurrentUser,
    Path(raw): Path<String>,
    State(reference_data): State<Arc<dyn IReferenceDataService>>,
) -> Result<StatusCode, AppError> {
    let actor = AdminActor::elevate(&current)?;
    let code = LanguageCode::parse(&raw)?;

    reference_data.delete_language(&actor, &code).await?;

    Ok(StatusCode::NO_CONTENT)
}

/// `PUT /api/admin/languages/{code}/default` — make one locale the default, clearing whichever holds
/// it now.
///
/// **204 with an empty body** on success (reference-data-crud §14); 422 for a segment that is not a
/// language tag; 404 when no live language has that code; 401 and 403 from the two guards.
///
/// **A dedicated route rather than a flag on the edit body**, which is reference-data-crud §16
/// decision 3 and the whole reason `isDefault` appears in no request DTO. The transition is a write
/// to *two* rows in one transaction — clear the incumbent, then set the nominee, in that order,
/// because `ux_languages_single_default` is an immediate partial unique index and setting first
/// fails inside the transaction. Carried as a flag on the edit body, that two-row transaction would
/// hide behind an operation named "rename", every edit would have to decide whether it was also a
/// transition, and an edit that set the flag without clearing the old one would be a 409 for
/// whoever happened to edit the wrong row.
///
/// **Idempotent.** Nominating the language that already holds the flag is a 204 that writes nothing
/// — the service short-circuits before either update — and therefore invalidates nothing, because
/// there is no new state for a cached body to be stale against. A caller cannot tell the no-op from
/// the transition, which is what makes a double-submitted form harmless.
///
/// **`PUT` and not `POST`**, because the request states a desired end state ("this language is the
/// default") rather than requesting an event, and stating it twice is stating it once. 204 and not
/// 200 because the field that changed belongs to two rows rather than to the one the caller named,
/// so any body this route could return would be a partial answer; the client re-reads
/// `GET /api/languages`, whose cached copy this write has just forgotten.
///
/// There is **no body at all**, so [`validated`] does not appear below and no request DTO exists for
/// this route. The address is the whole request.
///
/// # Errors
/// [`AppError::Validation`] (422) for a segment that is not a language tag, produced before the
/// service; [`AppError::NotFound`] (404) when no live language has that code, unknown and retired
/// indistinguishably (D16); [`AppError::Forbidden`] (403) from [`AdminActor::elevate`];
/// [`AppError::Conflict`] (409) when a concurrent transition leaves a second live default at the
/// moment this one commits — the index refusing, translated, which reference-data-crud §14's table
/// does not list and the service's contract does; [`AppError::Database`] (500) for a persistence
/// fault.
#[utoipa::path(
    put,
    path = "/api/admin/languages/{code}/default",
    tag = "localization",
    summary = "Make this language the default",
    description = "Moves the default flag in one transaction, so there is never a moment \
        with two defaults or none. Takes no request body — the language named in the path \
        is the whole instruction. Two administrators racing for the flag is a 409 for the \
        one that loses.",
    security(("bearerAuth" = [])),
    params(
        ("code" = String, Path, description = "The language code to make default."),
    ),
    responses(
        (status = 204, description = "The default flag now belongs to this language. Empty body."),
        (status = 401, response = docs::Unauthorized),
        (status = 403, response = docs::Forbidden),
        (status = 404, response = docs::NotFound),
        (status = 409, response = docs::Conflict),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn set_default_language(
    current: CurrentUser,
    Path(raw): Path<String>,
    State(reference_data): State<Arc<dyn IReferenceDataService>>,
) -> Result<StatusCode, AppError> {
    let actor = AdminActor::elevate(&current)?;
    let code = LanguageCode::parse(&raw)?;

    reference_data.set_default_language(&actor, &code).await?;

    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
#[path = "../../../tests/web/controllers/localization.rs"]
mod tests;
