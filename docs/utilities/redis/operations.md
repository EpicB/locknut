# `src/utilities/redis/operations.rs`

One `redis::aio::ConnectionManager`, constructed once before the listener binds and
cloned into every request's state. Nothing here may emit the connection string: it
may carry a password (`redis://:pw@host`), so — exactly as `persistence/context/pool.rs` treats the
database URL — the URL is not logged on the success path, not logged on the failure
path, and not carried out of this module inside a returned error. Only the host,
parsed out by [`host_of`], ever reaches a log line.

**One exception to "one connection", and it is a protocol constraint rather than a
design choice.** [`RedisHandle::subscribe`] builds a *dedicated* connection off the
held `client`, because a subscribed connection cannot serve ordinary commands and the
manager above is multiplexed across every caller in the process
(realtime-websocket-push technical-spec §11.3). It is here rather than in
`src/utilities/realtime/` for the reason this module exists at all: this is the one place that
knows how the process talks to Redis, and the `url_rejected` / [`host_of`] /
[`namespace_of`] discipline above only holds if nothing else opens a connection or
writes a log line about one.

## `pub struct RedisHandle`

Wraps `redis::aio::ConnectionManager`, which pools and reconnects internally, so no
separate pool crate is needed (tech-stack.md). Cheap to clone — the `Client` and the
manager cell are both `Arc`-backed and the config is a small value — so a clone is a
handful of atomic bumps, which is what keeps `AppState: Clone` cheap.

The manager lives behind an `Arc<OnceCell<_>>` rather than being held directly: a boot
attempt against an unreachable server leaves the cell empty, and [`RedisHandle::ping`]
(re)builds it on demand. That empty-cell-retried-on-the-next-ping path is the mechanism
by which readiness recovers without a restart once the cache returns (technical-spec
§3, §4).

### Two postures, and the return type is the seam

One process now holds two opposite policies for the same unreachable Redis, and which one a
method implements is stated by **its return type** and nothing else (db-driven-i18n
technical-spec §6, §14 decision 10). A **fail-closed** method returns
`Result<_, redis::RedisError>` and hands the policy call to its caller: the rate limiter's
counters do that, and D22 maps their `Err` to a fail-closed 429 rather than admitting a
credential request the store could not count. A **fail-open** method returns `Option` or
`()` — it maps every Redis failure to the absent or no-op case, logs it at `WARN` here, and
leaves the caller nothing to propagate, so a read-through cache call cannot be `?`-ed,
cannot become an `AppError`, and cannot turn a cache outage into a non-200.

So choosing a posture is choosing a return type: there is no policy flag and no argument to
pass wrongly at a call site, and a future author reaching for fail-closed behaviour from a
fail-open method finds no `Err` to match on and lands here instead. `AppError` still gains
no `Cache` variant, because after this no handler can see a cache error to render (D21).

## `pub struct BackoffKeys<'a>`

A struct rather than three adjacent `&str` parameters, for two reasons. The keys are
interchangeable to the compiler and not at all interchangeable in effect — handing the
penalty key where the failure tally is expected would make the penalty key a counter and
the refusal permanent — and naming them at the call site is what makes that transposition
visible in review. It also keeps [`RedisHandle::record_failure`] under the argument count
that would otherwise need a lint exemption to state a straightforward thing.

Deliberately no `Debug`: `rlf:acct:{email}` and its two siblings embed an email address,
and a derived `Debug` is how a key eventually reaches a log line (security.md §1, §2). The
dimension and the delay are loggable; the subject is not.

## `pub struct BackoffPolicy`

Every field maps to one `[auth]` setting, named in its own doc below, and every one of
them is validated non-zero at startup. Grouped rather than passed loose so the five
numbers cannot be reordered silently at a call site, and `Copy` so a caller reporting on
two dimensions passes the same policy twice without ceremony.

`Debug` is derived and safe here: these are thresholds and durations, never a subject and
never a secret — the same judgement `AuthSettings`'s hand-written `Debug` makes when it
prints all seven backoff settings in full and redacts only the signing key.

## `impl RedisHandle`

### `pub async fn connect(settings: &RedisSettings) -> Result<Self, AppError>`

Makes the initial connection attempt eagerly — `ConnectionManager::new_with_config`
connects and returns `Err` on the first failure (task-0 amendment) — but returns
`Ok` even when that attempt fails, so an unreachable cache degrades readiness rather
than aborting boot (technical-spec §3). On a failed attempt it logs the host only —
never the URL — and leaves the manager cell empty for the first `ping` to rebuild.

> `let client = redis::Client::open(settings.url.as_str()).map_err(|_| url_rejected())?;`

The only step that yields `Err(AppError)`: a URL the library cannot parse. Its
error text may echo the URL (and thus a password), so it is discarded for a
fixed, sanitized message — the same judgement `persistence/context/pool.rs::sanitized` makes.

> `match ConnectionManager::new_with_config(client.clone(), config.clone()).await {`

Eager boot attempt. `new_with_config` awaits the initial connection and returns
`Err` on the first failure (task-0 amendment); a refused local port comes back
immediately rather than hanging.

> `let _ = cell.set(manager);`

Seed the cell so the first `ping` reuses this live manager. `set` cannot
fail on a fresh cell; the result is discarded rather than unwrapped.

> `tracing::warn!(`

Non-fatal (technical-spec §3, §4): log the host we parse ourselves — never
the URL — and leave the cell empty for `ping` to rebuild. The redis error's
`Display` is safe to log here: the URL has already parsed by this point, so
a connection failure carries host:port at most and never the password, which
lives only in the URL this handle holds and never logs (security.md §1, §2).

### `pub async fn ping(&self) -> Result<(), redis::RedisError>`

Backs the readiness endpoint. If the manager cell is empty — the boot attempt failed,
or a prior `ping`'s rebuild failed — this rebuilds it; `tokio`'s `get_or_try_init`
does not cache an `Err`, so an empty cell is retried on the next `ping`, which is how
readiness recovers without a restart once the cache returns (technical-spec §3, §4).
Once seeded, the manager's own internal reconnect handles later blips.

> `redis::cmd("PING")`

`ConnectionManager` runs commands through `&mut self` and is `Arc`-backed, so the
clone is an atomic bump over the one manager shared across every `AppState` clone.

### `pub async fn incr_in_window(`

The counter primitive behind the auth rate limiter (D22, technical-spec §13). One
round trip runs [`INCR_IN_WINDOW`] server-side, so the increment and the expiry are a
single atomic step — a check-then-set from two commands could be interleaved between
them by another instance and leave a counter with no TTL, i.e. a key that never resets
and locks the subject out permanently.

The window is **fixed, not sliding**: the TTL is set only when the count comes back
`1`, so it is anchored to the first request of the window and every later request
inside it leaves the expiry alone. That is the cheap shape (one key, one integer, no
sorted set) and its known cost is a burst across a window boundary — up to twice the
threshold in one threshold-window's span — which is acceptable for a credential
throttle whose purpose is bounding sustained attempts (security.md §9).

