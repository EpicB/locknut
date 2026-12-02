//! The `CurrentUser` extractor and the guard that produces it (technical-spec §9, §10).

use axum::extract::{FromRequestParts, Request, State};
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use axum::http::{Extensions, HeaderMap};
use axum::middleware::Next;
use axum::response::Response;
use sea_orm::{ActiveEnum, ColumnTrait, DbErr, RuntimeErr};

use crate::core::entities::user;
use crate::core::enums::UserRole;
use crate::core::settings::error::AppError;
use crate::core::settings::session::SessionContext;
use crate::infrastructure::persistence::Q;
use crate::web::extensions::jwt::{self, TokenExpiry};
use crate::web::startup::AppState;

/// The verified identity of the caller (technical-spec §9).
#[derive(Debug, Clone)]
pub struct CurrentUser {
    /// The authenticated account's id — the token's `sub`, parsed back to the `BIGSERIAL`
    /// primary key.
    pub user_id: i64,
    /// The role the account row held when the guard loaded it — the authority for every
    /// authorization decision downstream, never the token's `role` claim (D28).
    pub role: UserRole,
}

impl CurrentUser {
    /// The [`SessionContext`] a write on this caller's behalf is stamped with.
    pub fn session(&self) -> SessionContext {
        SessionContext::for_actor(self.user_id.to_string())
    }
}

/// The `Authorization: Bearer <token>` value, or [`AppError::Unauthenticated`].
///
/// # Errors
/// [`AppError::Unauthenticated`] for every one of the four cases above, indistinguishably.
pub(crate) fn bearer_token(headers: &HeaderMap) -> Result<&str, AppError> {
    let value = headers
        .get(AUTHORIZATION)
        .ok_or(AppError::Unauthenticated)?
        .to_str()
        .map_err(|_| AppError::Unauthenticated)?;

    let token = value
        .strip_prefix("Bearer ")
        .ok_or(AppError::Unauthenticated)?;

    if token.is_empty() {
        return Err(AppError::Unauthenticated);
    }

    Ok(token)
}

/// The token-only half of authentication: a token → the verified subject id and session version,
/// no database.
fn verify_token(
    token: &str,
    secret: &[u8],
    issuer: &str,
    audience: &str,
) -> Result<(i64, i32, TokenExpiry), AppError> {
    let claims = jwt::verify(token, secret, issuer, audience)?;

    let user_id = claims
        .sub
        .parse::<i64>()
        .map_err(|_| AppError::Unauthenticated)?;
    UserRole::try_from_value(&claims.role).map_err(|_| AppError::Unauthenticated)?;

    Ok((user_id, claims.session_version, claims.expires_at()))
}

/// Verify a token that arrived by **some** carrier, then confirm the account behind it is
/// live — the whole of authentication except reading the credential off the request.
///
/// # Errors
/// [`AppError::Unauthenticated`] for any bad or unbacked token — a signature, expiry,
/// issuer or audience that does not check out, a missing `sessionVersion`, a `sub` that is
/// not an id, a `role` that maps to no [`UserRole`], an account that the repository will not
/// return because it is absent or soft-deleted, and a session version that is not the
/// account's (D108). Every one of them is byte-identical on the wire, so nothing lets a
/// caller tell them apart (§9, security §4).
///
/// [`AppError::Database`] if the account load itself fails. A database error is **not** an
/// authentication failure: it is a 500, because a pool that will not answer is a server
/// fault, and reporting it as a 401 would tell a caller to re-authenticate against a
/// problem re-authenticating cannot fix.
pub(crate) async fn authenticate_carried_token(
    state: &AppState,
    token: &str,
) -> Result<(CurrentUser, TokenExpiry), AppError> {
    let auth = &state.settings.auth;
    let (user_id, session_version, expires_at) = verify_token(
        token,
        auth.jwt_secret.as_bytes(),
        &auth.jwt_issuer,
        &auth.jwt_audience,
    )?;

    let account = state
        .db
        .repository::<user::Entity>(&SessionContext::anonymous())
        .get_single(Q::<user::Entity>::new().filter(user::Column::UserId.eq(user_id)))
        .await?
        .ok_or(AppError::Unauthenticated)?;

    if session_version != account.session_version {
        return Err(AppError::Unauthenticated);
    }

    Ok((
        CurrentUser {
            user_id,
            role: account.user_type,
        },
        expires_at,
    ))
}

