# `src/core/entities/resource_key.rs`

The fifth entity and the sibling of [`super::language`]. A row is one identifier the SPA
writes into its source — `GENERAL_SAVE`, `VALIDATION_EMAIL_REQUIRED` — and those
identifiers are the *keys* of the map `GET /api/resources/{lang}` serves. Its columns
mirror `m20260727_000006_create_resource_keys` exactly, in the same order, so the entity
mapping and the schema stay a one-file diff apart.

Six columns, and the defining feature of the table is which two are **missing**.

## Not [`Updatable`](crate::infrastructure::persistence::Updatable), because the key is the identity

There are no `updated_on` / `updated_by` columns to declare, and that is not a saving.
**The key *is* the identity that client code references**, so there is no such thing as
renaming one: changing `GENERAL_SAVE` to `COMMON_SAVE` is not an edit to a row, it is a
delete plus a create, because every caller in the SPA has to change with it or start
rendering nothing. An `UPDATE` that rewrote `key` in place would leave the database
consistent and every client broken — no error, no signal — and the audit columns would
faithfully record who did it.

Declining the marker is what makes that structural rather than remembered.
[`Repository::update`](crate::infrastructure::persistence::Repository::update) stamps `updated_on` / `updated_by`
only for an `Updatable` entity, so with no columns in the table and no marker here the
update path has nothing to stamp and nowhere to stamp it. The rule stops being a
convention a future writer has to have read.

[`super::refresh_token`] and [`super::password_reset_code`] are the in-repo precedent for
declining a marker with the reason written in the module doc, and this entity follows
that form — but **it declines for an unrelated reason, and a reader who knows theirs will
assume it here wrongly.** Those two decline because a credential is *spent* rather than
edited: `consumed_at` is already the record of when, so `updated_*` beside it would
duplicate it. This one declines because the column is an identifier other people's code
depends on. Same absence, different argument, and conflating them loses both.

The contrast with the two i18n siblings is equally deliberate. [`super::language`] and
`resource_value` both carry `updated_*`, because a display name and a translated string
are genuinely editable in place — nothing outside the row references either, so
correcting a typo in "Deutsch" or in "Save" changes what is displayed and nothing else.
Correcting a "typo" in a key changes what is *addressed*.

## [`SoftDeletable`](crate::infrastructure::persistence::SoftDeletable), provisionally — the interesting half

`is_deleted` / `deleted_on` are here because "this identifier is retired" is a statement
an administrator will want to make, and — given no `UPDATE` exists — retirement plus
re-creation is the *only* way anything about a key ever changes. Declining `Updatable`
and `SoftDeletable` together would leave a key immutable and immortal.

It also buys an invariant that costs nothing to hold. The catalogue read (technical-spec
§4) asks this table for every live key and `resource_values` for every live value, then
joins them in memory, so **a soft-deleted key removes its strings from every language's
catalogue even while a live value row still points at it** — step two does not return the
key, so nothing in step three can find a partner for it. D16's unconditional filter on
this table is what does that work, with no statement anywhere naming `is_deleted`.

**This marker is provisional, and it is the one genuinely open call in the slice**
(technical-spec §16 open question 5). A key with no live value in any language is already
invisible, so `is_deleted` on it is arguably a second way to say the same thing — which
is exactly the reasoning that kept [`super::password_reset_code`] out of
`SoftDeletable`. The provisional answer is the one implemented here: keep it, because
retirement is a statement independent of whether someone has deleted every translation,
and because §4's read gives the invariant real teeth. **The named reviewer is the
reference-data CRUD slice**, which should settle it *before* it builds the delete path,
not after. Nothing here should be read as settled.

## No `sortable:` clause

