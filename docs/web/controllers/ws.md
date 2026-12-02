# `src/web/controllers/ws.rs`

`GET /ws` is where a credential becomes a connection. The handler runs four steps in a
fixed order — read the token off whichever carrier brought it, verify it and confirm the
account is live, take a slot against the per-account cap, and only then complete the
handshake — after which the socket belongs to [`crate::utilities::realtime::socket::run`] and this
module is done with it (realtime-websocket-push technical-spec §4).

The order is the whole design, not a sequence that happened. Every step before the
handshake can still answer with an ordinary HTTP status, and every step after it can only
close a socket the client already believes is open. So everything that can refuse, refuses
first.

## The carrier: `Authorization`, else the subprotocol offer (§2)

A browser's `WebSocket` constructor takes a URL and a list of subprotocols and nothing
else — it cannot set request headers — so the SPA cannot send `Authorization` on an
upgrade. The token therefore travels as one of the offered subprotocol values, beside a
fixed name ([`REALTIME_SUBPROTOCOL`]) that marks the offer as this application's. A query
parameter would have been simpler and is refused for the reason §2 gives: it lands in
access logs, `Referer` headers and browser history, and a credential in a URL is a
credential in half a dozen places nobody audits.

`Authorization: Bearer` is still accepted, checked **first**, through the very same
[`bearer_token`] every other route uses. It costs one branch and lets non-browser clients
and this repository's own integration tests use the ordinary path. Both carriers are
request headers with identical exposure, so preferring one is a matter of order rather
than of trust.

What this route does **not** do is teach [`bearer_token`] about `Sec-WebSocket-Protocol`.
That would let every HTTP route in the process accept a credential from a header meant for
protocol negotiation — a widening of the credential surface to buy a shared line. The
handler picks the carrier; the function it hands the token to is unchanged.

## What axum actually does with the offer, read rather than remembered

Criterion 4 requires that the 101 response's negotiated subprotocol be **the fixed name
and never the token**. Echoing the client's value back is the natural implementation of
negotiation, and here it would reflect a live credential into a response header — and from
there into every proxy that logs response headers. So the behaviour was checked against
the vendored source rather than assumed:

- `axum-0.8.9/src/extract/ws.rs:242-266` — `protocols()` iterates the **server's** list,
  keeps the first entry the client also offered (`:250-259`), and stores **the server's own
  string** (`:260-263`). The client's bytes are never carried into `self.protocol`.
- `:404-408` — that stored value, and only it, is written to the response's
  `Sec-WebSocket-Protocol` header. When nothing matched, the field is `None` and the
  response carries no such header at all.
- `:218-220` — preference order is the *server's* list order, not the client's.

Both properties therefore hold structurally rather than by care: the only string this
module ever hands `protocols()` is its own constant, so the negotiated value is that
constant or absent, and no input can make it be anything else. That is also why
`protocols()` is called unconditionally instead of only on the subprotocol path — a client
that offered nothing matches nothing and gets no header (criterion 5), and one that offered
the name gets the name back, whichever carrier its token arrived on.

`:260-263` also chooses between two conversions, both of which can panic on bytes that are
not a valid header value: `HeaderValue::from_static` for a borrowed name and an unchecked
`HeaderValue::from_str` for an owned one. [`REALTIME_SUBPROTOCOL`] is a `&'static str`, so
the borrowed arm is the one taken and the owned arm is unreachable from here; the constant
is restricted to the RFC 6455 token charset, which keeps the borrowed arm from panicking
too (CLAUDE rule 1).

## One 401, one 429, and nothing in between

Four causes reject at 401 [`AppError::Unauthenticated`]: no carrier at all, a carrier whose
contents are not a usable token, a token that fails any of the four JWT checks, and a token
whose account is absent or soft-deleted. They return the same status, the same code and a
byte-identical body, because distinguishing them tells an attacker which half of a guess
was right (criteria 1-3, security §4). The account cap is the one non-401 refusal — a 429
through the existing [`AppError::RateLimited`], reused deliberately rather than given a
variant of its own, because no client acts differently on the distinction and the two
causes are already told apart in the log (§8, criterion 12).

