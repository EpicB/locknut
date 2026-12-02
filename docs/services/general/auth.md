# `src/services/general/auth.rs`

Composes the auth primitives (`src/core/extensions/`, `src/web/extensions/`) with the generic repository: it hashes with
Argon2id, signs the HS256 access token, generates the opaque refresh token and the emailed
reset code, and persists only their hashes. It reaches persistence exclusively through
[`RepositoryFactory`] / `Repository<E>` and never holds a `DatabaseConnection` (CLAUDE
rule 7), and it hand-writes no `is_deleted` filter — the D16 default read drops a
soft-deleted account for free (CLAUDE rule 5).

Six flows, six shapes:

- **register** inserts the account through a [`SessionContext::anonymous`] repository
  (self-registration has no prior actor, so `created_by = ""`, §9) with **no TOCTOU
  existence pre-check** — a concurrent duplicate resolves at the partial unique index and
  is translated by [`map_unique_violation`] to [`AppError::EmailExists`], with every other
  `DbErr` staying the coarse internal 500 so the constraint name never reaches the body
  (§15, security §11).
- **login** runs exactly one Argon2 verification on both the wrong-password path (against
  the stored hash) and the unknown-email path (against the boot-time [`DummyHash`]), then
  returns the byte-identical [`AppError::InvalidCredentials`] — the timing parity that
  closes the enumeration oracle (§7, decision 4). A soft-deleted account never resolves,
  so it collapses to the same answer.
- **refresh** rotates in **one transaction** (D17): [`consume_if_live`] atomically spends
  the presented hash, the owning account is loaded for its role and its session version,
  a token whose version is not the account's is refused (D109), and the replacement token
  is inserted at the account's version — all inside one [`UnitOfWork`], committed
  together, so a concurrent replay is detectable rather than redeemable twice (§8). A
  refused rotation rolls back, so its row stays unconsumed.
- **logout** hashes the presented token as refresh does and spends it with one
  [`consume_if_live`], on the pool and under [`SessionContext::anonymous`], with **no
  transaction** around the one statement (D110). Live, spent, unknown and expired all
  answer `Ok(())`. It ends that one refresh token and nothing else: not the access token
  issued with it, not a socket, and no other device's session.
- **request_password_reset** resolves the account, then **supersedes every live code and
  inserts the new one in one transaction** (D17), then **spawns** the send and returns
  without awaiting it. It cannot fail for anything the caller did; the trait's doc comment
  says at length why, and why making it fail would re-open an enumeration oracle.
- **reset_password** verifies and consumes the code, hashes the new password, writes it,
  moves the account's session version on (D108), revokes every live refresh token, and
  **queues the password-changed notice** — **one transaction** covering all six
  (password-reset technical-spec §13;
  background-task-runner technical-spec §4). A rejected presentation still commits, because
  the attempt it charged has to be durable; [`Presentation`] is what makes that explicit.
  The reset's place in the hashing queue comes first: it takes a `HashPermit` **before the
  transaction opens** and hands it to `reset_within`, which hashes on it and takes no second
  one (D105; resource-bounds technical-spec §6). A wait for a permit lasts as long as the
  hashes ahead of it, and inside the transaction it would be spent holding a pool connection
  and the lock on the code's row. A second permit would be that same wait again, and with
  one core it would be a wait for the permit the reset already holds. A rejected
  presentation drops the permit unused.
  The notice is an `outbox_messages` row written beside the password rather than a message
  handed to a relay, so either both land or neither does, and a relay that is down or a
  `SIGTERM` a microsecond later cannot lose it — `src/utilities/workflows/worker.rs` claims the row, reads the
  recipient off the account's row and sends it, retrying until it is delivered or buried
  (D31 and D55, superseded for this one message by background-task-runner technical-spec
  §2(a)). **No address is on this path at all**: nothing here takes one, carries one, or
  could send one. Once the transaction has committed — and only then — it **spawns** the
  session-revoked push that closes the account's live sockets and returns without awaiting
  it (realtime-websocket-push technical-spec §7). That push is what keeps the queued
  notice's "every session was signed out" true of a socket, which refresh-token revocation
  does not reach.

**Nothing in this module is `#[tracing::instrument]`ed**, and nothing here may be. The
attribute records every argument it is not told to skip, and the arguments in this file
are passwords, refresh-token plaintexts, and OTP codes — the first three entries on
security.md §2's `\[HARD\]` never-log list. This module emits two lines. One is the spawned
reset send's failure, keyed on a `user_id` and carrying its channel through the error's own
`Display`: never the address, which is PII, and never the code (technical-spec §11, D31;
outbound-notifications technical-spec §13, and its 2026-08-03 amendment for why the
failure's *shape* is written by the sender rather than repeated here). The other is one
`INFO` per committed reset naming the queued notice's `message_id` and `user_id`, which is
the join from a request id into `src/utilities/workflows/worker.rs`'s delivery lines (correlation-ids
technical-spec §6.3); the delivery itself logs there, under the same never-log list. Both
run inside the request's span, the spawned one included, so both carry its `request_id`
(§6.1). The other spawned task — the session-revoked push — emits nothing itself, because
[`IRealtimePush`]'s methods return `()` and hand it no error to log; what an operator needs
to see about a push is logged where it is detected, which for a local delivery is
`src/utilities/realtime/` and for a fanout publish that did not land is one layer lower, in
`RedisHandle::publish` (`src/utilities/redis/operations.rs`). Both run under the same span, so both carry
the reset's `request_id`; only the first carries an account id.
`spawn_session_revoked_push` below states the difference rather than leaving it to be
discovered (realtime-websocket-push technical-spec §16).

**On file size.** Password reset takes this past code-style §8's ~300-line guidance, and
password-reset technical-spec §6 anticipated that with a module split
(`services/general/auth/password_reset.rs`). Not taken, deliberately: §8's threshold governs *one
type per file*, and this file still holds exactly one — the precedent is `persistence/repositories/repository.rs`
at four figures, sectioned rather than scattered. A split would also have to break one
`impl IAuthService` block across modules, which needs a layer of inherent helpers that
exists only to satisfy the layout. Revisit at the second service-sized flow that lands
here, not at the first.

[`consume_if_live`]: crate::infrastructure::persistence::Repository::consume_if_live
[`RepositoryFactory`]: crate::infrastructure::persistence::RepositoryFactory

## `pub struct AuthService`

### `mail: Arc<dyn IEmailSender>,`

**One flow reads it, not two.** The password-changed notice is queued inside the reset's
transaction and sent by `src/utilities/workflows/worker.rs` (background-task-runner technical-spec §4), so
the only send left on a request path is the reset code's. The handle stays because that
send stays: `AuthService::new` is unchanged by the switch-over.

Register, sign-in, refresh, and sign-out never touch it. Carrying one unused `Arc` clone on this
service is the accepted cost of password reset joining [`IAuthService`] instead of
forming a fourth trait over the same repository and the same session (§14 decision 6).

**Which implementation this is, is decided by whoever assembles the state** and by
nothing else: `main.rs` hands over the `MailTransport`, the integration harness hands
over its capturing sink, and there is no `#[cfg(test)]` and no configuration flag
anywhere selecting between them (§8). A `smtp.enabled = false` toggle was rejected
precisely because it is a production path that can be misconfigured into silently
swallowing every message.

### `realtime: Arc<dyn IRealtimePush>,`

Read by exactly one flow — the successful half of
[`reset_password`](IAuthService::reset_password) — and by nothing else. Register,
sign-in, refresh and sign-out never touch it, on the same terms the mail seam is carried on.
Sign-out touching no socket is a decision rather than an omission (D110).

