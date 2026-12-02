# `src/utilities/realtime/socket.rs`

[`run`] is what the upgrade route hands a socket to once the token has been verified and
the connection registered. It owns the socket for the whole of its life, and it is the
only thing that writes to it.

## The five things it waits on

1. **Inbound frames** — read, size-checked, and otherwise discarded (§5): there is no
   client-to-server contract in this slice. Any inbound frame counts as liveness.
2. **The outbound queue** — [`ConnectionHandle::recv`], the registry's end of the FIFO
   that carries both messages and the close that ends the connection (§7).
3. **The heartbeat tick** — `realtime.heartbeat_interval_secs`, a server-initiated ping
   (§9.1).
4. **The token deadline** — the socket does not outlive the access token that opened it
   (§10).
5. **The shutdown watch** — flipped before `axum::serve` returns, so close frames are
   written concurrently with the HTTP drain (§14).

Every one of them is cancel-safe, which is what makes a `select!` over them correct
rather than merely convenient: [`ConnectionHandle::recv`] wraps
[`mpsc::Receiver::recv`](tokio::sync::mpsc::Receiver::recv);
[`Interval::tick`](tokio::time::Interval::tick) and [`Sleep`](tokio::time::Sleep) hold
their state in the timer, not the future; [`Receiver::changed`](tokio::sync::watch::Receiver::changed)
is documented cancel-safe (`tokio-1.53.1/src/sync/watch.rs:789`); and
[`WebSocket::recv`] is `self.next()` over a `poll_next` that reads straight out of the
owned `WebSocketStream` (`axum-0.8.9/src/extract/ws.rs:555` and `:583`), so a dropped
read future holds no half-read frame — the buffering is all in the socket.

## The nine exit paths, and the one deregistration

Criterion 11 is asserted as an outcome — *the registry entry is gone* — for a client
close, a network death, a heartbeat reap, a backpressure kill and a shutdown, because a
test that checked only the tidy path would pass against a task that leaks on four of the
five. Enumerated here so the count is checkable rather than believed:

| # | Ending | Reached by | Close frame |
|---|---|---|---|
| 1 | [`Ending::ClientClosed`] | the peer sent a close frame | none — the transport queued the reply and [`run`] reads once more to flush it |
| 2 | [`Ending::Transport`] | a read error, the stream ending, or **any failed write** | none — the socket is gone |
| 3 | [`Ending::FrameTooBig`] | an inbound non-control frame over [`MAX_INBOUND_FRAME_BYTES`] | `1009` |
| 4 | [`Ending::Queued`] | the registry queued an [`Outbound::Close`] — `4001` from a password reset (§7), `4003` from backpressure (§9.3) | the queued code |
| 5 | [`Ending::QueueClosed`] | the registry dropped this connection's sender without queueing a close | none |
| 6 | [`Ending::HeartbeatMissed`] | [`MISSED_BEATS_BEFORE_REAP`] pings unanswered | none — a peer that ignored two pings will not read one |
| 7 | [`Ending::TokenExpired`] | the access token's `exp` passed (§10) | `4002` |
| 8 | [`Ending::GoingAway`] | the shutdown watch flipped (§14) | `1001` |
| 9 | [`Ending::GoingAway`] | the shutdown watch's sender was dropped, or was **already** flipped when this task started | `1001` |

Nine paths, **one** `deregister` call: [`pump`] can only leave the loop by returning an
[`Ending`], and [`run`] deregisters after it returns, unconditionally, before it writes
anything else. So "deregisters on every exit path" is a property of the control flow
rather than a checklist somebody has to keep complete — a tenth ending is a new variant,
and it deregisters because there is nowhere else for it to go. The registry removes
entries itself on backpressure eviction and on `disconnect_user`, so this call is a
backstop as often as it is the remover; [`ConnectionRegistry::deregister`] is idempotent
for exactly that reason (§6).

## Two claims about axum, verified against the vendored source

§9.1's heartbeat rests on both, and §19 risk 5 requires them checked rather than
remembered. Against `axum 0.8.9` / `tokio-tungstenite 0.29.0` / `tungstenite 0.29.0` as
locked in `Cargo.lock`:

