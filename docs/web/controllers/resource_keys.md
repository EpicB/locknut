# `src/web/controllers/resource_keys.rs`

| Method | Path | Auth | Success |
|---|---|---|---|
| GET | `/api/admin/resource-keys` | admin | 200, `Page<ResourceKeyDetail>` |
| POST | `/api/admin/resource-keys` | admin | 201, the created key |
| PUT | `/api/admin/resource-keys/{id}/values` | admin | 200, the updated key |
| DELETE | `/api/admin/resource-keys/{id}` | admin | 204, empty |

**Every route here is administrator-only**, which makes this module the first with no public
half at all — `controllers/lookups.rs` and `controllers/localization.rs` each straddle the line. The
split is still structural and still made at the mounting: all four are mounted in the one
`/api/admin/` sub-router through [`admin_guarded`](crate::web::startup::admin_guarded) and nothing in
this file chooses (§9, §13).

## There is no route that edits a key's spelling, and that is a schema fact

`resource_keys` has **no update columns** — `key` is set at insert and never changed (§3, §16
decision 4) — so `Repository::update` on one would stamp `updated_on` and `updated_by` and
nothing else. A rename endpoint would therefore be an endpoint that appears to work. A
mis-spelled key is a retire plus a create, and `PUT .../values` is deliberately narrower than
its neighbours: it replaces the *values*, which is why the path says so.

## Two enforcement points, and why the second is not redundant

[`require_role`](crate::web::middlewares::current_user::require_role) protects the *route*;
[`AdminActor`] protects the *operation* (§9, security §4 \[HARD\]). Every handler below — the
read included, because this read is not public — calls [`AdminActor::elevate`] on its
[`CurrentUser`] and hands the result to the service, because [`AdminActor`] has no other
constructor: an administrator operation cannot be invoked without evidence the check ran,
including by a caller that is not a route at all. In routed traffic the layer answers first and
`elevate` never fails; the value it returns is the point, not its error branch.

`elevate` is the **first statement** in every handler, before the body or the query string is
looked at, so an ordinary caller who got past no guard at all cannot use the 422s as an oracle
for the boundary rules.

## `{id}` is taken as a `String` and parsed here

A `Path<i64>` would be shorter and would answer a non-numeric segment with **axum's own
`text/plain` 400**, which is neither this API's JSON envelope nor a status §14 lists for these
routes. So the segment arrives as a `String` and [`resource_key_id`] turns it into an `i64` or
an `AppError::Validation` naming `id`. `controllers/lookups.rs` established the shape and carries
the same helper; it is duplicated rather than shared because each module owns the rejection its
own routes produce, and the two would have to move together anyway the day one of them stops
being an `i64`.

The query string gets the identical treatment for the identical reason —
[`validated_query`], because `Query<T>`'s own rejection is also a
`text/plain` 400 and §14's row for the listing lists 422.

## Where each check runs, which is the part Amendment 2 binds

| check | layer | why there |
|---|---|---|
| `key` 1..=128 non-blank, `value` 1..=4096, ≤100 entries | `validator`, via [`validated`] | before a transaction is opened, so an oversized body costs no database work (§12, risk 7) |
| each `lang` is a well-formed language tag | [`LanguageCode::parse`], in [`translations`] | the code reaches `i18n:v1:res:{code}` on the invalidation, so possessing the newtype is the proof the check ran (Amendment 2 §B) |
| two entries resolving to one language | [`translations`] | only the *parsed* list can see it: `en` and `EN` are two wire strings and one code (Amendment 2 §G) |
| each code names a **live** language | the service, before its first write | the only one of the four that needs the database (§6) |

The order is the property, not an accident: the whole body is parsed before any of it is
written, so a body with one good code and one malformed code writes nothing — and the entry cap
is checked before even the parse, so a hundred thousand entries cost one `Vec::len` rather than
a hundred thousand parses.

**`pageSize` is not on that table on purpose.** §12 has it *clamped* to `MAX_PAGE_SIZE`, never
rejected (security §5 \[HARD\]) — and the clamp is `Q::page`'s, inside the service. A caller
asking for ten thousand rows gets two hundred and a 200. There is deliberately no 422 for it
here.

## Thin, and specifically thin about the cache and the transaction

