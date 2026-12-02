# `src/services/general/reference_data.rs`

**Complete.** All twelve of §10's methods live here — four for lookups, four for languages,
four for resource keys.

## Two reads and ten writes that invalidate what a third read caches

The cached read is [`ReferenceDataService::lookups`]: one cache key per category, holding the
serialized wire body, exactly as the two i18n reads do.
[`ReferenceDataService::list_resource_keys`] is the other read and is deliberately **not**
cached (§5) — its purpose is to show an administrator the state they are about to change, and a
cached editing screen is a cache read stale by exactly the person who cannot tolerate it. What
is new in this file is the other side — this is the **first service in the codebase that writes
to a table something else caches**, and every property of that seam is §8's rather than this
file's invention:

- **The forget happens after the commit, never before.** Invalidating first opens a window in
  which a concurrent reader misses, reads the *pre-commit* rows, and re-populates the cache
  with them — turning milliseconds of staleness into a full TTL of it, under exactly the load
  that makes it likely. Eight of the ten writes below are a **single statement**, so their own
  autocommit *is* the commit, and the forget that follows the awaited call is after it. That is
  also why they open no [`UnitOfWork`]: D17 is about making two writes atomic, and there are no
  two writes there. [`ReferenceDataService::set_default_language`] is the first exception and
  the first path in the slice where the distinction is live rather than vacuous — it writes two
  rows, so it opens a unit of work, and **its forget is after `save_changes()` returns, outside
  the `match` that commits or rolls back**. Inside the transaction the forget would run against
  rows a rollback might yet discard, and a concurrent reader could re-populate the cache from
  the pre-commit state — the exact window the ordering exists to close.
  [`ReferenceDataService::create_resource_key`] and
  [`ReferenceDataService::replace_resource_values`] are the other two, with the same shape; the
  replace additionally computes *which* keys to forget inside the transaction and forgets them
  outside it, so the union in §7's map is never derived from a state a rollback discarded.
- **The forget is awaited, never spawned.** An administrator who saves and reloads must see the
  change; a spawned task lets the response beat the invalidation, which reproduces the bug this
  slice exists to fix — intermittently, and only under load. The cost is one Redis round trip
  on an administrator-frequency path.
- **The forget fails open.** [`RedisHandle::cached_forget`] returns `()`, so a cache fault
  cannot become an `AppError` and `AppError::Cache` stays unneeded (D37, D21). The residue,
  stated: a write that commits and then fails to forget leaves that category stale until the
  TTL. Reporting an error instead would tell an administrator their save failed when it did
  not, and invite a retry that either duplicates or 409s.

## Collisions are the database's refusal, translated

[`map_unique_violation`] turns `SqlErr::UniqueConstraintViolation` into
[`AppError::Conflict`] and leaves every other `DbErr` a 500, so no constraint name reaches the
body — the shape `src/services/general/auth.rs` already established for registration. **There is no
pre-check** (§16 decision 6): a read-then-insert is check-then-act under concurrency, and costs
a second round trip in the common case where nothing collides. The index is the authority; the
translation is all this service adds. The reference does the opposite, and the divergence is
deliberate.

## What it holds, and the rules that are satisfied by construction

A [`RepositoryFactory`] and a [`RedisHandle`], cloned in at construction, which is synchronous
and infallible like every other service's. The handle is not a CLAUDE rule 7 problem — that
rule forbids a `DatabaseConnection` or a `DatabaseTransaction`, and the rate limiter and the
localization service are the standing precedents for holding the process cache handle.
Persistence is reached only through `Repository<E>`, so D16's soft-delete filter applies to
every read below and **no statement here names `is_deleted`** (CLAUDE rule 5, code-style §7
\[HARD\]) — which is also what makes an id naming a retired row a 404 with no condition written
to produce it. Nothing sets an audit column: `add` and `update` stamp them from the session the
[`AdminActor`] carries (CLAUDE rule 6).

[`RepositoryFactory`]: crate::infrastructure::persistence::RepositoryFactory

## `const LOOKUPS_READ: &str = "lookups";`

=== The key space, and when to retire it ======================================

Three keys are touched here, and **only one of them is this module's**. `LANGUAGES_CACHE_KEY`
and `resources_cache_key` are imported from `src/services/general/localization.rs`, which owns both the
reads that populate them and the literals that spell them, because a copy of a key literal is a
copy that can drift from the read it is supposed to invalidate — and the failure mode of that
drift is silent: every write forgets a key nobody reads, and the stale body serves out its full
TTL with no error anywhere. Importing makes a `v1` bump over there a bump over here for free
(§7).

One key is defined below: `lookup:v1:{type}`, holding the serialized wire body of the category
read (§7).
The `lookup:` prefix cannot collide with the localization service's `i18n:` family or the rate
limiter's `rl:` / `rlf:` / `rlg:` / `rlp:` families for any input `LookupType` admits, because
the validated charset excludes `:` entirely and the prefix is a literal.

**Bump the `v1` segment when the response shape of the category read changes.** Cached bytes are
shaped like the response, so a deploy that changes the shape keeps serving the old shape until
every live entry expires; bumping retires the whole old key space at once and costs one literal
(§5, §7). It is a convention, not a compile-time guarantee — nothing here can detect that
`LookupSummary` gained a field — which is exactly why the reminder is at the key builder rather
than in a commit message. A bump also makes every live entry a *malformed* entry for the new
binary, which `cached_body` already treats as a miss.

**The variable part goes last, and that is load-bearing rather than tidy.** `namespace_of` in
`src/utilities/redis/operations.rs` redacts everything after a key's final `:` before any of the three
primitives logs, so `lookup:v1:{type}` is the shape in which the one segment a visitor
influences is the one segment that can never reach a log line (security §2 [HARD]). A builder
that put the category anywhere but last would break that silently.

## `fn lookups_cache_key(category: &LookupType) -> String`

`category` is a [`LookupType`], so it is already validated and lowercased (§4) and this
function is unreachable from a raw path segment — which is the entire reason that type exists.
Two spellings of one category produce one key, because construction lowercased them into one
value.

The interpolated category is the **final** segment; see the note above for why that is a
property and not a layout choice.

## `fn creation_model(category: &LookupType, code: &str, name: &str) -> lookup::ActiveModel`

A named function rather than a literal at the call site because its twin below is where the
slice's sharpest invariant lives, and the two are only comparable if they are in the same
place. Every audit column is left `NotSet` for `add` to stamp (CLAUDE rule 6), and
`lookup_id` for the sequence to assign.

This is the **only** place `lookup_type` is ever `Set`: §16 decision 4 makes it immutable, so
a category is chosen once, at creation.

## `fn update_model(id: i64, code: &str, name: &str) -> lookup::ActiveModel`

`Repository::update` emits an `UPDATE` naming only the columns the caller `Set` plus the audit
stamp, so the omission of `lookup_type` from this literal is not a stylistic choice: **it is
the whole enforcement** that a lookup cannot move between categories. The entity module doc
says exactly this, and it matters beyond tidiness — §7's invalidation map gives an edit *one*
key to forget, which is only correct while the row cannot change category. A `lookup_type:
Set(..)` added here would silently strand the old category's cache entry for a full TTL.

Extracted into a function so that invariant is testable without a database; the unit
test asserts the field is `NotSet` and would fail the moment somebody "completed" the literal.

## `fn language_summary(model: language::Model) -> LanguageSummary`

A function here rather than an `impl From<language::Model> for LanguageSummary` in `dtos/`,
which is where code-style §12 puts conversions and where the lookup twin lives. The reason is
ownership of the moment, not of the code: `src/core/dtos/localization.rs` states that the type has no
`From<Model>` **because the read never materializes a `Model`** — it projects straight through
`get_list_as`. The write paths below do materialize one, so that sentence is now false and the
conversion belongs in `dtos/` beside `LookupSummary`'s. Moving it needs an edit to a file this
box does not own; the handoff carries the request, and this function is the placeholder that
keeps the box shippable meanwhile.

