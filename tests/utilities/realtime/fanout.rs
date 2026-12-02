use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::stream;
use redis::Value;
use tokio::time::timeout;

use super::*;
use crate::core::settings::config::{RealtimeSettings, RedisSettings};
use crate::utilities::realtime::registry::Outbound;
use crate::utilities::realtime::{CLOSE_SESSION_REVOKED, ConnectionHandle};

/// The key spaces already in use, as `src/services/general/rate_limit.rs`, the i18n service and the
/// reference-data service spell them (§11.2).
const EXISTING_KEY_SPACES: [&str; 6] = ["rl:", "rlf:", "rlg:", "rlp:", "i18n:v1:", "lookup:v1:"];

/// Account ids worth encoding: both extremes, both signs, and zero. `i64::MIN` is the one that
/// catches a hand-rolled encoder, because its absolute value is not representable.
const AWKWARD_ACCOUNT_IDS: [i64; 7] = [i64::MIN, -9_007_199_254_740_993, -1, 0, 1, 7, i64::MAX];

/// A fanout over its own registry and a cache that is not there.
async fn a_fanout() -> RedisFanout {
    let registry = Arc::new(ConnectionRegistry::new(&RealtimeSettings {
        heartbeat_interval_secs: 30,
        max_connections_per_user: 8,
        shutdown_grace_secs: 5,
    }));

    let cache = RedisHandle::connect(&RedisSettings {
        url: "redis://127.0.0.1:1/".to_owned(),
        connect_timeout_secs: 1,
    })
    .await
    .expect("connect hands back a handle even when the cache is unreachable");

    RedisFanout::new(registry, cache).expect("the instance id is drawn from the OS CSPRNG")
}

/// Everything queued for a handle right now, waiting briefly for a first item.
async fn drain(handle: &mut ConnectionHandle) -> Vec<Outbound> {
    let mut items = Vec::new();

    while let Ok(Some(item)) = timeout(Duration::from_millis(50), handle.recv()).await {
        items.push(item);
    }

    items
}

/// One message as it arrives off the channel, built the way the crate builds it from the
/// wire: a three-element RESP2 array, `message` / channel / payload.
fn a_message(payload: &[u8]) -> Msg {
    Msg::from_owned_value(Value::Array(vec![
        Value::BulkString(b"message".to_vec()),
        Value::BulkString(PUSH_CHANNEL.as_bytes().to_vec()),
        Value::BulkString(payload.to_vec()),
    ]))
    .expect("a three-element message array is what the driver parses")
}

/// A [`SubscriptionProbe`] that answers as instructed and counts how often it was asked.
struct ScriptedProbe {
    answers: bool,
    pings: Arc<AtomicUsize>,
}

impl ScriptedProbe {
    /// A probe and the counter that watches it.
    fn new(answers: bool) -> (Self, Arc<AtomicUsize>) {
        let pings = Arc::new(AtomicUsize::new(0));

        (
            Self {
                answers,
                pings: Arc::clone(&pings),
            },
            pings,
        )
    }
}

#[async_trait]
impl SubscriptionProbe for ScriptedProbe {
    async fn still_connected(&mut self) -> bool {
        self.pings.fetch_add(1, Ordering::Relaxed);
        self.answers
    }
}

#[tokio::test]
async fn a_quiet_subscription_that_stops_answering_is_treated_as_lost() {
    let fanout = a_fanout().await;
    let (probe, pings) = ScriptedProbe::new(false);

    let end = timeout(
        Duration::from_secs(5),
        fanout.consume(stream::pending::<Msg>(), probe, Duration::from_millis(20)),
    )
    .await;

    assert_eq!(
        end,
        Ok(SubscriptionEnd::PingUnanswered),
        "a half-open connection must end the subscription; a timeout here is the defect \
         itself, since the regression is a `consume` that never returns"
    );
    assert_eq!(
        pings.load(Ordering::Relaxed),
        1,
        "one unanswered ping is enough — the connection is dropped and resubscribed, which \
         is cheaper than a retry schedule nobody could tune"
    );
}

