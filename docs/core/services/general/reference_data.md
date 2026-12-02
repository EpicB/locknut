# `src/core/services/general/reference_data.rs`

## `pub trait IReferenceDataService: Send + Sync`

**Complete.** §10's table has twelve methods — four for lookups, four for languages, four for
resource keys — and all twelve are below.

### Why a new trait rather than more methods on [`ILocalizationService`]

That trait's doc asks this slice to re-ask the "read is public, write is admin" question when
it adds writers, and §16 decision 7 is the answer: the writers go on a new contract.
[`ILocalizationService`] documents that its methods take no [`SessionContext`] *because* they
are public reads with nothing to stamp, and hanging an administrator write off it would falsify
that sentence rather than extend it.

Rejected in the same decision: a trait per authorization posture — a public-read trait, an
i18n-admin trait, a lookup-admin trait. The compile-time property that split would buy, that a
public handler cannot reach an administrator operation, is already bought by the
[`AdminActor`] parameter at zero structural cost, and each of the three would be an interface
with one implementation and one caller (D15 is a rule about services, not about tables).

### The `&AdminActor` parameter is the authorization, not a session in disguise

This is the second of §16 decision 8's two enforcement points, and the two are not redundant.
The `require_role` layer protects a *route*; this parameter protects an *operation*, which is
what security §4 \[HARD\] means by "next to the data access, not only in a route guard". An
[`AdminActor`] is only constructible through
[`AdminActor::elevate`](crate::web::middlewares::current_user::AdminActor::elevate), which returns
[`AppError::Forbidden`] for a non-administrator, so **a method below is unreachable without
that check having run** — the proof is the type, and it cannot be forgotten in a handler the
way an `if` can. That is also why these methods take no separate [`SessionContext`]: the actor
carries one ([`AdminActor::session`](crate::web::middlewares::current_user::AdminActor::session)), so the
audit stamp and the authorization proof are one value and cannot disagree about who is acting.

[`lookups`](IReferenceDataService::lookups) takes no actor at all, because its route is public
(§13) — like the two i18n reads, it is what the SPA calls to render a dropdown before anyone
has signed in.

### The return types are the wire's types, for the reason the i18n trait gives

§5 caches the **serialized response body** of the category read, so the shape this contract
hands back and the shape that reaches the client are one shape. Hence
[`LookupSummary`] here rather than a domain twin with a `From`; the argument is
[`ILocalizationService`]'s and is not restated. What differs is that this DTO carries the row's
id, because a lookup's `code` is editable and so cannot be its address (§16 decisions 4 and 5)
— `src/core/dtos/lookup.rs` has that argument.

The language writes hand back [`LanguageSummary`] — **the same type
[`languages`](ILocalizationService::languages) reads**, not a writer's twin of it. A create's
response and the next list's elements are then the same four fields by construction, and a
field added to one is added to both. That is also why `isDefault` is on the response of a
create that can never set it: the field belongs to the language, not to the operation.

The impl (`src/services/general/reference_data.rs`) holds a `RepositoryFactory` **and** a
`RedisHandle`, which is not a CLAUDE rule 7 problem for the reason
[`ILocalizationService`]'s doc states. None of it appears here, so a handler test mocks this
trait and touches neither Postgres nor Redis (D15). And note again what the contract therefore
*cannot* say: a failed cache invalidation is not an error and cannot become one (§8, D37,
D21). No method below documents a cache failure.

### `async fn lookups(&self, category: &LookupType) -> Result<Vec<LookupSummary>, AppError>;`

`category` is a [`LookupType`] and not a `&str` for the reason `&LanguageCode` is not one:
the validated value is interpolated into the `lookup:v1:{type}` cache key, and a path
segment still carrying a `:` could address a key space this service does not own. Holding
the newtype *is* the proof the check ran, so [`AppError::Validation`] cannot originate
below this line — it is the handler's answer, produced before the call (security §5 \[HARD\],
and the i18n Amendment 1 for why that rejection is a 422).

**An unknown category answers an empty array with a 200, not a 404**, and that is the one
place this read deliberately differs from
[`resources`](ILocalizationService::resources). A category is a *filter*, not a row: there
is no table of legal categories to check a name against, and inventing one was rejected
(§16 decision 1). So the absence of a 404 here is not an oversight — a language *is* a row
and its absence is a 404; a category is a predicate and its emptiness is an answer.

The empty answer **is cached**, unlike the i18n 404. It is a legitimate response rather
than an error, so there is nothing dangerous about holding it — and the alternative is that
the empty case pays for Postgres on every request forever. The consequence is an obligation
on the writers: creating the first entry in a category has to forget that category's key
like any other write (§7), or the first entry is invisible for a full TTL, which is the
sharpest form of the bug this slice exists to fix.

