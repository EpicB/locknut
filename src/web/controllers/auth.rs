//! The public credential endpoints: register, sign-in, refresh, sign-out, and password reset
//! (technical-spec §11; password-reset technical-spec §10; session-revocation technical-spec §6).

use std::net::IpAddr;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use tokio::time::Instant;

use super::{docs, validated};
use crate::core::dtos::auth::{
    ForgotPasswordRequest, LoginRequest, RefreshRequest, RegisterRequest, ResetPasswordRequest,
    TokenPairResponse,
};
use crate::core::services::general::auth::IAuthService;
use crate::core::services::general::rate_limit::{Endpoint, IRateLimiter};
use crate::core::settings::error::AppError;
use crate::web::startup::{ClientAddr, PasswordResetFloor};

/// One credential request's rate-limit state: the [`IRateLimiter`] to charge, and the endpoint
/// and client address every charge and every report on this request is keyed on (D29, D33, D35,
/// D101).
struct RateLimit<'a> {
    limiter: &'a dyn IRateLimiter,
    endpoint: Endpoint,
    source: IpAddr,
}

impl<'a> RateLimit<'a> {
    /// Charge one attempt against `source` on `endpoint`, and on admission return the guard the
    /// rest of the handler charges and reports through.
    ///
    /// # Errors
    /// [`AppError::RateLimited`] when the source is over its threshold **or** the counter store
    /// cannot be reached (fail closed, D22). The caller returns it with `?` before doing
    /// anything else at all — before parsing the body, before starting a response-time floor,
    /// and before touching [`IAuthService`] — so a refused request costs no Argon2 verification
    /// and no database round trip.
    async fn charge_source(
        limiter: &'a dyn IRateLimiter,
        endpoint: Endpoint,
        source: IpAddr,
    ) -> Result<Self, AppError> {
        limiter.check_source(endpoint, source).await?;

        Ok(Self {
            limiter,
            endpoint,
            source,
        })
    }

    /// Charge one attempt against the account named by `email` — sign-in's second dimension, and
    /// **sign-in's alone** (D33).
    ///
    /// # Errors
    /// [`AppError::RateLimited`] when the account is over its threshold **or** the counter store
    /// cannot be reached (fail closed, D22).
    async fn charge_account(&self, email: &str) -> Result<(), AppError> {
        self.limiter.check_account(email).await
    }

    /// Charge one message against the mailbox named by `email` — `forgot-password`'s second
    /// dimension, and its alone.
    ///
    /// # Errors
    /// [`AppError::RateLimited`] when the mailbox is over its threshold **or** the counter store
    /// cannot be reached (fail closed, D22). Not an existence oracle: it is keyed on an address
    /// the caller already named and answers only "you have asked too often".
    async fn charge_recipient(&self, email: &str) -> Result<(), AppError> {
        self.limiter.check_recipient(email).await
    }

    /// Report the decided attempt to the limiter — the one call each handler makes once
    /// [`IAuthService`] has answered (escalating-backoff technical-spec §6, §7).
    async fn report<T>(
        &self,
        outcome: &Result<T, AppError>,
        failure: &AppError,
        account: Option<&str>,
    ) {
        match outcome {
            Ok(_) => {
                if let Some(email) = account {
                    self.limiter.clear_account(email).await;
                }
            }

            Err(decided) if std::mem::discriminant(decided) == std::mem::discriminant(failure) => {
                self.limiter
                    .record_source_failure(self.endpoint, self.source)
                    .await;

                if let Some(email) = account {
                    self.limiter.record_account_failure(email).await;
                }
            }

            Err(_) => {}
        }
    }
}

