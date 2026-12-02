# `src/infrastructure/persistence/repositories/query.rs`

`BaseRepository`'s reads take up to nine positional options — `predicate`, `orderBy`,
`orderByString`, `isAsc`, `include`, `skip`, `take`, `disableTracking`,
`includeSoftDeletion`. Rust has no optional parameters and fourteen positional
`Option`s would be unreadable, so they collapse into [`QueryOptions`], a move-based
builder (D14). Call sites read
`repo.get_list(Q::new().filter(cond).order_desc(Col::CreatedOn).take(20)).await?`.

Two invariants of this file are load-bearing and stated where they are enforced:

- A client sort key never reaches SQL as a string. [`QueryOptions::order_by_key`]
  resolves it through the entity's allowlist and rejects anything else (security §6,
  D14).
- The soft-delete filter is on by default and [`QueryOptions::include_deleted`] is
  the only way off (D16). That method is named exactly that, once, so it is greppable
  in review.

## `pub const MAX_PAGE_SIZE: u64 = 200;`

[`QueryOptions::take`] and [`QueryOptions::page`] clamp to this rather than erroring
(security §5, technical-spec decision 4): an oversized page size is bounded by DTO
validation first, and this is the second line of defence that catches an endpoint
which forgot. Clamping a paging parameter is friendlier than a 400 the client cannot
act on and cannot cause a denial of service the way an unbounded page can.

## `pub enum SortDirection`

A neutral spelling for the two SQL directions, so a caller resolving a client sort
key does not have to name a SeaORM type.

## `pub struct QueryOptions<E: RepositoryEntity>`

Built by chaining the methods below from [`QueryOptions::new`] (or its alias
[`Q::new`]) and handed to a `Repository<E>` read. Every field is private: the filter
starts as an empty `AND` that matches everything and each [`filter`](Self::filter)
ANDs a condition in, ordering is applied in the order the calls were made, and the
soft-delete flag defaults to *off* (rows excluded).

## `impl<E: RepositoryEntity> QueryOptions<E>`

### `pub fn filter(mut self, condition: impl IntoCondition) -> Self`

Repeated calls accumulate: `filter(a).filter(b)` matches rows satisfying both.
Never write an `is_deleted` condition here — the repository applies that itself,
and duplicating it is a review finding (code-style §7, D16).

### `pub fn order_by_key(mut self, key: &str, direction: SortDirection) -> Result<Self, AppError>`

`key` is the wire (camelCase) spelling and is resolved through the entity's
allowlist ([`RepositoryEntity::sort_column`]); the string never reaches SQL. An
entity that declares no allowlist rejects every key, so this fails closed
(security §6, D14).

### `pub fn skip(mut self, rows: u64) -> Self`

Unlike [`take`](Self::take) this is not clamped: skipping is not a page size and
bounds nothing a client can abuse.

### `pub fn take(mut self, rows: u64) -> Self`

`take(10_000)` yields [`MAX_PAGE_SIZE`], not an error (security §5): a page size
is clamped, never rejected. The clamp logs at `debug` when it fires.

### `pub fn page(mut self, index: u64, size: u64) -> Self`

`size` is clamped to [`MAX_PAGE_SIZE`] before the offset is computed, so the
offset a large `index` produces stays consistent with the clamped limit. The
clamp logs at `debug` when it fires. The offset saturates rather than overflowing
on an absurd `index`.

### `pub fn join(mut self, relation: RelationDef) -> Self`

Typed eager loading — changing the result shape to include the related model — is
out of scope until the first entity with a relation (technical-spec §5); this
covers only the case the builder can serve.

### `pub fn include_deleted(mut self) -> Self`

This is the **only** way to see soft-deleted rows through a read, and it is named
exactly this so a reviewer can grep for it. Absent this call every read excludes
them (technical-spec §5, D16).

## `impl<E: RepositoryEntity> From<Condition> for QueryOptions<E>`

### `fn from(condition: Condition) -> Self`

This is what lets a repository read accept `impl Into<QueryOptions<E>>` and still
be called with a bare condition — `any(cond.into())` reads as well as
`any(Q::new().filter(cond))` (technical-spec §7, decision 3). The soft-delete
predicate is *not* folded in here: it stays the repository's to add, so this
conversion cannot be the place D16 is quietly dropped.

## `impl<E: RepositoryEntity> QueryOptions<E>`

Read access to the accumulated state, for `Repository<E>` (src/infrastructure/persistence/repositories/repository.rs) to
translate into a SeaORM query. Every accessor below is consumed by that repository's
select helpers and audit/paging paths.

## `pub struct DataTable<T>`

`get_data_table` computes `total_count` over the filtered, **unpaginated** query and
then fetches `data` for the requested page, so `total_count` reports matches rather
than rows returned.

Deliberately **not** `Serialize`: `persistence/` types carry no wire concerns. The reference
returns this straight to the client, which would either put a `#[serde]` attribute in
the persistence layer or ship a snake_case `total_count` to a camelCase client. The
camelCase DTO wrapper that decision deferred (technical-spec §5, decision 10) landed
with the first paged endpoint as [`dtos::Page<T>`](crate::core::dtos::Page), which converts
from this type by value and renames the one field the wire spells differently. A
reviewer should read the absence of `Serialize` here as intentional.

## `mod tests;`

### `mod widget`

Two fixture entities, defined here so the builder can be instantiated over a real
`RepositoryEntity`. `widget` declares a one-key sort allowlist through the same
`impl_repository_entity!` macro production code uses; `plain` declares none, so it
exercises the fail-closed default (technical-spec §12, decision 5). Both back the
`#[test]` cases (box 4) and the `proptest` cases (box 5).

### `fn an_unknown_sort_key_is_rejected_with_the_key_it_was_given()`

--- order_by_key: the allowlist ---------------------------------------------

### `fn an_entity_with_no_allowlist_rejects_even_a_column_it_actually_has()`

> `let result = Q::<plain::Entity>::new().order_by_key("name", SortDirection::Ascending);`

`plain` has a `name` column, but declares no `sortable` clause, so every key
must fail closed — the default that keeps the ORDER BY injection surface shut
(technical-spec §12, decision 5).

### `fn take_clamps_a_page_size_above_the_maximum()`

--- take / page: clamping ---------------------------------------------------

### `fn a_new_query_has_the_soft_delete_filter_on()`

--- include_deleted: the soft-delete flag -----------------------------------

### `fn no_ordinary_builder_method_turns_the_soft_delete_filter_off()`

> `let query = Q::<widget::Entity>::new()`

Representative check that the flag is not a side effect of an unrelated method.
The exhaustive statement — no *sequence* of ordinary calls flips it — is the
property test below; this pins the common combination directly.

### `fn default_is_the_same_empty_query_as_new()`

--- Default and From<Condition> ---------------------------------------------

### `fn from_condition_seeds_the_filter_and_keeps_the_soft_delete_filter_on()`

> `assert!(!query.includes_deleted());`

The load-bearing property (query.rs doc): the conversion folds in the caller's
condition but does *not* drop the D16 soft-delete filter, and adds no ordering
or paging of its own.

### `enum Op`

--- property tests (box 5) --------------------------------------------------

`join` is omitted deliberately: it needs a `RelationDef`, and the fixtures have no
relation to produce one honestly (technical-spec §5). `order_by_key` stands in for
the resolved-key path; it is applied with the allowlisted `"name"`, so it never
errors here.
