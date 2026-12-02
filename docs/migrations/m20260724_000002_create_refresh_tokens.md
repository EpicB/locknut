# `src/migrations/m20260724_000002_create_refresh_tokens.rs`

The second migration in the set, and the sibling of
[`super::m20260724_000001_create_users`]. Where `users` is soft-deletable and so
carries a **partial** unique index, this table is deliberately the opposite: it is
`Creatable` **only** — no `is_deleted` / `deleted_on`, no `updated_on` /
`updated_by`. Technical-spec §2 records why. A security credential wants to be
either gone or unambiguously spent, not soft-deleted into a state where
`.include_deleted()` could still surface it; redemption sets `consumed_at`, which is
itself the "when it was spent" audit, so a separate `updated_on` would only
duplicate it. The single mutation this row ever takes (setting `consumed_at`) routes
through `Repository::update`, which stamps nothing for a non-`Updatable` entity.

Because the table is not soft-deletable, the standing partial-index rule in
[`crate::migrations`] does **not** apply here: `token_hash` carries a **plain**
unique index, not a `WHERE is_deleted = false` one. There is no `is_deleted` column
to predicate on, and no soft-deleted row could ever occupy a hash, so a plain
`UNIQUE INDEX` is exactly right — the contrast with the `users` migration is
intentional. `user_id` carries a non-unique index for revoke-all-for-a-user, which
this slice does not yet expose but which costs nothing to add now.

Column order and types are exactly technical-spec §1. The `created_*` columns are
the ones the `Creatable` marker trait names for the `refresh_token` entity a later
box adds; the repository stamps them, so nothing here defaults or triggers them.

## `impl MigrationTrait for Migration`

### `async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr>`

> `.col(`

BIGSERIAL PRIMARY KEY — `big_integer().auto_increment()` renders
as `bigserial` on the Postgres backend.

> `.col(`

SHA-256 hex is 64 chars — VARCHAR(64). Uniqueness is the plain
unique index below, not a column constraint.

> `.col(`

FK → users.user_id (declared inline below); indexed non-uniquely.

> `.col(`

Every token expires; a null would be a permanent credential.

> `.col(ColumnDef::new(RefreshTokens::ConsumedAt).timestamp_with_time_zone())`

Null until redeemed; a non-null value on presentation is a replay.

> `.col(`

Creatable — stamped by the repository, never defaulted here. There
are no `updated_*` or soft-delete columns by design (§2).

> `.foreign_key(`

The foreign key is part of the table definition, so it drops with
the table in `down`. `Index`'s builder can express both plain
indexes below, so — unlike the `users` partial index — no raw DDL
is needed anywhere in this migration.

> `manager`

Plain unique index on `token_hash` — no `WHERE`, because this table is not
soft-deletable (§2), so the partial-index rule the `users` migration follows
does not apply. The lookup on refresh is by this hash, and it must be unique.

> `manager`

Non-unique index on `user_id` — supports revoke-all-for-a-user, which this
slice does not yet expose but which the index makes cheap when it lands.

### `async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr>`

> `manager`

Dropping the table drops its indexes and its foreign key with it (Postgres),
so neither needs a separate drop — one statement reverses `up` cleanly.
