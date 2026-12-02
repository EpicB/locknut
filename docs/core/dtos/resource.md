# `src/core/dtos/resource.rs`

Five types live here: one response and four request shapes.

| type | direction | belongs to |
|---|---|---|
| [`ResourceKeyDetail`] | response | the listing's elements, and the body both writes answer with |
| [`ResourceKeyQuery`] | request | `GET /api/admin/resource-keys`'s query string |
| [`CreateResourceKeyRequest`] | request | `POST /api/admin/resource-keys` |
| [`ReplaceTranslationsRequest`] | request | `PUT /api/admin/resource-keys/{id}/values` |
| [`TranslationInput`] | request | one entry of the two writes' translation set |

These are localization's wire types, and they are deliberately not in
[`localization`](super::localization). That module is the *public* language surface and the
written-down reason `GET /api/resources/{lang}` has no DTO at all; these five belong to the
administrator editing surface, which is a different reader, a different guard, and — unlike
every other localization response — not cached.

### `ResourceKeyDetail` — one row of the editing screen

`{ id, key, values }`, where `values` maps a language **code** to that language's text for this
identifier. Two things about that map are decisions rather than defaults.

**It is keyed by `code`, not by a language id.** §14 keeps every language id off the wire — a
language's address is its `code`, which is what the client already puts in
`GET /api/resources/{lang}` and in every administrator language path. This is a stated
divergence from the reference, whose `ResourceDetails` carries
`IDictionary<long, ResourceValuesForList>` keyed by `LanguageId` and therefore requires a client
that has fetched, and is holding, a table of surrogate keys. Keyed by code, the same map is
readable without one.

**It is a `BTreeMap` for the reason [`localization`](super::localization)'s catalogue is one**,
and that argument is not restated here — read it there. What differs is only the consumer: this
body is not cached (§5 keeps the editing screen uncached on purpose), so the byte stability buys
not a comparable cached copy but a stable snapshot (§19 snapshots this body) and a
`assert_eq!` on two responses that means something. A `HashMap` would make both of those a
per-process coin toss.

The keys of that map are **data**, so CLAUDE rule 12 has nothing to rename inside it; the rule
applies to the three field names around it, which is where the attribute sits.

### No `From<resource_key::Model>`, and that is not the residue the language summary has

Code-style §12 puts a DTO's conversion in `dtos/` as `From<Model>`, and
[`LookupSummary`](super::lookup::LookupSummary) is that shape. There is no such impl here
because there is no single model to convert: `values` comes from a **second read** — §5 fetches
the translations for the page's keys in one additional query, not one per row — so the type is
assembled from a key and a set of values that were never one row. A `From` would have to invent
an empty map and let a caller forget to fill it, which is worse than an honest struct literal in
the service that the compiler makes name every field.

### No type here crosses the boundary in both directions

[`ResourceKeyDetail`] has no `Deserialize`: the two response DTOs that have one derive it for the
cache round trip, and this read is the one in the slice deliberately left uncached (§5). The four
request types have no `Serialize`: request and response types stay distinct (code-style §12
\[HARD\]) — the response to a write is a [`ResourceKeyDetail`], which is what the row now *is*
rather than what was asked for, and a `Serialize` on a request body is how one ends up being
echoed into a log line.

### Where each §12 bound lives, and why the split is where it is

§12 bounds three things about a translation set: the value length, the number of entries per
request (≤100), and the key's own spelling (1..=128, never lower-cased). Only the first sits on
[`TranslationInput`], because only the first is a property of an *entry*. The entry count is a
property of the **list**, so it rides the two containing bodies — [`MAX_TRANSLATION_ENTRIES`] on
[`CreateResourceKeyRequest::values`] and [`ReplaceTranslationsRequest::values`] — and the key
rides the create body for the same reason.

All three are `validator` rules, which is what puts them **before** a transaction is opened:
[`validated`](crate::web::controllers::validated) runs them at the boundary, so an oversized body costs no
database work and never reaches a `UnitOfWork` (§12, Amendment 2 §F, risk 7). The service adds no
second bound of its own; a bound written twice is a bound with two chances to drift.

The nested rule is spelled `#[validate(nested)]` alongside the cap, so a body of 100 entries
whose 73rd `value` is empty is **one** 422 naming `values` — the outer field, not the inner one.
Amendment 2 §G already records that a rejection on this path cannot name *which* entry was
wrong: [`AppError::Validation`](crate::core::settings::error::AppError::Validation) carries `&'static str` field
names, which is exactly what makes it impossible to park a caller's value in one.

