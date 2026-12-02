# `src/utilities/realtime/registry.rs`

[`ConnectionRegistry`] is an implementation of [`IRealtimePush`] (D15): the trait is in
`src/core/utilities/realtime.rs`, this is the local impl, and the `Arc<dyn IRealtimePush>` `AppState`
holds with a `FromRef` is [`RedisFanout`](crate::utilities::realtime::RedisFanout) — which wraps this
registry, delivers through it first, and then publishes for the other replicas (§11.1). So a
push reaches this file through the fanout rather than from the state directly, and this file
neither knows nor cares: the fanout calls the same trait method any other caller would. It
holds no `DatabaseConnection` and no `DatabaseTransaction` — nothing here reads or writes a row
at all (CLAUDE rule 7, code-style §7 \[HARD\]).

## Account-keyed, holding many connections per account

Not one connection per account. A person has a laptop, a phone and a second tab, and a
registry that holds one connection per account has silently decided that opening the app
somewhere signs it out everywhere. The reference implementation's
`static List<string> ConnectedUsers` is a per-user list with duplicates and no handles at
all — the shape you get when the only operation is a broadcast, and not usable for a
targeted send.

Each connection therefore carries a **process-unique id** ([`ConnectionHandle::connection_id`]),
so [`ConnectionRegistry::deregister`] removes *that* connection rather than "one of this
account's". `ConnectedUsers.Remove(userId)` in the reference removes the first matching
entry, which is correct only because its entries are indistinguishable; with handles it
would be a bug, and that is the whole reason the id exists.

## A plain `std::sync::Mutex`, and every operation synchronous

Register, deregister, count and deliver all complete **without awaiting**: delivery is a
non-blocking [`try_send`](tokio::sync::mpsc::Sender::try_send) into each connection's
bounded channel. So the lock is never held across an `.await` — code-style §6's rule — and
it is satisfied **by construction rather than by discipline**: there is no `.await` anywhere
inside this file to hold it across, and the two `async fn`s the trait requires are one-line
wrappers over synchronous methods precisely so that stays true when somebody edits them. The
`async` is a shape the trait needs for `Arc<dyn _>` and `mockall`, not work that suspends.

*Rejected: [`tokio::sync::RwLock`].* The reflex choice, and wrong here:
an async lock exists for a critical section that awaits, and this one cannot. Taking it would
add a suspension point to every push, make the "no lock across an await" rule a thing to
*remember* rather than a thing the code cannot express, and buy nothing — the critical
section is a hash lookup and a handful of `try_send`s.

*Rejected: a concurrent-map crate.* A new dependency, a supply-chain review and a second way
to think about this map, for a lock held for microseconds.

*The condition under which either wins:* a **measured** contention problem. Phase 4's
load-test box is that instrument, and **it has run**: a capacity run on **2026-09-22**
(commit `845a1a3`, verdict `CAPACITY RUN · passed`, no findings) held **10,000 concurrent
connections** on one instance at the committed defaults for one full 900 s token lifetime,
including the synchronised expiry wave that closes and reconnects every one of them. Across
that wave the canary probes saw a **p99 of 0.61 ms against a quiet p99 of 0.28 ms** — far
under the trigger, which wanted ten times quiet (2.8 ms) *and* the 50 ms push budget, in an
unsaturated window. The record is the dated amendment in
`.agent-os/specs/2026-09-22-realtime-load-test/technical-spec.md`
(`## Amendment — 2026-09-22: recorded run`).

**The other half is still a judgement, and it is the larger half.** The population was back
0.40 s after the first close and the probes fire every 100 ms, so that wave figure rests on
**four samples**. What was shown is that this lock is *not shown to be a problem* at
N = 10,000 — which is not the sentence *shown not to be a problem*, and the difference is the
whole of it. Nothing was measured above that N, under any other traffic shape, or with the
sample count that would make 0.61 ms a distribution rather than an anecdote; a run wanting a
real number here needs a faster probe cadence, not a bigger population. So a lock-free map
would still be a guess dressed as an optimisation — a better-informed guess now, and nothing
more than that.

## The two bounds

**Per account, per instance** — [`ConnectionRegistry::register`] refuses the connection over
`realtime.max_connections_per_user` with [`AppError::RateLimited`] and leaves every existing
one untouched (§8, criterion 12).