The order is the **server's**, fixed at `name` then `lookup_id` ascending and expressed
through `QueryOptions::order_asc`, which takes a typed column and never a client string
(CLAUDE rule 8, satisfied vacuously — the endpoint accepts no `sortingColumn` and `lookup`
declares no `sortable:` allowlist to admit one). The secondary key is not decoration:
`name` is not unique, so without it two entries sharing a name come back in an unspecified
order and §19's snapshot would be flaky rather than protective.

Soft-deleted entries are absent because the repository excludes them from every read (D16);
the impl writes no `is_deleted` condition to make that happen (CLAUDE rule 5).

### `async fn create_lookup(`

`code` and `name` arrive as `&str` because they are already bounded and, for `code`,
already lower-cased by the boundary (§12) — the scalar shape matches
[`IAuthService::register`]'s rather than inventing an input struct per operation (§10).
**The lower-casing is the handler's duty, not this method's**: `ck_lookups_code_lowercase`
is a check constraint, so an upper-case `code` reaching here is a 500 rather than a 422.

`category` is written **once, here**, and never again: `lookup_type` is immutable (§16
decision 4), which is what keeps one write to one cache key ([`update_lookup`](Self::update_lookup) cannot move
a row between categories, so it cannot need to forget two).

A colliding `code` within the live category is an [`AppError::Conflict`] produced by
translating the database's refusal — **there is no pre-check** (§16 decision 6). Two
consequences worth knowing at the call site: reusing a *retired* row's code succeeds,
because `ux_lookups_type_code` is partial over live rows only; and the variant carries no
payload, so no constraint name reaches the body.

### `async fn update_lookup(`

By id and not by `(category, code)`, because `code` is exactly what this method changes —
an address that the operation mutates is not an address (§16 decision 5).

**`lookup_type` is not a parameter and cannot be changed** (§16 decision 4). A rename of a
category is a retire plus a create. The impl enforces it by omitting the column from the
active model it hands `Repository::update`, and that omission is the whole enforcement —
the entity module doc says so, and §19 has the test that would catch its loss.

An id that names no live row is [`AppError::NotFound`], and a **soft-deleted** row is
indistinguishable from one that never existed, because D16's filter makes both the same
zero-row read (CLAUDE rule 5 — no hand-written condition produces that).

### `async fn delete_lookup(&self, actor: &AdminActor, id: i64) -> Result<(), AppError>;`

A **soft** delete: the row keeps its id and stops being read (D16). Nothing is ever hard
deleted here, which is what makes the code reusable afterwards — the partial unique index
covers live rows only, so a retired `pt` does not stop a new `pt`.

Returns `()` and not the retired row: the endpoint is a 204, and a body describing
something that no longer exists is a thing a client would have to be told to ignore.

### `async fn create_language(`

**The new language is never the default, whatever the request said** (§16 decision 3).
`isDefault` is absent from the create body and there is no parameter for it here, so the
only way to make a language the default is
[`set_default_language`](IReferenceDataService::set_default_language) — one operation, one
transaction, one invariant to hold. Admitting it as a flag would mean a create had to clear
whichever language currently holds it, which is the set-default operation wearing a
creation's name and would break `ux_languages_single_default` for anyone who forgot.

`code` is a [`LanguageCode`] rather than a `&str` — unlike
[`create_lookup`](IReferenceDataService::create_lookup)'s code, which is a plain string.
The asymmetry is not an inconsistency: a language's code is a **cache-key segment**
(`i18n:v1:res:{code}`) and an address, so it goes through the validator that guarantees it
carries no `:`; a lookup's code is neither. Holding the newtype *is* the proof the check
ran, so [`AppError::Validation`] cannot originate below this line (security §5 \[HARD\]).

`name` arrives already bounded by the boundary; `is_rtl` is the writing direction, a plain
`bool` because there are two of them and an enum over `Ltr`/`Rtl` would be a `bool` with
ceremony.

A colliding code is an [`AppError::Conflict`] translated from `ux_languages_code` —
**there is no pre-check** (§16 decision 6). As with lookups, reusing a *retired*
language's code succeeds, because that index is partial over live rows.

### `async fn update_language(`

By `code` and not by id, the mirror image of [`update_lookup`](Self::update_lookup)'s choice and for the same
reason read the other way: `code` is **not** what this method changes, so it is a stable
address (§16 decisions 4 and 5). `code` is immutable — a language whose tag was wrong is a
retire plus a create — and that is enforced in the impl by omitting the column from the
active model, exactly as `lookup_type`'s immutability is.