Each handler elevates, validates, parses, delegates, and wraps. None of them knows that a cache
exists — the `i18n:v1:res:{code}` key builder and the invalidation map that makes a replace
forget the *union* of the body's codes and the previously-live ones live in
`src/services/general/reference_data.rs` (§7, §8) — and none of them knows a transaction exists, which
is D17's unit of work in the same place. Nothing here writes an `is_deleted` condition or names
a repository either (D16, CLAUDE rule 5).

## No `#[tracing::instrument]`

The attribute records every argument it is not told to skip, and here those arguments are the
raw path segment, the raw search term, and a body carrying up to a hundred submitted language
tags — client-controlled text that security §2 \[HARD\] keeps out of log lines, and which axum
has already percent-*decoded*, so a control character arrives as itself and could forge a log
record. Its two sibling route modules decline it for the same reason. The access log in
`startup::build` records the method and path for every request, which is where a request's identity
belongs.

Taking `State<Arc<dyn IReferenceDataService>>` (resolved from `AppState` by its `FromRef` impl,
`src/web/startup.rs`) rather than `State<AppState>` is what lets the unit tests below inject a
`MockIReferenceDataService` and drive every path with neither Postgres nor Redis in reach
(D15).

## `const ID_FIELD: &str = "id";`

`&'static str` by [`AppError::Validation`]'s element type, which is what makes it impossible to
park the caller's segment here (security §2).

## `fn resource_key_id(raw: &str) -> Result<i64, AppError>`

The module doc says why this is not a `Path<i64>`. Two details it does not: `i64::from_str`
rejects a value that would overflow the column's `BIGINT`, so an absurd id is a 422 here rather
than a truncated one addressing some other key; and a well-formed id naming no live row is
**not** this function's business — that is the service's 404, because the difference between
"not a number" and "no such row" is the difference between 422 and 404.

## `fn translations(entries: Vec<TranslationInput>) -> Result<Vec<Translation>, AppError>`

Two rejections, one answer. Both are 422 naming `lang`, which is
[`language_code::FIELD`](crate::core::language_code) and not a name chosen here:

1. **A malformed tag.** [`LanguageCode::parse`] is the grammar; `TranslationInput::lang`
   carries no `validator` rule precisely so there is only one. This is the parse the
   invalidation depends on — §7 interpolates every code in the body into `i18n:v1:res:{code}`,
   so a raw `String` reaching that builder could address a namespace this slice does not own,
   and the rate limiter's `rl:` family is one `:` away (Amendment 2 §B). Possessing the newtype
   *is* the proof the check ran, and it is the proof that travels the several call frames from
   here to the key builder.
2. **Two entries resolving to one language.** Open question 15, settled here. `{"lang":"en"}`
   and `{"lang":"EN"}` are two distinct wire values that parse to one [`LanguageCode`], so the
   DTO cannot see the collision — only the parsed list can. Writing both would mean one
   silently winning; letting it reach the transaction would be a 409 or a 500 on the replace
   path (`ux_resource_values_language_key` refuses the second write) and an outcome that
   depends on statement order on the create path. So neither is written.

**The handler's duplicate check is not the only one, and is not the floor.**
`ReferenceDataService::resolve_translations` refuses the same body a layer down, on
`language_id` after resolution, and its doc names this tier as the better place. Both are
deliberate: the service's version is the guarantee — it holds for any caller, including one
that is not a route — and this one is the tier that has the *submitted* list in hand and so
could name which entries collided if the error variant could carry it. It cannot
(Amendment 2 §G), so today the two produce the identical body, and the gain is that the
duplicate never reaches a transaction or a query.

The comparison is on [`LanguageCode::as_str`] rather than on the code itself because
[`LanguageCode`] derives neither `Hash` nor `Ord` — the same reason the service compares
resolved `language_id`s.

Takes the entries **by value**: the handler is about to drop the request, and [`Translation`]
owns its `String` for the reason its module states, so moving costs nothing and cloning up to a
hundred translations would cost a hundred allocations for nothing.

## `pub async fn create_resource_key(`

> `let CreateResourceKeyRequest { key, values } = request;`

Destructured so `translations` can move the entries rather than clone up to a hundred
strings out of a body that is about to be dropped.

## `mod tests;`

### `use crate::core::dtos::resource::TranslationSet;`

Only the tests build a body from a literal; the handlers take one the extractor produced.

### `async fn a_bare_listing_request_asks_for_the_first_page_of_everything()`

---- the listing ----------------------------------------------------------------------

> `let mut mock = MockIReferenceDataService::new();`

