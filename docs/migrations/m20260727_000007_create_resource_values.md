# `src/migrations/m20260727_000007_create_resource_values.rs`

The third and last of the i18n tables, and the only one in the set that references
anything: a row joins a [`languages`](super::m20260727_000005_create_languages) row to a
[`resource_keys`](super::m20260727_000006_create_resource_keys) row and carries the text
the SPA renders. `GET /api/resources/{lang}` is built from this table plus that one —
§4 reads every live key, then every live value for the resolved language, and joins the
two lists in memory on `resource_key_id`. Nothing writes here yet; the reference-data
CRUD slice owns the writer, so as with both siblings every constraint below bounds a
write path that does not exist, and there are deliberately **no seed rows** (§14
decision 8).

## This migration genuinely must come after both siblings

Its two foreign keys need their targets to exist, so the position in
[`Migrator::migrations`](crate::migrations::Migrator) is a *dependency*, not merely an
authoring order. That is the one thing that distinguishes it from its siblings:
`languages` and `resource_keys` reference nothing and were **appended** to the set, and
their module docs say so precisely because their position carries no meaning beyond "this
is when it was written". This one would fail on a database where either sibling had not
applied, and its `down` therefore has to run *before* theirs — which the runner gives for
free, since `down` reverts in reverse order.

## Two foreign keys, both `ON DELETE RESTRICT`

`fk_resource_values_language_id` → `languages(language_id)` and
`fk_resource_values_resource_key_id` → `resource_keys(resource_key_id)`, named on the
`fk_{table}_{column}` pattern
[`super::m20260726_000004_create_password_reset_codes`] and
[`super::m20260724_000002_create_refresh_tokens`] established, and declared inline in the
`CREATE TABLE` the same way, so both drop with the table in `down`.

`RESTRICT` is the honest default given **soft delete is the deletion mechanism here**
(§1). Every one of these three tables is `SoftDeletable`, retirement sets `is_deleted`,
and the application never issues a hard delete against any of them — so the referential
action is not a policy about routine behaviour, it is what happens when someone reaches
*past* the application with a `DELETE`, by hand or from a script. Failing loudly is the
right answer in that situation: `CASCADE` would silently hard-delete every translation of
a retired key across every language, with no soft-deleted row left to notice, and
`SET NULL` cannot even be spelled here because both columns are `NOT NULL`. Refusing
costs the operator one error message and tells them the row they wanted to remove has
dependents they had not thought about.

The reference makes the same call — `OnDelete(DeleteBehavior.Restrict)` on both relations
in `AppDbContextModelSnapshot.cs` — so this is a case of matching it rather than
diverging, and it is worth saying which of the two is happening.

Stated explicitly rather than left to Postgres's default, which is `NO ACTION`. The two
differ in exactly one way that matters: `NO ACTION` allows the check to be deferred to the
end of the statement, so a rule or trigger firing inside the same statement could delete
the referencing rows and let the parent delete succeed, whereas `RESTRICT` checks
immediately and cannot be talked out of it. Naming the action also makes the intent legible
in `\d resource_values` to whoever is standing at a `psql` prompt wondering why their
`DELETE` was refused.

## The one index, and why its leading column and its predicate are what they are

`ux_resource_values_language_key` — **partial** unique on `(language_id,
resource_key_id)` where not deleted. It does two jobs, which is why §1 says no second
index is needed:

- **The rule.** At most one live translation per key per language. Without it a key could
  hold two live values in one language and which one the catalogue served would be
  whatever order the planner happened to return.
- **The access path.** Its leading column is `language_id` and its predicate is the read's
  predicate, so §4's third read — every live value for one language — is a scan of exactly
  the index entries it wants and nothing else. A composite index serves a prefix of its
  columns, so putting `language_id` first is what makes the constraint double as the read;
  `(resource_key_id, language_id)` would enforce the identical rule and be useless to that
  query.

**Partial** is the standing rule in [`crate::migrations`] for a unique index on a
soft-deletable column, and this is the table where breaking it would bite hardest.
Correcting a translation by retiring the old row and inserting a new one is the obvious
shape for the future writer, and under a plain unique index the *first* soft delete would
burn the `(language, key)` pair forever — that language could never hold a value for that
key again. Soft delete would not be soft.

**The reference's index is not partial** (verified in
`HappyCompany/Infrastructure.Persistence/.../ResourceValueExtensions.cs`, which is a bare
`HasIndex(prop => new { prop.LanguageId, prop.ResourceKeyId }).IsUnique()`, and in the
production model snapshot, where it appears with no filter). Its `ResourceValue` implements
`ISoftDeletion`, so it has precisely the trap above: soft-delete a value there and the pair
is spent. That is an inconsistency to not mirror, in D16's sense — the port matches the
reference's semantics and fixes the gaps that made the ORM worth adopting.

No index on `resource_key_id` alone, and that is a deliberate subtraction rather than an
oversight: EF creates one automatically for every foreign key, so the reference has one,
and Postgres creates none. Two candidate readers might want it — the `RESTRICT` check when
a key is hard-deleted, and a hypothetical "every language's value for this key" read — and
neither exists. The first is the path this table is built to make impossible, and the second
is not in §4. An unused index still has to be maintained on every write. *Trigger:* the CRUD
slice, if its editing surface loads one key across all languages — at which point the index
has a reader and a reason.

## `value` is `text`; the sibling's `key` is `varchar(128)`

