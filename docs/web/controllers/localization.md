# `src/web/controllers/localization.rs`

**Bare `§` references in this module are to the db-driven-i18n spec**, as they always were, and
not to the auth one `controllers/auth.rs` and `controllers/users.rs` cite. The reference-data-crud spec
that the four writes come from is cited **by name** every time, because both documents have a
§12 and a §14 and they are about different things.

| Method | Path | Auth | Success |
|---|---|---|---|
| GET | `/api/languages` | none | 200, JSON array |
| GET | `/api/resources/{lang}` | none | 200, flat JSON object |
| POST | `/api/admin/languages` | admin | 201, the created language |
| PUT | `/api/admin/languages/{code}` | admin | 200, the updated language |
| DELETE | `/api/admin/languages/{code}` | admin | 204, empty |
| PUT | `/api/admin/languages/{code}/default` | admin | 204, empty |

## The split is structural, and it is made at the mounting

The two reads are mounted on the public list in `startup::build`; the four writes are mounted in the
one `/api/admin/` sub-router through [`admin_guarded`](crate::web::startup::admin_guarded), beside the
lookup writes. **Nothing in this file chooses**: a handler cannot be made administrator-only by
anything written here, which is the property reference-data-crud §9 wants — the guard is visible
at the mounting or it is missing at the mounting. `controllers/lookups.rs` established the shape and
this module is the second instance of it.

The two reads are **public** (§12), which in this codebase is the greppable exception to
deny-by-default and needs a written reason. The reason is the point of that slice: the SPA
has to render its login screen in the visitor's language, and a visitor at the login screen
has no credential by construction — requiring a token to fetch the string for the word
"Password" is a circular dependency. So neither read takes a
[`CurrentUser`], there is no session to thread, and
nothing there is authorised because there is nothing there to authorise: two reads of content
whose whole purpose is to be readable before sign-in (the [`ILocalizationService`] doc draws
that line against the [`IUserService`](crate::core::services::general::user::IUserService) shape in full).

## Two enforcement points on the writes, and why the second is not redundant

[`require_role`](crate::web::middlewares::current_user::require_role) protects the *route*;
[`AdminActor`] protects the *operation* (reference-data-crud §9, security §4 \[HARD\]). Each write
handler below calls [`AdminActor::elevate`] on its [`CurrentUser`] and hands the result to the
service, because [`AdminActor`] has no other constructor: an administrator operation therefore
cannot be invoked without evidence the check ran, including by a caller that is not a route at
all. In routed traffic the layer answers first and `elevate` never fails; the value it returns is
the point, not its error branch.

## Two service contracts in one module, on purpose

The reads resolve `State<Arc<dyn ILocalizationService>>`; the writes resolve
`State<Arc<dyn IReferenceDataService>>`. That is not an accident of where the code was written —
it is reference-data-crud §16 decision 7. [`ILocalizationService`]'s doc states that its methods
take no [`SessionContext`](crate::core::settings::session::SessionContext) *because* they are public reads with
nothing to stamp, and hanging an administrator write off it would falsify that sentence rather
than extend it. So the writers went on a new contract, one that takes an [`AdminActor`], and this
module is where the two contracts meet the same table.

## Addressed by `code`, and there is no administrator list

A language's `code` is immutable (reference-data-crud §16 decision 4) and unique among live rows,
so it is a stable address and **no language id reaches the wire** — which is what preserves
[`LanguageSummary`]'s deliberate absence of one. The mirror-image choice is `controllers/lookups.rs`'s:
a lookup's `code` *is* editable, so lookups are addressed by id (decision 5). Both reasons are
written down because a reader who sees the two side by side will otherwise read one of them as a
mistake.

There is deliberately **no `GET /api/admin/languages`** (reference-data-crud §14). The public
`GET /api/languages` already returns every field an administrator can edit — `code`, `name`,
`isRtl`, `isDefault` — so a second endpoint behind the guard would be a copy of the first that
drifts from it. The administrator screen reads the public list.

## Thin, and specifically thin about the cache

[`languages`] delegates and wraps. [`resources`] validates, delegates, and wraps. The four
writes elevate, validate, delegate, and wrap. None of them knows that a cache exists: the key
builders, the `i18n:v1:` namespace, `RESOURCE_CACHE_TTL`, and the invalidation map that makes a
retirement forget both `i18n:v1:langs` **and** `i18n:v1:res:{code}` all live in the services
(§5, §8; reference-data-crud §7), and a handler that knew a key would be a handler a second
caller could not reuse. Nothing here writes an `is_deleted` condition or names a repository
either — the D16 filter and the three-read shape that makes a soft-deleted key vanish from every
catalogue are the service's (§4, CLAUDE rule 5).

No handler returns a `DataTable` and none takes a query parameter — not `pageIndex`, not
`searchKeyword`, and above all not `sortingColumn`, the dynamic-sort surface D14 replaced
with the per-entity allowlist (§9, §14 decision 3). The catalogue body is the map itself at
the top level, with no envelope (§9, decision 7).

