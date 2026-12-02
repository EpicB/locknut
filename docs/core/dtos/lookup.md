# `src/core/dtos/lookup.rs`

One type lives here so far, [`LookupSummary`]: the element of the array the category read
returns, and the body each of the three writes that answers with a row returns.

### Why this one carries an id and [`LanguageSummary`](super::localization::LanguageSummary)
deliberately does not

The sibling module argues at length that a `language_id` on the wire would be a surrogate key
with no wire role, because a client addresses a locale by `code` — the same `code` it puts in
the next request. That argument turns on `code` being a **stable address**, and for a lookup it
is not: §16 decision 4 makes `lookup_type` immutable but leaves `code` editable, so an address
built from it would change under a client that is holding it. Hence §16 decision 5 — lookups
are addressed by id, languages by code — and hence `id` here. The divergence is a consequence
of a different mutability, not an inconsistency.

What is *not* here matches the sibling exactly. No `lookup_type`: the caller supplied it in the
path, so echoing it back is a constant dressed as data. No audit pair, no update pair, no
soft-delete pair — `created_by` is an actor id, and D16's filter means every row reaching this
type is live, so an `isDeleted: false` would be the same constant in a different costume.
[`lookup::Model`] derives no `Serialize` for exactly
this reason.

### `From<lookup::Model>` rather than `FromQueryResult`

[`LanguageSummary`](super::localization::LanguageSummary) is read straight out of the database
through `Repository::get_list_as::<T>`, which matches struct fields to columns **by name**.
That is not available here: the wire field is `id` and the column is `lookup_id`, and renaming
either to close the gap would cost the thing the other one is for — `id` is what §12 puts on
the wire, `lookup_id` is what the table calls it. So the read materializes `lookup::Model` and
converts, which is code-style §12's stated shape anyway (`From<Model>` in `dtos/`, the entity
ignorant of the wire).

### `Deserialize` is the cache round trip, and nothing else

§5 caches the **serialized wire body** of the category read, so a hit hands
`ReferenceDataService::lookups` a JSON string it has to parse back into
`Vec<LookupSummary>`. That is the only reason the derive is here. Nothing deserializes a lookup
summary from a *client*: the create and update request bodies are distinct types with their own
bounds (§12), and accepting this one as a request body would let a caller nominate the `id` it
is writing to (code-style §12 \[HARD\]).

### The `code` is lower-cased **here**, as it deserializes — and that is a spec repair

§12 requires the lookup `code` to be "lower-cased before write" and puts that on the boundary,
but nothing below the boundary enforces it: [`IReferenceDataService::create_lookup`] takes a
`&str` (§10) and its own doc says in as many words that "the lower-casing is the handler's
duty, not this method's". `ck_lookups_code_lowercase` is a **check constraint**, so a boundary
that forgot would turn a well-formed request into a **500 rather than a 422** — a client error
reported as a server fault, with the caller told to retry something that can never succeed.

[`deserialize_lower_case`] closes that, and the shape is
[`deserialize_canonical_email`](super::auth)'s: a `serde(deserialize_with = …)` transform
necessarily runs **before** the `validator` rules, so [`validate_lookup_code`] checks the exact
bytes the column will store and the pattern can be the real `^[a-z0-9_-]+$` instead of a
widened one that has to admit upper case. Three consequences worth stating:

- after the fold, every accepted `code` is pure lower-case ASCII, so `lower(code) = code` holds
  **by construction** and the check constraint is unreachable from any request path — it goes
  back to being the backstop for a write that did not come through the application, which is
  what the entity doc already calls it;
- the rule is bound to the *field*, so the create and update handlers cannot disagree about it
  and a third writer inherits it without knowing it exists — a fold written in each handler
  after `validated` is a convention, and conventions are what the next writer forgets;
- `to_ascii_lowercase`, not [`str::to_lowercase`]: it is length-preserving, so the folded value
  cannot outgrow the `VARCHAR(64)` the length rule just measured, and anything non-ASCII is
  *rejected* by the charset rule rather than folded into something that looks acceptable.

**A newtype was the other candidate and does not fit.** [`LookupType`] is one because the
category reaches a Redis key space and the guarantee has to travel into the service signature;
a `code` reaches no key space, §4 declines a newtype for it explicitly, and §10 fixes the
service parameter as `&str`. So there is no signature for the invariant to travel in, and the
remaining choice is only *where on the boundary* the fold happens.

Residue, stated rather than papered over: a struct literal in a test bypasses serde, exactly as
it does for the canonical email. No client can reach a struct literal.

