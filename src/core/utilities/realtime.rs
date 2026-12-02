//! The realtime push seam.

use async_trait::async_trait;

use crate::utilities::realtime::{CloseCode, RealtimeMessage};

/// The realtime push seam: send one message to an account's live connections, and close them
/// (realtime-websocket-push technical-spec §7). **Bare `§` references in this trait and in its
/// two methods are to that spec.**
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait IRealtimePush: Send + Sync {
    /// Push `message` to every live connection belonging to `user_id`, once each.
    async fn send_to_user(&self, user_id: i64, message: &RealtimeMessage);

    /// Close every live connection belonging to `user_id` with `code`, after anything already
    /// queued for it.
    async fn disconnect_user(&self, user_id: i64, code: CloseCode);
}

/// Compile-time proof that [`IRealtimePush`] is dyn-compatible (object-safe).
const _ASSERT_DYN: fn(&dyn IRealtimePush) = |_| {};