**Per connection** — [`OUTBOUND_QUEUE_DEPTH`] messages, and a client that falls behind it is
disconnected rather than having its message dropped (§9.3, criteria 22–24).

Both are explained where they are enforced.

## What this module is not

It is **this instance's** map and nothing else: an account connected to another replica is,
from here, an account with no connections. The cross-instance hop is
[`fanout`](crate::utilities::realtime::fanout)'s (§11) and the per-connection task that consumes a
[`ConnectionHandle`] is [`socket`](crate::utilities::realtime::socket)'s (§9, §10); both exist now, and
this module still works without knowing anything about either — which is the layering the
module doc in `mod.rs` describes and the reason the tests here need neither a socket nor a
Redis.

## `const OUTBOUND_QUEUE_DEPTH: usize = 32;`

**The number is a guess, and is named as one.** The reasoning behind it is only that a client
thirty-two messages behind is not catching up, which is an intuition rather than a
measurement.

**Phase 4's load-test box has run, and what it measured is the mechanism rather than the
number.** The capacity run of **2026-09-22** (commit `845a1a3`, 10,000 connections, committed
defaults) walked a doubling burst at a single connection on both delivery paths: **32 absorbed
and 64 closed the connection with `4003`, identically on the local and the cross-instance
path**, putting the true boundary in **(32, 64]**. The record is the dated amendment in
`.agent-os/specs/2026-09-22-realtime-load-test/technical-spec.md`
(`## Amendment — 2026-09-22: recorded run`).

That interval is **partly arithmetic**, and reading it as a discovery would overstate it: the
channel is this depth plus [`CLOSE_RESERVE`], so 32 fitting a queue nothing has drained and
the 33rd message being refused is true by construction. The run confirms this file enforces
the depth it documents, on both paths — worth having, and not a measurement of capacity.

**Whether 32 is the right depth is still a judgement**, and the run did not touch it: it
burst into a queue with no reader draining it, which is not the shape that decides the
question. That needs a client falling behind a real push rate, and this product does not have
one yet — so the intuition in the first paragraph is still carrying the constant.

It is a constant and not configuration deliberately (§9.2): nothing about a *deployment*
changes the right answer, and a configuration key for a value nobody tunes is a key somebody
eventually sets wrong.

## `const CLOSE_RESERVE: usize = 1;`

The channel is created one slot larger than the queue depth, and a *message* is refused once
the free capacity has fallen to this reserve — so the [`Outbound::Close`] that follows an
overflow can never itself be refused for want of room. Without it, "the connection is closed
with `4003`" would be a claim the mechanism could not keep: the queue that is too full for
the message is exactly as full for the close that explains it, and the client would get a
silently dropped socket instead of the code that tells it to resynchronise.

One slot is enough because every send happens under the registry's lock and a connection is
removed from the map in the same critical section that sends its close, so no second close
can be queued behind the first.

## `pub enum Outbound`

**One type on one channel is what makes `send_to_user` then `disconnect_user` arrive in that
order** (§7, criterion 26). A close signalled beside the queue would race the messages
already sitting in it, and the one production caller — a password reset — depends on the
client learning *why* it is being disconnected before the transport goes away. Two variants
of one enum cannot race each other: they are the same FIFO.

Consumed by the per-connection task in `socket.rs` (§9), which writes a
[`Message`](Outbound::Message) as a text frame and treats a [`Close`](Outbound::Close) as
terminal — write the frame, deregister, exit.

## `pub struct ConnectionHandle`

Returned by [`ConnectionRegistry::register`] and consumed by the per-connection task in
`socket.rs` (§9), which selects over [`recv`](ConnectionHandle::recv) alongside inbound
frames, the heartbeat tick, the token deadline and the shutdown watch.

It carries exactly what that task needs and nothing else: the receiver, and the two ids that
identify this connection to [`ConnectionRegistry::deregister`]. The account id is on the
handle rather than left to the caller to remember so that a task cannot deregister the right
connection id against the wrong account — which would silently leak this entry and evict
nothing.