Takes the model by value so the two `String`s move rather than clone — every caller has just
written the row and has no further use for it. The audit and soft-delete columns are dropped
here rather than never selected, for `LookupSummary::from`'s reason.

## `fn language_creation_model(code: &LanguageCode, name: &str, is_rtl: bool) -> language::ActiveModel`

The `Set(false)` is written out rather than left to `Default` on purpose. `..Default::default()`
would leave the column `NotSet` and the database's `DEFAULT false` would produce the same row,
so the two are indistinguishable in the table — but they are not indistinguishable to a reader,
and this is the one line in the create path that enforces the decision. An explicit `Set(false)`
says "a create can never make a default" in the place somebody would go to add the parameter.

There is no `is_default` parameter to ignore, which is the stronger half of the same
enforcement: the flag moves only through
[`set_default_language`](IReferenceDataService::set_default_language), where the clear-then-set
order that `ux_languages_single_default` forces can be honoured inside one transaction. Every
audit column is left `NotSet` for `add` to stamp (CLAUDE rule 6), and `language_id` for the
sequence.

## `fn language_update_model(id: i64, name: &str, is_rtl: bool) -> language::ActiveModel`

`Repository::update` emits an `UPDATE` naming only the columns the caller `Set` plus the audit
stamp, so these two omissions are the whole enforcement, exactly as `update_model`'s missing
`lookup_type` is. Each buys something different:

- **No `code`.** It is the row's address *and* a cache-key segment (`i18n:v1:res:{code}`). An
  editable code would strand the old catalogue key for a full TTL and turn every client-held
  address into a 404.
- **No `is_default`.** A `Set(true)` here would set a second live default without clearing the
  first, which `ux_languages_single_default` refuses — turning an ordinary rename into a 409
  for whoever happened to edit the wrong row.

Extracted into a function so both invariants are testable without a database; the unit
test asserts the fields are `NotSet` and would fail the moment somebody "completed" the literal.

## `fn default_flag_model(id: i64, is_default: bool) -> language::ActiveModel`

One function for both the clear and the set, because they differ only in the `bool` and two
functions would be an invitation to fix one and not the other. Nothing else is `Set`, so the
`UPDATE` cannot disturb a name or a direction while moving a flag.

## `enum DefaultTransition`

A two-variant enum rather than a `bool` because the caller's question is "does the cached
language list still describe the database?", and `if moved` reads as that question where
`if changed_something` reads as bookkeeping.

## `async fn live_language<C: ConnectionTrait>(`

Generic over the connection so the pooled repository and the unit of work's transactional one
share it — the three write paths resolve by code identically, and a transaction is the only
difference between them.

Two properties are worth naming because neither is written here. D16's filter means an unknown
code and a **retired** one are the same zero-row read, so the 404 covers both with no
`is_deleted` condition anywhere (CLAUDE rule 5). And `code` is already lowercased by
[`LanguageCode`], as is the stored side by `ck_languages_code_lowercase`, so this is a plain
equality that `ux_languages_code` answers — wrapping the column in `lower()` would give up the
index.

## `const LIKE_ESCAPE: char = '\\';`