That immutability is load-bearing beyond tidiness: the code is a cache-key segment, so an
editable code would mean an edit had to forget the old catalogue key and the new one, and a
client holding the old address would be holding a 404.

**`is_default` is not a parameter either**, for [`create_language`](Self::create_language)'s reason: the flag
moves only through [`set_default_language`](Self::set_default_language).

### `async fn delete_language(`

A **soft** delete, like every delete here: the row keeps its id and stops being read (D16),
so its code is reusable afterwards.

**Its translations are left alone** — no cascade, and that is the decision rather than an
omission (§6). The resource values for a retired language become unreachable rather than
deleted, because the catalogue read resolves the language first and a retired language is a
404 before any value is touched. Two things follow: undoing a retire (a `is_deleted = false`
by hand today) restores the translations with it, and the rows do consume space no query
will ever return. The first is worth more than the second costs.

Retiring the **default** language is permitted and leaves the process with no default.
`ux_languages_single_default` is partial over live rows, so nothing refuses it; the spec
names no rule against it either (§18 — this is reported as a gap, not decided here).

### `async fn set_default_language(`

**Both writes in one transaction, and in that order.** `ux_languages_single_default` is an
immediate partial unique index over live rows, so setting the new default before clearing
the old one fails *inside* the transaction — the constraint is checked per statement, not
at commit. The order is therefore forced by the schema rather than chosen, and D17's unit
of work is what makes the intermediate state — a moment with **no** default — invisible to
every other connection.

**Idempotent.** Nominating the language that is already the default is a success that
writes nothing, and therefore invalidates nothing: there is no new state for a cached body
to be stale against. A caller cannot tell the no-op from the transition, which is what
makes a double-submitted form harmless.

Returns `()`: the endpoint is a 204, and the one field that changed is a property of two
rows rather than of the one the caller named.

### `async fn list_resource_keys<'s>(`

The only read from which the editing surface can be driven, and the **first paged read in
the application**. Returns a [`DataTable`] rather than a
[`Page`](crate::core::dtos::page::Page): the wrapper is the wire's type and the conversion belongs
at the handler, so `persistence/` stays ignorant of the wire and this contract stays symmetrical
with `Repository::get_data_table`, which is what actually produced the pair.

**`page_size` is clamped, never rejected** — to `MAX_PAGE_SIZE`
(200) by `QueryOptions::page`, security §5 \[HARD\]. A caller asking for ten thousand rows
gets two hundred and a 200, not a 422: the bound exists to protect the server, and refusing
the request would teach a client to retry it. `page_index` is a zero-based page number, and
a page past the end is an empty `data` with a truthful `total_count`, not a 404.

