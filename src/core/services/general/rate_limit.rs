//! The rate-limiting contract and the endpoints it budgets.

use std::net::IpAddr;

use async_trait::async_trait;

use crate::core::settings::error::AppError;

/// The rate-limited credential endpoints (technical-spec §13, security §9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    /// `POST /api/auth/register`.
    Register,
    /// `POST /api/auth/login`.
    Login,
    /// `POST /api/auth/refresh`.
    Refresh,
    /// `POST /api/auth/logout` — sign one device out (session-revocation technical-spec §6).
    Logout,
    /// `POST /api/auth/forgot-password` — request a reset code by email
    /// (password-reset technical-spec §10, §12).
    ForgotPassword,
    /// `POST /api/auth/reset-password` — redeem a reset code and set a new password
    /// (password-reset technical-spec §10, §12).
    ResetPassword,
}

impl Endpoint {
    /// The endpoint's segment in a rate-limit key, e.g. the `login` of `rl:src:login:{ip}`.
    #[must_use]
    pub fn as_key_segment(self) -> &'static str {
        match self {
            Self::Register => "register",
            Self::Login => "login",
            Self::Refresh => "refresh",
            Self::Logout => "logout",
            Self::ForgotPassword => "forgot-password",
            Self::ResetPassword => "reset-password",
        }
    }
}

/// The abuse throttle in front of the six public credential endpoints, and — with the
/// opposite posture — in front of the five public reads (D22, D29, D33, D37,
/// technical-spec §13, password-reset technical-spec §12, public-read technical-spec §2, §5,
/// security §9 \[HARD\]).
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait IRateLimiter: Send + Sync {
    /// Count one attempt against `ip` for `endpoint`, and refuse it if the source is past its
    /// threshold.
    ///
    /// # Errors
    /// [`AppError::RateLimited`] (429 `RATE_LIMITED`) when the source is over its threshold,
    /// **and** when the counter store cannot be reached (fail closed, D22).
    async fn check_source(&self, endpoint: Endpoint, ip: IpAddr) -> Result<(), AppError>;

    /// Count one attempt against the account named by `email`, and refuse it if that account
    /// is past its threshold.
    ///
    /// # Errors
    /// [`AppError::RateLimited`] (429 `RATE_LIMITED`) when the account is over its threshold,
    /// **and** when the counter store cannot be reached (fail closed, D22).
    async fn check_account(&self, email: &str) -> Result<(), AppError>;

    /// Count one message against the mailbox named by `email`, and refuse it if that mailbox
    /// has been sent too many already.
    ///
    /// # Errors
    /// [`AppError::RateLimited`] (429 `RATE_LIMITED`) when the recipient is over its threshold,
    /// **and** when the counter store cannot be reached (fail closed, D22, D29). A 429 here is
    /// not an existence oracle: it is keyed on an address the caller already named and answers
    /// only "you have asked too often" (technical-spec §9).
    async fn check_recipient(&self, email: &str) -> Result<(), AppError>;

    /// Count one public catalogue read from `ip` and say whether it is admitted (public-read
    /// technical-spec §2, §5).
    async fn admits_public_read(&self, ip: IpAddr) -> bool;

    /// Report that the attempt just decided for `ip` on `endpoint` **was wrong**, and escalate
    /// that source if this report fills its failure window (escalating-backoff technical-spec
    /// §5, §6, security §9 \[HARD\]'s third bullet).
    async fn record_source_failure(&self, endpoint: Endpoint, ip: IpAddr);

    /// Report that the sign-in just decided for the account named by `email` **was wrong**, and
    /// escalate that account if this report fills its failure window.
    async fn record_account_failure(&self, email: &str);

    /// Wipe the escalation state of the account named by `email` — its failure tally, its
    /// escalation step, and any delay in force — because somebody just proved they hold the
    /// credential.
    async fn clear_account(&self, email: &str);
}

/// Compile-time proof that [`IRateLimiter`] is dyn-compatible (object-safe).
const _ASSERT_DYN: fn(&dyn IRateLimiter) = |_| {};

#[cfg(test)]
#[path = "../../../../tests/core/services/general/rate_limit.rs"]
mod tests;
