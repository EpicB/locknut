# `src/utilities/realtime/fanout.rs`

[`ConnectionRegistry`] answers "who is connected *here*". This module answers the rest, and it
is the [`IRealtimePush`] implementation `AppState` actually holds: [`RedisFanout`] wraps the
registry, delivers through it first, and then publishes the same push on one Redis channel so
the other instances can deliver it to the connections they hold. D15's shape is unchanged —
the trait is in `src/core/utilities/realtime.rs`, the impl is here, the state holds an
`Arc<dyn IRealtimePush>` — and the registry keeps implementing the same trait underneath,
which is what lets this type reuse it rather than reach into it.

## Local first, then publish (§11.1)

The local delivery happens **synchronously and first**, before Redis is touched at all. The
uniform alternative — publish everything and let every instance including this one deliver on
receipt — has one code path and loses on availability: a Redis outage would stop delivery to
sockets *this process is already holding*, which is a dependency nothing between the registry
and the socket actually has. It would also put a round trip in front of every local delivery,
and single-instance is the deployment shape today. Criterion 16 is the executable form of the
argument, and [`RedisHandle::publish`]'s fail-open return type is what makes it hold.

Ordering survives the split. Two pushes from *this* instance to one account travel the local
path in order and the Redis path in order, so every connection sees them in the order they were
sent — which is why the publish is **awaited** rather than spawned: two spawned publishes have
no defined order, and §7's "a message then a close" guarantee would become a race. Two pushes
from *different* instances have no defined order under any design, and nothing here promises
one.

## Self-originated messages are discarded on receipt (criterion 15)

Local-first is only safe if a message this instance published does not come back through its
own subscriber and get delivered a second time. Every payload therefore carries the id of the
instance that sent it, and [`FanoutEnvelope::originated_at`] is the whole of the decision.

## Its liveness is not a readiness input (§13)

`/health/ready` gains nothing from this module, deliberately. Redis is already a readiness
check, so an outage that kills the subscriber shows there; a second signal for the same
dependency double-counts it. A subscriber that is down while Redis is up is a bug in this
process, which is what the log is for — and an instance in that state still serves every HTTP
route and still delivers to its own sockets (§11.1), so it is not unready by any definition a
client could observe. The readiness body is pinned by a committed snapshot whose stated purpose
is that a stray field fails the test, so the omission is a decision rather than an oversight.

**That argument only holds because the subscriber can tell it is down.** It leans on two
backstops — a log line, and readiness reporting the same outage — and both fail together in one
case: a connection severed with no FIN and no RST. Redis is up, readiness is green, and a
subscriber waiting on a stream that will never yield again has nothing to log. So the
subscription is probed rather than trusted: quiet for [`SUBSCRIBE_IDLE_BEFORE_PING`] means a
ping on the same connection, and an unanswered one is a lost connection
([`RedisFanout::consume`]). Without that, "not a readiness input" would be a decision resting on
a signal that does not exist.

## Discretion (§16)

Every log line here is fixed text and the channel constant. **No payload**, in any field, in
any message, or through a cause chain — an envelope is a message the account owns, and a
serde error's `Display` can quote the input it choked on, which is why nothing here logs one
(security.md §2 \[HARD\]).

That rule also costs something, and it is worth naming: the subscriber's reconnect line carries
**no redis error**, because §16's three allowed field kinds — fixed text, an account id, a
connection id — do not include one, and a connection error's `Display` carries a host and port.
Its `reason` field is not an exception: it is one of two `&'static str`s written in this file
([`SubscriptionEnd::reason`]), which is fixed text however it reaches the line.
The diagnosis is not lost, it is elsewhere: `RedisHandle::connect` logs the host at boot, and
`/health/ready` reports the same outage continuously (D20).

## `pub const PUSH_CHANNEL: &str = "ws:v1:push";`

**Constant, with no variable segment at all** — the target account rides in the payload, not in
the name. That is what discharges the argument `LanguageCode` and `LookupType` had to make with
a charset check: those types' variable segment arrived from a path segment, and a `:` in it
could address a key space the endpoint did not own. Here there is nothing to smuggle a
separator into. Criterion 17 pins it anyway, against the account id as it appears in a
*payload* rather than in a name.

