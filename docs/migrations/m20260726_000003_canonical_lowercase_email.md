# `src/migrations/m20260726_000003_canonical_lowercase_email.rs`

That migration indexed `"email"` verbatim, so uniqueness over live rows is
case-**sensitive**: `A@x.com` and `a@x.com` are two rows, two accounts, two password
hashes — and, because the sign-in rate limiter keys its per-account counter off the
submitted string, two independent attempt budgets against what the person typing
them experiences as one address. Neither consequence was intended. The domain part
of an address is case-insensitive by RFC, the local part is case-sensitive on paper
and nowhere in practice, and no mail provider this API will meet delivers the two
spellings to different mailboxes. Treating them as one identity is the correct
model; the schema simply did not say so.

The repair is two commits. This one is the **database half**: it rewrites the stored
data to lowercase and re-keys the index. The follow-up is the **application half**:
the DTO boundary normalises a submitted address to trimmed-lowercase on
deserialization, so every needle that reaches `Column::Email.eq(...)` is already
canonical and the equality is an exact match against an equally canonical column.

## Two indexes afterwards, doing two different jobs

`users.email` leaves this migration carrying a unique **rule** and a separate lookup
**path**, because one index can no longer be both. `ux_users_email_active` keeps the
name and the uniqueness, re-keyed to `lower("email")` so two casings are one address;
that key is exactly what stops it from answering the plain `WHERE email = $1` the
sign-in lookup issues, so `ix_users_email_active` — non-unique, same partial
predicate — is added alongside it to serve that read. The comment on step 4 argues it
in full, with the `EXPLAIN` behaviour that made it non-optional.

## Why the database half lands first

The order is not stylistic. Were the application to start lower-casing its lookup
needle while a mixed-case row was still stored, `Column::Email.eq(needle)` would stop
matching that row: its owner would be locked out of an account that is still sitting
there, live and undeleted. And locked out *silently* — sign-in deliberately cannot
distinguish an unknown email from a wrong password (technical-spec §15), so the
attempt returns the same indistinguishable failure a typo does, and nothing in the
logs marks it as different from one. Migrating the data first closes that window
before it opens: once `up` commits, every stored address equals its own `lower()`, so
a canonical needle matches rows written by the old application and the new one alike.

## What this migration deliberately does not do

There is no `DELETE`, no `ON CONFLICT`, and no de-duplication anywhere below. Two
live rows differing only in case are two accounts, with two credentials, two
histories, and possibly two people behind them; deciding which one survives a merge
is a judgement about the business, and an unattended migration running at deploy time
is the worst available place to make it. So the rewrite is left to collide with the
index it runs under, and the deploy stops with the schema untouched. The comment on
the `UPDATE` says what the operator sees and gives them the query that finds the
offending pairs.

## `impl MigrationTrait for Migration`

### `async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr>`

> `manager`

Step 1 of 4, and its position is load-bearing: the rewrite runs *before* the
case-sensitive index is dropped, so that index is what adjudicates it. If two
live rows differ only in case, the `UPDATE` collides there and fails loudly
instead of quietly folding one account's address onto another's.

WHAT THE OPERATOR SEES on a collision: `migrate up` exits non-zero with
`duplicate key value violates unique constraint "ux_users_email_active"`.
sea-orm-migration wraps each Postgres migration in a transaction
(`MigrationTrait::use_transaction` defaults to `None`, which the Postgres
backend reads as "yes") and inserts the `seaql_migrations` row inside it, so
the failure rolls the whole migration back and records nothing: the schema is
as it was, this migration is still pending, and re-running it once the data is
fixed is safe. The query that finds what to fix:

    SELECT lower(email), count(*) FROM users
    WHERE is_deleted = false GROUP BY 1 HAVING count(*) > 1

There is deliberately no PL/pgSQL pre-flight `DO $$ ... RAISE EXCEPTION ... $$`
ahead of this. It could only restate a failure the constraint already reports
correctly, atomically, and with the offending index named — buying a friendlier
sentence in exchange for a second copy of the uniqueness rule that can drift
from the index it paraphrases.

The `WHERE` deliberately does not mention `is_deleted`, so soft-deleted rows
are rewritten too. It is not a filter over live rows; it is a no-op skip for
rows already canonical. Leaving a soft-deleted row mixed-case would hand a
restored account a stored value the canonical needle can never match — the same
silent lock-out above, deferred to whoever undeletes it. (The standing rule
that raw SQL against a soft-deletable table states its own `is_deleted = false`
governs application queries bypassing the repository; a migration runs below
the repository, on every row, by design.)

`updated_on` / `updated_by` are deliberately not stamped. Those columns belong
to `Repository::update`, which fills them from the session (CLAUDE rule 6);
there is no session here and no actor, because this is a change of
representation rather than an edit anyone made. An invented audit entry would
be worse than the absent one — it would read as a real change by a real author.

