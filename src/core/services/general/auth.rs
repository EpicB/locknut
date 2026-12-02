//! The credential-operations contract and the token pair it issues.

use std::fmt;

use async_trait::async_trait;

use crate::core::settings::error::AppError;

/// The token pair a sign-in path issues, before it becomes a wire DTO.
#[derive(Clone)]
pub struct IssuedTokens {
    /// The signed HS256 access JWT (`src/web/extensions/jwt.rs`). A **live credential**: returned once
    /// in the issuing response, never logged.
    pub access_token: String,
    /// The opaque refresh-token **plaintext** (`src/web/extensions/refresh_token.rs`). A **live
    /// credential** handed to the client once; only its SHA-256 hash is ever stored.
    pub refresh_token: String,
    /// The access token's lifetime in seconds, from `AuthSettings.access_ttl_secs`, so the
    /// client refreshes ahead of expiry without parsing the JWT's `exp` (technical-spec §8,
    /// §11). `i64` matches the JWT `exp` / `chrono::Duration` the signer works in; the impl
    /// converts the `u64` setting into it. Not a secret.
    pub expires_in: i64,
}

/// Redacts both token fields; prints `expires_in` as-is.
impl fmt::Debug for IssuedTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssuedTokens")
            .field("access_token", &"[redacted]")
            .field("refresh_token", &"[redacted]")
            .field("expires_in", &self.expires_in)
            .finish()
    }
}

/// Registration, sign-in, refresh, sign-out, and password reset — the six credential operations
/// (technical-spec §6, §7, §8, §11; password-reset technical-spec §6; session-revocation
/// technical-spec §6).
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait IAuthService: Send + Sync {
    /// Register a new account and sign it in, returning a token pair (spec.md: 201 + a token
    /// pair).
    ///
    /// # Errors
    /// [`AppError::EmailExists`] (409) when the email already belongs to a live account,
    /// including the partial-unique-index backstop if two registrations race (§15);
    /// [`AppError::Database`] (500) for any other persistence fault.
    async fn register(
        &self,
        email: &str,
        password: &str,
        full_name: &str,
    ) -> Result<IssuedTokens, AppError>;

    /// Sign in with an email and password, returning a token pair and stamping the account's
    /// `last_login`.
    ///
    /// # Errors
    /// [`AppError::InvalidCredentials`] (401) for an unknown email, a wrong password, or a
    /// soft-deleted account — the three deliberately indistinguishable; [`AppError::Database`]
    /// (500) for a persistence fault.
    async fn login(&self, email: &str, password: &str) -> Result<IssuedTokens, AppError>;

    /// Redeem a refresh token, returning a new token pair and consuming the presented one
    /// (single use).
    ///
    /// # Errors
    /// [`AppError::InvalidRefreshToken`] (401) for an unknown, expired, or already-consumed
    /// token, or one issued before the account's latest password reset; [`AppError::Database`]
    /// (500) for a persistence fault.
    async fn refresh(&self, refresh_token: &str) -> Result<IssuedTokens, AppError>;

    /// Sign one device out: consume the presented refresh token so it can never rotate,
    /// answering `Ok(())` whether it was live, spent, unknown or expired. It ends nothing else:
    /// the access token issued with it is accepted until it expires, no socket is touched, and
    /// the account's session version does not move (D110).
    ///
    /// # Errors
    /// [`AppError::Database`] (500) for a persistence fault. Nothing else: a token that is not
    /// live is not an error here (D110).
    async fn logout(&self, refresh_token: &str) -> Result<(), AppError>;

    /// Issue a password-reset code for `email` and mail it — returning `Ok(())` **whatever
    /// the address turns out to be**.
    ///
    /// # Errors
    /// [`AppError::Database`] (500) for a persistence fault, or for an entropy failure while
    /// drawing the code. Nothing else, by design — see above before adding a variant.
    async fn request_password_reset(&self, email: &str) -> Result<(), AppError>;

    /// Redeem `code` for `email`, write `new_password`, and end every open session on the
    /// account.
    ///
    /// # Errors
    /// [`AppError::InvalidOtp`] (401) for **every** rejection — unknown account, soft-deleted
    /// account, no live code, a wrong code, an expired one, an already-consumed one, and a
    /// budget already spent. One variant, several causes, deliberately indistinguishable
    /// (§11); [`AppError::Database`] (500) for a persistence fault.
    async fn reset_password(
        &self,
        email: &str,
        code: &str,
        new_password: &str,
    ) -> Result<(), AppError>;
}

/// Compile-time proof that [`IAuthService`] is dyn-compatible (object-safe).
const _ASSERT_DYN: fn(&dyn IAuthService) = |_| {};

#[cfg(test)]
#[path = "../../../../tests/core/services/general/auth.rs"]
mod tests;