/// `POST /api/auth/register` — create an account and sign it in.
///
/// 201 with a token pair on success (spec.md: registering with an unused email is 201 **and**
/// a pair, like sign-in); 429 `RATE_LIMITED` past the per-source threshold; 409 `EMAIL_EXISTS`
/// for a duplicate live email, 422 `VALIDATION` for a malformed or out-of-bounds body.
///
/// Source dimension only: the submitted address should not name an existing account, so
/// counting against it would throttle the address being registered rather than whoever is
/// spraying registrations. A 409 is reported back to that source as a failure (escalating-
/// backoff technical-spec §6): spraying registrations at a list of addresses to see which come
/// back 409 is enumeration, and the source is the prober's own resource, so escalating it
/// costs nobody else. Somebody who forgets they already have an account meets it once or
/// twice, well under a threshold of ten.
#[utoipa::path(
    post,
    path = "/api/auth/register",
    tag = "auth",
    summary = "Create an account and sign in",
    description = "Creates the account and returns an access token and a refresh token in \
        one step, so a new user is signed in without a second round trip. The address is \
        canonicalised to lower case before the uniqueness check, so two addresses that \
        differ only in case are the same account.",
    request_body(content = RegisterRequest, description = "Email address, password, and display name."),
    responses(
        (status = 201, description = "The account was created and is signed in.", body = TokenPairResponse),
        (status = 409, response = docs::Conflict),
        (status = 413, response = docs::PayloadTooLarge),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 429, response = docs::TooManyRequests),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn register(
    ClientAddr(ip): ClientAddr,
    State(limiter): State<Arc<dyn IRateLimiter>>,
    State(auth): State<Arc<dyn IAuthService>>,
    body: Result<Json<RegisterRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<TokenPairResponse>), AppError> {
    let limit = RateLimit::charge_source(&*limiter, Endpoint::Register, ip).await?;

    let req = validated(body)?;
    let outcome = auth
        .register(&req.email, &req.password, &req.full_name)
        .await;

    limit.report(&outcome, &AppError::EmailExists, None).await;

    let tokens = outcome?;
    Ok((StatusCode::CREATED, Json(tokens.into())))
}

/// `POST /api/auth/login` — exchange credentials for a token pair.
///
/// 200 with a token pair on success; 429 `RATE_LIMITED` past either threshold; 401
/// `INVALID_CREDENTIALS` for an unknown email or a wrong password (byte-identical, and in
/// indistinguishable time — the service runs a dummy verification on the unknown-email path);
/// 422 `VALIDATION` for a malformed body.
///
/// **Both dimensions, per security §9 \[HARD\]:** per-source alone misses a distributed attack
/// on one account, per-account alone lets one source spray many accounts. The account
/// dimension is keyed on the **canonical** email the body deserialized to — an address, not a
/// resolved id, because the whole point is to throttle guessing before anything is known about
/// whether the account exists, and resolving an id first would cost the very lookup the limit
/// is protecting. It is the identical value handed to [`IAuthService::login`] on the next line,
/// canonicalised once at the DTO boundary, so the counter and the account lookup cannot
/// disagree about which account is being attacked.
///
/// The source check is charged first and returns early, so a source already over its
/// threshold cannot go on inflating an arbitrary account's counter and lock its owner out.
///
/// **It is also the only handler that reports on both dimensions, and the only one that clears
/// anything** (escalating-backoff technical-spec §5, §6). A 401 is reported to the source and
/// to the account; a success clears the account's escalation entirely and touches the source's
/// not at all. That asymmetry is what makes somebody who mistypes twice and then gets it right
/// carry no memory of the two mistakes, without handing an attacker who holds one valid account
/// a way to reset their own source penalty — see [`IRateLimiter::clear_account`].
#[utoipa::path(
    post,
    path = "/api/auth/login",
    tag = "auth",
    summary = "Exchange credentials for a token pair",
    description = "A wrong password and an address with no account are the same 401 with \
        the same code and take the same time to answer, so neither the body nor the clock \
        tells a caller whether an address is registered. Repeated failures lengthen the \
        wait; one success clears it.",
    request_body(content = LoginRequest, description = "Email address and password."),
    responses(
        (status = 200, description = "Signed in.", body = TokenPairResponse),
        (status = 401, response = docs::Unauthorized),
        (status = 413, response = docs::PayloadTooLarge),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 429, response = docs::TooManyRequests),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn login(
    ClientAddr(ip): ClientAddr,
    State(limiter): State<Arc<dyn IRateLimiter>>,
    State(auth): State<Arc<dyn IAuthService>>,
    body: Result<Json<LoginRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<TokenPairResponse>), AppError> {
    let limit = RateLimit::charge_source(&*limiter, Endpoint::Login, ip).await?;

    let req = validated(body)?;
    limit.charge_account(&req.email).await?;

    let outcome = auth.login(&req.email, &req.password).await;

    limit
        .report(&outcome, &AppError::InvalidCredentials, Some(&req.email))
        .await;

    let tokens = outcome?;
    Ok((StatusCode::OK, Json(tokens.into())))
}

