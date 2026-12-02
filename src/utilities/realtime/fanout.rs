//! The cross-instance hop: the same push, on every replica (realtime-websocket-push
//! technical-spec §11). **Bare `§` references in this module are to that spec.**

use std::io;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{Stream, StreamExt};
use rand::TryRngCore;
use rand::rngs::OsRng;
use redis::Msg;
use redis::aio::PubSubSink;
use serde::{Deserialize, Serialize};
use tokio::time::{Instant, sleep, timeout};

use crate::core::settings::error::AppError;
use crate::core::utilities::realtime::IRealtimePush;
use crate::utilities::realtime::registry::ConnectionRegistry;
use crate::utilities::realtime::{CloseCode, RealtimeMessage};
use crate::utilities::redis::RedisHandle;

/// The one channel every instance publishes to and subscribes to (§11.2).
pub const PUSH_CHANNEL: &str = "ws:v1:push";

/// The shortest pause before a dropped subscription is re-established (§11.3).
const SUBSCRIBE_BACKOFF_MIN: Duration = Duration::from_secs(1);

/// The ceiling on that pause, and the length a subscription must survive to be called healthy.
const SUBSCRIBE_BACKOFF_MAX: Duration = Duration::from_secs(30);

/// How quiet the channel has to be before the subscriber asks whether its connection is still
/// there (§11.3, and §9.1's argument applied to the other leg).
const SUBSCRIBE_IDLE_BEFORE_PING: Duration = Duration::from_secs(30);

/// How long an unanswered ping is tolerated before the connection is treated as gone.
const SUBSCRIBE_PING_TIMEOUT: Duration = Duration::from_secs(30);

/// Why a subscription stopped, so the reconnect line can say which of the two it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SubscriptionEnd {
    /// The stream yielded `None`: the backing task saw the socket close (`RedisHandle::subscribe`
    /// documents why that is the only signal the stream itself carries).
    StreamEnded,

    /// The channel went quiet and a ping on the same connection was not answered within
    /// [`SUBSCRIBE_PING_TIMEOUT`] — the half-open case the stream cannot report.
    PingUnanswered,
}

impl SubscriptionEnd {
    /// The `reason` field of the reconnect line.
    fn reason(self) -> &'static str {
        match self {
            Self::StreamEnded => "the message stream ended",
            Self::PingUnanswered => "a ping on the subscription went unanswered",
        }
    }
}

/// Whatever can be asked, on the subscription's own connection, whether that connection is still
/// there.
#[async_trait]
trait SubscriptionProbe: Send {
    /// Ask the connection to answer, and say whether it did within the ceiling.
    async fn still_connected(&mut self) -> bool;
}

/// The real probe: `PING` on the subscribed connection, bounded by [`SUBSCRIBE_PING_TIMEOUT`].
#[async_trait]
impl SubscriptionProbe for PubSubSink {
    async fn still_connected(&mut self) -> bool {
        matches!(
            timeout(SUBSCRIBE_PING_TIMEOUT, self.ping::<redis::Value>()).await,
            Ok(Ok(_))
        )
    }
}

/// Which instance a fanout payload came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
struct InstanceId(u64);

impl InstanceId {
    /// Draw one from the OS CSPRNG.
    ///
    /// # Errors
    /// [`AppError::Storage`] wrapping the CSPRNG's own error when eight bytes cannot be drawn —
    /// the same variant `generate_storage_name` maps the same failure to, because it is the same
    /// failure. It is raised at boot, before the listener binds, where a hard failure is the right
    /// answer and nothing renders it to a client.
    ///
    /// **There is deliberately no fallback id.** A constant, a process id or a clock reading would
    /// make this infallible and would be worse than refusing to start: two instances that fell
    /// back to the same value would discard each other's pushes, and that failure is invisible —
    /// no error, no log line, just messages that never arrive on the other replica. Refusing to
    /// boot is loud, and this failure is an OS whose entropy source is broken.
    fn draw() -> Result<Self, AppError> {
        OsRng.try_next_u64().map(Self).map_err(|error| {
            AppError::Storage(io::Error::other(format!(
                "the entropy draw for the realtime instance id failed: {error}"
            )))
        })
    }
}

