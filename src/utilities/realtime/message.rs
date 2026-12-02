//! The client contract's data half: the envelope every pushed message travels in, the
//! message-type discriminator, and the close-code table (realtime-websocket-push
//! technical-spec §5). **Bare `§` references in this module are to that spec.**

use serde::Deserialize;
use serde::Serialize;
use serde_json::Map;
use serde_json::Value;

/// The numeric type of a WebSocket close code — axum's alias for `u16`, re-exported so the
/// table below and everything that reads it name one type.
pub use axum::extract::ws::CloseCode;

/// `1001` Going Away — the server is shutting down (§14). **Reconnect, with backoff:** in a
/// multi-instance deployment another instance is already serving, and in a single-instance
/// one the process is coming back.
pub const CLOSE_GOING_AWAY: CloseCode = axum::extract::ws::close_code::AWAY;

/// `1009` Message Too Big — the client sent a non-control frame over the inbound cap (§9).
/// **Do not reconnect and retry:** the frame will be too big the next time too. Fix the
/// client.
pub const CLOSE_MESSAGE_TOO_BIG: CloseCode = axum::extract::ws::close_code::SIZE;

/// `4001` — session revoked: the account's password changed (§7). **Do not reconnect on the
/// same credential:** obtain a new one first, because the one this socket was opened with is
/// being repudiated.
pub const CLOSE_SESSION_REVOKED: CloseCode = 4001;

/// `4002` — the access token that opened this socket has expired (§10). **Reconnect with a
/// fresh token.**
pub const CLOSE_TOKEN_EXPIRED: CloseCode = 4002;

/// `4003` — the client fell behind its outbound queue and the connection was dropped (§9.3).
/// **Reconnect, and resynchronise:** messages were missed, and there is no replay.
pub const CLOSE_CLIENT_TOO_SLOW: CloseCode = 4003;

/// One message pushed from the server to a client: a type and its payload, and nothing else
/// (§5).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RealtimeMessage {
    /// The discriminator — `type` on the wire, because `type` is a Rust keyword and cannot be
    /// a field name. This rename is the one thing the wire name depends on; the *values* it
    /// takes are [`MessageType`]'s, spelled there.
    #[serde(rename = "type")]
    message_type: MessageType,

    /// Type-specific data, and `{}` when there is none.
    #[serde(default)]
    payload: Map<String, Value>,
}

impl RealtimeMessage {
    /// A `session.revoked` message with an empty payload — every session for this account has
    /// been signed out, and this socket is about to be closed with
    /// [`CLOSE_SESSION_REVOKED`] (§7).
    #[must_use]
    pub fn session_revoked() -> Self {
        Self {
            message_type: MessageType::SessionRevoked,
            payload: Map::new(),
        }
    }
}

/// The set of things the server can push, as the stable strings a client matches on (§5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageType {
    /// `session.revoked` — the account's password changed and every session was signed out
    /// (§7). Empty payload.
    #[serde(rename = "session.revoked")]
    SessionRevoked,
}

#[cfg(test)]
#[path = "../../../tests/utilities/realtime/message.rs"]
mod tests;
