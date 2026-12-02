# `src/services/general/localization.rs`

Two read-throughs over a Postgres source of truth and a Redis cache. The language list is one
read; one language's catalogue is **three** reads joined in memory. Nothing here writes, so
there is no invalidation anywhere in this file — the TTL is the whole freshness mechanism (§5,
§14 decision 4), and the reference-data CRUD slice owns both the write path and the
invalidation seam that has to arrive with it (§16 open question 1, tasks.md "Not in this
spec").

## What it holds, and what it deliberately does not

A [`RepositoryFactory`] and a [`RedisHandle`], both cloned in at construction, which is
synchronous and infallible like every other service's. The handle is not a CLAUDE rule 7
problem: that rule forbids a `DatabaseConnection` or a `DatabaseTransaction`, and
[`RedisRateLimiter`](crate::services::general::rate_limit::RedisRateLimiter) is the standing precedent
for a service holding the process cache handle (§8). Persistence is reached only through
`Repository<E>`, so D16's soft-delete filter applies to every read below and **no statement
here names `is_deleted`** (CLAUDE rule 5, code-style §7 \[HARD\]). Nothing sets an audit
column either, vacuously: there is no write.

Neither method takes a `SessionContext`, because neither route has a `CurrentUser` to derive
one from (§12). Both build [`SessionContext::anonymous`] for the repositories they construct,
and — unlike `IAuthService`'s internal sessions, which exist to stamp an author — this one
stamps nothing. It is there because `RepositoryFactory::repository` takes one, and what it
carries into these reads is the D16 filter (the [`ILocalizationService`] doc draws that line
in full).

## The cache posture: fail open, and it cannot be written any other way

Both reads go through [`RedisHandle::cached_get`] / [`RedisHandle::cached_put`], whose
`Option`/`()` return types are §6's seam: there is no `Err` to propagate, so a cache fault
cannot become an `AppError` and `AppError::Cache` stays unneeded (D21). An unreachable Redis
costs one `WARN` from the primitive itself and a read of the source of truth. That is the
opposite of the rate limiter's posture on the same unreachable Redis, on purpose, and §6 has
the argument.

Three consequences of caching the **serialized wire body** rather than the rows, each settled
rather than discovered:

- **A cache hit short-circuits the 404.** [`LocalizationService::resources`] returns a cached
  body without resolving the language at all, so a language soft-deleted mid-TTL keeps being
  served until the entry expires. Accepted, because this slice has no writer and therefore
  nothing that could invalidate; the comment at the short-circuit says so and names the owner.
- **A 404 is not cached.** No negative caching: a caller cycling through non-existent codes
  pays one indexed zero-row query each time, which §15 names and prices, and whose cheap fix
  (a short negative TTL) is explicitly *not* taken here.
- **A malformed cached entry is a miss, not an error.** A body left by a shape from before a
  `v1` bump, or a truncated write, falls through to the database and costs one `WARN` — the
  same posture as the primitives, for the same reason (§6). Nothing returns an error and
  nothing unwraps (CLAUDE rule 1).

## The catalogue is three reads, and that is the fragile invariant of the slice

§4, in order, on a miss: resolve the code to a live language (`None` → [`AppError::NotFound`],
which is the unknown-code answer and the soft-deleted-language answer indistinguishably);
every live key; every live value for that language id. Then [`join_catalogue`] folds them,
dropping any value whose key is not in the live set.

That drop is what makes **a soft-deleted key remove its strings from every language's
catalogue**, and it is why this is not one joined statement. `Repository::filtered_select`
applies D16's predicate to `E` alone and not to the tables `E` is joined to, so the
single-statement version serves strings whose *key* row is retired — silently, the symptom
being served text rather than an error (§14 decision 2, §15). `tests/i18n_repository.rs`'s
`a_single_joined_read_still_returns_a_retired_keys_string` runs exactly that join and shows
it, so the optimisation fails the suite rather than the review; the comment at the fold points
at it.

Neither read is paged, which is deliberate: a page of a catalogue is not a catalogue (§4). The
body therefore grows with the content and has no ceiling in the code (§15).

[`RepositoryFactory`]: crate::infrastructure::persistence::RepositoryFactory
[`SessionContext::anonymous`]: crate::core::settings::session::SessionContext::anonymous

## `pub(crate) const LANGUAGES_CACHE_KEY: &str = "i18n:v1:langs";`

=== The key space, and when to retire it ======================================

Two keys, each holding the serialized wire body of the endpoint that owns it (§5). The `i18n:`
prefix cannot collide with the rate limiter's `rl:` / `rlf:` / `rlg:` / `rlp:` families for any
input `LanguageCode` admits, because the validated charset excludes `:` entirely and the prefix
is a literal.

**Bump the `v1` segment when the response shape of either endpoint changes.** Cached bytes are
shaped like the response, so a deploy that changes the shape keeps serving the old shape until
every live entry expires; bumping retires the whole old key space at once and costs one literal
(§5, §15). It is a convention, not a compile-time guarantee — nothing here can detect that
`LanguageSummary` gained a field — which is exactly why the reminder is at the keys rather than
in a commit message. A bump also makes every live entry a *malformed* entry for the new binary,
which `cached_body` already treats as a miss.

**The variable part goes last, and that is load-bearing rather than tidy.** `namespace_of` in
`src/utilities/redis/operations.rs` redacts everything after a key's final `:` before either primitive logs,
so `i18n:v1:res:{code}` is the shape in which the one segment a visitor influences is the one
segment that can never reach a log line (security §2 [HARD]). A key builder that put the code
anywhere but last would break that silently.

`pub(crate)` rather than private because the **writer of the `languages` table is in another
module**: `ReferenceDataService`'s four language methods each invalidate this key
(reference-data-crud technical-spec §7). Sharing the literal rather than repeating it is the
point — a `v1` bump made here while a copy in `services/general/reference_data.rs` kept the old segment
would leave every write forgetting a key nobody reads, with no error anywhere and a full TTL of
staleness as the only symptom. Same argument as [`RESOURCE_CACHE_TTL`]'s second consumer.

## `pub(crate) const RESOURCE_CACHE_TTL: Duration = Duration::from_secs(300);`

A **constant, not a setting**, and that was §14 decision 4 rather than an omission: with no
writer in this slice the TTL bounded exactly one thing — how long a hand-edited row stays
invisible — and nobody tunes that before an editing surface exists. That doc named the write
path as the trigger for promoting it to `Settings`, and the write path has now arrived
(reference-data-crud technical-spec §6): the TTL is a backstop against a missed invalidation
rather than the primary freshness mechanism. It is still a constant, because
reference-data-crud §18 open question 9 answers the promotion question separately — the
trigger it names is an environment that needs a *different* value, and none does yet. The two
documents disagreed about what the trigger was; this comment is the reconciliation, and the
handoff carries it.

`pub(crate)` rather than private because it now has a **second consumer**: the lookup category
read caches its body for the same lifetime (reference-data-crud §5, "the same TTL constant the
resource read uses"). One constant rather than two equal literals, so a tuning edit cannot
move one cache and leave the other.

300 seconds is §16 open question 6's provisional answer, and it is openly arbitrary: short
enough that a hand-edited row appears within a coffee break, long enough that the cache does
its job. There is no sliding expiry — [`RedisHandle::cached_put`] issues a plain `SET … EX`,
so a read never extends a lifetime and a cached body is at most this old, which is the only
staleness bound the slice has (§15).

## `const LANGUAGES_READ: &str = "languages";`

A static label rather than the key, because the two primitives already log *where* a failure
happened via their own redacting `namespace_of` and nothing here should be a second, unguarded
way for a key to reach a log line. Shared by the get and the put path of one read so the two
cannot drift into naming the same read differently.

## `pub(crate) fn resources_cache_key(code: &LanguageCode) -> String`

`code` is a [`LanguageCode`], so it is already validated and lowercased (§11) and this
function is unreachable from a raw path segment — which is the entire reason that type exists.
Two spellings of one tag produce one key, because construction lowercased them into one value.

The interpolated code is the **final** segment; see the note above these builders for why that
is a property and not a layout choice.

`pub(crate)` for [`LANGUAGES_CACHE_KEY`]'s reason and one sharper one: retiring a language has
to forget *this* key as well as the list (reference-data-crud technical-spec §7), and that
forget happens in `services/general/reference_data.rs`. A second copy of this format string there is a
copy that can drift from the one the read uses, and the failure mode of that drift is precisely
the bug the invalidation exists to abolish — a retired language's catalogue served from cache
for a full TTL.

## `struct KeyRow`

The id is here because it is what the fold matches on, and it never crosses the wire (the
response map is keyed by `key`, §9). `FromQueryResult` matches fields to columns **by name**,
so both field names are `resource_keys` column names spelled exactly.

It does not narrow the emitted `SELECT`: sea-orm 2.0's `into_model` — which `get_list_as`
calls — changes only what the rows are deserialized into. The statement fetches the table's
columns and this type keeps two of them, which is fine at this table's shape.

## `struct ValueRow`

No `language_id`, because the read filters by it and every row therefore carries the same one.
Field names are `resource_values` column names, for the reason [`KeyRow`]'s doc gives, and the
same `into_model` caveat applies.

## `pub struct LocalizationService`

Both are cheap clones of process-wide handles. No connection, no transaction, no settings —
the one tunable this service has is [`RESOURCE_CACHE_TTL`], and it is a constant (§14
decision 4).

## `impl LocalizationService`

### `pub fn new(db: RepositoryFactory, cache: RedisHandle) -> Self`

Synchronous and infallible, like [`UserService::new`](crate::services::general::user::UserService)
and [`RedisRateLimiter::new`](crate::services::general::rate_limit::RedisRateLimiter::new): there
is nothing to compose and nothing to validate, and a cache that is down at boot must not
stop the process from binding (§6, D19).

### `async fn cached_body<T: DeserializeOwned>(&self, key: &str, read: &'static str) -> Option<T>`

Three outcomes collapse into `None`, and that is the whole design: the key is absent, the
cache could not be reached ([`RedisHandle::cached_get`] folds every Redis error itself,
§6), or the body is there and does not parse into `T`. The caller's response to all three
is identical — read the source of truth — so handing it a way to tell them apart would be
handing it a decision it has no use for and could get wrong.

The parse failure is the one this method adds, and it fails **open** for the same reason
the primitives do. A body written by an earlier shape of the response (a `v1` segment that
should have been bumped, §5) or a truncated write must not turn a serveable request into a
500: the database still has the answer, and the entry expires on its own. One `WARN`,
because an operator seeing it after a deploy is being told exactly what happened.

`read` is a static label, never the key and never the body: the body is a whole serialized
response and the key's final segment is caller-influenced (see the key builders above).
`serde_json::Error`'s `Display` carries a line and column, not the input.

### `async fn put_body<T: Serialize>(&self, key: &str, body: &T, read: &'static str)`

Returns `()` because there is nothing a caller could do with a failed cache write except
serve the answer it already holds; the cost of a lost put is one rebuilt response on the
next request, which is the cost of a miss (§6). [`RedisHandle::cached_put`] swallows and
logs the store's own failures.

The serialization arm exists only to keep CLAUDE rule 1 honest. Neither body this is
called with can fail to serialize — a `Vec` of four-field structs and a `BTreeMap<String,
String>`, no non-string map keys and no floats — but `to_string` returns a `Result`, and
asserting an invariant with a panicking unwrap on a handler-reachable path is forbidden
however unreachable that path looks. So the impossible case degrades to "this response was
not cached", which is a miss.

## `impl ILocalizationService for LocalizationService`

### `async fn languages(&self) -> Result<Vec<LanguageSummary>, AppError>`

> `if let Some(cached) = self`

Read-through: the cached body is the response body, so a hit is a parse and no query
(§5). A malformed or unreachable entry is a miss — `cached_body` folds both.

> `let session = SessionContext::anonymous();`

Stamps nothing — there is no write here. It exists because `repository` takes one, and
what it carries into the read is D16's soft-delete filter (§8).

> `let languages = self`

One read (§4). `order_asc` takes a **typed column**, so no client string is anywhere
near `ORDER BY` and CLAUDE rule 8 is satisfied vacuously — the endpoint accepts no
`sortingColumn`, and `language` declares no `sortable:` allowlist to admit one (§2, §9).
`code` ascending needs no tie-breaker: it is unique among live rows
(`ux_languages_code`).

Unpaged, and no `is_deleted` condition: the repository excludes retired rows from every
read (D16, CLAUDE rule 5). An empty `Vec` is a correct answer for a system with no
content, not a 404 (§14 decision 8, and the trait doc).

### `async fn resources(&self, code: &LanguageCode) -> Result<BTreeMap<String, String>, AppError>`

> `if let Some(cached) = self`

**A hit short-circuits the 404**, deliberately: the language is not resolved at all, so
a language soft-deleted mid-TTL keeps being served until this entry expires. Accepted
rather than overlooked — this slice has no write path, so there is nothing in the
process that could invalidate, and adding an invalidation seam with no caller would fix
its shape before the writer whose questions decide that shape exists (§16 open question
1). **The reference-data CRUD slice owns invalidation** and inherits this bound with it.

That obligation is now discharged: `ReferenceDataService::delete_language` forgets this
key alongside `LANGUAGES_CACHE_KEY` (reference-data-crud technical-spec §7), which is why
`resources_cache_key` is `pub(crate)`. The bound that survives is the ordinary one — a
catalogue is at most `RESOURCE_CACHE_TTL` old — plus the fail-open residue: a delete that
commits and then cannot reach Redis leaves this entry until it expires.

Also note what is *not* here: a 404 is never cached. Negative caching is §15's named
cheap fix if the miss-storm exposure bites, and it is not taken now.

> `let language = self`

Read 1 of 3 — resolve the code (§4). `code` is already lowercased by `LanguageCode`
and `ck_languages_code_lowercase` guarantees the stored side is too, so this is a plain
equality the `ux_languages_code` index answers; wrapping the column in `lower()` would
give up that index.

`None` is [`AppError::NotFound`], and an unknown code is **indistinguishable** from a
soft-deleted language because D16's filter makes both the same zero-row read. No
`is_deleted` condition here or below (CLAUDE rule 5).

> `let keys = self`

Read 2 of 3 — every live key, unfiltered beyond the repository's own predicate. This is
the read whose *absences* remove retired identifiers from every language's catalogue.

> `let values = self`

Read 3 of 3 — every live value for the language just resolved. Served by
`ux_resource_values_language_key`, whose leading column is `language_id` and whose
predicate is this read's predicate, so the uniqueness index is also the access path.

No order at all: the fold below produces a `BTreeMap`, whose own ordering is what makes
two responses byte-identical (§9), so the order the database returns these rows in is
not observable in the response.

## `fn join_catalogue(keys: Vec<KeyRow>, values: Vec<ValueRow>) -> BTreeMap<String, String>`

**Do not collapse the three reads into one joined statement.** The instinct is right about the
round trips and wrong about the semantics: `Repository::filtered_select` applies D16's
soft-delete predicate to `E` alone and **not** to the tables `E` is joined to, so a single
`SELECT` over `resource_values` joined to `resource_keys` returns rows whose key is retired —
and closing that would take a hand-written `is_deleted` on the joined table, which CLAUDE rule
5 and code-style §7 \[HARD\] forbid. `tests/i18n_repository.rs`'s
`a_single_joined_read_still_returns_a_retired_keys_string` runs that exact statement and
asserts it still serves the retired key's string; case 11 beside it asserts this shape does
not. The failure mode being avoided is text that keeps being served, not an error (§14
decision 2, §15).

So the drop below is the mechanism, in one `filter_map`: a value whose `resource_key_id` is
absent from `keys` has no live partner and does not reach the map. Nothing else expresses
"this identifier is retired", and nothing needs to.

A key with **no** value is simply absent from the result — never present with an empty string,
which would be a translation that says nothing rather than a translation that is missing, and
which the client cannot tell from real content. `resource_values.value` is `NOT NULL` for the
same reason: a missing translation is a missing row, with exactly one representation.

A free function taking both read results, so the fold is testable without a database — the
dropping is the invariant of the slice, and it should not only be provable through Postgres.

> `let identifiers: HashMap<i64, String> = keys`

A `HashMap` for the lookup because its order is not observable — only the returned map's
is, and that one is a `BTreeMap` so two builds of one catalogue serialize byte-identically
(§9).

> `identifiers`

`get` and a clone rather than `remove`, which would avoid the clone: `remove` is
correct only while at most one live value per key per language holds, and although
`ux_resource_values_language_key` does enforce exactly that, it would make this
fold's behaviour under a violated invariant "silently drop the second row" instead
of "last one wins". The clone is a short identifier and buys a total function.

## `mod tests;`

### `fn key_row(resource_key_id: i64, key: &str) -> KeyRow`

The service's own behavioural tests — a miss populating the cache, an unreachable cache
still answering, the `WARN` — are a separate box (tasks.md's Tests section) and need a
real store. What is pinned here is what is **pure**: the key literals, and the fold. Both
would otherwise only ever be checked indirectly, through a response body.

### `fn the_language_list_key_is_the_exact_literal_the_spec_names()`

--- the key builders: exact literals, and the code last -------------------------

> `assert_eq!(LANGUAGES_CACHE_KEY, "i18n:v1:langs");`

§5's table, as a literal. Changing it silently orphans every live entry until its TTL
runs out — which is the *intended* effect of a deliberate `v1` bump and an accident
otherwise, so the literal is pinned and a bump is an edit to this assertion.

### `fn two_spellings_of_one_code_address_one_cache_entry()`

> `assert_eq!(`

`LanguageCode` lowercases at construction, so the case-insensitive matching §11
promises costs one entry per language rather than one per casing a caller tries.

### `fn the_variable_segment_of_the_catalogue_key_is_the_last_one()`

> `let code = parsed("pt-BR");`

The property `namespace_of` in `src/utilities/redis/operations.rs` depends on: it redacts everything
after a key's final `:` before either primitive logs, so the caller-influenced segment
must be the final one or an unauthenticated visitor gains a way to write into a log
line (security §2 [HARD]). Asserted as the split rather than as a literal, so a builder
that appended anything after the code fails here.

### `fn the_two_key_spaces_cannot_collide_with_each_other_or_with_the_limiters()`

> `let catalogue = resources_cache_key(&parsed("en"));`

The language-list key is not a prefix of any catalogue key and vice versa, and neither
reaches the rate limiter's families (§5). The `i18n:` prefix is a literal and the only
caller-shaped part is a `LanguageCode`, whose charset excludes `:` entirely (§11), so
this holds by construction — pinned because it is the property the whole newtype exists
to buy.

### `fn the_cache_lifetime_is_at_least_one_second()`

> `assert!(RESOURCE_CACHE_TTL >= Duration::from_secs(1));`

Not a restatement of the constant: `cached_put` floors its `SET … EX` at one second
because Redis rejects `EX 0`, so a sub-second `Duration` here would be a lifetime the
store silently rounds up — a documented staleness bound (§15) that the code does not
actually hold. 300 is §16 open question 6's provisional answer and is meant to be
tuned; anything under a second is a mistake.

### `fn a_value_whose_key_is_not_live_is_dropped()`

--- the fold: what is dropped, what is absent, and the empty cases --------------

> `let catalogue = join_catalogue(`

The invariant of the slice (§4, §15). Key 1 is live and key 2 is not in the live set —
exactly what read 2 returns after `GENERAL_CANCEL` is soft-deleted while its value row
is still live. The retired key's text must not reach the map.

### `fn a_key_with_no_value_is_absent_rather_than_empty()`

> `let catalogue = join_catalogue(`

A translated string that does not exist is a missing entry, not an empty one — a client
can tell "no translation" from "" only if the former is absent, and an empty string is
indistinguishable from real content that happens to be blank.

### `fn every_live_key_with_a_value_is_present_in_key_order()`

> `let catalogue = join_catalogue(`

The ordinary case, and the ordering that makes two responses byte-identical (§9): the
map's iteration order is its keys', whatever order the rows arrived in.

### `fn a_language_with_no_values_folds_to_an_empty_map()`

> `let catalogue = join_catalogue(`

The empty map is a **200**, not the 404 (the trait doc pins the distinction): it means
"this language is live and has no content yet". Nothing in the fold can produce a
not-found, which is what keeps the two answers apart structurally.

### `fn no_live_keys_drops_every_value()`

> `let catalogue = join_catalogue(`

The degenerate end of the drop rule: with every identifier retired, no value has a
partner, so a language with a full set of value rows serves nothing.

### `fn a_language_list_body_round_trips_through_the_cache_shape()`

--- the cache round trip the wire types have to survive -------------------------

> `let served = vec![`

Why `LanguageSummary` derives `Deserialize` at all: §5 caches the **serialized wire
body**, so a hit hands `languages()` a JSON string it must parse back. This is that
round trip, at the same types and through the same serializer, so dropping the derive —
or renaming a wire field on one side only — fails here rather than in a cached-hit path
that quietly starts missing forever.

### `fn a_catalogue_body_round_trips_through_the_cache_shape()`

> `let served = join_catalogue(`

The same property for the other endpoint, whose body has no DTO at all (§9). It needs
no derive of ours — `BTreeMap<String, String>` is `Deserialize` already — but the
parse target is what `cached_body` is instantiated at, so the round trip is pinned
beside its sibling.

### `fn a_body_from_another_shape_does_not_parse_into_the_current_one()`

> `assert!(serde_json::from_str::<Vec<LanguageSummary>>(r#"[{"code":"en"}]"#).is_err());`

The malformed-entry case, at the parse rather than through the handle: a body left by a
previous response shape (or a truncated write) is an `Err`, which `cached_body` folds
into a miss and one `WARN`. Pinned so the fall-through is known to have something to
catch — if this parsed, a stale entry would be served as a current one.