- **An inbound `Ping` is answered automatically.** `tungstenite-0.29.0/src/protocol/mod.rs:668-674`
  queues the reply on receipt — `OpCtl::Ping => { … self.set_additional(Frame::pong(data.clone())) … }`
  — guarded by `self.state.is_active()`, so no pong is sent after a close. The queued
  frame is written by the *next* read: `:457` — `if self.additional_send.is_some() … match
  self.flush(stream)` at the top of `WebSocketContext::read`, whose doc at `:447` says
  "This function sends pong and close responses automatically". The async path reaches
  that same `read` through `tokio-tungstenite-0.29.0/src/lib.rs:303` (`cvt(s.read())` in
  `Stream::poll_next`). This loop always returns to reading, so "the next read" is
  immediate and the reply cannot be starved.
- **An inbound `Pong` is surfaced to the reader.** `tungstenite-0.29.0/src/protocol/mod.rs:676`
  returns `Ok(Some(Message::Pong(…)))`, and axum's `Message::from_tungstenite` maps it
  through at `axum-0.8.9/src/extract/ws.rs:834`. Only `ts::Message::Frame(_)` is dropped
  (`:842`), and `Stream::poll_next` (`:587`) returns everything `from_tungstenite`
  yields. So a `Pong` arrives at [`pump`]'s inbound arm like any other frame.

Both agree with §9.1. A third fact fell out of the reading and is **not** what §9.1
assumes: **an automatic reply is queued when a frame is read and written by the *next*
read.** `set_additional` stores it — `tungstenite-0.29.0/src/protocol/mod.rs:672` for the
pong, `:737` for the close — and only the flush at the top of the following `read`
(`:457`) puts it on the wire.

