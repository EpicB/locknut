# `src/core/entities/lookup.rs`

The sixth entity, and the first that is neither an account, a credential, nor part of the
i18n set: a row is one entry in a named category — `(lookup_type = "supported_countries",
code = "pt", name = "Portugal")` — and the category is the address
`GET /api/lookups/{type}` reads by. Its columns mirror
`m20260727_000008_create_lookups` exactly, in the same order, so the entity mapping and
the schema stay a one-file diff apart.

It carries the **full marker set** — [`SoftDeletable`](crate::infrastructure::persistence::SoftDeletable),
[`Creatable`](crate::infrastructure::persistence::Creatable), [`Updatable`](crate::infrastructure::persistence::Updatable) — like
[`super::user`], [`super::language`] and [`super::resource_value`], and like the last two
it declares **no sort allowlist**. Each of those four choices is technical-spec §2, and
each is recorded here because each is the kind of thing a later reader either "fixes" or
copies without knowing why.

## [`SoftDeletable`](crate::infrastructure::persistence::SoftDeletable) — retirement, and the reads it buys

Retiring an entry is the only removal this slice offers; nothing hard-deletes. The marker
is what makes that mean something beyond a flag:

- `ux_lookups_type_code` is **partial** (`WHERE is_deleted = false`), so uniqueness holds
  among live rows only and retiring `("currencies", "usd")` releases `usd` for a later
  re-creation rather than burning it forever. A create reusing a retired entry's code is
  expected to succeed, and the acceptance criteria pin it.
- D16's unconditional filter keeps retired rows out of the category read with **no
  condition written anywhere** (CLAUDE rule 5), and out of the id lookups behind the
  update and delete paths too — which is why "no such id" and "already retired" are the
  same 404 in §6: they are the same query result. Deleted rows are reachable only through
  the greppable `.include_deleted()`, which nothing in this slice calls.

There is deliberately **no `is_active` column beside `is_deleted`**. A second liveness
flag would have to be filtered by hand in every read, which is precisely what the
unconditional filter exists to make unnecessary (technical-spec §1).

## [`Creatable`](crate::infrastructure::persistence::Creatable) and [`Updatable`](crate::infrastructure::persistence::Updatable) — and the
reference's silent edit

Both audit pairs are in the table and both markers are declared, so
[`Repository::add`](crate::infrastructure::persistence::Repository::add) stamps `created_on` / `created_by` and
[`Repository::update`](crate::infrastructure::persistence::Repository::update) stamps `updated_on` / `updated_by`
from the acting session — CLAUDE rule 6 is mechanical here rather than remembered, because
by the time a service could set an audit column by hand the repository has already set it.
Unlike [`super::refresh_token`] and [`super::password_reset_code`], which decline
`Updatable` because their one mutation *is* their audit, a lookup row has genuinely
editable fields — `code` and `name` — so "who last changed this, and when" is a real
question with a real answer.

**Divergence from the reference, stated:** `HappyCompany`'s `Lookup` implements
`ICreationInfo` and `ISoftDeletion` but **not** `IUpdationInfo`, while `LookupsController`
exposes `PUT` and `LookupService.EditLookup` writes `Code` and `Name` through it. The edit
is real and the audit trail is silent: the row changes and nothing records who changed it
or when. This entity declares `Updatable`, so an edit is attributable. That is D16's
posture applied to auditing — match the reference's semantics, fix the gaps that made the
ORM worth adopting — and the reference is wrong here rather than merely different
(technical-spec §2).

It is worth reading against the opposite call one table over. [`super::resource_key`]
declines `Updatable` **and** declines the `PUT`, because its editable column is an
identifier other people's code references. Both entities are internally consistent; the
reference is the one that is not.

## `lookup_type` is never in an update — the rule that lives only here

**`lookup_type` must never appear in an active model handed to
[`Repository::update`](crate::infrastructure::persistence::Repository::update).** It is set once, by the create
path, and no endpoint accepts a new category for an existing row (technical-spec §6, §16
decision 4). The update path builds a sparse active model —
`lookup::ActiveModel { lookup_id: Set(id), code: Set(..), name: Set(..),
..Default::default() }`, the shape `src/services/general/auth.rs` already uses — and the omission
of `lookup_type` from that literal is the whole enforcement.

What breaks if it is violated, plainly: `lookup_type` is a **cache-key segment**. The
category read caches under `lookup:v1:{type}` (technical-spec §5, §7), so moving a row
between categories makes two cached arrays wrong at once — the old category still lists an
entry it no longer has, and the new one still omits an entry it now has — and an
invalidation written for one key forgets the other. Nothing fails; both categories serve
stale content until their TTLs expire, which is exactly the bug this slice exists to
abolish, reintroduced by a single extra field in a struct literal.

Nothing outside this paragraph enforces it. The database cannot: the column has to be
writable for the insert, Postgres has no "immutable after insert" constraint short of a
trigger, and the migration declined one so half the rule would not end up in PL/pgSQL where
no Rust reader would find it. The type system cannot either: a per-column immutability
marker does not exist, and `Repository::update` takes whatever the caller marked `Set`.
So the rule is a module doc and a review item, following [`super::resource_key`]'s
precedent, which states the same rule about `key` for the same reason — an identifier other
code addresses by is not a field, and editing one is a retire plus a create.

`code` is different and is genuinely editable, which is why reference data is addressed on
the wire by `lookup_id` rather than by `(type, code)`: the address must not change under
the client (§16 decision 5).

## No `sortable:` clause