## No `#[tracing::instrument]` on any handler here

The attribute records every argument it is not told to skip, and on [`resources`] and the three
by-code writes that argument is the **raw path segment** — client-controlled text that security
§2 \[HARD\] keeps out of log lines, and which axum has already percent-*decoded*, so a control
character can arrive as itself and forge a log record. `controllers/auth.rs` declines the attribute for
the same rule applied to a password; here it is a newline. The access log in `startup::build` records
the method and path for every request, which is where a request's identity belongs.

Taking the two `State<Arc<dyn I…Service>>` handles (resolved from `AppState` by their `FromRef`
impls, `src/web/startup.rs`) rather than `State<AppState>` is what lets the unit tests below inject a
`MockILocalizationService` and a `MockIReferenceDataService` and drive every path with neither
Postgres nor Redis in reach (D15).

## `pub async fn resources(`

> `Path(raw): Path<String>,`

The **raw** segment: unvalidated, and already percent-decoded by axum. Named `raw` rather
than `lang` so that no later line reads as though it holds a validated code.

> `let code = LanguageCode::parse(&raw)?;`

First statement in the body, deliberately: the `?` returns 422 without the service — and
therefore without the cache and without the database — ever seeing the segment (§11). A
later box asserts exactly that over real HTTP; the unit tests below assert it with
`times(0)` on the mocked read.

## `pub async fn update_language(`

> `Path(raw): Path<String>,`

The **raw** segment: unvalidated, and already percent-decoded by axum. Named `raw` rather
than `code` so that no later line reads as though it holds a validated tag.

## `mod tests;`

### `async fn the_language_list_is_served_as_the_service_returned_it()`

> `assert_eq!(served, two_languages());`

Order included: the array reaches the client in the order the service chose, so a
handler that sorted or reversed anything fails here.

### `async fn an_empty_language_list_is_a_success_and_not_a_404()`

> `let mut mock = MockILocalizationService::new();`

Nothing seeds these tables (§14 decision 8), so this is the answer a freshly migrated
database gives. Turning emptiness into a 404 is the tempting mistake; this is the test
that catches it.

### `async fn a_persistence_fault_in_the_language_list_surfaces_unaltered()`

> `let mut mock = MockILocalizationService::new();`

The handler adds no error mapping of its own: the service's typed variant is what
reaches `IntoResponse`, which owns the status and the code (code-style §3).

### `async fn a_malformed_language_code_is_rejected_before_the_service_is_called()`

> `let mut mock = MockILocalizationService::new();`

The ordering property of §11, asserted where it is cheapest: `times(0)` means a call
to the service fails the test when the mock drops, so a rejected segment provably
reaches neither the cache nor the database. The variant is what makes it a 422
(Amendment 1); `src/core/settings/error.rs` owns that mapping and pins it there.

### `async fn the_rejection_neither_renders_nor_names_the_segment_it_rejected()`

> `let mut mock = MockILocalizationService::new();`

security §2: the caller's text goes nowhere. `AppError::Validation` carries
`&'static str` field names, so this cannot regress by accident — but the decoded
newline in the sentinel is exactly what a log line must not be able to carry either,
and asserting the rendered body keeps the guarantee checked at the boundary that
produces it rather than only where the variant is defined.

> `assert!(`

Guard against a false pass from an empty body: the stable code a client branches on
must still be there.

### `async fn a_mixed_case_code_reaches_the_service_lowercased()`

> `let mut mock = MockILocalizationService::new();`

What travels is the *validated* value, not the segment: `LanguageCode` lowercases
after validating (§11), and the lowercased form is what the service turns into a cache
key and a `languages.code` equality — the column being lower case by check constraint
is what makes that a plain indexed comparison (§1, §4). A `withf` miss panics inside
the call, and `times(1)` is verified when the mock drops.

### `async fn a_live_language_with_no_strings_is_an_empty_map_and_not_a_404()`

> `let mut mock = MockILocalizationService::new();`

The distinction the trait doc settles and §17 pins: `{}` with 200 is "live, no content
yet"; the 404 below is "no such live language". A handler that collapsed the two would
make an empty catalogue indistinguishable from a typo in the URL.

### `async fn an_unresolved_language_surfaces_as_the_service_not_found()`

> `let mut mock = MockILocalizationService::new();`

The 404 is the service's answer, produced by a zero-row read (§4) — unknown code and
soft-deleted language indistinguishably. The handler passes it through untouched, so
`IntoResponse` renders the one 404 shape every other route uses.

### `fn reference_data(mock: MockIReferenceDataService) -> State<Arc<dyn IReferenceDataService>>`

---- the four administrator writes --------------------------------------------------

A second service, a second mock, and the same shape as `controllers/lookups.rs`: fields on
`CurrentUser` are `pub`, so these build an identity directly rather than routing a token
through the guard. What that leaves for the router tier is the *layer* — these tests pin
what each handler does with an identity it has been handed, and `tests/` pins that an
anonymous request never gets one.

