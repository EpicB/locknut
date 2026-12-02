//! The per-connection task: one socket, one task, one `select!` loop, and one place where
//! the connection ends (realtime-websocket-push technical-spec §9, §10, §14). **Bare `§`
//! references in this module are to that spec.**

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket};
use chrono::Utc;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, MissedTickBehavior, interval_at, sleep_until, timeout};

use crate::core::settings::config::RealtimeSettings;
use crate::utilities::realtime::registry::{ConnectionHandle, ConnectionRegistry, Outbound};
use crate::utilities::realtime::{
    CLOSE_GOING_AWAY, CLOSE_MESSAGE_TOO_BIG, CLOSE_TOKEN_EXPIRED, CloseCode, RealtimeMessage,
};

/// Unanswered pings before the connection is reaped (§9.2).
const MISSED_BEATS_BEFORE_REAP: u32 = 2;

/// Largest inbound non-control frame this task will accept, in bytes (§9.2).
const MAX_INBOUND_FRAME_BYTES: usize = 16 * 1024;

/// Ceiling on how far ahead a token's `exp` may put the close deadline (§10).
const MAX_TOKEN_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);

/// How long the final close frame may take to reach a peer that may not be reading.
const CLOSE_WRITE_TIMEOUT: Duration = Duration::from_secs(2);

/// The two bounds on one connection's life: how often it is probed, and when its credential
/// dies.
#[derive(Clone, Copy, Debug)]
pub struct SocketLimits {
    /// `realtime.heartbeat_interval_secs` as a [`Duration`]. Validated non-zero at boot, so
    /// the [`interval_at`] below cannot be handed a zero period.
    heartbeat_interval: Duration,

    /// The `exp` claim of the access token that opened this socket: seconds since the Unix
    /// epoch, exactly as the JWT carries it.
    token_expires_at: i64,
}

impl SocketLimits {
    /// Read the heartbeat interval off the realtime settings and pair it with the token's
    /// `exp`.
    #[must_use]
    pub fn new(realtime: &RealtimeSettings, token_expires_at: i64) -> Self {
        Self {
            heartbeat_interval: Duration::from_secs(realtime.heartbeat_interval_secs),
            token_expires_at,
        }
    }

    /// The monotonic instant at which this socket must close with [`CLOSE_TOKEN_EXPIRED`].
    fn token_deadline(&self, now: Instant) -> Instant {
        let remaining = token_lifetime(self.token_expires_at, Utc::now().timestamp());
        now.checked_add(remaining).unwrap_or(now)
    }

    /// The monotonic instant of the **first** heartbeat tick: one interval out (§9.2).
    fn heartbeat_start(&self, now: Instant) -> Instant {
        now.checked_add(self.heartbeat_interval).unwrap_or(now)
    }
}

/// Drive one connection until it ends, then deregister it (§9, §10, §14).
///
/// # Panics
///
/// None. Every fallible step is matched, every arithmetic step is checked, and no branch —
/// including the ones only a disconnecting peer reaches — can panic (CLAUDE rule 1, §19
/// risk 2).
pub async fn run(
    mut socket: WebSocket,
    mut handle: ConnectionHandle,
    registry: Arc<ConnectionRegistry>,
    limits: SocketLimits,
    mut shutdown: watch::Receiver<bool>,
    drain: mpsc::Sender<()>,
) {
    let user_id = handle.user_id();
    let connection_id = handle.connection_id();

    tracing::debug!(user_id, connection_id, "websocket connection opened");

    let ending = pump(&mut socket, &mut handle, limits, &mut shutdown).await;

    registry.deregister(user_id, connection_id);

    if let Some(code) = ending.close_code() {
        let close = socket.send(Message::Close(Some(CloseFrame {
            code,
            reason: Utf8Bytes::from_static(""),
        })));
        let _ = timeout(CLOSE_WRITE_TIMEOUT, close).await;
    } else if matches!(ending, Ending::ClientClosed) {
        let _ = timeout(CLOSE_WRITE_TIMEOUT, socket.recv()).await;
    }

    if ending.is_abnormal() {
        tracing::warn!(
            user_id,
            connection_id,
            reason = ending.reason(),
            close_code = ?ending.close_code(),
            "websocket connection closed abnormally"
        );
    } else {
        tracing::debug!(
            user_id,
            connection_id,
            reason = ending.reason(),
            close_code = ?ending.close_code(),
            "websocket connection closed"
        );
    }

    drop(drain);
}

/// Why a connection ended — the return type that makes "one deregistration" possible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ending {
    /// The peer sent a close frame. The transport has already *composed* the answer — "After
    /// receiving a close frame, axum will automatically respond with a close frame if
    /// necessary" (`axum-0.8.9/src/extract/ws.rs:806`) — but composed is not written: the
    /// reply sits queued until the next read, so this task sends no close of its own and
    /// instead reads once more to flush that one (see [`run`] and the module doc).
    ClientClosed,
    /// The stream ended or a read or write failed: the network died, or the peer vanished
    /// without the courtesy of a close frame. Nothing to write, because there is nothing to
    /// write to.
    Transport,
    /// An inbound non-control frame exceeded [`MAX_INBOUND_FRAME_BYTES`].
    FrameTooBig,
    /// The registry queued a close for this connection — `4001` from a password reset (§7),
    /// `4003` from backpressure (§9.3), or any future [`IRealtimePush::disconnect_user`]
    /// caller. The code travels with it because the registry chose it and this task has no
    /// business second-guessing which one it was.
    ///
    /// [`IRealtimePush::disconnect_user`]: crate::core::utilities::realtime::IRealtimePush::disconnect_user
    Queued(CloseCode),
    /// The registry dropped this connection's sender without queueing a close. It should not
    /// happen — every registry path that removes a connection queues a close first, and the
    /// reserved slot in the channel guarantees there is room for it (§9.3) — so it means the
    /// registry itself is gone. Logged as abnormal for that reason.
    QueueClosed,
    /// [`MISSED_BEATS_BEFORE_REAP`] pings went unanswered (§9.2). No close frame: a peer that
    /// has ignored two pings over a minute and a half is not going to read a third frame, and
    /// the close-code table (§5) deliberately has no code for a reap — there is nobody to
    /// tell.
    HeartbeatMissed,
    /// The access token that opened this socket expired (§10).
    TokenExpired,
    /// The process is shutting down (§14) — the watch flipped, its sender was dropped, or it
    /// was already flipped when this task started.
    GoingAway,
}