/// `POST /api/auth/refresh` — redeem a refresh token for a new pair, consuming the old one.
///
/// 200 with the rotated pair on success; 429 `RATE_LIMITED` past the per-source threshold;
/// 401 `INVALID_REFRESH_TOKEN` for an unknown, expired, or already-consumed token (a replay);
/// 422 `VALIDATION` for a body missing the token.
///
/// Source dimension only: the body carries an opaque token and no account identifier, and the
/// account it belongs to is not known until the service has already done the lookup the limit
/// exists to bound. The token itself is a credential and is never used as a key (security §2).
/// A 401 is reported back to that source as a failure, and to nothing else — there is no
/// account in hand to escalate even after the service has answered, which is the same reason
/// this endpoint charges no account counter.
#[utoipa::path(
    post,
    path = "/api/auth/refresh",
    tag = "auth",
    summary = "Rotate a refresh token for a fresh pair",
    description = "The presented refresh token is consumed and a new pair issued, so store \
        both of the returned tokens and discard the ones you sent. A token that is unknown, \
        expired, or already spent is a 401 with `INVALID_REFRESH_TOKEN`; presenting a spent \
        token is how a stolen one is noticed.",
    request_body(content = RefreshRequest, description = "The refresh token to redeem."),
    responses(
        (status = 200, description = "A fresh token pair; the presented token is now spent.", body = TokenPairResponse),
        (status = 401, response = docs::Unauthorized),
        (status = 413, response = docs::PayloadTooLarge),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 429, response = docs::TooManyRequests),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn refresh(
    ClientAddr(ip): ClientAddr,
    State(limiter): State<Arc<dyn IRateLimiter>>,
    State(auth): State<Arc<dyn IAuthService>>,
    body: Result<Json<RefreshRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<TokenPairResponse>), AppError> {
    let limit = RateLimit::charge_source(&*limiter, Endpoint::Refresh, ip).await?;

    let req = validated(body)?;
    let outcome = auth.refresh(&req.refresh_token).await;

    limit
        .report(&outcome, &AppError::InvalidRefreshToken, None)
        .await;

    let tokens = outcome?;
    Ok((StatusCode::OK, Json(tokens.into())))
}