Callers own the key namespace; nothing here inspects or logs `key`, because a key may
carry PII (`rl:acct:{email}`, `src/services/general/rate_limit.rs`).

> `static COUNTER: LazyLock<Script> = LazyLock::new(|| Script::new(INCR_IN_WINDOW));`

Hashed once for the whole process: `invoke_async` sends `EVALSHA` and only falls
back to shipping the source on a `NOSCRIPT` reply (an empty script cache after a
cache restart), so the steady state is one small round trip.

> `let manager = self`

The same `get_or_try_init` rebuild `ping` uses: a boot attempt that failed leaves
the cell empty, and `tokio`'s `OnceCell` does not cache an `Err`, so the first call
after the cache returns reconnects without a restart (technical-spec §3, §4).

> `let ttl_secs = window.as_secs().max(1);`

Floor of one second. `EXPIRE key 0` *deletes* the key, so a zero TTL would clear the
counter on every first increment and silently make the limit unenforceable.
`Settings::validate_auth` rejects a zero configured `rate_*_window_secs`, so no
loaded configuration can carry one — but the floor stays, because a sub-second
`Duration` still truncates to zero here and validation cannot see the values this
function is handed directly.

> `invocation.invoke_async(&mut manager.clone()).await`

`ConnectionManager` runs commands through `&mut self` and is `Arc`-backed, so the
clone is an atomic bump over the one shared manager, exactly as in `ping`.

### `pub async fn incr_in_window_unless_penalised(`

The admission primitive behind the escalating backoff (escalating-backoff
technical-spec §4). One round trip runs [`INCR_IN_WINDOW_UNLESS_PENALISED`]
server-side, so the penalty read and the increment are one atomic step: between two
commands another instance's failure report could land, and this request would then be
admitted against a penalty that already existed when it was checked.

**Why there are now two counter methods, and why they must not be merged.** This does
not replace [`RedisHandle::incr_in_window`], which stays exactly as it was (§15
decision 13). The per-recipient dimension (`rl:mail:`) deliberately has no penalty key
and never escalates — escalating a mailbox would let a stranger who knows an address
deny that person a reset code for the length of the ceiling — so folding a penalty key
into the one existing script would make the single dimension this mechanism does not
touch depend on a changed script, and would invalidate its tests for no behavioural
reason. Two small scripts, each with one dimension's semantics, is the cheaper thing to
keep true.

**A live penalty short-circuits before the `INCR`, and that is deliberate** (§15
decision 12), because "why does a refused request not count?" is the obvious question.
Two reasons: a subject already being refused must not be able to make its own next flat
window worse by hammering, and a penalised subject's traffic is the traffic an attacker
controls, so it should cost a read and not a write. The known consequence — a subject
that hammers all the way through a penalty emerges with a clean flat counter — is
accepted, because the penalty already did the work the flat counter would have done.

**The returned pair, in order: `(penalty_ttl_secs, count)`.** A TTL of `0` means no
penalty is in force; only a *positive* TTL is a refusal, which is the caller's own
check. Redis answers `TTL` with `-2` for a missing key and `-1` for a key that exists
with no expiry, and neither of those is a live penalty, so the script normalises both
to `0` and this side gets an unsigned count of seconds it can use directly. The `-1`
case is unreachable in practice — the failure script in this same module is the only
writer of a penalty key and it always sets an expiry — and it is normalised anyway,
because a penalty key that somehow lost its TTL would otherwise be a *permanent*
refusal, and nothing in this service can clear one by hand. When the TTL is positive
the count returned is the counter's unchanged current value, read rather than
incremented and never a synthetic `0`, which a caller that logged it would read as
"first request in the window".

Callers own the key namespace; nothing here inspects or logs either key, because a key
may carry PII (`rlp:acct:{email}`, `src/services/general/rate_limit.rs`).

> `static GUARDED_COUNTER: LazyLock<Script> =`

Hashed once for the whole process, exactly as `incr_in_window`'s is: `invoke_async`
sends `EVALSHA` and only ships the source on a `NOSCRIPT` reply.

> `let ttl_secs = window.as_secs().max(1);`

Floor of one second, for the reason `incr_in_window`'s identical line gives:
`EXPIRE key 0` *deletes* the key, so a zero TTL would clear the counter on every
first increment and silently make the flat limit unenforceable. Validation rejects a
zero configured window but cannot see the value this function is handed directly.

> `let mut invocation = GUARDED_COUNTER.key(penalty_key);`

Split across two statements because `Script::key` hands back an owned
`ScriptInvocation` while `ScriptInvocation::key` hands back a `&mut` to it, so one
chained expression would drop the temporary it borrows.

### `pub async fn record_failure(`

The failure path of the escalating backoff (escalating-backoff technical-spec §5). One
round trip runs [`RECORD_FAILURE`] server-side: increment the failure tally, set its
window TTL on the increment that created it, and — only on reaching
`policy.failure_threshold` — delete the tally, increment the escalation step, refresh
that key's TTL to `policy.generation_ttl`, compute
`min(base × 2^(step − 1), ceiling)`, and set the penalty key to expire after it.

**All of the arithmetic is inside the script, and "atomic" is not the reason — this
is.** A read-modify-write spread across round trips on a credential path is a race with
two losing outcomes, because the traffic that reaches this function is precisely the
traffic arriving in bursts. Two concurrent failures can both read `threshold − 1` and
neither escalate, which silently keeps a subject one rung below where it earned to be;
or both read the same step and both bump it, which puts a subject a rung *above* where
it earned to be. The second is the one that hurts a person rather than an attacker: it
is somebody who mistyped their password twice at once being refused for twice as long
as the policy says. Nothing here is computed in Rust from a value read a moment ago.

Returns the delay it set, in seconds, and `0` when no threshold was reached — which is
the ordinary case and not an error. It is worth one log line and nothing else: it must
never reach a response, because a refusal caused by escalation is byte-identical on the
wire to one caused by the flat threshold and to one caused by an unreachable store, and
that is what stops an attacker reading their own progress off our answers (§11).

Callers own the key namespace; nothing here inspects or logs a key, because a key may
carry PII (`rlf:acct:{email}`, `src/services/general/rate_limit.rs`).

> `static FAILURE: LazyLock<Script> = LazyLock::new(|| Script::new(RECORD_FAILURE));`

Hashed once for the whole process, as its two neighbours are.

> `let failure_window_secs = policy.failure_window.as_secs().max(1);`

Floors of one second on the two `EXPIRE` arguments, for the reason
`incr_in_window`'s identical line gives: `EXPIRE key 0` *deletes* the key. A zero
failure window would clear the tally on every first failure, so the threshold could
never be reached and nothing would ever escalate; a zero generation TTL would drop
the step the instant it was written, pinning every subject at the first, shortest
delay forever. `Settings::validate_auth` rejects both at zero, but a sub-second
`Duration` still truncates to zero here and validation cannot see the values this
function is handed directly.