/// One push, addressed to an account and stamped with the instance that sent it (§11.2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FanoutEnvelope {
    /// The account whose connections this push is for — the same `i64` the registry keys on, and
    /// the reason one channel can serve every account.
    user_id: i64,

    /// The instance that published it, so that instance can discard it on receipt (criterion 15).
    origin: InstanceId,

    /// Which of [`IRealtimePush`]'s two pushes this is.
    push: FanoutPush,
}

/// A message to deliver, or a close to apply — the two halves of [`IRealtimePush`], as one value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
enum FanoutPush {
    /// Deliver this to the account's connections on the receiving instance.
    Message(RealtimeMessage),
    /// Close the account's connections on the receiving instance with this code.
    Close(CloseCode),
}

impl FanoutEnvelope {
    /// Did `instance` publish this?
    fn originated_at(&self, instance: InstanceId) -> bool {
        self.origin == instance
    }
}

/// The [`IRealtimePush`] implementation the process holds: deliver here, then tell the others
/// (§11).
pub struct RedisFanout {
    /// This instance's connections. Reached through [`IRealtimePush`], not through its private
    /// synchronous halves: the registry already implements the trait, so the local delivery is
    /// the same call any other caller would make and neither of the two methods suspends.
    registry: Arc<ConnectionRegistry>,

    /// The process's one cache handle, cloned. `Arc`-backed, so this shares the connection manager
    /// with every other caller rather than opening a second — and the subscriber's dedicated
    /// connection is built off the same `client` by [`RedisHandle::subscribe`], not held here.
    cache: RedisHandle,

    /// Stamped into every published payload and compared against every received one.
    instance: InstanceId,
}

impl RedisFanout {
    /// Wrap a registry and a cache handle, drawing this instance's id.
    ///
    /// # Errors
    /// [`AppError::Storage`] when the OS CSPRNG cannot produce the instance id — see
    /// [`InstanceId::draw`] for why that is a refusal to start rather than a fallback value. It is
    /// the only way this can fail: no socket is opened here and Redis is not contacted, so an
    /// unreachable cache at boot is not this constructor's problem (D19's posture, unchanged).
    pub fn new(registry: Arc<ConnectionRegistry>, cache: RedisHandle) -> Result<Self, AppError> {
        Ok(Self {
            registry,
            cache,
            instance: InstanceId::draw()?,
        })
    }

    /// Subscribe to [`PUSH_CHANNEL`] and deliver what arrives, forever (§11.3).
    ///
    /// # Panics
    ///
    /// None, and this is the module's `[HARD]` obligation: the task is spawned at boot, so it is
    /// reachable in the sense CLAUDE rule 1 means, and it must survive every malformed payload,
    /// every decode failure and every dropped connection. A payload that does not parse is
    /// skipped, a subscribe that fails is retried, and there is no `unwrap`, `expect`, indexing or
    /// unchecked arithmetic on any branch — the backoff doubles with
    /// [`saturating_mul`](Duration::saturating_mul) rather than `*`, which panics on overflow.
    pub async fn run_subscriber(self: Arc<Self>) {
        let mut backoff = SUBSCRIBE_BACKOFF_MIN;

        loop {
            match self.cache.subscribe(PUSH_CHANNEL).await {
                Ok((sink, stream)) => {
                    let opened = Instant::now();
                    let end = self.consume(stream, sink, SUBSCRIBE_IDLE_BEFORE_PING).await;

                    if opened.elapsed() >= SUBSCRIBE_BACKOFF_MAX {
                        backoff = SUBSCRIBE_BACKOFF_MIN;
                    }

                    tracing::warn!(
                        channel = PUSH_CHANNEL,
                        reason = end.reason(),
                        "the realtime fanout subscription ended; reconnecting after a pause, and \
                         pushes from other instances are lost until it is back"
                    );
                }
                Err(_error) => {
                    tracing::warn!(
                        channel = PUSH_CHANNEL,
                        "could not subscribe to the realtime fanout channel; retrying after a \
                         pause, and pushes from other instances are lost until it succeeds"
                    );
                }
            }

            sleep(backoff).await;
            backoff = backoff.saturating_mul(2).min(SUBSCRIBE_BACKOFF_MAX);
        }
    }

