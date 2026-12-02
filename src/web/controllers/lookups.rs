//! Reference data over HTTP: one public category read and the three administrator writes over
//! it (reference-data-crud technical-spec §5, §6, §9, §13, §14). **Bare `§` references in this
//! module are to that spec**, not to the auth one `controllers/auth.rs` cites or the i18n one
//! `controllers/localization.rs` cites.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;

use super::{docs, validated};
use crate::core::dtos::lookup::{CreateLookupRequest, LookupSummary, UpdateLookupRequest};
use crate::core::lookup_type::LookupType;
use crate::core::services::general::reference_data::IReferenceDataService;
use crate::core::settings::error::AppError;
use crate::web::middlewares::current_user::{AdminActor, CurrentUser};

/// The name of the path parameter the two by-id routes address a row with, and the only field
/// name [`lookup_id`]'s rejection reports.
const ID_FIELD: &str = "id";

/// Turns the `{id}` path segment into the `i64` the service addresses a row by (§16 decision 5),
/// or a 422 naming `id`.
///
/// # Errors
/// [`AppError::Validation`] naming `id`. The segment itself goes nowhere: it reaches neither the
/// response body nor a log line.
fn lookup_id(raw: &str) -> Result<i64, AppError> {
    raw.parse().map_err(|_| AppError::Validation {
        fields: vec![ID_FIELD],
    })
}

/// `GET /api/lookups/{type}` — every live entry in one category, ordered by `(name, lookup_id)`.
///
/// 200 with the array on success; 422 `VALIDATION` for a segment that is not a category name.
///
/// **Validation runs before the service call, and that ordering is the property, not an
/// accident** (§5, security §5 \[HARD\], code-style §12 \[HARD\]). [`LookupType::parse`] is the
/// first statement in the body, so a rejected segment reaches **neither Redis nor Postgres**: it
/// never becomes a cache key (§7 interpolates the category into `lookup:v1:{type}`, and the rate
/// limiter's `rl:` / `rlf:` / `rlg:` / `rlp:` families are one `:` away), and it never becomes a
/// query predicate. Holding the newtype *is* the proof the check ran, which is why
/// [`IReferenceDataService::lookups`] cannot be called with a `&str` at all.
///
/// **An unknown category is 200 `[]`, not 404**, and that is the one place this read
/// deliberately differs from its neighbour `GET /api/resources/{lang}`, whose unknown language
/// *is* a 404. A language is a row; a category is a filter, and there is no table of legal
/// categories to check a name against (§16 decision 1). The inconsistency is stated in both
/// handlers' docs so it reads as a decision rather than a divergence nobody noticed. The empty
/// answer is also **cached** (§5), which is what puts the matching obligation on the writers:
/// creating the first entry in a category forgets that category's key, or the entry is invisible
/// for a full TTL.
///
/// **Nothing echoes the segment.** [`AppError::Validation`]'s field list is `&'static str`, so
/// the only thing the response and the log line can carry is the name `type` — never what the
/// caller sent (security §2). That matters more than it looks: axum hands this handler the
/// percent-*decoded* segment, so `%0A` arrives as a real newline, and a handler that put it in a
/// log line would let an unauthenticated caller write their own log records.
///
/// **The rate limit is at the mounting, not here**, exactly as the two localization reads have
/// theirs (public-read technical-spec §3, D72). This handler does nothing about it and takes no
/// `ClientAddr`: `startup::public_read_limited` wraps the sub-router this read is declared in, so
/// one request is charged once against `rl:pub:{ip}` — one bucket shared with both localization
/// reads and the documentation read — before this body runs, and an unreachable counter store
/// admits (fail
/// open, D37). Nothing above changes for it: a refusal is the byte-identical 429, and it is
/// decided before the segment is parsed, so an over-budget caller gets 429 where an admitted one
/// with the same segment would get 422.
///
/// What the budget does and does not cover is stated rather than hidden: a caller cycling through
/// category names misses the cache every time and, because the empty answer is cached, fills it
/// with empty arrays — bounded by the TTL, by the 64-character restricted alphabet
/// [`LookupType`] admits (§17 risk 4), and now by that per-source budget. What a flat per-source
/// window does not bound is the same load from many sources each under budget.
///
/// # Errors
/// [`AppError::Validation`] (422 `VALIDATION`) when `type` is not a category name §4 admits —
/// produced here, before the service; [`AppError::Database`] (500 `INTERNAL`) for a persistence
/// fault, logged and never rendered (code-style §3). A cache fault is neither: §7's primitives
/// return `Option` / `()`, so there is no `Err` to propagate (D37, D21).
#[utoipa::path(
    get,
    path = "/api/lookups/{type}",
    tag = "lookups",
    summary = "One named reference list",
    description = "Every live row in one category, ordered by display name. A category \
        with no rows — including one that has never existed — is an empty array and a 200, \
        not a 404: a list a client has not populated yet is empty, not missing. Public, \
        cached, and rate-limited per source address.",
    params(
        ("type" = String, Path, description = "The lookup category to read."),
    ),
    responses(
        (status = 200, description = "The category's live rows, in order. Empty if the category has none.", body = Vec<LookupSummary>),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 429, response = docs::TooManyRequests),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn lookups(
    Path(raw): Path<String>,
    State(reference_data): State<Arc<dyn IReferenceDataService>>,
) -> Result<Json<Vec<LookupSummary>>, AppError> {
    let category = LookupType::parse(&raw)?;

    Ok(Json(reference_data.lookups(&category).await?))
}