[`IReferenceDataService::create_lookup`]: crate::core::services::general::reference_data::IReferenceDataService::create_lookup
[`LookupType`]: crate::core::lookup_type::LookupType

## `pub struct LookupSummary`

Carries no secret — a category's entries are served to unauthenticated visitors, which is
the whole point of the public read — so it derives `Debug` plainly. `PartialEq` is for the
tests that compare a read's result against an expected list, and for the cache round trip
(reference-data-crud technical-spec §12).

Serialized to camelCase (CLAUDE rule 12, code-style §12 \[HARD\]). All three field names
happen to be single words, so the attribute changes no byte today; it is here because the
rule is about the type, not about whether the current fields would notice.

### `pub id: i64,`

`lookups.lookup_id` (§16 decision 5).

### `pub code: String,`

Uniqueness is `ux_lookups_type_code`, over the live rows.

### `pub name: String,`

§16 records reference-data labels as plain strings.

## `impl From<lookup::Model> for LookupSummary`

### `fn from(model: lookup::Model) -> Self`

Takes the model by value so the two `String`s move rather than clone — every caller has
just read the row and has no further use for it. The `lookup_type` is dropped here rather
than never selected: the repository reads whole rows, and the narrowing is this
conversion's job.

## `const CODE_MAX_LEN: usize = 64;`

The two are the same number by intent, not coincidence: a value this rule admits is a value
the column accepts, so an over-long code is a 422 at the boundary rather than a 500 from an
INSERT. A test below pins the number so widening one side without the other fails here.

## `const NAME_MAX_LEN: u64 = 128;`

`u64` rather than `usize` because this one is consumed by `validator`'s `length` rule, whose
bounds are `u64`, and because that rule counts **characters** — which is what `varchar(128)`
counts too, so the two agree even for a name whose bytes outnumber its characters. Its
neighbour [`CODE_MAX_LEN`] is `usize` for the opposite reason: it is compared against `len()`
in a hand-written check, where the alphabet makes bytes and characters the same number.

## `fn deserialize_lower_case<'de, D>(deserializer: D) -> Result<String, D::Error>`

The module doc argues why this is here rather than in the two handlers, and why it is
`to_ascii_lowercase` rather than [`str::to_lowercase`]. Nothing is trimmed: a `code` is a
machine value, a surrounding space is a rejection by [`validate_lookup_code`]'s alphabet, and
silently accepting two spellings of one code would put two spellings under one
`ux_lookups_type_code`.

## `fn validate_lookup_code(code: &str) -> Result<(), ValidationError>`

Runs *after* [`deserialize_lower_case`], so the pattern is §12's literal `^[a-z0-9_-]+$` and
not a widened one admitting `A-Z`. That ordering is the whole point: what this function
measures and what the column stores are the same bytes.

Length and alphabet are one rule, as [`validate_reset_code`](super::auth) makes them one:
comparing `len()` (bytes) against a character bound is safe **only** because every accepted
byte is ASCII, so a multi-byte character fails the alphabet test before its width could be
misread as extra characters. Split into a `length` rule plus a charset rule, the two would
disagree about `países` — and the `length` half would be measuring a value the charset half is
about to reject anyway.

**Narrower than [`LookupType`](crate::core::lookup_type::LookupType), which admits no `-`.**
That difference is §12's and §4's, deliberate, and asserted in both directions in the two
modules' tests, because the category and the code sit in the same request body and a reader
will assume they match.

The error carries a static code and no payload; [`validated`](crate::web::controllers::validated) keeps
only failing field *names* regardless, so the caller's value reaches neither the 422 body nor
a log line (security §2 \[HARD\]).

## `fn validate_not_blank(name: &str) -> Result<(), ValidationError>`

Paired with a `length` rule rather than replacing it: `length` bounds the value, this rejects
the whitespace-only value `length(min = 1)` would happily accept as a run of spaces.

**Nothing is trimmed for storage.** A name is display text, the check is "is there anything
here", and silently rewriting what an administrator typed is a different decision from
refusing what they cannot have meant. `UpdateProfileRequest` treats the display name the same
way.

## `pub struct CreateLookupRequest`

Deserialize-only and distinct from `LookupSummary`, which is the response: accepting the
summary here would let a caller nominate the `id` it is writing to (reference-data-crud
technical-spec §12, §14; code-style §12 \[HARD\]).

`deny_unknown_fields` because a body that carries a field this type does not name is a client
that believes something untrue about the API, and telling it so with a 422 is cheaper than
silently ignoring the field and letting the belief persist. `UpdateProfileRequest` sets the
precedent, where it refuses a smuggled `role`.