> `let base_secs = policy.base.as_secs();`

Not floored here, deliberately: the delay is the script's arithmetic end to end, so
its floor of one belongs with the rest of it rather than being applied half in Rust
and half in Lua.

> `let mut invocation = FAILURE.key(keys.failures);`

Split for the same borrow reason the guarded increment is split.

### `pub async fn clear_backoff(&self, keys: BackoffKeys<'_>) -> Result<(), redis::RedisError>`

What a successful sign-in does to the account dimension (technical-spec §5). Safe
without qualification there: a success can only follow an admitted request, an account
under penalty is not admitted, so nobody clears an account's escalation without knowing
the password — and the person who knows the password is the person the escalation
exists to protect.

**No script, and none is wanted.** A single `DEL` over the three keys is already one
atomic command, so wrapping it in Lua would buy nothing and leave a third script for a
later reader to keep in step with the other two. There is no partial state to guard
against: `DEL` either removes a key or finds it absent, and a key that expired a
moment ago is exactly the outcome being asked for.

The asymmetry this leaves is deliberate and is the caller's to enforce: the *source*
dimension has no clear at all (§15 decision 7). If a success cleared a source's
escalation, an attacker holding one valid account of their own would interleave a
successful sign-in every few guesses and reset their own penalty at will, from the very
address being penalised.

Callers own the key namespace; nothing here inspects or logs a key.

> `redis::cmd("DEL")`

The reply is the number of keys removed. Discarded rather than returned: "how many
of the three existed" says nothing a caller could act on — a subject that never
escalated and one whose penalty expired a second ago both answer with what is left,
and neither is a failure.

### `pub async fn cached_get(&self, key: &str) -> Option<String>`

The read half of the i18n read-through (db-driven-i18n technical-spec §5, §6). **Fail
open**, per the posture rule on [`RedisHandle`] itself: a nil reply, a connection that
cannot be built, a timeout, a `WRONGTYPE` reply against a key holding something other
than a string, and a stored value that is not valid UTF-8 all come back as `None`, so a
caller reads the source of truth and serves a 200. A caller cannot tell "the cache said
no" from "the cache is down", which is the whole point — there is no `Err` to propagate,
so a cache outage cannot become an `AppError` and `AppError::Cache` stays unneeded (D21).

A failure costs exactly one `WARN` line, carrying the key's **namespace** — everything up
to and including its last `:`, per [`namespace_of`] — and the redis error's own `Display`,
which describes the connection or the server's reply and never repeats the key or the
value. §5's `i18n:v1:res:{code}` interpolates a validated, lowercased language code as
that final segment (§11), so the one part of the key a visitor shapes is exactly the part
dropped before anything is logged: an unauthenticated caller cannot write into a log line
through a cache key (security §2 \[HARD\]).

The `Option` is deliberately **not** code-style §3's forbidden "signal failure with an
`Option`", and not a `Result<Option<String>, _>` either: a read-through has no failure to
signal, because "the cache does not have it" and "the cache could not say" are the same
single instruction to the caller — go and read the truth. A caller that genuinely needs
to tell the two apart is the trigger to revisit §14 decision 10, not a reason to add a
`?` here.

> `tracing::warn!(`

One line per failed operation, shaped like the limiter's outage line: what
failed, which namespace it was in, and the error. No key, no value, no TTL —
an operator needs to know the cache is unreachable, and the namespace is what
tells them which read went to the database instead.

### `pub async fn cached_put(&self, key: &str, value: &str, ttl: Duration)`

The write half of the same read-through (db-driven-i18n technical-spec §5, §6). **Fail
open**, and it returns `()` for the reason [`RedisHandle`]'s posture paragraph gives:
there is nothing a caller could do with a failed cache write except serve the answer it
already has, so it is handed no error to mishandle. The cost of a failed put is one
rebuilt response on the next request, which is the cost of a miss.

**`ttl` is explicit and there is no default here.** The lifetime is the *caller's* policy
— `RESOURCE_CACHE_TTL` lives beside the key builders in the i18n service module (§5,
§14 decision 4) — and a handle that carried its own default would be a second place for
that value to live. There is deliberately no sliding expiry: this is a plain `SET … EX`,
so a read never extends a lifetime and a cached body is at most `ttl` old, which is the
only staleness bound the slice has (§15).

Failures are logged exactly as [`RedisHandle::cached_get`]'s are: one `WARN` with the
namespace and the error. **The value is never logged** — it is a whole serialized
response body, so it would be both a wall of text and the one thing this method was
handed that a log line has no business holding.

### `pub async fn cached_forget(&self, key: &str)`

The invalidation half of the read-through, and the primitive every administrator write
in reference-data-crud technical-spec §7's map reaches for. **Fail open**, per D37 and
the posture paragraph on [`RedisHandle`]: it returns `()`, so there is no `Err` in scope
at the call site, a failed forget physically cannot be `?`-ed into an `AppError`, and
`src/core/settings/error.rs` still gains no `Cache` variant. That matters more here than on the read.
The write it follows has **already committed** — telling an administrator their save
failed when it did not would invite a retry that either duplicates a row or earns a 409
for a row they successfully created (§8).

The residue, stated rather than hidden by the signature: a forget that does not land
leaves the cached copy serving until its own TTL expires. That is the ceiling this
slice's whole staleness argument rests on — bounded, unchanged from the pre-write world,
and strictly better than the alternative of failing a durable write over a cache.

#### Two obligations that belong to the caller, because no signature can carry them

**After the commit, never inside the unit of work.** Forgetting before the transaction
commits opens a window in which a concurrent reader misses, reads the *pre-commit* state
from the database, and re-populates the cache with it — converting a millisecond of
staleness into a full TTL of it, under exactly the load that makes it likely (§8).

**Awaited, not spawned.** An administrator who saves a string and reloads must see the
change; a spawned task lets the response beat the invalidation, which reproduces the bug
this slice exists to fix, intermittently and only under load. The cost is one round trip
on an administrator-frequency path.

#### What it logs

One `WARN` per failure, carrying the key's **namespace** — everything up to and including
its last `:`, per [`namespace_of`] — and the redis error's own `Display`. Exactly what
[`RedisHandle::cached_get`] and [`RedisHandle::cached_put`] carry, and nothing more: never
the key's variable part, and never a value. §7's keys all put the variable part last, so
the `{type}` of `lookup:v1:{type}` and the `{code}` of `i18n:v1:res:{code}` — both of them
caller-shaped — are precisely what `namespace_of` drops before anything is written
(security §2 \[HARD\]). There is no value to log at all: `DEL` is told a key and nothing
else, which is the one respect in which this method is easier to keep honest than the put.

#### What it deliberately is not