    /// Deliver every message on `stream` until the connection is lost, **by either of the two ways
    /// it can be lost**.
    async fn consume<S, P>(
        &self,
        mut stream: S,
        mut probe: P,
        quiet_for: Duration,
    ) -> SubscriptionEnd
    where
        S: Stream<Item = Msg> + Unpin,
        P: SubscriptionProbe,
    {
        loop {
            match timeout(quiet_for, stream.next()).await {
                Ok(Some(message)) => self.receive(message).await,
                Ok(None) => return SubscriptionEnd::StreamEnded,
                Err(_elapsed) => {
                    if !probe.still_connected().await {
                        return SubscriptionEnd::PingUnanswered;
                    }
                }
            }
        }
    }

    /// Handle one message off the channel: decode it, discard what this instance published, apply
    /// the rest.
    async fn receive(&self, message: Msg) {
        let Ok(payload) = message.get_payload::<String>() else {
            tracing::warn!(
                channel = PUSH_CHANNEL,
                "discarding a realtime fanout payload that is not text"
            );
            return;
        };

        let Some(envelope) = decode(&payload) else {
            return;
        };

        if envelope.originated_at(self.instance) {
            return;
        }

        self.apply(envelope).await;
    }

    /// Apply one push from another instance to this instance's connections.
    async fn apply(&self, envelope: FanoutEnvelope) {
        match envelope.push {
            FanoutPush::Message(message) => {
                self.registry.send_to_user(envelope.user_id, &message).await;
            }
            FanoutPush::Close(code) => {
                self.registry.disconnect_user(envelope.user_id, code).await;
            }
        }
    }

    /// Serialize one envelope and publish it, swallowing both ways it can fail.
    async fn publish(&self, envelope: &FanoutEnvelope) {
        let Ok(payload) = serde_json::to_string(envelope) else {
            tracing::warn!(
                channel = PUSH_CHANNEL,
                "a realtime push could not be serialized for fanout; other instances will not \
                 receive it"
            );
            return;
        };

        self.cache.publish(PUSH_CHANNEL, &payload).await;
    }
}

/// Parse one payload off the channel, or log that it could not be parsed and say so.
fn decode(payload: &str) -> Option<FanoutEnvelope> {
    match serde_json::from_str(payload) {
        Ok(envelope) => Some(envelope),
        Err(_error) => {
            tracing::warn!(
                channel = PUSH_CHANNEL,
                "discarding an unparseable realtime fanout payload"
            );
            None
        }
    }
}

/// The push seam as the process holds it (§7, §11.1): deliver here first, then tell the others.
#[async_trait]
impl IRealtimePush for RedisFanout {
    async fn send_to_user(&self, user_id: i64, message: &RealtimeMessage) {
        self.registry.send_to_user(user_id, message).await;

        self.publish(&FanoutEnvelope {
            user_id,
            origin: self.instance,
            push: FanoutPush::Message(message.clone()),
        })
        .await;
    }

    async fn disconnect_user(&self, user_id: i64, code: CloseCode) {
        self.registry.disconnect_user(user_id, code).await;

        self.publish(&FanoutEnvelope {
            user_id,
            origin: self.instance,
            push: FanoutPush::Close(code),
        })
        .await;
    }
}

#[cfg(test)]
#[path = "../../../tests/utilities/realtime/fanout.rs"]
mod tests;