**Dropping this handle does not deregister the connection.** Deregistration is the socket
task's own responsibility on every exit path (§6, criterion 11), because the registry cannot
distinguish "the task exited" from "the handle moved". A `Drop` impl that called back into
the registry would need the `Arc` here and would fire on a move into a task, so the explicit
call is both simpler and the one the criterion is written against.

## `impl ConnectionHandle`

### `pub fn connection_id(&self) -> u64`

Unique within the process and not across a restart or across replicas, which is all the
uses need: it exists so [`ConnectionRegistry::deregister`] removes *this* entry rather
than an indistinguishable sibling, and both ends of that are inside one process.

### `pub async fn recv(&mut self) -> Option<Outbound>`

`None` means the registry has dropped its sender: either the connection was evicted for
backpressure — in which case an [`Outbound::Close`] carrying
[`CLOSE_CLIENT_TOO_SLOW`] is already queued ahead of it and will be
returned first — or the whole registry has been dropped. Either way the task's answer is
the same: stop.

**Cancel-safe**, because [`mpsc::Receiver::recv`] is: no item is lost if this future is
dropped in a `tokio::select!` arm that another branch won. The socket task's select loop
depends on that.

## `impl Connection`

### `fn offer(&self, message: &RealtimeMessage) -> bool`

`false` means one of two things and treats them identically: the queue has filled to its
[`CLOSE_RESERVE`] (the client is behind), or the receiver is gone (the socket task has
already exited without deregistering). Both leave a connection that cannot be delivered
to, and the caller's response to both is to close it and remove it.

The capacity check is what reserves the close slot: `capacity()` is the channel's *free*
permits, so refusing at `<= CLOSE_RESERVE` keeps one for [`Connection::close`]. Under the
registry's lock this is exact — every send is the lock holder's, and free capacity can
only grow concurrently, as the socket task drains.

### `fn close(&self, code: CloseCode)`

The result is discarded because there is nothing to do with it and nothing to report: the
only way this fails is a receiver that has already gone, which is a connection that is
already closed. The reserved slot is what rules out the other failure — a full queue —
so this cannot be the place a close is lost while a socket stays open.

## `pub struct ConnectionRegistry`

Constructed once at boot, as an `Arc`, and handed to the
[`RedisFanout`](crate::utilities::realtime::RedisFanout) that `AppState` holds as its
`Arc<dyn IRealtimePush>` (D15, D20) — an `Arc` because `register` is called on the concrete
type and the trait does not expose it. See the module doc for the shape and for the two
rejected alternatives to the mutex.

### `next_connection_id: AtomicU64,`

`Relaxed` is sufficient and is not a micro-optimisation: `fetch_add` is atomic whatever
the ordering, uniqueness is all that is required of these ids, and nothing orders any
other memory against them. Every use of an id is already inside the mutex's critical
section, which provides the ordering that matters.

## `impl ConnectionRegistry`

### `pub fn new(settings: &RealtimeSettings) -> Self`

Takes `&RealtimeSettings` rather than a bare number so the call site names where the cap
comes from, and rather than an `Arc<Settings>` so this type holds nothing it does not
use — the heartbeat interval and the shutdown grace belong to `socket.rs` and the drain,
not here.

The cap is validated non-zero at boot (`validate_realtime`), so the conversion below
cannot produce a registry that refuses every connection. `unwrap_or(usize::MAX)` is the
total conversion for a `u32` into a `usize` — infallible on every target this builds
for, and a saturating cap rather than a panic on a hypothetical one (CLAUDE rule 1).

### `pub fn register(&self, user_id: i64) -> Result<ConnectionHandle, AppError>`

On success the connection is live *immediately*: a push racing this call either finds it
and delivers, or does not and does not — there is no window in which the handle exists
and the registry does not know about it.

The caller — the upgrade handler (§2, §8) — must hand the returned [`ConnectionHandle`]
to a task that deregisters on every exit path, or this entry holds a cap slot until the
process ends. Criterion 11 is written against that outcome rather than the mechanism.

#### It first prunes entries whose handle is gone, and that is not housekeeping