**No pattern deletion.** `SCAN`/`KEYS` with a wildcard is one typo away from deleting the
rate limiter's key space — `rl:` / `rlf:` / `rlg:` / `rlp:` live in the same store, and a
glob that reached them would clear penalties under an attack in progress. It buys nothing
either: the case that looks like it wants a pattern, retiring a resource key, needs the
live language codes read from the repository anyway, so it already holds the enumerated
list a wildcard would have stood in for (§7).

**No pipelined batch variant.** That same case forgets one key per live language, in a
loop over this single-key primitive. The N is the number of live languages, which is
small by construction and is administrator-frequency; a batch variant would be a second
primitive with one caller and a second place to keep the fail-open rule. Add it when the
live language count makes the round trips measurable — that is the trigger, not the
anticipation of it (§7).

### `pub async fn publish(&self, channel: &str, payload: &str)`

The cross-instance half of the realtime push (realtime-websocket-push technical-spec §11).
**Through the connection manager, like every other command in this file** — `PUBLISH` is an
ordinary command and needs nothing special; only the *subscriber* needs a connection of its
own ([`RedisHandle::subscribe`], §11.3).

**Fail open, and the return type is the whole of the posture** ([`RedisHandle`]'s two-posture
paragraph, D37). By the time this is called the message has already been delivered to this
instance's own connections (§11.1), so an `Err` here is not a failure of the push — it is
the news that the *other* instances will not hear about it. A caller could do nothing with
that but log it, and a `Result` in scope invites the next reader to `?` it and turn "the
other replicas did not hear" into a failed request that this replica served correctly.
`IRealtimePush`'s two methods return `()` one layer up for the same reason (§7); this is
that seam repeated at the point the failure is actually detected. Criterion 16 is the
executable form of it: with Redis unreachable a push still reaches this instance's sockets,
the call still returns promptly, and the fanout failure "appears in the log and nowhere
else".

**The residue, stated rather than hidden by the signature.** A publish that does not land is
**lost** — no replay, no buffer, no outbox — so an account connected to another instance
misses that message entirely. That is D31's fire-and-forget posture inherited rather than
re-argued (§11.3), and §5 already tells clients the same thing about a reconnect gap.

**How promptly "promptly" is** is `redis.connect_timeout_secs`, not zero: a refused
connection comes back at once, but a black-holed one waits out the ceiling
[`connect`](RedisHandle::connect) put on the manager. That is the same bound every other
command in this file carries, including the rate limiter's on the login path, so it is the
process's existing posture rather than a new exposure — but a caller on a request path
should know the number it is inheriting.

#### What it logs

One `WARN` per failure carrying the channel's **namespace** — [`namespace_of`], exactly as
the three read-through methods carry a key's — and the redis error's own `Display`.

**Never the payload.** It is a serialized realtime message, and §16's rule for this slice is
that no message payload reaches a log line in any field, in any message, or through a cause
chain (security.md §2 \[HARD\]). The channel goes through `namespace_of` even though the one
caller today passes a compile-time constant with no variable segment at all, because the
rule that survives the *next* caller is "a name that reaches a log line goes through
`namespace_of`", not "this one happened to be safe".

### `pub async fn subscribe(`

The receiving half of the fanout (§11.3), and the **one method in this file that does not go
through the connection manager**. It cannot: a connection in subscriber mode accepts only
(un)subscribe and ping commands until it leaves it, and the manager is multiplexed across
every caller in the process — subscribing on it would break every cache read and every rate
limit counter at once. So this builds a second connection off the held `client`, which is
what `client` is kept for beyond the manager's own rebuilds.

**Verified against the vendored source rather than recalled**, because this is the file's
first use of the API and four of its properties are load-bearing:

- `Client::get_async_pubsub` opens a *new* connection every call
  (`redis-1.4.1/src/client.rs:626`, whose body is `get_simple_async_connection_dynamically`
  at `:628` followed by `PubSub::new`) — nothing is shared with the manager, so a subscriber
  that dies takes nothing else with it.
- `PubSub::subscribe` (`redis-1.4.1/src/aio/pubsub.rs:421`, over `PubSubSink::subscribe` at
  `:297`) **awaits the server's acknowledgement** — `send_recv` at `:270` waits on a
  `oneshot` fed by the reply — so an `Ok` here means the subscription is live on the server,
  and a `PUBLISH` issued after this returns cannot be missed for want of a subscription.
- `split` (`:507`) hands back the sink and the stream as a pair, which is what this returns.
  Its sibling `into_on_message` (`:501`) returns the stream alone and **drops the sink** —
  safe for the stream, whose doc says so at `:38-41`, and the wrong choice here for the
  reason the next paragraph gives.
- `PubSubSink::ping` (`:366`) is legal on a subscribed connection, and its reply is routed
  back to the caller rather than into the message stream: `handle_message` matches `b"pong"`
  beside the four (un)subscribe kinds and pops the in-flight request (`:112-127`). So the
  sink is a working liveness probe for exactly this connection.

**The returned stream signals a lost connection by *ending*, not by an error item, and only
when the loss was observable.** [`PubSubStream`] is a `Stream<Item = Msg>` (`:512-518`) with
no `Result` in it; when the backing task sees the socket close it breaks out of its
`forward` combinator (`:102-107`, `:265`) and drops the sender, so the receiver yields
`None`. A subscriber loop must therefore treat `None` as "reconnect", not as "the stream is
finished" — **and must not treat it as the only way a connection dies.** A half-open socket
(an idle flow reaped by a NAT or a load balancer, a partition where no FIN or RST arrives)
produces no close for `poll_read` to see, so the stream stays pending forever. That is what
the sink is returned for; [`RedisFanout`](crate::utilities::realtime::RedisFanout)'s subscriber pings
through it when the channel has been quiet, and treats an unanswered ping as a lost
connection.

*Rejected: TCP keepalive on the connection.* It is the tidier fix and it is not available
here: `TcpSettings::set_keepalive` (`redis-1.4.1/src/io/tcp.rs:46`) takes a
`socket2::TcpKeepalive`, and `socket2` is not a dependency of this crate — and the sibling
that needs no new crate, `set_user_timeout` (`:72`), only fires while there is unacknowledged
data, which a connection that has sent nothing since `SUBSCRIBE` never has. An application
ping creates that data and needs no dependency at all.

Dropping the stream is the reverse signal: it holds the task handle (`:63`), so dropping it
stops the backing task and closes the connection, which is what makes a reconnect loop leak
nothing. Dropping the sink alone does not (`:38-41`), which is why the caller holds both for
as long as it holds either.

> `match self.config.connection_timeout() {`

One timeout over both steps, not one each: what the caller is waiting for is a live
subscription, and a connect that lands quickly followed by a `SUBSCRIBE` that never
answers is the same unbounded wait as a connect that never lands.

### `async fn publish_payload(&self, channel: &str, payload: &str) -> Result<(), redis::RedisError>`

