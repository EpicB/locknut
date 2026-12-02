# `src/utilities/realtime/message.rs`

**Pure.** No socket, no clock, no task, no Redis, no `async` — nothing here does I/O and
nothing here holds state. That is why it is the first module of `src/utilities/realtime/` and its
own file: the contract can be read, reviewed and unit-tested without the machinery that
carries it, and the machinery that lands beside it — `registry`, `socket`, `fanout` — can
be changed without touching what a client sees. It is the same line `src/infrastructure/notifications/` draws
between `envelope` and `mail`, for the same reason.

### The envelope

One JSON object per message, camelCase on the wire (CLAUDE rule 12 \[HARD\]):

```json
{"type": "session.revoked", "payload": {}}
```

`type` is the discriminator — a Rust enum serialized to a stable string, renamed at the
DTO because `type` is a Rust keyword. `payload` is type-specific data, and it is
**`{}` when there is none, never `null`**, so a client can index it without a guard on
every message it handles. [`RealtimeMessage::payload`]'s type is what makes that true by
construction rather than by every constructor remembering.

### The three fields that are deliberately absent

Each is left out for a reason, and each is **additive later** — adding a field to a JSON
object breaks no client, which is why the narrow envelope is the reversible choice and the
wide one is not. Written down here because without the reasons the next reader adds them
back as an oversight fix:

