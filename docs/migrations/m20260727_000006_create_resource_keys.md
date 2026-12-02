# `src/migrations/m20260727_000006_create_resource_keys.rs`

The second of the three i18n tables and the sibling of
[`super::m20260727_000005_create_languages`]. A row is one identifier the SPA writes
into its source — `GENERAL_SAVE`, `VALIDATION_EMAIL_REQUIRED` — and
`GET /api/resources/{lang}` returns those identifiers as the *keys* of the map it
serves. Nothing writes to this table yet; the reference-data CRUD slice owns the
writer, so as with `languages` every constraint below bounds a write path that does not
exist, which is the point. There are deliberately **no seed rows** (§14 decision 8):
every key in the reference's committed seed file is chrome for a product D8 leaves
unnamed, and the tests insert the rows they need.

This table carries no foreign key. It is a referent, not a referrer —
`m20260727_000007_create_resource_values` is the migration that points at both this
table and `languages`.

## There are no `updated_on` / `updated_by` columns, and that is the point of the table

Not an omission, and not a saving. **The key *is* the identity that client code
references**, so there is no such thing as renaming one: changing `GENERAL_SAVE` to
`COMMON_SAVE` is not an edit to a row, it is a delete plus a create, because every
caller in the SPA has to change with it or start rendering nothing. An `UPDATE` that
rewrote `key` in place would leave the database consistent and every client broken,
which is the worst shape a write can have — no error, no signal, and the audit columns
would faithfully record who did it.

Declining the columns is how that gets *enforced* rather than remembered. A later box
declares the `resource_key` entity `SoftDeletable + Creatable` and **not** `Updatable`
(§2), and [`Repository::update`](crate::infrastructure::persistence::Repository::update) stamps `updated_on` /
`updated_by` only for an `Updatable` entity — so with no columns here and no marker
there, the update path has nothing to stamp and nothing to stamp it into. The rule
stops being a convention a future writer has to have read.

The contrast with both siblings is deliberate and worth stating so this does not read
as an inconsistency in the set. `languages` and `resource_values` both carry
`updated_*`, because a display name and a translated string are genuinely editable in
place: nothing outside the row references either, so correcting a typo in "Deutsch" or
in "Save" changes what is displayed and nothing else. Correcting a "typo" in a key
changes what is *addressed*.

[`super::m20260724_000002_create_refresh_tokens`] and
[`super::m20260726_000004_create_password_reset_codes`] are the in-repo precedent for
declining a marker with the reason written in the module doc — but they decline for a
different reason, and conflating the two would lose both. Those tables decline because
a credential is *spent* rather than edited, and `consumed_at` is already the record of
when. This one declines because the column is an identifier other people's code
depends on. Same absence, unrelated arguments.

## Soft delete is present, and it has teeth

Unlike the two credential tables, this one is soft-deletable: `is_deleted` /
`deleted_on` are here because "this identifier is retired" is a statement an
administrator will want to make, and — given no `UPDATE` exists — retirement plus
re-creation is the *only* way to change anything about a key. Declining `Updatable`
and declining `SoftDeletable` together would leave a key immutable and immortal.

It also buys an invariant for free. The catalogue read (§4) asks this table for every
live key and `resource_values` for every live value, then joins them in memory, so a
soft-deleted key removes its strings from **every** language's catalogue without any
statement mentioning it: step two does not return the key, so nothing in step three can
find a partner for it. D16's unconditional filter on this table is what does that work.

Whether this table should be soft-deletable *at all* is the one genuinely open question
about it (§16 open question 5): a key with no live value in any language is already
invisible, so `is_deleted` is arguably a second way to say the same thing — which is
exactly the reasoning that kept `password_reset_code` out of `SoftDeletable`. The
provisional answer is the one implemented here (keep it), because retirement is a
statement independent of whether someone has deleted every translation. Flagged for the
CRUD slice to settle *before* it builds the delete path, not after.

## The one index, and why it is partial

`ux_resource_keys_key` — **partial** unique on `key` where not deleted, which is the
standing rule in [`crate::migrations`] for a unique index on a soft-deletable column and
the same shape `languages` uses for `code`. The predicate is load-bearing here for the
reason above: retirement-and-recreation is the only way to change a key, so a plain
unique index would make the retired spelling unusable forever and the one legitimate
lifecycle this table has would be a one-way door.

`sea_query`'s `Index::create()` cannot express a `WHERE`, so it is raw DDL through
`execute_unprepared` — a fixed string literal with nothing interpolated and nothing to
bind (security §6 governs user input; a migration has none), exactly as the `users` and
`languages` migrations explain.