The cap is a hand-written [`Validate`] impl on [`TranslationSet`] rather than a derived
`length(max = …)` for a reason worth reading before "simplifying" it: every rule
`validator_derive` emits attaches **the value it rejected** to the error, so it requires
`Serialize` on the field's type — which would mean deriving `Serialize` on a request type
(code-style §12 \[HARD\]) and parking a hundred submitted translations inside an error value
(security §2 \[HARD\]). It does not compile. That it does not compile is the rule working.

### The wire half of `TranslationInput`, and one place the spec and the code differ

§10 describes `TranslationInput` as "a two-field pair of a validated `LanguageCode` and a
`String`" and writes `&[TranslationInput]` into the service signature. The type below cannot be
both that and a request body: [`LanguageCode`](crate::core::language_code::LanguageCode)
deliberately derives **no** `Deserialize`, because a serde-minted code is a second way past the
only constructor that validates, and its module doc says so in as many words. A wire type
holding one would reopen exactly that door. So what this module ships is the wire half, in the
shape its two siblings already established: a `String`, carrying no rule, parsed by the handler
into the newtype the service requires (CLAUDE.md — a disagreement between code and a document is
a bug in one of them, said rather than silently resolved).

The obligation that leaves on the service is worth stating loudly, because getting it wrong is a
security bug and not an untidiness: §7 requires a create or a replace to forget
`i18n:v1:res:{code}` for **every code in the body**, so each of these codes reaches a Redis key
space. A raw `String` must not travel that far — a segment still carrying a `:` could address a
namespace this slice does not own, which is the whole reason
[`LanguageCode`](crate::core::language_code::LanguageCode) exists. The handler parses each
entry before the service call, exactly as it already does for the language writes' `code` field,
and the service takes the validated form.

## `pub struct ResourceKeyDetail`

Carries no secret — it is text an unauthenticated visitor reads through
`GET /api/resources/{lang}` anyway — so it derives `Debug` plainly. `PartialEq` is for the
tests that compare an assembled detail against an expected one (reference-data-crud
technical-spec §12, §14).

Serialized to camelCase (CLAUDE rule 12, code-style §12 \[HARD\]). All three field names are
single words, so the attribute changes no byte today; it is here because the rule is about
the type, not about whether the current fields would notice.

### `pub id: i64,`

`resource_keys.resource_key_id` (§16 decision 5, §14). The public catalogue's map is
keyed by `key` and carries no id; this administrator surface is the one place the id
crosses the wire.

### `pub key: String,`

§16 decision 4; the entity module says why the spelling is stored exactly as sent.

### `pub values: BTreeMap<String, String>,`

Ordering by code is what makes two responses for one key byte-identical (module doc). The
repository excludes soft-deleted rows from every read (D16) and nothing here writes an
`is_deleted` condition to help it (CLAUDE rule 5).

## `const VALUE_MAX_LEN: u64 = 4096;`

Unlike every other length constant in `src/core/dtos/`, this one mirrors no column width: the column
is `TEXT NOT NULL` and the database imposes no bound at all (§3). So there is no INSERT this
number is protecting; what it protects is the request body, the transaction the replace path
holds while it writes up to a hundred of these (risk 7), and the catalogue response every one of
them is later concatenated into.

`u64` because `validator`'s `length` rule takes `u64` bounds — and because that rule counts
**characters**, which is the unit a translated string is written in. A byte bound would give a
Japanese or Arabic translator a third of the allowance an English one gets for the same
sentence, which is the opposite of what a localization system is for.

## `pub struct TranslationInput`

Deserialize-only and distinct from `ResourceKeyDetail`, which is the response: accepting the
detail here would let a caller nominate the `id` it is writing to (reference-data-crud
technical-spec §12; code-style §12 \[HARD\]).

`deny_unknown_fields` because a body carrying a field this type does not name is a client
that believes something untrue about the API — a `languageId`, a `resourceValueId`, an
`isDeleted` — and telling it so with a 422 is cheaper than ignoring the field. Here it also
refuses the reference's own spelling: `AddResourceValues` is `{ LanguageId, Value }`, and a
client ported from it fails loudly instead of silently writing every translation into
whichever language the handler happens to resolve.

