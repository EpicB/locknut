# `src/core/services/general/localization.rs`

## `pub trait ILocalizationService: Send + Sync`

**One trait with two methods, not one per table** (§14 decision 5). The reference splits
`ILanguageService` from `IResourceValueService`; this does not. Two reads over three tables
that are never used apart are one capability, and a second contract would mean a second
`AppState` field, a second mock, and a second `FromRef` impl expressing a boundary nobody
can point at. D15's interface-per-service is a rule about services, not about tables. The
triggers for splitting are named in that decision: a consumer that needs one method without
the other, or a write path whose authorization differs per table — "read is public, write is
admin" is a real reason to split a trait, so the reference-data CRUD slice should re-ask the
question when it adds writers.

### Neither method takes a `SessionContext`

This is [`IAuthService`]'s exception, not [`IUserService`]'s pattern, and the two differ on
something worth being exact about.

Both endpoints are **public**: §12 mounts them in `startup::build`'s public list rather than
inside `guarded(…)`, because the SPA has to render its login screen in the visitor's
language and a visitor at the login screen has no credential by construction. So there is
no `CurrentUser` on either route, and therefore nothing for a handler to derive a session
from — which is precisely why the [`IUserService`] shape (session threaded down from
`CurrentUser::session()`) cannot apply here.

The [`IAuthService`] shape does apply: arrive unauthenticated, take no session argument,
build one internally. What differs is *what the internal session is for*. `IAuthService`
builds one because it **writes** and something has to be stamped — `anonymous()` for the
self-registration insert, `for_actor(user_id)` for the rows written once the account is
known (auth technical-spec §9). This trait never writes at all, so the
`SessionContext::anonymous()` its impl constructs stamps nothing: it is there only because
`RepositoryFactory::repository` takes one, and what it carries into these reads is D16's
soft-delete filter rather than an author. CLAUDE rule 6 is satisfied here by there being
no audit column in reach of either method to set.

### The return types are the wire's types, on purpose

§5 caches the **serialized response body** rather than the rows behind it, so the shape
this contract hands back and the shape that reaches the client are deliberately one shape:
a cached entry and a freshly-built answer have to be comparable byte for byte for the cache
to be verifiable at all (§17). Hence [`resources`](ILocalizationService::resources)
answering a `BTreeMap` and not a `HashMap` — ordered, so two builds of one catalogue
serialize identically — and hence [`languages`](ILocalizationService::languages) answering
[`LanguageSummary`] itself, a type from `dtos/`, rather than a domain twin with a `From`.
That inward-pointing edge diverges from the [`IssuedTokens`] precedent in `auth.rs`; the argument
for it is made once, in `src/core/dtos/localization.rs`'s module doc, and is not restated here.

The impl (`src/services/general/localization.rs`) holds a `RepositoryFactory` **and** a
`RedisHandle`. That is not a CLAUDE rule 7 problem — the rule forbids a
`DatabaseConnection` or a `DatabaseTransaction`, and `RateLimitService` is the standing
precedent for a service holding the cache handle — and none of it appears on the contract,
so a handler test mocks this trait and touches neither Postgres nor Redis (D15). Note what
the contract consequently *cannot* say: a cache fault is not an error here and cannot
become one, because §6's read-through primitives return `Option`/`()` with no `Err` to
propagate. No method below documents a cache failure, and `AppError` gains no `Cache`
variant (D21).

### `async fn languages(&self) -> Result<Vec<LanguageSummary>, AppError>;`

Takes no arguments because the route takes no query parameters — not `pageIndex`, not
`searchKeyword`, and above all not `sortingColumn`, which is the dynamic-sort surface
D14 replaced with the per-entity allowlist (§14 decision 3). The order is the
**server's**, fixed at `code` ascending: it is stable without a tie-breaker because
`code` is unique among live rows (`ux_languages_code`), and it is expressed through
`QueryOptions::order_asc`, which takes a typed column and never a client string, so
CLAUDE rule 8 is satisfied vacuously (§2).

Soft-deleted languages are absent because the repository excludes them from every read
(D16); the impl writes no `is_deleted` condition to make that happen (CLAUDE rule 5).

**An empty `Vec` is a correct answer and not a failure.** Nothing seeds these tables
(§14 decision 8), so a freshly migrated database answers `[]` with a 200 — a handler
must not turn emptiness into a 404, and §16 open question 3 flags that this may read as
broken to someone who has not been told.

### `async fn resources(&self, code: &LanguageCode) -> Result<BTreeMap<String, String>, AppError>;`

`code` is a [`LanguageCode`] and not a `&str` because §11's boundary validation has to
**travel**: the lowercased code is interpolated into the `i18n:v1:res:{code}` cache
key, and a path segment still carrying a `:` could address a key space this service
does not own. Holding the newtype *is* the proof the check ran, so this method is not
callable with an unvalidated string, and [`AppError::Validation`] therefore cannot
originate below this line — it is the handler's answer, produced before the call
(code-style §12 \[HARD\], and Amendment 1 to the spec for why that rejection is a 422).

**A language that exists with no strings answers an empty map, which is not the 404.**
`{}` with 200 means "this language is live and has no content yet"; the 404 means "no
such live language". §17 pins the two apart.

Two properties the impl takes from the mechanism rather than from conditions of its own
(§4). A soft-deleted language is indistinguishable from one that never existed, because
D16's filter makes both the same zero-row read. And **a soft-deleted key removes its
strings from every language's catalogue**, because the three-read shape joins values
against the live keys in memory and a value with no live partner is dropped. The second
is the fragile one: collapsing those reads into a single joined statement would break
it *silently* — the repository filters `E`, not the tables `E` is joined to — and the
symptom would be a retired string that keeps being served rather than an error, which
is why §17 asserts it directly (§14 decision 2, §15).

Deliberately unpaged, because a page of a catalogue is not a catalogue (§4). The body
therefore grows with the content and has no ceiling in the code; §15 states that.

## `mod tests;`

### `async fn a_mocked_catalogue_read_sees_the_validated_code_in_its_predicate()`

> `let mut localization = MockILocalizationService::new();`

`&LanguageCode` is the first non-`Copy` domain type to appear in a contract here, and
what this pins is that `automock` generates a `withf` which *sees* it. The handler
unit in a later box asserts that the code reaching the service is the lowercased one
technical-spec §11 produced and not the raw path segment, and that assertion is only
expressible if the predicate is handed the argument.

The returned map is deliberately not what is under test: a `withf` miss panics inside
the call and `times(1)` is verified when the mock drops, so the predicate and the
count are the assertions.