The same reasoning as [`super::language`] (technical-spec §2). Neither i18n endpoint
accepts a client sort key — no `sortingColumn`, no `isAsc`, no query parameters at all
(§9) — so the allowlist has nothing to admit, and
[`RepositoryEntity::sort_column`](crate::infrastructure::persistence::RepositoryEntity::sort_column) falls through
to its fail-closed default, which rejects **every** key rather than passing an unknown
one through. CLAUDE rule 8 and security §6 are satisfied vacuously: no client string
reaches `ORDER BY`, because no client string reaches this entity. The catalogue read is
not ordered at all — it wants every live row and joins in memory, so the order the
database returns them in is not observable in the response, which serializes from a
`BTreeMap` (§9). The condition for adding the clause is a client that sorts: an admin
list route that accepts a sort key, at which point `key` and `createdOn` are the
plausible entries.

## `DateTimeUtc`

Timestamps are [`DateTimeUtc`], not `DateTimeWithTimeZone`, as in every sibling entity.
Both map to the migration's `TIMESTAMPTZ`, but code-style §10 fixes the Rust
representation to `DateTime<Utc>`, which is also what the repository stamps
(`Value::from(Utc::now())`) and what every fixture uses, so audit stamping works with no
change to `Repository::add`/`delete`.

No `Serialize` / `Deserialize`: the identifier reaches the wire as a *map key* built by
the service (§9), never as a serialized row, and `resource_key_id` must not cross the
wire at all. Both column pairs this entity does declare are handed to the repository
through a single [`impl_repository_entity!`](crate::impl_repository_entity) invocation, which emits the total
[`RepositoryEntity`](crate::infrastructure::persistence::RepositoryEntity) hooks the repository reads and the
marker traits a service bounds on together, so the two can never drift
(`src/infrastructure/persistence/repositories/traits.rs`).

## `pub struct Model`

Field order and types are exactly `m20260727_000006_create_resource_keys` §1. **There
are no `updated_on` / `updated_by` fields because there are no such columns** — a rename
is a delete plus a create (module docs). `deleted_on` is nullable because it is unset
until the key is retired.

### `pub key: String,`

Matched by **exact equality** against a literal in client source — never lowercased,
never normalised, so unlike `languages.code` there is no case constraint and a
`lower()` here would be wrong rather than merely unnecessary.

`ux_resource_keys_key` is **partial** (`WHERE is_deleted = false`), so uniqueness
holds among live rows only and retiring a key releases its spelling for a later
re-creation — which is load-bearing here, because that cycle is the only way a key
ever changes (module docs).

## `pub enum Relation {}`

This table is a referent, not a referrer: it carries no foreign key, and
`resource_values` is the side that points at it (`fk_resource_values_resource_key_id`).
The catalogue read does not traverse the relation either — it reads both tables
separately and joins them in memory, which is what gives the soft-delete invariant above
its teeth (technical-spec §4). `resource_value` — a later box in this slice — is the
entity that declares real `Relation` variants; typed eager loading remains out of scope
(`src/infrastructure/persistence/repositories/query.rs`, technical-spec §14 decision 2).

## `crate::impl_repository_entity!`

One invocation declares the soft-delete pair and the single `created:` audit pair — and
deliberately neither `updated:` nor `sortable:`. The clauses are in the macro's fixed
order (`soft_delete`, `created`, `updated`, `sortable`), each comma-terminated.

What the absent `updated:` clause means for a future writer, stated plainly because the
consequence is silent: `Repository::update` on this entity stamps **nothing**. It will
still happily emit an `UPDATE` for whatever column an `ActiveModel` marks as set, with no
`updated_on` and no `updated_by`, because there are no such columns to stamp. So an admin
UI that offers an "edit key" field is editing something the audit trail cannot record —
and that is not a gap to fix by adding the columns, it is the signal that the operation
should be a delete plus a create (module docs, technical-spec §1).

The absent `sortable:` clause leaves `RepositoryEntity::sort_column` at its fail-closed
default, which rejects every key — including one naming a column this entity has. That is
the intended state: no i18n endpoint accepts a sort key (technical-spec §9), so there is
no client string to allowlist, and the catalogue read is not ordered in SQL at all.
