# `src/core/dtos/page.rs`

One type lives here, and it is the only one in `src/core/dtos/` that belongs to no single endpoint.
`GET /api/admin/resource-keys` is the first paged read the API has (§14), but the wrapper is
generic and lives in its own module because the shape is a **precedent** rather than a property
of that endpoint: every later paged endpoint inherits it. A `Page` defined inside
[`resource`](super::resource) would have to move the first time a second list is paged, and
moving a public type is a change every caller sees.

### Why a wrapper exists at all

`Repository::get_data_table` returns [`DataTable<T>`](crate::infrastructure::persistence::DataTable), which is
deliberately **not** `Serialize`: `persistence/` types carry no wire concerns (persistence-foundation
technical-spec §5, decision 10). Returning one straight to the client — which is what the
reference's controllers do with their `DataTable` — would take either a `#[serde]` attribute in
the persistence layer or a snake_case `total_count` on a camelCase wire (CLAUDE rule 12
\[HARD\]). That decision's note names "the first paged endpoint" as the moment this type lands.
This is that moment; the note is discharged and `DataTable` keeps its absent derive.

So the division is: [`DataTable`] is the *read's* result, [`Page`] is the
*response*, and the conversion between them is the `From` impl below — code-style §12's
direction of travel, with `persistence/` left ignorant of the wire exactly as an entity is.

### The two fields, and the four that are deliberately not here

`{ data, totalCount }`, mirroring [`DataTable`] exactly and **echoing
nothing back**. The shape was taken to a human and answered on 2026-07-27 (Amendment 1 part A)
precisely because it is a precedent, so the reasoning is recorded here rather than in the commit
that will be hard to find later:

- **`pageIndex` and `pageSize` are what the client just sent.** Returning them tells it what it
  said.
- **`pageCount` and `hasNext` are both derivable** from `totalCount` and the page size the
  client chose. Putting them on the wire puts the rounding rule in two codebases, where they can
  disagree — and the one that is wrong will be the one nobody tests, because both look right in
  isolation.
- **Adding a field later is additive; removing one is not.** The narrow shape is the reversible
  choice, and the wide one cannot be walked back without breaking a client.

*Rejected:* `{ data, totalCount, pageIndex, pageSize, pageCount, hasNext }` — what most APIs
ship, and convenient for a client that has lost track of its own request. Four of its six fields
are either a mirror of the request or a computation over the other two, and the computation is
the part that rots. A test below pins the key set as exactly two, so a convenience field cannot
arrive without this decision being re-opened on purpose.

Note what `totalCount` is, because the name admits a second reading: it is the number of rows
**matching the filter**, not the number returned in `data`. `get_data_table` counts over the
unpaginated query, which is what a pager needs and what makes the page and the count independent
— asserted below, because a wrapper that quietly reported `data.len()` would look right on every
single-page result.

### `Serialize` only

No `Deserialize`. The two response DTOs that have one —
[`LanguageSummary`](super::localization::LanguageSummary) and
[`LookupSummary`](super::lookup::LookupSummary) — derive it for one stated reason, the cache
round trip, and the paged administrator read is deliberately **not** cached (§5): its whole
purpose is to show the current state to somebody about to change it, and a cached editing screen
is a cache read stale by exactly the person who cannot tolerate it. Nothing parses a page, so
nothing here derives the half that would let it.

## `pub struct Page<T>`

Serialized to camelCase, which is what puts `totalCount` on the wire (CLAUDE rule 12,
code-style §12 \[HARD\]); it is the one field name here the attribute actually changes, and
the reason this type exists instead of `DataTable` being serialized in place
(reference-data-crud technical-spec §12, Amendment 1 part A).

The derives are `DataTable`'s — `Clone`, `Debug`, `PartialEq` — plus the one this type exists
to add. Each is bounded on `T` by the derive, so a page of a type that is not `Clone` is
still a page. `PartialEq` is for the tests that compare a built page against an expected one;
nothing on a request path compares two pages.

### `pub data: Vec<T>,`

`Vec` serializes as an array whatever its length, and a client that has to tell an absent
array from an empty one has been handed a second case to get wrong. A test below pins
that byte for byte.

### `pub total_count: u64,`