One channel rather than one per account: every instance receives every message and drops what
it cannot deliver, which is one `SUBSCRIBE` at boot and no subscription state to keep in step
with connections coming and going. Total work is O(instances × messages), and the upgrade path
is per-account channels, triggered by instance count times message rate becoming measurable
(§17.2). Changing it later is a change inside this file with no wire and no client impact.

**The load-test box has run, and it did not find the ceiling.** On **2026-09-22** (commit
`845a1a3`, verdict `CAPACITY RUN · passed`) a second instance published to this channel while
one subscriber consumed it, on a ladder doubling from 1,000/s over eight rungs: **at least
128,000 messages per second absorbed, with no probe lost, no probe-latency divergence, and the
achieved rate still following the offered one on the top rung.** The ladder ran out of rungs
before the subscriber ran out of headroom. The record is the dated amendment in
`.agent-os/specs/2026-09-22-realtime-load-test/technical-spec.md`
(`## Amendment — 2026-09-22: recorded run`).

**That figure is a lower bound and nothing else. It is not this channel's capacity**, and the
trade above still rests on a number nobody has: the saturation rate of the one subscriber,
which is what "instance count times message rate" would have to be measured against before
per-account channels could be triggered by anything but a hunch. The run was closing on
something — probe p99 went from 0.47 ms to 1.60 ms across the final doubling — so finding it
needs more rungs rather than a bigger population.

`ws:v1:` is used by no key space here — the others are `rl:`, `rlf:`, `rlg:`, `rlp:`,
`i18n:v1:` and `lookup:v1:` — but **that non-collision is legibility, not correctness**: Redis
keeps channel names in a namespace entirely separate from keys, so this channel could not
collide with a key even if the two strings were identical. Said plainly here so the next person
does not conclude the prefix is load-bearing and build something on it that needs it to be.

## `const SUBSCRIBE_BACKOFF_MIN: Duration = Duration::from_secs(1);`

One second, because a Redis restart is the common cause and takes about that long; reconnecting
faster would spend handshakes to shave a gap nobody can observe, since messages published during
it are lost either way (D31's posture, inherited — there is no replay and no buffer, and §5
already tells clients the same thing).

## `const SUBSCRIBE_BACKOFF_MAX: Duration = Duration::from_secs(30);`

Thirty seconds: the same order as the default heartbeat interval and a readiness poll cadence,
so a fanout that is down loses cross-instance pushes for at most that long after Redis returns,
while a Redis that is down for an hour costs two log lines a minute rather than sixty.

It does double duty as the "this subscription was real" threshold, which is what stops the
backoff resetting on a server that accepts a connection and immediately drops it — a subscriber
that reset on every successful `SUBSCRIBE` would hammer that server at the minimum interval
forever. One constant rather than two because a subscription that outlived the longest pause we
are willing to take is, by construction, one that was working.

## `const SUBSCRIBE_IDLE_BEFORE_PING: Duration = Duration::from_secs(30);`

Thirty seconds, the same number and the same reason as the client heartbeat (§9.2): it is below
the sixty-second idle timeout nginx and most load balancers default to, so the ping doubles as
the keepalive that stops an idle flow being reaped by an intermediary — and `ws:v1:push` is
idle almost all of the time, since the only publisher today is a password reset. It costs two
commands a minute on a connection that is doing nothing else.

It is an *idle* deadline, not a period: a channel carrying messages resets it on every one, so
a busy instance never pings at all.

## `const SUBSCRIBE_PING_TIMEOUT: Duration = Duration::from_secs(30);`

Thirty seconds again, which puts detection at a minute in the worst case — the same order as
the client leg's `interval × (misses + 1) ≈ 90 s` (§9.2) and far short of an operator noticing.
Generous rather than tight on purpose: a Redis stalled on a fork or a long command is alive and
will answer, and tearing its subscription down for being slow would trade a rare invisible
failure for a common visible one. The reverse error is cheap — a reconnect costs one connection
and one `SUBSCRIBE`.

## `enum SubscriptionEnd`

Both mean the same thing to the loop — resubscribe — and they are told apart only in the log,
because they are told apart nowhere else and an operator reading a reconnect wants to know
whether Redis went away visibly or the connection went quiet. The value is fixed text written
here, which is what lets it be a log field at all (§16).

## `trait SubscriptionProbe: Send`