Nothing about a *failed* authentication is logged here. There is nothing to log that is not
either the credential itself or an invitation to fill a disk: an unauthenticated upgrade
costs one line of log per attempt, and an attacker chooses the number of attempts. The
successful path's connect and disconnect lines are `socket::run`'s and carry ids only
(§16), beside the fields of the handshake's access-log span, which they run under. This
module also carries no `#[tracing::instrument]` anywhere, deliberately: it takes a
`HeaderMap` and a token as arguments, and an instrumented span over either would record a
credential as a field (security §2 `[HARD]`).

## Registering before the handshake, and the hole that opens

The cap slot is taken *before* the 101 is produced, because that is the last moment a
refusal can be an HTTP status rather than a close frame. The cost is a window in which a
registration exists and a socket task does not, and axum's upgrade does not close it:
`on_upgrade` spawns a task that **drops the callback without calling it** when the upgrade
fails (`ws.rs:359-377` — it matches the `OnUpgrade` future and returns on `Err`). The
handle moved into that closure would then be dropped with nothing ever deregistering it,
and since the registry only notices a gone receiver while pushing, an account nobody pushes
to would hold the slot for the life of the process.

Two things close it, and the belt is the cheap one: `on_failed_upgrade` deregisters
immediately on exactly that path, and
[`ConnectionRegistry::register`](crate::utilities::realtime::ConnectionRegistry::register) prunes
entries whose handle is already gone before it counts against the cap, so anything either
of them misses self-heals at the account's next attempt.

## Readiness, and the client contract

It still reports into no readiness check (D20). A route is a capability, not a pingable
dependency: its liveness is that it is mounted, and an instance with no connections is a
correctly started instance, not an unhealthy one.

It now **does** define a client contract, which the accept-and-close version deliberately
did not (D11): the subprotocol name below, the envelope in [`crate::utilities::realtime::message`],
and the close codes in the same module. Task 17 writes those into `README.md`; this module
owns the name.

## Middleware

The route is self-authenticating rather than sitting behind the `require_authenticated`
guard, and it has to be: the guard reads `Authorization` and nothing else, so a browser
client — which cannot send that header — would be refused before this handler ran. It is
the one authenticated route outside the guarded surface, and it is not an exception to
deny-by-default so much as the same rule enforced one layer in.

It is also mounted on a **surface of its own**, merged into the tree after the shared
middleware stack rather than inside it (§12, `src/web/startup.rs`). The stack's per-request
`TimeoutLayer` bounds the response future and therefore this module's work up to the 101, not
the socket beneath it — the spawned task outlives the future that carried the `Sleep`, so the
socket was never on that clock and §12's premise that it was is wrong (the 2026-08-04
amendment records this). What the move actually changes is that the handshake's
`authenticate_carried_token` — a database read — no longer answers 408 when it runs long, and
`src/web/startup.rs` states plainly that this is a cost rather than a benefit. The surface carries
trace and CORS, so an upgrade is logged and answered like every other request, and everything
below the 101 is governed by the deadlines in [`crate::utilities::realtime::socket`] instead — the
heartbeat, the token expiry and the shutdown watch, which are the timeouts a socket wants.

That surface carries no `RequestBodyLimitLayer` either, which is D49's "one limit per routing
surface" answered rather than skipped: a handshake has no body, and this module's
`MAX_TRANSPORT_FRAME_BYTES` is the equivalent limit for the thing that *can* grow without
bound here. `src/web/startup.rs` states the same at the mounting, because that is where a reader
counting surfaces will look.

## `pub const REALTIME_SUBPROTOCOL: &str = "rust-backend.realtime.v1";`

**Versioned, and the version is the point.** This name is the client contract's handle: it
identifies the envelope in [`crate::utilities::realtime::message`], the close-code table beside it,
and the rule that the second offered value is a bearer token. The SPA deploys separately
(D10), so on the day any of that changes incompatibly there are old clients in browsers
that this server cannot redeploy. A version in the name turns that from a silent
mis-parse into two clean outcomes: the server can offer `…v1` and `…v2` at once during a
rollout, and a client of a version the server has dropped fails the *handshake* — loudly,
at connect time, with nothing half-working — instead of connecting successfully and then
misreading every frame. An unversioned name has neither option and buys nothing.