**Not optional, and that is the point.** A service assembled without this handle would
revoke every refresh token, send an email saying every session was signed out, and
leave a live socket open — the exact hole [`IRealtimePush`]'s doc describes, and it
would be silent. A required constructor argument is what makes "the process forgot to
wire the push" a compile error rather than a security regression discovered later, and
it is the same reason there is no `smtp.enabled = false`.

**Which implementation this is, is decided by whoever assembles the state**, as with
the sender above: `main.rs` hands over the `RedisFanout` that delivers locally and then
publishes to the other replicas, a test hands over a mock, and no `#[cfg(test)]` and no
configuration flag anywhere chooses between them (D15).

## `impl AuthService`

### `pub async fn new(`

Called once at boot, after `persistence::connect` and before the router is built (§11). It is
fallible because building the dummy hash runs the KDF, which surfaces the coarse
internal fault if the cost parameters are rejected.

`mail` and `realtime` are constructor dependencies rather than request state because no
handler sends mail or pushes directly — handlers call services (D15) — and it is the
caller's choice of implementation that makes this testable without an SMTP server or a
socket anywhere (§8, realtime-websocket-push technical-spec §7).

### `async fn issue_tokens(`

Shared by [`register`](IAuthService::register) and [`login`](IAuthService::login): both
end by issuing a pair against a now-known account. The refresh row is stamped
[`for_actor`](SessionContext::for_actor) so its `created_by` is the owning user's id
(§9). Only the token's hash is stored; the plaintext leaves in the returned pair and
nowhere else (security §3).

The access token and the refresh row carry the same `session_version`, and it is always
the version on the read that authorised the issue (D109; spec
2026-11-23-session-revocation §5, §13.7). [`register`](IAuthService::register) passes the
inserted row's (`created`), which is 0. [`login`](IAuthService::login) passes the row
whose hash it verified (`account`), never the row its `last_login` write returns: that
write can wait on a concurrent reset's lock and then return the reset's version for a
password the reset replaced, so its result stays discarded.
[`rotate_within`](Self::rotate_within) does not come here; it signs and stamps from its
own account read. A refresh row stamped with no version would take the column's default
of 0 and be refused at its first rotation on any account above 0.

### `async fn rotate_within(`

Kept separate from the transaction lifecycle so the caller can commit on `Ok` and roll
back on **every** `Err` — including the `None → InvalidRefreshToken` path — in one
place. Each `uow.repository(...)` borrow is used and dropped within this call, so the
caller's `save_changes()` / `rollback()` (which consume the unit of work) face no live
borrow.

> `let consumed = uow`

Atomically consume the presented token if it is still live. `None` is the guard
matching nothing — unknown, expired, or already-consumed (a replay) — which the
refresh contract collapses to one opaque 401 (technical-spec §8).

> `let account = uow`

Load the owning account for its role and its session version, inside the same
transaction. The D16 default read drops a soft-deleted account (CLAUDE rule 5), so a
token whose account was removed cannot mint a new pair — it fails as an invalid refresh
token.

> `if consumed.session_version != account.session_version {`

A refresh token issued under a version its account has since moved past is refused
(D109; spec 2026-11-23-session-revocation §5). It is the same
[`AppError::InvalidRefreshToken`], and so the same bytes, as an unknown token. The error
rolls the transaction back like any other, so the consume is undone and the row stays
unconsumed; it can never rotate, and the worker's sweep deletes it once its expiry is
older than the retention window (§13.8). The
account is read without `FOR SHARE`: a reset locks the account and then the refresh rows,
rotation has a refresh row locked by this point, and locking the account here would let
the two deadlock (§13.6). The comparison closes both races a reset's revocation leaves
open, a refresh in flight and a sign-in that verified the old password, whichever way
each falls. On a match the replacement is signed and stamped at the account's version.

### `async fn account_by_email<C: sea_orm::ConnectionTrait>(`

The one lookup both reset paths start from, over the pooled repository the caller
supplies as `repo` — the request path passes a pooled one, the reset path passes the
one enlisted in its unit of work, and neither can accidentally get the other's
(CLAUDE rule 7 forbids either from naming a connection at all).

**No `is_deleted` condition appears here** and none may: D16 adds it to every read, so
a soft-deleted account simply does not resolve, and both callers collapse that to the
same answer an unknown address gets (CLAUDE rule 5).

### `async fn issue_code_within(`

Two statements that must not be separable (D17): every live code for the account is
superseded, and the new one is inserted. Committing the supersede without the insert
would leave a person who asked for a code holding none and told nothing; committing
the insert without the supersede would leave two live codes, which
`charge_attempt_and_consume_match` tolerates but which the issuing path should not
create on purpose (§14 decisions 3 and 4).

Both repositories come from `uow`, so both statements run inside the transaction. The
session is [`SessionContext::anonymous`]: a reset request arrives unauthenticated, so
`created_by` is stamped `""`, exactly as a self-registration is (§6). The `attempts`
column is left unset and the schema's `DEFAULT 0` supplies a full budget; `created_on`
/ `created_by` are stamped by `add` and are never assigned here (CLAUDE rule 6).

### `fn spawn_reset_email(&self, user_id: i64, to: String, code: String)`

This is mechanism, not optimisation (technical-spec §9, D31). Awaiting the send would
put relay latency — hundreds of milliseconds, highly variable — on the response path,
on the registered branch only, which makes relay reachability an enumeration oracle:
an attacker learns precisely which addresses cause this process to contact a mail
relay. Detaching it removes that from the response entirely, and the handler's
response-time floor covers the residue.

The failure is **logged and dropped**. There is no retry and no queue *for this
message*, and that is now a choice rather than an absence: the outbox exists
(`src/utilities/workflows/worker.rs`, `outbox_messages`) and its sibling notice is on it. This one is
deliberately kept off it, because a durable row for a reset code would hold a live
one-time secret in plaintext at rest, and security.md §3 hashes reset codes precisely so
that the email is the only place the plaintext ever exists (background-task-runner
technical-spec §2(b), which also names the design to reach for — queue the *intent* and
mint the code at send time — if this message ever does need durability). Two costs come
with that and are stated in D31 rather than discovered: a dropped message is invisible
to the person waiting for it, and a spawned task is **not** covered by the
graceful-shutdown drain, which drains in-flight HTTP requests — a SIGTERM between the
202 and the relay's acceptance loses the message silently. Both are bounded by the one
thing that is not true of the queued notice: somebody is standing at a screen waiting
for this message, and asks again.

The log line carries two fields of its own and exactly two: the owning `user_id`, and a
**channel discriminator** (`error`, the `AppError`'s own `Display`, which for
[`AppError::Notify`] renders `"email notification failed"` — the reason that `Display`
interpolates its channel at all). outbound-notifications technical-spec §13 asks a
spawned sender for a third, the failure's *shape*, and that field is deliberately
**not** here.

**Why the shape is not a field of this line.** It was one — `shape` filled from the
error's source chain — and it was filled while a refused relay arrived as a string
inside `Database(DbErr::Conn(…))`. The 2026-08-03 amendment to §14 moved
`notifications::email::mail::relay_refused` onto [`AppError::Notify`], which holds a `&'static str`
channel and **no cause**: a cause is rendered straight into *this* line, and an SMTP
rejection quotes the recipient address back (security.md §2 `\[HARD\]`). Every error
this seam can produce is now that variant, so the field rendered blank on every path.
It was removed rather than left blank for two reasons: an always-empty field teaches an
operator to skip a field name, and it is the *same* name `relay_refused` writes its
eight-way classification under, microseconds earlier on this task — so a blank one here
is a second hit for the grep that finds the useful one, saying the opposite of what it
says.