For a pong that costs nothing here, because this loop always returns to reading (see "why
not `split`" below). For the **close reply it is the difference between a clean closure and
a `1006`**: a task that returned on `Message::Close` and dropped the socket would discard
the queued reply, since nothing in `axum`, `tokio-tungstenite` or `tungstenite` flushes on
`Drop`, and a peer that closed politely would see a bare TCP FIN for the close it began.
Nor can the reply be written by hand — `write` refuses with `SendAfterClosing` once the
state is `ClosedByPeer` (`:499`). So [`run`] does one more **bounded** read on that ending,
which flushes the reply and then returns `None` at once. axum's "axum will automatically
respond with a close frame" (`axum-0.8.9/src/extract/ws.rs:806`) is true of a loop that
keeps reading, and this is what keeps it true of one that has decided to stop.

## Why this is one task and not `StreamExt::split`

§11.3. Splitting the socket into a sink and a stream driven by two tasks is the reflex
shape, and it costs the thing this module exists to make checkable: with two tasks there
are two places a connection can end, they must agree on which one deregisters, and the
nine paths above become nine paths **times** the question of what the other half was
doing. One task holds the exit paths in one place, needs no synchronisation between the
halves, and needs no `futures-util` (which is a dev-dependency at the time of writing —
the fanout moves it, and this module deliberately does not need it moved).

The cost is real and is worth naming: writes and reads are interleaved, so a write that
blocks stops this task reading — including reading the pongs its own heartbeat asked
for. That is survivable because every write here is bounded: a message is one frame from
a queue that is only [`OUTBOUND_QUEUE_DEPTH`](super::registry) items deep before the
registry evicts the connection, and the final close is bounded by
[`CLOSE_WRITE_TIMEOUT`].

## CLAUDE rule 1 applies to every branch here

§19 risk 2 names this file as the easiest place in the slice to get it wrong: the task is
spawned by a handler, so it is **reachable from one**, and an unwrapped result on a
disconnect path is a production panic that a disconnecting peer can trigger. There is no
`unwrap`, `expect`, `panic`, indexing or unchecked arithmetic below, including on the paths
only a vanishing client reaches. A send on a socket the peer has abandoned is an ordinary
outcome and is treated as one.

## Discretion (§16)

This task never holds a token — it holds a *deadline*, computed from `exp` at the
upgrade, which is a number of seconds and not a credential. Every log line's every field
is fixed text, an account id, a connection id or a close code: no payload, no close reason
a peer supplied, and nothing that could carry one.

## `const MISSED_BEATS_BEFORE_REAP: u32 = 2;`

A constant rather than configuration, like the other three numbers §9.2 fixes: nothing
about a *deployment* changes the right answer, and a key nobody tunes is a key somebody
eventually sets wrong.

**Two, so a connection is dead within `interval × (misses + 1)`** — about ninety seconds
at the default thirty. One miss is too twitchy on a mobile network, where a single tick
can be swallowed by a handover; three is three minutes of a stale entry holding a slot
against the per-account cap, which is the interaction §19 risk 6 warns about. The
arithmetic is worth following once: the first tick pings and counts a miss, the second
pings and counts a second, and the third finds the budget spent and ends the connection —
so the reap lands on the third tick, not the second.

## `const MAX_INBOUND_FRAME_BYTES: usize = 16 * 1024;`

**The client sends nothing this slice reads** (§5), so the cap is not a message-size
limit for a contract that does not exist — it exists to bound what a peer can make this
process handle. A frame over it closes the connection with
[`CLOSE_MESSAGE_TOO_BIG`] rather than being discarded like every other inbound frame,
because a client sending frames this size is a client bug, and telling it so is more use
than silently reading and dropping megabytes forever.

**What it does not do, stated because the difference matters:** by the time a frame
reaches this task, tungstenite has already assembled it in memory. The bound on *that*
is the upgrade's, not this one's — `WebSocketUpgrade::max_message_size` defaults to 64 MiB
and `max_frame_size` to 16 MiB (`axum-0.8.9/src/extract/ws.rs:194` and `:200`). The
upgrade route (task 8) is where those are set; this constant is the close-code half of the
same rule and the two should agree.

## `const MAX_TOKEN_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);`

`access_ttl_secs` is 900, so a day is about ninety-six times the longest credential this
system mints and no honest socket ever reaches this clamp. It is here for the dishonest
and the mistaken: an `exp` decades or millennia out — a misconfigured issuer, a clock
skewed at signing time — would otherwise compute a deadline far enough ahead to risk
overflowing an [`Instant`] and would in any case make the socket immortal, which is the
exact thing §10 exists to prevent. Clamping fails in the safe direction: the client
reconnects with a fresh token, which is what it does every fifteen minutes anyway.

## `const CLOSE_WRITE_TIMEOUT: Duration = Duration::from_secs(2);`

[`WebSocket::send`] flushes, and a flush to a peer whose TCP window is full is a wait with
no upper bound. Without this, the last write of a connection could park a task — holding a
file descriptor and a write buffer — for as long as the process lives, which is the one
leak the exit-path discipline above would not catch, because the task has already left the
loop and no heartbeat is watching it any more.

Two seconds: far longer than a healthy peer needs for one 2-byte control frame, short
enough to sit inside the smallest sensible `shutdown_grace_secs` so a shutdown drain is
not extended by a client that has stopped reading (§14).

## `pub struct SocketLimits`

A struct rather than two positional parameters on [`run`] so the call site names both —
a `Duration` and an `i64` next to each other in an argument list is the shape of thing
that gets swapped in a refactor and compiles.

Built by the upgrade handler (task 8) from `settings.realtime` and the verified token's
`exp`. The `exp` is a number of seconds, **not** a credential: this task must never be
given a token, and taking the deadline as an integer is what makes that structural rather
than a rule to remember (§16, security.md §2 \[HARD\]).

## `impl SocketLimits`

### `pub fn new(realtime: &RealtimeSettings, token_expires_at: i64) -> Self`

Takes `&RealtimeSettings` rather than a bare number so the call site names where the
interval comes from, matching [`ConnectionRegistry::new`]'s signature for the cap.
`token_expires_at` is seconds since the Unix epoch — the `exp` claim `jwt::verify`
has already checked is in the future, though nothing here relies on that (see
[`token_lifetime`]).

### `fn token_deadline(&self, now: Instant) -> Instant`

Two clocks meet here, and each is used for the one thing it is good for: the wall
clock ([`Utc::now`]) to measure how much of the token's life is left, because `exp` is
a wall-clock value; and the monotonic clock ([`Instant`]) to sleep on, because a
deadline that moved when an operator corrected the system time would either fire
immediately or never. The conversion between them happens exactly once, here, at the
start of the connection.

`checked_add` because [`Instant`]'s `Add` panics on overflow and this file allows no
panics (CLAUDE rule 1). [`MAX_TOKEN_LIFETIME`] already makes that unreachable — a day
cannot overflow any platform's instant — so the fallback is only ever a formality, and
it falls back to *now*, which closes the socket at once rather than leaving it
immortal.

### `fn heartbeat_start(&self, now: Instant) -> Instant`

One interval and not *now*, for the reason spelled out at the [`interval_at`] call in
[`pump`]: a tick at zero spends a beat of the reap budget the instant the socket opens.

`checked_add` for the same reason as [`token_deadline`](Self::token_deadline) —
[`Instant`]'s `Add` panics on overflow and no path in this file may panic
(CLAUDE rule 1) — but here the input is genuinely unbounded, where the token
deadline's is clamped by [`MAX_TOKEN_LIFETIME`]. `heartbeat_interval_secs` is a `u64`
and `validate_realtime` refuses only zero, so an interval of a few hundred billion
years is a configuration an operator can write and the process boots on. That addition
would then panic **inside the spawned task**, after [`ConnectionRegistry::register`]
admitted the connection and before [`run`]'s single `deregister` — leaking the entry
and the cap slot it holds for the life of the process, which is the one exit the "nine
paths, one deregistration" argument above cannot account for.

The fallback is *now*, which fires the first tick immediately and costs one ping. Every
later deadline is [`Interval`](tokio::time::Interval)'s own `checked_add`
(`tokio-1.53.1/src/time/interval.rs:478`, falling back to `Instant::far_future`), so
nothing downstream of this can overflow either.

## `pub async fn run(`

The task the upgrade route spawns for every accepted socket, and the whole of what
happens after a 101. It reads and discards inbound frames, writes what the registry
queues, pings on a timer, closes when the token expires and closes when the process is
shutting down — and on every one of those, and on every failure of any of them, it
removes this connection from the registry (criterion 11; the nine paths are tabulated in
the module doc).

It returns `()` and never fails, because there is no caller to fail: it is spawned, not
awaited. Everything that goes wrong on a socket is either a close code the client can act
on or a log line an operator can (§16).

### Parameters, and what the callers must supply

- `socket` — the upgraded connection, from `WebSocketUpgrade::on_upgrade`.
- `handle` — from [`ConnectionRegistry::register`], carrying the account id, the
  connection id and the receiving end of this connection's queue. The account id is the
  **verified token's subject** and nothing the client sent (criterion 8); this task never
  learns it any other way.
- `registry` — the concrete [`ConnectionRegistry`], for the deregistration. Not the
  `Arc<dyn IRealtimePush>` on `AppState`: registration and deregistration are not on that
  trait, deliberately (§7 — the trait is a *push* seam, and a caller pushing a message has
  no business removing connections), so the upgrade route holds the registry itself.
- `limits` — [`SocketLimits`], built from `settings.realtime` and the token's `exp`.
- `shutdown` — a [`watch::Receiver`] that turns `true` when the process is shutting down
  (§14), from the channel `main` creates at boot and flips in `shutdown_signal` **before**
  it returns. A receiver whose value is already `true`, or whose sender has been dropped,
  is treated as a shutdown that has already begun: the socket closes with `1001` rather
  than waiting for a flip that has been and gone.
- `drain` — one clone of the completion channel `main` waits on after `axum::serve`
  returns (§14, [`AppState::socket_drain`]). **It is never used, and its lifetime is the
  entire mechanism**: `main` holds the receiver, nothing ever sends, and `recv()` answers
  `None` at the moment the last clone of this sender is dropped. So this parameter is how a
  socket task says "still running", and it says it by existing — everything this task does,
  including the close frame, happens before it dies. It is dropped explicitly on the last
  line of this function so that the ordering against that close frame is written down
  rather than left to be inferred from scope; what the explicit drop buys, and what it does
  not, is at that line. Removing the parameter is not an available cleanup: the call in
  [`crate::web::controllers::ws`] passes six arguments and fails to compile with five.

[`AppState::socket_drain`]: crate::web::startup::AppState::socket_drain

> `let user_id = handle.user_id();`

Read once, up front: the handle is borrowed mutably by the loop, and these two ids are
what the deregistration below needs after it has given the handle back.

> `registry.deregister(user_id, connection_id);`

Deregister **before** the close frame is written, not after. The write is best-effort
and can take as long as the peer's TCP window makes it take; the cap slot should not be
held for that, and nothing else writes to this socket, so there is no race to lose.

> `let close = socket.send(Message::Close(Some(CloseFrame {`

Bounded, and the result discarded: a peer that has already vanished is not an error
worth acting on, and there is nothing left to report it to. The reason string is
empty on purpose — the code *is* the contract (§5), and a reason field is a
transport detail that clients, proxies and libraries treat inconsistently.

> `let _ = timeout(CLOSE_WRITE_TIMEOUT, socket.recv()).await;`

The peer closed politely, so the transport queued a close reply when it read the
frame and writes it on the *next* read — so there has to be a next read. Without one
the reply dies unflushed as this socket drops and a client that closed cleanly sees
`1006`, which is the opposite of the contract §5 states. It cannot be a `send`
instead: a write after a close is refused (`SendAfterClosing`). The module doc has
the vendored line numbers.

Bounded by the same two seconds as the write above and for the same reason — a peer
that has stopped reading must not park this task — and its result is discarded
because a `None` (the handshake completing) and a timeout lead to the same place.

> `if ending.is_abnormal() {`

One line per disconnect, at the level the ending deserves (§16): DEBUG for lifecycle,
WARN for the two endings that mean something is wrong somewhere — a peer that stopped
answering, or a client sending frames it has no contract to send. The fields are an
account id, a connection id, fixed text and a close code, and nothing else can be added
here without breaking the rule that a payload never reaches a log.

> `drop(drain);`

Last, and explicitly (§14). This is the only thing this task ever does with `drain`, and
dropping it is what tells `main`'s bounded wait that one more socket has finished —
including its close frame, which is written above.

What this line buys, and what it does not, because both were checked against the compiler
rather than reasoned about:

- It fixes the drop *point* against everything above it. Moving it above the close write
  would report this task done while it was still writing, and the write is an `.await`, so
  `main` has a real opportunity to observe the lie.
- It keeps the build green. `drain` is otherwise never read, and `unused_variables` fires
  on it; under `cargo clippy --all-targets -- -D warnings` that is a failed build.
- It does **not** change when the value dies if it is simply deleted. `drain` is owned by
  this function, so it is dropped at the end of this body either way, with no suspension
  point between here and there for `main` to observe a difference through — and rustc's
  own suggestion for the warning above, `_drain`, still binds and still drops there. The
  guarantee is the ordering, not the existence of the statement; a reader who deletes this
  line breaks the build and the documentation, not the drain.

## `enum Ending`

[`pump`] cannot end a connection except by returning one of these, and [`run`] handles
every one of them the same way: deregister, write the close frame the variant asks for,
log. Adding a way for a connection to end means adding a variant, and a variant cannot
skip the deregistration because it is not on that code path — there is only one.

The variants are the module doc's table, in its order.

## `impl Ending`

### `fn close_code(self) -> Option<CloseCode>`

`None` is not "no code was chosen": it means writing a frame here is pointless or
wrong. [`Transport`](Ending::Transport) is a socket that is already gone;
[`HeartbeatMissed`](Ending::HeartbeatMissed) is a peer that has demonstrably stopped
reading and [`QueueClosed`](Ending::QueueClosed) a registry that has gone away; and
[`ClientClosed`](Ending::ClientClosed) already has a reply composed for it, which
[`run`] flushes with a read rather than sending — a second close would be *refused*
(`SendAfterClosing`, `tungstenite-0.29.0/src/protocol/mod.rs:499`), which is why "no
code" here does not mean "no close frame reaches the client".

### `fn is_abnormal(self) -> bool`

Three do. A reap means a connection died silently and held a cap slot until the
heartbeat found it, which is the number §19 risk 6 asks an operator to watch. An
oversized frame means a client is sending what no contract asked for. A dropped queue
means the registry vanished under a live connection, which should be impossible.

Everything else — including a read error — is ordinary: clients disappear from
networks constantly, and a WARN for each would be a log nobody reads.

## `async fn pump(`

Split from [`run`] so that deregistration has exactly one call site and cannot be
forgotten on a new branch: everything below `return`s an [`Ending`], and the only caller
deregisters whatever it gets back.

Every socket **write** happens in a branch body rather than in a branch's future, which is
what keeps the loop cancel-safe: a half-written frame cannot be abandoned by another
branch winning, because no write is ever in flight while the loop is waiting.

> `let mut heartbeat = interval_at(limits.heartbeat_start(now), limits.heartbeat_interval);`

`interval_at` and not `interval`: `interval`'s first tick completes immediately
(`tokio-1.53.1/src/time/interval.rs:10`), which would spend a beat of the budget the
instant the socket opened and reap after `interval × misses` rather than
`interval × (misses + 1)`. Starting one interval out is what makes §9.2's arithmetic
— and the ninety seconds every other document quotes — true.

`heartbeat_start` and not `now + limits.heartbeat_interval`: that addition can overflow
on a configured interval nothing bounds, and a panic here would skip the deregistration
below. See `SocketLimits::heartbeat_start`.

> `heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);`

`Delay` and not the default `Burst`: if this task is descheduled past several ticks —
a busy runtime, a long write — bursting would fire them all at once and reap a
connection for missing beats it was never given the chance to answer. `Delay` treats a
late tick as this tick and schedules the next a full interval out.

> `if *shutdown.borrow_and_update() {`

The shutdown may already have started: a socket accepted in the window between the
watch flipping and the listener closing would otherwise wait for a second flip that
will never come, and hold the drain open to its grace period. `borrow_and_update` also
marks the current value seen, so the `changed()` below waits for a *change* rather
than returning immediately for a value this task has already read.

> `missed_beats = 0;`

**Any** inbound frame is liveness, not only a Pong (criterion 20). One
line, and it stops a client that is demonstrably alive on an unusual
transport from being reaped for not pong-ing. A Pong is the ordinary case
and arrives here like anything else, verified against the vendored source
in the module doc.

> `None | Some(Err(_)) => return Ending::Transport,`

The stream ended, or the read failed. The `Err` is not logged: it
carries a transport message from a peer, which §16 keeps out of the
log, and "the network died" is the whole of what an operator can act
on.

> at the end of the block, after `return Ending::FrameTooBig;`

Discarded, deliberately (§5): there is no client-to-server
contract in this slice, so an application frame is not an error —
it is simply not read. `frame` drops here.

> `Some(Outbound::Close(code)) => return Ending::Queued(code),`

Terminal by construction: the close and the messages ahead of it share one
FIFO, so everything queued before it has already been written (§7,
criterion 26).

> `if socket.send(Message::Ping(Bytes::new())).await.is_err() {`

An empty payload: the peer echoes whatever is sent, this task compares
nothing, and a payload would be bytes on the wire for no reader.

> `missed_beats = missed_beats.saturating_add(1);`

`saturating_add` for the arithmetic rule rather than for the risk: two
billion unanswered pings is four thousand years of them, and the branch
above returns at two. It costs nothing and it leaves no `+ 1` in this file
for a reviewer to have to think about.

> `Ok(()) if *shutdown.borrow_and_update() => return Ending::GoingAway,`

A flip to `false` is not a thing `main` does, but the watch's type permits
it, so it is read rather than assumed: only a `true` ends the connection.

> `Err(_) => return Ending::GoingAway,`

The sender is gone, which means the state that held it is gone, which
means this process is on its way out. Same answer.

## `async fn write_message(socket: &mut WebSocket, message: &RealtimeMessage) -> Option<Ending>`

`None` means "written, carry on" — deliberately not a `Result`, because a failure here is
not an error to propagate to a caller that does not exist; it is one of the nine endings.

A message that will not serialize is skipped rather than fatal. It cannot happen with
today's envelope — a [`RealtimeMessage`] is a discriminator and a `serde_json::Map`, and
neither has a value `serde_json` can refuse — and if a future payload manages it, dropping
one message is a better answer than dropping a connection over a bug on the server's side
of the wire. It is logged without the payload (§16).

## `fn should_reap(missed_beats: u32) -> bool`

One comparison, given a name so that §9.2's arithmetic is asserted against the code the
loop runs rather than against a restatement of it in a test. `>=` and not `==` because a
budget that was somehow overshot should still reap.

## `fn is_over_inbound_cap(message: &Message) -> bool`

Only `Text` and `Binary` are measured, and the omission is not an oversight: a control
frame cannot exceed 125 bytes, because tungstenite rejects one that tries
(`tungstenite-0.29.0/src/protocol/mod.rs:661` — `_ if frame.payload().len() > 125 =>
Err(…ControlFrameTooBig)`), so a Ping, a Pong or a Close is already smaller than any cap
this project would choose. §5 says the same thing in one line: "control frames are handled
by the transport".

## `fn token_lifetime(token_expires_at: i64, now_unix: i64) -> Duration`

Pure, total, and separated from [`SocketLimits::token_deadline`] precisely so the
arithmetic can be tested against the inputs that are awkward rather than the one that is
ordinary. All three of those are real:

- **An `exp` in the past.** `jwt::verify` refuses an expired token with zero leeway, so
  the upgrade cannot produce one — but a token with a second left can become a token with
  none between the verification and this call, and a subtraction that went negative would
  be a wrap or a panic. It saturates to zero, and a zero lifetime closes the socket at
  once with `4002`, which is the correct answer rather than a degenerate one.
- **An `exp` absurdly far in the future.** Clamped to [`MAX_TOKEN_LIFETIME`]; see there
  for why that is safe and what it costs.
- **The extremes of the type.** `i64::MAX` minus `i64::MIN` overflows an `i64`;
  `saturating_sub` is what makes the two-argument form total rather than "total for
  plausible inputs".

> `let remaining_secs = u64::try_from(remaining_secs).unwrap_or(0);`

A negative remainder is an expired token, and `try_from` failing *is* the check: there
is no `u64` for it to become, and zero is the right answer.

## `mod tests;`

### `fn a_token_with_time_left_gives_a_deadline_at_its_expiry()`

> `assert_eq!(`

The ordinary case, and the only one where the arithmetic is the obvious
subtraction: fifteen minutes of access TTL left is fifteen minutes of socket.

### `fn a_token_that_expires_this_second_gives_a_zero_deadline()`

> `assert_eq!(token_lifetime(1_700_000_000, 1_700_000_000), Duration::ZERO);`

The boundary, which is reachable in production: the token was valid when the
upgrade verified it and expires while the socket is being set up.

### `fn an_expiry_in_the_past_saturates_to_zero_rather_than_wrapping()`

> `assert_eq!(token_lifetime(1_699_999_000, 1_700_000_000), Duration::ZERO);`

`verify` will not admit an expired token, so this is the defence against the gap
between verification and here — and against a future caller that forgets. A
negative duration is not representable, and the socket closing immediately with
4002 is the honest reading of "this credential is dead".

### `fn an_absurdly_distant_expiry_is_clamped_rather_than_trusted()`

> `assert_eq!(`

A socket is not a way to hold a credential indefinitely (§10), and an `exp` a
century out is a misconfigured issuer or a skewed clock rather than a legitimate
token. The clamp is what stops either becoming an immortal connection.

### `fn the_extremes_of_the_type_do_not_overflow_the_subtraction()`

> `assert_eq!(token_lifetime(i64::MAX, i64::MIN), MAX_TOKEN_LIFETIME);`

`i64::MAX - i64::MIN` does not fit in an `i64`. Both directions, because a
wrapping subtraction here would turn the furthest-future token into an
immediately-closed socket or the reverse — and either would be a bug that only
showed up on input nobody tests by accident (CLAUDE rule 1: no unchecked
arithmetic on a handler-reachable path).

### `fn the_deadline_is_the_token_lifetime_after_now()`

> `let limits = SocketLimits::new(&default_settings(), Utc::now().timestamp() + 60);`

The two clocks meeting: a wall-clock `exp` becomes a monotonic instant exactly
once. No runtime and no sleeping — `token_deadline` takes the base instant as an
argument, so the assertion is exact however long the test takes to run.

> `assert!(deadline >= now + Duration::from_secs(59));`

One second of tolerance in one direction only: `Utc::now()` is read inside
`token_deadline` and can land in the next whole second after the one this test
read, which shortens the remainder by one and never lengthens it.

### `fn an_already_expired_token_deadlines_immediately()`

> `let limits = SocketLimits::new(&default_settings(), Utc::now().timestamp() - 3_600);`

The end-to-end form of the saturation above: an expired `exp` does not produce a
deadline in the past (which is not representable) or a panic — it produces *now*,
and the select loop closes the socket with 4002 on its first poll.

### `fn the_heartbeat_interval_comes_from_the_configured_seconds()`

> `let limits = SocketLimits::new(`

The one conversion `SocketLimits::new` does, pinned because getting it wrong by a
factor of a thousand is the classic version of this mistake and every other test
here would still pass.

### `fn the_first_heartbeat_tick_is_one_whole_interval_after_the_socket_opens()`

> `let limits = SocketLimits::new(`

§9.2's arithmetic starts here: a first tick at zero would spend a beat of the reap
budget on a connection that has not yet had a chance to answer anything, and the
documented ninety seconds would be sixty.

### `fn an_unbounded_heartbeat_interval_does_not_panic_the_connection_task()`

> `let limits = SocketLimits::new(`

`heartbeat_interval_secs` is a `u64` and boot validation refuses only zero, so this
is a configuration an operator can write and the process will start on. `Instant`'s
`Add` panics on overflow, and this addition happens *inside the spawned task* —
after the connection is registered and before `run`'s single `deregister` — so a
panic here would not merely kill one socket, it would leak that connection's
registry entry and the per-account cap slot it holds for the life of the process
(CLAUDE rule 1; the module doc's "nine paths, one deregistration").

### `fn a_frame_at_the_cap_is_accepted_and_one_byte_over_is_not()`

> `let at_cap = "x".repeat(MAX_INBOUND_FRAME_BYTES);`

The boundary in both directions, because `>` versus `>=` here is the difference
between a limit and an off-by-one that closes a conforming client.

### `fn a_small_application_frame_is_under_the_cap_and_merely_discarded()`

> `assert!(!is_over_inbound_cap(&Message::Text(`

The common case for a client that sends something anyway: not an error, not a
close, just ignored (§5). This asserts the decision; that the frame is dropped is
the loop's, and task 12's real client is what observes it.

### `fn a_control_frame_is_never_over_the_cap()`

> `assert!(!is_over_inbound_cap(&Message::Ping(Bytes::new())));`

Control frames are the transport's (§5) and tungstenite has already refused any
over 125 bytes before this task sees them, so measuring them here would be
measuring something that cannot happen — and a Ping that "exceeded" a cap would be
closed as a client error, which is the bug this test exists to prevent.

### `fn the_reap_budget_is_two_missed_beats_and_the_third_tick_ends_it()`

> `let mut missed_beats: u32 = 0;`

§9.2's arithmetic as an assertion rather than a paragraph: the loop pings on ticks
one and two, spending the budget, and finds it spent on tick three — so a
connection is dead at `interval × (misses + 1)` and not `interval × misses`. The
ninety seconds in the config comment, the registry doc and the README all follow
from this number and this comparison.
Driven through `should_reap`, which is the comparison the loop itself runs, so this
fails if that comparison changes rather than only if this restatement does.

### `fn no_inbound_frame_kind_is_excluded_from_liveness()`

> `for frame in [`

Criterion 20 at the tier that does not need a socket. The loop resets the budget
before it looks at the frame at all, and these are the only two decisions it makes
about one afterwards — neither of which distinguishes a Pong from a Text, which is
the whole of "any inbound frame counts as liveness". A reset budget is not
reapable and a spent one is; the timing half is task 12's.

### `fn every_ending_maps_to_one_close_code_and_one_level()`

> `assert_eq!(Ending::ClientClosed.close_code(), None);`

The table in the module doc, as an assertion. The three endings that write no
close frame each write none for a stated reason — the socket is gone, the
transport already answered, or the peer has stopped reading — and an ending that
silently acquired a code would change what a client sees with nothing to catch it.

> `assert!(Ending::FrameTooBig.is_abnormal());`

WARN for the three that mean something is wrong somewhere; DEBUG for the rest,
because a client leaving is not an incident (§16).

### `fn every_ending_has_its_own_fixed_reason_text()`

> `let reasons = [`

§16's rule made checkable: the reason is this repository's text, so it is a fixed
string per ending and never a peer's close reason or a transport error message.
Distinctness matters too — two endings sharing a word would make a log line
ambiguous exactly when somebody is reading it at 3am.