Counted over the unpaginated query by `Repository::get_data_table`, and the only page
metadata that crosses the wire (module doc). `u64` because that is what the count is read
as; it never reaches a subtraction here, so there is nothing to underflow.

## `impl<T> From<DataTable<T>> for Page<T>`

### `fn from(table: DataTable<T>) -> Self`

By value, so `data` moves rather than clones — the caller has just read it and has no
further use for it. The conversion is a rename and nothing else: no page arithmetic happens
here, because none of it is on the wire (module doc). It lives in `dtos/` rather than in
`persistence/` so the persistence layer stays ignorant of the wire (code-style §12), which is the
same reason [`DataTable`] has no `Serialize` to make this unnecessary.

## `mod tests;`

### `fn a_populated_page_serializes_to_exactly_data_then_total_count()`

> `let json = serde_json::to_string(&second_page()).expect("the page serializes");`

The whole body as a literal, so both the key spellings and their order are pinned:
`totalCount`, not `total_count` (CLAUDE rule 12 [HARD]), and field order is declaration
order. §19 snapshots this shape, and this is the local pin so the failure lands in the
module that owns the decision.

### `fn an_empty_page_is_an_empty_array_and_a_zero_count_rather_than_null()`

> `let json = serde_json::to_string(&Page::<Row> {`

The empty case, byte for byte. `data` is `[]` and not `null`, and `totalCount` is present
rather than omitted: a client that has to tell an absent array from an empty one, or a
missing count from a zero, has been handed two cases to get wrong for no benefit.

### `fn a_page_echoes_back_nothing_the_client_sent()`

> `let value = serde_json::to_value(second_page()).expect("the page serializes");`

Amendment 1 part A as an assertion: the answered shape is `{ data, totalCount }` and the
four rejected fields are `pageIndex`, `pageSize`, `pageCount` and `hasNext`. Adding one
fails here, which is the point — the narrow shape is additive to widen and impossible to
narrow again, so widening it should cost a deliberate edit to this test.

> `let keys: Vec<&str> = object.keys().map(String::as_str).collect();`

`serde_json::Map` is key-ordered here (no `preserve_order` feature), so this list is
alphabetical; declaration order is what the literal-body test above pins.

### `fn the_total_count_is_the_match_count_and_not_the_page_length()`

> `let page = second_page();`

The property `get_data_table` computes and this type only carries: the count is over the
filtered, unpaginated query. Asserted because a wrapper that recomputed it from `data`
would be indistinguishable from this one on every result that fits in a single page.

### `fn the_conversion_from_a_data_table_carries_both_fields_and_adds_none()`

> `let table = DataTable {`

The whole of what the wrapper does: two fields renamed on the way out, no arithmetic. If
a page field is ever added, this conversion has to answer where the value comes from —
which is the friction the narrow shape is meant to have.

### `fn an_empty_data_table_converts_to_the_empty_page_body()`

> `let empty: Page<Row> = DataTable {`

The two halves of the empty case meeting: `get_data_table` over a filter that matches
nothing, through the conversion, to `{"data":[],"totalCount":0}`. A page past the end of
the results is this same body with a non-zero count, which is a 200 and not a 404.

### `fn the_page_schema_is_named_for_its_one_instantiation()`

`utoipa` 5.5 has no `aliases` attribute — 4.x's was removed, and the replacement is the
separate `utoipa-config` crate this tree does not depend on. A generic is instead named
where an instantiation is **registered**: the composed name is the generic's own name, an
underscore, and the argument's schema name. `Page<ResourceKeyDetail>` is the only
instantiation there is, so the document carries exactly `Page_ResourceKeyDetail`, and the
operation that answers a page references it by that string. Asserted here rather than in
the document root so a second instantiation — which would compose a second name — fails
beside the type that caused it.

> `let page = serde_json::to_value(&components.schemas["Page_ResourceKeyDetail"])`

The wrapper's own two properties, camelCase through the generic (criterion 7) — and the
element **inlined** rather than referenced, because a generic argument is substituted by
value. `ResourceKeyDetail` therefore appears twice in the document, once as its own
schema and once inside the page. Recorded here because a reader of the document will see
the duplication and should know it was expected rather than a mistake.