Every failure below is one 422 `VALIDATION` through `crate::web::controllers::validated`, naming the
failing fields and never their values.

### `pub lang: String,`

The one field of this body that carries **no `validator` rule**. Its grammar is
`crate::core::language_code::LanguageCode`'s, and the handler parses it into that
newtype before the service call, so a rule here would be the same check written twice
with two chances to drift — and the newtype is the one of the two the service actually
requires, because §7 interpolates this value into `i18n:v1:res:{code}` when the write
invalidates. Holding it is the proof the check ran; a `String` cannot reach the key
builder at all.

A rejection reports the field name `lang`, the newtype's one constant. Here, unlike in
`CreateLanguageRequest`, the wire name and the reported name are the same word.

The unknown-language rejection is the service's (§6), and the one failure here that needs
the database to detect.

### `pub value: String,`

Not trimmed and not folded, and deliberately not rejected for being blank once trimmed,
unlike the two display-name fields in this slice: a display name has to be pickable by a
human reading a list, while a translated string is content (§12).

`min = 1` because an empty string is the one value that would read as an instruction:
omission from a replace body retires the row (§6), and accepting `""` would give that
operation a second spelling that instead stores an invisible string — only one of the two
forgets the right cache keys.

## `const KEY_MAX_LEN: u64 = 128;`

The two are the same number by intent, exactly as `dtos/lookup.rs`'s `NAME_MAX_LEN` mirrors its
column: a value this rule admits is a value the column accepts, so an over-long key is a 422 at
the boundary rather than a 500 from an INSERT. `u64` because `validator`'s `length` rule takes
`u64` bounds.

## `const MAX_TRANSLATION_ENTRIES: usize = 100;`

Checked at the boundary, **before** a transaction is opened, which is the whole point of the
number (§12, Amendment 2 §F, risk 7). The replace path holds a `UnitOfWork` open while it writes
one row per entry and reads the key's existing set; a body of ten thousand entries would hold
that transaction, and the row locks under it, for as long as the writes took. Refusing it costs
one `Vec::len`.

It is deliberately **not** a bound the service repeats. A service may assume its inputs are
well-formed; the same check written at two layers is a check with two chances to drift, and the
copy that drifted would be the one guarding the transaction.

`usize` because it is compared against `Vec::len` in [`TranslationSet`]'s hand-written
[`Validate`] impl rather than handed to a `validator` rule — see that impl for why it has to be
hand-written.

## `pub struct TranslationSet(pub Vec<TranslationInput>);`

A newtype over the `Vec` rather than a bare field, because **the cap cannot be written as a
derived `validator` rule and that is a good thing** (§12). Every rule `validator_derive`
emits — `length`, `custom`, `range`, all of them — calls `ValidationError::add_param` with
*the value it rejected*, so it requires `Serialize` on the field's type. On a
`Vec<TranslationInput>` that would mean deriving `Serialize` on a request type, which
code-style §12 \[HARD\] and this module's doc both refuse, and it would park a hundred
submitted translations inside an error value that security §2 \[HARD\] wants carrying
nothing. It does not compile, and that it does not compile is the rule working. Hand-writing
the check keeps the error a bare static code.

Transparent on the wire: a newtype struct deserializes from the JSON array itself, so
`{"values": [ … ]}` is unchanged by its presence.

One type for both bodies, so a replace cannot store a set a create could not have.

The field is `pub` rather than hidden behind an accessor because this type carries **no**
guarantee — unlike `LanguageCode`, whose private field is the proof its validator ran,
nothing here is proved by construction. The check runs in `crate::web::controllers::validated` like
every other boundary rule, and pretending otherwise with a private field would be a promise
this type does not keep.

## `impl Validate for TranslationSet`

### `fn validate(&self) -> Result<(), ValidationErrors>`

A body of ten thousand entries is refused after one `Vec::len`, without validating ten
thousand values — which is the same argument §12 makes for checking the cap before a
transaction, applied one layer earlier. Whichever branch fails, the field name the caller is
told is `values`: `merge_self` files both under the containing field, and Amendment 2 §G
records that a 422 on this path cannot name an entry.

## `const SEARCH_MAX_LEN: u64 = 128;`

A term longer than the widest key it could match is a term that matches nothing, so the bound
costs the caller no reachable query. What it buys is that the string the impl escapes and
interpolates into a `LIKE … ESCAPE` pattern (security §6 \[HARD\]) is bounded before it gets
there.

