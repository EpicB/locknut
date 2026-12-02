//! The authenticated profile endpoints: read own profile, update display name
//! (technical-spec §11).

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;

use super::{docs, validated};
use crate::core::dtos::user::{UpdateProfileRequest, UserProfileResponse};
use crate::core::services::general::user::IUserService;
use crate::core::settings::error::AppError;
use crate::web::middlewares::current_user::CurrentUser;

/// `GET /api/users/me` — the caller's own profile.
///
/// 200 with the mapped profile on success. A request without a valid token never reaches
/// here (the guard answers 401 `UNAUTHENTICATED` first), and the caller's account is live
/// because the guard just loaded it — so this handler's only failure is a persistence fault
/// the service surfaces (technical-spec §11).
#[utoipa::path(
    get,
    path = "/api/users/me",
    tag = "users",
    summary = "The signed-in account's own profile",
    description = "Reads the profile of whoever the access token identifies. There is no \
        way to ask for a different account's profile here: the identifier comes from the \
        token, never from the request.",
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "The caller's profile.", body = UserProfileResponse),
        (status = 401, response = docs::Unauthorized),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn me(
    current: CurrentUser,
    State(users): State<Arc<dyn IUserService>>,
) -> Result<Json<UserProfileResponse>, AppError> {
    let profile = users.get_by_id(&current.session(), current.user_id).await?;
    Ok(Json(profile.into()))
}

/// `PUT /api/users/me` — update the caller's display name.
///
/// 200 with the updated profile on success; 422 `VALIDATION` for a blank or over-long name
/// (or a body smuggling `role` / `email`, rejected at deserialization by the DTO's
/// `deny_unknown_fields`); 401 `UNAUTHENTICATED` from the guard. The service confirms the
/// caller owns the row before it writes (technical-spec §10) — trivially true for `/me`, but
/// the pattern the first `/{id}` route inherits.
#[utoipa::path(
    put,
    path = "/api/users/me",
    tag = "users",
    summary = "Update the signed-in account's display name",
    description = "The display name is the only mutable field. An `email` or `role` key in \
        the body is rejected rather than quietly ignored, so a client that believes it \
        changed its own role finds out at once.",
    security(("bearerAuth" = [])),
    request_body(content = UpdateProfileRequest, description = "The new display name."),
    responses(
        (status = 200, description = "The updated profile.", body = UserProfileResponse),
        (status = 401, response = docs::Unauthorized),
        (status = 413, response = docs::PayloadTooLarge),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn update_me(
    current: CurrentUser,
    State(users): State<Arc<dyn IUserService>>,
    body: Result<Json<UpdateProfileRequest>, JsonRejection>,
) -> Result<Json<UserProfileResponse>, AppError> {
    let req = validated(body)?;
    let profile = users
        .update_profile(&current.session(), current.user_id, &req.full_name)
        .await?;
    Ok(Json(profile.into()))
}

#[cfg(test)]
#[path = "../../../tests/web/controllers/users.rs"]
mod tests;
