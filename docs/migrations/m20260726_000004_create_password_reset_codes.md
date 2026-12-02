# `src/migrations/m20260726_000004_create_password_reset_codes.rs`

The second credential table in the set and the near-sibling of
[`super::m20260724_000002_create_refresh_tokens`]: `Creatable` **only** — no
`is_deleted` / `deleted_on`, no `updated_on` / `updated_by` — for the reasons that
migration already records. A dead credential is dead, and `consumed_at IS NULL AND
expires_at > now` is the liveness test; a second, weaker way to say the same thing
would put D16's unconditional filter on a table where "deleted" means nothing. Every
mutation this row takes (setting `consumed_at`, incrementing `attempts`) routes
through a guarded statement rather than `Repository::update`, so there is no field a
caller edits and `updated_by` would record nothing.

The table is single-purpose, and that is a resolved question rather than an
assumption: spec open question 1 was answered on 2026-07-26 (`technical-spec.md`
§Amendments) — the code is for password reset and nothing else, so there is no
`purpose` column here and no discriminator to widen later. Email verification or
step-up confirmation, if either is ever wanted, gets its own table; retrofitting a
purpose column onto this one would cost a migration *and* a backfill *and* the
reset-ticket split D30 declined.

## There is deliberately no partial unique index (§14 decision 3)

The invariant "at most one live code per user" is real, and the schema does **not**
express it. `ux_users_email_active` next door invites exactly that reflex — an
invariant stated in the schema rather than in a service — so the omission is written
down here to keep it from being read as an oversight and "fixed" by a later
fix-forward.

An index of the shape `CREATE UNIQUE INDEX … ON "password_reset_codes" ("user_id")
WHERE "consumed_at" IS NULL` would be enforcing an invariant that one transaction in
one code path already maintains: issuing supersedes the account's live rows and
inserts the new one together (technical-spec §4). So the index buys protection
against a second issuing path that does not exist, and it costs a unique-violation
race the moment two reset requests for one address arrive together — both of which
must still answer 202 with an empty body, because a 500 on one of them is an
enumeration oracle for the address (§9). The invariant is therefore **best-effort
under concurrency**: two simultaneous requests can leave two live codes.

That residue is absorbed deliberately, not tolerated. A failed presentation charges
`attempts` against **every** live row for the account and consumes the ones that reach
the cap (§14 decision 4), so N live codes share one budget of five rather than buying
5N guesses — which is what keeps the §12 arithmetic true and makes the missing index
harmless. Add the index when a second issuance path appears; until then the cheaper
correct answer is the one above.

## `code_hash` is neither unique nor indexed (§2)

Also a contrast with `refresh_tokens`, and also deliberate. A refresh token is the
only identifier its request carries, so `token_hash` has to be the lookup key and its
unique index is what bounds the consume guard to one row. A reset request carries
**two** things — the email and the code — so the account resolves first by canonical
email (D27) and the code row is found by `user_id`. The hash is compared, never
searched by: no index would ever be probed, so none is created.

Unique would be worse than useless. Six-digit codes collide across users constantly —
with a thousand live codes a collision is likelier than not — and a unique index on
`code_hash` would turn that coincidence into a failed reset for a stranger who did
nothing wrong. Hashing here is hygiene rather than secrecy (a full rainbow of 10⁶
codes is under 32 MB): it keeps a live credential out of a `SELECT *`, a backup, and a
query log, which is what security §3's `\[HARD\]` "anything bearer-like that we store is
stored hashed" asks for. The comparison it feeds is constant-time, in the repository,
for the timing reason D32 states — the schema cannot help with that one.

## The one index

`ix_password_reset_codes_user_id`, **non-unique**: the access path for every statement
in technical-spec §4 (supersede the account's live rows, load them to verify against,
charge a failed attempt across them). The standing partial-index rule in
[`crate::migrations`] governs unique indexes on soft-deletable columns and applies to
neither this index nor this table — there is no `is_deleted` column to predicate on,
and this index is an access path rather than a constraint.

Column order and types are exactly technical-spec §1. The `created_*` columns are the
ones the `Creatable` marker trait names for the `password_reset_code` entity a later
box adds; the repository stamps them from the session, so nothing here defaults or
triggers them. `created_by` is `""` on every row this table will ever hold: a reset
request arrives unauthenticated, so there is no actor, exactly as self-registration
stamps an empty author.

## `impl MigrationTrait for Migration`

### `async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr>`

> `.col(`

§1's "BIGSERIAL PK" is shorthand. On Postgres 18, SeaORM 2.0's
`big_integer().auto_increment()` renders `GENERATED BY DEFAULT AS
IDENTITY` rather than a serial plus a detached sequence. Verified
against `information_schema` to be byte-identical to `users.user_id`
and `refresh_tokens.refresh_token_id`, so this matches the set.

> `.col(`

FK → users.user_id (declared inline below), and the lookup key for
every read of this table; indexed non-uniquely at the end of `up`.

> `.col(`

SHA-256 hex is 64 chars — VARCHAR(64). No unique constraint and no
index: compared, never searched by (module docs, §2).

> `.col(`

Failed presentations charged against this row; at the cap the row
is consumed. DEFAULT 0 so an issued code starts with a full budget
even if an insert omits the column — unlike the `created_*` columns
below, which the repository always stamps, this one has a correct
starting value the schema can state. SMALLINT: the cap is five.

> `.col(`

Every credential expires; a null would be a permanent one.

> `.col(`

Null while live. Set on success, on reaching the attempt cap, and
on supersession by a newer code — a non-null value means dead,
whatever killed it, and nothing reads which.

> `.col(`

Creatable — stamped by the repository, never defaulted here. There
are no `updated_*` or soft-delete columns by design (module docs).

> `.foreign_key(`

The foreign key is part of the table definition, so it drops with
the table in `down`.

> `manager`

Non-unique index on `user_id` — the access path for every statement in §4, and
the only index this table gets. `Index`'s builder expresses it, so no raw DDL
is needed anywhere in this migration: the partial `WHERE` that forced the
`users` migration into `execute_unprepared` is exactly what this table does not
have (module docs).

### `async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr>`

> `manager`

Dropping the table drops its index and its foreign key with it (Postgres), so
neither needs a separate drop — one statement reverses `up` cleanly.