#[tokio::test]
async fn a_quiet_subscription_that_still_answers_is_kept() {
    let fanout = a_fanout().await;
    let (probe, pings) = ScriptedProbe::new(true);

    let outcome = timeout(
        Duration::from_millis(250),
        fanout.consume(stream::pending::<Msg>(), probe, Duration::from_millis(20)),
    )
    .await;

    assert!(
        outcome.is_err(),
        "a subscription whose connection answers must not end: {outcome:?}"
    );
    assert!(
        pings.load(Ordering::Relaxed) >= 2,
        "it must keep asking rather than asking once and trusting the answer forever: {}",
        pings.load(Ordering::Relaxed)
    );
}

#[tokio::test]
async fn a_stream_that_ends_ends_the_subscription_without_a_ping() {
    let fanout = a_fanout().await;
    let (probe, pings) = ScriptedProbe::new(true);

    let end = fanout
        .consume(stream::empty::<Msg>(), probe, Duration::from_secs(3600))
        .await;

    assert_eq!(end, SubscriptionEnd::StreamEnded);
    assert_eq!(
        pings.load(Ordering::Relaxed),
        0,
        "an ended stream is conclusive on its own"
    );
}

#[tokio::test]
async fn messages_keep_arriving_without_a_ping_between_them() {
    let fanout = a_fanout().await;
    let mut connection = fanout
        .registry
        .register(7)
        .expect("a connection is admitted");

    let mine = serde_json::to_string(&FanoutEnvelope {
        user_id: 7,
        origin: fanout.instance,
        push: FanoutPush::Message(RealtimeMessage::session_revoked()),
    })
    .expect("the envelope serializes");

    let theirs = serde_json::to_string(&FanoutEnvelope {
        user_id: 7,
        origin: InstanceId(u64::MAX),
        push: FanoutPush::Message(RealtimeMessage::session_revoked()),
    })
    .expect("the envelope serializes");

    let (probe, pings) = ScriptedProbe::new(true);
    let end = fanout
        .consume(
            stream::iter(vec![
                a_message(&[0xff, 0xfe]),
                a_message(b"not json at all"),
                a_message(mine.as_bytes()),
                a_message(theirs.as_bytes()),
            ]),
            probe,
            Duration::from_secs(3600),
        )
        .await;

    assert_eq!(end, SubscriptionEnd::StreamEnded);
    assert_eq!(
        pings.load(Ordering::Relaxed),
        0,
        "a channel carrying messages must never reach the idle deadline"
    );
    assert_eq!(
        drain(&mut connection).await,
        vec![Outbound::Message(RealtimeMessage::session_revoked())],
        "exactly the foreign-origin payload is delivered: the two malformed ones are skipped \
         and this instance's own is discarded (criterion 15)"
    );
}

#[tokio::test]
async fn an_envelope_round_trips_for_every_awkward_account_id() {
    let instance = InstanceId(42);

    for user_id in AWKWARD_ACCOUNT_IDS {
        let envelope = FanoutEnvelope {
            user_id,
            origin: instance,
            push: FanoutPush::Message(RealtimeMessage::session_revoked()),
        };

        let encoded = serde_json::to_string(&envelope).expect("the envelope serializes");
        let decoded = decode(&encoded).expect("its own output must parse");

        assert_eq!(decoded, envelope, "the envelope must survive {user_id}");
    }
}

#[tokio::test]
async fn a_close_round_trips_with_its_code() {
    let envelope = FanoutEnvelope {
        user_id: 7,
        origin: InstanceId(42),
        push: FanoutPush::Close(CLOSE_SESSION_REVOKED),
    };

    let encoded = serde_json::to_string(&envelope).expect("the envelope serializes");

    assert!(
        encoded.contains(r#""kind":"close""#),
        "the two pushes must be distinguishable on the wire: {encoded}"
    );
    assert_eq!(decode(&encoded), Some(envelope));
}

#[test]
fn an_account_id_cannot_carry_a_separator_into_the_payload() {
    for user_id in AWKWARD_ACCOUNT_IDS {
        let encoded = user_id.to_string();

        assert!(
            encoded
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte == b'-'),
            "an account id must encode as digits and a sign only: {encoded}"
        );
    }
}

#[test]
fn the_channel_is_constant_and_collides_with_no_key_space() {
    for space in EXISTING_KEY_SPACES {
        assert!(
            !PUSH_CHANNEL.starts_with(space),
            "the fanout channel must not sit inside the {space} key space"
        );
        assert!(
            !space.starts_with(PUSH_CHANNEL),
            "no key space may sit inside the fanout channel: {space}"
        );
    }
}

