# `src/migrations/m20260921_000010_create_outbox_messages.rs`

The tenth migration in the set, and the first table created for something other than a
request path: a row here says "account N is owed a notice of kind K", written inside the
reset's own transaction (§4, D17) and delivered later by the worker (§7). Its position is
a **dependency** rather than an authoring order — it carries a foreign key onto `users`,
so it must apply after [`super::m20260724_000001_create_users`] and revert before it.

## The absent columns are the design, not an omission

**There is no payload column, no address column and no body column, and none is ever
added.** What to send is derived from `kind`; whom to send it to is derived from `user_id`
at send time, by reading `users.email` (§7.4). The row is therefore *structurally unable*
to hold a reset code, an email address, or a rendered message — D54's trick of making the
dangerous thing unrepresentable, applied to a table rather than to a type.

This is what keeps the reset **code** email off the queue (§2b): security §3 hashes reset
codes at rest, the plaintext exists only in the email, and a queue row that could carry
one would make this table the single exception to that rule. A table that cannot express
the value cannot become the exception by accident.

Storing the recipient's address would also duplicate PII at rest in a table with looser
habits than `users`, and outlive the account's own copy of it. The limit that buys — the
day `users.email` becomes mutable, read-at-send-time becomes a takeover-concealment
window — is stated in §7.4 with its answer (a recipient snapshot taken in the reset's
transaction) and its tripwire (the single-writer census).

**The instrument that keeps all of this true is a column census** (criterion 16,
`tests/outbox_schema.rs`): a test reads `information_schema.columns` for this table and
compares it with a classified list of exactly the nine names below, each with its one-line
reason. A tenth column fails CI until somebody classifies it — which is the moment this
paragraph gets re-read, by the person about to add the payload column (D62). Anyone
arriving here to "fix the oversight" is the reader that census was built for.

## One column is both the schedule and the lease

`next_attempt_at` means "when this is due" while the row is pending and "when the lease
expires" while it is claimed (§5). Claiming pushes it to `now + lease` and increments
`attempts` in the same guarded statement; a success writes `delivered_at`, a failure
rewrites `next_attempt_at` to `now + backoff`, and a worker that dies writes nothing — so
the row becomes due again by itself once the lease passes. That is why there is no
`claimed_by`, no `claimed_at`, no heartbeat column and no reaper: **crash recovery is the
absence of a write**, and a column recording who holds the claim would need one.

## `ix_outbox_messages_due`, and the two indexes that are deliberately absent

`CREATE INDEX "ix_outbox_messages_due" ON "outbox_messages" ("next_attempt_at") WHERE
"delivered_at" IS NULL AND "failed_at" IS NULL`. It covers the claim's candidate read —
the only read this table has on a hot path — and because it is partial it stays the size
of the **backlog** rather than the size of history: a delivered or buried row leaves the
index the moment it is settled, and the index is normally empty.

`sea_query`'s `Index::create()` cannot express a `WHERE`, so this goes through
`execute_unprepared` as a fixed string literal with nothing interpolated and nothing to
bind (security §6 governs user input; a migration has none), exactly as the `users`,
`languages`, `resource_keys`, `resource_values` and `lookups` migrations explain. It is
the first *non-unique* partial index in the set; the mechanism is the same one those five
use for their unique ones.

**No index on `user_id`**, unlike [`super::m20260724_000002_create_refresh_tokens`] and
[`super::m20260726_000004_create_password_reset_codes`], which both index theirs. Nothing
reads this table by account: the claim reads by due-ness and the settle reads by primary
key, and `users` rows are never hard-deleted in production, so the foreign key's own
checks never scan it either. An index for a query that does not exist is the shape D21 and
D38 are about.

**No index on `delivered_at`.** The sweep (§9) scans for delivered rows older than the
retention window once an hour, over a table the sweep itself keeps small — it is the job
whose whole purpose is to stop this table growing. Paying for an index on every insert and
every settle to speed up an hourly pass over a short table is the wrong trade, and the
signal that it has become the right one is named in §9: consecutive passes reporting a
full batch.

## Markers: `Creatable` only

No `is_deleted` / `deleted_on`, and no `updated_on` / `updated_by`, matching the
`outbox_message` entity. Both absences are argued in full in that module, and
both are the kind a later reader "fixes", so in short: delivered and undeliverable are
*states a reader needs to see* rather than deletions — D16's unconditional filter would
hide from an operator exactly the rows they came looking for — and the claim is a guarded
statement that bypasses stamping, so `updated_*` would be written by some writers and not
others. `created_on` / `created_by` are stamped by
[`Repository::add`](crate::infrastructure::persistence::Repository::add) from the acting session and are never
defaulted or triggered here, as in every other table in the set.

Because the table is not soft-deletable, the standing partial-**unique**-index rule in
[`crate::migrations`] does not arise: there is no unique index here at all, and no
`is_deleted` column to predicate one on.

