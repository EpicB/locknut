# `src/core/entities/resource_value.rs`

The sixth entity, the last of the i18n set, and **the first in this codebase that
references anything**: a row joins a [`super::language`] row to a [`super::resource_key`]
row and carries the text the SPA renders. Its columns mirror
`m20260727_000007_create_resource_values` exactly, in the same order, so the entity
mapping and the schema stay a one-file diff apart.

It carries the full marker set — [`SoftDeletable`](crate::infrastructure::persistence::SoftDeletable),
[`Creatable`](crate::infrastructure::persistence::Creatable), [`Updatable`](crate::infrastructure::persistence::Updatable) — with no sort
allowlist, the same shape [`super::language`] declares and argues at length. Two things
are new here and neither is argued anywhere else: why `Updatable` is declared when the
sibling next door declines it, and what the two `Relation` variants below do and do not
authorise.

## [`Updatable`](crate::infrastructure::persistence::Updatable), where [`super::resource_key`] declines it

Same slice, same author, opposite answer, so the reason has to be legible from either
file. **A translated string is editable in place because nothing outside the row
references it.** Correcting a typo in "Save" changes what is displayed and nothing else;
correcting a "typo" in a *key* changes what is *addressed*, which is why a key rename is a
delete plus a create and why that entity has no `updated_*` columns to declare. Its module
doc carries the full argument; it is not repeated here.

So "who last changed this string, and when" is a real question with a real answer, and
declaring the marker is what makes [`Repository::update`](crate::infrastructure::persistence::Repository::update)
answer it. That is not automatic: for a non-`Updatable` entity `update` emits only the
columns an `ActiveModel` marks as set and stamps nothing at all
([`super::refresh_token`] relies on exactly that), so the marker is the difference
between an audited edit and a silent one.

`updated_on` and `updated_by` are [`Option`] and `created_on` / `created_by` are not,
which is the migration's nullability restated in the type: **a row that has never been
updated has neither.** Nothing in this codebase writes either pair by hand — `add` and
`update` stamp them from the session (CLAUDE rule 6, code-style §7 \[HARD\]) — so the
`None` is the repository's statement that no update has happened yet, not a caller's
omission. The reference agrees on the marker set here (`ResourceValue : ICreationInfo,
ISoftDeletion, IUpdationInfo`), so this is a case of matching it rather than diverging.

## Two [`Relation`] variants, and why no read traverses them

Both foreign keys are declared, `belongs_to`, with `on_delete = "Restrict"` mirroring the
migration's `ON DELETE RESTRICT`. That is **schema truth written in Rust**, so the
mapping is checked by the compiler against both sibling entities' `Column` enums and a
reader of this file can see what the row points at.

It is not a read path, and the distinction matters more than usual because declaring
these variants is what first makes a join *expressible*:
[`QueryOptions::join`](crate::infrastructure::persistence::QueryOptions::join) takes a `RelationDef`, and until
this entity existed nothing in the codebase could produce one. The catalogue read
(technical-spec §4) still issues **three separate reads and joins them in memory**, and
the reason is a property of the repository rather than a preference:
`Repository::filtered_select` applies D16's `is_deleted = false` predicate to `E` and
**not** to the tables `E` is joined to. A single joined statement would therefore serve
strings whose *key* row is soft-deleted — the related-table soft delete is invisible
through the join — and closing that would take a hand-written `is_deleted` condition on
the joined table, which CLAUDE rule 5 and code-style §7 \[HARD\] forbid. The three-read
shape gets the invariant from the mechanism that already enforces it, at the cost of two
round trips on a response that is cached (§14 decision 2). Technical-spec §15 lists
collapsing those reads into one join as a fragile-invariant risk, and the repository-tier
test for it is what makes the optimisation fail the suite rather than the review.

`src/infrastructure/persistence/repositories/query.rs` defers typed eager loading "until the first entity with a relation".
**This is that entity, and the answer is still no** (§14 decision 2): no [`Related`] impl
is written, so `find_also_related` and friends cannot be reached from here, and widening
the generic query builder — the layer D14 and D16 exist to protect — should ride on a
slice that needs it for a better reason than saving a round trip.

The reference's navigation properties (`public Language Language`,
`public ResourceKey ResourceKey` on `ResourceValue`) are the shape being declined, and its
own code shows why. It registers no EF global query filter anywhere, so a traversal
returns soft-deleted related rows, and `ResourceValueService.cs` therefore writes
`item.ResourcesValues.Any(rv => !rv.IsDeleted && …)` by hand inside the traversal — the
exact repetition D16 exists to abolish, one omission away from serving retired text. A
navigation property makes that traversal the default thing to reach for; a bare
`Relation` variant with no [`Related`] impl does not.

`on_update` is deliberately unstated on both variants, because the migration leaves it
unstated too: Postgres's default is `NO ACTION`, and both referents are identity primary
keys nobody updates. Declaring an action the schema does not have would make this file
disagree with `\d resource_values`.

## No `sortable:` clause

