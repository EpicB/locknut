# `src/core/entities/outbox_message.rs`

The eighth entity, and the first that backs no request at all: a row is written inside the
password reset's own transaction (§4) and read later by the worker, which claims it, sends
it and settles it (§5, §7). Its columns mirror `m20260921_000010_create_outbox_messages`
exactly, in the same order, so the entity mapping and the schema stay a one-file diff
apart.

It carries the **same marker set the two credential entities do —
[`Creatable`](crate::infrastructure::persistence::Creatable) and nothing else** — but for reasons of its own, and
both are the kind of omission a later reader "fixes", so both live here beside the code.

- **Not [`SoftDeletable`](crate::infrastructure::persistence::SoftDeletable), and this respects D16 rather than
  dodging it.** `delivered_at` and `failed_at` are *states a reader needs to see*, not
  deletions. The sweep reads delivered rows in order to prune them (§9), and the hourly
  warning counts undeliverable ones, which are the only record that a security notice was
  never delivered and are never deleted automatically (§8.3). An `is_deleted` column set
  on a settled row would put D16's unconditional filter between an operator and exactly
  the rows they came looking for — reachable only through an `.include_deleted()` somebody
  would have to remember — so the honest shape is a table where nothing is ever deleted
  softly and the terminal columns say what happened. The claim's due predicate
  (`delivered_at IS NULL AND failed_at IS NULL AND next_attempt_at <= now`) is a **state**
  predicate, lives inside the repository in `src/infrastructure/persistence/repositories/outbox.rs`, and is not a hand-written
  `is_deleted` filter of the kind CLAUDE rule 5 forbids. The one soft-deletable table this
  slice reads — `users`, for the recipient's address — goes through the generic read with
  an explicit, greppable `.include_deleted()`, because a deleted account still gets the
  notice that its password was changed (§7.4).

- **Not [`Updatable`](crate::infrastructure::persistence::Updatable).** The claim is a guarded statement — an
  `UPDATE … WHERE` repeating the whole due predicate, which is where the exclusion between
  two workers actually lives (§5) — and a guarded statement bypasses stamping, exactly as
  `consume_if_live` does on [`super::password_reset_code`]. So `updated_on` / `updated_by`
  would be written by the settles and not by the claim: a pair of columns that is right
  for some writers and stale for others, which is worse than not having them, because a
  reader cannot tell which kind of write they last recorded. The row's own timestamps
  already say everything that happened to it — `created_on` when it was queued,
  `next_attempt_at` when it is next due or when its lease expires, `delivered_at` and
  `failed_at` at the end — and the acting identity is never in question either: the worker
  acts as `SessionContext::anonymous()` and writes no author anywhere (§7.3).

- **No sort allowlist.** No client ever sorts this entity — no route reaches this table at
  all — so no `sortable:` clause is declared and
  [`RepositoryEntity::sort_column`](crate::infrastructure::persistence::RepositoryEntity::sort_column) falls
  through to its fail-closed default, which rejects every key. This follows
  [`super::refresh_token`] rather than [`super::password_reset_code`], whose lone
  `createdOn` entry exists only because the allowlist is declared per entity. The worker's
  own ordering — oldest due first — is a typed `order_asc` on a column, not a key lookup,
  so nothing here loses a capability by the allowlist being empty (CLAUDE rule 8).

Two shape decisions carry over from the sibling entities, for the same reasons:

- **`kind` is typed [`OutboxKind`], not `i16`.** The [`DeriveActiveEnum`] mapping turns the
  `SMALLINT` column into a closed enum at the persistence boundary (code-style §10, D7), so
  the worker's dispatch is one exhaustive `match` and an unmapped number fails the
  conversion closed rather than decoding to a silent `PasswordChanged`. This is exactly
  [`super::user`]'s treatment of `user_type`.

- **Timestamps are [`DateTimeUtc`], not `DateTimeWithTimeZone`.** Both map to the
  migration's `TIMESTAMPTZ`, but code-style §10 fixes the Rust representation to
  `DateTime<Utc>`, which is what the repository stamps, what the claim compares against,
  and what `now` is threaded through the worker as so that no test has to sleep (§17).

- **No `Serialize` / `Deserialize`.** Nothing from this table reaches the wire: there is
  no endpoint over it, and the two operator moves on a dead letter are documented SQL
  statements rather than an admin surface (§8.3). Declining the derives is the same
  guarantee the sibling entities take (code-style §12); `Debug` / `Clone` / `PartialEq`
  match them too.

The creation-audit columns are declared to the repository through a single
[`impl_repository_entity!`](crate::impl_repository_entity) invocation, which emits both the
total [`RepositoryEntity`](crate::infrastructure::persistence::RepositoryEntity) hooks the repository reads and the
[`Creatable`](crate::infrastructure::persistence::Creatable) marker a caller bounds on, so the two can never drift
(`src/infrastructure/persistence/repositories/traits.rs`).

## `pub struct Model`

Field order and types are exactly `m20260921_000010_create_outbox_messages`. **There is no
payload field, no address field and no body field**, because there are no such columns:
what to send is derived from `kind` and whom to send it to is resolved from `user_id` at
send time, so the row is structurally unable to hold a code or an address (§3, §7.4).

## `crate::impl_repository_entity!`

One invocation declares the single `created:` audit pair — and nothing else. No
`soft_delete:` (delivered and undeliverable are states a reader needs to see, so D16's
unconditional filter must not be able to hide them), no `updated:` (the claim is a guarded
statement that bypasses stamping, so the pair would be right for some writers and stale for
others), and no `sortable:` (no route reaches this table): §3, module docs. The absent
`sortable` clause leaves `RepositoryEntity::sort_column` at its fail-closed default, which
rejects every key.