## The foreign key

`fk_outbox_messages_user_id` → `users(user_id)`, with **no `ON DELETE` action**, as every
other foreign key in this set. The default (`NO ACTION`) is what this table wants: a row
addressed to an account must not vanish because somebody removed the account, and a
soft-deleted account still gets its notice (§7.4, §18.9) — the worker reads its `users`
row with an explicit `.include_deleted()`. Deleting the account is not a way to suppress
the notice that the account was taken over.

## `impl MigrationTrait for Migration`

### `async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr>`

> `.col(`

§3's "BIGINT auto-increment PK" is the shorthand every table in this
set uses: SeaORM 2.0's `big_integer().auto_increment()` renders
`GENERATED BY DEFAULT AS IDENTITY` on Postgres 18, matching
`users.user_id`. It never crosses the wire — no endpoint exposes this
table — and it is the settle's address after a claim (§7.2).

> `.col(ColumnDef::new(OutboxMessages::Kind).small_integer().not_null())`

The closed `OutboxKind` discriminant: `1` = password changed, and
nothing else today. A discriminant, not a registry — dispatch is one
exhaustive `match` in the worker, so a second kind is a compile error
until it is handled (§3). `SMALLINT` matches `users.user_type`'s
mapping, and the entity types it as the enum rather than as `i16`, so
an unmapped number fails the conversion closed rather than decoding to
a silent default. There is deliberately no check constraint pinning the
set: the enum is the authority, and a check would make every new kind a
migration on top of a one-line enum variant.

> `.col(ColumnDef::new(OutboxMessages::UserId).big_integer().not_null())`

Who the message is about — **not** where it goes. The address is read
from this account's `users` row at send time (§7.4, module docs). FK
declared inline below; deliberately not indexed (module docs).

> `.col(`

How many times the row has been **claimed**, incremented by the claim
itself as a column expression the database evaluates (§5). Counting at
the claim rather than on failure is what makes a message that kills its
worker burn budget and eventually get buried, instead of crash-looping
forever: counting on failure would never count the failure that matters
most. `INTEGER`, defaulted to `0` — the one default in this table,
because the count starts at zero for every row and no writer should
have to say so.

> `.col(`

Due-time while pending, lease expiry while claimed — one column, both
jobs (module docs, §5). Non-null: a row with no due time is a message
nothing would ever pick up. No default, because the enqueue sets it to
the instant the reset was judged against, so the notice is due at once
(§4) and the value is a decision rather than a fallback.

> `.col(ColumnDef::new(OutboxMessages::DeliveredAt).timestamp_with_time_zone())`

Terminal, nullable: the relay accepted it. Set by the settle, never
cleared. A row with this set is invisible to the claim's due predicate
and to `ix_outbox_messages_due`, and is what the sweep deletes after the
retention window.

> `.col(ColumnDef::new(OutboxMessages::FailedAt).timestamp_with_time_zone())`

Terminal, nullable: undeliverable — the budget of pick-ups ran out, or
there was no account row to address (§8.3). It is a budget of pick-ups
and not of sends, because `attempts` above counts claims: a row here
reading `attempts = 31` reached the relay thirty-one times or fewer.
**Never deleted automatically by anything**, because it is the only
record that a security notice was never delivered; the sweep counts
these rows and warns while the count is non-zero, and an operator
re-queues one by clearing this column.

> `.col(`

Creatable — stamped by the repository from the acting session, never
defaulted here. `created_on` is also the reset's own instant, which is
the column §18.11 points at if a late notice ever has to say when.

> `.col(`

Creatable — the account id, because the enqueue runs under the same
actor session as the password write beside it in the same transaction
(§4). The worker writes nothing here: it acts as `anonymous()` and its
statements stamp nothing on this entity (§7.3).

> `.foreign_key(`

Part of the table definition, so it drops with the table in `down`. No
`ON DELETE` action, as every other FK in this set — the module docs say
why that default is the wanted behaviour here and not just the
inherited one.

> `manager`

The partial due index. `sea_query`'s `Index` builder cannot express a `WHERE`, so
this is raw DDL: a fixed literal, nothing interpolated and nothing to bind
(security §6 governs user input; a migration has none). The predicate is the whole
point — it is exactly the claim's due predicate minus the `next_attempt_at <= now`
the index is keyed on, so the index holds the backlog and nothing else, and a
settled row leaves it (module docs).

### `async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr>`

> `manager`

Dropping the table drops its index and its foreign key with it (Postgres), so
neither needs a separate drop — one statement reverses `up` cleanly, including the
index added by raw DDL rather than inside the create. Nothing references
`outbox_messages`, so there is no order to respect against the migrations either
side of this one; `users`, which this one references, is created before it and
reverted after it. Undelivered rows go with the table: reverting this migration on
a live database discards the queue, which is the same thing `down` means for every
table in the set.
