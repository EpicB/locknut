# `src/web/controllers/lookups.rs`

| Method | Path | Auth | Success |
|---|---|---|---|
| GET | `/api/lookups/{type}` | none | 200, JSON array |
| POST | `/api/admin/lookups` | admin | 201, the created entry |
| PUT | `/api/admin/lookups/{id}` | admin | 200, the updated entry |
| DELETE | `/api/admin/lookups/{id}` | admin | 204, empty |

**This is the first module in the codebase whose routes are split by authorization**, and the
split is structural rather than per-handler: the read is mounted on the public list in
`startup::build`, the three writes are mounted in one `/api/admin/` sub-router through
[`admin_guarded`](crate::web::startup::admin_guarded), and nothing in this file chooses. A handler
cannot be made administrator-only by anything written here, which is the property §9 wants —
the guard is visible at the mounting or it is missing at the mounting.

## Two enforcement points, and why the second is not redundant

[`require_role`](crate::web::middlewares::current_user::require_role) protects the *route*;
[`AdminActor`] protects the *operation* (§9, security §4 \[HARD\]). Each write handler below
calls [`AdminActor::elevate`] on its [`CurrentUser`] and hands the result to the service,
because [`AdminActor`] has no other constructor: an administrator operation therefore cannot
be invoked without evidence the check ran, including by a caller that is not a route at all —
a background job, a CLI subcommand, or a fourth handler mounted on the public list by
accident. In routed traffic the layer answers first and `elevate` never fails; the value it
returns is the point, not its error branch.

## `{id}` is taken as a `String` and parsed here

A `Path<i64>` would be shorter and would answer a non-numeric segment with **axum's own
`text/plain` 400**, which is neither the JSON envelope every other failure in this API uses
nor one of the statuses §14 lists for these routes. So the segment arrives as a `String` and
[`lookup_id`] turns it into an `i64` or an `AppError::Validation` naming `id` — one 422, one
envelope, and the `Path` extractor is left with only the rejections that mean *the route is
mounted wrongly*, which stay loud.

The read is **public** (§13), which in this codebase is the greppable exception to
deny-by-default and needs a written reason. It is the same reason the two localization reads
are public: the SPA renders forms containing reference-data dropdowns — a country list, a
document-type list — on screens a visitor reaches **before** signing in, and the sign-up form
is one of them. Requiring a bearer token to populate a dropdown on the registration screen is
the same circular dependency that makes `/api/languages` public. So this handler takes no
[`CurrentUser`], there is no session to thread, and
there is nothing here to authorise.

## Thin, and specifically thin about the cache

The handler validates, delegates, and wraps. It does not know a cache exists: the
`lookup:v1:{type}` key builder, its `v1` segment, and the TTL all live in
`src/services/general/reference_data.rs` (§5, §7), and a handler that knew a key would be a handler a
second caller could not reuse. Nothing here writes an `is_deleted` condition or names a
repository either — D16's filter is the service's (CLAUDE rule 5).

No query parameters: not `pageIndex`, not `searchKeyword`, and above all not `sortingColumn`,
the dynamic-sort surface D14 replaced with the per-entity allowlist. The order is the
server's, fixed at `(name, lookup_id)` (§5), and `lookup` declares no `sortable:` allowlist
that could admit a client key.

## No `#[tracing::instrument]`

The attribute records every argument it is not told to skip, and on [`lookups`] that argument
is the **raw path segment** — client-controlled text that security §2 \[HARD\] keeps out of log
lines, and which axum has already percent-*decoded*, so a control character arrives as itself
and could forge a log record. `controllers/localization.rs` declines it for the same reason. The
access log in `startup::build` records the method and path for every request, which is where a
request's identity belongs.

Taking `State<Arc<dyn IReferenceDataService>>` (resolved from `AppState` by its `FromRef`
impl, `src/web/startup.rs`) rather than `State<AppState>` is what lets the unit tests below inject a
`MockIReferenceDataService` and drive every path with neither Postgres nor Redis in reach
(D15).

## `const ID_FIELD: &str = "id";`

`&'static str` by [`AppError::Validation`]'s element type, which is what makes it impossible
to park the caller's segment here (security §2).

## `fn lookup_id(raw: &str) -> Result<i64, AppError>`

The module doc says why this is not a `Path<i64>`. Two details it does not: `i64::from_str`
rejects a value that would overflow the column's `BIGINT`, so an absurd id is a 422 here
rather than a truncated one addressing some other row; and a well-formed id naming no live
row is **not** this function's business — that is the service's 404, because the difference
between "not a number" and "no such row" is the difference between 422 and 404.

## `pub async fn lookups(`

> `Path(raw): Path<String>,`

The **raw** segment: unvalidated, and already percent-decoded by axum. Named `raw` rather
than `category` so that no later line reads as though it holds a validated value.

> `let category = LookupType::parse(&raw)?;`

First statement in the body, deliberately: the `?` returns 422 without the service — and
therefore without the cache and without the database — ever seeing the segment (§5). The
unit tests below assert exactly that with `times(0)` on the mocked read.

## `mod tests;`

### `async fn a_category_is_served_as_the_service_returned_it()`

> `assert_eq!(served, two_entries());`

Order included: the array reaches the client in the order the service chose, so a
handler that sorted or reversed anything fails here.

### `async fn an_unknown_category_is_an_empty_array_and_not_a_404()`

> `let mut mock = MockIReferenceDataService::new();`

The decision §5 makes and the neighbouring i18n read makes the other way: a category
is a filter, not a row, so its emptiness is an answer rather than an error. Turning
`[]` into a 404 is the tempting mistake — this is the test that catches it.