Private for the reason [`RedisHandle::read_string`] and its two siblings are: it collapses
the connection rebuild and the command into one `?`-chain, so
[`RedisHandle::publish`] has exactly **one** `Err` arm to fold into its no-op. Two arms
would be two places for a later edit to forget the fail-open rule in.

The reply is the number of subscribers that received the message, discarded exactly as
[`RedisHandle::delete_key`] discards `DEL`'s count and for the same reason: **zero is not a
failure**. It is the ordinary single-instance deployment, where nobody but this process is
subscribed and every recipient was already served locally (§11.1). Acting on it would mean
treating the normal case as an error.

### `async fn read_string(&self, key: &str) -> Result<Option<String>, redis::RedisError>`

Private, and it exists for one reason: it collapses the connection rebuild and the
command into a single `?`-chain, so [`RedisHandle::cached_get`] has exactly **one** `Err`
arm to fold into `None`. Matching the two failures separately would be two places for a
later edit to forget the fail-open rule in, and the one it forgot would be the one that
escaped as a `Result`.

Its `Result` is not a second posture on the same key space: nothing outside this module
can call it, so the only shape a caller can reach is the fail-open one above.

> `redis::cmd("GET")`

`Option<String>` is what makes a nil reply a miss rather than an error. Every other
way this can go wrong — `WRONGTYPE` on a key holding a list, bytes that are not valid
UTF-8 — arrives as an `Err` the caller folds into the same `None`, so the absent case
is genuinely total and not just "the reply we expected, or nil".

### `async fn write_string(`

Private for the same reason [`RedisHandle::read_string`] is: one `?`-chain, so
[`RedisHandle::cached_put`] has one arm to swallow.

> `let ttl_secs = ttl.as_secs().max(1);`

Floor of one second, and for a different reason than the counters' identical line:
there, `EXPIRE key 0` deletes the key; here, Redis rejects `SET … EX 0` outright as an
invalid expire time. A sub-second `Duration` truncates to zero, so without this floor
every put would fail — and, because a failed put is swallowed by design, fail
*silently*: a cache that logs a warning per write and stores nothing, which reads from
the outside as a cache that simply never hits.

> `redis::cmd("SET")`

One command, so there is no window in which the value exists without its expiry. A
`SET` followed by an `EXPIRE` could be interrupted between the two and leave a
response body cached forever, which is the one outcome a TTL-bounded staleness
argument (§15) cannot survive.

### `async fn delete_key(&self, key: &str) -> Result<(), redis::RedisError>`

Private for the same reason [`RedisHandle::read_string`] and
[`RedisHandle::write_string`] are: one `?`-chain over the connection rebuild and the
command, so [`RedisHandle::cached_forget`] has exactly **one** `Err` arm to fold into its
no-op. Two arms would be two places for a later edit to forget the fail-open rule in, and
the one it forgot would be the one that escaped as a `Result`.

The reply is the number of keys removed, discarded exactly as
[`RedisHandle::clear_backoff`] discards it and for the same reason: "the key was there"
and "the key had already expired" are the same outcome to a caller that wanted it gone,
and neither is a failure. A `DEL` of an absent key is a success reporting zero.

### `async fn connection(&self) -> Result<&ConnectionManager, redis::RedisError>`

The same `get_or_try_init` dance [`RedisHandle::ping`] and
[`RedisHandle::incr_in_window`] each inline: a boot attempt that failed leaves the cell
empty, and `tokio`'s `OnceCell` does not cache an `Err`, so the first call after the
cache returns reconnects without a restart (technical-spec §3, §4).

Those two are deliberately **not** retrofitted onto this helper by the slice that added
it: `incr_in_window` is kept byte-identical so its tests stay valid verbatim (§15
decision 13), and changing a working credential-path primitive to save three lines is
not a trade this slice is making. Retrofitting both is a safe follow-up.

## `const INCR_IN_WINDOW: &str = r"`

Kept as one script rather than two commands so the pair is atomic: Redis runs a script to
completion without interleaving another client's commands, so no concurrent increment can
land between the `INCR` and the `EXPIRE` and leave a TTL-less counter behind. The `== 1`
guard is what makes the window fixed — later increments inside the same window must not
push the expiry out, or a steady stream of requests would extend the window indefinitely
and the counter would never reset.

## `const INCR_IN_WINDOW_UNLESS_PENALISED: &str = r"`

`KEYS[1]` is the penalty key, `KEYS[2]` the flat attempt counter, `ARGV[1]` the flat window
in seconds. Replies with `{penalty_ttl_secs, count}` (escalating-backoff technical-spec §4).

One script rather than a `TTL` followed by an `INCR`: Redis runs a script to completion
without interleaving another client's commands, so no failure report can set a penalty
between the read and the increment and leave this request admitted against a penalty that
was already in force when it was checked.

## `const RECORD_FAILURE: &str = r"`

`KEYS[1]` is the failure tally, `KEYS[2]` the escalation step, `KEYS[3]` the penalty.
`ARGV` is the failure window in seconds, the failure threshold, the generation TTL in
seconds, the base delay in seconds, and the ceiling in seconds. Replies with the delay it
set, or `0` when no threshold was reached (escalating-backoff technical-spec §5).

One script rather than five commands, and not merely for tidiness: split across round
trips, two concurrent failures can both observe `threshold − 1` and neither escalate, or
both observe the same step and both bump it. The second overshoots, which is a person who
mistyped twice at once being refused for twice as long as the policy says.

## `fn url_rejected() -> AppError`

Mirrors `persistence/context/pool.rs::sanitized`: the library's own message may repeat the connection
string, which can carry a password, so it is withheld and replaced with one that names
the setting and nothing else (security.md §1). No new `AppError` variant is warranted —
this is a boot-time configuration failure that maps onto the existing coarse internal
path, logged rather than rendered (technical-spec §4).

## `fn subscribe_timed_out() -> redis::RedisError`

`ErrorKind::Io` because that is what an unreachable server produces by every other route into
this file, and a subscriber's response to both is identical — back off and try again. A kind
nothing branches on would only invite something to start.

The message names the setting an operator would change and carries no URL, no host and no
channel, matching [`url_rejected`]'s discipline: this value is logged by the subscriber, so
everything in it is fixed text written here (security.md §1, §2 \[HARD\]).

## `fn namespace_of(key: &str) -> &str`

A minimal, log-only extractor and the direct sibling of [`host_of`]. It exists so the two
fail-open methods can say *where* a failure happened without ever printing the part of the key
a caller interpolated: `i18n:v1:res:en` yields `i18n:v1:res:`, `i18n:v1:langs` yields
`i18n:v1:`, and the two are still told apart in a log line.

**Dropping the final segment is the rule** because the final segment is the variable one in
every key db-driven-i18n §5 defines, and the validated language code that fills it cannot
contain a `:` (§11) — so a visitor cannot manufacture a separator and push their own text into
what gets logged. The derivation is done here rather than passed in by the caller for the
reason §14 decision 10 gives about policy arguments generally: a `namespace` parameter is one
more thing a call site can get wrong (by handing it the whole key), and reviewers do not catch
that reliably. Nothing can be handed to these methods that makes them log a raw segment.