The same reasoning as both siblings (technical-spec §2), argued in full in
[`super::resource_key`]'s module doc: no i18n endpoint accepts a client sort key, so
[`RepositoryEntity::sort_column`](crate::infrastructure::persistence::RepositoryEntity::sort_column) stays at its
fail-closed default and rejects every string, and CLAUDE rule 8 and security §6 are
satisfied vacuously. This table's read is the one that needs it least — §4 filters by
`language_id` and asks for **no order at all**, because the result is folded into a
`BTreeMap` whose own ordering is what makes two responses byte-identical (§9). The order
the database returns these rows in is not observable in the response.

## The one uniqueness rule in the slice that is over a *pair*

`ux_resource_values_language_key` covers `(language_id, resource_key_id)`, where both
siblings' uniques cover a single column. Neither column here is unique alone and neither
should be — a language has many values, a key has many translations — so **the pair is
the identity of a translation** even though the primary key is the surrogate below.

It is **partial** (`WHERE is_deleted = false`), so a soft-deleted value releases its
`(language_id, resource_key_id)` slot and that language can hold a value for that key
again. This is the table where the standing rule earns its keep: retire-and-reinsert is
the obvious shape for the future writer correcting a translation, and under a plain
unique index the *first* soft delete would burn the pair permanently — soft delete would
not be soft. The reference's index is not partial and has exactly that trap, which is a
D16-sense inconsistency to fix rather than mirror; the migration's module doc has the
citation. The entity cannot express an index, so the rule is recorded here because this
file is where a service author reads about the table.

## Shape decisions carried over

- **Timestamps are [`DateTimeUtc`], not `DateTimeWithTimeZone`.** Both map to the
  migration's `TIMESTAMPTZ`, but code-style §10 fixes the Rust representation to
  `DateTime<Utc>`, which is also what the repository stamps (`Value::from(Utc::now())`)
  and what every fixture uses, so audit stamping works with no change to
  `Repository::add`/`update`/`delete`.

- **No `Serialize` / `Deserialize`.** This is the one entity in the slice holding text
  that reaches the wire, and it reaches it as a map **value** the service places into a
  `BTreeMap` keyed by the sibling's `key` (technical-spec §9) — never as a serialized
  row. `resource_value_id`, both audit pairs, and the soft-delete pair must not cross the
  wire at all, and the surest way to guarantee that of a row that *does* carry
  wire-bound text is for the `Model` to be unserializable (code-style §12). `Debug` /
  `Clone` / `PartialEq` match the sibling entities and are what the round-trip test
  compares with.

All three declared column pairs reach the repository through a single
[`impl_repository_entity!`](crate::impl_repository_entity) invocation, which emits both the total
[`RepositoryEntity`](crate::infrastructure::persistence::RepositoryEntity) hooks the repository reads and the
marker traits a service bounds on, so the two can never drift (`src/infrastructure/persistence/repositories/traits.rs`,
technical-spec §2).

## `pub struct Model`

Field order and types are exactly `m20260727_000007_create_resource_values` §1.
`updated_on`, `updated_by`, and `deleted_on` are nullable because they are unset until,
respectively, the first edit or a soft delete.

### `pub language_id: i64,`

Also the **leading column of `ux_resource_values_language_key`**, whose predicate is
the read's predicate, so technical-spec §4's "every live value for this language"
filter is served by the uniqueness index and needs none of its own. The service holds
this id already — it resolved the language by `code` in the read before — so nothing
traverses [`Relation::Language`] to obtain it.

### `pub resource_key_id: i64,`

The column technical-spec §4's in-memory join matches on. It carries no index of its
own, deliberately — nothing reads by it and no hard delete exists to need one (the
migration's module doc names the trigger for adding one).

### `pub value: String,`

`NOT NULL`, which is a divergence from the reference's nullable column: **a missing
translation is a missing row**, so absence has exactly one representation and §4's
in-memory join is what expresses it. Reaches the wire as a map value, never as part
of a serialized row (module docs).

## `pub enum Relation`

`on_delete = "Restrict"` mirrors the migration on both, and `on_update` is unstated
because the migration leaves it unstated (module docs). The variants are the schema
written in Rust, not a read path: technical-spec §4's catalogue read issues three
separate reads and joins them in memory, because `Repository::filtered_select` applies
D16's soft-delete predicate to `E` alone and a related table's soft delete would be
invisible through a join. No [`Related`] impl is written, so typed eager loading stays out
of reach as well as out of scope (`src/infrastructure/persistence/repositories/query.rs`, technical-spec §14 decision 2).

## `crate::impl_repository_entity!`

One invocation declares the soft-delete pair and both audit pairs — and deliberately no
`sortable:` clause. The clauses are in the macro's fixed order (`soft_delete`, `created`,
`updated`, `sortable`), each comma-terminated.

`updated:` is present here and absent from `resource_key`, which is the whole contrast
between the two files: a translated string is edited in place, an identifier other
people's code depends on is not (module docs, technical-spec §1). Declaring it is what
makes `Repository::update` stamp `updated_on` / `updated_by`; without it the update path
would emit the changed column and record nothing about who changed it.

The absent `sortable:` clause leaves `RepositoryEntity::sort_column` at its fail-closed
default, which rejects every key — including one naming a column this entity has. That is
the intended state: no i18n endpoint accepts a sort key (technical-spec §9), and the
per-language read asks for no order at all, because the response serializes from a
`BTreeMap` (module docs, technical-spec §2).