The classification is not lost, and it is not repeated: it is written where it is
computed, which is the only place that still has it. An operator reading a failed mail
reads two adjacent lines from one task — that one has the shape, this one has the
`user_id`. The field comes back the day a sender returns an error that carries a cause,
and §14 already constrains what such a cause may be: a type whose `Display` is fixed
text this codebase wrote. Re-adding one field then is cheaper than reading a blank one
until then.

`error` is PII-free **by construction, not by care at this call site**: every
`AppError` reachable here renders a fixed string in `Display` (`Notify`'s channel is
`&'static str`; `Database`'s `DbErr` is a `\#[source]`, not interpolated), and every
producer that could describe the failure further is documented to withhold the
library's text precisely because an SMTP rejection quotes the envelope back.

The line carries **neither the address nor the code**: security.md §2's
`\[HARD\]` never-log list names OTP codes outright, and the address is PII. What it
carries beyond `user_id` comes from the span rather than this call: the task runs under
the request's span, so the line renders the 202's `request_id`, `route` and `uri`
(correlation-ids technical-spec §6.1). "Did this person's mail send" is answered from
the id they quote — no such line under it means the relay accepted the message, which
is all "sent" means here (D31). Nothing past the relay is observed, and the address a
person would give is never a key into this log; their request id or `user_id` is.

> `let send = async move {`

Everything the task touches is owned by it: the `Arc` handle, and two `String`s
moved in. Nothing borrows the request, so nothing keeps it alive.

> `tokio::spawn(send.instrument(tracing::Span::current()));`

A spawned task inherits no span. `Span::current()` here is the request's, because
`TraceLayer` instruments the handler's future; the span outlives the 202 by the send's
length, and no installed subscriber writes anything when it closes (§6.1).

### `fn spawn_session_revoked_push(&self, user_id: i64)`

#### This is what keeps a shipped sentence true

The password-changed notice this reset queues tells the account holder, in wording a
byte-exact snapshot test pins (`src/infrastructure/notifications/email/password_changed.rs`), that **every session
was signed out**. That was true while a session was a refresh token and nothing else:
the
reset revokes every live one in the transaction that just committed. A WebSocket
authenticated once and then held open is a session that revocation does not reach, and
the session version does not reach it either: the version is read once, at the upgrade
(D108), so moving it refuses the token's next upgrade and leaves the socket it already
opened running.

So this helper is not a demonstration of the push mechanism. Without it, adding sockets
makes that notice's sentence false and leaves an attacker who has taken an account
holding a live channel to it after the victim has taken the account back.

#### Why the message *and* the close, in that order

Both halves travel the **same** bounded per-connection queue as two variants of one
outbound item, so the ordering is by construction rather than by timing: the message is
written to the socket, then the close frame, then the connection's task exits. A client
therefore learns *why* before the transport goes away, which a bare close frame with a
reason string could not tell it reliably (§7). Criterion 26 pins the order on the wire.

**One `tokio::spawn`, not two.** Two tasks would be two schedulings with no relationship
between them, and the close could win — which is the ordering above, lost for nothing.
The two calls are sequential `.await`s inside one task, so the queue receives them in
the order they are written here.

#### Why this body is shorter than its sibling's

It has no `if let Err(...)` and emits no log line, and that is [`IRealtimePush`]'s
posture rather than a missing arm: both of its methods return `()` (D37 — the return
type is the seam between fail-open and fail-closed), so there is no error value here to
log. Nothing is being swallowed at this call site — the two failures an operator needs
to see are logged where each is detected (§16), and they are **not** equally
attributable, which is worth knowing before an incident rather than during one:

- **A client too far behind its outbound queue** is logged by the registry
  (`src/utilities/realtime/registry.rs`), at WARN, with the account id, the connection id and the
  queue depth, and no payload. That line answers *whose* socket was dropped.
- **An unreachable Redis on the cross-instance hop** is logged one layer lower, by
  `RedisHandle::publish` (`src/utilities/redis/operations.rs`) — not by `src/utilities/realtime/` — because that
  is where the failure surfaces, and it carries the channel's **namespace** and the
  redis error's `Display`, with **no account id**: `publish` is handed a channel name
  and an opaque serialized payload and is never told whose push it is. The task runs
  under the reset request's span, so that line is attributable **by request id**
  (correlation-ids technical-spec §6.1) — and the same request's "notice was queued"
  line names the `user_id`, so the account is one join away rather than on the
  channel-level line itself, which is the right half to withhold there. The residue is
  still real: this account's sockets on *other* instances stay open and unrevoked,
  because the fanout has no replay (§11.3, D31), and the id stops at the publish — the
  receiving instance's lines never carry it (correlation-ids §6.4). Sockets held by
  **this** instance are unaffected, since local delivery happens before the publish and
  does not depend on it (§11.1) — which is why this is a residue rather than a hole in
  the revocation here.

Detached and **never awaited** for the reason the reset send is, and one more: the
implementation `main.rs` registers awaits a Redis `PUBLISH` after the local delivery, so
a black-holed cache would put `redis.connect_timeout_secs` on the caller's answer.
Criterion 27 is that this push and this close are not on the response path, and criterion
28 is that a *failed* reset does neither — which is why the one call site is the accepted
arm, after the commit, and not this function's business to re-check.

> `let push = async move {`

The task owns everything it touches: one `Arc` handle and one `i64`. The message is
built inside the task from the constructor that owns its shape, so no envelope is
assembled at this call site (`realtime/message.rs`).

> `tokio::spawn(push.instrument(tracing::Span::current()));`

Under the request's span, as the reset send is: only the failures below this call
write lines, and they are what the id is for. The success path stays silent (D37).

### `async fn reset_within(`

Returns a [`Presentation`] rather than a `Result<(), AppError>` for one reason, and it
is the load-bearing detail of this whole path: **a rejected presentation has already
charged attempt budget, and that charge must commit.** Returning `Err(InvalidOtp)`
here would let the caller roll the transaction back, undoing the increment
`charge_attempt_and_consume_match` just made — and a wrong guess that costs the
guesser nothing is an unbounded guess rate against a six-digit secret (§15, §14
decision 4). So a rejection is an `Ok` value that the caller commits and *then* turns
into the error, and only a genuine fault takes the `Err` path that rolls back.

Everything below runs on repositories taken from `uow` — the account read included, so
the row the authorisation-free lookup returns cannot change under the write that
follows it. **Six** effects, one transaction (D17, §13; background-task-runner
technical-spec §4): consume the code, write the new hash, move the account's session
version on (D108), revoke every live refresh token, queue the password-changed notice,
and (implicitly) leave a failed attempt's charge standing.

The fifth is why this transaction is worth the fifth write. The notice used to be a
message the caller handed a relay after the commit, which meant a relay outage, a
process restart, or a SIGTERM in the wrong microsecond dropped it silently — and nobody
is waiting for this message, so nobody would ever find out (D55). It is now a row in
`outbox_messages`, inserted here: either the reset and its notice both commit or neither
does, and a failing insert fails the whole reset rather than losing the notice, which is
the opposite trade from the one D31 refused and is stated as such in §4. Delivery is
`src/utilities/workflows/worker.rs`'s, at least once, retried until it lands or is buried.

An acceptance carries the account's `user_id` and the queued row's id and **nothing
else** — in particular no address. It used to carry one, for the caller to send the
notice to; the worker reads `users.email` itself at send time (§7.4), so the property
"the recipient comes from the account row, never from the request" stopped being an
assertion about this function and became the shape of it: there is no parameter, field
or local on this path through which a request's address could reach a send.

> `let Some(account) =`

An unknown or soft-deleted account is a rejection, not an error: `InvalidOtp` is
the single opaque answer all six causes share (§11), so nothing distinguishes this
from a wrong code. Nothing has been written, so committing is a no-op.

> `let consumed = uow`

The verify primitive. On a match it consumes that row; on a miss it charges the
attempt against **every** live code for the account and kills the ones that reach
the cap — which is what makes two outstanding codes share one budget of five rather
than buy two (§14 decision 4). The comparison inside is constant-time.

> `let auth = &self.settings.auth;`

Argon2id, under `spawn_blocking` inside the primitive (CLAUDE rule 11, security §3).
Deliberately **after** the code is verified rather than before: every failure path
skips it, which is what §9 says it may assume, and it also means a stranger spraying
wrong codes cannot spend this process's CPU. The accepted cost is that the
transaction stays open across the hash; hashing first would trade that for paying
Argon2 on every rejected guess, which is the worse side of the trade.

The hash runs on `permit`, through the permit's own `hash_password`. `reset_password` took
it before it opened this transaction and handed it in (D105; resource-bounds technical-spec
§6). So the accepted cost is one hash and no more: the transaction is open across the hash,
and the hash can no longer queue behind others while it is open. Each
`return Ok(Presentation::Rejected)` above drops the permit unused, and so does an error from
either read. The place in the queue goes back at once.

**Nothing here takes a second permit.** The free `hash_password` waits for one of its own.
Called here, it would put the wait back inside the transaction, which is what taking the
permit ahead exists to prevent. Called while this permit is still held, it would also wait,
with one core, for the very permit that is held, for ever (`docs/core/extensions/password.md`,
under `HashPermit`). A test fails on the second of those
(`a_reset_takes_its_permit_before_its_transaction_and_needs_no_second`, phase 2). None fails
on the first: a version that drops `permit` and then calls the free function passes every
test, so it is a reader's to catch.

> `let actor = SessionContext::for_actor(account.user_id.to_string());`

The account is known now, so the write is stamped as the account itself — the same
after-the-fact session `register` and `refresh` build (§6). Only `password_hash`
changes; `update` stamps `updated_on` / `updated_by` (CLAUDE rule 6).

> `.bump_session_version(account.user_id)`

The access tokens' half of ending every session (D108; spec 2026-11-23-session-revocation
§4). Every token issued before this reset carries the version it moves past, and the guard
refuses a token whose version is not the account's, so this one statement retires all of
them, at the next request and at the next upgrade. Same transaction, same `actor`, after the
password write, so the lock order (code, account, refresh tokens) is unchanged: that write
already holds the account's row. It is an increment in the database, not the version read
above plus one, so no concurrent writer can lose it (§13.4). Its count is not read, because
the password write has just shown the row exists.

