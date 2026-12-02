# `src/core/utilities/realtime.rs`

## `pub trait IRealtimePush: Send + Sync`

D15's shape unchanged: the contract here, the implementations behind it in `src/utilities/realtime/`,
an `Arc<dyn IRealtimePush>` on `AppState` with a [`FromRef`], and a `MockIRealtimePush` for
the service tests that must not open a socket to exercise a code path that pushes.

There are **two** implementations, one wrapping the other, and which of them `AppState` holds
matters to a caller for exactly one reason (see "What a caller may and may not assume" below).
[`ConnectionRegistry`] is this instance's connection map and does the local delivery.
[`RedisFanout`] wraps it, delivers through it first and then publishes the same push on a Redis
channel so the other replicas deliver it to the connections they hold — and it is the one
`main.rs` registers.

### Both methods return `()`, and that is the posture rather than an omission

This reads as a missing `Result` unless the reason is written down, so it is written down.

**D37 made the return type the seam between fail-open and fail-closed**, process-wide: a
method that cannot fail its caller returns `()` or an [`Option`]; a method whose failure
must stop its caller returns [`Result`]. The rate limiter returns `Result` because
propagation *is* the behaviour (D22); the localization cache read returns `Option` because a
cache fault must be indistinguishable from a miss. This trait is the second kind, and more
completely so than either.

A push is **best-effort by nature**. The recipient may be offline, connected to another
instance, or gone between the registry lookup and the `try_send` — and none of those is a
failure, they are the ordinary condition of a channel to a browser somebody may have closed.
There is therefore no failure a caller could *act* on: a `Result` here would be a value
every call site discards, which is worse than not offering one, because a discarded `Result`
invites the next reader to `?` it and turn "nobody was listening" into a 500 on a request
that succeeded.

This is **D31's fire-and-forget posture applied to a second kind of sender**, inherited
rather than re-argued: the outbound mail sends are spawned and their failures logged, and
the API never reports delivery of anything to anybody. A socket is one more thing the
process writes to and does not promise about. Where a push *can* go wrong in a way an
operator needs to see — a full outbound queue, an unreachable Redis on the cross-instance
hop — it is logged at the point it is detected (§16) and swallowed here.

### `disconnect_user` is not a second feature; it is the mitigation for a hole this slice opens

The password-changed email this repository already sends says — in wording pinned by a
byte-exact snapshot test — that **every session was signed out**. That was true while a
session was a refresh token and nothing else: a reset revokes every live one in the
transaction that changes the password. A WebSocket authenticated once and then held open
is a session that revocation does not reach, and the session version does not reach it
either: the version is read once, at the upgrade (D108), so moving it refuses the token's
next upgrade and leaves the socket it already opened running, and there is no store to
delete a row from.

Adding sockets without adding this method would therefore make a shipped security statement
false, and would leave an attacker who had taken an account holding a live channel to it
after the victim has taken the account back. That is why the second method exists, and why
it ships in the same slice as the first rather than after it.

### Both methods travel the same per-connection queue, in order

A message and a close are two variants of **one** outbound item
([`Outbound`](crate::utilities::realtime::Outbound)) on **one** bounded channel per connection, so
`send_to_user` followed by `disconnect_user` is delivered in that order *by construction* —
the message is written to the socket, then the close frame, then the connection's task
exits. Criterion 26 pins that order.

This is the reason for one channel rather than a close signal beside the queue: a separate
signal would race the messages already queued ahead of it, and the one caller this trait has
— a password reset — depends on the client learning *why* before the transport goes away.

### What a caller may and may not assume

May: that the **delivery** does not wait on anything. Both methods put the message into each
connection's queue with a non-blocking `try_send` under a `std::sync::Mutex` that is never held
across an `.await` (§6), and that happens before either method suspends for any reason.

May **not**: that the call itself completes without suspending. That was true when
[`ConnectionRegistry`] was what `AppState` held; the implementation it holds now,
[`RedisFanout`], awaits a Redis `PUBLISH` after the local delivery so the other replicas hear
about the push (§11.1). Nothing waits on Redis to be *delivered* here, but the caller does wait
on it to *return* — bounded by `redis.connect_timeout_secs`, which on a black-holed address is
the whole of that ceiling. This is why the one production caller (§7) issues both pushes inside
a `tokio::spawn` and awaits neither, and why a handler must not call either inline on a request
path. The `async` in these signatures is therefore real work on the registered implementation,
not only the shape `Arc<dyn _>` and mockability need.

May not: that anything was delivered, that the account was connected, or that a delivered
message was read. Nothing is queued for later delivery to an account that is not connected
(criterion 10) — there is no replay, no outbox, and no at-least-once anywhere in this design.

[`ConnectionRegistry`]: crate::utilities::realtime::ConnectionRegistry
[`RedisFanout`]: crate::utilities::realtime::RedisFanout
[`FromRef`]: axum::extract::FromRef

### `async fn send_to_user(&self, user_id: i64, message: &RealtimeMessage);`

**A no-op when the account has no live connection** — not an error, not a panic, and not
a log line at error level (criterion 10). "Nobody is connected" is the ordinary state of
almost every account almost all of the time, and a design that treated it as a fault
would make the common case the noisy one.

No `# Errors` section because there is no `Result`; the trait doc says why that is the
posture and not an oversight.

### `async fn disconnect_user(&self, user_id: i64, code: CloseCode);`

`code` is a [`CloseCode`] from the table in [`crate::utilities::realtime::message`] — pass the
named constant, never a literal, since the numbers are a published client contract and
a client acts differently on each. A call with [`CLOSE_SESSION_REVOKED`] is telling a
client not to reconnect on the credential it has.

Ordered **after** any [`send_to_user`](IRealtimePush::send_to_user) the same caller has
already made, for the reason the trait doc gives. A no-op when the account has no live
connection, on the same terms as the push.

[`CLOSE_SESSION_REVOKED`]: crate::utilities::realtime::CLOSE_SESSION_REVOKED