#[test]
fn a_payload_this_instance_published_is_discarded_and_another_instance_s_is_not() {
    let mine = InstanceId(1);
    let theirs = InstanceId(2);

    let envelope = FanoutEnvelope {
        user_id: 7,
        origin: mine,
        push: FanoutPush::Message(RealtimeMessage::session_revoked()),
    };

    assert!(
        envelope.originated_at(mine),
        "an instance must recognise its own payload, or local-first delivers twice"
    );
    assert!(
        !envelope.originated_at(theirs),
        "another instance must deliver it, or the fanout delivers nothing at all"
    );
}

#[tokio::test]
async fn two_fanouts_in_one_process_draw_different_instance_ids() {
    let one = a_fanout().await;
    let two = a_fanout().await;

    assert_ne!(
        one.instance, two.instance,
        "two instances must not share an id, or each discards the other's pushes"
    );
}

#[tokio::test]
async fn a_payload_from_another_instance_is_delivered_to_this_instance_s_connections() {
    let fanout = a_fanout().await;
    let mut connection = fanout
        .registry
        .register(7)
        .expect("a connection is admitted");

    fanout
        .apply(FanoutEnvelope {
            user_id: 7,
            origin: InstanceId(u64::MAX),
            push: FanoutPush::Message(RealtimeMessage::session_revoked()),
        })
        .await;

    assert_eq!(
        drain(&mut connection).await,
        vec![Outbound::Message(RealtimeMessage::session_revoked())]
    );
}

#[tokio::test]
async fn a_close_from_another_instance_closes_this_instance_s_connections() {
    let fanout = a_fanout().await;
    let mut connection = fanout
        .registry
        .register(7)
        .expect("a connection is admitted");

    fanout
        .apply(FanoutEnvelope {
            user_id: 7,
            origin: InstanceId(u64::MAX),
            push: FanoutPush::Close(CLOSE_SESSION_REVOKED),
        })
        .await;

    assert_eq!(
        drain(&mut connection).await,
        vec![Outbound::Close(CLOSE_SESSION_REVOKED)]
    );
    assert_eq!(
        fanout.registry.local_connection_count(7),
        0,
        "the closed connection must free its cap slot on this instance too"
    );
}

#[tokio::test]
async fn a_push_reaches_this_instance_s_connections_while_redis_is_unreachable() {
    let fanout = a_fanout().await;
    let mut connection = fanout
        .registry
        .register(7)
        .expect("a connection is admitted");

    fanout
        .send_to_user(7, &RealtimeMessage::session_revoked())
        .await;
    fanout.disconnect_user(7, CLOSE_SESSION_REVOKED).await;

    assert_eq!(
        drain(&mut connection).await,
        vec![
            Outbound::Message(RealtimeMessage::session_revoked()),
            Outbound::Close(CLOSE_SESSION_REVOKED),
        ],
        "the message must arrive before the close, and both must arrive (§7, criterion 26)"
    );
}

#[tokio::test]
async fn a_push_to_a_disconnected_account_is_a_no_op_even_when_redis_is_unreachable() {
    let fanout = a_fanout().await;

    fanout
        .send_to_user(404, &RealtimeMessage::session_revoked())
        .await;
}

#[test]
fn an_unparseable_payload_is_discarded_rather_than_propagated() {
    let rubbish = [
        "",
        "not json at all",
        "{}",
        r#"{"userId":7,"origin":1}"#,
        r#"{"userId":7,"origin":1,"push":{"kind":"reboot","value":{}}}"#,
        r#"{"userId":"seven","origin":1,"push":{"kind":"close","value":4001}}"#,
        r#"{"userId":7,"origin":1,"push":{"kind":"close","value":-1}}"#,
    ];

    for payload in rubbish {
        assert_eq!(
            decode(payload),
            None,
            "an unparseable payload must be skipped: {payload}"
        );
    }
}

#[test]
fn a_well_formed_payload_from_a_foreign_encoder_parses() {
    let decoded = decode(
        r#"{"userId":7,"origin":99,"push":{"kind":"message","value":{"type":"session.revoked","payload":{}}}}"#,
    );

    assert_eq!(
        decoded,
        Some(FanoutEnvelope {
            user_id: 7,
            origin: InstanceId(99),
            push: FanoutPush::Message(RealtimeMessage::session_revoked()),
        })
    );
}
