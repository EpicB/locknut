//! The outbound SMS seam.

use async_trait::async_trait;

use crate::core::phone_number::PhoneNumber;
use crate::core::settings::error::AppError;

/// The outbound SMS seam: **one method per message, taking the data and not the rendered
/// text** (outbound-notifications technical-spec §8, D15). **Bare `§` references in this trait
/// and in its method are to that spec.**
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait ISmsSender: Send + Sync {
    /// Send the password-changed notice to `to`, rendering it here.
    ///
    /// # Errors
    /// [`AppError::Notify`] with `channel = "sms"` when the provider refuses the message or
    /// cannot be reached — one variant for the four outcomes §10 classifies, because its
    /// payload is a `&'static str` and therefore **cannot** carry the number, the body, or the
    /// provider's own words about either (§14). The diagnosis is not lost: an impl logs its
    /// classification as fixed text at the point it is computed, and the provider's response
    /// body is never read at all (§10, and §13 as narrowed on 2026-08-03).
    ///
    /// There is no caller to surface this to today, for the reasons the trait doc gives. When
    /// there is one it will be a spawned send whose failure is logged against a `user_id` and
    /// never awaited, exactly as [`IEmailSender`](super::email::IEmailSender)'s two are — and it
    /// inherits D31's cost, which §15 records as sharper for a notice nobody is waiting for.
    async fn send_password_changed(&self, to: &PhoneNumber) -> Result<(), AppError>;
}

/// Compile-time proof that [`ISmsSender`] is dyn-compatible (object-safe).
const _ASSERT_DYN: fn(&dyn ISmsSender) = |_| {};

#[cfg(test)]
#[path = "../../../tests/core/notifications/sms.rs"]
mod tests;