**The reference indexes `ResourceKeys.Key` not at all** — no unique constraint, no plain
index (verified in `HappyCompany/Migrations.Production/.../AppDbContextModelSnapshot.cs`,
where `Key` is a bare `text` property and the entity declares only `HasKey("Id")`). Two
rows may therefore share a key there, and which value wins in a catalogue built from
them is whatever order the query happened to return. That is an inconsistency to not
mirror, in D16's sense: the port matches the reference's *semantics* and fixes the gaps
that made the ORM worth adopting.

No other index. The catalogue read wants every live row rather than a lookup, so there
is nothing for a second index to accelerate, and `is_deleted` gets none of its own — the
partial predicate above already restricts the only index this table has to live rows.

## `key` is `varchar(128)`; `resource_values.value` will be `text`

The asymmetry between the two columns is deliberate: **bound what has a shape, leave
unbounded what does not.** A key is an identifier a developer types into client source
and compares for equality; it follows a naming convention, so 128 characters sits far
above anything such a convention produces and far below anything that would let the
column start carrying prose. A value is the opposite — a UI string may be one word or a
paragraph of legal copy, and any limit picked now would be picked wrong (§1), so the next
migration gives it `text`.

The bound costs nothing to have and something to lack. In Postgres `varchar(n)` and
`text` share one storage representation, so the length is a check the planner enforces
rather than space it reserves; the only price of the bound is having to choose a number,
and the only price of no bound is that nothing rejects a mistake. A four-kilobyte key is
a bug in whatever wrote it, not a use case, and it would sit in the unique index and in
every catalogue response until someone noticed.

Column order and types are otherwise exactly technical-spec §1, with the one correction
the `languages` box already recorded: `created_by` is `varchar(64)`, not the unbounded
`varchar` §1 writes, matching `users`, `refresh_tokens`, `password_reset_codes` and
`languages`. The audit columns are one shape across the set and this is not the place to
introduce a second. `created_on` / `created_by` are the pair the `Creatable` marker names;
the repository stamps them from the session, so nothing here defaults or triggers them,
and `created_by` is `''` on any row written without an authenticated actor.

## `impl MigrationTrait for Migration`

### `async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr>`

> `.col(`

§1's "BIGSERIAL PK" is shorthand, as in every table in this set:
SeaORM 2.0's `big_integer().auto_increment()` renders `GENERATED BY
DEFAULT AS IDENTITY` on Postgres 18, matching `users.user_id` and
`languages.language_id`. It is the target `resource_values` will
carry a foreign key onto, and it never crosses the wire — the
catalogue map is keyed by `key`, so no surrogate id leaks (§9).

> `.col(ColumnDef::new(ResourceKeys::Key).string_len(128).not_null())`

VARCHAR(128) bounds an identifier that follows a naming convention,
where the next migration's `value` gets `text` because a translated
string follows nothing (module docs). Uniqueness is the partial index
below, never a column constraint. No case constraint, unlike
`languages.code`: a key is matched by exact equality against a
literal in client source, never normalised, so `lower()` would be
wrong rather than merely unnecessary.

> `.col(`

Creatable — stamped by the repository, never defaulted here.
VARCHAR(64) for `created_by`, matching the rest of the set rather
than §1's unbounded `varchar` (module docs).

> `.col(`

No `updated_on` / `updated_by`: a rename is a delete plus a create,
the entity is not `Updatable`, and `Repository::update` therefore has
nothing to stamp (module docs). This gap is the table's defining
feature — do not fix-forward it in without reading that section.

SoftDeletable — the repository sets these; the default keeps a freshly
inserted row live, and D16's unconditional filter is what makes a
retired key vanish from every language's catalogue (§4).

> `manager`

Partial unique index on `key` — `sea_query`'s `Index` builder cannot express a
`WHERE`, so this is raw DDL: a fixed literal, no interpolation and nothing to bind
(security §6 governs user input; a migration has none). The predicate is the whole
point — uniqueness holds over live rows only, so retiring a key releases its
spelling for a later re-creation, which is the only way this table's rows ever
change (module docs). `"key"` is quoted because it is a keyword in SQL, though a
non-reserved one in Postgres; the quoting is what `DeriveIden` emits elsewhere and
hand-written DDL matches it rather than relying on that.

### `async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr>`

> `manager`

Dropping the table drops the partial index with it (Postgres), so it needs no
separate drop — one statement reverses `up` cleanly. Nothing references this table
yet either, so there is no dependent object to drop first; the migration that adds
one (`m20260727_000007_create_resource_values`) applies after this and reverts
before it, so its foreign key is already gone by the time this runs.