It fails soft in two directions rather than returning a fragment it cannot vouch for. A key
with no `:` at all is entirely one caller-chosen string. And a prefix carrying anything outside
`[A-Za-z0-9_-]` and `:` is not a literal namespace anything in this codebase writes — an email
address sitting in a *non-final* segment is the case worth naming, since the limiter's
`rlf:acct:{email}` keys embed one and a future caller could put a subject in the middle of a
key rather than at the end (security §2 \[HARD\]). Both cases yield `"[unloggable]"`, which costs
an operator the location and never costs anyone a subject.

**The two guarantees are of different strengths and it matters which is which.** "The final
segment never reaches a log line" is unconditional and is what the fail-open methods rely on.
The charset check is a second, weaker net: it catches a subject that carries a character no
literal namespace here does — `@` and `.` in an address, `/` in a path, a control character or
a percent escape from a raw path segment — and it cannot catch a purely alphanumeric subject
placed mid-key, because nothing distinguishes that from a literal. So the rule for a caller is
the one §5's keys already follow: **the variable part goes last.**

> `let Some(namespace) = key.get(..=last_separator) else {`

`get` rather than `key[..=last_separator]`: `rfind` returns the byte index of a one-byte
`:`, so the slice is on a char boundary and could not panic anyway, but nothing on a
handler-reachable path should be relying on that argument to stay panic-free (CLAUDE rule
1). Inclusive of the separator, so `i18n:v1:res:` reads as a namespace rather than as a
key with its tail lopped off.

## `fn host_of(url: &str) -> &str`

A minimal, log-only extractor: it exists so a boot connection failure logs *where* it
tried to reach without ever logging the URL, which may carry a password (security.md §1).
It parses soft — a string it cannot make sense of yields `"unknown"` rather than a
fragment that might be part of the password — in the same spirit as `persistence/context/pool.rs`'s
`ConnectionTarget`, which is private to that module and out of scope for this slice.

> `let authority = after_scheme`

Cut the authority at the path, query, or fragment first, so nothing past the host —
a `?password=…` parameter and the like — can survive into the returned slice.

> `let host_port = match authority.rsplit_once('@') {`

Split on the last `@`: a password may legally contain one.

> `Some(inside) => inside.split(']').next().unwrap_or(inside),`

IPv6 literal, `[::1]:6379`.

## `mod tests;`

### `async fn connect_tolerates_an_unreachable_server_and_ping_surfaces_the_failure()`

--- connect: the non-fatal-boot mechanism -----------------------------------

The core of this slice (technical-spec §10): `connect` tolerates an unreachable
server, and `ping` is where the failure surfaces. Proven without a process spawn —
port 1 has nothing listening, so the boot attempt is refused, not hung.

> `let settings = redis_settings("redis://127.0.0.1:1/", 1);`

Nothing listens on port 1, so the eager boot connection is refused.

> `let handle = RedisHandle::connect(&settings)`

`connect` returns `Ok` regardless: an unreachable cache degrades readiness
rather than aborting boot (technical-spec §3, §4).

> `let result = handle.ping().await;`

The failure is not swallowed — it re-surfaces on the ping the readiness endpoint
makes, which is what flips readiness to 503 while the cache is down.

### `async fn incr_in_window_surfaces_an_unreachable_cache_as_an_error()`

--- incr_in_window: surfaces an unreachable cache ---------------------------

The counter's semantics (the count, the fixed window) need a live server and are
proven in `tests/rate_limit.rs` through the limiter that uses them. What is provable
here without one is the property the fail-closed rule depends on: an unreachable cache
must come back as `Err` and never as a silent `Ok(1)` that would read as "first
request in the window" and wave every caller through (D22).

> `let settings = redis_settings("redis://127.0.0.1:1/", 1);`

Nothing listens on port 1, so both the boot attempt and the rebuild are refused.

### `async fn the_guarded_increment_surfaces_an_unreachable_cache_as_an_error()`

--- incr_in_window_unless_penalised: surfaces an unreachable cache -----------

Same split as `incr_in_window` above, for the same reason, and it is worth stating
because this method has more semantics to prove than its neighbour: the script's
behaviour — that a live penalty is reported, that it short-circuits the increment, that
the delay curve doubles and stops at the ceiling, that the clear removes all three keys
— needs a live store, so those live in `tests/rate_limit.rs`, which calls this handle
directly against the real Redis. What is provable here without one is the property the
whole fail-closed posture rests on: an unreachable cache is an `Err`, never a value.

`Ok((0, 1))` is the specific silent admit this guards against — it would read as "no
penalty in force, first request in the window", which is precisely the answer that waves
every caller through at the moment the limiter has gone blind (D22).

> `let settings = redis_settings("redis://127.0.0.1:1/", 1);`

Nothing listens on port 1, so both the boot attempt and the rebuild are refused.

### `fn unreachable_keys() -> BackoffKeys<'static>`

--- record_failure / clear_backoff: surface an unreachable cache -------------

Same split again: what the failure script *computes* — no penalty below the threshold,
one at it, a strictly longer one for the next filled window, the ceiling holding, and
the clear removing all three keys — needs a live store and lives in
`tests/rate_limit.rs`. What belongs here is that neither of these ever reports success
it did not have.

Neither is on an admission path, so neither fails closed (technical-spec §12) — the
response is decided before either runs, and the limiter's job is to log and carry on.
That is exactly why the `Err` matters: swallowing a store outage *inside* the handle
would leave the limiter with nothing to log, and an escalation mechanism that quietly
recorded nothing for the duration of an outage looks identical, from the outside, to one
that is working.

### `async fn the_failure_report_surfaces_an_unreachable_cache_as_an_error()`

> `let settings = redis_settings("redis://127.0.0.1:1/", 1);`

Nothing listens on port 1, so both the boot attempt and the rebuild are refused.

### `const DEFAULT_TEST_REDIS_URL: &str = "redis://localhost:6379";`

--- cached_get / cached_put: the fail-open read-through ----------------------

The one place in this module's tests that wants a **live** cache, and the departure is
deliberate rather than accidental. Everything above proves a property of an unreachable
store, which a refused port proves perfectly; these two methods have the opposite property
to prove as well — that a value put comes back, with an expiry — and there is no way to see
that without a server. The alternative would be `tests/`, which is test-agent's, and the
service-tier assertions (a miss populating the cache, the `WARN` line through `LogCapture`)
are already that agent's box. So the unit tier pins the primitive's own contract, and the
consequence is stated plainly: `cargo test --lib` now needs `docker compose up -d`, the way
`tests/rate_limit.rs` already does.

What these must show, beyond a round trip: **no caller can tell a miss from an outage**
(db-driven-i18n technical-spec §6). Every failure mode reachable without a debugger — a
refused connection, a key holding the wrong type, a TTL that Redis would reject — has to
land on the same `None` / no-op, because the moment one of them is distinguishable a caller
can branch on it, and the branch it will write is the 500 the seam exists to prevent.