Fixed literal: nothing interpolated and nothing to bind (security §6 governs
user input; there is none here).

> `manager`

Step 2 of 4: drop the case-sensitive index. The schema builder expresses this
one — a drop needs only the name, none of the partiality or the expression key
that force the two `CREATE`s below and in `m20260724_000001` into raw DDL.

> `manager`

Step 3 of 4: the same index, re-keyed. Raw DDL because `sea_query`'s `Index`
builder expresses neither half of it — not the partial `WHERE`, as
`m20260724_000001` already notes, and not an expression key.

The predicate is unchanged and still load-bearing: uniqueness holds over live
rows only, so a soft-deleted account releases its address for re-registration.
That is the standing rule in [`crate::migrations`] for a unique index on a
soft-deletable column, and re-keying does not weaken it.

The `lower("email")` key is the new part, and it is what makes "one address in
two casings" one address to the database: the constraint now rejects an
incoming `A@x.com` against a stored `a@x.com` instead of admitting a second
account beside it. `lower(text)` is IMMUTABLE, which is exactly what makes it
legal here — Postgres indexes an expression only when its value cannot change
for a given input, since the stored index entry would otherwise go stale.

THE NAME IS PRESERVED, and that is a contract rather than tidiness: the driver
names the violated index in its unique-violation message, and that name is how
the service layer tells an email collision (409 EMAIL_EXISTS) apart from any
other unique constraint `users` might grow. One test asserts the driver message
contains it; another asserts the 409 response body does not leak it. Only the
key moves.

Fixed literal: nothing interpolated and nothing to bind (security §6).

> `manager`

Step 4 of 4: the access path, which step 3 would otherwise have taken away.

An expression index answers only the expression. `ux_users_email_active` can no
longer serve `WHERE email = $1` — the shape `Column::Email.eq(needle)` generates,
and the shape the sign-in lookup in `src/services/general/auth.rs` issues on every
attempt. Postgres cannot prove `email = 'a@x.com'` implies
`lower(email) = 'a@x.com'`, because nothing in the schema tells it the stored
values are lowercase, so the planner falls back to reading every live row and
filtering. `EXPLAIN` says so directly: over 5000 seeded rows with the functional
index alone, plain equality plans as `Seq Scan on users` with `email` demoted to
a `Filter`, and it stays a scan even with `enable_seqscan = off` — the planner
only downgrades to a bitmap scan whose sole index condition is the partiality
predicate. That is a scan of all live accounts on the hottest read in the system,
and it
would arrive the moment this migration lands — a certainty, not a risk, which is
why the remedy is here rather than in a follow-up nobody writes.

This index is an access path and not a constraint, and the two differences from
step 3 both follow from that:

- **Non-unique on purpose.** Uniqueness is `lower("email")`'s rule and belongs
  to exactly one index. A second unique index over the raw column would be the
  same rule stated a second time in weaker terms — two objects to keep in
  agreement, and a case-sensitive one that could admit what the real rule
  rejects.
- **Partial on the same predicate.** Every read through the repository carries
  D16's unconditional `is_deleted = false`, so a lookup never probes a dead row
  and indexing them would only pay to maintain entries nothing reads. The
  predicate also has to match the one the query carries, or the planner cannot
  prove the index covers the rows asked for and will not use it at all.

Plain equality is the right shape to optimise for, rather than teaching services
to ask for `lower(email)`: the stored value is canonical because the DTO layer
normalises the address at deserialization, so the needle arriving at the
repository is already lowercase and an exact match is the honest comparison.
Wrapping the call site in `Func::lower(...)` would push SQL shape up into
`src/services/`, make every caller responsible for remembering it, and contradict
the canonicalise-at-the-boundary design this migration exists to complete.

Raw DDL for the partial `WHERE`, as above. Fixed literal: nothing interpolated
and nothing to bind (security §6).

### `async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr>`

> `manager`

This reverses the schema and not the data. `lower()` is not invertible and the
original casing is gone the moment `up` committed, so after `down` the column
is still entirely lowercase — it is simply no longer required to be. That
asymmetry is also why `down` cannot fail on data: over lowercase-only rows the
plain index is strictly weaker than the functional one, so every row that
satisfied the constraint being dropped satisfies the one being recreated.

The three statements are `up`'s steps 4, 3 and 2 undone in reverse, so the two
bodies read as inverses line for line.

> `manager`

Undoes step 4. The access path goes first because reverting step 3 restores a
plain unique index on `email`, which serves plain equality itself — leaving this
one behind would strand a redundant index on a schema that never had it.

> `manager`

Undoes step 3.

> `manager`

Undoes step 2, and step 1 is not undone at all (see above).

Byte-identical to the DDL in `m20260724_000001_create_users`, deliberately: an
`up` -> `down` -> `up` round-trip must land on exactly the schema that
migration creates, not on an equivalent-looking one. Fixed literal: nothing
interpolated and nothing to bind (security §6).
