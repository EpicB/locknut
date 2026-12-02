//! The connection registry: which accounts are connected to *this* instance, what to send
//! them, and the two limits that keep the map bounded (realtime-websocket-push technical-spec
//! §6, §7, §8, §9.3). **Bare `§` references in this module are to that spec.**

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use tokio::sync::mpsc;

use crate::core::settings::config::RealtimeSettings;
use crate::core::settings::error::AppError;
use crate::core::utilities::realtime::IRealtimePush;
use crate::utilities::realtime::{CLOSE_CLIENT_TOO_SLOW, CloseCode, RealtimeMessage};

/// Messages one connection may have queued for it before the client is considered too slow to
/// keep (§9.2, §9.3).
const OUTBOUND_QUEUE_DEPTH: usize = 32;

/// Slots held back from [`OUTBOUND_QUEUE_DEPTH`] so a close frame always fits.
const CLOSE_RESERVE: usize = 1;

/// One item on a connection's outbound queue: a message to write, or the close that ends it.
#[derive(Clone, Debug, PartialEq)]
pub enum Outbound {
    /// Serialize this and write it to the socket as a text frame, then keep reading.
    Message(RealtimeMessage),
    /// Write a close frame with this code and end the connection. Terminal: nothing after it on
    /// the queue will be sent, because there is nothing left to send it on.
    Close(CloseCode),
}

/// One connection's end of the queue, handed to the task that owns the socket.
pub struct ConnectionHandle {
    /// The account this connection is bound to — from the verified token's subject, never from
    /// anything the client sent (criterion 8).
    user_id: i64,
    /// Process-unique, from the registry's counter.
    connection_id: u64,
    /// The receiving half of this connection's bounded queue.
    inbox: mpsc::Receiver<Outbound>,
}

impl ConnectionHandle {
    /// The account this connection belongs to, for the deregistration on the way out.
    #[must_use]
    pub fn user_id(&self) -> i64 {
        self.user_id
    }

    /// This connection's process-unique id, for the deregistration on the way out.
    #[must_use]
    pub fn connection_id(&self) -> u64 {
        self.connection_id
    }

    /// Take the next item off this connection's outbound queue, waiting for one.
    pub async fn recv(&mut self) -> Option<Outbound> {
        self.inbox.recv().await
    }
}

/// One live connection as the registry sees it: an id to remove it by, and a queue to write to.
struct Connection {
    connection_id: u64,
    outbound: mpsc::Sender<Outbound>,
}

impl Connection {
    /// Offer `message` to this connection, returning `false` if it must be dropped.
    fn offer(&self, message: &RealtimeMessage) -> bool {
        if self.outbound.capacity() <= CLOSE_RESERVE {
            return false;
        }
        self.outbound
            .try_send(Outbound::Message(message.clone()))
            .is_ok()
    }

    /// Queue the close that ends this connection.
    fn close(&self, code: CloseCode) {
        let _ = self.outbound.try_send(Outbound::Close(code));
    }
}

/// The accounts connected to **this** instance, and their live connections (§6).
pub struct ConnectionRegistry {
    /// Account id → its live connections. An account with none holds **no entry**: an emptied
    /// vector is removed rather than left behind, so the map's size is the number of connected
    /// accounts and not the number of accounts that have ever connected. That is a real bound —
    /// this map lives for the life of the process and nothing else prunes it.
    connections: Mutex<HashMap<i64, Vec<Connection>>>,

    /// The source of process-unique connection ids.
    next_connection_id: AtomicU64,

    /// `realtime.max_connections_per_user`, read once at construction (§8).
    max_connections_per_user: usize,
}

impl ConnectionRegistry {
    /// Build an empty registry over the realtime settings' per-account cap.
    #[must_use]
    pub fn new(settings: &RealtimeSettings) -> Self {
        Self {
            connections: Mutex::new(HashMap::new()),
            next_connection_id: AtomicU64::new(1),
            max_connections_per_user: usize::try_from(settings.max_connections_per_user)
                .unwrap_or(usize::MAX),
        }
    }