/// `POST /api/auth/logout` — sign one device out by consuming its refresh token (D110).
///
/// **204 with an empty body whatever state the token was in**: live, spent, unknown, or
/// expired (session-revocation technical-spec §6). 429 `RATE_LIMITED` past the per-source
/// threshold; 422 `VALIDATION` for a body missing the token.
///
/// Source dimension only, on a counter of its own, so a burst of sign-outs cannot lock a source
/// out of refreshing (D33). Nothing is reported to it: a dead token is no failure here (§13.14).
/// No `CurrentUser`, so an `Authorization` header is never read. The access token issued with
/// the refresh token is not ended.
#[utoipa::path(
    post,
    path = "/api/auth/logout",
    tag = "auth",
    summary = "Sign one device out",
    description = "Consumes the refresh token in the body, so it can no longer be rotated. \
        The answer is 204 whether that token was live, already spent, unknown or expired. The \
        access token issued with it is not ended: it is accepted until it expires \
        (`expiresIn`). Discard both whatever the answer, a 429 included.",
    request_body(content = RefreshRequest, description = "The refresh token to end."),
    responses(
        (status = 204, description = "Signed out, or there was nothing to sign out. Empty body."),
        (status = 413, response = docs::PayloadTooLarge),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 429, response = docs::TooManyRequests),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn logout(
    ClientAddr(ip): ClientAddr,
    State(limiter): State<Arc<dyn IRateLimiter>>,
    State(auth): State<Arc<dyn IAuthService>>,
    body: Result<Json<RefreshRequest>, JsonRejection>,
) -> Result<StatusCode, AppError> {
    RateLimit::charge_source(&*limiter, Endpoint::Logout, ip).await?;

    let req = validated(body)?;
    auth.logout(&req.refresh_token).await?;

    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/auth/forgot-password` — ask for a one-time code by email.
///
/// **202 with an empty body, whatever the submitted address turns out to be**: registered,
/// unregistered, soft-deleted, or unreachable by any relay (password-reset technical-spec §9,
/// §10). 429 `RATE_LIMITED` past either threshold; 422 `VALIDATION` for a malformed body. No
/// other answer exists, and adding one — a 404 for an unknown address, a 502 when the relay
/// refuses — *is* the account-enumeration oracle the empty 202 exists to close.
///
/// **Two dimensions, and deliberately not the two sign-in uses.** The source is charged first
/// (D29), so a source already over its threshold returns before it can go on inflating a
/// counter keyed on somebody else's mailbox. The second is the **recipient** dimension
/// (`rl:mail:{email}`, D33): a mailbomb limit on how many messages one address can be made to
/// receive, three an hour against sign-in's five attempts a quarter-hour — different budgets
/// protecting different things, which is why it is its own key space and not a share of
/// [`IRateLimiter::check_account`]'s.
///
/// It is charged **unconditionally**, before the service resolves the account and therefore
/// never contingent on the account existing. Charging it only for a known address would make
/// the limiter itself the oracle: a registered address would start being refused after three
/// requests while an unregistered one was accepted forever, and the difference in status code
/// would answer precisely the question the empty 202 refuses to.
///
/// The account dimension is **not** charged, which looks like an omission and is not (D33): a
/// stranger who merely knows an address could otherwise exhaust that account's *sign-in*
/// allowance by repeatedly asking for a reset, locking its owner out of the front door with no
/// credential at all. The reset flow's per-account control is the code's attempt budget, which
/// is stricter and IP-independent.
#[utoipa::path(
    post,
    path = "/api/auth/forgot-password",
    tag = "auth",
    summary = "Email a password-reset code",
    description = "Always 202 with an empty body, whether or not the address has an \
        account, and after the same elapsed time either way: this endpoint tells a caller \
        nothing about who is registered. If the address does have an account, a six-digit \
        code is emailed; it is single-use and expires.",
    request_body(content = ForgotPasswordRequest, description = "The email address to send a code to."),
    responses(
        (status = 202, description = "Accepted. Empty body, and the same answer for an address with no account."),
        (status = 413, response = docs::PayloadTooLarge),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 429, response = docs::TooManyRequests),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn forgot_password(
    ClientAddr(ip): ClientAddr,
    State(floor): State<PasswordResetFloor>,
    State(limiter): State<Arc<dyn IRateLimiter>>,
    State(auth): State<Arc<dyn IAuthService>>,
    body: Result<Json<ForgotPasswordRequest>, JsonRejection>,
) -> Result<StatusCode, AppError> {
    let limit = RateLimit::charge_source(&*limiter, Endpoint::ForgotPassword, ip).await?;

    let deadline = Instant::now() + floor.0;

    let outcome = async {
        let req = validated(body)?;
        limit.charge_recipient(&req.email).await?;

        auth.request_password_reset(&req.email).await
    }
    .await;

    hold_until(deadline, outcome).await?;
    Ok(StatusCode::ACCEPTED)
}

/// `POST /api/auth/reset-password` — redeem a code and set a new password.
///
/// **204 with an empty body** on success, and deliberately **no token pair**: the person has
/// proven possession of a mailbox, not knowledge of a password, and an emailed six-digit code
/// must not mint a session on the same request that has just revoked every other one
/// (password-reset technical-spec §14 decision 8). 401 `INVALID_OTP` for every rejection —
/// unknown account, no live code, wrong code, expired, already consumed, budget spent: six
/// causes, one opaque answer (§11). 429 `RATE_LIMITED` past the source threshold; 422
/// `VALIDATION` for a body whose code is not six ASCII digits or whose new password is
/// outside the bounds registration applies.
///
/// **The source dimension only.** No recipient dimension, because this endpoint sends no
/// message and so has no mailbox to protect. No account dimension, for the reason D33 records
/// and this handler is the sharper case of: an unauthenticated stranger who knows an address
/// could spray wrong codes at it and drain that account's *sign-in* allowance, which is a
/// lockout primitive handed out for free. What bounds guessing here is the per-code attempt
/// budget, charged across every live code for the account inside the service's transaction —
/// stricter than a counter, and independent of how many addresses the guesser sprays from.
///
/// A 401 is reported as a failure **to the source and never to the account**, which is D33
/// applied unchanged to the escalation mechanism (escalating-backoff technical-spec §6): an
/// unauthenticated stranger must not be able to spend — or now to escalate — a known account's
/// allowance from an endpoint that never proved anything about that account. The source
/// escalation is aimed at a sprayer working across many accounts, which is the thing the
/// per-code budget does not see.
#[utoipa::path(
    post,
    path = "/api/auth/reset-password",
    tag = "auth",
    summary = "Set a new password using an emailed code",
    description = "On success every refresh token for that account is destroyed and any \
        open socket is closed, so every other session is signed out; a password-changed \
        notice is queued in the same transaction. A wrong, expired, spent, or over-tried \
        code is one 401 with `INVALID_OTP` — the body never says which.",
    request_body(content = ResetPasswordRequest, description = "Email address, the six-digit code, and the new password."),
    responses(
        (status = 204, description = "The password was changed and every other session was signed out. Empty body."),
        (status = 401, response = docs::Unauthorized),
        (status = 413, response = docs::PayloadTooLarge),
        (status = 422, response = docs::UnprocessableEntity),
        (status = 429, response = docs::TooManyRequests),
        (status = 500, response = docs::InternalServerError),
    ),
)]
pub async fn reset_password(
    ClientAddr(ip): ClientAddr,
    State(floor): State<PasswordResetFloor>,
    State(limiter): State<Arc<dyn IRateLimiter>>,
    State(auth): State<Arc<dyn IAuthService>>,
    body: Result<Json<ResetPasswordRequest>, JsonRejection>,
) -> Result<StatusCode, AppError> {
    let limit = RateLimit::charge_source(&*limiter, Endpoint::ResetPassword, ip).await?;

    let deadline = Instant::now() + floor.0;

    let outcome = async {
        let req = validated(body)?;
        let decided = auth
            .reset_password(&req.email, &req.code, &req.new_password)
            .await;

        limit.report(&decided, &AppError::InvalidOtp, None).await;

        decided
    }
    .await;

    hold_until(deadline, outcome).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Hold `outcome` until `deadline` has passed, then return it unchanged — the response-time
/// floor both password-reset handlers apply (password-reset technical-spec §9).
async fn hold_until<T>(deadline: Instant, outcome: Result<T, AppError>) -> Result<T, AppError> {
    if matches!(outcome, Err(AppError::RateLimited)) {
        return outcome;
    }

    tokio::time::sleep_until(deadline).await;
    outcome
}

#[cfg(test)]
#[path = "../../../tests/web/controllers/auth.rs"]
mod tests;
