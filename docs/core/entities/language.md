# `src/core/entities/language.rs`

The fourth entity and the first that is **not** an account or a credential: a row is a
locale the SPA may ask for by `code`. Its columns mirror
`m20260727_000005_create_languages` exactly, in the same order, so the entity mapping
and the schema stay a one-file diff apart.

It is the second entity to carry the **full marker set** —
[`SoftDeletable`](crate::infrastructure::persistence::SoftDeletable), [`Creatable`](crate::infrastructure::persistence::Creatable), and
[`Updatable`](crate::infrastructure::persistence::Updatable) — after [`super::user`], and the first to carry it
with **no sort allowlist at all**. Each of those four choices is technical-spec §2, and
each is recorded here because each is the kind of thing a later reader either "fixes" or
copies without knowing why:

- **[`SoftDeletable`](crate::infrastructure::persistence::SoftDeletable).** Retiring a locale must not orphan
  the `resource_values` rows that point at it. Both foreign keys on that table are
  `ON DELETE RESTRICT` (technical-spec §1), so a hard delete of a language with any
  translation is refused by the database — correctly, and loudly, but that means the
  only usable retirement is a soft one. Declaring the marker is also what buys the
  read behaviour for free: D16's unconditional filter makes a retired language vanish
  from `GET /api/languages` **and** from the `code` lookup behind
  `GET /api/resources/{lang}` with no condition written anywhere, so "unknown code" and
  "retired code" are the same 404 because they are the same query result
  (technical-spec §4, §10). Deleted rows are reachable only through the greppable
  `.include_deleted()`, which no read in this slice calls.

- **[`Creatable`](crate::infrastructure::persistence::Creatable) and [`Updatable`](crate::infrastructure::persistence::Updatable).** This
  is reference data with an administrative writer — the reference-data CRUD slice owns
  it, and nothing in this slice writes to the table at all. The migration nonetheless
  carries both audit pairs, and declaring both markers is what makes
  [`Repository::add`](crate::infrastructure::persistence::Repository::add) and
  [`Repository::update`](crate::infrastructure::persistence::Repository::update) stamp them. That is the whole
  point of declaring them *now*, before the writer exists: CLAUDE rule 6 ("no hand-set
  audit columns") is mechanical rather than aspirational, because by the time a service
  could set `created_by` by hand the repository is already setting it. Unlike
  [`super::refresh_token`] and [`super::password_reset_code`], which decline
  `Updatable` because their one mutation *is* their audit, a language row has editable
  fields — `name`, `is_rtl`, `is_default` — so "who last changed this, and when" is a
  real question with a real answer.

- **No `sortable:` clause.** Neither i18n endpoint accepts a client sort key — no
  `sortingColumn`, no `isAsc`, no query parameters at all (technical-spec §9) — so the
  allowlist has nothing to admit, and
  [`RepositoryEntity::sort_column`](crate::infrastructure::persistence::RepositoryEntity::sort_column) falls
  through to its fail-closed default, which rejects **every** key rather than passing
  an unknown one through. CLAUDE rule 8 and security §6 are satisfied vacuously here:
  no client string reaches `ORDER BY`, because no client string reaches this entity.
  The list read's order is chosen by the server and goes through
  [`QueryOptions::order_asc`](crate::infrastructure::persistence::QueryOptions::order_asc), which takes a typed
  `Column` and no string at all (technical-spec §4). This is the
  [`super::refresh_token`] precedent, not the [`super::password_reset_code`] one: an
  entity with no sorting client gets no allowlist. **The condition for adding the
  clause is a client that sorts** — a route that accepts a sort key, which today would
  be the reference-data CRUD slice's admin list if it takes one. Then the clause is
  added deliberately, with the wire (camelCase) spellings, and `code` / `name` are the
  plausible entries; until then its absence is the safe answer rather than a gap.

Two shape decisions carry over from the sibling entities, for the same reasons:

- **Timestamps are [`DateTimeUtc`], not `DateTimeWithTimeZone`.** Both map to the
  migration's `TIMESTAMPTZ`, but code-style §10 fixes the Rust representation to
  `DateTime<Utc>`, which is also what the repository stamps (`Value::from(Utc::now())`)
  and what every fixture uses. Choosing `DateTime<Utc>` here keeps audit stamping
  working with no change to `Repository::add`/`update`/`delete` —
  `DateTimeWithTimeZone` would have forced one (see [`super::user`]'s note).

- **No `Serialize` / `Deserialize`.** The wire type is a separate DTO with four fields
  and no `language_id` (technical-spec §9): the client addresses a language by `code`,
  so the surrogate key never crosses the wire, and neither do the audit or soft-delete
  columns. An entity that could serialize itself is the shortest path to leaking all
  three, so the `Model` is deliberately unserializable (code-style §12). `Debug` /
  `Clone` / `PartialEq` match the sibling entities and are what the round-trip test
  compares with.

All three declared column pairs are handed to the repository through a single
[`impl_repository_entity!`](crate::impl_repository_entity) invocation, which emits both the total
[`RepositoryEntity`](crate::infrastructure::persistence::RepositoryEntity) hooks the repository reads and the
marker traits a service bounds on, so the two can never drift (`src/infrastructure/persistence/repositories/traits.rs`,
technical-spec §2).

## `pub struct Model`

Field order and types are exactly `m20260727_000005_create_languages` §1.
`updated_on`, `updated_by`, and `deleted_on` are nullable because they are unset until,
respectively, the first update or a soft delete.

### `pub code: String,`

Stored **lower case, guaranteed by the database** —
`ck_languages_code_lowercase` checks `code = lower(code)` — so the
case-insensitive lookup in technical-spec §4 lowercases the *input* and never wraps
the column in `lower()`. That matters for more than tidiness: an expression index
answers only its expression, so `Column::Code.eq(...)` uses the plain
`ux_languages_code` index precisely because the comparison has no function on
either side. `m20260726_000003_canonical_lowercase_email` is the migration that
had to learn this on `users.email`.

`ux_languages_code` is **partial** (`WHERE is_deleted = false`), so uniqueness
holds among live rows only and a retired code becomes reusable. It is both the
rule and the access path for the catalogue lookup.

## `pub enum Relation {}`

`resource_values` owns the foreign key onto this table (`fk_resource_values_language_id`),
and the read in technical-spec §4 needs no traversal from here: it resolves the language
first and then filters `resource_values` by the `language_id` it already holds, three
separate reads joined in memory. `resource_value` — a later box in this slice — is the
entity that declares real `Relation` variants; typed eager loading remains out of scope
(`src/infrastructure/persistence/repositories/query.rs`, technical-spec §14 decision 2).

## `crate::impl_repository_entity!`

One invocation declares the soft-delete pair and both audit pairs — and deliberately no
`sortable:` clause. The clauses are in the macro's fixed order (`soft_delete`, `created`,
`updated`, `sortable`), each comma-terminated.

The absent `sortable` clause leaves `RepositoryEntity::sort_column` at its fail-closed
default, which rejects every key — including one naming a column this entity has. That
is the intended state, not an omission: neither i18n endpoint accepts a sort key
(technical-spec §9), so there is no client string to allowlist, and the list read's
`code ASC` goes through `QueryOptions::order_asc` with a typed column. The clause gets
added the day a route accepts a sort key, and not before (module docs, technical-spec §2).