The asymmetry is the point, and the [`resource_keys`](super::m20260727_000006_create_resource_keys)
migration already argues the other half of it: **bound what has a shape, leave unbounded
what does not.** A key is an identifier a developer types into client source and compares
for equality, so it follows a naming convention and 128 characters is comfortably above
anything such a convention produces. A value is prose written by whoever writes the
product's copy — one word (`Save`), a sentence, or a paragraph of legal boilerplate — and
any limit picked today would be picked wrong (§1). `varchar(n)` and `text` share one
storage representation in Postgres, so the choice is only about which mistakes the column
rejects, and for this column there is no mistake a length could catch: nothing here is an
identifier, an index key, or a lookup argument. The consequence is named in §15 — the
catalogue response has no ceiling in the code — and belongs at the response, not at the
column.

`NOT NULL`, which is a divergence: the reference leaves `Value` nullable (no
`.IsRequired()`, so plain `text` in the snapshot). A null there is a value row that
exists and says nothing, and the catalogue read would have to decide whether it
serializes as `null`, as `""`, or as an absent key — three answers, all defensible, chosen
by whoever wrote the serializer. Here **a missing translation is a missing row**: §4's
in-memory join drops keys with no value, so absence already has one unambiguous
representation and a second one is not wanted.

## Soft delete, and what it buys the read

`is_deleted` / `deleted_on` are here because a later box declares `resource_value` as
`SoftDeletable + Creatable + Updatable` (§2). Both audit pairs are present too: unlike a
key, a translated string is genuinely editable in place — nothing outside the row
references it, so fixing a typo in "Save" changes what is displayed and nothing else.

D16's unconditional filter is what makes a retired value vanish from the catalogue
without any statement mentioning `is_deleted` (CLAUDE rule 5). Worth pairing with the
sibling's note on the same mechanism: a soft-deleted *value* disappears because the
repository filters this table, and a soft-deleted *key* disappears because the repository
filters that one and the join in §4 then finds no partner — two different tables, one
mechanism, and the second is the invariant §15 flags as fragile if the three reads are
ever collapsed into one joined statement.

Column order and types are otherwise exactly technical-spec §1, with the one correction
both siblings already recorded: `created_by` / `updated_by` are `varchar(64)`, not the
unbounded `varchar` §1 writes, matching `users`, `refresh_tokens`,
`password_reset_codes`, `languages` and `resource_keys`. The audit columns are one shape
across the set. The repository stamps them from the session, so nothing here defaults or
triggers them, and `created_by` is `''` on any row written without an authenticated actor.

## `impl MigrationTrait for Migration`

### `async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr>`

> `.col(`

§1's "BIGSERIAL PK" is shorthand, as in every table in this set:
SeaORM 2.0's `big_integer().auto_increment()` renders `GENERATED BY
DEFAULT AS IDENTITY` on Postgres 18, matching `users.user_id`,
`languages.language_id` and `resource_keys.resource_key_id`. Nothing
references this table, so this key is an identity and not a target;
it never crosses the wire either, since the catalogue is a flat map
keyed by `key` (§9).

> `.col(`

FK → languages.language_id (declared inline below) and the leading
column of the one index, which is what makes that index the access
path for §4's per-language read as well as the uniqueness rule.

> `.col(`

FK → resource_keys.resource_key_id (declared inline below). Carries no
index of its own, deliberately: nothing reads by it and no hard delete
exists to need one (module docs).

> `.col(ColumnDef::new(ResourceValues::Value).text().not_null())`

TEXT, unbounded, where the sibling's `key` is VARCHAR(128): a
translated string may be a word or a paragraph of legal copy and any
limit would be picked wrong (module docs). NOT NULL because a missing
translation is a missing row, unlike the reference's nullable column.

> `.col(`

Creatable — stamped by the repository, never defaulted here.
VARCHAR(64) for `created_by`, matching the rest of the set rather than
§1's unbounded `varchar` (module docs).

> `.col(ColumnDef::new(ResourceValues::UpdatedOn).timestamp_with_time_zone())`

Updatable — nullable until the first update stamps them. Present here
and absent from `resource_keys` for the reason that migration argues:
a string is edited in place, an identifier is not.

> `.col(`

SoftDeletable — the repository sets these; the default keeps a freshly
inserted row live, and D16's unconditional filter is what removes a
retired value from the catalogue with no statement mentioning it.

> `.foreign_key(`

Both foreign keys are part of the table definition, so both drop with
the table in `down`. RESTRICT is stated rather than left to Postgres's
NO ACTION default, and it fires only for a hard delete the application
never issues — which is exactly when failing loudly is wanted (module
docs).

> `manager`

Partial unique index on `(language_id, resource_key_id)` — `sea_query`'s `Index`
builder cannot express a `WHERE`, so this is raw DDL: a fixed literal, no
interpolation and nothing to bind (security §6 governs user input; a migration has
none), exactly as both sibling migrations explain. Two properties are load-bearing
and neither is incidental to how it is spelled: `language_id` leads, so §4's
per-language read uses this index rather than needing one of its own, and the
predicate matches that read's predicate, so the scan touches live rows only.
Partial also keeps a retired translation from burning its `(language, key)` pair —
the trap the reference's plain unique index has (module docs).

### `async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr>`

> `manager`

Dropping the table drops the partial index and both foreign keys with it
(Postgres), so none of the three needs a separate drop — one statement reverses
`up` cleanly. Nothing references this table, so there is no dependent object to
drop first; and because `down` reverts in reverse order, this runs before the two
migrations that create its FK targets, so their `DROP TABLE`s find no dependents
either.