impl Ending {
    /// The close frame this ending owes the client, if any.
    fn close_code(self) -> Option<CloseCode> {
        match self {
            Self::ClientClosed | Self::Transport | Self::QueueClosed | Self::HeartbeatMissed => {
                None
            }
            Self::FrameTooBig => Some(CLOSE_MESSAGE_TOO_BIG),
            Self::Queued(code) => Some(code),
            Self::TokenExpired => Some(CLOSE_TOKEN_EXPIRED),
            Self::GoingAway => Some(CLOSE_GOING_AWAY),
        }
    }

    /// Fixed text for the log line — this repository's own words, never a peer's (§16).
    fn reason(self) -> &'static str {
        match self {
            Self::ClientClosed => "client closed",
            Self::Transport => "transport ended",
            Self::FrameTooBig => "inbound frame over the cap",
            Self::Queued(_) => "closed by the registry",
            Self::QueueClosed => "outbound queue dropped",
            Self::HeartbeatMissed => "heartbeat unanswered",
            Self::TokenExpired => "access token expired",
            Self::GoingAway => "server shutting down",
        }
    }

    /// Does this ending deserve a WARN rather than a DEBUG (§16)?
    fn is_abnormal(self) -> bool {
        matches!(
            self,
            Self::FrameTooBig | Self::QueueClosed | Self::HeartbeatMissed
        )
    }
}

/// The select loop. Returns the reason the connection ended; never ends it any other way.
async fn pump(
    socket: &mut WebSocket,
    handle: &mut ConnectionHandle,
    limits: SocketLimits,
    shutdown: &mut watch::Receiver<bool>,
) -> Ending {
    let now = Instant::now();

    let mut heartbeat = interval_at(limits.heartbeat_start(now), limits.heartbeat_interval);

    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);

    let mut missed_beats: u32 = 0;

    let token_deadline = sleep_until(limits.token_deadline(now));
    tokio::pin!(token_deadline);

    if *shutdown.borrow_and_update() {
        return Ending::GoingAway;
    }

    loop {
        tokio::select! {
            inbound = socket.recv() => {
                missed_beats = 0;

                match inbound {
                    None | Some(Err(_)) => return Ending::Transport,
                    Some(Ok(Message::Close(_))) => return Ending::ClientClosed,
                    Some(Ok(frame)) => {
                        if is_over_inbound_cap(&frame) {
                            return Ending::FrameTooBig;
                        }
                    }
                }
            }

            outbound = handle.recv() => match outbound {
                Some(Outbound::Message(message)) => {
                    if let Some(ending) = write_message(socket, &message).await {
                        return ending;
                    }
                }
                Some(Outbound::Close(code)) => return Ending::Queued(code),
                None => return Ending::QueueClosed,
            },

            _ = heartbeat.tick() => {
                if should_reap(missed_beats) {
                    return Ending::HeartbeatMissed;
                }
                if socket.send(Message::Ping(Bytes::new())).await.is_err() {
                    return Ending::Transport;
                }
                missed_beats = missed_beats.saturating_add(1);
            }

            () = &mut token_deadline => return Ending::TokenExpired,

            changed = shutdown.changed() => match changed {
                Ok(()) if *shutdown.borrow_and_update() => return Ending::GoingAway,
                Ok(()) => {}
                Err(_) => return Ending::GoingAway,
            },
        }
    }
}

/// Serialize and write one queued message, returning the [`Ending`] if the socket is done.
async fn write_message(socket: &mut WebSocket, message: &RealtimeMessage) -> Option<Ending> {
    let Ok(text) = serde_json::to_string(message) else {
        tracing::warn!("a realtime message could not be serialized and was not sent");
        return None;
    };

    if socket
        .send(Message::Text(Utf8Bytes::from(text)))
        .await
        .is_err()
    {
        return Some(Ending::Transport);
    }

    None
}

/// Has this connection spent its heartbeat budget (§9.2)?
fn should_reap(missed_beats: u32) -> bool {
    missed_beats >= MISSED_BEATS_BEFORE_REAP
}

/// Is this inbound frame a non-control frame over [`MAX_INBOUND_FRAME_BYTES`]?
fn is_over_inbound_cap(message: &Message) -> bool {
    match message {
        Message::Text(text) => text.len() > MAX_INBOUND_FRAME_BYTES,
        Message::Binary(data) => data.len() > MAX_INBOUND_FRAME_BYTES,
        Message::Ping(_) | Message::Pong(_) | Message::Close(_) => false,
    }
}

/// How much of a token's life is left, given its `exp` and the current wall-clock second.
fn token_lifetime(token_expires_at: i64, now_unix: i64) -> Duration {
    let remaining_secs = token_expires_at.saturating_sub(now_unix);

    let remaining_secs = u64::try_from(remaining_secs).unwrap_or(0);

    Duration::from_secs(remaining_secs).min(MAX_TOKEN_LIFETIME)
}

#[cfg(test)]
#[path = "../../../tests/utilities/realtime/socket.rs"]
mod tests;
