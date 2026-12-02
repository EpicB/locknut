# `src/infrastructure/persistence/repositories/user.rs`

One method on [`Repository`] for `user::Entity`: the session-version bump (D108; spec
2026-11-23-session-revocation §2). It has a file of its own for the reason D66 gives, set out in
`docs/infrastructure/persistence/repositories/outbox.md` under "Why this file exists at all"
(spec 2026-11-23-session-revocation, Amendment 1). It reads `Repository`'s `session` field as
well as `connection`; `docs/infrastructure/persistence/repositories/repository.md` says who can
reach each.

## `impl<C: ConnectionTrait> Repository<user::Entity, C>`

### `pub async fn bump_session_version(&self, user_id: i64) -> Result<u64, AppError>`

One `UPDATE users SET session_version = session_version + 1, updated_on = now, updated_by =
actor WHERE user_id = ?`. The addition happens in the database. Its precedent is the code
table's charge in [`charge_attempt_and_consume_match`](Repository::charge_attempt_and_consume_match).
This is the one way the version moves (D108).

**An increment, not a write.** A version set from a value read earlier loses any increment
committed in between. A reset reads 0, a sign-out-everywhere commits 1, the reset writes 1,
and tokens issued at 1 survive both (spec 2026-11-23-session-revocation §13.4). A waiting
`UPDATE` applies its `+ 1` to the row the other one committed, so two concurrent bumps make 2.
The spec rejected three alternatives:

- adding one to the reset's own read, inside its password write;
- one method that writes the password and the version together;
- an expression through [`update`](Self::update), whose model takes values.

**Addressed by `user_id` alone**, as `update` is. It has no `is_deleted` arm, so a
soft-deleted account's version can still move, and nothing reads it. It returns the rows
affected: `1`, or `0` when no row has that id.

**Stamped as `update` stamps.** `updated_on` is now and `updated_by` is the session's actor,
both through `updation_columns()`, the hook `stamp_updation` reads.