The [`super::language`] and [`super::resource_key`] precedent, for the same reason. No
endpoint in this slice accepts a client-supplied sort key — the category read takes no
query parameters at all, and the one paged administrator list orders by a fixed column
(technical-spec §5) — so the allowlist has nothing to admit, and
[`RepositoryEntity::sort_column`](crate::infrastructure::persistence::RepositoryEntity::sort_column) falls through
to its fail-closed default, which rejects **every** key rather than passing an unknown one
through. CLAUDE rule 8 and security §6 are satisfied vacuously: no client string reaches
`ORDER BY`, because no client string reaches this entity.

The category read's order — `(name, lookup_id)`, ascending, chosen by the server — goes
through [`QueryOptions::order_asc`](crate::infrastructure::persistence::QueryOptions::order_asc), which takes a
typed `Column` and no string at all. The secondary key is not decoration: without it two
rows sharing a name have an unspecified order, and the response snapshot would be flaky
rather than protective (technical-spec §5).

**The absence is deliberate, not a gap to fill in helpfully.** The condition for adding
the clause is a client that sorts — a route that accepts a sort key — at which point the
clause is added with the wire (camelCase) spellings and `code`, `name` and `createdOn` are
the plausible entries. Adding it before then widens an injection surface for a caller that
does not exist. The reference is instructive here: `LookupsController.Get` takes
`sortingColumn` and `isAsc` straight off the query string into
`System.Linq.Dynamic.Core`, which is the surface D14 and the allowlist were adopted to
close.

## Shape decisions carried over

- **Timestamps are [`DateTimeUtc`], not `DateTimeWithTimeZone`.** Both map to the
  migration's `TIMESTAMPTZ`, but code-style §10 fixes the Rust representation to
  `DateTime<Utc>`, which is also what the repository stamps (`Value::from(Utc::now())`)
  and what every fixture uses, so audit stamping works with no change to
  `Repository::add` / `update` / `delete`.

- **No `Serialize` / `Deserialize`.** The wire type is a separate DTO carrying `id`,
  `code` and `name` and nothing else (technical-spec §12): `lookup_type` is already the
  path segment the client asked with, and the audit and soft-delete columns are nobody's
  business outside this crate. An entity that could serialize itself is the shortest path
  to leaking all of them (code-style §12). `Debug` / `Clone` / `PartialEq` match the
  sibling entities and are what the round-trip test compares with.

All three declared column pairs are handed to the repository through a single
[`impl_repository_entity!`](crate::impl_repository_entity) invocation, which emits both the total
[`RepositoryEntity`](crate::infrastructure::persistence::RepositoryEntity) hooks the repository reads and the marker
traits a service bounds on, so the two can never drift (`src/infrastructure/persistence/repositories/traits.rs`).

## `pub struct Model`

Field order and types are exactly `m20260727_000008_create_lookups` §1. `updated_on`,
`updated_by`, and `deleted_on` are nullable because they are unset until, respectively,
the first update or a soft delete.

### `pub lookup_id: i64,`

Unlike every sibling entity's primary key, this one **does** cross the wire: reference
data is addressed by id, because `code` is editable and an address that changes under
the client is not an address (technical-spec §16 decision 5). It is also the secondary
sort key of the category read, which is what gives two rows sharing a `name` a defined
order.

### `pub lookup_type: String,`

Stored **lower case, guaranteed by the database** — `ck_lookups_type_lowercase` checks
`lookup_type = lower(lookup_type)` — so a read compares `Column::LookupType.eq(..)`
against an equally canonical needle with no `lower()` on either side, which is what
lets the plain `ux_lookups_type_code` index answer it. The `LookupType` newtype
lower-cases at the boundary and is the primary defence; the check is the backstop for
a write that did not come through the application.

**Set at create and never edited** — it is a cache-key segment, and the module docs
say what an edit would break and why nothing but those docs stops one.

### `pub code: String,`

Uniqueness holds over `(lookup_type, code)` and never over `code` alone — two
categories may both have a `us` — and `ux_lookups_type_code` is **partial**
(`WHERE is_deleted = false`), so a retired entry releases its code.

### `pub name: String,`

**Literal text in one language**, not a reference into the string catalogue this same
slice makes editable. Technical-spec risk 6 states the cost — a deployment serving two
languages gets its country list in one of them — and names the trigger for revisiting
it. It is also the primary sort key of the category read.

## `pub enum Relation {}`

This table is unattached in both directions: it carries no foreign key and nothing points
at it. The category is an administrator-supplied validated string rather than a row in a
`lookup_types` table (technical-spec §16 decision 1), and the display name is literal text
rather than a `resource_key_id`, so neither of the two references a reader might expect
exists. [`super::resource_value`] is the entity that declares real `Relation` variants;
typed eager loading remains out of scope (`src/infrastructure/persistence/repositories/query.rs`).

## `crate::impl_repository_entity!`

One invocation declares the soft-delete pair and both audit pairs — and deliberately no
`sortable:` clause. The clauses are in the macro's fixed order (`soft_delete`, `created`,
`updated`, `sortable`), each comma-terminated.

The absent `sortable:` clause leaves `RepositoryEntity::sort_column` at its fail-closed
default, which rejects every key — including one naming a column this entity has. That is
the intended state, not an omission: no route in this slice accepts a sort key, and the
category read's `(name, lookup_id)` ordering goes through `QueryOptions::order_asc` with
typed columns and no string at all. The clause gets added the day a route accepts a sort
key, and not before (module docs, technical-spec §2, §5).

What the declared `updated:` clause does *not* do, stated because the consequence is
silent: it stamps `updated_on` / `updated_by` on whatever active model reaches
`Repository::update`, and it has no opinion about which other columns that model marks as
set. `lookup_type` in an update is therefore a well-audited record of a change that
strands two cache entries — see the module docs.