`search`, when present, is a **substring** match against `resource_keys.key`. It is
bounded at 128 characters by the boundary (§12) and its `\`, `%` and `_` are escaped by the
impl under an explicit `ESCAPE` clause (security §6 \[HARD\]) — so a term containing `%`
matches a literal percent sign and does not match everything. The escaping is the impl's,
verified rather than assumed of the ORM; §19 pins it.

**The order is the server's and fixed**: `key` ascending, through
`QueryOptions::order_asc`, which takes a typed column. There is no `sortingColumn`
parameter here and `resource_key` declares no `sortable:` allowlist to admit one, so CLAUDE
rule 8 is satisfied by there being no client string to allowlist. No secondary key is
needed: `ux_resource_keys_key` makes `key` unique among live rows, so the order is total.

**Not cached** (§5), which is the one place this read differs in posture from every other
read on this trait. Its whole purpose is to show the current state to somebody about to
change it, and a cached editing screen is a cache read stale by exactly the person who
cannot tolerate it. Nothing here invalidates anything, and nothing invalidates this.

`total_count` is the number of keys **matching `search`**, counted before paging, so a
pager can be rendered from it and the page length. Each element's `values` map is keyed by
language code and holds only live translations in live languages — a value whose language
has been retired is absent, by the same mechanism that makes a retired key absent from the
public catalogue.

### `async fn create_resource_key(`

**The key and its strings arrive together, deliberately.** The alternative — create the key,
then add values — publishes an identifier with no text behind it to every client of
`GET /api/resources/{lang}` for as long as it takes the second request to land. The
reference's `AddResource { Key, ICollection<AddResourceValues> }` gets this right and is
adopted almost as-is (§12).

**Every code in `translations` is resolved to a live language before the first write**, so
a body naming one good code and one unknown one writes *nothing* — not the key, not the
other value. That is the whole reason this is a [`UnitOfWork`](crate::infrastructure::persistence::UnitOfWork) (D17)
rather than an `add` followed by an `add_range`: two independent durable writes would leave
a bare key behind on the failure, and nothing in the type system would have said so.

`key` is a `&str`, bounded 1..=128 by the boundary and **never lower-cased** — it is matched
by exact equality against a literal in the SPA's source, so folding its case would be
silently breaking a lookup (§12, and the entity module doc). A mis-spelled key is a retire
plus a create, not an edit; that is why there is no method to rename one.

`translations` may be empty, and that is a legitimate key with no text yet. Its language
half is a [`Translation`] carrying a [`LanguageCode`] rather than a `String` for the reason
that type's module states: §7 interpolates each code into `i18n:v1:res:{code}` when this
write invalidates, so possessing the newtype is the proof the validator ran.

Invalidates `i18n:v1:res:{code}` for **every code in the body**, after the commit and
awaited (§7, §8). Not `i18n:v1:langs`: no language changed.

### `async fn replace_resource_values(`

**A replace, not a merge**: the submitted set becomes the key's live set exactly. A language
present before and absent from the body has its value retired — which is the only way to
remove a translation, and the reason an empty `translations` is meaningful rather than a
no-op.

**Update in place, never delete-then-insert.** A row that already exists for a language is
`update`d; only a language with no live row is `add`ed. Deleting and re-inserting would put
two statements against `ux_resource_values_language_key` inside one transaction, in an order
the index checks immediately — the same trap
[`set_default_language`](IReferenceDataService::set_default_language) documents, and it is
avoided here by never producing the contended pair at all.

As with [`create_resource_key`](IReferenceDataService::create_resource_key), **every code
is resolved before the first write**, so an unknown code leaves the key exactly as it was.

The `id` addresses the key rather than its spelling, because a key is arbitrary text
including characters with no business in a path segment (§14, §16 decision 5).

Invalidates `i18n:v1:res:{code}` for the **union** of the codes in the body and the codes
that had a live value *before* the call (§7) — computed inside the transaction, forgotten
after the commit, and never on the rollback path. The union is the trap: a language dropped
from the submitted set is not in the body, and its catalogue is precisely the one that
changed.

### `async fn delete_resource_key(&self, actor: &AdminActor, id: i64) -> Result<(), AppError>;`

A **soft** delete of the key **only**. Its translations are left alone, exactly as
[`delete_language`](IReferenceDataService::delete_language) leaves a language's — that
method's doc carries the four-part argument, and it applies here unchanged. The values
become unreachable rather than deleted, because the catalogue read's in-memory join drops
every value whose key is not live.

**Invalidates `i18n:v1:res:{code}` for every live language** (§7). The request names no
language at all, and the key may have been translated into any of them — so the invalidation
is over the whole live set, and the live codes are read **from the repository, never from
the cached language list**. Invalidating on the basis of a cache is how one stale entry
becomes two: a `i18n:v1:langs` that is itself stale would omit exactly the language whose
catalogue most needs forgetting. `i18n:v1:langs` is not forgotten; no language changed.

The cost is one Redis round trip per live language, in a loop over the single-key forget.
A pipelined variant is worth adding when the live language count makes that measurable
(§7); until then it would be a primitive with one caller and a small N.

## `mod tests;`

### `async fn a_mocked_category_read_sees_the_validated_category_in_its_predicate()`

> `let mut reference_data = MockIReferenceDataService::new();`

The `&LanguageCode` test's sibling for the other validated newtype: what is pinned is
that `automock` generates a `withf` which *sees* the `&LookupType`, so the later handler
unit can assert that the category reaching the service is the lowercased one
`LookupType::parse` produced and not the raw path segment.

The empty `Vec` is deliberate rather than incidental: an unknown category answering
`[]` with a 200 is the contract (reference-data-crud §5), so the mock's canned answer is
the real one for that case.

### `async fn a_mocked_lookup_write_takes_an_admin_actor_and_can_refuse_with_a_conflict()`

> `let admin = AdminActor::elevate(&CurrentUser {`

Two properties in one test, because they are the same fact from two sides.

First: an administrator method is *unreachable* without an `AdminActor`, which is only
constructible through `elevate` — so this test cannot be written without performing the
authorization check, and neither can a handler (§16 decision 8). The `User` branch below
shows the refusal that stops the call from being made at all.

Second: `AppError::Conflict` mocks cleanly as the create path's collision answer, which
is what the handler unit in a later box needs to map to a 409 (§11).