    /// Admit one new connection for `user_id`, or refuse it at the cap.
    ///
    /// # Errors
    /// [`AppError::RateLimited`] (429 `RATE_LIMITED`) when the account already holds
    /// `realtime.max_connections_per_user` connections **on this instance**. The *new*
    /// connection is refused and every existing one is left untouched — none is evicted, none is
    /// sent a close frame (criterion 12).
    ///
    /// **Refuse rather than evict**, and the reason is the failure mode rather than fairness
    /// (§8): evicting the oldest never locks anyone out, but two clients that both auto-reconnect
    /// then evict each other forever, and this server cannot damp a loop that lives in a client
    /// it does not ship (D10 — the SPA deploys separately). Refusal's worst case is bounded and
    /// small: a client whose dead entries are holding slots waits for the heartbeat to reap them
    /// — about ninety seconds (§9.2) — and then gets in. A bounded wait beats an unbounded loop,
    /// and criterion 13 is the assertion that the wait really is bounded.
    ///
    /// **`RateLimited` is reused rather than a new variant added**, deliberately (§8): the
    /// status is right (too many), the client behaviour is right (back off and retry), and a new
    /// variant would cost an `ErrorCode`, a mapping arm and its own tests to express a
    /// distinction no client acts on differently. The two causes are told apart in the *log*,
    /// which the upgrade handler writes with its own text. The condition that would change this
    /// is a client that must distinguish "you are connecting too fast" from "you have too many
    /// connections open" in order to do something different — which today it cannot, because
    /// nothing rate-limits this route at all.
    pub fn register(&self, user_id: i64) -> Result<ConnectionHandle, AppError> {
        let mut live = self.lock();

        let emptied = match live.get_mut(&user_id) {
            Some(connections) => {
                connections.retain(|connection| !connection.outbound.is_closed());
                connections.is_empty()
            }
            None => false,
        };
        if emptied {
            live.remove(&user_id);
        }

        if live.get(&user_id).map_or(0, Vec::len) >= self.max_connections_per_user {
            return Err(AppError::RateLimited);
        }

        let connection_id = self.next_connection_id.fetch_add(1, Ordering::Relaxed);
        let (outbound, inbox) = mpsc::channel(OUTBOUND_QUEUE_DEPTH + CLOSE_RESERVE);

        live.entry(user_id).or_default().push(Connection {
            connection_id,
            outbound,
        });

        Ok(ConnectionHandle {
            user_id,
            connection_id,
            inbox,
        })
    }

    /// Remove one connection, leaving the account's others alone (criterion 11).
    pub fn deregister(&self, user_id: i64, connection_id: u64) {
        let mut live = self.lock();

        let emptied = {
            let Some(connections) = live.get_mut(&user_id) else {
                return;
            };
            connections.retain(|connection| connection.connection_id != connection_id);
            connections.is_empty()
        };

        if emptied {
            live.remove(&user_id);
        }
    }

    /// How many connections this account holds **on this instance**.
    #[must_use]
    pub fn local_connection_count(&self, user_id: i64) -> usize {
        self.lock().get(&user_id).map_or(0, Vec::len)
    }

    /// Queue `message` for each of the account's live connections, evicting any that has fallen
    /// behind.
    fn deliver_locally(&self, user_id: i64, message: &RealtimeMessage) {
        let mut live = self.lock();

        let emptied = {
            let Some(connections) = live.get_mut(&user_id) else {
                return;
            };
            connections.retain(|connection| {
                if connection.offer(message) {
                    return true;
                }
                connection.close(CLOSE_CLIENT_TOO_SLOW);
                tracing::warn!(
                    user_id,
                    connection_id = connection.connection_id,
                    queue_depth = OUTBOUND_QUEUE_DEPTH,
                    "closing a websocket connection that fell behind its outbound queue"
                );
                false
            });
            connections.is_empty()
        };

        if emptied {
            live.remove(&user_id);
        }
    }

    /// Queue `code` for each of the account's live connections and forget them.
    fn close_locally(&self, user_id: i64, code: CloseCode) {
        let mut live = self.lock();

        let Some(connections) = live.remove(&user_id) else {
            return;
        };

        for connection in &connections {
            connection.close(code);
        }
    }

    /// Take the lock, recovering it if a previous holder panicked.
    fn lock(&self) -> MutexGuard<'_, HashMap<i64, Vec<Connection>>> {
        self.connections
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// The push seam (§7, D15). Both methods delegate to the synchronous halves above and neither
/// awaits anything, which is what lets the registry hold a `std::sync::Mutex` at all
/// (code-style §6).
#[async_trait]
impl IRealtimePush for ConnectionRegistry {
    async fn send_to_user(&self, user_id: i64, message: &RealtimeMessage) {
        self.deliver_locally(user_id, message);
    }

    async fn disconnect_user(&self, user_id: i64, code: CloseCode) {
        self.close_locally(user_id, code);
    }
}

#[cfg(test)]
#[path = "../../../tests/utilities/realtime/registry.rs"]
mod tests;