Dots and hyphens only: RFC 6455 subprotocol names are HTTP tokens, which excludes `:` and
`/`, so the `ws:v1:` shape used for Redis channel names would be invalid here. Staying
inside that charset is also what makes axum's `HeaderValue::from_static` on this constant
unable to panic (see the module doc).

## `const MAX_TRANSPORT_FRAME_BYTES: usize = 2 * 16 * 1024;`

This is the ceiling `realtime::socket`'s `MAX_INBOUND_FRAME_BYTES` documents as belonging
to the upgrade. axum's defaults are 64 MiB per message and 16 MiB per frame
(`axum-0.8.9/src/extract/ws.rs:194` and `:200`), which would leave the socket task's 16 KiB
check running *after* tungstenite had already buffered up to a thousand times that much —
and the check's stated purpose is to bound what a peer can make this process hold in memory
(§9.2). A limit enforced below the allocation it is supposed to prevent is not a limit.

Set on both knobs, because a message is assembled from frames and capping only the frame
would leave a fragmented message unbounded. tungstenite enforces the frame cap from the
parsed frame header *before* reserving the payload buffer
(`tungstenite-0.29.0/src/protocol/frame/mod.rs:180-186`) and the message cap cumulatively
as fragments arrive (`protocol/mod.rs:784-791`), so the bound really is on the allocation
and not merely on what is delivered.

**Twice the application cap, and deliberately not equal to it.** The two caps are halves of
one rule but they are not the same bound: this one is the *allocation* bound, and
`socket.rs`'s is the *close-code* bound. tungstenite refuses an over-cap frame with
`Err(Capacity)` and queues no close frame, so an application check set at the same number
could never fire — every over-cap client would be dropped at 1006 and be indistinguishable
from a dead network, and the `1009 Message Too Big` row of the close-code table (§5), which
task 17 publishes to clients, would name a code this server cannot emit. With headroom, a
frame in `(16 KiB, 32 KiB]` decodes, reaches `socket.rs`'s check and closes with the `1009`
the table promises.

The residual, stated rather than implied: a frame over *this* cap still fails in the
transport and still ends as a bare drop. No finite transport cap can make `1009` universal;
only mapping tungstenite's `Capacity` error back into an [`crate::utilities::realtime::socket`] ending
could, which is a change to that module and not this one. What headroom buys is that an
ordinary over-cap client lands on the diagnosable path and only an absurd frame does not.

The cost is 16 KiB of extra transient buffer per connection, itself bounded by
`realtime.max_connections_per_user` — 128 KiB more per account at the default of 8, for a
256 KiB total, against axum's 64 MiB per message. §9.2's stated purpose, bounding what an
attacker can make the server buffer, is untouched.

## `pub async fn ws(`

The four steps in the module doc, in that order. On success the response is a `101` whose
negotiated subprotocol is [`REALTIME_SUBPROTOCOL`] if the client offered it and absent
otherwise, and the connection is already registered against the **verified token's
subject** — a client cannot name the account its socket is bound to (criterion 8).

The `WebSocketUpgrade` extractor runs before this body, so a plain `GET /ws` with no
upgrade headers is rejected by axum with a 400 before any credential is looked at. That is
not an authentication answer and leaks nothing about one: it says the request was not a
handshake, which is true of authenticated and unauthenticated requests alike.

> `let handle = match state.registry.register(user.user_id) {`

The last refusal that can still be an HTTP status. Everything below this line has
already told the client the connection is open.

> `tracing::warn!(`

§8's "the two causes are told apart in the log": this is the connection cap, not
a request-rate limit, and only this line says so. Ids and a configured number —
no token, no header (security §2).

> `let drain = state.socket_drain.clone();`

The other half of the shutdown pair (§14): the receiver above is how the socket task
learns that the process is going away, and this clone is how `main` learns that the socket
task has finished going. It is taken here, on the last line before the handshake, so that
it exists for every socket that is about to exist and for no request that is refused —
a clone taken earlier and dropped on a 401 path would be harmless, and a clone that
outlived a *failed* upgrade would not be: it would hold the drain open to its full grace
for a connection that never was. That path releases it the same way it releases the
registration — axum drops the `on_upgrade` callback without calling it
(`axum-0.8.9/src/extract/ws.rs:359-377`), and this capture is dropped with it.