A backslash because it is the conventional spelling and the one Postgres assumes by default —
but the clause is written into the statement explicitly regardless, because the default is a
*server* setting and the escaping done here is not. Two configurations disagreeing about what
`\` means in a `LIKE` is precisely the class of bug security §6 \[HARD\] is about.

## `fn key_search_pattern(term: &str) -> String`

**SeaORM does not escape, and this was verified rather than assumed.**
`ColumnTrait::contains` is `format!("%{}%", s)` and nothing else; its own doc says to reach for
`like` "if you need something more complex, like specifying an escape character". So a term of
`%` would reach Postgres as `LIKE '%%%'` and match every key — a search box that quietly
becomes a full scan — and a `_` would be a single-character wildcard the caller never asked
for. Both halves of the fix are therefore ours: the escaping here, and the
[`LIKE_ESCAPE`] clause the one call site attaches, which is what gives the escape character a
defined meaning rather than leaving it to a server setting.

The escape character is escaped in the **same pass** as the two wildcards rather than by an
earlier `replace` whose output the later ones would then rewrite — the classic way this is got
wrong. A term of `100%` becomes `%100\%%`: leading and trailing wildcards from this function,
a literal percent in the middle.

Returns the pattern as a `String` so the escaping is assertable without a database; it reaches
SQL as a **bound parameter**, and only the single escape character is inlined — as a constant
this module owns. No part of the caller's term is interpolated into the statement.

## `struct LiveLanguages`

Two indexes over **one** read, not two reads, because the resource-key paths need both
directions and need them to agree: `by_code` resolves a request body's codes to the
`language_id` a value row carries, and `by_id` turns a *stored* value's language back into the
code `i18n:v1:res:{code}` is built from. Two reads could straddle a concurrent retirement and
invalidate a catalogue they had just decided did not exist.

## `impl LiveLanguages`

### `fn code_of(&self, language_id: i64) -> Option<&LanguageCode>`

`None` is how a value in a **retired** language drops out of both the detail map and the
invalidation set, with no `is_deleted` condition written to make it happen (CLAUDE rule 5):
the read that built these maps excluded the retired row, so its id is simply absent.

## `async fn live_languages<C: ConnectionTrait>(`

Generic over the connection for [`live_language`]'s reason: the create and replace paths need
this inside their transaction and the delete path outside one, and the body is identical.

A stored code that does not re-validate is **omitted from both indexes** and logged once at
`WARN` carrying only its `language_id` — never the code text, which in that branch is by
definition a value that failed validation (security §2 \[HARD\]). This is
[`ReferenceDataService::forget_category`]'s posture applied to the other stored value that
reaches a cache key. The consequence is bounded and worth stating: such a row cannot be named
by a request body, because the body's codes are validated and so cannot spell an invalid one;
and it has no cached catalogue to forget, because the localization read parses the same way and
404s before it would write one.

## `fn rejected_language() -> AppError`

[`language_code::FIELD`] rather than a literal, so this rejection and
[`LanguageCode::parse`]'s cannot drift apart. They are the same field to a client, which has
one place to edit whichever of the two it tripped.

## `fn resolve_translations<'a>(`

Returns the entries paired with the id they resolved to, in the order they arrived, so the
write loop needs no second lookup and cannot resolve one code twice with two answers.

**All-or-nothing, and that is the whole point of calling it first.** A body naming one live
language and one unknown one fails here, which is before the transaction has written anything —
so it writes nothing (§6). Resolving per entry inside the write loop would leave the good half
committed and the request reported as failed.

### Two entries for one language

A rejection, not a last-one-wins. It is reachable even though the wire type cannot see it:
`{"lang":"en"}` and `{"lang":"EN"}` are two distinct strings that fold to one [`LanguageCode`],
so a body's duplication can be invisible until after validation (§18 open question 15). Writing
both would mean the second `add` colliding with the first *inside* the transaction — a 409 for
what is a malformed request — or, on the replace path, an `update` silently overwriting the
value written a line earlier, with the response reporting whichever the fold happened to keep.
Refusing is the only outcome that is deterministic and honest about what was stored.

**This is the service's floor, not the last word.** §18 leaves the question open and provisions
a handler-level 422 that would never let a duplicate reach here — better, because it can name
*which* entries collided. This one is what keeps the service defensible if it does.

## `fn affected_languages(`

Extracted so the trap is testable without a database. A language dropped from the submitted set
is absent from `resolved` and present in `existing`, and its catalogue is precisely the one that
changed — forgetting only the body's codes leaves it serving the removed translation for a full
TTL, which is the sharpest form of the bug this slice exists to fix.

Deduplicated by `language_id` rather than by code, because ids are `Copy + Ord` and the newtype
is neither `Hash` nor `Ord`; a [`BTreeSet`] rather than a hash set so the caller's forget loop
runs in a deterministic order. A language that had a value but is **no longer live** has no code
here and drops out: `delete_language` forgot its catalogue when it was retired, and the
localization read 404s before it would cache another.

## `fn detail_of(id: i64, key: String, translations: &[Translation]) -> ResourceKeyDetail`

Not a read-back. Both write paths make the submitted set the key's live set *exactly*, so the
request body already is the answer, and re-reading it inside the transaction would be a
statement asking the database to confirm what it was told a line earlier. The duplicate
rejection in [`resolve_translations`] is what makes that safe: with two entries for one
language this map would report whichever the fold kept while the database held the other.

## `fn assemble_details(`

One pass over values the caller fetched for the **whole page in a single query** — this is the
join that would otherwise have been one read per row. A value whose language is not live is
dropped, the same `filter_map` shape and the same reason as the catalogue read's join of keys
to values.

`BTreeMap` per key so two responses for one key are byte-identical, which is what
[`ResourceKeyDetail::values`] documents and what makes §19's snapshot protective rather than
flaky.

## `fn key_creation_model(key: &str) -> resource_key::ActiveModel`

`key` and nothing else: the id is `BIGSERIAL` and the database assigns it, `is_deleted` takes
its column default, and every audit column is left `NotSet` because `add` stamps them (CLAUDE
rule 6). Note that `resource_key` declares no `updated:` columns at all, so an update of this
entity stamps nothing — which is why the soft delete below writes only the two deletion columns.

**`key` is written verbatim** — not trimmed, not lower-cased. It is matched by exact equality
against a literal in the SPA's source (§12), so folding its case would break a lookup silently
and at a distance.

## `fn value_creation_model(`

Both foreign keys and the text. Audit columns unset, for [`key_creation_model`]'s reason.

## `fn value_update_model(resource_value_id: i64, value: &str) -> resource_value::ActiveModel`

The omission is the enforcement, exactly as `update_model`'s omission of `lookup_type` is.
`language_id` and `resource_key_id` are the pair under `ux_resource_values_language_key`, an
immediate partial unique index — so leaving them out of the `SET` list means no statement the
replace path emits can move a translation onto a pair another live row already holds. That is
what "update in place rather than delete and re-insert" buys, expressed as an absence; a
`language_id: Set(..)` added here would reintroduce the contention silently.

Extracted into a function so the invariant is testable without a database.

## `async fn live_key<C: ConnectionTrait>(`

[`live_language`]'s twin, and the same two properties hold for the same reasons: D16's filter
makes an unknown id and a **retired** one the same zero-row read, so one 404 covers both with no
`is_deleted` condition written anywhere (CLAUDE rule 5); and the replace path needs it inside a
transaction while the delete path needs it outside one, hence the connection generic.

## `pub struct ReferenceDataService`

Both are cheap clones of process-wide handles. No connection, no transaction, no settings — the
one tunable it has is the cache lifetime, and that is
[`RESOURCE_CACHE_TTL`], shared with the localization service rather than
duplicated (§5: "the same TTL constant the resource read uses").

## `impl ReferenceDataService`

### `pub fn new(db: RepositoryFactory, cache: RedisHandle) -> Self`

Synchronous and infallible, like every other service's constructor: there is nothing to
compose and nothing to validate, and a cache that is down at boot must not stop the process
from binding (D19).

### `async fn cached_body<T: DeserializeOwned>(&self, key: &str, read: &'static str) -> Option<T>`

The twin of `LocalizationService::cached_body`, and deliberately a copy rather than a
shared helper: two consumers of a fifteen-line private fold do not yet justify a home for
it, and the obvious home — `RedisHandle` — is a primitive whose surface §7 keeps
deliberately small. **The third consumer is the trigger to factor it out**; until then the
duplication is one file's worth of drift risk against an abstraction with no other caller.

Three outcomes collapse into `None`: the key is absent, the cache could not be reached
([`RedisHandle::cached_get`] folds every Redis error itself), or the body does not parse
into `T`. The caller's response to all three is identical — read the source of truth — so
telling them apart would be a decision with no use.

The parse failure fails **open** for the reason the primitives do: a body written by an
earlier response shape (a `v1` segment that should have been bumped) must not turn a
serveable request into a 500. One `WARN`, because an operator seeing it after a deploy is
being told exactly what happened. `read` is a static label, never the key and never the
body.

### `async fn put_body<T: Serialize>(&self, key: &str, body: &T, read: &'static str)`

Returns `()` because there is nothing a caller could do with a failed cache write except
serve the answer it already holds. The serialization arm exists only to keep CLAUDE rule 1
honest: a `Vec` of three-field structs cannot fail to serialize, but `to_string` returns a
`Result` and asserting an invariant with a panicking unwrap on a handler-reachable path is
forbidden however unreachable that path looks. So the impossible case degrades to "this
response was not cached", which is a miss.

### `async fn forget_category(&self, stored_category: &str, lookup_id: i64)`

Takes the category as the `&str` the row carries, because an edit and a delete are
addressed by id and so name no category at all — the only authority for which key to forget
is the row that was just written. It is re-parsed rather than interpolated raw: the key
builder takes a [`LookupType`] precisely so a value that has never been through the
validator cannot reach the key space, and a row is only *presumed* valid — it was written
through [`LookupType::parse`] and is constrained by `ck_lookups_type_lowercase`, but a
hand-edited row is not impossible and a category carrying a `:` would address a key space
this service does not own.

A parse failure therefore skips the forget and logs one `WARN` carrying **only the row's
id** — never the category text, which in this branch is by definition a value that failed
validation and is the last thing that should reach a log line (security §2 \[HARD\]).
Skipping is the fail-open posture of the rest of this seam: the write has committed, and a
category whose name cannot be parsed has no cache entry anyone could be reading anyway.

### `async fn retarget_default(`

Split out of [`set_default_language`](IReferenceDataService::set_default_language) so the
commit-or-roll-back decision is one `match` on one `Result` at the call site, which is the
shape `src/services/general/auth.rs` established for its own unit of work. Every `?` below is a
rollback at that call site, and none of them can accidentally become a commit.

**The order of the two writes is forced by the schema, not chosen.**
`ux_languages_single_default` is a partial unique index over live rows and it is
*immediate*, so Postgres checks it after each statement rather than at commit. Setting the
new default before clearing the old one therefore fails inside the transaction, on the
statement, every time — clear then set is the only order that works, and no `DEFERRABLE`
escape hatch exists on the index as declared.

An associated function rather than a method because it needs no `&self`: the repository
comes from the unit of work, and reaching `self.db` here would be reaching for a *second*,
pooled connection whose writes would sit outside the transaction — the exact mistake this
signature makes unrepresentable.

> `let repository = uow.repository::<language::Entity>(session);`

The transactional repository — CLAUDE rule 7's sanctioned shape. No
`DatabaseTransaction` is held or named by this service; the unit of work hands out a
`Repository<E, _>` and D16's filter comes with it.

> `let nominee = live_language(&repository, code).await?;`

Step 1: resolve the nominee, inside the transaction so it and the two writes share a
snapshot. A code naming no live language is a 404 and rolls back before any write.

> `let current = repository`

Step 2: read the current default, if any. `get_single` rather than `get_list` because
the index guarantees at most one live row can hold the flag; `None` is a legitimate
state — a fresh database, or one whose default was retired.

> `Some(current) if current.language_id == nominee.language_id => {`

Step 3: already the default. Commit an empty transaction and report that nothing
moved — idempotent, so a double-submitted form is harmless, and the caller cannot
tell this apart from a transition (§6).

> `Some(current) => {`

Step 4: clear the incumbent. **Before** the set, for the reason in this function's
doc.

> `None => {}`

Nothing to clear. The set below is then the only statement, and still correct.

> `repository`

Step 5: set the nominee. `map_unique_violation` is not defensive padding — two
administrators transitioning concurrently can both clear the same incumbent and then
both set, and the loser's statement is refused by `ux_languages_single_default`. A 409
is the honest answer ("well-formed, conflicts with state"); without the translation it
would be a 500 naming an index the client cannot act on.

### `async fn insert_key_with_values(`

Split out for [`retarget_default`](Self::retarget_default)'s reason, and an associated
function for the same one: every `?` below is a rollback at the single call site, none of
them can accidentally become a commit, and `self.db` — a *second*, pooled connection whose
writes would land outside the transaction — is not in scope to be reached for.

> `let languages = live_languages(&uow.repository::<language::Entity>(session)).await?;`

Step 1: resolve **every** code before the first write. A body naming one live language
and one unknown one fails here with nothing written — the property the transaction
exists to make true, obtained by ordering rather than by rollback.

> `let created = uow`

Step 2: the key. A live key with that spelling surfaces from `ux_resource_keys_key`;
there is no pre-check (§6). Reusing a *retired* key's spelling succeeds — partial index.

> `uow.repository::<resource_value::Entity>(session)`

Step 3: the values. `add_range` is N inserts and is **not itself atomic** — which is
exactly why it is inside the unit of work rather than standing next to the `add` above
(D17). An empty body writes none, and a key with no translations yet is legitimate.

### `async fn rewrite_values(`

The second half of the return is §7's **union**: the codes in the body, and the codes that
had a live value before the call. It is computed here — inside the transaction, from rows
this function has already read — so the caller gets it without a second read and cannot
forget the half that is not in the request. It is returned rather than acted on, because the
forget belongs after `save_changes()` and this function is on the side of the `match` that
might still roll back.

> `let stored = live_key(&uow.repository::<resource_key::Entity>(session), id).await?;`

Step 1: the key. Unknown and retired are the same zero-row read and the same 404 (D16).

> `let languages = live_languages(&uow.repository::<language::Entity>(session)).await?;`

Step 2: every code, before the first write. An unknown one leaves the key as it was.

> `let repository = uow.repository::<resource_value::Entity>(session);`

Step 3: the key's existing live values — read once, and used twice: for the
update-or-add decision below and for the "before" half of the union.

> `let mut current: BTreeMap<i64, resource_value::Model> = existing`

Keyed by language for step 4's decision, and a `BTreeMap` so step 5 retires what is left
in a deterministic order. `ux_resource_values_language_key` admits at most one live row
per (language, key), so the fold loses nothing.

> `for (language_id, value) in &resolved {`

Step 4: update where a live row exists, insert where none does. **Never delete then
insert** — the pair under `ux_resource_values_language_key` is never released and
retaken inside the transaction, so that immediate index is never contended.
`map_unique_violation` on the `add` is not padding: step 3 saw every row this
transaction can see, but a concurrent writer can have inserted the same pair since, and
a 409 is the honest answer where a 500 naming an index is not.

> `for (_, row) in current {`

Step 5: whatever is left had a live value and is absent from the body. Retiring it is
the only way a translation is ever removed. Soft, so the (language, key) pair is free
for a later replace to reuse — which is what makes this operation repeatable.

## `impl IReferenceDataService for ReferenceDataService`

### `async fn lookups(&self, category: &LookupType) -> Result<Vec<LookupSummary>, AppError>`

> `if let Some(cached) = self`

Read-through: the cached body is the response body, so a hit is a parse and no query
(§5). A malformed or unreachable entry is a miss — `cached_body` folds both.

> `let session = SessionContext::anonymous();`

Stamps nothing — this is a read, and a public one. It exists because `repository` takes
one, and what it carries into the read is D16's soft-delete filter.

> `let entries: Vec<LookupSummary> = self`

One read (§5). `order_asc` takes a **typed column**, so no client string is anywhere
near `ORDER BY` and CLAUDE rule 8 is satisfied vacuously — the endpoint accepts no
`sortingColumn`, and `lookup` declares no `sortable:` allowlist to admit one.

The secondary key is not decoration: `name` is not unique within a category, so without
`lookup_id` two rows sharing a name come back in an unspecified order and §19's snapshot
would be flaky rather than protective.

Unpaged, and no `is_deleted` condition: the repository excludes retired rows from every
read (D16, CLAUDE rule 5).

> `self.put_body(&key, &entries, LOOKUPS_READ).await;`

**The empty result is cached too**, and that is §5 rather than an oversight: an unknown
category is a legitimate `[]`, not an error, so there is nothing dangerous about holding
it — and the alternative is that every empty category pays for Postgres on every request
forever. The obligation it creates is discharged below: creating the first entry in a
category forgets that category's key like any other write.

### `async fn create_lookup(`

> `let session = actor.session();`

The `AdminActor` is the authorization (it cannot be constructed without the role check)
*and* the author: `add` stamps `created_by` from this session (CLAUDE rule 6), so the
proof and the stamp are one value and cannot disagree about who is acting (§9).

> `let created = self`

One statement, so no `UnitOfWork`: D17 makes two writes atomic, and there is one.
A colliding code within the live category surfaces from `ux_lookups_type_code` and is
translated here — no pre-check (§16 decision 6). Reusing a *retired* row's code
succeeds, because that index is partial over live rows only.

> `self.cache.cached_forget(&lookups_cache_key(category)).await;`

After the commit — the insert's own autocommit — and awaited (§8). This is the line that
makes the first entry in a previously empty category visible on the very next read
instead of after a full TTL.

### `async fn update_lookup(`

> `let stored = repository`

Resolve first, so an absent id costs no write. A **soft-deleted** row is
indistinguishable from one that never existed, because D16's filter makes both the same
zero-row read — no hand-written condition produces that (CLAUDE rule 5).

> `let category = stored.lookup_type.clone();`

The category to invalidate comes from the stored row: the request names none, and
cannot, because `lookup_type` is immutable (§16 decision 4). Taken before the update so
the borrow is over by the time the model moves.

> `let updated = repository`

`update_model` omits `lookup_type`, and that omission is the enforcement of that
immutability — see its doc. One statement again, so again no `UnitOfWork`.

> `self.forget_category(&category, updated.lookup_id).await;`

One key, after the commit, awaited (§7, §8). One key suffices *because* the row cannot
have moved between categories; if `lookup_type` ever became editable this would have to
forget the old category and the new one.

### `async fn delete_lookup(&self, actor: &AdminActor, id: i64) -> Result<(), AppError>`

> `repository.delete(stored.into_active_model(), false).await?;`

`hard = false`: the entity declares soft-delete columns, so this sets `is_deleted` and
`deleted_on` and routes through `update`, which stamps the update audit alongside
(CLAUDE rule 6). Nothing is ever hard-deleted here, which is what leaves the code
reusable — the partial unique index covers live rows only. The returned `bool` is
uninformative on the soft path (always `true`), so it is not read.

### `async fn create_language(`

> `let created = self`

One statement, so no `UnitOfWork`. `language_creation_model` forces `is_default` false
(§16 decision 3); a colliding code surfaces from `ux_languages_code` and is translated
here, with no pre-check (§16 decision 6). Reusing a *retired* language's code succeeds,
because that index is partial over live rows.

> `self.cache.cached_forget(LANGUAGES_CACHE_KEY).await;`

After the commit — the insert's own autocommit — and awaited (§8). **One key, not two**
(§7): the new language changes the list, and it cannot have a stale catalogue entry to
forget because `i18n:v1:res:{code}` is only ever written by a *successful* catalogue
read, and every read for this code until now was a 404 — which the localization service
never caches.

### `async fn update_language(`

> `let stored = live_language(&repository, code).await?;`

Resolve first, so an absent code costs no write.

> `let updated = repository`

No `map_unique_violation`: `name` and `is_rtl` are under no unique index, and
`language_update_model` sets nothing else — so there is no collision this statement can
provoke, and §14's error column for this endpoint lists no 409.

> `self.cache.cached_forget(LANGUAGES_CACHE_KEY).await;`

One key, after the commit, awaited (§7, §8). One key suffices *because* the code cannot
have changed: the catalogue entry this row's code addresses holds translations, which
this operation does not touch.

### `async fn delete_language(`

> `repository.delete(stored.into_active_model(), false).await?;`

`hard = false`: soft delete, routed through `update` so the update audit is stamped
(CLAUDE rule 6). **The translations are left alone** — no cascade (§6). They become
unreachable rather than deleted, because the catalogue read resolves the language first
and a retired language is a 404 before any value is read. Retiring the *default*
language is not refused here: `ux_languages_single_default` is partial over live rows,
so it does not object, and the spec names no rule that would (reported as a gap).

> `self.cache.cached_forget(LANGUAGES_CACHE_KEY).await;`

**Two keys, and the second is the one that matters** (§7). Forgetting only the list
would leave the retired language's catalogue serving from `i18n:v1:res:{code}` for a
full TTL — the localization read short-circuits its own 404 on a cache hit, so the
language would be gone from every dropdown while its strings kept being served to
anyone who still had the address. `src/services/general/localization.rs` names this slice as the
owner of that bound; this is the line that discharges it.

Both after the commit and both awaited (§8). Sequential rather than joined: two Redis
round trips on an administrator-frequency path is not worth a `join!`, and the ordering
between them does not matter — neither is a source of truth.

### `async fn set_default_language(`

> `let uow = self.db.begin_transaction().await?;`

**The first `UnitOfWork` in this slice** (D17). Two rows change — the old default loses
the flag, the new one gains it — and a failure between them would leave the process with
no default at all, or with two if the order were reversed. The transaction is what makes
the intermediate state invisible to every other connection.

> `uow.rollback().await?;`

Rolled back explicitly rather than dropped: `UnitOfWork::drop` logs at `error!`
if neither terminal was called, precisely so this branch cannot be forgotten.

> `if transition == DefaultTransition::Moved {`

**After `save_changes()` returned, outside the match** — this is the line the box is
about. Inside the transaction the forget would run against rows a rollback might yet
discard, and a concurrent reader missing on the cleared key could re-populate it from
the pre-commit state, converting milliseconds of staleness into a full TTL of it. The
six single-statement writes in this file get that ordering from autocommit for free;
here it is a choice, and it is this one. Awaited, never spawned (§8).

Skipped when nothing was written: `Unchanged` means no statement was issued, so no
cached body can be describing a superseded state. The catalogue keys are untouched
either way — the default flag is not in a catalogue.

### `async fn list_resource_keys<'s>(`

> `let mut query = Q::<resource_key::Entity>::new()`

`page` **clamps** an oversized size to `MAX_PAGE_SIZE` rather than rejecting it (security
§5 [HARD]): a caller asking for ten thousand rows is answered with two hundred and a 200,
because the bound protects the server and a 422 would only teach the client to retry.
`order_asc` takes a typed column and there is no client sort key to allowlist — CLAUDE
rule 8 satisfied by there being no client string at all. No secondary sort key:
`ux_resource_keys_key` makes `key` unique among live rows, so the order is already total.
D16's filter is the repository's, here as everywhere (CLAUDE rule 5).

> `if let Some(term) = search {`

`like` with an explicit `ESCAPE`, never `contains` — which does not escape (security §6
[HARD]; `key_search_pattern` has the finding). The pattern is bound; the escape
character is the only inlined literal, and it is this module's constant.

> `let page = self`

Two statements: `COUNT(*)` over the filtered, unpaginated set, then the page. Nothing is
cached and nothing is invalidated — §5's deliberate exception, argued in the module doc.

> `if page.data.is_empty() {`

No keys on this page, so no translations to fetch and no `IN ()` to emit. `total_count`
is still the truth: a page past the end is an empty `data` with a non-zero count, and a
200 rather than a 404.

> `let values = self`

**One** additional read for the whole page, not one per row (§5).

> `let languages = live_languages(&self.db.repository::<language::Entity>(&session)).await?;`

A value carries `language_id`; the response is keyed by code. This is the read that turns
one into the other, and a value whose language has been retired has no code and is
dropped — by absence, with no `is_deleted` condition written here (CLAUDE rule 5).

### `async fn create_resource_key(`

> `let uow = self.db.begin_transaction().await?;`

Two writes — the key, then its values — so a `UnitOfWork` (D17). Without one, a failure
between them leaves a key with no strings behind: visible to every client of
`GET /api/resources/{lang}`, and removable only by an administrator who knows to look.

> `uow.rollback().await?;`

Explicit, not dropped: `UnitOfWork::drop` logs at `error!` when neither terminal
was called, precisely so this branch cannot be forgotten.

> `for entry in translations {`

After `save_changes()` returned, outside the match, awaited (§7, §8). One key per code
in the body — and **no** `i18n:v1:langs`, because no language changed.
`resolve_translations` refused any body with two entries for one language, so no key
here is forgotten twice.

### `async fn replace_resource_values(`

> `let uow = self.db.begin_transaction().await?;`

Up to N updates, N inserts and M soft deletes, all of which have to land together or not
at all — a partially applied replace is a key whose translation set is neither the old
one nor the new one (D17). N and M are bounded by §12's hundred-entry cap.

> `for code in &invalidate {`

§7's **union** — the body's codes and the codes that had a live value before — computed
inside the transaction and forgotten out here, after the commit and awaited (§8). The
rollback arm returned above, so this loop is unreachable for a call that wrote nothing:
a failed replace forgets nothing, which is what keeps a 422 from evicting a catalogue
that never changed.

### `async fn delete_resource_key(&self, actor: &AdminActor, id: i64) -> Result<(), AppError>`

> `let languages = live_languages(&self.db.repository::<language::Entity>(&session)).await?;`

**Read before the write, deliberately.** The invalidation needs every live language, and
reading them afterwards would let a persistence fault turn a committed retirement into a
500 the caller would reasonably read as "nothing happened". Ordered this way the fault
precedes the write, so the 500 is true. Nothing is lost by reading early: a language
created after this line has no catalogue cached under the key being retired.

> `repository.delete(stored.into_active_model(), false).await?;`

Soft, and the **key only** — the values are left where they are (§6). They become
unreachable rather than deleted, because the catalogue read's join drops every value
whose key is not live. One statement, so its own autocommit is the commit and there is
no second write for a unit of work to make atomic.

> `for code in languages.codes() {`

Every live language's catalogue (§7). The request named no language and the key may have
been translated into any of them. **The codes come from the repository, never from
`i18n:v1:langs`**: a stale list omits exactly the language whose catalogue most needs
forgetting, and invalidating on the basis of a cache is how one stale entry becomes two.
The list key itself is untouched — no language changed.

One round trip per live language, sequential: §7 rejects a batching primitive until the
live language count makes the loop measurable, and it is small by construction.

## `fn map_unique_violation(err: AppError) -> AppError`

The same shape — and the same argument — as `src/services/general/auth.rs::map_unique_violation`, with
a different destination variant: a partial unique index (`WHERE is_deleted = false`) surfaces a
duplicate as a `DbErr` whose `sql_err()` is a [`SqlErr::UniqueConstraintViolation`]. That, and
only that, becomes the 409; any other `DbErr` stays [`AppError::Database`] and a 500, so the
constraint name never reaches the body (§11, security §11). A non-`Database` error passes
through unchanged — in particular the [`AppError::NotFound`] the write paths raise themselves.

[`AppError::Conflict`] rather than [`AppError::EmailExists`], although the two render the same
409 `CONFLICT`: the wire result is identical and the variant name would be a lie in every log
line it produced (§16 decision 6). And [`AppError::Conflict`] rather than a 422, because a
colliding code is well-formed input that conflicts with *state*, which is what 409 means.

## `mod tests;`

### `async fn dead_cache() -> RedisHandle`

The behaviour with a *reachable* cache — a miss populating it, a second call issuing no
query, each write forgetting exactly its own key — needs a real store and is the test-agent
box in tasks.md, not something a `MockDatabase` can show.

### `async fn service_over<M: IntoMockRow>(`

Generic over the row type rather than fixed to `lookup::Model`, because the language paths
need the identical scaffolding over `language::Model` and the resource-key box will need a
third. A `Vec::new()` standing alone therefore needs its element type spelled — the price
of one helper instead of three.

### `fn statements_with_values(conn: DatabaseConnection) -> Vec<String>`

The SQL alone cannot tell the two halves of a default transition apart: both are `UPDATE
"languages" SET "is_default" = $1, …`, and which row gets `true` lives entirely in the
parameters. Debug-formatted rather than matched structurally because the assertion is a
substring one (`Bool(Some(false))`) and a `Values` pattern match would be five lines of
ceremony for the same check.

### `fn set_clause(sql: &[String]) -> String`

Narrowed deliberately rather than searching the whole statement: sea-orm emits `UPDATE …
RETURNING <every column>`, so `"lookup_type"` appears in *any* update of this table and a
`!contains` over the full text would fail on a correct statement. What the invariant is
about is which columns are **assigned**, and that is exactly this slice of it.

### `fn the_category_key_is_the_exact_literal_the_spec_names()`

--- the key builder: exact literal, and the category last -----------------------

> `assert_eq!(lookups_cache_key(&parsed("country")), "lookup:v1:country");`

§7's table, as a literal. Changing it silently orphans every live entry until its TTL
runs out — the *intended* effect of a deliberate `v1` bump and an accident otherwise, so
the literal is pinned and a bump is an edit to this assertion.

### `fn two_spellings_of_one_category_address_one_cache_entry()`

> `assert_eq!(`

`LookupType` lowercases at construction, so a category costs one entry rather than one
per casing a caller tries — and, more sharply, a write invalidating `country` cannot
miss an entry a reader created as `Country`.

### `fn the_variable_segment_of_the_category_key_is_the_last_one()`

> `let category = parsed(MIXED_CASE_CATEGORY);`

The property `namespace_of` in `src/utilities/redis/operations.rs` depends on: it redacts everything
after a key's final `:` before any primitive logs, so the caller-influenced segment must
be the final one or an unauthenticated visitor gains a way to write into a log line
(security §2 [HARD]). Asserted as the split rather than as a literal, so a builder that
appended anything after the category fails here.

### `fn the_lookup_key_space_cannot_collide_with_the_i18n_or_limiter_families()`

> `let key = lookups_cache_key(&parsed("country"));`

The `lookup:` prefix is a literal and the only caller-shaped part is a `LookupType`,
whose charset excludes `:` entirely, so this holds by construction — pinned because it
is the property the newtype exists to buy, and because a collision with `rl:` would let
a category read clear somebody's rate-limit counter.

### `fn the_cache_lifetime_is_shared_with_the_localization_reads_and_is_at_least_one_second()`

> `assert!(RESOURCE_CACHE_TTL >= Duration::from_secs(1));`

§5 says "the same TTL constant the resource read uses", so this is an import rather than
a literal and the assertion is about the value's usability: `cached_put` floors its
`SET … EX` at one second because Redis rejects `EX 0`, so a sub-second `Duration` would
be a lifetime the store silently rounds up.

### `fn the_creation_model_sets_the_category_and_leaves_every_audit_column_unset()`

--- the active models: what is set, and the one thing that must not be ----------

> `let model = creation_model(&parsed(MIXED_CASE_CATEGORY), "pt", "Portugal");`

The only place `lookup_type` is ever `Set` (§16 decision 4), and the proof that CLAUDE
rule 6 is satisfied by omission: `add` stamps `created_on` / `created_by`, so a `Set`
here would be a hand-set audit column.

### `fn the_update_model_never_carries_the_category()`

> `let model = update_model(42, "pt", "Portugal");`

**The test the entity module doc asks for.** `Repository::update` names only the columns
that are `Set`, so `NotSet` here is what makes `lookup_type` immutable — and that
immutability is what makes §7's one-key invalidation correct. If this ever failed, an
edit could move a row between categories and strand the old category's cached body for a
full TTL, with no error anywhere.

### `fn a_non_database_error_passes_through_unmapped()`

--- the collision translation ---------------------------------------------------

> `assert!(matches!(`

The mapper must not turn an unrelated failure into a collision. `NotFound` is the one
that matters: both write paths raise it themselves *before* the statement that could
collide, and a mapper that swallowed it would turn a 404 into a 409.

### `fn a_database_error_that_is_not_a_unique_violation_stays_a_database_error()`

> `let err = AppError::Database(DbErr::Query(RuntimeErr::Internal("connection lost".into())));`

The 500 path: only `SqlErr::UniqueConstraintViolation` becomes the 409, so every other
`DbErr` keeps the coarse internal variant and no constraint name reaches the body (§11).

The **positive** branch is not testable here: producing a `DbErr` whose `sql_err()`
reports a unique violation needs a real driver error from a live index, so it is the
integration race test's, exactly as `services/general/auth.rs` records for its twin.

### `async fn an_empty_category_is_one_ordered_soft_delete_filtered_read()`

--- the statements each path actually issues ------------------------------------

> `let (service, conn) = service_over(vec![Vec::<lookup::Model>::new()]).await;`

Four properties of §5's read in one statement, because they are only visible in the SQL:
the category predicate, both ordering keys in that order, and D16's filter — which this
service never writes itself (CLAUDE rule 5), so if the repository stopped adding it a
retired entry would silently reappear in a public dropdown.

### `async fn an_update_against_an_absent_id_is_not_found_and_writes_nothing()`

> `let (service, conn) = service_over(vec![Vec::<lookup::Model>::new()]).await;`

The 404 that D16 also produces for a *retired* row, and the cheapness that goes with it:
resolve first, so an absent id costs the lookup and no write at all.

### `async fn a_delete_against_an_absent_id_is_not_found_and_writes_nothing()`

> `let (service, conn) = service_over(vec![Vec::<lookup::Model>::new()]).await;`

The same for the retire path — including a row already retired, so a repeated delete is
a 404 rather than a silent success.

### `async fn the_emitted_update_names_the_two_editable_columns_and_never_the_category()`

> `let (service, conn) = service_over(vec![vec![stored_row()], vec![stored_row()]]).await;`

`update_model`'s omission, proved end to end rather than on the active model alone: this
is the statement the database receives, and `lookup_type` must not appear in its SET
list. The audit stamp *does* appear, which is CLAUDE rule 6 working — set by `update`,
not by this service.

### `async fn a_retire_sets_the_soft_delete_columns_rather_than_deleting_the_row()`

> `let (service, conn) = service_over(vec![vec![stored_row()], vec![stored_row()]]).await;`

`hard = false` on an entity that declares soft-delete columns is an `UPDATE`, never a
`DELETE` — which is what leaves the code reusable, since `ux_lookups_type_code` is
partial over live rows. A real `DELETE` here would also make the retire-then-recreate
acceptance criterion pass for the wrong reason.

### `async fn a_create_inserts_once_and_opens_no_transaction()`

> `let (service, conn) = service_over(vec![vec![stored_row()]]).await;`

No `UnitOfWork` on a single-statement write (D17 is about making *two* writes atomic),
which is also what makes "after the commit" well-defined for the forget that follows:
the insert's own autocommit is the commit.

### `async fn an_unreachable_cache_does_not_fail_any_path()`

> `let (service, _conn) = service_over(vec![Vec::new(), vec![stored_row()]]).await;`

The fail-open posture, asserted where it is cheapest to break: every path above ran
against a dead Redis and none of them returned an error. §8's residue — the write
commits and the category stays stale until the TTL — is the accepted cost, and the
`WARN` that names it is pinned in the test-agent's `LogCapture` box.

### `async fn a_stored_category_that_cannot_re_validate_skips_the_forget_without_failing()`

> `let (service, _conn) = service_over(vec![Vec::<lookup::Model>::new()]).await;`

The defensive branch in `forget_category`: a row whose `lookup_type` never went through
the validator (hand-edited, or predating it) must not reach the key builder, because a
category carrying a `:` would address a key space this service does not own. Skipping is
fail-open like the rest of the seam — and the `WARN` it logs carries the row id only,
never the category text, which in this branch is by definition unvalidated input.

> `service.forget_category("not a valid category", 42).await;`

Awaiting it is the assertion: the branch returns `()` rather than propagating, so the
write it follows still succeeds.

### `fn lang(raw: &str) -> LanguageCode`

--- the language active models: the flag that is forced, the two that are absent ---

### `fn the_language_creation_model_forces_the_default_flag_false()`

> `let model = language_creation_model(&lang("PT"), "Portuguese", false);`

§16 decision 3, at the one line that enforces it. `Set(false)` rather than `NotSet`
deliberately: the database's `DEFAULT false` would produce the same row, so this
assertion is about the *code* saying that a create can never make a default — which is
what a reader adding an `is_default` parameter would have to delete first.

> `assert!(matches!(model.language_id, ActiveValue::NotSet));`

CLAUDE rule 6 by omission: `add` stamps these, so a `Set` here would be a hand-set
audit column.

### `fn the_language_update_model_carries_neither_the_code_nor_the_default_flag()`

> `let model = language_update_model(3, "Português", true);`

Two omissions, each load-bearing. `code` absent is what makes it an address and keeps
`i18n:v1:res:{code}` invalidatable by a single key; `is_default` absent is what stops an
ordinary rename from setting a second live default and 409ing on
`ux_languages_single_default`.

### `fn the_flag_model_moves_the_flag_and_disturbs_nothing_else()`

> `for flag in [true, false] {`

Both halves of a transition come from this one function, so a name or a direction
cannot be collateral damage of a default change.

### `fn the_language_summary_keeps_the_four_wire_fields_and_drops_the_rest()`

> `let summary = language_summary(stored_language(1, "pt", true));`

The stand-in for the `From<language::Model>` that belongs in `dtos/` — the read never
materialized a `Model`, these writes do, and the handoff asks for the conversion to move
there. Pinned here meanwhile so a field added to `LanguageSummary` cannot be silently
left unpopulated by the write paths.

### `async fn a_language_create_inserts_once_opens_no_transaction_and_writes_a_false_flag()`

--- the language write paths: what SQL each one actually issues ------------------

> `let (service, conn) = service_over(vec![vec![stored_language(1, "pt", false)]]).await;`

One statement, so no `UnitOfWork` — and that autocommit is what makes "after the commit"
well-defined for the forget of `i18n:v1:langs` that follows.

### `async fn a_language_update_against_an_absent_code_is_not_found_and_writes_nothing()`

> `let (service, conn) = service_over(vec![Vec::<language::Model>::new()]).await;`

The 404 D16 also produces for a *retired* language, and the cheapness that goes with
it: resolve first, so an absent code costs the lookup and no write.

### `async fn the_emitted_language_update_names_the_two_editable_columns_and_neither_of_the_others()`

> `let (service, conn) = service_over(vec![`

`language_update_model`'s two omissions, proved on the statement the database receives
rather than on the active model alone. The audit stamp *does* appear, which is CLAUDE
rule 6 working — set by `update`, not by this service.

### `async fn a_language_retire_soft_deletes_and_touches_no_translation_table()`

> `let (service, conn) = service_over(vec![`

Two properties in one run. The soft delete, because a hard one would make the code
unreusable and break the retire-then-recreate criterion for the wrong reason. And **no
cascade** (§6): the resource values survive, unreachable rather than deleted, so a row
that is later un-retired brings its translations back with it.

### `async fn a_language_delete_against_an_absent_code_is_not_found_and_writes_nothing()`

> `let (service, conn) = service_over(vec![Vec::<language::Model>::new()]).await;`

Including a language already retired, so a repeated delete is a 404 rather than a silent
success — D16's filter makes both the same zero-row read.

### `async fn setting_the_default_clears_the_incumbent_before_setting_the_nominee()`

--- the default transition: one transaction, and the order the index forces ------

> `let (service, conn) = service_over(vec![`

**The assertion this box exists for.** `ux_languages_single_default` is immediate, so a
set before a clear fails on the statement — the order is forced by the schema, and the
only way to see it is the bound values, because both statements are the same SQL.

The shape is also pinned: BEGIN, two reads, two writes, COMMIT. The reads are inside the
transaction so they and the writes share a snapshot.

> `vec![stored_language(2, "pt", false)],`

the nominee

> `vec![stored_language(1, "en", true)],`

the incumbent

> `vec![stored_language(1, "en", false)],`

the clear

> `vec![stored_language(2, "pt", true)],`

the set

### `async fn setting_the_default_on_the_language_that_already_holds_it_writes_nothing()`

> `let (service, conn) = service_over(vec![`

Idempotent (§6): the nominee *is* the incumbent, so the transaction commits empty. A
caller cannot tell this from a transition, which is what makes a double-submitted form
harmless — and because nothing was written, nothing is invalidated either.

### `async fn setting_the_default_with_no_incumbent_issues_only_the_set()`

> `let (service, conn) = service_over(vec![`

A legitimate state — a fresh database, or one whose default was retired. There is
nothing to clear, so the `None` arm is a no-op and the set is the only write.

> `Vec::new(),`

no live language holds the flag

### `async fn setting_the_default_on_an_absent_code_rolls_back_without_writing()`

> `let (service, conn) = service_over(vec![Vec::<language::Model>::new()]).await;`

Resolved inside the transaction, so the 404 arrives before any write and the explicit
rollback runs — rather than the drop guard logging at `error!` about a unit of work
nobody terminated.

### `async fn an_unreachable_cache_does_not_fail_any_language_path()`

> `let (service, _conn) = service_over(vec![`

The fail-open posture across all four, including the transactional one: every forget
above ran against a dead Redis and none of them turned a committed write into an error
(§8, D37). The residue — the stale body until the TTL — is the accepted cost.

### `fn stored_key(id: i64, key: &str) -> resource_key::Model`

--- resource keys: scaffolding --------------------------------------------------

### `fn live_languages_of(pairs: &[(i64, &str)]) -> LiveLanguages`

Built by hand rather than through [`live_languages`]: the fields are private, but this
module is a child of the one that owns them, so no constructor has to exist on the
production side purely to let a test assemble one.

### `fn count_row(total: i64) -> BTreeMap<String, Value>`

A `BTreeMap` because that is the one `IntoMockRow` shape that can answer a projection
SeaORM builds from an expression rather than from an entity's columns.

### `async fn service_over_plan(`

[`service_over`] is generic over a *single* row type, and the paged read answers a
`COUNT(*)` row, then keys, then values, then languages — four shapes in one call. Rather
than widen that helper into something variadic, this one hands the builder over.

### `fn the_search_pattern_escapes_both_wildcards_and_the_escape_character_itself()`

--- resource keys: the pure helpers ---------------------------------------------

> `assert_eq!(key_search_pattern("GENERAL"), "%GENERAL%");`

security §6 [HARD], and the verification §5 asks for rather than the assumption it warns
against: SeaORM's `contains` is `format!("%{}%", s)` with no escaping, so a term of `%`
would match every key and a `_` would be a wildcard nobody asked for. All three
characters are neutralised in one pass — `\%` becomes `\\\%` and not `\\\\%`, which is
what a `replace("\\")` followed by a `replace("%")` would produce.

### `fn the_key_creation_model_writes_the_key_verbatim_and_stamps_nothing()`

> `let model = key_creation_model("  General_Save  ");`

The key is not folded, not trimmed (§12) — it is matched by exact equality against a
literal in the SPA's source, so a service that normalised it would break a lookup
silently. And every audit column is left unset, because `add` stamps them (CLAUDE
rule 6).

### `fn the_value_update_model_carries_neither_foreign_key()`

> `let model = value_update_model(9, "Guardar");`

**The in-place property, as an omission.** `language_id` and `resource_key_id` are the
pair under `ux_resource_values_language_key`; leaving them out of the SET list is what
makes it impossible for the replace path to move a translation onto a pair another live
row holds. A `Set` added here would reintroduce the contention with nothing to catch it.

### `fn a_body_naming_a_language_that_is_not_live_is_a_422_naming_lang()`

> `let languages = live_languages_of(&[(1, "en")]);`

The one rejection on this path the database is needed to detect (§6). It happens in the
resolution step, which runs before the first write — so the caller's other, perfectly
good entry is not written either.

### `fn two_entries_folding_to_one_language_are_refused_rather_than_last_one_wins()`

> `let languages = live_languages_of(&[(1, "en")]);`

§18 open question 15, answered defensibly at this layer: `en` and `EN` are two strings
the wire type cannot tell apart from two languages, and they parse to one `LanguageCode`.
Writing both would be a self-collision inside the transaction on create, or a silent
overwrite on replace with the response reporting whichever the fold kept. The handler
rejection box 22 provisions is better because it can name which entries collided; this
is the floor that keeps the service defensible without it.

### `fn resolution_keeps_the_body_order_and_pairs_each_entry_with_its_language_id()`

> `let languages = live_languages_of(&[(1, "en"), (2, "pt")]);`

The write loop consumes this in order and never resolves a code a second time, which is
what makes "resolve everything first" more than a pre-check.

### `fn the_replace_union_carries_the_dropped_language_the_body_never_names()`

> `let languages = live_languages_of(&[(1, "en"), (2, "pt")]);`

**§7's trap, in one assertion.** The body names `en` only; `pt` had a live value and is
being removed. `pt`'s catalogue is precisely the one that changed, and it appears in no
other part of this request — forgetting only the body's codes leaves it serving the
deleted translation for a full TTL.

### `fn the_replace_union_counts_a_language_in_both_halves_once()`

> `let languages = live_languages_of(&[(1, "en")]);`

A language present before *and* in the body is one catalogue, not two forgets. Free,
because the union is deduplicated by `language_id` — which is also why the newtype needs
no `Hash`.

### `fn a_value_in_a_retired_language_is_in_neither_the_union_nor_the_assembled_detail()`

> `let languages = live_languages_of(&[(1, "en")]);`

Language 2 is not live, so it is in neither index. Its stored value has no code to be
keyed by and no catalogue to forget — `delete_language` forgot that one when the
language was retired, and the localization read 404s before it would cache another. Both
halves drop it by *absence*, with no `is_deleted` condition written here (CLAUDE rule 5).

### `fn a_key_with_no_live_translations_assembles_to_an_empty_map_rather_than_being_dropped()`

> `let details = assemble_details(`

A legitimate state — a key created with an empty body, or one whose set was replaced
with an empty one. It is a row on the editing screen with no strings, not an absent row.

### `fn the_write_response_is_built_from_the_body_that_was_written()`

> `let detail = detail_of(`

Not a read-back: both write paths make the submitted set the live set exactly, so a
third statement asking the database to confirm what it was told would buy nothing. The
duplicate rejection above is what makes that safe.

### `async fn the_paged_read_escapes_the_term_binds_it_and_names_an_explicit_escape_clause()`

--- resource keys: the statements each path issues -------------------------------

> `let (service, conn) = service_over_plan(|db| {`

The whole of §5's read in one statement, because that is the only place most of it is
visible: the `ESCAPE` clause (security §6 [HARD]), the escaped term as a **bound
parameter** rather than interpolated text, the fixed `key` ascending order with no
client sort key anywhere near it, and D16's filter — which this service never writes
itself (CLAUDE rule 5). Postgres renders the escape character as the E-string `E'\\'`,
which is one backslash; the *pattern* is `$1` and never inlined.

### `async fn an_oversized_page_size_is_clamped_rather_than_rejected()`

> `let (service, conn) = service_over_plan(|db| {`

security §5 [HARD]: a caller asking for ten thousand rows is answered with two hundred
and a 200. Rejecting would be a 422 that teaches the client to retry the same request;
the bound exists to protect the server, and `Q::page` applies it.

> `let sql = statements_with_values(conn);`

The limit is a *bound* parameter, so the clamp is visible in the values and not in the
SQL text.

### `async fn a_populated_page_fetches_every_translation_in_one_further_read()`

> `let (service, conn) = service_over_plan(|db| {`

§5's "one additional read, not one per row". Four statements for two keys: count, page,
values, languages — and the value read names both key ids in one `IN`.

### `async fn a_create_naming_one_live_and_one_unknown_language_writes_nothing()`

> `let (service, conn) =`

§6's sharpest property, and §19 names it: resolution happens before the first write, so
a body with one good code and one bad one leaves no key behind. The transaction rolls
back explicitly rather than being dropped, so `UnitOfWork::drop`'s `error!` backstop
stays silent.

### `async fn a_create_inserts_the_key_then_its_values_inside_one_transaction()`

> `let (service, conn) = service_over_plan(|db| {`

The pair D17 is about: two independent durable writes would leave a key with no strings
behind on a failure between them, visible to every client of the public catalogue.

### `async fn a_replace_against_an_absent_id_is_not_found_and_writes_nothing()`

> `let (service, conn) =`

D16 makes an unknown id and a retired one the same zero-row read and the same 404, with
no `is_deleted` condition written to produce it. Resolved first, so it costs no write.

### `async fn a_replace_updates_in_place_inserts_the_new_and_retires_only_what_the_body_dropped()`

> `let (service, conn) = service_over_plan(|db| {`

§6 steps 4 and 5 together. `en` exists and stays — an `UPDATE` whose SET names neither
foreign key, so `ux_resource_values_language_key` is never contended. `fr` is new — an
`INSERT`. `pt` was live and is absent from the body — a soft delete. **No delete then
insert anywhere**, which is what the in-place rule buys.

### `async fn a_replace_with_an_empty_body_retires_every_live_value()`

> `let (service, conn) = service_over_plan(|db| {`

The only way to remove a translation, and the reason an empty body is meaningful rather
than a no-op: a replace is a replace.

### `async fn a_key_retire_reads_the_live_languages_before_it_writes_and_touches_no_value()`

> `let (service, conn) = service_over_plan(|db| {`

Two properties in one shape. The key is soft-deleted and **only** the key — no statement
names `resource_values`, because retirement does not cascade (§6). And the live-language
read that feeds §7's every-language invalidation runs *before* the delete, so a
persistence fault there fails a request that has written nothing rather than turning a
committed retirement into a 500.

### `async fn a_key_retire_against_an_absent_id_is_not_found_and_reads_no_languages()`

> `let (service, conn) =`

The 404 comes first, so a repeated delete costs one indexed read and nothing else.

### `async fn an_unreachable_cache_does_not_fail_any_resource_key_path()`

> `let (service, _conn) = service_over_plan(|db| {`

The fail-open posture across the three writes, including the two transactional ones
(§8, D37). Every forget above ran against a dead Redis — including the delete's loop
over every live language — and none of them turned a committed write into an error.

What a dead cache *cannot* show is that the right keys were forgotten. §7's map is the
test-agent's box against a real store; what is asserted here is only that failing to
reach it is not an error.
