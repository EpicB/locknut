//! The outbound mail seam.

use std::time::Duration;

use async_trait::async_trait;

use crate::core::settings::error::AppError;

/// The outbound mail seam: **one method per message, taking the data and not the rendered
/// text** (password-reset technical-spec §7, D15).
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait IEmailSender: Send + Sync {
    /// Send the password-reset message carrying `code` to `to`, rendering it here.
    ///
    /// # Errors
    /// [`AppError`] when the message cannot be built from configuration and these arguments
    /// — a `From` header the library rejects, an address it will not parse — or when the
    /// relay refuses it. **The reset flow does not surface it**: the send is spawned and its
    /// failure logged rather than awaited, because relay latency on the response path is an
    /// enumeration oracle and relay reachability is not the client's business (technical-spec
    /// §9, §11, §14 decision 10).
    async fn send_password_reset(
        &self,
        to: &str,
        code: &str,
        ttl: Duration,
        max_attempts: u32,
    ) -> Result<(), AppError>;

    /// Send the password-changed notice to `to`, rendering it here.
    ///
    /// # Errors
    /// [`AppError`] when the message cannot be built from configuration and this address — a
    /// `From` header the library rejects, an address it will not parse — or when the relay
    /// refuses it. **No client ever sees it, and it is no longer dropped.**
    ///
    /// **The caller is the delivery worker** (`src/utilities/workflows/worker.rs::Worker::deliver_next`,
    /// background-task-runner technical-spec §7.2), not a task a reset request left behind.
    /// `reset_within` queues an `outbox_messages` row inside the reset's own unit of work
    /// (§4), and a later worker pass claims that row, reads the address off the account row
    /// it names (§7.4) and calls this method. So a returned error ends as a WARN and a retry
    /// on an exponential schedule, and becomes an ERROR and a buried row only once the
    /// attempt budget is spent (§8) — at-least-once delivery, where this paragraph used to
    /// describe one detached attempt whose failure was logged against a `user_id` and
    /// forgotten.
    ///
    /// That change is D63 superseding D31 and D55 **for this message only**, and the reason
    /// is the asymmetry that was already recorded here: a dropped reset code is
    /// self-correcting, because somebody is standing at a screen waiting for it and will ask
    /// again, and a dropped password-changed notice is not, because its entire purpose is to
    /// reach somebody who does not yet know anything happened.
    /// [`send_password_reset`](Self::send_password_reset) stays detached and stays under
    /// D31 — a durable row for it would hold a live one-time code in plaintext at rest
    /// (§2(b)) — so the two methods on this trait now reach the relay by two different
    /// routes, and this is the one with a queue behind it.
    async fn send_password_changed(&self, to: &str) -> Result<(), AppError>;
}

/// Compile-time proof that [`IEmailSender`] is dyn-compatible (object-safe).
const _ASSERT_DYN: fn(&dyn IEmailSender) = |_| {};

#[cfg(test)]
#[path = "../../../tests/core/notifications/email.rs"]
mod tests;
