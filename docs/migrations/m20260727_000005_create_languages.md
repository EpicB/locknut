# `src/migrations/m20260727_000005_create_languages.rs`

The first of the three i18n tables and the one the other two hang off. A row is a
locale the SPA may ask for by `code`: `GET /api/languages` lists them, and the `code`
of a row is the address `GET /api/resources/{lang}` is called with. Nothing writes to
this table yet — the reference-data CRUD slice owns the writer — so every constraint
below exists to bound a write path that does not exist, which is the point: the schema
is what the writer will have to agree with rather than the other way round.

There are deliberately **no seed rows** (§14 decision 8). A migration insert is
immutable once merged, `migrate seed` does not exist, and an empty list is a correct
answer for a system with no content, so `GET /api/languages` answers `[]` on a fresh
database and the tests insert the rows they need.

Column order and types are exactly technical-spec §1. Soft-delete (`is_deleted` /
`deleted_on`) and both audit pairs (`created_*`, `updated_*`) are present, because a
later box declares `language` as `SoftDeletable + Creatable + Updatable` (§2); the
repository stamps and filters them, so nothing here defaults or triggers them beyond
`is_deleted DEFAULT false`.

## Three constraints, two of which need raw DDL

`ux_languages_code` — **partial** unique on `code` where not deleted, which is the
standing rule in [`crate::migrations`] for a unique index on a soft-deletable column
and the same shape [`super::m20260724_000001_create_users`] uses for `email`. A plain
unique index would let a soft-deleted row keep occupying its code forever, so retiring
`pt-BR` would make `pt-BR` unusable for good and soft delete would not be soft. It is
also the access path for the catalogue endpoint's `code` lookup, so the one object is
both the rule and the read.

`ux_languages_single_default` — **partial** unique on `is_default` where `is_default`
and not deleted. A unique index over a column that can only hold one value inside its
own predicate admits at most one row satisfying it, so "at most one default language"
stops being a convention a service has to remember and becomes something the database
refuses to break. Partial for the same reason as above, and for a second one: without
`is_deleted = false` in the predicate a soft-deleted default would block a live
replacement from ever being marked default.

This is the opposite call from the one
[`super::m20260726_000004_create_password_reset_codes`] makes, and the contrast is
worth stating so neither reads as an accident. That table declines a partial unique
because one transaction in one code path already maintains the invariant and the index
would only buy protection against a second issuing path that does not exist — at the
cost of a unique-violation race on a route that must not 500. Here there is no code
path at all yet, so there is nothing maintaining the invariant, and the write that
would violate it has not been designed. An index is the only place the rule can live
today, and a unique violation on a future admin-only write is a correct, loud answer
rather than an enumeration oracle on a public one.

Both of those are partial, and `sea_query`'s `Index::create()` cannot express a
`WHERE`, so both are raw DDL through `execute_unprepared` — fixed string literals with
nothing interpolated and nothing to bind, exactly as the `users` migration explains
(security §6 governs user input; a migration has none).

`ck_languages_code_lowercase` — check that `code` equals its own lower case. **This
one goes through the schema builder**, as `Check::named`, rather than raw DDL: unlike a
partial index, `sea_query` 1.0 can express a *named* check constraint, so the name the
spec fixes survives without hand-written SQL, the constraint lives inside the `CREATE
TABLE` statement, and it drops with the table in `down`. Raw DDL is the escape hatch
for what the builder cannot say (code-style §7), and here it can.

Why the rule is in the database at all: storage normalisation makes the
case-insensitive lookup in §4 a single `to_lowercase` on the **input** and never a
`lower()` on the column. That distinction is not stylistic — an expression index is
the only thing that answers `WHERE lower(code) = $1`, and
[`super::m20260726_000003_canonical_lowercase_email`] is the migration that had to
learn that the hard way on `users.email`, where a functional unique index stopped
serving plain equality and a second index had to be added beside it to restore the
access path. Constraining the stored value instead means `ux_languages_code` is keyed
on the bare column, plain equality uses it, and one index is both the rule and the
read. An application-side convention could not have bought that, because the planner
cannot know about a convention.

## `impl MigrationTrait for Migration`

### `async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr>`

> `.col(`

§1's "BIGSERIAL PK" is shorthand, as in every table in this set:
SeaORM 2.0's `big_integer().auto_increment()` renders `GENERATED BY
DEFAULT AS IDENTITY` on Postgres 18, matching `users.user_id`.

> `.col(ColumnDef::new(Languages::Code).string_len(16).not_null())`

VARCHAR(16) holds every BCP 47 tag this project will plausibly
serve (`en`, `pt-BR`, `zh-Hant`) and bounds what the boundary
validator has to accept (§11). Uniqueness is the partial index
below, never a column constraint; the lower-case rule is the named
check at the end of this statement.

> `.col(ColumnDef::new(Languages::Name).string_len(64).not_null())`

The endonym — "Deutsch", not "German" — because a picker is read by
someone who does not yet have a language they can read the list in.

> `.col(`

Layout direction, so the SPA can set `dir` without a table of its
own that would have to be kept in step with this one.

> `.col(`

At most one live row may be true — `ux_languages_single_default`
below is what enforces it. DEFAULT false so an insert that omits
the column cannot accidentally claim the slot.

> `.col(`

Creatable — stamped by the repository, never defaulted here.
`created_by` is VARCHAR(64) rather than the unbounded `varchar` §1
writes, matching `users`, `refresh_tokens` and
`password_reset_codes`: the audit columns are one shape across the
set, and this migration is not the place to introduce a second.

> `.col(ColumnDef::new(Languages::UpdatedOn).timestamp_with_time_zone())`

Updatable — nullable until the first update stamps them.

> `.col(`

SoftDeletable — the repository sets these; the default keeps a
freshly inserted row live.

> `.check(Check::named(`

`code` is stored lower case, and the database is what says so
(module docs). Named through `Check::named`, so the spec's name
survives without raw DDL and the constraint is part of the table
definition — it drops with the table in `down`, the way the
sibling migrations' foreign keys do. Renders as
`CONSTRAINT "ck_languages_code_lowercase" CHECK ("code" =
LOWER("code"))`; no value is interpolated, and the expression is
built rather than spelled.

> `manager`

Partial unique index on `code` — `sea_query`'s `Index` builder cannot express a
`WHERE`, so this is raw DDL: a fixed literal, no interpolation and nothing to
bind (security §6 governs user input; a migration has none). The predicate is
the whole point — uniqueness holds over live rows only, so a soft-deleted
language releases its code. Keyed on the bare column, not on `lower("code")`,
because `ck_languages_code_lowercase` already guarantees the stored value is
canonical, so plain equality is both the honest comparison and the one this
index answers.

> `manager`

Partial unique index on `is_default`, over exactly the rows where it is true and
the row is live. Inside that predicate the indexed column has one possible
value, so the index admits at most one row: "at most one default language" is a
database invariant rather than a rule a future writer has to remember. Raw DDL
for the same reason as above, and a fixed literal for the same reason.

### `async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr>`

> `manager`

Dropping the table drops both partial indexes and the named check constraint
with it (Postgres), so neither needs a separate drop — one statement reverses
`up` cleanly.