### `fn test_redis_url() -> String`

**`dotenvy::dotenv()` is deliberately not called**, which is the one place this diverges
from `tests/common/mod.rs`. That function *mutates the process environment*, and this
binary is the one that also holds `config::tests`, which spawns child processes with a
hand-built environment and reads `std::env::var_os` from parallel test threads — mutating
the environment underneath them is the race the config module explicitly refused to
introduce, and a `.env` that happened to carry an `APP__*` value would additionally change
what a config test observes. `from_path_iter` reads the same file and sets nothing, so the
precedence stays identical (a real environment variable wins, as it does in CI) with no
shared mutable state at all.

> `let dotenv = concat!(env!("CARGO_MANIFEST_DIR"), "/.env");`

Absolute, because a unit test's working directory is not guaranteed to be the crate
root. A missing or unreadable `.env` is not a failure — CI has no `.env` and sets the
variable directly — so every error here falls through to the default.

### `async fn live_cache() -> RedisHandle`

`connect` is tolerant by design (technical-spec §3), so it returning `Ok` says nothing
about reachability; the `ping` is what turns a stopped cache into a failed test rather than
a handle that silently answers nothing — the same connect-and-pass contract
`tests/common/mod.rs` holds. The panic names the variable and the command and **not the
URL**, which may carry a password (security §1); the redaction helper that would let it
print one safely lives in `tests/`.

### `async fn the_read_through_round_trips_a_value_with_an_expiry()`

> `let handle = live_cache().await;`

The put/get contract, plus the half of it that has no return value to check: that the
TTL argument was actually applied. A `SET` with no expiry would pass every other
assertion in this module and leave a serialized response body cached forever, which is
precisely the failure the `v1` key segment and the TTL exist to bound (§15).

> `let manager = handle`

Read the expiry through the private connection this module already owns, rather than
sleeping out a short TTL: the assertion is that an expiry exists and is bounded by what
was asked for, and waiting for it would buy nothing but a slow test.

### `async fn a_key_that_was_never_written_is_a_miss()`

> `let handle = live_cache().await;`

A nil reply is `None` and not an error — the ordinary miss the read-through is built
around, and the answer a caller must get on the very first request for a language.

### `async fn a_wrong_type_reply_is_a_miss_and_not_a_failure()`

> `let handle = live_cache().await;`

`WRONGTYPE`: a key in this namespace holding a list rather than a string. Reachable in
practice from a namespace collision or a hand-run command against production, and it is
one of the failure modes §6 folds into the absent case — a caller that saw it as
anything other than a miss would have a cache fault it could turn into a 500.

> `redis::cmd("EXPIRE")`

Bounded so nothing here outlives the run, exactly as every put in this module is.

### `async fn a_sub_second_ttl_is_floored_rather_than_storing_nothing()`

> `let handle = live_cache().await;`

The floor in `write_string`, and the reason it is not decoration: Redis rejects
`SET … EX 0` outright, so an unfloored sub-second `Duration` would make every put fail —
and a failed put is swallowed by design, so the whole cache would silently store
nothing while looking, from every caller's side, like a cache that merely never hits.

### `async fn the_read_through_get_treats_an_unreachable_cache_as_a_miss()`

> `let settings = redis_settings("redis://127.0.0.1:1/", 1);`

The fail-open rule, on the read. Nothing listens on port 1, so the connection is
refused — and the answer is the same `None` an absent key gives, which is what lets the
service fall through to the database and serve a 200 (§6). The mirror image of
`incr_in_window`'s test three sections up: there an outage must never be a value, here
it must never be an error.

### `async fn the_read_through_put_swallows_an_unreachable_cache()`

> `let settings = redis_settings("redis://127.0.0.1:1/", 1);`

The fail-open rule, on the write. There is no value to assert on — `cached_put` returns
`()`, which is the assertion: an outage has nowhere to go but a log line, so no handler
can `?` this call into a 500 that replaces the 200 the caller had already earned.
Completing without a panic is the whole test, exactly as the limiter's swallow tests
are.

> `let read = handle.cached_get("i18n:v1:test:unreachable").await;`

And it changed nothing observable: the read either side of a put that could not land is
the same miss, so a failed write cannot leave a caller thinking something is cached.

### `async fn a_forgotten_key_is_a_miss_on_the_next_read()`

--- cached_forget: the fail-open invalidation ---------------------------------

The same live cache the two above need, for the same reason: the property that matters
most — a value that was there is gone, so the next read misses and rebuilds — has no
observable form without a server. `cached_forget` returns `()`, so every one of these
asserts through a subsequent `cached_get` rather than on a return value, which is the
seam working: there is nothing to assert on because there is nothing a caller could
branch on (D37).

> `let handle = live_cache().await;`

The whole point of the primitive, and the acceptance criterion behind it: an
administrator's edit is visible on the next read rather than on the next expiry
(reference-data-crud technical-spec §7, §8). The TTL here is 60 seconds, so a read
that still hit would be hitting for another minute.

### `async fn forgetting_a_key_that_was_never_written_is_not_a_failure()`

> `let handle = live_cache().await;`

`DEL` on an absent key is a success reporting zero, and that is the answer the caller
wanted: a write invalidates its key whether or not anything had cached it yet. The
create-the-first-entry-in-an-empty-category case reaches exactly this — §5 caches the
empty array, so the key may hold an empty list or nothing at all, and the write must
not care which.

### `async fn forgetting_one_key_leaves_its_neighbour_alone()`

> `let handle = live_cache().await;`

The counterpart to the no-pattern-deletion rule (§7). This primitive takes one key
and touches one key: the two below share every segment but the last, which is the
shape of `i18n:v1:res:en` beside `i18n:v1:res:fr`, and a glob over the namespace
would take both. §7's map is an obligation to forget *exactly* what a write can have
made wrong, and over-forgetting is a cache that never hits.

### `async fn the_forget_swallows_an_unreachable_cache()`

> `let settings = redis_settings("redis://127.0.0.1:1/", 1);`

The fail-open rule on the invalidation, and the one place it is load-bearing rather
than merely consistent: by the time this runs the administrator's write has committed
(§8), so an error escaping here would report a failure for a save that succeeded.
There is no value to assert on — `cached_forget` returns `()`, which *is* the
assertion — so completing without a panic is the whole test, exactly as
`the_read_through_put_swallows_an_unreachable_cache` is.

### `async fn a_published_payload_reaches_a_subscriber_on_the_same_channel()`

--- publish / subscribe: the fanout primitive ---------------------------------