It exists because the only honest answer to "is this subscription alive" costs a round trip,
and because the answer has to be fakeable: the real implementation is
[`redis::aio::PubSubSink`], which cannot be constructed without a live server, and the timing
behaviour built on it — quiet for [`SUBSCRIBE_IDLE_BEFORE_PING`], then a probe, then either
carry on or give up — is exactly the part worth testing without one.

### `async fn still_connected(&mut self) -> bool;`

`false` is "treat this connection as gone", not "an error occurred": the caller's only
response to either is to drop it and resubscribe.

## `impl SubscriptionProbe for PubSubSink`

A subscribed connection accepts `PING`, and the crate routes its reply back to the caller
rather than into the message stream — `handle_message` matches `b"pong"` beside the
(un)subscribe kinds (`redis-1.4.1/src/aio/pubsub.rs:112-127`), which
[`RedisHandle::subscribe`] cites and a live test in `src/utilities/redis/operations.rs` pins.

The timeout is the whole point rather than belt and braces: on a half-open socket the write
succeeds into a kernel buffer and the reply never comes, so an unbounded `ping` would park
forever exactly where the bare stream does.

### `async fn still_connected(&mut self) -> bool`

> `matches!(`

`redis::Value` rather than a `String`, because what is being asked is whether the server
answered at all; in subscriber mode the reply is an array, and parsing it into anything
narrower would turn a healthy answer into a failed conversion.

## `struct InstanceId(u64);`

A newtype rather than a bare `u64` (code-style §10): a connection id is also a `u64` and an
account id is an `i64`, and the one thing this value is compared against is another instance
id. Mixing it with either would silently break the discard decision it exists for.

**Uniqueness only has to hold among instances alive at the same moment**, which is why this is
64 random bits and not a UUID: nothing persists it, nothing indexes it, and an id reused by a
process that started after the first one exited is not a collision anything could observe. Two
live instances drawing the same value would each discard the other's pushes — silently, which
is the failure worth spending 64 bits to make impossible in practice rather than 32.

## `impl InstanceId`

### `fn draw() -> Result<Self, AppError>`

`OsRng` in rand 0.9 implements only the fallible `TryRngCore`, and this follows
`services::general::upload`'s `generate_storage_name` and `web::extensions::refresh_token::generate` in using
it rather than `rand::random`, whose infallible surface panics on a failed reseed
(CLAUDE rule 1).

## `struct FanoutEnvelope`

This is what travels on [`PUSH_CHANNEL`]. "Envelope" here wraps a [`RealtimeMessage`], which
§5 calls the envelope on the *client* wire — two layers, and only the inner one is a contract
with anybody outside this process. Nothing but another instance of this binary ever reads this
type, which is why it is private to the module and why its shape can change whenever both ends
change together.

`#[serde(rename_all = "camelCase")]` is CLAUDE rule 12 \[HARD\], applied literally even though
this is not an HTTP DTO. It renames one field today (`user_id` → `userId`), and the reason to
carry it is that the rule is worth nothing if it is applied only where somebody judged it to
matter.

## `enum FanoutPush`

**Both travel, not only the message.** A fanout that carried messages but not closes would
close the hole §7 describes on one instance and leave it open on the rest: the shipped
password-changed email says every session was signed out, and a socket held by *another*
replica is exactly as much of a live session as one held here.

Adjacently tagged (`{"kind": …, "value": …}`) rather than a struct with two `Option`s, so a
payload carrying both or neither cannot be represented at all (code-style §10).

## `impl FanoutEnvelope`

### `fn originated_at(&self, instance: InstanceId) -> bool`

The whole of criterion 15's decision, extracted so it can be tested as a function rather
than through a socket: a payload this instance published has already been delivered locally
(§11.1) and must not be delivered again when it returns through the subscriber.

## `pub struct RedisFanout`

Holds this instance's [`ConnectionRegistry`] (which implements the same trait and does the
local half), the [`RedisHandle`] the rest of the process already shares, and this instance's
[`InstanceId`]. It holds no `DatabaseConnection` and no `DatabaseTransaction` — nothing here
reads or writes a row (CLAUDE rule 7).

Constructed once at boot and wrapped in an `Arc`, because two things need it: `AppState`, as an
`Arc<dyn IRealtimePush>`, and the subscriber task spawned beside it
([`run_subscriber`](RedisFanout::run_subscriber)).

## `impl RedisFanout`

### `pub fn new(registry: Arc<ConnectionRegistry>, cache: RedisHandle) -> Result<Self, AppError>`

