//! The realtime WebSocket upgrade route: authenticated, and bound to the verified account.

use std::sync::Arc;

use axum::extract::{State, WebSocketUpgrade};
use axum::http::HeaderMap;
use axum::http::header::{AUTHORIZATION, SEC_WEBSOCKET_PROTOCOL};
use axum::response::Response;
use tracing::Instrument;

use crate::core::settings::error::AppError;
use crate::utilities::realtime::socket::{self, SocketLimits};
use crate::web::middlewares::current_user::{authenticate_carried_token, bearer_token};
use crate::web::startup::AppState;

/// The subprotocol name a client offers beside its token, and the only value this server ever
/// negotiates back (§2).
pub const REALTIME_SUBPROTOCOL: &str = "rust-backend.realtime.v1";

/// Largest inbound frame and message the transport will assemble, in bytes.
const MAX_TRANSPORT_FRAME_BYTES: usize = 2 * 16 * 1024;

/// `GET /ws` — authenticate the caller, take a connection slot, and hand over the socket.
///
/// # Errors
/// [`AppError::Unauthenticated`] (401 `UNAUTHENTICATED`) for every rejected credential —
/// absent, malformed, unverifiable, or belonging to an account that is gone or soft-deleted —
/// with one body for all of them (criteria 1-3).
///
/// [`AppError::RateLimited`] (429 `RATE_LIMITED`) when the account already holds
/// `realtime.max_connections_per_user` connections on this instance. Existing connections are
/// left untouched: the new one is refused, none is evicted (criterion 12).
///
/// [`AppError::Database`] (500) if the account lookup itself fails. A pool that will not
/// answer is a server fault, not a failed authentication, and telling the client to
/// re-authenticate would be telling it to retry something that cannot help.
pub async fn ws(
    State(state): State<AppState>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response, AppError> {
    let token = carried_token(&headers)?;
    let (user, expires_at) = authenticate_carried_token(&state, token).await?;

    let handle = match state.registry.register(user.user_id) {
        Ok(handle) => handle,
        Err(error) => {
            tracing::warn!(
                user_id = user.user_id,
                cap = state.settings.realtime.max_connections_per_user,
                "websocket upgrade refused: account is at its per-instance connection cap"
            );
            return Err(error);
        }
    };

    let limits = SocketLimits::new(&state.settings.realtime, expires_at.as_unix_seconds());
    let registry = Arc::clone(&state.registry);
    let shutdown = state.shutdown.subscribe();

    let drain = state.socket_drain.clone();

    let user_id = handle.user_id();
    let connection_id = handle.connection_id();
    let orphaned = Arc::clone(&state.registry);

    let span = tracing::Span::current();

    Ok(upgrade
        .max_message_size(MAX_TRANSPORT_FRAME_BYTES)
        .max_frame_size(MAX_TRANSPORT_FRAME_BYTES)
        .protocols([REALTIME_SUBPROTOCOL])
        .on_failed_upgrade(move |_error| {
            orphaned.deregister(user_id, connection_id);
            tracing::debug!(
                user_id,
                connection_id,
                "websocket upgrade failed after registering; connection slot released"
            );
        })
        .on_upgrade(move |socket| {
            socket::run(socket, handle, registry, limits, shutdown, drain).instrument(span)
        }))
}

/// The token, from whichever carrier brought it: `Authorization: Bearer` first, else the
/// subprotocol offer (§2).
///
/// # Errors
/// [`AppError::Unauthenticated`] for every shape that yields no token, indistinguishably: no
/// headers, a broken `Authorization`, a header whose bytes are not visible ASCII, an offer
/// missing the fixed name, and an offer carrying the name alone.
fn carried_token(headers: &HeaderMap) -> Result<&str, AppError> {
    if headers.contains_key(AUTHORIZATION) {
        return bearer_token(headers);
    }

    let mut named = false;
    let mut token = None;

    for value in headers.get_all(SEC_WEBSOCKET_PROTOCOL) {
        let value = value.to_str().map_err(|_| AppError::Unauthenticated)?;

        for offer in value.split(',').map(str::trim) {
            if offer == REALTIME_SUBPROTOCOL {
                named = true;
            } else if token.is_none() && !offer.is_empty() {
                token = Some(offer);
            }
        }
    }

    if !named {
        return Err(AppError::Unauthenticated);
    }

    token.ok_or(AppError::Unauthenticated)
}

#[cfg(test)]
#[path = "../../../tests/web/controllers/ws.rs"]
mod tests;