The editing screen's first request. The defaults are the DTO's, and this is the test
that they arrive at the service intact rather than being re-derived here.

> `assert_eq!(page.total_count, 3);`

The count is the number of matches, not the number of rows returned — a wrapper that
quietly reported `data.len()` would look right on every single-page result.

### `async fn the_search_term_and_the_page_reach_the_service_as_sent()`

> `assert!(page.data.is_empty());`

Nothing is escaped here: the `%` and the `_` reach the service literally, and the impl
escapes them under an explicit `ESCAPE` clause (§5, security §6 [HARD]). A handler that
pre-chewed the term would put half of that rule in a second place.

### `async fn an_oversized_page_size_is_passed_through_for_the_clamp_and_is_not_a_422()`

> `let mut mock = MockIReferenceDataService::new();`

security §5 [HARD] requires the clamp, not a refusal — and the clamp is `Q::page`'s,
inside the service. This is the test that catches somebody adding a `range` rule and
turning a 200 into a 422.

### `async fn a_malformed_query_string_is_a_422_and_never_reaches_the_service()`

> `for uri in [`

Why the extractor's own rejection is kept: `Query<T>` answers a `text/plain` 400, which
is neither this API's envelope nor a status §14 lists for this row. `times(0)` is what
makes it a statement about ordering rather than only about the status.

### `async fn a_create_answers_201_with_the_created_key()`

---- the three writes -----------------------------------------------------------------

Fields on `CurrentUser` are `pub`, so these build one directly rather than routing a token
through the guard — the same shape the two sibling route modules use. What that leaves for
the router tier is the *layer*: these pin what each handler does with an identity it has
been handed, and `tests/` pins that an anonymous request never gets one.

### `async fn a_mixed_case_tag_reaches_the_service_folded_and_the_key_does_not()`

> `let mut mock = MockIReferenceDataService::new();`

Two opposite rules in one body, which is why they are asserted together: a language tag
is folded by `LanguageCode::parse` because it becomes a cache-key segment, and a
resource key is **never** folded because it is matched by exact equality against a
literal in the SPA's source.

### `async fn an_empty_translation_set_is_a_legitimate_create()`

> `let mut mock = MockIReferenceDataService::new();`

A key with no text yet, and the same list shape a replace uses to retire everything.

### `async fn a_malformed_language_tag_is_rejected_before_the_service_on_both_writes()`

> `let entries = || vec![an_entry("en", "Save"), an_entry(A_REJECTED_TAG, "Guardar")];`

Amendment 2 §C: the handler parses every entry's `lang` before the service call, and
parses the **whole body** before any write. `times(0)` is what makes that provable: a
rejected tag reaches neither the transaction nor the Redis key builder. The good entry
beside the bad one is the point — a body with one good code and one malformed code
writes nothing (§6).

### `async fn the_rejection_neither_renders_nor_names_the_tag_it_rejected()`

> `let mut mock = MockIReferenceDataService::new();`

security §2: the caller's text goes nowhere. `AppError::Validation` carries
`&'static str` field names, so this cannot regress by accident — but the decoded newline
in the sentinel is exactly what a log line must not be able to carry either, and this is
a **write** path, so a tag that reached the key builder would be deleting rather than
reading.

### `async fn two_entries_folding_to_one_language_are_rejected_before_the_service()`

> `let entries = || vec![an_entry("en", "Save"), an_entry("EN", "Store")];`

Open question 15, settled at this tier (Amendment 2 §G). `en` and `EN` are two distinct
wire values and one `LanguageCode`, so the DTO cannot see the collision — only the
parsed list can. Rejected rather than last-wins, which would silently choose which of
two submitted translations is stored, and rather than letting it reach the transaction,
where the replace path's `ux_resource_values_language_key` would answer 409 or 500 for
what is a boundary problem.

### `async fn a_duplicate_is_indistinguishable_from_a_malformed_tag_on_the_wire()`

> `let bodies = [`

The cost of settling open question 15 this way, asserted rather than left implicit: both
rejections are the same bytes, because `AppError::Validation` carries field names only
and Amendment 2 §G declines to widen it. A client is told `lang`, never which entry —
and a caller cannot use the difference as an oracle for which languages are live.

### `async fn a_body_that_fails_a_bound_never_reaches_the_service()`

> `let mut mock = MockIReferenceDataService::new();`