### `async fn a_malformed_category_is_rejected_before_the_service_is_called()`

> `let mut mock = MockIReferenceDataService::new();`

The ordering property of §5, asserted where it is cheapest: `times(0)` means a call to
the service fails the test when the mock drops, so a rejected segment provably reaches
neither the cache nor the database. The variant is what makes it a 422; `src/core/settings/error.rs`
owns that mapping and pins it there.

### `async fn the_rejection_neither_renders_nor_names_the_segment_it_rejected()`

> `let mut mock = MockIReferenceDataService::new();`

security §2: the caller's text goes nowhere. `AppError::Validation` carries
`&'static str` field names, so this cannot regress by accident — but the decoded
newline in the sentinel is exactly what a log line must not be able to carry either,
and this route is reachable by an unauthenticated caller, so the guarantee is asserted
at the boundary that produces it rather than only where the variant is defined.

> `assert!(`

Guard against a false pass from an empty body: the stable code a client branches on
must still be there.

### `async fn a_mixed_case_category_reaches_the_service_lowercased()`

> `let mut mock = MockIReferenceDataService::new();`

What travels is the *validated* value, not the segment: `LookupType` lowercases after
validating (§4), and the lowercased form is what the service turns into a cache key
and a `lookups.lookup_type` equality. `ck_lookups_type_lowercase` guarantees the
stored side already matches, so the comparison stays a plain indexed equality. A
`withf` miss panics inside the call, and `times(1)` is verified when the mock drops.

### `async fn a_persistence_fault_surfaces_unaltered()`

> `let mut mock = MockIReferenceDataService::new();`

The handler adds no error mapping of its own: the service's typed variant is what
reaches `IntoResponse`, which owns the status and the code (code-style §3).

### `fn an_administrator() -> CurrentUser`

---- the three administrator writes -------------------------------------------------

Fields on `CurrentUser` are `pub`, so these build one directly rather than routing a
token through the guard — the same shape `controllers/users.rs` uses. What that leaves for
the router tier is the *layer*: these tests pin what each handler does with an identity
it has been handed, and `tests/` pins that an anonymous request never gets one.

### `async fn a_create_answers_201_with_the_created_entry()`

> `let mut mock = MockIReferenceDataService::new();`

201, not 200: a row now exists at the id in this body, which is the address the
client edits and retires it by (§14, §16 decision 5).

### `async fn a_create_with_a_malformed_category_never_reaches_the_service()`

> `let mut mock = MockIReferenceDataService::new();`

The `lookupType` field carries no `validator` rule — `LookupType::parse` in the
handler is the single grammar — so this is the test that the parse is actually there.
`times(0)`: the rejected category reaches neither the cache key nor the insert.

> `assert!(`

Reported as `type`, which is the newtype's constant and the path spelling the public
read uses — one name for one concept across two request shapes (§4).

### `async fn a_create_with_a_body_that_fails_a_bound_never_reaches_the_service()`

> `let mut mock = MockIReferenceDataService::new();`

`validated` runs before the service, so a blank name is a 422 and no insert is
attempted (§12, security §5 [HARD]). The struct literal bypasses serde, which is why
the *fold* is pinned in `dtos/lookup.rs` and the *ordering* is pinned here.

### `async fn a_collision_surfaces_as_a_conflict_unaltered()`

> `let mut mock = MockIReferenceDataService::new();`

§6: no pre-check. The unique index refuses the insert, the service translates it, and
the handler adds nothing — so the constraint name cannot reach the body because it
was dropped a layer down.

### `async fn an_ordinary_caller_is_refused_by_the_handler_itself()`

> `for outcome in [`

The second enforcement point (§9, security §4 [HARD]). The route layer answers 403
first in routed traffic, so this asserts the property the layer cannot: a caller who
reached the handler with a non-administrator identity — by an unrouted call, or by a
route mounted without the guard — still gets 403 and the service is never touched.
`times(0)` on all three is what makes it a statement about the *operation*.

### `async fn a_missing_row_is_a_404_from_either_by_id_route()`

> `let mut updating = MockIReferenceDataService::new();`

"Absent" and "retired" are one answer, by construction rather than by a filter: the
repository's default read does not return soft-deleted rows (D16, CLAUDE rule 5).

### `async fn a_non_numeric_id_is_a_422_naming_id_and_not_axums_own_400()`

> `for raw in ["abc", "1.5", "", "9999999999999999999999", "-", "7 "] {`

Why the segment is a `String` and not a `Path<i64>`: the latter answers a
non-numeric segment with axum's `text/plain` 400, which is neither this API's
envelope nor a status §14 lists for these routes. An id that would overflow the
column's `BIGINT` lands here too, rather than truncating onto some other row.

### `async fn a_negative_id_is_well_formed_and_the_service_decides()`

> `let mut mock = MockIReferenceDataService::new();`

The boundary's job is "is this a number", not "does this row exist": a negative id
parses, reaches the service, and comes back a 404. Splitting that judgement across
two layers is how a 422 and a 404 end up describing the same request.

### `async fn a_delete_answers_204_with_no_body()`

> `let response = status.into_response();`

204 means no body, so the assertion is about the response and not just the code: a
handler returning `(StatusCode::NO_CONTENT, Json(…))` type-checks and is wrong.

### `async fn the_acting_administrator_is_the_one_the_service_receives()`

> `let mut mock = MockIReferenceDataService::new();`

The session stamped into `created_by` is the actor's, derived from the authenticated
account (§6). A handler that elevated some other identity — or a fixed one — would
make every audit column say the same thing. `actor_id` is the exact string the
repository writes, so this asserts the audit trail and not a proxy for it.