Every failure below is one 422 `VALIDATION` through `crate::web::controllers::validated`, naming the
failing fields and never their values.

### `pub lookup_type: String,`

The one field of this body that carries **no `validator` rule**. Its grammar is
`crate::core::lookup_type::LookupType`'s, and the handler parses it into that newtype
before the service call, so a rule here would be the same check written twice with two
chances to drift — and the newtype is the one of the two that the service signature
actually requires. A rejection reports the newtype's constant field name, and the two
names for one concept are reconciled there rather than here.

Immutable after create (§16 decision 4), which is why `UpdateLookupRequest` has no
`lookup_type` — and why that type's `deny_unknown_fields` is load-bearing rather than
tidy.

### `pub code: String,`

Lower-cased as it deserializes, so `validate_lookup_code` checks the exact bytes the
column will store. Uniqueness is `ux_lookups_type_code`, and a collision is the
database's answer rather than a pre-check: the service translates it to a 409 (§6).

### `pub name: String,`

Bounded by the `VARCHAR(128)` column (§12), so an over-long name is a 422 rather than a
failed INSERT.

## `pub struct UpdateLookupRequest`

`lookupType` is deliberately absent, and `deny_unknown_fields` is what makes the absence mean
something (reference-data-crud technical-spec §12, §14). A category is a cache-key segment
(§7): moving a row between categories would have to forget two keys and would change the
identity of the thing being edited, so §16 decision 4 makes it immutable. Without
`deny_unknown_fields` a client sending `{"lookupType": "…", "code": …, "name": …}` would get
a 200 and a silently unmoved row — the API appearing to accept an operation it does not
perform. With it, that body is a 422.

The `id` is not here either: it is the path segment (§16 decision 5), and a body that could
also name one would be two addresses for one row with no rule about which wins.

### `pub code: String,`

One `serde` attribute and one rule, shared with `CreateLookupRequest::code`, so an edit
cannot introduce a spelling a create could not have.

## `mod tests;`

### `fn the_summary_serializes_to_exactly_the_three_camel_case_fields()`

> `let json = serde_json::to_string(&LookupSummary::from(stored_row()))`

The whole body as a literal, so both the key spellings and their order are pinned —
§5 caches these exact bytes, and §19's snapshot compares them.

### `fn the_conversion_drops_the_category_the_audit_pair_and_the_soft_delete_pair()`

> `let value = serde_json::to_value(LookupSummary::from(stored_row()))`

The omissions asserted as an exact key set rather than six `!contains` checks: a field
added to this struct without a reason lands here as a failure (§12). `lookupType` is the
one worth naming — the caller supplied it in the path, and echoing it back would be a
constant dressed as data.

> `let keys: Vec<&str> = object.keys().map(String::as_str).collect();`

`serde_json::Map` is key-ordered here (no `preserve_order` feature), so this list is
alphabetical; declaration order is what the literal-body test above pins.

### `fn a_lookup_list_body_round_trips_through_the_cache_shape()`

> `let served = vec![`

Why this type derives `Deserialize` at all: §5 caches the **serialized wire body** of
the category read, so a hit hands the service a JSON string it must parse back.
Dropping the derive — or renaming a wire field on one side only — fails here rather
than in a cached-hit path that quietly starts missing forever.

### `fn an_empty_category_round_trips_as_an_empty_array()`

> `let body = serde_json::to_string(&Vec::<LookupSummary>::new()).expect("an empty list");`

The case §5 makes cacheable on purpose: an empty category is a legitimate answer, so
`[]` has to survive the round trip like any other body. If it did not, the empty case
would miss the cache forever — the bug the decision to cache it exists to avoid.

### `fn a_body_from_another_shape_does_not_parse_into_the_current_one()`

> `assert!(serde_json::from_str::<Vec<LookupSummary>>(r#"[{"code":"pt"}]"#).is_err());`

The malformed-entry case: a body left by a previous response shape (or a truncated
write) is an `Err`, which the service's `cached_body` folds into a miss and one `WARN`.

### `fn a_mixed_case_code_is_lower_cased_as_it_deserializes()`

> `assert_eq!(accepted_create("PT", "Portugal").code, "pt");`

The spec repair, asserted at the boundary that performs it: §12 requires the fold,
`ck_lookups_code_lowercase` would answer a missing one with a 500, and the service
takes a `&str` and cannot re-check. What reaches the service is already folded.

### `fn the_fold_runs_before_the_charset_rule_and_not_after_it()`