`validated` runs before `translations` and before the service, so an over-long value is
a 422 and no transaction is opened (§12, risk 7). The struct literal bypasses serde,
which is why the *cap* is pinned in `dtos/resource.rs` and the *ordering* is pinned here.

### `async fn an_oversized_entry_count_is_refused_before_anything_is_parsed_or_written()`

> `let mut mock = MockIReferenceDataService::new();`

§12's cap and the reason it is a boundary rule: an oversized body costs no database
work. It also costs no parse — every one of the 101 tags below is malformed, and the
rejection still names `values` rather than `lang`, which is only true if the cap is
checked first.

### `async fn a_well_formed_code_naming_no_live_language_is_the_services_422()`

> `let mut mock = MockIReferenceDataService::new();`

The one rejection on this path that needs the database, and the layer it belongs to
(Amendment 2 §C). `de` is a perfectly well-formed tag, so the handler passes it on; the
service resolves every code before its first write and refuses the whole body.

### `async fn a_colliding_key_surfaces_as_a_conflict_unaltered()`

> `let mut mock = MockIReferenceDataService::new();`

§6: no pre-check. The partial unique index refuses the insert, the service translates
it, and the handler adds nothing — so the constraint name cannot reach the body because
it was dropped a layer down.

### `async fn an_empty_replace_set_reaches_the_service_as_an_empty_slice()`

> `let mut mock = MockIReferenceDataService::new();`

Omission is how a translation is removed (§6), so an empty set is the spelling for
"retire every translation of this key". A handler that treated it as a no-op would make
that operation unreachable.

### `async fn a_delete_answers_204_with_no_body()`

> `let response = status.into_response();`

204 means no body, so the assertion is about the response and not just the code: a
handler returning `(StatusCode::NO_CONTENT, Json(…))` type-checks and is wrong.

### `async fn a_missing_key_is_a_404_from_either_by_id_route()`

> `let mut replacing = MockIReferenceDataService::new();`

"Absent" and "retired" are one answer, by construction rather than by a filter: the
repository's default read does not return soft-deleted rows (D16, CLAUDE rule 5).

### `async fn a_non_numeric_id_is_a_422_naming_id_and_not_axums_own_400()`

> `for raw in ["abc", "1.5", "", "9999999999999999999999", "-", "7 "] {`

Why the segment is a `String` and not a `Path<i64>`: the latter answers a non-numeric
segment with axum's `text/plain` 400, which is neither this API's envelope nor a status
§14 lists for these routes. An id that would overflow the column's `BIGINT` lands here
too, rather than truncating onto some other key.

### `async fn the_id_is_parsed_before_the_body_so_a_bad_id_and_a_bad_body_name_id()`

> `let mut mock = MockIReferenceDataService::new();`

Two boundary failures in one request, and the order settles which the client is told
about. `id` comes first because it addresses the row: a client that fixes its body and
retries would still be addressing nothing.

### `async fn an_ordinary_caller_is_refused_by_the_handler_itself_on_all_four_routes()`

> `for outcome in [`

The second enforcement point (§9, security §4 [HARD]). The route layer answers 403 first
in routed traffic, so this asserts the property the layer cannot: a caller who reached
the handler with a non-administrator identity — by an unrouted call, or by a route
mounted without the guard — still gets 403 and the service is never touched. `times(0)`
on all four is what makes it a statement about the *operation*. The listing is included
because unlike its two sibling modules' reads, this one is not public.

### `async fn an_ordinary_caller_is_refused_before_the_body_is_looked_at()`

> `let mut mock = MockIReferenceDataService::new();`

`elevate` is the first statement in every handler, so a caller who got past no guard
cannot use the 422s as an oracle for the boundary rules. This body fails three of them
— no key, an over-long value, a malformed tag — and the answer is still 403.

### `async fn the_acting_administrator_is_the_one_the_service_receives()`

> `let mut mock = MockIReferenceDataService::new();`

The session stamped into `created_by` is the actor's, derived from the authenticated
account (§6). A handler that elevated some other identity — or a fixed one — would make
every audit column say the same thing. `actor_id` is the exact string the repository
writes, so this asserts the audit trail and not a proxy for it.

### `async fn a_persistence_fault_surfaces_unaltered_from_every_route()`

> `let fault = || AppError::Database(sea_orm::DbErr::Custom("a persistence fault".to_owned()));`

The handlers add no error mapping of their own: the service's typed variant is what
reaches `IntoResponse`, which owns the status and the code (code-style §3).