> `let user_id = handle.user_id();`

Read before the handle is moved into the success closure: the failure closure needs the
ids to release the slot and cannot share ownership of the handle with the closure that
may consume it.

> `let span = tracing::Span::current();`

The socket task runs under this request's span (correlation-ids technical-spec §6.2). axum
spawns it inside `on_upgrade` (`axum-0.8.9/src/extract/ws.rs:359-377`) and a spawn inherits
no span, so this is what makes every line the connection writes — `websocket connection
opened` and `closed` among them — carry the 101's `request_id`, `route=/ws` and `uri=/ws`.
The failed-upgrade line above is not among them: axum calls that callback before this
future exists. The span now lives as long as the socket, hours for a quiet client. The
formatting layer still emits nothing when it closes (`src/utilities/logging/telemetry.rs` sets no
`with_span_events`); one that did would log a `request` span per connection (§15 risk 3).
With export on, the bridge exports the span once, at close, and until then holds one
record per open socket, bounded by the bridge's per-layer allowlist filter and the SDK's
per-span event cap (`MAX_EVENTS_PER_SPAN` in `src/utilities/logging/telemetry.rs`; observability-stack
technical-spec §4.4).

> `orphaned.deregister(user_id, connection_id);`

The path where the callback below is dropped instead of called
(`axum-0.8.9/src/extract/ws.rs:359-377`). Deregistering is idempotent, and the
socket task that would normally do it never existed.

The error is deliberately not logged: it is a hyper upgrade failure on a
connection that has already gone away, it can be produced at will by any client
that hangs up mid-handshake, and nothing in it is actionable.

## `fn carried_token(headers: &HeaderMap) -> Result<&str, AppError>`

Pure over the headers — no state, no clock, no I/O — so the whole table of shapes below is
unit-testable without a router or a token. It only *finds* the credential; verifying it is
[`authenticate_carried_token`]'s, one call up.

**`Authorization` is checked by presence, not by success.** A request that sends the header
has chosen its carrier, so a malformed one is refused rather than falling through to the
subprotocol offer. Falling through would mean a client with a broken header could
authenticate as whatever its *other* header happened to hold, which is a confusing rule to
reason about and a worse one to debug.

**The subprotocol offer must contain the fixed name.** The token is then the first offered
value that is not that name — the order the client lists them in does not matter, since
`Sec-WebSocket-Protocol` is an unordered set of offers and RFC 6455 lets a client spread it
across several header lines. An offer with the name and nothing else is a client that
forgot its token, not a credential; an offer without the name is not this protocol at all.
Both are the same 401 as everything else here.

> `let value = value.to_str().map_err(|_| AppError::Unauthenticated)?;`

A JWT is base64url and dots, so a value that is not visible ASCII cannot be one of
ours; refusing beats guessing at bytes a proxy may have mangled.

## `mod tests;`

### `fn the_carrier_is_read_from_the_header_that_brought_it()`

> `let cases: [Case<'_>; 12] = [`

The whole extraction contract as a table (§2). `Some` is the token that must come
back; `None` is the one opaque 401 every rejection shares.

### `fn the_fixed_name_is_never_returned_as_the_token()`

> `let map = headers(&[(`

The failure this guards against is subtle and would authenticate nobody but would
send a constant to `jwt::verify` on every connect: if the name matched the "first
value that is not the name" rule by accident, the carrier would be self-referential.

### `fn the_transport_cap_leaves_room_for_the_application_cap_to_fire()`

> `const APPLICATION_CAP_BYTES: usize = 16 * 1024;`

`socket.rs`'s `MAX_INBOUND_FRAME_BYTES` is private to that module, so this repeats
the number rather than importing it. The relation is what is being asserted, not the
literal: an equal cap makes tungstenite refuse every frame that could have tripped
the application check, so `Ending::FrameTooBig` and the `1009` it carries become
unreachable and the close-code table (§5) promises a code no client can observe.
Both sides are constants, so clippy is right that this can be settled at compile
time — and settling it there is strictly better: a divergence fails the build rather
than waiting for someone to run the test.