The registry is taken as an `Arc` rather than by value because the upgrade route needs the
concrete type to call `register`, and the drain needs it too — both later tasks, both
holding the same registry this fanout delivers through.

### `pub async fn run_subscriber(self: Arc<Self>)`

Spawned once at boot and **never returns**: a dropped connection is reconnected with
backoff and re-subscribed, and there is no exit path, because there is no condition under
which an instance should stop listening while it is still serving sockets. Messages
published during a gap are lost — no replay, no buffer — which is D31's posture inherited
and what §5 already tells clients about a reconnect.

Takes `self: Arc<Self>` so the future is `'static` for [`tokio::spawn`] while `AppState`
keeps its own handle on the same value. A `&self` method could not be spawned without
either an `Arc` here or a second fanout, and a second fanout would have a second instance
id — which would make this instance fail to recognise its own published messages and
deliver every one of them twice (criterion 15). The shape is load-bearing, not ceremony.

> `if opened.elapsed() >= SUBSCRIBE_BACKOFF_MAX {`

Only a subscription that outlived the longest pause counts as having
worked; see `SUBSCRIBE_BACKOFF_MAX` for why resetting on every successful
`SUBSCRIBE` would busy-loop against a server that drops connections
immediately.

> `tracing::warn!(`

The error is deliberately not a field: §16 allows fixed text, an account id
and a connection id, and a redis connection error's `Display` carries a host
and port. The host an operator needs is in `RedisHandle::connect`'s boot
line and the outage is in `/health/ready` (D20), so nothing is lost that is
not already reported by the module whose job it is.

### `async fn consume<S, P>(`

The stream ending is one: that is how [`RedisHandle::subscribe`]'s stream reports a dropped
connection — its item type is a message and not a `Result`, so `None` means "reconnect"
rather than "finished".

The other has no signal on the stream at all, and is the reason this is not a bare
`while let`. A connection severed **without a FIN or an RST** — an idle flow reaped by a
NAT or a load balancer, a partition, a machine losing power — leaves the socket half open,
the backing task's `poll_read` pending forever and the stream neither yielding nor ending.
A `while let Some(..) = stream.next().await` would park on that line for the life of the
process: no message delivered, no reconnect, no log line, and `/health/ready` still green,
because readiness pings the *manager's* connections and those recover normally. Every
cross-instance push to this replica would be silently lost, which is the failure "never
exits" exists to prevent, in the one form nothing else in the process reveals.

So `quiet_for` without a message is not taken as evidence of anything: the connection is
asked, through [`SubscriptionProbe`], and only an unanswered ping ends the subscription.
**A healthy idle subscription is never torn down** — which is why this is a probe rather
than a plain read deadline. A deadline that resubscribed every quiet period would open a
gap of at least [`SUBSCRIBE_BACKOFF_MIN`] on every one of them, and a push landing in that
gap is lost with no replay; over an idle channel that is a permanent few percent of pushes
traded for a failure detector.

`quiet_for` is a parameter rather than the constant read directly so the idle path can be
tested in milliseconds instead of half-minutes; [`run_subscriber`](RedisFanout::run_subscriber)
is the only caller and passes [`SUBSCRIBE_IDLE_BEFORE_PING`].

Every other outcome is survivable and is survived: a payload that is not UTF-8, a payload
that is not this envelope, and a payload this instance published are each skipped, and the
loop takes the next message.

### `async fn receive(&self, message: Msg)`

Split out of [`consume`](RedisFanout::consume) so the loop above is only about *when a
subscription is over*, and this is only about what one message means. Nothing here can end
the subscription — that is the point of the split.

> `tracing::warn!(`

Not UTF-8, so `decode` could not be given it. Same treatment, same silence
about its contents.

> `return;`

Criterion 15: this instance already delivered it locally, before publishing
(§11.1). Delivering it again is the exact double-delivery local-first would
otherwise cause.

### `async fn apply(&self, envelope: FanoutEnvelope)`

Both halves go through the registry's [`IRealtimePush`] implementation, which is the same
entry point a local caller uses — so a message arriving over Redis and a message pushed
here are delivered by one piece of code, including the backpressure eviction (§9.3) and the
no-connection no-op (criterion 10). An account not connected *here* is an account this
instance has nothing to do about, which is the ordinary case on every instance but one.

### `async fn publish(&self, envelope: &FanoutEnvelope)`