The sentence above has one failure mode the upgrade route cannot fully close.
`WebSocketUpgrade::on_upgrade` **does not run its callback if the upgrade itself
fails** — the closure is dropped instead (`axum-0.8.9/src/extract/ws.rs:359-377`: the
spawned task matches on the `OnUpgrade` future and `return`s on `Err` without calling
it). Registration happens *before* the handshake, so the refusal can be a 429 (§8), so
a failed upgrade drops a handle that no task ever deregistered. `deliver` would notice
the gone receiver — but only when something pushes to that account, and on an account
nobody pushes to, nothing ever does. Enough of those and the account is locked out at
the cap with no live socket at all.

So the count is taken after dropping entries whose [`ConnectionHandle`] has been
dropped, which `mpsc::Sender::is_closed` answers in O(1) without touching the channel.
A live socket task holds its handle for its whole life, so this can never remove one:
the receiver is gone only when the task has ended or never began. It self-heals exactly
when it matters — at the next connect attempt by the affected account — and costs a
bounded scan of one account's vector on a path that already takes the lock.

It is a backstop and not the primary mechanism: the socket task still deregisters on
every exit path, and the upgrade route also deregisters from `on_failed_upgrade` so a
failed handshake frees its slot immediately rather than at the next attempt. This
catches whatever those two miss.

> `let emptied = match live.get_mut(&user_id) {`

Drop this account's abandoned entries before counting (see the doc comment). An
`is_closed()` per entry, on a vector bounded by the cap, only for the account
connecting — this is not a sweep of the map.

> `if live.get(&user_id).map_or(0, Vec::len) >= self.max_connections_per_user {`

Read the count without `entry(…).or_default()`, so a refusal leaves no empty vector
behind for an account that is not connected.

### `pub fn deregister(&self, user_id: i64, connection_id: u64)`

**Idempotent, and that is load-bearing rather than incidental.** The socket task calls
this on every exit path, and one of those paths is a connection the registry has already
removed itself — a backpressure eviction (§9.3) or a
[`disconnect_user`](IRealtimePush::disconnect_user). A second call for an id that is gone
does nothing, so the task does not have to know which of them ended it.

An account whose last connection is removed loses its map entry entirely, so the map is
bounded by the number of *currently* connected accounts.

### `pub fn local_connection_count(&self, user_id: i64) -> usize`

Per instance, like everything else here: N replicas admit N × cap connections for one
account, and this number is one replica's share. The cap is enforced against this same
number, so the two agree by construction.

### `fn deliver_locally(&self, user_id: i64, message: &RealtimeMessage)`

The synchronous half of [`IRealtimePush::send_to_user`], and the reason that method can
promise not to suspend. A no-op for an account with no live connection (criterion 10):
nothing is queued for later delivery, nothing is logged at error level, and the common
case — almost every account, almost all of the time — costs one hash lookup.

#### Backpressure: the connection is dropped, not the message (§9.3)

A connection whose free capacity has fallen to [`CLOSE_RESERVE`] is sent
[`CLOSE_CLIENT_TOO_SLOW`] and removed here, in the same critical section (criteria
22–24). The three options, and why two lose:

- **Block until there is room.** The caller is a service on a request path or the single
  fanout task, so blocking means one client with a stalled TCP window can stall a handler
  — or, through the fanout task, every push to every account on this instance.
  Head-of-line blocking on a shared task is the outage this whole design avoids, and it
  is why delivery is `try_send` and never `send`.
- **Drop the message, keep the connection.** Cheap, and the wrong *shape* of failure: the
  client has missed something and has no way to discover that it did. Its view is quietly
  wrong until something else happens to correct it, which for Phase 5's domain events
  might be never.
- **Drop the connection.** Chosen. It converts an invisible inconsistency into a visible,
  recoverable event — the client sees `4003`, reconnects, and refetches — and a reconnect
  is a resynchronisation point this design already has, so using it is free.

*The condition under which "drop the message" wins:* a message type that is explicitly
lossy — a cursor position, a typing indicator, a metric — where a gap means nothing. That
is a per-type property and the envelope has room for it; nothing today has one.

An eviction is logged at WARN with the account and connection ids and **no payload**
(§16): the message is the client's, and what an operator needs is that a client was
dropped and which one.

### `fn close_locally(&self, user_id: i64, code: CloseCode)`

The synchronous half of [`IRealtimePush::disconnect_user`]. The close goes **behind**
anything already queued, which is the ordering §7 built one channel to guarantee: a
`send_to_user` immediately before this one is written to the socket first (criterion 26).

