# `src/migrations/m20261123_000011_add_session_versions.rs`

The eleventh migration in the set, and the first to add a column to a table that already
exists. `users.session_version` is the account's session version (D108), and
`refresh_tokens.session_version` is the version a refresh token was issued under (D109). Both
are `INTEGER NOT NULL DEFAULT 0` (spec 2026-11-23-session-revocation §2). Neither is indexed,
because each is read on the row that holds it. There is no backfill, because the default is the
backfill. Its position is a **dependency**: it alters the tables
[`super::m20260724_000001_create_users`] and [`super::m20260724_000002_create_refresh_tokens`]
create, so it applies after both and reverts before them.

## Why the default stays (§13.20)

The default is not a backfill aid to drop afterwards. A nullable column would give every reader
a third state to handle. Dropping the default after `up` breaks a binary rollback: the previous
release inserts accounts and refresh tokens without the column, so on a schema with no default
every registration, sign-in and refresh would fail. Two migrations for one change were rejected
too: the columns land and leave together.

## No rewrite

A constant default makes `ADD COLUMN … NOT NULL` a catalogue change on Postgres 11 and later.
Existing rows read `0`, and no row is rewritten. Nothing tests this at scale; the spec's §19.1
shows only that it applies (§17.2).

## The lock (§8.1, Q9, Q13)

Each `ALTER TABLE` takes an ACCESS EXCLUSIVE lock on its table. It is brief once granted, but
it waits behind any transaction that holds any lock on the table, and every later statement on
that table queues behind the waiting `ALTER`. The migrator runs the whole migration in one
transaction on Postgres, with its `seaql_migrations` row inside it, so the lock on
`refresh_tokens` is held while the `ALTER` on `users` waits. The server's own statements are
bounded (D106), but `migrate` connects with no statement timeout and sets no lock timeout (Q9's
default).

The columns are independent, so either order is correct, and the order is chosen for its locks.
`refresh_tokens` goes first because these requests take the two tables in that order, and so
only wait:

- **A refresh.** `rotate_within` consumes its token on `refresh_tokens`, then reads the account.
- **A sign-in and a registration.** Both run autocommit, and their last statement is the
  `INSERT` in `issue_tokens`. It locks `refresh_tokens`, and its check of
  `fk_refresh_tokens_user_id` then locks `users`.

The reset is the only one that takes `users` first: `reset_within` reads and updates `users`,
then calls `revoke_all_for_user` on `refresh_tokens`. A reset in flight between the two
`ALTER`s, holding `users` and not yet at `refresh_tokens`, can therefore deadlock with the
migration, and Postgres then aborts one side after `deadlock_timeout`. Either abort is safe. An
aborted migration exits non-zero, records nothing, and is safe to run again. An aborted reset
rolls back whole, `charge_attempt_and_consume_match`'s write included, so its code is live
again: the client gets a 500 and can present the same code again. The other order would
deadlock with a refresh, a sign-in or a registration instead, each commoner than a reset
(§15.21).

The worker's sweep only waits too. Of the two tables it touches only `refresh_tokens`, reading
and then deleting rows past retention in autocommit statements, and a delete from that table
runs no check against `users`.

The same holds for `down`, which drops in the same order. README "Rolling back" rolls the binary
back first, and its step 2 then stops only the instances that use what the revert drops. So the
previous release can be serving while `down` runs, and `down` waits behind its statements on
both tables.

That the `INSERT` locks `users` for its foreign-key check was read, not run (§15.21). This is
input to Q9, not a reason to split the migration (§13.20), and Q9's default stands.

## The previous release on the new schema

It works. SeaORM names its columns in every select and insert, so the previous release reads
neither column, and every row it inserts gets `0`.

## This release on the old schema

It fails everything that reads or writes an account or a refresh token, because every select
names `session_version`: every credential route, every bearer-guarded route, every `/ws`
upgrade, and the worker's password-changed deliveries. Health and the public reads serve.
Migrate first (§8.3).

## What a revert reopens (§8.4)

`down` drops both columns, and a second `up` puts them back with every value `0`. That forgets
every reset:

- a token issued at a version above `0` is refused once, and its client refreshes;
- an access token a reset retired, issued at `0`, is accepted again until it expires, at most
  `auth.access_ttl_secs` after it was issued;
- a refresh token a reset left behind rotates again until its own expiry.

Rolling the binary back (README "Rolling back") has the same effect while the previous release
runs, because it compares nothing.

## `impl MigrationTrait for Migration`

### `async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr>`

Two `ALTER TABLE … ADD COLUMN` statements, `refresh_tokens` first, so that a refresh, a sign-in
and a registration only wait on the migration ("The lock"). Each column is
`.integer().not_null().default(0)`, the shape the table in §2 gives.

### `async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr>`

Drops `refresh_tokens.session_version`, then `users.session_version`: the same order as `up`,
not its mirror, because the previous release can be serving while it runs ("The lock"). No
index, constraint or other migration refers to either column, so the drops need no other step.
The values go with them, with the consequences listed under "What a revert reopens".