## `fn validate_not_blank(key: &str) -> Result<(), ValidationError>`

The third copy of this function in `src/core/dtos/`, beside `lookup.rs`'s and `localization.rs`'s, and
duplicated on purpose for the reason those two are: each module owns the rules of the bodies it
declares, and a shared helper in `dtos/mod.rs` would make `mod.rs` hold logic (code-style §8).

**Nothing is trimmed for storage**, and here that is load-bearing rather than a stylistic echo
of its two siblings: a resource key is matched by *exact equality* against a literal in the
SPA's source (§12, and the entity module doc), so rewriting what an administrator typed would
silently create a key no client can look up. The check is "is there anything here"; the answer
is stored as sent.

## `fn default_page_size() -> u64`

Not a second constant. §12 fixes the *ceiling* and says nothing about the default, and inventing
a smaller number here would put a second page-size policy in the codebase for the first paged
endpoint to disagree with the second about. Defaulting to the ceiling is also the only default
that cannot surprise: a client that sends nothing gets the largest page the endpoint is ever
willing to produce, which is bounded by construction.

## `pub struct ResourceKeyQuery`

The first query-parameter DTO in the application, so two things about it are precedents
rather than local choices (reference-data-crud technical-spec §5, §12).

`pageIndex` defaults to 0 and `pageSize` to `default_page_size`.

`pageSize` is clamped, never rejected (§12, security §5 \[HARD\]) — and the clamping is
`Q::page`'s, not this type's, which is why there is no `range` rule here. Adding a `max` rule
here would turn a ten-thousand-row request into a 422 and teach a client to retry a request
the server was happy to serve. `pageIndex` needs no rule for the opposite reason: §12
requires it to be ≥0 and `u64` *is* that rule, enforced by serde before any code here runs.

`deny_unknown_fields` for the reason the request bodies in this slice have it, plus one
specific to a query string: `sortingColumn` is the reference's parameter for this screen and
the dynamic sort surface D14 replaced with a per-entity allowlist. §10 fixes the order as
`key` ascending and `resource_key` declares no `sortable:` allowlist, so there is no client
sort key to admit (CLAUDE rule 8). Without `deny_unknown_fields` a ported client sending
`?sortingColumn=createdOn` would get a 200 and an order it did not ask for; with it, that is
a 422.

Stated rather than left to the caller: this type is read from the query string by
`validated_query` and from nowhere else, so the one place it could be described as a header or
a path segment is a place it would be described wrongly.

### `pub search: Option<String>,`

