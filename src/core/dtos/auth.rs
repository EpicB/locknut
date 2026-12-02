//! Credential DTOs — the bodies the register, sign-in, refresh, sign-out, and password-reset
//! handlers exchange (technical-spec §11; password-reset technical-spec §10).

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;
use validator::{Validate, ValidationError};

use crate::core::extensions::reset_code::RESET_CODE_LEN;
use crate::core::services::general::auth::IssuedTokens;

/// The lower bound every plaintext password in this API is measured against.
const PASSWORD_MIN_LEN: u64 = 8;

/// The upper bound on a plaintext password — see [`PASSWORD_MIN_LEN`]. The two are one rule and
/// are never edited apart.
const PASSWORD_MAX_LEN: u64 = 128;

/// The one spelling of an address everything below the wire compares on: trimmed, then
/// lowercased.
pub(crate) fn canonical_email(submitted: &str) -> String {
    submitted.trim().to_lowercase()
}

/// Runs [`canonical_email`] over the `email` field of both request bodies as serde builds them,
/// so **no request body can produce a [`RegisterRequest`] or a [`LoginRequest`] carrying a
/// non-canonical address at all**.
fn deserialize_canonical_email<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let submitted = String::deserialize(deserializer)?;
    Ok(canonical_email(&submitted))
}

/// Rejects any `code` that is not exactly [`RESET_CODE_LEN`] ASCII digits, at the boundary
/// (password-reset technical-spec §10, security.md §5 \[HARD\]).
fn validate_reset_code(code: &str) -> Result<(), ValidationError> {
    if code.len() == RESET_CODE_LEN && code.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(());
    }

    Err(ValidationError::new("reset_code"))
}

/// A registration: the email, password, and display name a new account is created from.
#[derive(Deserialize, Validate, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RegisterRequest {
    /// The account email, at most 320 characters.
    ///
    /// Trimmed and lower-cased before it is stored, so two addresses that differ only in
    /// surrounding space or letter case are the same account.
    #[serde(deserialize_with = "deserialize_canonical_email")]
    #[validate(email, length(max = 320))]
    pub email: String,

    /// The password: 8 to 128 characters. No other composition rule is imposed.
    #[validate(length(min = PASSWORD_MIN_LEN, max = PASSWORD_MAX_LEN))]
    pub password: String,

    /// The display name: 1 to 200 characters, and not blank.
    #[validate(length(min = 1, max = 200))]
    pub full_name: String,
}

/// Redacts `password`; shows `email` and `full_name`.
impl fmt::Debug for RegisterRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegisterRequest")
            .field("email", &self.email)
            .field("password", &"[redacted]")
            .field("full_name", &self.full_name)
            .finish()
    }
}

/// A sign-in: the email and password presented for authentication.
///
/// The same `email` and `password` rules as a registration, so a password one accepted the
/// other accepts too.
#[derive(Deserialize, Validate, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LoginRequest {
    /// The account email, at most 320 characters, trimmed and lower-cased before it is
    /// matched — so it is enough that it spells the same address it was registered with.
    #[serde(deserialize_with = "deserialize_canonical_email")]
    #[validate(email, length(max = 320))]
    pub email: String,

    /// The password: 8 to 128 characters, the same bounds registration applies.
    #[validate(length(min = PASSWORD_MIN_LEN, max = PASSWORD_MAX_LEN))]
    pub password: String,
}

/// Redacts `password`; shows `email`.
impl fmt::Debug for LoginRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginRequest")
            .field("email", &self.email)
            .field("password", &"[redacted]")
            .finish()
    }
}

/// A presented refresh token: rotated by refresh, consumed by sign-out.
///
/// A blank token is a 422 on both. An unusable one is a 401 `INVALID_REFRESH_TOKEN` on refresh,
/// and the same 204 as a live one on sign-out.
#[derive(Deserialize, Validate, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RefreshRequest {
    /// The refresh token exactly as it was issued. Treat it as a credential: it is worth an
    /// account.
    #[validate(length(min = 1))]
    pub refresh_token: String,
}

/// Redacts `refresh_token`.
impl fmt::Debug for RefreshRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RefreshRequest")
            .field("refresh_token", &"[redacted]")
            .finish()
    }
}

/// A request for a password-reset code: the address to send it to, and nothing else.
///
/// Any other field is rejected rather than ignored. The endpoint answers 202 either way, so
/// this body never reveals whether the address names an account.
#[derive(Deserialize, Validate, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForgotPasswordRequest {
    /// The address a code is requested for: at most 320 characters, trimmed and lower-cased
    /// before it is matched.
    #[serde(deserialize_with = "deserialize_canonical_email")]
    #[validate(email, length(max = 320))]
    pub email: String,
}

/// Redacts `email`, which is the whole struct.
impl fmt::Debug for ForgotPasswordRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ForgotPasswordRequest")
            .field("email", &"[redacted]")
            .finish()
    }
}

/// A password reset: the address, the emailed code, and the new password, in one request.
///
/// There is no separate "verify the code" step. A body of the wrong shape is a 422 naming the
/// field; a well-shaped body with a code that does not authenticate is a 401 `INVALID_OTP`,
/// which never says whether the address has an account. Any field other than these three is
/// rejected.
#[derive(Deserialize, Validate, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResetPasswordRequest {
    /// The address the code was sent to: at most 320 characters, trimmed and lower-cased
    /// before it is matched.
    #[serde(deserialize_with = "deserialize_canonical_email")]
    #[validate(email, length(max = 320))]
    pub email: String,

    /// The code from the email: exactly six ASCII digits. Anything else is a 422 and is not
    /// counted against the code's attempt limit.
    #[validate(custom(function = validate_reset_code))]
    pub code: String,

    /// The replacement password: 8 to 128 characters, the same bounds registration applies.
    #[validate(length(min = PASSWORD_MIN_LEN, max = PASSWORD_MAX_LEN))]
    pub new_password: String,
}

/// Redacts every field: two live credentials and one PII address.
impl fmt::Debug for ResetPasswordRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResetPasswordRequest")
            .field("email", &"[redacted]")
            .field("code", &"[redacted]")
            .field("new_password", &"[redacted]")
            .finish()
    }
}

/// The token pair returned by register, sign-in, and refresh.
///
/// Both tokens are live credentials. Send the access token as `Authorization: Bearer <token>`
/// and keep the refresh token to exchange for a new pair when the access token expires.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TokenPairResponse {
    /// The access token, to be sent as `Authorization: Bearer <token>`.
    pub access_token: String,

    /// The refresh token, to be exchanged for a new pair. Returned once; store it safely.
    pub refresh_token: String,

    /// The access token's lifetime in seconds, so a client can refresh ahead of expiry
    /// without parsing the token.
    pub expires_in: i64,
}

/// Maps the domain [`IssuedTokens`] straight onto the wire pair — the three fields carry
/// across unchanged.
impl From<IssuedTokens> for TokenPairResponse {
    fn from(tokens: IssuedTokens) -> Self {
        Self {
            access_token: tokens.access_token,
            refresh_token: tokens.refresh_token,
            expires_in: tokens.expires_in,
        }
    }
}

/// Redacts both token fields; prints `expires_in` as-is.
impl fmt::Debug for TokenPairResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenPairResponse")
            .field("access_token", &"[redacted]")
            .field("refresh_token", &"[redacted]")
            .field("expires_in", &self.expires_in)
            .finish()
    }
}

#[cfg(test)]
#[path = "../../../tests/core/dtos/auth.rs"]
mod tests;
