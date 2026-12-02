# `src/utilities/realtime/mod.rs`

D2's `src/realtime/` (`src/utilities/realtime/` since D97), created here because D21's deferral condition was met rather than
because the tree drew a box: D21 declined to make this directory while the only thing that
existed was an accept-and-close route, and named the moment it would be created — "when
Phase 4 lands, `src/realtime/` is created for the registry and pub/sub, and `/ws` grows an
authenticated, user-bound upgrade" (realtime-websocket-push technical-spec §4). That is
this slice, so code-style §8's "do not invent top-level modules without a decision entry"
is satisfied by an existing decision rather than a new one.

Like `src/utilities/redis/` and `src/infrastructure/notifications/`, this `mod.rs` is the module's public surface and holds
no logic (code-style §8). Everything above this module reaches the realtime contract
through the re-exports below.

**The wire contract and this instance's connection map.** [`message`] is pure — no socket,
no clock, no task, no Redis — and [`registry`] is the first module with state, split from it
along the line `src/infrastructure/notifications/` uses: I/O on one side, purity on the other. The registry is
nearly pure too: it holds channel senders and a `std::sync::Mutex`, and every one of its
operations completes without awaiting, which is what lets it use that mutex at all
(code-style §6).

**The connection's life.** [`socket`] is the third layer and the only one that touches a
socket: one task per connection, one `select!` loop, and one place a connection can end.
It consumes both modules above it — a [`ConnectionHandle`] from the registry, a
[`RealtimeMessage`] on the wire, a [`CloseCode`] when it ends — and nothing consumes it but
the upgrade route, which spawns it and forgets it.

**The other instances.** [`fanout`] sits on top of all three: it wraps the registry, delivers
through it first, and publishes the same push on one Redis channel so the replicas can deliver
to the connections they hold (§11). It is the [`IRealtimePush`](crate::core::utilities::realtime::IRealtimePush)
implementation `AppState` actually holds, which is why the registry keeps implementing that
trait rather than exposing its halves — the fanout is a caller of it like any other.

The layering is strictly one-way: [`message`] knows about none of the others, [`registry`]
knows only [`message`], [`socket`] knows both, and [`fanout`] knows [`registry`] and the
cache. Nothing below knows anything above it, which is what keeps the pure end testable
without a socket, a clock or a Redis.

## `pub use message::`

The client contract, re-exported so a caller pushing a message and a caller closing a
connection reach both halves through one path. The close-code constants come with the types
deliberately: `disconnect_user` (§7) takes a bare [`CloseCode`], so the constant beside it is
the only thing standing between a call site and a hand-typed number.

## `pub use registry::{ConnectionHandle, ConnectionRegistry, Outbound};`

The connection map and the two types the socket task holds. Everything that *pushes* goes
through the `Arc<dyn IRealtimePush>` on the state — which is the fanout, with this registry
underneath it — and never names a concrete type. Two things do name one, because admitting a
connection is not pushing to one: `main.rs` constructs the registry and hands it to the
fanout, and `AppState` holds the same `Arc` a second time for the upgrade route, which calls
`register` before completing a handshake and hands the resulting [`ConnectionHandle`] to
`socket.rs`. That is why the handle and [`Outbound`] are re-exported here rather than kept
private to this module.

## `pub use fanout::RedisFanout;`

What `main.rs` registers on the state, and the task it spawns beside it. Nothing else names
this type: every caller above pushes through `Arc<dyn IRealtimePush>` and cannot tell whether
the process is fanning out or not, which is the point of the trait sitting where D15 puts it.