The entries are removed here rather than waiting for each socket task to deregister, so
the cap slots are free the moment the close is queued rather than whenever the tasks get
round to exiting. The tasks still call [`deregister`](ConnectionRegistry::deregister) on
their way out; it is idempotent for exactly this reason.

A no-op for an account with no live connection.

### `fn lock(&self) -> MutexGuard<'_, HashMap<i64, Vec<Connection>>>`

**Poisoning is recovered, never propagated, and never unwrapped** (CLAUDE rule 1): this
registry is reachable from a handler — the upgrade route calls
[`register`](ConnectionRegistry::register) — and from a service, so unwrapping the
[`LockResult`](std::sync::LockResult) here would be a production panic on a path a request
can reach, and one panic anywhere would poison the lock for the life of the process and
turn every subsequent upgrade and every subsequent push into another panic.

Recovery is sound here because the guarded value cannot be left *logically* corrupt by a
panic. It is a map of ids to channel senders, and every mutation is a whole operation on
it — a push, a `retain`, a `remove`. The worst a panic mid-`retain` could leave is a
vector from which some evicted connections have not yet been removed, which is a set of
entries whose sends will fail and be evicted on the next push: self-correcting, and
strictly better than refusing to serve any socket ever again.

The same idiom the test harness uses for its capture sinks, for the same reason.

## `impl IRealtimePush for ConnectionRegistry`

That is a property of **this** impl, not of the trait: the implementation `AppState` holds
wraps this one and awaits a Redis `PUBLISH` afterwards
([`RedisFanout`](crate::utilities::realtime::RedisFanout), §11.1), which is why the trait's own doc tells
callers not to assume a push returns without suspending.

## `mod tests;`

### `async fn a_push_reaches_all_three_of_an_accounts_live_connections_once_each()`

> `let registry = a_registry();`

Criterion 9. Three connections, one account, one push: each gets exactly one copy —
not one of them, and not three copies to one.

### `async fn a_push_to_a_connection_of_another_account_reaches_nobody_elses()`

> `let registry = a_registry();`

Criterion 8's registry half: the map is keyed by account, so two accounts' sockets
never see each other's messages. The binding to a *verified* subject is the upgrade
route's (§4); what is assertable here is that the key is honoured.

### `async fn a_push_to_an_account_with_no_live_connection_is_a_no_op()`

> `let registry = a_registry();`

Criterion 10. It does not error — there is no `Result` to carry one — it does not
panic, and it queues nothing for later delivery: registering *after* the push finds an
empty queue, which is what "no store-and-forward" means operationally.

### `async fn deregistration_removes_that_connection_and_leaves_the_accounts_others()`

> `let registry = a_registry();`

Criterion 11. The id is the whole point: `deregister` takes one, so it removes *that*
entry rather than an arbitrary one of the account's.

### `fn deregistering_the_last_connection_leaves_no_entry_behind()`

> `let registry = a_registry();`

The bound on the map itself: an account with no connections holds no key, so the map
is the size of the connected population rather than of everyone who has ever
connected. Nothing else prunes it, and it lives as long as the process.

### `fn deregistering_an_id_that_is_already_gone_does_nothing()`

> `let registry = a_registry();`

Idempotence, which the socket task depends on: it deregisters on every exit path, and
one of those paths is a connection the registry already removed itself.

### `async fn an_account_at_the_cap_is_refused_and_its_existing_connections_are_untouched()`

> `let registry = ConnectionRegistry::new(&settings_capped_at(2));`

Criterion 12. The refusal is 429 via `AppError::RateLimited` (§8), and — the half that
is easy to get wrong — *nothing* happens to the connections already open: none is
evicted, none is sent a close frame, and all of them still receive.

### `fn the_cap_is_per_account_and_not_per_instance()`

> `let registry = ConnectionRegistry::new(&settings_capped_at(1));`

A second account is not affected by the first one filling its allowance. Stated as its
own test because "capped per user" (security.md §9 [HARD]) is the clause, and a cap
that was accidentally global would still pass criterion 12.

### `fn a_slot_freed_by_a_close_admits_the_next_connection()`

> `let registry = ConnectionRegistry::new(&settings_capped_at(2));`