/// `POST /api/admin/lookups` — add an entry to a category.
///
/// **201** with the created entry on success (§14); 422 `VALIDATION` for a body that fails any
/// bound in §12 or a `lookupType` that is not a category name; 409 `CONFLICT` when the
/// `(lookupType, code)` pair already names a live entry; 401 and 403 from the two guards.
///
/// 201 rather than 200 because a new row now exists at an address the body carries — the `id`
/// the client will `PUT` and `DELETE` by. `Location` is deliberately absent: there is no
/// `GET /api/admin/lookups/{id}` to point at (§14 says why there is no single-entry read), and a
/// header naming a route that answers 404 is worse than no header.
///
/// **The collision is the database's answer, not a pre-check** (§6). No `SELECT` runs first: the
/// partial unique index is the authority, the service translates its violation into
/// [`AppError::Conflict`], and no constraint name reaches the body. A pre-check would be a
/// check-then-act race and a second round trip in the common case where nothing collides.
///
/// # The order of the three steps, which is not arbitrary
///
/// 1. [`AdminActor::elevate`] — **before** the body is looked at, so an ordinary caller who got
///    past no guard at all cannot use the 422s as an oracle for the boundary rules. In routed
///    traffic the layer has already answered 403 and this cannot fail; ordering it first is what
///    makes that true for an unrouted caller too.
/// 2. [`validated`] — every boundary failure, malformed JSON included, as one 422 (§12).
/// 3. [`LookupType::parse`] — the category, into the type the service signature requires, so it
///    is a validated value that reaches the cache key and never the submitted string (§4, §7).
///
/// The `code` is **not** lower-cased here: it was folded as the body deserialized, in
/// `dtos/lookup.rs`, which is where that module's doc argues it belongs — and which is what keeps
/// `ck_lookups_code_lowercase` from turning a mixed-case code into a 500.
#[utoipa::path(
    post,
    path = "/api/admin/lookups",
    tag = "lookups",
    summary = "Add a row to a reference list",
    description = "The category is a field on the body, not a separate resource: posting \
        to a category that does not exist creates it, and the list is whatever rows \
        currently carry that category. A code already used within the same category is a \
        409; the same code under a different category is fine.",
    security(("bearerAuth" = [])),
    request_body(
        content = CreateLookupRequest,
        description = "The category, the code, and the display name.",
    ),
    responses(
        (status = 201, description = "The row was created.", body = LookupSummary),
        (status = 401, response = docs::Unauthorized),
        (status = 403, response = docs::Forbidden),
        (status = 409, response = docs::Conflict),
        (status = 413, response = docs::PayloadTooLarge),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn create_lookup(
    current: CurrentUser,
    State(reference_data): State<Arc<dyn IReferenceDataService>>,
    body: Result<Json<CreateLookupRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<LookupSummary>), AppError> {
    let actor = AdminActor::elevate(&current)?;
    let request = validated(body)?;
    let category = LookupType::parse(&request.lookup_type)?;

    let created = reference_data
        .create_lookup(&actor, &category, &request.code, &request.name)
        .await?;

    Ok((StatusCode::CREATED, Json(created)))
}

/// `PUT /api/admin/lookups/{id}` — edit an entry's `code` and `name`.
///
/// 200 with the updated entry on success; 422 for a non-numeric `id` or a body that fails §12;
/// 404 when no **live** row has that id; 409 when the new `code` collides inside the row's
/// category; 401 and 403 from the two guards.
///
/// **The category is not editable and the body has no way to say otherwise** (§16 decision 4):
/// [`UpdateLookupRequest`] has no `lookupType` field and refuses unknown fields, so a client
/// that tries gets a 422 rather than a 200 and a silently unmoved row. That matters beyond
/// tidiness — the category is a cache-key segment, so a move would have to forget two keys.
///
/// A soft-deleted row is a 404 and no filter is written anywhere to make it one: the
/// repository's default read does not return deleted rows (D16, CLAUDE rule 5), so "absent" and
/// "retired" are the same answer by construction.
#[utoipa::path(
    put,
    path = "/api/admin/lookups/{id}",
    tag = "lookups",
    summary = "Edit a reference row",
    description = "Both fields are replaced. The category is fixed at creation and the \
        body has no way to name it, but the code is editable — a new code that collides \
        with another live row in the same category is a 409.",
    security(("bearerAuth" = [])),
    params(
        ("id" = String, Path, description = "The row's integer identifier."),
    ),
    request_body(
        content = UpdateLookupRequest,
        description = "The new code and display name.",
    ),
    responses(
        (status = 200, description = "The updated row.", body = LookupSummary),
        (status = 401, response = docs::Unauthorized),
        (status = 403, response = docs::Forbidden),
        (status = 404, response = docs::NotFound),
        (status = 409, response = docs::Conflict),
        (status = 413, response = docs::PayloadTooLarge),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn update_lookup(
    current: CurrentUser,
    Path(raw_id): Path<String>,
    State(reference_data): State<Arc<dyn IReferenceDataService>>,
    body: Result<Json<UpdateLookupRequest>, JsonRejection>,
) -> Result<Json<LookupSummary>, AppError> {
    let actor = AdminActor::elevate(&current)?;
    let id = lookup_id(&raw_id)?;
    let request = validated(body)?;

    let updated = reference_data
        .update_lookup(&actor, id, &request.code, &request.name)
        .await?;

    Ok(Json(updated))
}

/// `DELETE /api/admin/lookups/{id}` — retire an entry.
///
/// **204 with an empty body** on success (§14); 422 for a non-numeric `id`; 404 when no live row
/// has that id; 401 and 403 from the two guards. No 409: retiring an entry contends with
/// nothing, because `ux_lookups_type_code` is partial and a retirement *releases* the code
/// rather than competing for it.
///
/// The delete is **soft** — `delete(model, hard = false)` in the service — so the row survives
/// for audit and its category's cached body is forgotten. An empty body is the whole response:
/// there is no useful representation of a row that no longer exists, and returning the retired
/// entry would invite a client to keep showing it.
///
/// Deleting an already-retired id is a 404 rather than an idempotent 204, for the same
/// construction as the update: the repository does not return the row, so the service cannot
/// distinguish it from one that never existed, and inventing that distinction would mean the
/// hand-written `is_deleted` filter CLAUDE rule 5 forbids.
#[utoipa::path(
    delete,
    path = "/api/admin/lookups/{id}",
    tag = "lookups",
    summary = "Retire a reference row",
    description = "A soft delete: the row stops appearing in `GET /api/lookups/{type}` but \
        nothing is erased, so records that already reference it still resolve. A row that \
        is already retired reads as a 404.",
    security(("bearerAuth" = [])),
    params(
        ("id" = String, Path, description = "The row's integer identifier."),
    ),
    responses(
        (status = 204, description = "The row was retired. Empty body."),
        (status = 401, response = docs::Unauthorized),
        (status = 403, response = docs::Forbidden),
        (status = 404, response = docs::NotFound),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn delete_lookup(
    current: CurrentUser,
    Path(raw_id): Path<String>,
    State(reference_data): State<Arc<dyn IReferenceDataService>>,
) -> Result<StatusCode, AppError> {
    let actor = AdminActor::elevate(&current)?;
    let id = lookup_id(&raw_id)?;

    reference_data.delete_lookup(&actor, id).await?;

    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
#[path = "../../../tests/web/controllers/lookups.rs"]
mod tests;