Returns `()`, like everything on this path and for the reason §7 and D37 give: the local
delivery has already happened, so neither failure is something a caller could act on.

Serialization cannot realistically fail — the envelope is an `i64`, a `u64` and a JSON
object this process built — but `serde_json::to_string` returns a `Result` and CLAUDE rule
1 forbids unwrapping it on a path a request reaches. A failure is logged in fixed text and
skipped; the error itself is not logged, because a serde error can quote the value it
choked on, which is the payload (§16, security.md §2 \[HARD\]).

## `fn decode(payload: &str) -> Option<FanoutEnvelope>`

A free function rather than a method because it needs nothing from the fanout, and separate
from [`RedisFanout::consume`] so the "a bad payload is skipped, never fatal" rule is one
testable step (CLAUDE rule 1: this runs in a task spawned at boot, which must survive anything
another process — or a stray `redis-cli` — publishes on this channel).

**The error is not logged**, only the fact of it. `serde_json::Error`'s `Display` quotes the
input for several of its cases — an unknown variant, an unexpected type — and the input is a
message payload, which §16 forbids in any field, any message and any cause chain
(security.md §2 \[HARD\]). The payload's length is not logged either, for the same reading of
the rule: fixed text, an account id, or a connection id.

## `impl IRealtimePush for RedisFanout`

Both methods keep the trait's `()` return and both fan out. Neither can fail a caller: the
registry's half cannot fail at all, and the publish is fail-open by return type
([`RedisHandle::publish`], D37).

**What a caller may assume changes in one respect, and it is worth stating.** The registry's
implementation completes without suspending; this one awaits a Redis round trip after the local
delivery, bounded by `redis.connect_timeout_secs`. The delivery to this instance's sockets has
already happened by then, so nothing waits on Redis to be *delivered* — but a caller on a
request path does wait on it to *return*, which is why the one production caller (§7) is inside
a `tokio::spawn`.

## `mod tests;`

### `async fn a_fanout() -> RedisFanout`

Port 1 has nothing listening, so every publish fails immediately — which is exactly the
condition criterion 16 describes, and it makes the local half of every assertion below a
statement about behaviour *during* a Redis outage rather than merely without one.

### `async fn drain(handle: &mut ConnectionHandle) -> Vec<Outbound>`

The short wait is not for the delivery — that is synchronous — but so a test that expects
*nothing* fails by timing out rather than by hanging.

### `fn a_message(payload: &[u8]) -> Msg`

`Msg`'s fields are private and its connection cannot be faked, but `from_owned_value`
(`redis-1.4.1/src/connection.rs:2238`) is public and is the same constructor the pub/sub
driver uses (`aio/pubsub.rs:129`), so a stream of these is what `consume` would really see.
The payload is bytes rather than a `&str` so the "not text" branch is reachable.

### `struct ScriptedProbe`

The real probe is a `PING` on a connection that cannot exist in a unit test, so the timing
behaviour built on it — quiet, then ask, then either carry on or give up — is tested against
this. The count is what distinguishes "did not ping" from "pinged and was answered".

### `async fn a_quiet_subscription_that_stops_answering_is_treated_as_lost()`

--- a half-open connection ends the subscription rather than parking on it ----

> `let fanout = a_fanout().await;`

The failure this probe exists for: a connection severed with no FIN and no RST leaves
the stream pending forever, so *the stream* is not evidence of anything. Here the
stream never yields and never ends, exactly as a half-open socket's does, and the
subscription must still end — otherwise `run_subscriber` never reconnects, nothing is
logged, and every cross-instance push to this replica is silently lost for the life of
the process while `/health/ready` stays green.

### `async fn a_quiet_subscription_that_still_answers_is_kept()`

> `let fanout = a_fanout().await;`

The other half, and the reason this is a probe rather than a read deadline: an idle
channel is the ordinary state of `ws:v1:push`, and tearing a healthy subscription down
every quiet period would open a `SUBSCRIBE_BACKOFF_MIN` gap in which pushes are lost
with no replay. So a connection that answers keeps running, indefinitely.

### `async fn a_stream_that_ends_ends_the_subscription_without_a_ping()`

> `let fanout = a_fanout().await;`

The visible loss, which needs no probe: the crate's stream yields `None` when the
backing task sees the socket close, and that is already conclusive. Pinging first would
add a round trip to every ordinary Redis restart.