> `uow.repository::<refresh_token::Entity>(&actor)`

§13, in the same transaction as the writes above. Reset is the recovery path for a
*compromised* account: leaving a refresh token live would hand the account straight
back, because the attacker keeps rotating and minting a fresh one each time. The access
tokens are the bump's, above.

> `let queued = uow`

The notice, queued rather than sent (background-task-runner technical-spec §4).
Fifth write, same transaction, same `actor` session as the three above it — so
`created_by` is the account's own id and `add` stamps it, exactly as it stamps the
password write beside it (CLAUDE rule 6). `attempts` and the two terminal columns are
left unset for the database's defaults; there is no payload column and no address
column to fill, because the row cannot hold either (§3).

**Its error is deliberately not caught.** A `let _ =` here would put the silent loss
back one layer down, which is the whole reason this row exists: a failing insert
rolls the reset back, the client gets a 500, and the code is still redeemable (§4,
criterion 2). The failure it buys instead is a database that accepted four writes
and refused a fifth — which in practice means the migration has not been applied.

The inserted row is kept for its id alone, which leaves here on the acceptance and is
logged by the caller only once the `COMMIT` has returned (correlation-ids §6.3).

> `next_attempt_at: Set(consumed.consumed_at.unwrap_or_else(Utc::now)),`

Due at the instant this presentation was judged against: the stamp the
guarded redeem wrote on the row it just returned, so the notice is due the
moment the transaction commits and the first pass after it takes the row.
`unwrap_or_else` rather than `expect`, for CLAUDE rule 1 — the redeem sets
this column in the same statement that returns the row, so the `None` arm is
unreachable, and a clock read is the right answer if it ever is not.

## `enum Presentation`

It exists because "the code was wrong" and "the database broke" have to reach the
transaction's fate differently, and one `Result` cannot say both. A rejection is an `Ok`
value: its transaction **commits**, because the failed attempt it charged has to be
durable (§14 decision 4, §15). Only a real fault is an `Err`, and only that rolls back.

### `Accepted`

It carries the account's identity rather than being a bare marker because the push
needs it and **it does not come from the request**: `user_id` is read off the `users`
row inside the transaction that changed it.

**It used to carry the account's address too, and no longer does** — the field existed
only to hand a recipient to the send the caller then spawned. The notice is a queued row
now and `src/utilities/workflows/worker.rs` resolves the recipient from `user_id` at send time
(background-task-runner technical-spec §4, §7.4), so an address on this variant would be
a value with nowhere to go and a place for a request's address to be put back.

## `impl IAuthService for AuthService`

### `async fn register(`

> `let password_hash = hash_password(`

Hash before the insert; the Argon2 work already runs under `spawn_blocking` inside
the primitive (CLAUDE rule 11).

> `let model = user::ActiveModel {`

Anonymous session → `created_by = ""` for a self-registration (§9). No existence
pre-check: a race resolves at the partial unique index and is mapped below.

### `async fn login(&self, email: &str, password: &str) -> Result<IssuedTokens, AppError>`

> `self.dummy_hash.verify(password.to_owned()).await?;`

Unknown email (and, via D16, a soft-deleted one): spend one real Argon2
verification against the dummy hash for timing parity, then the identical
opaque 401 (technical-spec §7, decision 4). Never a short-circuit.

> `let actor = SessionContext::for_actor(account.user_id.to_string());`

Stamp `last_login` as the account itself. Only the one column changes; `update`
stamps `updated_*` from the session (CLAUDE rule 6) and touches nothing else.

### `async fn refresh(&self, refresh_token: &str) -> Result<IssuedTokens, AppError>`

> `let token_hash = refresh::hash(refresh_token);`

Look the token up by its hash — the lookup is the check, since only a holder of the
plaintext can produce this (technical-spec §8). The plaintext is never logged.

> `Err(err) => {`

Roll back on every failure path — the consume, the account load, the version
comparison, and the replacement insert all share this one transaction, so a partial
rotation never commits (D17). A token refused for its version is rolled back with the
rest, and its row stays unconsumed (D109).

### `async fn logout(&self, refresh_token: &str) -> Result<(), AppError>`

> `let token_hash = refresh::hash(refresh_token);`

The hash rotation looks a token up by, so the token this spends is the one a refresh would
have accepted. The plaintext goes no further than this line: it is in no statement, no
bound value and no log line, and the unit test reads the first two.

> `self.db`

One [`consume_if_live`] on the pool, under [`SessionContext::anonymous`], and **no
transaction** (D110; session-revocation technical-spec §13.12). The guarded
`UPDATE … RETURNING` is atomic by itself: when two sign-outs, or a sign-out and a
rotation, race on one token, exactly one of them spends it (D25). A unit of work around
one statement would add a `BEGIN` and a `COMMIT` and protect nothing. The session stamps
nothing, because the consume sets `consumed_at` alone and `refresh_tokens` has no
`updated_*` columns; anonymous is right because sign-out never learns whose token it was.
Revoking is not the alternative it looks like: `revoke_all_for_user` ends every device's
token, and a single-token revoke is this consume under another name.