- **No `id`.** There is no redelivery — no replay, no retry, no at-least-once anywhere in
  this design (§11.3, D31's posture inherited) — so there is nothing for a client to
  deduplicate against. An id would be a unique value on every message whose only honest
  use is logging, and §16 forbids logging a payload anyway.
- **No `sentAt`.** No consumer needs it, and a timestamp invites a client to reason about
  an ordering this spec does not guarantee. Messages from *one* instance arrive in order
  by construction (§11.1); messages from *different* instances have no defined order under
  any design here. A field that looks like it answers the second question, and does not,
  is worse than its absence.
- **No `seq`.** A sequence number is a promise of gap detection, and gap detection needs
  per-connection state and a replay buffer to close the gaps it finds. That is the
  outbox's shape, not this one's — a socket that drops takes its sequence with it, and a
  client's only recovery is the reconnect-and-refetch this design already gives it
  (§9.3).

### Close codes

The whole table lives here, including the reconnect column, because that column is the
only part of the contract a client can get wrong in a way that produces a storm. The
README's table (criterion 39) says the same thing to somebody who will never read this
file; if the two disagree, this one is the code and the README is the bug.

| Code | Constant | Meaning | Client should reconnect? |
|---|---|---|---|
| `1001` | [`CLOSE_GOING_AWAY`] | The server is shutting down (§14) | Yes, with backoff — another instance is there |
| `1009` | [`CLOSE_MESSAGE_TOO_BIG`] | The client sent a frame over the inbound cap (§9) | No — fix the client |
| `4001` | [`CLOSE_SESSION_REVOKED`] | Session revoked: the account's password changed (§7) | **No** — obtain a new credential first; the old one is being repudiated |
| `4002` | [`CLOSE_TOKEN_EXPIRED`] | The access token that opened this socket expired (§10) | Yes, with a fresh token |
| `4003` | [`CLOSE_CLIENT_TOO_SLOW`] | The client fell behind its outbound queue (§9.3) | Yes, and resynchronise — messages were missed |

**Authentication failure has no close code, and that is the point of verifying on
upgrade** (§2): a rejected upgrade is an ordinary HTTP 401 before any socket exists, so
there is no frame to carry a code and no connection to close. A client that gets a 401
from `/ws` has a credential problem, not a realtime problem, and handles it exactly where
it handles every other 401.

### What is not here

No client-to-server message type, because there is none: inbound non-control frames are
size-capped and discarded (§9), so nothing in this crate parses an envelope a *client*
sent. Nothing here is a request DTO, and no route binds one from a body.

## `pub use axum::extract::ws::CloseCode;`

Re-exported rather than redefined for two reasons. It is the type
[`axum::extract::ws::Message::Close`] actually takes, so a constant from this module goes
into a close frame with no conversion and no chance of a widening mistake; and it lets
`IRealtimePush::disconnect_user` (§7) name a close code without `src/core/utilities/realtime.rs`
importing the HTTP framework, which is the layering `src/core/` exists to keep.

## `pub const CLOSE_GOING_AWAY: CloseCode = axum::extract::ws::close_code::AWAY;`

The value comes from axum's own [`close_code::AWAY`](axum::extract::ws::close_code::AWAY)
rather than from a literal here: the two standard codes in this table are RFC 6455's, not
this project's, and re-typing a number the framework already names is how a table drifts
from the protocol it claims to implement. The name is ours because "Going Away" is what
§5's table and the README call it, and `AWAY` alone reads as a value rather than an event
at a call site. A test below pins the number regardless of where it comes from.

## `pub const CLOSE_MESSAGE_TOO_BIG: CloseCode = axum::extract::ws::close_code::SIZE;`

The server reads no application data this slice (§5), so the cap exists to bound what a
peer can make this process buffer, and exceeding it is a client bug rather than a load
condition. Value from axum's [`close_code::SIZE`](axum::extract::ws::close_code::SIZE),
for the reason [`CLOSE_GOING_AWAY`] gives.

## `pub const CLOSE_SESSION_REVOKED: CloseCode = 4001;`

This is the close that keeps the already-shipped password-changed email's "every session
was signed out" true once sockets exist. A client that auto-reconnects with the same
access token here is refused at the upgrade with `401`, as every token issued before the
reset is (D108), and its refresh token is dead too, so the way back is a fresh sign-in.

In the application range `4000`–`4999`, which RFC 6455 reserves for private use — no
registry, no proxy that thinks it knows what it means, and no collision with a future
protocol code.

## `pub const CLOSE_TOKEN_EXPIRED: CloseCode = 4002;`

A socket does not outlive the credential that opened it: the alternative makes the
WebSocket the one surface where a fifteen-minute token is good indefinitely, and does so
silently. Distinct from [`CLOSE_SESSION_REVOKED`] because the client action is opposite —
here the credential expired normally and refreshing it is the whole fix; there the
credential is being withdrawn.

## `pub const CLOSE_CLIENT_TOO_SLOW: CloseCode = 4003;`

Backpressure drops the connection rather than the message, deliberately: a dropped message
leaves a client quietly wrong with no way to discover it, while a dropped connection is a
visible, recoverable event whose recovery — reconnect and refetch — this design already
has. This code is the only signal a client gets that its view is stale, which is why the
resynchronise half of the guidance matters as much as the reconnect half.

## `pub struct RealtimeMessage`

Serialized as `{"type": …, "payload": {…}}`. `#[serde(rename_all = "camelCase")]` is
CLAUDE rule 12 \[HARD\] and changes no name today — both wire names are single words once
`message_type` is renamed — which is precisely why it is here rather than added by
whoever first writes a two-word field and happens to remember.

**Constructed only through a constructor per message type** ([`session_revoked`] is the
one this slice has). The fields are private so a type and its payload cannot be paired
wrongly at a call site, and so the empty-object guarantee below is a property of the type
rather than of a struct literal somebody wrote in a hurry. An accessor is a thing to add
when a caller needs one; none does today, since delivery serializes the whole value and
§16 logs nothing on a successful push.

[`session_revoked`]: RealtimeMessage::session_revoked

### `payload: Map<String, Value>,`

**`serde_json::Map`, not `serde_json::Value`, and that is the whole absent-as-`{}`
mechanism.** A `Value` has a `Null` inhabitant and its `Default` *is* `Null`, so
"never `null`" would be a rule every constructor and every deserialization had to
keep. A `Map` has no null inhabitant at all: it serializes to a JSON object whatever
it holds, its `Default` is `{}`, and `"payload": null` on the wire is a parse error
rather than a value — the type refuses the shape the contract forbids.

*Rejected for today: a typed payload struct per message type*, as an adjacently
tagged enum (`#[serde(tag = "type", content = "payload")]`), which serde renders to
exactly this wire shape. It is the better answer the moment a payload has fields, and
it is more type than there is anything to put in now — the single message type this
slice defines has an empty payload, so every variant would be an empty struct and the
only thing gained would be ceremony. **The wire form is identical under both**, so
Phase 5 changing to it is a refactor and not a contract break; that is what makes
taking the simpler one now safe rather than merely cheap.

`#[serde(default)]` so a message that omits the field entirely parses as empty — a
tolerance that costs nothing and means an instance running older code cannot break
fanout (§11) by leaving it out.

## `impl RealtimeMessage`

### `pub fn session_revoked() -> Self`

The payload is empty and there is nothing to put in it: the client's only correct
response is to stop treating itself as authenticated, and naming *which* credential
was revoked would be describing a token to the holder of it. The close code that
follows carries the rest of the meaning, and §7 sends the message first precisely so a
client learns why before the transport goes away.

## `pub enum MessageType`

**One variant this slice.** Phase 5 adds domain messages; adding one is a variant, a
serialization test, and a row in the README's table — deliberately small, because the
cost of adding a message type is what determines whether the mechanism gets used.

Each variant carries an explicit `#[serde(rename = …)]` rather than the enum taking a
`rename_all` rule. Two reasons: no `rename_all` rule produces a dotted string, so there is
no rule to take; and the wire string being written out is what keeps it from silently
changing when somebody renames the Rust variant, which is a refactor a compiler helps with
and a wire break it does not.

The dotted `noun.verb-in-past-tense` shape — `session.revoked` — is the convention for
what follows: a namespace a client can group on, and a past-tense verb because every
message reports something that has already happened, never a request.

## `mod tests;`

### `fn a_session_revoked_message_serializes_to_the_documented_envelope()`

> `let json = serde_json::to_string(&RealtimeMessage::session_revoked())`

The whole body as a literal, because the whole body *is* the contract: the wire key
is `type` and not `messageType` (the rename), the discriminator is the dotted
string, and the payload is an object. §5's example is this string.

### `fn the_envelope_carries_exactly_two_fields_and_none_of_the_three_left_out()`

> `let value =`

§5's absent fields as an assertion. `id`, `sentAt` and `seq` are each left out for a
stated reason (module doc), and each is additive — so adding one should cost a
deliberate edit here, where the reasons are, rather than passing as a tidy-up.

> `let keys: Vec<&str> = object.keys().map(String::as_str).collect();`

`serde_json::Map` is key-ordered here (no `preserve_order` feature), so this list is
alphabetical; declaration order is what the literal-body test above pins.

### `fn an_absent_payload_is_an_empty_object_and_never_null()`

> `let value =`

The property a client depends on: `message.payload.whatever` is always an index into
an object, never a dereference of null. Asserted on the parsed value rather than on
the string, so it fails the same way whichever end of the pair regresses.

### `fn a_payload_of_null_is_refused_rather_than_accepted_as_empty()`

> `let refused =`

The far side of the same guarantee: the type has no null inhabitant, so a peer that
sends the shape the contract forbids gets a parse error instead of a value. This is
what "by construction" buys over a constructor that remembers.

### `fn a_message_round_trips_and_an_omitted_payload_parses_as_empty()`

> `let original = RealtimeMessage::session_revoked();`

`Deserialize` exists for the cross-instance hop (§11): what one instance publishes,
another parses and delivers. Nothing deserializes an envelope a *client* sent —
inbound frames are discarded (§9) — so this is the only direction that matters.

### `fn the_message_type_serializes_to_its_stable_wire_string()`

> `let json = serde_json::to_string(&MessageType::SessionRevoked)`

Pinned on the enum alone, so renaming the Rust variant fails here rather than in the
envelope test where it would look like an envelope problem. The string is the
contract; the identifier is an implementation detail.

### `fn the_close_codes_are_the_numbers_the_contract_publishes()`

> `assert_eq!(CLOSE_GOING_AWAY, 1001);`

The table as numbers. Two of them are defined in terms of axum's constants, so this
is not tautological: it is what catches an upstream rename landing on a different
code, and what a reader checks the README against.

### `fn the_application_close_codes_stay_in_the_range_reserved_for_them()`

> `for code in [`

RFC 6455 reserves 4000-4999 for private use: codes outside it are either registered
to mean something else or rejected outright by a conforming peer. A typo that made
one of these 3001 or 5001 would still compile and would still look right in a table.

> `for code in [CLOSE_GOING_AWAY, CLOSE_MESSAGE_TOO_BIG] {`

And the two standard ones must *not* be in it — they are the protocol's, which is
why their values come from axum rather than from a literal here.