### `async fn a_create_answers_201_with_the_created_language()`

> `let mut mock = MockIReferenceDataService::new();`

201, not 200: a row now exists at the `code` in this body, which is the address the
client edits, retires, and promotes it by (reference-data-crud §14, §16 decision 5).

### `async fn a_created_language_is_never_the_default()`

> `let mut mock = MockIReferenceDataService::new();`

The response still carries `isDefault` — it is a field of the language — and on this
route it is always `false`, because the service writes `Set(false)` with no parameter
to override and the request type has no field that could ask otherwise (§16 decision
3). A summary arriving `true` here would mean the service grew a way to say it.

### `async fn a_create_with_a_malformed_code_never_reaches_the_service()`

> `let mut mock = MockIReferenceDataService::new();`

The `code` field carries no `validator` rule — `LanguageCode::parse` in the handler is
the single grammar — so this is the test that the parse is actually there. `times(0)`:
the rejected tag reaches neither the cache key nor the insert.

> `assert!(`

Reported as `lang`, which is the newtype's constant and the path spelling the public
catalogue read uses — one name for one concept across three surfaces (§11).

### `async fn a_create_with_a_body_that_fails_a_bound_never_reaches_the_service()`

> `let mut mock = MockIReferenceDataService::new();`

`validated` runs before the parse and before the service, so a blank name is a 422 and
no insert is attempted (reference-data-crud §12, security §5 [HARD]). The struct
literal bypasses serde, which is why the *fold* is pinned in `dtos/localization.rs` and
the *ordering* is pinned here.

### `async fn a_mixed_case_code_is_lowercased_on_every_route_that_takes_one()`

> `let mut creating = MockIReferenceDataService::new();`

What travels is the *validated* value, never the submitted text: `LanguageCode`
lowercases after validating (§11), and the lowercased form is what becomes the cache
key `i18n:v1:res:{code}` and a `languages.code` equality. Asserted on all four,
because each parses its own segment and any one of them could forget.

### `async fn a_colliding_code_surfaces_as_a_conflict_unaltered()`

> `let mut mock = MockIReferenceDataService::new();`

reference-data-crud §6: no pre-check. `ux_languages_code` refuses the insert, the
service translates it, and the handler adds nothing — so the constraint name cannot
reach the body, because it was dropped a layer down.

### `async fn an_ordinary_caller_is_refused_by_the_handler_itself()`

> `for outcome in [`

The second enforcement point (security §4 [HARD]). The route layer answers 403 first
in routed traffic, so this asserts the property the layer cannot: a caller who reached
the handler with a non-administrator identity — by an unrouted call, or by a route
mounted without the guard — still gets 403 and the service is never touched.
`times(0)` on all four is what makes it a statement about the *operations*.

### `async fn an_update_answers_200_with_the_updated_language()`

> `let mut mock = MockIReferenceDataService::new();`

The code is not among the arguments the body can move: the segment is the address and
`UpdateLanguageRequest` has no `code` field (§16 decision 4), so the only two values
that travel are the ones this asserts.

### `async fn a_missing_language_is_a_404_from_each_by_code_route()`

> `let mut updating = MockIReferenceDataService::new();`

"Unknown" and "retired" are one answer, by construction rather than by a filter: the
repository's default read does not return soft-deleted rows (D16, CLAUDE rule 5).

### `async fn a_malformed_segment_is_a_422_from_each_by_code_route()`

> `let mut updating = MockIReferenceDataService::new();`

The grammar is enforced per handler, so it is asserted per handler: three routes, one
rejected segment, `times(0)` on each. A 422 rather than axum's own `text/plain` 400 is
the reason the segment arrives as a `String` and is parsed here.

### `async fn a_malformed_segment_is_rejected_before_the_body_is_looked_at()`

> `let mut mock = MockIReferenceDataService::new();`

Both failures are 422s, so the one a client sees is decided by the order of the two
lines in the handler. The address is judged first, which keeps the answer to "is this
route even addressable" independent of what was posted to it.

### `async fn a_delete_answers_204_with_no_body()`

> `let response = status.into_response();`

204 means no body, so the assertion is about the response and not just the code: a
handler returning `(StatusCode::NO_CONTENT, Json(…))` type-checks and is wrong.

### `async fn a_default_transition_answers_204_with_no_body()`

> `let mut mock = MockIReferenceDataService::new();`

Nothing comes back, because the field that changed belongs to two rows rather than to
the one the caller named — any body would be a partial answer. The client re-reads
`GET /api/languages`, whose cached copy this write has just forgotten.

### `async fn the_acting_administrator_is_the_one_the_service_receives()`

> `let mut mock = MockIReferenceDataService::new();`

The session stamped into `created_by` is the actor's, derived from the authenticated
account. A handler that elevated some other identity — or a fixed one — would make
every audit column say the same thing. `actor_id` is the exact string the repository
writes, so this asserts the audit trail and not a proxy for it.