> `assert_eq!(accepted_create("ISO3166-1", "ISO 3166-1").code, "iso3166-1");`

The ordering is what lets the pattern be §12's literal `^[a-z0-9_-]+$` rather than a
widened one admitting `A-Z`. Were the fold moved into the handlers — after
`validated` — this body would have to be rejected by an upper-case-blind rule, and
the test that catches the move is this one: an all-upper-case code is *accepted*, and
accepted as lower case.

### `fn every_accepted_code_is_storable_without_the_check_constraint_firing()`

> `for byte in u8::MIN..=u8::MAX {`

The construction argument, over the whole single-byte space rather than a sample: for
every byte, a code containing it is either rejected here or is already equal to its
own lower-casing — which is exactly the predicate `ck_lookups_code_lowercase` checks.
That is what makes the constraint unreachable from a request path, and therefore what
makes a mixed-case code a 422 rather than a 500.

### `fn a_code_may_carry_a_hyphen_where_a_category_may_not()`

> `assert_eq!(accepted_create("iso-3166", "ISO 3166").code, "iso-3166");`

§12's alphabet for a `code` is `[a-z0-9_-]`; §4's for a category is `[a-z0-9_]`. The
two sit in the same request body, so the difference is asserted from both sides —
`LookupType`'s tests hold the other half.

### `fn a_code_outside_the_alphabet_is_rejected_naming_only_the_field()`

> `for code in [`

None of these is on a blocklist: they fail because the rule admits `[a-z0-9_-]` and
nothing else, which is what makes a character nobody anticipated safe by default. The
reported field name is `code` and never the caller's value (security §2).

### `fn the_code_bound_is_the_column_width()`

> `` assert_eq!(CODE_MAX_LEN, 64, "`lookups.code` is varchar(64)"); ``

A code of exactly the column width is accepted and one character more is a 422 rather
than a failed INSERT. The constant is pinned to 64 so widening the column without
widening this — or the reverse — fails here.

### `fn a_blank_or_whitespace_only_name_is_rejected()`

> `for name in ["", " ", "\t", "\n", "   "] {`

`length(min = 1)` alone would accept a run of spaces — the display text would then be
a picker entry nobody can see. §12's "non-blank after trim" is the second rule.

### `fn a_name_is_stored_as_typed_and_not_trimmed()`

> `assert_eq!(accepted_create("pt", " Portugal ").name, " Portugal ");`

The check is "is there anything here", not "rewrite what the administrator typed":
surrounding whitespace passes the blank rule and survives into the service unchanged.

### `fn the_name_bound_is_the_column_width_and_counts_characters()`

> `` assert_eq!(NAME_MAX_LEN, 128, "`lookups.name` is varchar(128)"); ``

`validator`'s `length` counts characters and `varchar(128)` counts characters, so the
two agree even for a name whose bytes outnumber its characters — asserted, because a
byte-counting rule would reject a legitimate accented name 65 characters long.

### `fn both_failing_fields_are_reported_together()`

> `assert_eq!(`

One 422 naming every failure, not the first one — a client fixing one field at a time
is a round trip per field.

### `fn the_create_body_is_camel_case_and_refuses_anything_it_does_not_name()`

> `assert!(`

CLAUDE rule 12 from the request side: `lookupType`, not `lookup_type`. And a body
carrying a column this type does not name — an `id`, an `isDeleted`, a `createdBy` —
is a client believing something untrue about the API, told so with a 422 rather than
silently ignored.

### `fn a_create_body_missing_its_category_does_not_deserialize()`

> `assert_eq!(`

`lookupType` carries no `validator` rule — the handler parses it into a `LookupType` —
so the only thing standing between a category-less body and the service is serde's
required-field check. Asserted, because "no rule on the field" reads like "optional".

### `fn the_update_body_refuses_a_smuggled_category()`

> `assert_eq!(`

§16 decision 4: a category is immutable. Without `deny_unknown_fields` this body would
be a 200 and a silently unmoved row — the API appearing to accept an operation it does
not perform — and the cache key of the category it claims to move to would never be
forgotten. This is the assertion that keeps the attribute from being deleted as noise.

> `assert_eq!(`

The id is the path segment, not a body field, for the same reason.

### `fn the_update_body_folds_and_bounds_its_code_exactly_as_the_create_body_does()`

> `let updated = match accepted_or_rejected::<UpdateLookupRequest>(`

The two share one `serde` attribute and one rule, so an edit cannot introduce a
spelling a create could not have. Asserted rather than assumed: these are the two
writers §12 says must not disagree.