Criterion 13. The cap is a concurrency bound, not a lockout — which is the property
that makes "refuse rather than evict" (§8) survivable for a client on a bad network.

### `fn a_handle_dropped_without_deregistering_does_not_hold_a_cap_slot()`

> `let registry = ConnectionRegistry::new(&settings_capped_at(1));`

The `on_upgrade`-never-ran hole (`axum-0.8.9/src/extract/ws.rs:359-377`), reproduced
exactly as it happens: the route registers, the handshake fails, the closure holding
the handle is dropped, and nothing ever calls `deregister`. Without the prune in
`register` the account is locked out at the cap for the life of the process while
holding no live socket at all — and because nothing pushes to an idle account, the
eviction in `deliver` never fires either.

### `fn the_prune_frees_only_the_abandoned_slot_and_leaves_live_connections_alone()`

> `let registry = ConnectionRegistry::new(&settings_capped_at(2));`

The other half, and the one that would catch a prune written too broadly: a live
connection's sender is not closed, so it must survive the scan and keep counting
against the cap. Cap 2, one live and one abandoned — the next connect fills the slot
the abandoned one held, and the one after it is still refused.

### `async fn a_push_to_a_connection_with_a_full_queue_does_not_block_the_caller()`

> `let registry = a_registry();`

Criterion 22, asserted against a clock rather than by inspection: the point is that
`try_send` cannot wait, and only a measurement distinguishes that from a `send` that
happened to have room. The bound is loose on purpose — a blocking implementation would
never return here at all, since nothing is draining this queue.

### `async fn a_connection_that_overflows_is_closed_with_4003_and_removed_from_the_registry()`

> `let registry = a_registry();`

Criterion 23. Two halves, and both matter: the client is *told* (4003, so it knows to
resynchronise), and the entry is gone (so the cap slot is free and no later push finds
a dead connection). The message that overflowed is not delivered — that is the trade
§9.3 takes deliberately, and the close is what makes it discoverable.

### `async fn a_slow_connection_being_dropped_does_not_affect_any_other()`

> `let registry = a_registry();`

Criterion 24. The eviction is per connection, not per account and not per instance: a
sibling on the same account and a connection on a different account both stay open and
keep receiving. This is the assertion that a `retain` over the wrong scope — or a
`remove(&user_id)` on overflow — would fail.

> `let _ = drain(&mut sibling);`

The sibling keeps up, exactly as a healthy client does — otherwise it would
overflow alongside the stalled one and the test would prove nothing.

### `async fn a_message_then_a_close_arrive_in_that_order_on_one_queue()`

> `let registry = a_registry();`

Criterion 26's mechanism, at this tier: `send_to_user` then `disconnect_user` is a
message followed by a close on one FIFO, so the ordering holds by construction rather
than by timing. The router tier asserts what a real client reads (task 12); this
asserts that there is one queue for both, which is what makes that possible.

### `async fn a_disconnect_closes_every_connection_of_that_account_and_frees_their_slots()`

> `let registry = ConnectionRegistry::new(&settings_capped_at(2));`

The revocation half of §7: a password reset must reach *every* socket the account
holds, or the shipped "every session was signed out" is false for whichever tab it
missed. The slots are free immediately rather than when each task notices.

### `fn connection_ids_are_unique_across_accounts_and_across_reuse()`

> `let registry = a_registry();`

Why the id is process-wide rather than per account: it is the value a socket task
carries and hands back, and a per-account counter would repeat after a deregistration
— so a stale task could deregister its successor.

### `async fn a_connection_whose_task_has_gone_is_evicted_on_the_next_push()`

> `let registry = ConnectionRegistry::new(&settings_capped_at(1));`

The other reason `offer` can fail: the receiver was dropped without a deregistration.
It should not happen — the socket task deregisters on every exit path (§6) — and if it
does, the next push cleans up rather than leaving an entry holding a cap slot forever.

### `fn a_poisoned_lock_is_recovered_rather_than_propagated()`

> `let registry = std::sync::Arc::new(a_registry());`

CLAUDE rule 1 in its least obvious form. This registry is reachable from a handler, so
an `.unwrap()` on the guard would turn one panic anywhere into a panic on every
upgrade and every push for the life of the process. Poisoning the lock deliberately
and then using the registry is the only way to assert that it does not.