> `Ok(())`

Whatever row came back. `None` is the guard matching nothing — a token that was spent,
unknown or expired — and sign-out answers it exactly as it answers a live one
(session-revocation technical-spec §13.11).
A 401 there would be a liveness oracle with a second door, and there is nothing a client
could do with the difference. **The timing is not equalised:** a live token writes a row
and a dead one does not, inside the same statement. A refresh already tells a holder
whether a token is live, so this tells them nothing new. **Nothing is reported to the
limiter**, because a dead token is not a failure here: a tab signing out after another
tab already did would otherwise escalate its own source (§13.14 there). And **no log
line** is written, on either outcome.

What sign-out does not end, each stated so that nobody has to discover it (§6 there):

- **The access token** issued with the refresh token. It is accepted until it expires,
  up to `auth.access_ttl_secs` (Q7's default). Ending it early needs D108's increment,
  which signs every device out, or a denylist.
- **A socket.** None is touched (Q8's default). One opened with that access token closes
  at the token's expiry with `4002`. Closing the account's sockets would close every
  device's.
- **Another device's session.** The session version does not move, and
  `revoke_all_for_user` is not called. Signing every device out has no route (Q4).
- **The token that replaced a rotated one.** A token already rotated is spent, so signing
  it out ends nothing, and its replacement stays live: no row ties the two. A replay is not
  told apart either, because `consume_if_live` answers `None` for a spent token and an
  unknown one alike (D111).

### `async fn request_password_reset(&self, email: &str) -> Result<(), AppError>`

> `let account = Self::account_by_email(`

The account lookup, on the pool and outside any transaction. An unknown address —
and, via D16, a soft-deleted account — stops here and answers exactly as a
registered one does: `Ok(())`, no row written, no message sent, nothing logged. See
the trait's doc comment before making this fail (technical-spec §9).

> `let issued = reset_code::generate()?;`

Six digits from the OS CSPRNG. `plaintext` is mailed and never stored; `hash` is
stored and never mailed — the two fields are named for their destinations so this
cannot be got backwards (`core/extensions/reset_code.rs`). Neither is logged, here or anywhere.

> `let uow = self.db.begin_transaction().await?;`

Supersede-then-insert, in one transaction (D17). Asking twice replaces a code rather
than accumulating one; the pair is atomic so neither half can land alone.

> `self.spawn_reset_email(account.user_id, email.to_owned(), issued.plaintext);`

Detached, and only reached once the code is durable — a message carrying a code that
no committed row will accept is worse than no message. Nothing after this line waits
on the relay (§9, D31).

### `async fn reset_password(`

> `let code_hash = reset_code::hash(code);`

Hash the presented code once, outside the transaction: it is a pure SHA-256 over six
bytes, the stored form is what the repository compares in constant time, and the
plaintext goes no further than this line (`core/extensions/reset_code.rs`, security §3).

> `let permit = HashPermit::acquire().await?;`

The reset's place in the hashing queue, taken **before** the transaction on purpose (D105;
resource-bounds technical-spec §6). The wait has no deadline of its own and lasts as long as
the hashes ahead of it. Here it holds nothing. One line lower it would hold a pool
connection and an open transaction for as long as it lasted, and left to the free
`hash_password` inside `reset_within` it would hold the lock on the code's row as well. An
error here returns before a transaction exists, so there is nothing to roll back.

The rule runs one way. The reset does hold its permit while it waits for a connection, which
`database.acquire_timeout_secs` bounds, and through the read or two that decide its
presentation. It gives the permit back when the presentation is decided: at once on a
rejection, and when the hash ends on an acceptance. What that costs with the pool exhausted,
and with one core, is §6's "What it costs".

> `let uow = self.db.begin_transaction().await?;`

One unit of work over the whole presentation (D17, §13). `charge_attempt_and_
consume_match` issues three statements, and on a pooled connection those would be
three autocommits — so the repository it runs on has to come from here, not from
`self.db`, or the guard is not atomic across them.

> `Ok(outcome) => {`

**Both outcomes commit**, which is the one thing to be careful of on this path.
A rejection has charged the failed attempt against every live code for the
account, and rolling that back would return the budget it spent — an unlimited
guess rate against a 19.93-bit secret (§14 decision 4, §15). See `Presentation`.

> `Presentation::Accepted {`

Past the `?` above, so the `COMMIT` has returned: the new password hash,
the consumed code, the revoked tokens **and the queued notice** are all
durable together. Nothing is sent from here — the notice left this path
in the commit that made it a row (background-task-runner technical-spec
§4), which is what makes "a relay outage changes neither the content nor
the timing of this answer" structural rather than a property of a
`tokio::spawn`.

> `tracing::info!(`

The left half of the join into the worker's delivery lines, which
key on `message_id` (`src/utilities/workflows/worker.rs`) — same spelling, and bare so
it is the same JSON number rather than a string. After the `COMMIT`,
so no rolled-back row is ever named; `INFO` because production runs
at `info` and a join whose first half is filtered out answers nothing
where it is asked (correlation-ids technical-spec §6.3).

> `self.spawn_session_revoked_push(user_id);`

The one thing still detached here, and the same commit is behind it:
the revoked refresh tokens are durable, so telling this account's
sockets that their session is gone reports something that has
happened. It stays detached rather than joining the queue because a
*replayed* push would disconnect the legitimate owner's new session
— durability is what this message must not have (§2(c)) — and it is
what makes the queued notice's "every session was signed out" true
of a socket, which no refresh-token revocation reaches
(realtime-websocket-push technical-spec §7).

> `Err(err) => {`

A genuine fault: the consume, the password write, and the revocation share this
transaction, so no partial reset commits — in particular, never a revoked
session set beside an unchanged password.

## `fn map_unique_violation(err: AppError) -> AppError`

The partial unique index (`WHERE is_deleted = false`) surfaces a duplicate live email as a
`DbErr` whose `sql_err()` is a [`SqlErr::UniqueConstraintViolation`]. That — and only that
— becomes the 409; any other `DbErr` stays [`AppError::Database`] and 500, so the
constraint name never reaches the body (§15, security §11). A non-`Database` error passes
through unchanged.

## `mod tests;`

### `const ACCOUNT_ADDRESS: &str = "account@example.com";`

Deliberately **different** from [`REQUESTED_ADDRESS`], which is a state production
cannot reach — the row is found *by* the address the request carried (D27 canonicalises
it), so the two are equal there. `MockDatabase` ignores the filter and hands back
whatever row it was given, which used to be the only place in the suite where "the
recipient came off the row" and "the recipient came off the request" were
distinguishable at all.

**Nothing distinguishes them here any more, and that is the improvement.** The reset no
longer chooses a recipient: it queues a row carrying `user_id`, and `src/utilities/workflows/worker.rs`
reads `users.email` when it sends (background-task-runner technical-spec §4, §7.4). A
property that needed a mock to observe is now a property of the types — there is no
address on this path to observe. The pair is kept because a reset request still names an
address and the row still holds one, and a future change that reintroduced a recipient
here would want them back.

### `const ONE_REQUEST: StdDuration = StdDuration::from_millis(50);`

The semaphore is private to `core/extensions/password.rs`, so the reset's test cannot take
every permit in one request, as the bound's test does. It asks `HashPermit::acquire` for one
at a time, and each request gets this long. A request that is still waiting when it ends is
dropped, which takes it out of the queue. See `every_hash_permit`.

### `const THE_TAKING: StdDuration = StdDuration::from_secs(30);`

The one deadline over the whole taking, however often it starts over. A correct tree needs
milliseconds, or as long as the bound's test keeps permits out of reach, which is more than a
second. Running into this deadline fails the test. If it ever does, the answer is not a
test-only way into the semaphore (resource-bounds technical-spec §11).

### `const A_SHORT_WAIT: StdDuration = StdDuration::from_millis(100);`

Phase 1 gives the reset this long, and the reset must still be waiting when it ends. A
timeout that must elapse cannot flake towards failure on a slow machine. It could pass
wrongly only if a reset that waits for no permit took longer than this over an empty mock.

With `ONE_REQUEST` it is also how long the reset's test keeps every permit: about 150 ms,
and then phase 2's one hash at 8 KiB. The bound's test (`tests/core/extensions/password.rs`)
allows another test a quarter of its one-second window, and a change to any of the three
figures keeps that ratio.

### `const A_DEADLINE: StdDuration = StdDuration::from_secs(10);`

Phase 3 waits this long for a permit because the bound's test may be keeping every one out
of reach for more than a second. Phase 2 uses it too, and on a correct tree needs none of
it: a `reset_within` that hashes on the permit it was handed asks the semaphore for nothing.
A tree that takes a second permit there runs the whole of it, with this test holding every
permit throughout. The bound's test waits no longer than ten seconds itself, so on that tree
it can fail beside this one.

### `type Pushes = Arc<Mutex<Vec<Push>>>;`

The order is the assertion, not a detail of the recorder: criterion 26 is that a client
receives the message and *then* the close, and one `Vec` in call order is the only place
a service test can see that. A recorder rather than `mockall` sequencing for one
reason: the push is **spawned**, so an expectation that fails does so on a detached
task, where the panic is swallowed by the `JoinHandle` nobody joins and the test passes
anyway. A value the test reads back in its own body fails in its own body. (The mail
seam needs no such recorder any more: the only expectation left on it is `never`, and a
`never` that fires does so on the caller's own thread, because nothing on this path
spawns a send.)

### `fn cheap_settings() -> Settings`

> `base_url: "https://sms-provider.invalid".to_owned(),`

Inert: no code path calls the SMS channel (outbound-notifications
technical-spec §8), and nothing in this module constructs a client.

> `backoff_source_failure_threshold: 10,`

The production defaults; nothing in this module reads them.

> `realtime: RealtimeSettings {`

The committed defaults; nothing in this module reads them.

> `worker: WorkerSettings {`

The committed defaults; nothing in this module reads them.

> `rate_limit: RateLimitSettings {`

The committed defaults; nothing in this module reads them.

> `docs: DocsSettings { enabled: true },`

The committed development default. Nothing in this module reads it yet —
the route that does arrives with the commit that mounts the document.

### `fn a_sender_that_must_not_be_asked() -> MockIEmailSender`

Criterion 1, as a `mockall` expectation rather than as a comment: after a successful
reset "the mail sink has been asked to send no notice — nothing is sent on the request
path or by a task the request left behind". Both halves are covered by one `never`,
because a `never` that fires panics wherever the call was made from, and the only way it
could fire from somewhere this test cannot see is a `tokio::spawn` — which is what
[`let_the_detached_send_run`] gives its turn before the assertions run.

`send_password_reset` is `never` too: no branch of `reset_password` sends the first
message either, and a build that confused the two would be caught here rather than by
an address assertion that no longer exists.

### `fn a_recording_push() -> (MockIRealtimePush, Pushes)`

Both methods return `()` (D37, realtime-websocket-push technical-spec §7), so there is
no failure to simulate here and no refusing variant to pair with
[`a_recording_sender`]'s: the trait offers a caller nothing to react to, which is what
makes the service's helper a body with no error arm.

### `async fn let_the_detached_send_run()`

`#[tokio::test]` runs a **current-thread** runtime, so a `tokio::spawn`ed task makes no
progress until the test's own task yields to the scheduler; asserting immediately after
`reset_password` returns would see an empty recorder whatever the code did.
`yield_now` puts the caller at the *back* of the run queue, so everything already queued
— the send — is polled before the assertion runs, and the mocked send finishes in one
poll because its future is ready when it is first polled. A handful of turns rather than
one so that an implementation which awaits something else first is still observed, and
no `sleep` anywhere: a wall-clock wait would trade a deterministic result for a slow one
that is flaky on a loaded machine.

### `async fn service_over_an_empty_account_table() -> (AuthService, DatabaseConnection)`

Both reset paths open with that lookup, so an empty result set is the "no such live
account" branch of each — which via D16 is also the soft-deleted branch, since the
deleted row never reaches the service to be recognised. The connection is returned
alongside so a test can read the statements back out of it.

### `async fn service_over_an_empty_account_table_sending(`

The push seam is a recorder whose tape is dropped: no branch reachable from an empty
account table pushes anything, and a test that means to *check* that takes the tape
through [`service_over_an_empty_account_table_pushing`].

### `async fn service_over_a_redeemable_code(`

The order is the one `reset_within` issues them in and the mock has no other way to
match them, so a change to that sequence surfaces here as a missing result rather than
as a silent pass. The last of the seven is the notice, queued inside the transaction
(background-task-runner technical-spec §4) — a build that dropped the enqueue would
leave that result unconsumed rather than failing, which is why one test reads the
statements back instead of trusting the fixture.

The connection is returned alongside the service on the terms its empty-table sibling
gives, so a test can read those statements out of it.

The push seam is a recorder whose tape is dropped: the tests that read the tape use
[`service_over_a_redeemable_code_pushing`].

### `fn a_queued_notice() -> outbox_message::Model`

Every value here is the **database's** answer, not the service's input: `add` returns
what the insert returned, and nothing on the reset path reads it. It exists so the mock
has a result to give for the seventh statement — a fixture, not an assertion. What the
service actually wrote is asserted from the statement log, where the columns it named
are visible.

### `fn statements(conn: DatabaseConnection) -> Vec<String>`

The values are deliberately left behind: this path's parameters are a code hash and an
Argon2 digest of a password, and an assertion message that printed them would put them
in CI output (security.md §2 `\[HARD\]`). The SQL carries placeholders, so it says which
statements ran and in what order without saying what was in them.

### `async fn every_hash_permit() -> Vec<HashPermit>`

How the reset's test comes to hold every hashing permit from outside the module that owns
them (resource-bounds technical-spec §11). The semaphore is private, and no item is added
under `src/` to reach it, so the permits are had the way production has them: one
`HashPermit::acquire` each. The count is the bound's own definition: the cores this process
may use, or one where that cannot be read (D105).

> `Err(_) => held.clear(),`

A request that times out gives back every permit taken so far, and the taking starts over.
It gives them back, and does not simply wait, because of the bound's test
(`tests/core/extensions/password.rs`), which asks for the whole set in one request. A waiter
in tokio's queue keeps what it has been handed while it waits for the rest. Two parties each
holding part of the set and waiting for the other's part would never finish. A request that
times out leaves the queue and returns what it was assigned, so this side always yields.

> `let held = timeout(THE_TAKING, taking)`

The one deadline over all of it. Running out of it drops the taking, and whatever it held
goes back with it.

> `assert!(`

The helper checks itself: with as many permits held as the bound says there are, one more
request must time out. If the count here ever differed from the one in
`core/extensions/password.rs`, a permit would be left free. Phase 1 below would then fail a
correct tree, and phase 2 would pass a broken one.

### `async fn service_signing_out_over(conn: &DatabaseConnection) -> AuthService`

The three sign-out tests share it, and each primes `conn` with the one answer its consume
gets. The caller keeps the connection, so a test can read the statements back out of it.

> `realtime.expect_send_to_user().never();`

Both push methods are `never`, as both sends are in [`a_sender_that_must_not_be_asked`]:
sign-out touches no socket (D110; session-revocation technical-spec §13.15, Q8's default).
A call on the test's own task panics there. A call from a spawned task counts against the
`never`, and the mock's drop check fails the test when the service is dropped at its end,
provided the task ran before then. Nothing here yields to let one run, because sign-out
spawns nothing.

### `async fn an_unregistered_address_is_accepted_and_nothing_is_sent()`

> `let (service, _conn) = service_over_an_empty_account_table().await;`

§9, the whole of it on this side: the answer for an address with no account is the
same `Ok(())` a registered one gets. `MockIEmailSender::never` makes the second half
an assertion rather than a comment — a message to an address that never registered
would be the oracle in its most direct form.

### `async fn an_unregistered_request_writes_nothing_and_opens_no_transaction()`

> `let (service, conn) = service_over_an_empty_account_table().await;`

The other half of §9's parity: the unregistered branch must be *cheaper*, not
differently shaped in a way the response-time floor is not sized for. One statement
total — the lookup — and no `BEGIN`, because there is nothing to make atomic.

### `async fn the_account_lookup_carries_the_soft_delete_predicate()`

> `let (service, conn) = service_over_an_empty_account_table().await;`

CLAUDE rule 5 / D16 from the caller's side: this service hand-writes no `is_deleted`
condition, so if the repository ever stopped adding one, a soft-deleted account
would silently become resettable. Pinned on the generated SQL because that is the
only place the absence would be visible.

### `async fn an_unregistered_address_cannot_be_reset()`

> `let (service, _conn) = service_over_an_empty_account_table().await;`

The mirror of the request path's silence: on the reset side an unknown account is
the same opaque `InvalidOtp` a wrong code gets (§11). Six causes, one answer — if
this ever became `NotFound`, the endpoint would answer the question the whole flow
is built to refuse.

### `async fn a_rejected_presentation_commits_rather_than_rolling_back()`

> `let (service, conn) = service_over_an_empty_account_table().await;`

The one thing on this path that is easy to get backwards, and expensive: a rejection
has charged attempt budget against every live code for the account, and rolling that
back would hand the budget straight back — an unmetered guess rate against a
six-digit secret (§14 decision 4, §15). The `Presentation` enum exists only to make
this true; this test is what stops a later "tidy-up" from collapsing it into
`Err(InvalidOtp)` and taking the rollback arm.

### `async fn an_accepted_reset_queues_the_notice_inside_the_transaction_before_the_commit()`

> `let (service, conn) =`

Criterion 1 at the service seam, and the whole of this box on this side. The notice
is **not a message this service sends**: it is a row inserted beside the password
write, in the same transaction, before the `COMMIT` (background-task-runner
technical-spec §4). Three things have to be true at once for that to mean anything,
and each is asserted separately below, because each fails differently:

1. **The insert happened.** A build that simply deleted the spawn and queued nothing
   would pass a sender's `never` and lose every notice silently — which is the exact
   failure D55 recorded and this slice closes.
2. **It is inside the transaction, ahead of the `COMMIT`.** Outside it, a crash
   between the two writes leaves a changed password with no notice, or a notice for a
   change that did not happen. Atomicity is the property, so the position in the
   statement stream is the assertion (D17).
3. **Nothing was handed to the mail sender** — not on the caller's thread, and not on
   a task the request left behind, which is what the turns below give a chance to
   run. This is the half that used to be two tests of its own, and it is now one
   `never` on the sender, which panics wherever the call is made from.

> `assert!(`

The columns the insert names, which is where "the row cannot hold a secret" stops
being a property of the migration and becomes a property of this call: `kind`,
`user_id`, `next_attempt_at`, and the audit pair `add` stamps (CLAUDE rule 6). No
recipient, no payload — and `attempts` absent, so the column's `DEFAULT 0` applies
rather than a number this service chose.

### `async fn an_accepted_reset_bumps_the_session_version_after_the_password_and_before_the_commit()`

Criterion 11 at the service seam (spec 2026-11-23-session-revocation §4). The version moves
inside the reset's transaction, after the password write and before the revocation and the
`COMMIT`, so the position in the statement stream is the assertion, as it is for the notice
above (D17). A second bump needs no assertion of its own: it would take the revocation's
result from the fixture, and the reset would fail.

> `let password = at("password write", &|sql| {`

Each statement is found by what its `SET` list assigns (`assigns`), not by the table it
names. The password write and the bump are both an `UPDATE "users"`, and the account's
`SELECT` and the write's `RETURNING` name `session_version` too.

### `async fn a_rejected_reset_bumps_nothing()`

Criterion 11's other half. A wrong code against a live one is the rejection that goes
furthest, past the account lookup and the code load to the charge, so it is the one a
misplaced bump could reach. The unknown-account rejections above stop at the first
statement. The charge is the control: a presentation that never reached it would bump
nothing either way. A bump here would let anyone who knows an address sign its owner out
by guessing wrong.

### `async fn a_rejected_presentation_queues_nothing()`

> `let (service, conn) =`

Criterion 3. The enqueue sits on the accepted path alone, so every failing cause —
here the unknown account, which via D16 is also the soft-deleted one — must leave the
queue empty. A row on this branch would be worse than noise twice over: it tells
somebody their password changed when it did not, and it answers the enumeration
question the whole flow is built to refuse — one message later rather than one
response earlier, which is not better.

The rejection still commits (see `a_rejected_presentation_commits_rather_than_rolling_
back`), so "nothing was queued" here is a statement about what the transaction
contained, not about it having been rolled back.

> `let_the_detached_send_run().await;`

The same turns the successful case needs, so "nothing was sent" is a fact about the
implementation rather than about the assertion running first.

### `async fn a_successful_reset_pushes_session_revoked_and_then_closes_the_sockets()`

> `let (realtime, pushes) = a_recording_push();`

Criterion 26 at the service seam, and the security half of this box: the sockets the
account holds are the one kind of session refresh-token revocation cannot reach, so
without these two calls the password-changed notice's "every session was signed out"
becomes false the moment a socket exists.

**The order is the assertion.** The message first, so the client learns *why*; the
close second, so the transport goes away after it. Both travel one per-connection
queue, which is what makes the order a property of the code rather than of timing —
and the recorder is a single `Vec` in call order so a swap fails here rather than
downstream in `tests/realtime.rs`.

> `user_id: 7,`

The account id off the row the reset resolved, not anything the request
carried — the same property the notice's recipient has.

### `async fn the_reset_returns_before_anything_is_pushed()`

> `let (realtime, pushes) = a_recording_push();`

Criterion 27, and deterministic for the reason its sibling
`the_reset_returns_before_the_notice_is_sent` sets out: `#[tokio::test]` is a
current-thread runtime and `reset_password` has no await point between the spawn and
its return, so a detached task cannot have been polled by the time this line runs.

It matters more here than it does for the mail. The implementation `main.rs`
registers awaits a Redis `PUBLISH` inside `send_to_user` (§11.1), so an inline call
would put `redis.connect_timeout_secs` on the answer to a password reset — a flow
whose response time is a deliberately flattened, security-relevant quantity.

> `let_the_detached_send_run().await;`

And it does land, so the assertion above is about *when* rather than about a push
that never happens.

### `async fn a_rejected_presentation_pushes_nothing_and_closes_nothing()`

> `let (realtime, pushes) = a_recording_push();`

Criterion 28. Both calls hang off the accepted arm alone, after the commit, so every
failing cause — here the unknown account, which via D16 is also the soft-deleted one
— must leave every socket the account holds open and untouched. A close on this
branch would let anyone who can guess an address sign that account out of its live
connections, which is a denial of service handed to an unauthenticated caller; a
message on it would say a session was revoked when nothing was.

> `let_the_detached_send_run().await;`

The same turns the successful case needs, so "nothing was pushed" is a fact about the
implementation rather than about the assertion running first.

### `async fn a_reset_takes_its_permit_before_its_transaction_and_needs_no_second()`

The reset's test (resource-bounds technical-spec §11; criterion 11). It is one function in
three phases, because the phases share one set of permits, and in sequence none of them can
be the reason another passes. Both services are built before any permit is taken:
`AuthService::new` computes its dummy hash and needs a permit of its own.

> `let waiting = timeout(A_SHORT_WAIT, a_reset()).await;`

**Phase 1, the permit comes first.** With every permit held, a reset for an address nobody
registered gets `A_SHORT_WAIT`, and it must still be waiting when that ends. The elapsed
timeout drops the reset. **Observable: whether the reset completes while the test holds
every permit, and what the mock's log holds once the waiting reset has been dropped.** The
log must be empty: no `BEGIN` and no lookup.

**The log is read after the drop, and that order is the test.** SeaORM's mock records a
transaction when it ends and not when it begins, so one that is still open is not in the
log. A dropped one is: its `Drop` rolls it back, and the log then holds `BEGIN` and
`ROLLBACK`. With the acquire one line lower, after `begin_transaction`, the timeout still
elapses, and the log assertion is the one that fails, on those two entries. With no acquire
ahead of the transaction at all, the reset completes inside the timeout and the first
assertion fails.

> `let uow = redeeming`

**Phase 2, a handed permit is enough.** Still holding every permit, the test opens a unit of
work on the second service and calls `reset_within` itself, with one of the permits it
holds. **Observable: whether a reset handed one permit redeems its code while the test holds
every other.** A correct `reset_within` asks the semaphore for nothing, so nothing another
test does can hold it up. One that took a second permit would wait for ever, as it would in
a deployment with one core, and here it runs into `A_DEADLINE`.

This is the one test in the file that calls a private method where the others go through
the contract. Rejected: `reset_password` on the second service while the test holds every
permit but one. The reset would ask the semaphore for the last permit while the test held
the rest. A whole-set request from the bound's test arriving in between would be handed that
one and wait for the others, and each side would wait on the other until a deadline failed a
correct tree.

> `uow.save_changes().await.expect("phase 2: the mock commits");`

The unit of work is ended as the service ends it. One that is dropped unfinished logs an
error, which would be noise in a passing test.

> `drop(held);`

**Phase 3, released, the reset completes.** The reset of phase 1, made again, must answer
`InvalidOtp` under `A_DEADLINE`. **Observable: whether the reset that could not start
completes once the permits are back.** The lookup the fixture primed was never consumed in
phase 1, so it is there to answer this one.

**What this test does not catch** is a `reset_within` that drops its permit and then calls
the free `hash_password`. It would wait for a permit inside its transaction, which is what
taking one ahead exists to prevent. It deadlocks nothing, because the handed permit is free
again by the time the second is asked for. So no phase observes it, and it is a reader's to
catch (see `reset_within`, above).

### `async fn a_rejected_reset_computes_no_hash()`

Criterion 12, and a pin: it passes with the reset's permit taken ahead and it passed before.
What it pins is the trade `reset_within` keeps, that every failure skips the hash, which
nothing pinned before (resource-bounds technical-spec §6, §11).

> `let control = hash_password(`

The control comes first. Argon2's smallest memory cost is 8 KiB (`MIN_M_COST`), so the free
`hash_password` at 7 is an error, and it is the error a reset that hashed would return.
Without the control, a cost the KDF turned out to accept would let the assertion below pass
whatever the reset did. The `Ok` side is mapped to a fixed text before it can reach the
assertion's message, which must not print a password hash (security.md §2 `\[HARD\]`).

> `service.settings = Arc::new(settings);`

The low cost goes in after construction, through the private field. It cannot go in at
construction: `AuthService::new` computes its dummy hash from the same settings and would
fail there.

> `let rejected = service`

A reset for an address nobody registered still answers `InvalidOtp`. Had it hashed, it would
have answered `Err(AppError::Database(_))`, as the control did. With the hash moved ahead of
the account lookup, that is what this assertion reports.

It pins the unknown-address cause only. No fixture in this file primes a registered account
with a code that does not match. Both causes are shown at a real cost against a running
server (resource-bounds technical-spec §19 2.2, step 6).

### `async fn logging_out_a_live_token_consumes_it_in_one_statement_outside_a_transaction()`

Criterion 13 at the service (session-revocation technical-spec §11, §13.12).

> `let issued = refresh::generate().expect("the OS supplies the token's entropy");`

A real token from the real generator, so the file holds no credential-shaped literal for
the pre-commit secret scanner to flag, and the plaintext and its hash are a pair the
assertions can look for.

> `.append_query_results([vec![refresh_token::Model {`

The suite's first `refresh_token::Model` literal. It is the row as Postgres returns it from
the consume's `RETURNING`, already spent. It is queued as a **query** result: on Postgres,
`exec_with_returning` reads the query queue, and an exec result here would leave the consume
with nothing to read and `logout` with an error (session-revocation technical-spec §17.1).

> `let printable: Vec<String> = executed`

The SQL, with the plaintext and its hash blanked, is the only statement text a message here
prints, and no message prints a bound value (security.md §2 `\[HARD\]`). The first message
prints the outcome, which cannot hold the token: `logout`'s one error is a database fault.

> `.any(|statement| statement.sql.eq_ignore_ascii_case("BEGIN")),`

First, so that a sign-out wrapped in a unit of work fails here and not on the count. The
mock logs a statement outside a transaction as a transaction of one, and a unit of work as
`BEGIN`, its statements and `COMMIT`. This is the box's probe: with the consume wrapped,
this assertion fails and prints the three statements.

> `assigns(&executed[0].sql, "refresh_tokens", "consumed_at"),`

The one statement is an `UPDATE "refresh_tokens"` whose `SET` list writes `consumed_at`: the
guarded consume, and not some other write to the table.

> `bound.contains(&&Value::from(issued.hash.clone())),`

The control. The consume must bind the token's hash, so the bound values are known to be
read from the right place. Without it, the last assertion would pass vacuously on a
statement with no values at all. Its message gives only how many values there were.

> `.any(|value| format!("{value:?}").contains(&issued.plaintext)),`

The plaintext is in no bound value, read through each value's `Debug` so that a value
merely containing it is caught too. The assertion above it does the same for the SQL text.

### `async fn logging_out_a_dead_token_is_ok()`

Criterion 14 at the service. The consume's `RETURNING` is empty, which is how a spent, an
unknown and an expired token all reach the service, and the answer is still `Ok(())`.

### `async fn a_database_fault_while_logging_out_is_a_database_error()`

The method's one error. A query error from the consume comes back as
[`AppError::Database`], the coarse 500, and not as anything that would tell a caller about
the token.

### `fn a_non_database_error_passes_through_unmapped()`

> `assert!(matches!(`

The mapper must not turn an unrelated failure into a registration conflict — only a
unique violation is `EmailExists`. A `NotFound` stays a `NotFound`.

### `fn a_non_unique_database_error_stays_the_coarse_internal_fault()`

> `let mapped = map_unique_violation(AppError::Database(DbErr::Custom(`

A generic `DbErr` (no unique violation) must remain `Database`/500, never be
laundered into a 409 that would leak "this email exists" for an unrelated fault
(§15, security §11). The positive branch — a real unique violation → `EmailExists`
— needs a live index and is exercised by the integration race test (tasks.md).