/// The guard: verify the token, confirm the account is live, and stash the identity.
///
/// # Errors
/// Whatever [`authenticate_carried_token`] returns, plus the same
/// [`AppError::Unauthenticated`] for a missing or malformed `Authorization` header:
/// [`AppError::Unauthenticated`] for any bad or unbacked token, [`AppError::Database`] if
/// the account load itself fails.
pub async fn require_authenticated(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, AppError> {
    let token = bearer_token(request.headers())?;
    let (identity, _expires_at) = authenticate_carried_token(&state, token).await?;

    request.extensions_mut().insert(identity);
    Ok(next.run(request).await)
}

/// The coarse 500 returned when [`CurrentUser`] is extracted without the guard in front.
fn missing_guard_fault() -> AppError {
    AppError::Database(DbErr::Conn(RuntimeErr::Internal(
        "CurrentUser was extracted on a route not mounted behind require_authenticated: \
         the guarded identity is absent from the request extensions. This is a router \
         wiring bug (a route declared authenticated access but was not placed behind the \
         guard), not a failed authentication."
            .to_owned(),
    )))
}

impl<S> FromRequestParts<S> for CurrentUser
where
    S: Send + Sync,
{
    type Rejection = AppError;

    /// Clone the identity [`require_authenticated`] stashed. Absence is a wiring bug, not
    /// a 401 — see [`missing_guard_fault`].
    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<CurrentUser>()
            .cloned()
            .ok_or_else(missing_guard_fault)
    }
}

/// The decision [`require_role`] makes, over the extensions alone (reference-data §9).
fn authorize_role(extensions: &Extensions, required: UserRole) -> Result<(), AppError> {
    let user = extensions
        .get::<CurrentUser>()
        .ok_or_else(missing_guard_fault)?;

    if user.role == required {
        Ok(())
    } else {
        Err(AppError::Forbidden)
    }
}

/// The role guard: refuse a caller the route's required role, before the handler runs.
///
/// # Errors
/// [`AppError::Forbidden`] when the caller's role is not `required`; the coarse
/// [`missing_guard_fault`] 500 when no [`CurrentUser`] is present, i.e. when this layer was
/// mounted without the authentication layer ahead of it.
pub async fn require_role(
    State(required): State<UserRole>,
    request: Request,
    next: Next,
) -> Result<Response, AppError> {
    authorize_role(request.extensions(), required)?;
    Ok(next.run(request).await)
}

/// Proof that the caller holds [`UserRole::Admin`] — the second enforcement point (§9).
#[derive(Debug)]
pub struct AdminActor(CurrentUser);

impl AdminActor {
    /// Check the caller's role and, if it is [`UserRole::Admin`], mint the proof.
    ///
    /// # Errors
    /// [`AppError::Forbidden`] (403) when the caller holds any other role — the same
    /// refusal, with the same body, that [`require_role`] returns, since it is the same
    /// question answered a second time in a place a route layer cannot reach. Never
    /// [`AppError::Unauthenticated`]: reaching this function at all means the caller
    /// already authenticated.
    pub fn elevate(user: &CurrentUser) -> Result<Self, AppError> {
        if user.role == UserRole::Admin {
            Ok(Self(user.clone()))
        } else {
            Err(AppError::Forbidden)
        }
    }

    /// The [`SessionContext`] an administrator write is stamped with.
    pub fn session(&self) -> SessionContext {
        self.0.session()
    }
}

#[cfg(test)]
#[path = "../../../tests/web/middlewares/current_user.rs"]
mod tests;