### `async fn messages_keep_arriving_without_a_ping_between_them()`

> `let fanout = a_fanout().await;`

The idle deadline is idle, not periodic: a channel carrying traffic resets it on every
message, so a busy instance never pings at all. Asserted through the whole loop, with
every way a payload can be wrong in front of the one that is right — none of them may
end the subscription either (CLAUDE rule 1: this task must survive anything published
on the channel).

### `async fn an_envelope_round_trips_for_every_awkward_account_id()`

--- criterion 17: the payload, and what cannot be smuggled through it ---------

### `async fn a_close_round_trips_with_its_code()`

> `let envelope = FanoutEnvelope {`

The other arm of the enum, which nothing else in this file's tests would reach: a close
is fanned out too, and its code has to survive the trip or the receiving instance would
close with the wrong one (§7).

### `fn an_account_id_cannot_carry_a_separator_into_the_payload()`

> `for user_id in AWKWARD_ACCOUNT_IDS {`

Criterion 17, asserted where the variable part actually is. The channel is a constant
(`PUSH_CHANNEL`), so there is no name to assert over — the account id travels in the
payload, and what has to hold is that its encoding is digits and a sign and cannot
become a `:` that addresses a key space.

### `fn the_channel_is_constant_and_collides_with_no_key_space()`

> `for space in EXISTING_KEY_SPACES {`

The prefix half of criterion 17. It is legibility rather than correctness — Redis keeps
channel names in a namespace separate from keys — but a prefix that *looked* like the
rate limiter's would mislead every operator who read a log line, so it is checked in
both directions.

### `fn a_payload_this_instance_published_is_discarded_and_another_instance_s_is_not()`

--- criterion 15: the discard decision ---------------------------------------

> `let mine = InstanceId(1);`

The decision, as a function. Testing it through a socket would prove the same thing
slower and would fail for a dozen other reasons; what matters is that "mine" and "not
mine" are told apart by the origin and by nothing else.

### `async fn two_fanouts_in_one_process_draw_different_instance_ids()`

> `let one = a_fanout().await;`

The property the discard decision rests on, checked at the source of the id rather than
assumed. Two draws colliding would mean an instance discarding a sibling's pushes.

### `async fn a_payload_from_another_instance_is_delivered_to_this_instance_s_connections()`

> `let fanout = a_fanout().await;`

`apply` is the half of the subscriber that needs no I/O, so criterion 14's local end is
assertable here: an envelope that arrived from elsewhere reaches the sockets this
instance holds, through the same registry a local push uses.

### `async fn a_close_from_another_instance_closes_this_instance_s_connections()`

> `let fanout = a_fanout().await;`

The half the acceptance criteria do not cover: 14 tests a message across instances and
nothing tests a close across instances. A fanout that carried messages but not closes
would leave the §7 hole open on every replica but the one that handled the reset.

### `async fn a_push_reaches_this_instance_s_connections_while_redis_is_unreachable()`

--- criterion 16: an unreachable cache changes nothing locally ----------------

> `let fanout = a_fanout().await;`

Local-first, as behaviour rather than as a code reading (§11.1): the cache handle here
points at a dead port, so the publish inside `send_to_user` fails on every call. The
delivery must be unaffected, because nothing between the registry and the socket needs
Redis at all.

### `async fn a_push_to_a_disconnected_account_is_a_no_op_even_when_redis_is_unreachable()`

> `let fanout = a_fanout().await;`

Criterion 10 through the fanout rather than the registry: nobody is connected here, the
publish fails, and neither is an error — the call completes and there is nothing to
show for it, which is the ordinary state of almost every account.

### `fn an_unparseable_payload_is_discarded_rather_than_propagated()`

--- a payload that does not parse is skipped, never fatal ---------------------

> `let rubbish = [`

The subscriber runs in a task spawned at boot and must survive anything published on
this channel — including by something that is not this binary (CLAUDE rule 1). Each of
these is a different way to be wrong: not JSON, JSON of the wrong shape, a valid
envelope with an unknown push kind, and one whose account id is not an integer.

### `fn a_well_formed_payload_from_a_foreign_encoder_parses()`

> `let decoded = decode(`

The other side of the assertion above: the wire shape is pinned here, so a change to a
field name or to the tagging fails this test rather than silently ending delivery
between an old instance and a new one during a rolling deploy.