`Option` rather than an empty-string default, because "no filter" and "filter on the
empty string" reach the service as different arguments and only the first should skip the
`LIKE` entirely (§12). Not trimmed and not folded here: the impl escapes `\`, `%` and `_`
and builds the pattern under an explicit `ESCAPE` clause (§5, security §6 \[HARD\]), and
pre-chewing the term at the boundary would put half of that rule in a second place.

### `pub page_index: u64,`

`u64` is §12's "≥0" rule, enforced by serde before any code here runs, so a negative
value is a 422 through `crate::web::controllers::validated_query` rather than a page index that
wrapped.

### `pub page_size: u64,`

Clamped downstream by `Q::page`, not here (§12, security §5 \[HARD\]).

## `pub struct CreateResourceKeyRequest`

Deserialize-only and distinct from `ResourceKeyDetail`, which is the response: accepting the
detail here would let a caller nominate the `id` it is writing to (reference-data-crud
technical-spec §12, §14; code-style §12 \[HARD\]). Its `values` is a map where this one is a
list, because a list is the only shape that can carry two entries for one language — which
is a rejection, and a rejection needs to be *expressible* before it can be refused.

The reference's `AddResource { Key, ICollection<AddResourceValues> }` gets the together-or-
not-at-all shape right and is adopted almost as-is (§12); the service writes both halves in
one `UnitOfWork` (D17, §6).

### `pub key: String,`

The one string field in this slice with no `deserialize_with` fold, and the absence is
the decision (§12): `GENERAL_SAVE` is matched by exact equality against a literal in the
SPA's source, so folding its case would store a key no client can look up.
`CreateLookupRequest::code` folds for exactly the opposite reason — it is a machine value
under a `ck_…_lowercase` check constraint — and the two sitting a module apart is why
both say so.

No alphabet rule either. A key is arbitrary text (§14 says so where it explains why the
*id* is the path segment), so there is no grammar to check beyond "there is something
here and it fits the column".

Uniqueness is `ux_resource_keys_key`, partial over live rows, and a collision is the
database's answer rather than a pre-check: the service translates it to a 409 (§6).

### `pub values: TranslationSet,`

`nested` runs `TranslationSet`'s own impl — the cap, then each entry's rules — so `values`
is the field a 422 names whether the list was too long or one entry's `value` was (§12).
Two entries naming one language are **not** rejected here and cannot be: `en` and `EN`
are two distinct wire strings that fold to one `LanguageCode`, and this type cannot see
the collision because it has not parsed anything. The handler does, before the service
call (Amendment 2 §G).

## `pub struct ReplaceTranslationsRequest`

One field, and a struct rather than a bare `Vec<TranslationInput>` (reference-data-crud
technical-spec §12, §14). A top-level JSON array would work and is shorter; it is declined
because a body that is an array has nowhere to grow a second field and no
`deny_unknown_fields` to refuse one, and because `{"values": […]}` is the same shape as the
create body's list — one wire spelling for one concept across both writes.

`key` is deliberately absent, and `deny_unknown_fields` is what makes the absence mean
something. A key's spelling is immutable (§16 decision 4): `resource_keys` has no update
columns at all, so `Repository::update` on one would stamp nothing, and there is no endpoint
that renames a key. Without `deny_unknown_fields` a client sending
`{"key": "…", "values": […]}` would get a 200 and a silently unrenamed row, which is the API
appearing to accept an operation it does not perform. With it, that body is a 422.

The `id` is not here either: it is the path segment (§16 decision 5), and a body that could
also name one would be two addresses for one row with no rule about which wins.

The replace-not-merge shape is why an empty `values` is meaningful rather than a no-op, and
why `TranslationInput::value` refuses `""` rather than treating it as a second spelling of
the same intent.

### `pub values: TranslationSet,`

One bound, shared with `CreateResourceKeyRequest::values`, so a replace cannot store a
set a create could not have.

## `mod tests;`

### `fn the_detail_serializes_to_exactly_the_three_camel_case_fields()`

> `let json = serde_json::to_string(&saved()).expect("the detail serializes");`

The whole body as a literal, so both the key spellings and their order are pinned. Field
order in a serde struct is declaration order; the map's order is its own, and it is `en`
before `pt` although the map was built the other way round.

### `fn the_detail_carries_no_audit_or_soft_delete_field_and_no_language_id()`

> `let value = serde_json::to_value(saved()).expect("the detail serializes");`

The omissions as an exact key set: a field added to this struct without a reason lands
here as a failure. `values` being keyed by code rather than by id is the divergence from
the reference's `IDictionary<long, …>` worth naming — §14 keeps every language id off
the wire.

> `let keys: Vec<&str> = object.keys().map(String::as_str).collect();`

`serde_json::Map` is key-ordered here (no `preserve_order` feature), so this list is
alphabetical; declaration order is what the literal-body test above pins.

### `fn the_values_map_serializes_byte_identically_whatever_order_it_was_built_in()`

> `let mut built_backwards = BTreeMap::new();`

Why `BTreeMap` and not `HashMap`, asserted where the claim is made rather than only in
the module that first made it. This body is not cached, so what stands on the property is
§19's snapshot and any test comparing two responses; with a `HashMap` both would hold by
luck, per process.

### `fn a_key_with_no_live_translations_serializes_its_map_as_an_empty_object()`

> `let json = serde_json::to_string(&ResourceKeyDetail {`

A reachable state, not a hypothetical: replacing a key's set with an empty one retires
every translation (§6). `{}` rather than `null`, for the reason `data` is `[]` rather
than `null` — a client should not have to tell an absent map from an empty one.

### `fn the_administrator_listing_body_is_a_page_of_details()`

> `let body = serde_json::to_string(&Page {`

The two halves of §14's `200 Page<ResourceKeyDetail>` row meeting, as the bytes the
endpoint will actually return. The count is deliberately larger than the page: the
listing reports matches, not rows returned.

### `fn a_well_formed_entry_keeps_both_fields_exactly_as_sent()`

> `let entry = accepted_entry("pt-BR", " Guardar ");`

Nothing is folded and nothing is trimmed on the way in: the text is content, and the tag
is folded by `LanguageCode::parse` in the handler rather than here.

### `fn the_lang_field_carries_no_rule_so_the_handler_is_the_only_grammar()`

> `assert_eq!(accepted_entry("en:rl\n", "Save").lang, "en:rl\n");`

Reads as a hole and is the design: the grammar is `LanguageCode`'s, and a `validator`
rule here would be the same check with a second chance to drift. So an entry whose code
is nonsense **deserializes and validates**, and is rejected by `LanguageCode::parse`
before the service — which is also the parse the invalidation depends on, because the
code reaches `i18n:v1:res:{code}`. If somebody adds a rule here, this test fails and
they have to decide which of the two is the grammar.

### `fn an_entry_missing_a_field_does_not_deserialize()`

> `for body in [r#"{"value":"Save"}"#, r#"{"lang":"en"}"#, "{}"] {`

Neither field is optional, and `lang`'s absent `validator` rule reads like "optional" and
is not — serde's required-field check is the only thing between a language-less entry and
the handler.

### `fn an_entry_refuses_anything_it_does_not_name_including_the_references_own_field()`

> `for smuggled in [`

A body carrying a field this type does not name is a client believing something untrue
about the API, told so with a 422 rather than silently ignored. `languageId` is the one
worth naming: it is the reference's `AddResourceValues` spelling, and a client ported
from it must fail rather than quietly write into the wrong language.

### `fn an_empty_value_is_rejected_because_removing_a_translation_has_another_spelling()`

> `assert_eq!(`

§6 retires a translation by **omitting** its language from a replace body. Accepting `""`
would give that operation a second spelling that instead stores an invisible string —
and only one of the two forgets the right cache keys.

### `fn a_whitespace_only_value_is_accepted_because_a_translation_is_not_a_display_name()`

> `assert_eq!(accepted_entry("en", " ").value, " ");`

The deliberate difference from the two name fields in this slice, asserted so it reads as
a decision rather than a forgotten rule: a locale whose right answer is a single space
is ordinary, and a translator is not choosing a label somebody has to pick out of a list.

### `fn the_value_bound_is_four_thousand_and_ninety_six_characters_and_counts_characters()`

> `assert_eq!(`

The one length constant in `src/core/dtos/` that mirrors no column: `resource_values.value` is
`TEXT` and the database bounds nothing (§3). `validator`'s `length` counts characters, so
a translation of 4096 multi-byte characters is accepted — a byte bound would hand a
Japanese translator a third of the allowance an English one gets.

### `fn entries(n: usize) -> serde_json::Value`

---- the two containing bodies ------------------------------------------------------

The entry cap and the key bound live here rather than on `TranslationInput`, because
neither is a property of an entry (module doc). What these pin is that they are
`validator` rules — which is what puts them ahead of the transaction (§12, risk 7).

### `fn a_create_body_keeps_the_key_exactly_as_sent_including_its_case()`

> `let request = match accepted_or_rejected::<CreateResourceKeyRequest>(&create_body(`

The one string field in this slice with no fold, and the absence is the decision: a key
is matched by exact equality against a literal in the SPA's source, so lower-casing it
would store a key no client can look up. The sibling `dtos/lookup.rs` folds its `code`
for the opposite reason, which is why both modules say so.

### `fn the_key_bound_is_one_to_a_hundred_and_twenty_eight_and_rejects_a_blank()`

> `for key in ["", &"K".repeat(bound + 1), "   ", "\t\n"] {`

Empty, over-long, and whitespace-only all land on the same field name — the last is
what the `length(min = 1)` rule alone would happily accept as a run of spaces.

### `fn a_hundred_entries_are_accepted_and_a_hundred_and_one_are_not()`

> `assert_eq!(`

§12's cap, checked at the boundary so an oversized body never opens a transaction
(Amendment 2 §F, risk 7). Asserted on **both** bodies: the replace path is the one that
holds a `UnitOfWork` open while it writes one row per entry, so a cap present on only
one of the two would be missing from the worse half.

### `fn an_empty_translation_set_is_accepted_by_both_bodies()`

> `assert!(`

A key with no text yet is a legitimate state on the create path, and on the replace path
an empty set is the *only* way to retire every translation — omission is how a
translation is removed (§6). Rejecting it would leave that operation unspellable.

### `fn a_bad_entry_inside_the_list_is_one_rejection_naming_the_outer_field()`

> `let too_long = serde_json::json!([{ "lang": "en", "value": "a".repeat(4097) }]);`

`#[validate(nested)]` is what runs each entry's own rules; without it a 4097-character
translation would sail past the boundary and be refused by nothing. The reported name is
`values`, not `value` and not `values[0].value` — Amendment 2 §G records that a 422 on
this path cannot name which entry was wrong, and this is where that shows.

### `fn two_entries_naming_one_language_deserialize_here_because_this_layer_cannot_see_it()`

> `let colliding = serde_json::json!([`

Reads as a hole and is the design (Amendment 2 §G). `en` and `EN` are two distinct wire
strings; they collide only once `LanguageCode::parse` has folded them, which happens in
the handler. So this layer accepts the body and the handler rejects it — asserted here
so nobody "fixes" it by comparing raw strings, which would miss `EN` against `en`.

### `fn neither_body_accepts_a_field_it_does_not_name()`

> `for smuggled in [`

`id` on the create body is the one that matters most: the create path assigns it, and a
caller that could nominate one would be choosing the row it writes. `key` on the replace
body is the second: `resource_keys` has no update columns, so a body that appeared to
rename a key would get a 200 and change nothing.

### `fn a_create_body_missing_either_field_does_not_deserialize()`

> `for body in [r#"{"key":"GENERAL_SAVE"}"#, r#"{"values":[]}"#, "{}"] {`

Neither field is optional. An absent `values` is *not* the same as an empty one: the
first is a client that forgot, the second is a deliberate key with no text.

### `fn query(uri: &str) -> Result<ResourceKeyQuery, ()>`

---- the listing's query string -------------------------------------------------------

Driven through `Query::try_from_uri`, which is the extractor the handler actually uses, so
these assert the whole path a query string takes rather than serde in isolation.

### `fn a_bare_path_is_a_valid_listing_request()`

> `let parsed = query("/api/admin/resource-keys").expect("a bare path is a valid query");`

The editing screen's first request, before anybody has typed: no filter, first page,
the largest page the endpoint will ever produce.

### `fn an_oversized_page_size_deserializes_and_is_left_for_the_clamp()`

> `let parsed = query("/api/admin/resource-keys?pageSize=10000").expect("it deserializes");`

security §5 [HARD] requires the clamp, not a refusal. There is deliberately no `range`
rule on this field: `Q::page` clamps to `MAX_PAGE_SIZE`, so a caller asking for ten
thousand rows gets two hundred and a 200. A 422 here would teach a client to retry a
request the server was happy to serve — this is the test that catches somebody adding
one.

### `fn a_negative_page_index_does_not_deserialize_at_all()`

> `assert!(query("/api/admin/resource-keys?pageIndex=-1").is_err());`

§12's "≥0", enforced by the field's type rather than by a rule: there is no signed value
that could reach the service and wrap. `pageSize` gets the same protection for free.

### `fn a_search_term_containing_a_wildcard_reaches_the_boundary_untouched()`

> `let parsed =`

Nothing is escaped, trimmed, or folded here: the impl escapes `\`, `%` and `_` under an
explicit `ESCAPE` clause (§5, security §6 [HARD]), and pre-chewing the term at the
boundary would put half of that rule in a second place — where the two halves could
disagree about a backslash.

### `fn the_query_refuses_the_references_sort_parameter()`

> `assert!(query("/api/admin/resource-keys?sortingColumn=createdOn").is_err());`

D14 replaced the dynamic sort surface with a per-entity allowlist, and §10 fixes this
listing's order as `key` ascending. `deny_unknown_fields` is what turns a ported
client's `?sortingColumn=…` into a 422 instead of a 200 in an order it did not ask for.

### `fn the_translation_set_describes_itself_as_an_array_of_entries()`

[`TranslationSet`] deserializes from the JSON array itself, so a schema describing it as
an object wrapping a field would describe a body no client sends. The derive on a
single-field tuple struct produces the inner type's schema, which is the array; asserted
because the alternative failure is silent — a document that reads plausibly and is wrong.

### `fn the_detail_describes_its_values_as_an_unenumerated_string_map()`

The keys are language codes, which are rows in a table rather than a fixed set, so a
document that enumerated them would be stale the first time a language is added.

### `fn the_query_declares_exactly_its_three_camel_case_parameters()`

The parameter derive reads the same `rename_all` the deserializer does, so `page_index`
reaches the document as `pageIndex`. A fourth parameter here would be a parameter
`deny_unknown_fields` refuses with a 422 — the document and the extractor have to agree on
the list, and this is where that is checked.
