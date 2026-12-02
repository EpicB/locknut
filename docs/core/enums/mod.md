# `src/core/enums/mod.rs`

D97's `Core/Enums` home. Each enum here maps to a database column through SeaORM's
value mapping, so an illegal value is a fallible conversion at the persistence
boundary rather than a silently-accepted integer (code-style §10). Parsed into the
enum at the persistence and DTO edges, never carried past them as a bare integer.

## `pub enum UserRole`

A closed set: an account is a [`User`](UserRole::User) or an
[`Admin`](UserRole::Admin) and nothing else, so an illegal role is unrepresentable
rather than a validated string (code-style §10, D7). The role set beyond these two
is a product call (D8, technical-spec §3), not this enum's to invent.

### Persisted discriminants — do not renumber

The `num_value`s below are written into every stored row and are the single source
of the persisted mapping. They are fixed for the life of the table: renumbering a
variant silently reinterprets every row already written under the old number
(technical-spec §3). Add variants with new numbers; never reuse or shift an existing
one. They start at `1`, not `0`, so a zero or default `SMALLINT` is an *invalid* role
that fails the conversion closed rather than decoding to a silent `User`. The
round-trip test below is the guard that turns an accidental renumber into a failure.

## `pub enum OutboxKind`

**A discriminant, not a registry.** The queue's table carries no payload, no address and
no body (`m20260921_000010_create_outbox_messages`): this number is the whole description
of what to send, and the recipient is resolved from the row's `user_id` at send time. The
worker dispatches on it with one exhaustive `match`, so a second variant added here is a
compile error everywhere that dispatch happens until it is handled — which is the reason
there is no `trait Job`, no handler map and no type-erased payload for a set this size.

One variant today. [`PasswordChanged`](OutboxKind::PasswordChanged) is the notice that an
account's password was reset, the one message D63 moved off a detached task and onto a
durable row because its loss is silent at both ends. The reset **code** email is
deliberately not here and never will be: a durable row for it would hold a live one-time
code, and the plaintext exists only in the email by design (§2b, security §3).

### Persisted discriminants — do not renumber

As with [`UserRole`], the `num_value`s below are written into every stored row and are the
single source of the persisted mapping. They are fixed for the life of the table:
renumbering a variant silently reinterprets every row already written under the old
number, and for this table that means delivering the wrong message to a real account. Add
variants with new numbers; never reuse or shift an existing one. They start at `1`, so a
zero or default `SMALLINT` is an *invalid* kind that fails the conversion closed rather
than decoding to a silent `PasswordChanged`. The round-trip tests below are the guard that
turns an accidental renumber into a failure.

The rule for whoever adds the second kind is **deploy the reader before the writer**: a
row written by a newer binary does not decode in an older one, and the worker's candidate
read is oldest-first, so an older instance would stall on it until a newer instance
delivers it (§19 risk 5).

## `mod tests;`

### `fn each_role_maps_to_its_fixed_discriminant()`

> `assert_eq!(UserRole::User.to_value(), 1);`

These numbers are persisted. If either assertion has to change, a stored
column is about to be reinterpreted — the failure this test exists to force.

### `fn a_zero_discriminant_is_not_a_role()`

> `assert!(UserRole::try_from_value(&0).is_err());`

A default or zero-valued SMALLINT must fail closed, never decode to `User`.

### `fn each_outbox_kind_maps_to_its_fixed_discriminant()`

> `assert_eq!(OutboxKind::PasswordChanged.to_value(), 1);`

Persisted in `outbox_messages.kind`. If this assertion has to change, a queued
row is about to be reinterpreted as a different message to a real account —
the failure this test exists to force.

### `fn a_zero_discriminant_is_not_an_outbox_kind()`

> `assert!(OutboxKind::try_from_value(&0).is_err());`

A default or zero-valued SMALLINT must fail closed, never decode to
`PasswordChanged`: the worker would send a real notice for a row nobody queued.

### `fn an_unmapped_outbox_kind_discriminant_is_rejected()`

> `assert!(OutboxKind::try_from_value(&2).is_err());`

The second kind's number is not allocated yet, so `2` is as invalid as `99`.
An older binary meeting a newer binary's row fails here rather than guessing
(§19 risk 5).