The two halves are tested together against a live cache, because separately neither says
anything: a publish with nobody subscribed returns `Ok` from a server that discarded the
message, and a subscribe with nobody publishing blocks. What is worth proving here is the
property `src/utilities/realtime/fanout.rs` is built on and cannot check for itself — that a
subscription acknowledged by `subscribe` is live *before* the call returns, so a publish
issued afterwards is delivered rather than raced (see the vendored `send_recv` citation on
the method). The cross-instance behaviour built on top of it is task 13's, in
`tests/realtime_fanout.rs`.

The channel is unique per run for the reason the keys are: pub/sub stores nothing, but a
parallel test publishing on the same name would be delivered here and read as this test's
own message. It is built by `unique_key`, so it *looks* like a key — which is the §11.2
point made concretely: Redis keeps channel names in a namespace entirely separate from keys,
so this name cannot collide with the cached value living under the identical string.

> `handle.publish(&channel, r#"{"userId":7}"#).await;`

After `subscribe` has returned, the server has acknowledged the SUBSCRIBE, so this
publish cannot arrive before the subscription exists. That ordering is the whole
reason the fanout's reconnect loop can resubscribe without a handshake of its own.

### `async fn a_publish_on_another_channel_reaches_nobody_here()`

> `let handle = live_cache().await;`

One channel per subscription, and the fanout depends on it: every instance receives
every message on `ws:v1:push` and drops what it cannot deliver (§11.2), which is only
an argument about *volume* if the channel filter itself is exact.

### `async fn a_subscribed_connection_answers_a_ping_and_its_pong_is_not_a_message()`

> `let handle = live_cache().await;`

The property `RedisFanout`'s subscriber detects a half-open connection with, pinned
against a real server rather than read off the vendored source alone: a subscribed
connection accepts PING, the reply comes back through the *sink* — `handle_message`
routes `b"pong"` to the in-flight request — and the stream is left carrying messages
only. If either half of that stopped being true, the subscriber would either treat a
live connection as dead every idle period or read a pong as a fanout payload.

### `async fn the_publish_swallows_an_unreachable_cache()`

> `let settings = redis_settings("redis://127.0.0.1:1/", 1);`

Criterion 16's log-and-nothing-else half, at the point the failure is detected. There
is no value to assert on — `publish` returns `()`, which *is* the assertion — so
completing without a panic is the whole test, exactly as its two fail-open neighbours
above are. What must not happen is an `Err` reaching `IRealtimePush`, whose methods
have nowhere to put one (§7).

### `async fn subscribing_to_an_unreachable_cache_is_an_error_the_caller_can_retry()`

> `let settings = redis_settings("redis://127.0.0.1:1/", 1);`

The opposite posture on the same outage, and the reason the two signatures differ
(D37): the subscriber task has something to do about this — back off and try again
(§11.3) — so it must be handed the failure rather than have it logged away.

### `fn the_subscribe_timeout_names_its_setting_and_carries_no_secret()`

> `let rendered = format!("{}", subscribe_timed_out());`

The same assertion `url_rejected` carries, for the same reason: this value is written
to a log line by the subscriber's reconnect path, so everything in it has to be fixed
text from this repository (security §1, §2 [HARD]).

### `fn namespace_of_drops_the_final_segment_and_never_a_subject()`

--- namespace_of: logs where, never what --------------------------------------

> `let with_subject = format!("i18n:{CREDENTIAL}@example.com:res:en");`

The security half of the two methods above (security §2 [HARD]): what reaches a `WARN`
line is the literal namespace, never the segment a caller interpolated. The `{code}` in
`i18n:v1:res:{code}` comes from an unauthenticated path parameter, so if it could reach
a log line a visitor could write into the log.
An address-shaped subject in a *non-final* segment, which is what the charset check
exists for: `@` and `.` appear in no literal namespace this codebase writes. A purely
alphanumeric subject in that position would be indistinguishable from a literal and is
not claimed to be caught — hence the standing rule that the variable part goes last.

> `let cases: [(&str, &str); 6] = [`

(key, expected namespace).

> `("i18n:v1:res:en", "i18n:v1:res:"),`

The catalogue key: the validated language code is the final segment and is dropped.

> `("i18n:v1:langs", "i18n:v1:"),`

The language-list key has no variable part at all; the rule is uniform anyway, so
the literal tail goes too and the two namespaces stay distinguishable.

> `("rlf:acct:person@example.com", "rlf:acct:"),`

The limiter's key space, for the shape rather than because it calls these methods:
the email is the final segment, so the namespace is the dimension and nothing else.

> `(&with_subject, "[unloggable]"),`

A subject in a *non-final* segment: the prefix carries `@`, which no literal
namespace here does, so nothing is logged rather than half an address.

> `("langs", "[unloggable]"),`

No separator: the whole string is one caller-chosen segment, so none of it is
vouched for.

> `("i18n:%0aINJECTED:res:en", "[unloggable]"),`

A percent-encoded control character, the shape §11's validation rejects at the
boundary — pinned here too, because this extractor must not be the thing that
relies on that validation having run.

### `fn namespace_of_never_returns_the_final_segment_of_any_key()`

> `let keys = [`

The property behind the table above, asserted as a property: for every key shape this
slice can produce, the part after the last `:` is absent from what is logged. A future
edit that widened the extractor to "the whole key when it looks safe" would fail here
rather than in review.

### `async fn connect_rejects_an_unparseable_url_without_repeating_it()`

--- connect: a rejected URL is sanitised, not repeated -----------------------

> `let url = format!("redis://user:{SECRET_PASSWORD}@localhost:notaport");`

This passes `RedisSettings::validate()` (non-empty, `redis://` scheme) but the
redis client cannot parse it: `notaport` is not a valid port, so the `url` crate
rejects it and `Client::open` returns `Err`, which `connect` maps to the fixed,
sanitized `url_rejected()` message rather than the library's own text.

> `let error = match RedisHandle::connect(&settings).await {`

`RedisHandle` implements no `Debug`, so `expect_err` (which needs `T: Debug`) is
not available; match by hand instead.

### `fn host_of_extracts_the_host_and_never_a_credential()`

--- host_of: extracts the host, never a credential --------------------------

> `let with_credentials = format!("redis://user:{CREDENTIAL}@host:6379");`

A URL carrying credentials, kept in a local so the case table below holds only
`&str`. The password is the distinct `CREDENTIAL` sentinel so its absence from
the extracted host is a real check, not a coincidence.

> `let cases: [(&str, &str); 4] = [`

(url, expected host). `host_of` is log-only: it must yield the host and never a
fragment of a credential — this is the security §1/§2 guard that the boot-failure
log line cannot leak a password.

> `("this is not a url", "unknown"),`

No `://` separator: `host_of` fails soft to "unknown" rather than returning a
fragment of a string it could not make sense of.

### `fn url_rejected_names_the_setting_and_carries_no_secret()`

--- url_rejected: the sanitised boot-config error ---------------------------

> `let rendered = everything_rendered(&url_rejected());`

The connect error path funnels every parse failure through this one value, so its
properties are asserted directly too: it names the variable an operator sets and
carries neither a URL nor a password (technical-spec §4, security.md §1).
