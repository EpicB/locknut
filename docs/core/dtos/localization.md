# `src/core/dtos/localization.rs`

Three types live here. [`LanguageSummary`] is the element of the array the language-list
endpoint returns — and, unchanged, the body the two administrator writes answer with.
[`CreateLanguageRequest`] and [`UpdateLanguageRequest`] are those writes' request bodies.
The catalogue endpoint has no type here at all, which is the other half of what this module
documents — an absence is only readable if something says it was chosen.

**Bare `§` references in this module are to the db-driven-i18n spec**, as they always were.
The reference-data-crud spec that added the two request types is cited by name every time,
because two documents now have a §12 and only one of them is about this file's response type.

### The four fields, and the columns that are not among them

`languages` has eleven columns (`m20260727_000005_create_languages`); four cross the wire.
**`language_id` does not**, and that is the point of a distinct type rather than a
serializable entity: the client addresses a locale by `code` — the same `code` it then puts
in `GET /api/resources/{lang}` — so the surrogate key has no wire role, and an endpoint
that carried it anyway would be a place ids leak from (technical-spec §9). Neither do the
audit pair, the update pair, or the soft-delete pair: `created_by` is an actor id, and
`is_deleted` is an answer to a question no live row asks — D16's filter means every row
reaching this type is live, so a `false` on the wire would be a constant dressed as data.
[`language::Model`](crate::core::entities::language::Model) deliberately derives no
`Serialize` for exactly this reason, and its module doc points here.

### Why this type derives `FromQueryResult`, and what that does not mean

[`LanguageSummary`] is the **first type in `src/core/dtos/` to name `sea_orm`**, so the reason is
written down rather than left to look like something that slipped through. Technical-spec §4
reads the language list through `Repository::get_list_as::<T>`, and §8 fixes the service
signature at `Result<Vec<LanguageSummary>, AppError>`: the read's deserialization target and
the wire element are the same four values, so they are the same type. Deriving both
`Serialize` and [`FromQueryResult`] is what makes that one type instead of two — there is no
second projection struct, and **the read never materializes a `Model` to convert from**.

That argument covers the read, and it once ended "and there is therefore no
`impl From<language::Model>`" — which was true of the read and false of the module the moment
the language *writes* landed. `POST /api/admin/languages` and `PUT /api/admin/languages/{code}`
each read their row back as a [`language::Model`](crate::core::entities::language::Model) and
answer with this type, so a `Model` → [`LanguageSummary`] conversion does now exist — as
`language_summary`, a private function in `src/services/general/reference_data.rs`. Code-style §12 puts
that conversion **here**, beside [`LookupSummary`](super::lookup::LookupSummary)'s
`From<lookup::Model>`, and the function's own doc says so; it lives in the service only because
the box that first needed it could not edit this file. What is left is one `impl` and one call
site — plus the test that pins it, which sits in that service's `#[cfg(test)]` module
and belongs to another agent, which is why the move is outstanding rather than done in passing.
So the absence of a `From` impl here is now **organisational residue, not a consequence of the
read's shape**, and this paragraph exists so the next reader does not re-derive the retired
reason.

Code-style §12 is not bent by this. What it forbids is the *entity* knowing about the DTO,
and that direction is untouched: the dependency here runs DTO → `sea_orm`, never entity →
`dtos`. `language.rs` still knows nothing about this file.

The consequence, stated as what it is: **the field names are load-bearing.** `FromQueryResult`
matches each field against a column of that name, so `code`, `name`, `is_rtl` and `is_default`
are the `languages` column names spelled exactly, and renaming a field breaks a read that
still compiles. `#[serde(rename_all = "camelCase")]` is what keeps that from costing the wire
anything: the Rust names track the columns, the JSON names are camelCase, and the two never
have to agree (CLAUDE rule 12, code-style §12 \[HARD\]). The test that pins each
field name against `language::Column::…as_str()` is there so the break is a red test rather
than a runtime `AppError::Database`.

**It does not narrow the `SELECT`.** Matching a field against a column of the same name
decides what a row is decoded *into*, not what the statement asks for: the read fetches every
one of the eleven `languages` columns and this type keeps four. The mechanism, and why no
combination of the current repository surface emits a narrower query, is written down on
[`Repository::get_list_as`](crate::infrastructure::persistence::Repository::get_list_as) and deliberately not copied
here — a cross-reference cannot drift out of step with the method it describes. At this
table's shape the seven unread columns cost nothing worth naming, and narrowing them away
would be a new repository capability, not a change to this module.

### No DTO for the catalogue, on purpose

`GET /api/resources/{lang}` returns `BTreeMap<String, String>` — the identifier→text map
itself, serialized by `Json` at the top level with **no envelope** (technical-spec §9,
decision 7). There is no struct to write: the keys are *data*, so CLAUDE rule 12 has nothing
to rename, and every mainstream SPA translation layer consumes a flat map directly, so a
`{ "language": …, "values": … }` wrapper would buy an unwrap on every client and nothing
else. The price is accepted and named in decision 7: per-bundle metadata later is a breaking
change.

**A `BTreeMap` rather than a `HashMap`, and that is a wire decision, not a taste.** A
`BTreeMap` serializes in key order, so the same catalogue produces the same bytes every
time; a `HashMap` would reorder between processes and even between runs. Two things depend on
that. Technical-spec §5 caches the *serialized response body*, so a cached body and a
freshly-built one have to be comparable at all for the cache to be verifiable; and §17's
router test asserts two requests for one language return **byte-identical** bodies, which is
only a meaningful assertion — indeed only a satisfiable one — because the map is ordered.
Swapping the map type would turn that test red, which is the intended way to find out.

### A note on where the type lives

[`IssuedTokens`](crate::core::services::general::auth::IssuedTokens) is the precedent for keeping a
service's return type *out* of `dtos/`, with the wire DTO mapping `From` it. This type is
deliberately the other case: technical-spec §8 writes `LanguageSummary` straight into the
trait signature, and unlike a token pair there is nothing for a domain twin to add — it would
be the same four fields, a `From`, and a third place a column rename has to reach. So the
trait names a `dtos` type here, and that inward-pointing edge is the divergence, recorded
rather than discovered.

## `pub struct LanguageSummary`

Carries no secret and no identifier, so it derives `Debug` plainly — there is nothing here a
log line should not hold. `PartialEq` is for the tests that compare a read's result against
an expected list, which is the whole of what the list endpoint does.

Serialized to camelCase (CLAUDE rule 12, code-style §12 \[HARD\]): `isRtl` and `isDefault` on
the wire, snake_case in Rust — where the field names must instead match the `languages`
columns, because `FromQueryResult` deserializes technical-spec §4's read straight into this
type (see the module doc). `Deserialize` is here for **one** reason and it is not a request
body: technical-spec §5 caches the *serialized* language-list response, so a cache hit hands
`LocalizationService::languages` a JSON string it must parse back into `Vec<LanguageSummary>`
— the derive is the cache round trip, and `rename_all` covers both directions so the bytes
written and the bytes read agree by construction. Nothing deserializes a language summary
from a *client*: no handler takes one, and the request types for these fields are
`CreateLanguageRequest` and `UpdateLanguageRequest` below — deliberately distinct from this
one (code-style §12 — request and response types stay separate, and this type remains a
response type). That separation is what keeps `isDefault` off every request body: it is a
field of the *language*, so it belongs on the response of every write, and on the body of
none (reference-data-crud technical-spec §12, §16 decision 3).

### `pub code: String,`

Guaranteed lower case by `ck_languages_code_lowercase` rather than by anything here
(technical-spec §1). Being the address is the reason no `language_id` is on the wire.

### `pub name: String,`

The `languages.name` column (technical-spec §1).

### `pub is_default: bool,`

A database invariant, not a convention: `ux_languages_single_default` is a partial unique
index over exactly the live rows where it is set (technical-spec §1).

## `const NAME_MAX_LEN: u64 = 64;`

The two are the same number by intent, not coincidence: a name this rule admits is a name the
column accepts, so an over-long endonym is a 422 at the boundary rather than a 500 from an
INSERT. A test below pins the number so widening one side without the other fails here.

`u64` because `validator`'s `length` rule takes `u64` bounds — and because that rule counts
**characters**, which is what `varchar(64)` counts too, so the two agree even for an endonym
whose bytes outnumber its characters. That is not hypothetical here: every non-Latin endonym
this column exists to hold is multi-byte, and a byte-counting bound would reject names the
database would have stored.

## `fn validate_not_blank(name: &str) -> Result<(), ValidationError>`

Paired with a `length` rule rather than replacing it: `length` bounds the value, this rejects
the whitespace-only value `length(min = 1)` would happily accept as a run of spaces. A language
whose endonym is three spaces is an unpickable row in every language picker in the product.

**Nothing is trimmed for storage.** The check is "is there anything here", not "rewrite what the
administrator typed"; `UpdateProfileRequest` and `dtos::lookup`'s twin of this function treat a
display name the same way, and this is the third instance of one rule rather than a fourth
spelling of it.

The error carries a static code and no payload; [`validated`](crate::web::controllers::validated) keeps
only failing field *names* regardless, so the caller's value reaches neither the 422 body nor a
log line (security §2 \[HARD\]).

## `pub struct CreateLanguageRequest`

Deserialize-only and distinct from `LanguageSummary`, which is the response: accepting the
summary here would let a client set `isDefault` on a create, which is the one thing §16
decision 3 exists to prevent (reference-data-crud technical-spec §12, §14; code-style §12
\[HARD\]).

`isDefault` is absent, and `deny_unknown_fields` is what makes the absence mean something.
A new language is **never** the default (§16 decision 3): the flag moves only through
`PUT /api/admin/languages/{code}/default`, in one transaction that clears the incumbent
before setting the nominee, because `ux_languages_single_default` is immediate. Two
mechanisms enforce that and they answer different callers.
`ReferenceDataService::create_language` writes `Set(false)` unconditionally and has no
parameter for the flag, which covers *every* caller; this type's `deny_unknown_fields`
covers the *client*, by making `{"…","isDefault":true}` a 422 instead of a 201 whose body
silently contradicts the request.

The 422 is the deliberate choice over ignoring the field. A client that asked to create a
default language and got back `"isDefault": false` has been told nothing it can act on and
keeps believing the API has an operation it does not have; the acceptance criterion —
"creating a language never makes it the default, whatever the request body contains" — is
satisfied more strongly by refusing the body than by writing a row that disagrees with it.
The same attribute refuses a smuggled `createdBy` or `isDeleted` for
`UpdateProfileRequest`'s reason.

Every failure below is one 422 `VALIDATION` through `crate::web::controllers::validated`, naming the
failing fields and never their values.

### `pub code: String,`

The one field of this body that carries **no `validator` rule**. Its grammar is
`crate::core::language_code::LanguageCode`'s, and the handler parses it into that
newtype before the service call, so a rule here would be the same check written twice
with two chances to drift — and the newtype is the one of the two that
`IReferenceDataService::create_language` actually requires. Holding it is the proof the
check ran; a `String` cannot reach the service at all.

A rejection therefore reports the field name `lang`, not `code`. That is the newtype's
one constant, shared with `GET /api/resources/{lang}`, and it is one name for one concept
across the three surfaces that carry a locale tag — this body, the administrator path
segment, and the public catalogue path. `dtos::lookup`'s category field makes the same
trade the same way (`lookupType` on the wire, `type` in the rejection). The alternative
is a per-surface field name, which means the grammar and the name it reports drift apart
the first time somebody adds a fourth surface.

Immutable after create (§16 decision 4), which is why `UpdateLanguageRequest` has no
`code`.

### `pub name: String,`

Bounded by the `VARCHAR(64)` column (reference-data-crud technical-spec §12), so an
over-long name is a 422 rather than a failed INSERT.

### `pub is_rtl: bool,`

No `#[serde(default)]`. There is no defensible default — half the point of the field is
that the SPA sets `dir` from it before it has rendered anything — and a wrong direction
is visible on every screen in that locale (reference-data-crud technical-spec §12).

A plain `bool` rather than an enum over `Ltr`/`Rtl`, matching the service signature:
there are exactly two directions and the enum would be a `bool` with ceremony (§10).

## `pub struct UpdateLanguageRequest`

`code` is deliberately absent, and so is `isDefault`; `deny_unknown_fields` is what makes
both absences mean something (reference-data-crud technical-spec §12, §14). A language's
code is its address *and* a cache-key segment (`i18n:v1:res:{code}`), so §16 decision 4
makes it immutable: an editable code would strand the old catalogue key for a full TTL and
turn every client-held address into a 404. Without `deny_unknown_fields` a client sending
`{"code": …, "name": …, "isRtl": …}` would get a 200 and a silently unrenamed row — the API
appearing to accept an operation it does not perform. With it, that body is a 422. The same
holds for a smuggled `isDefault`, which additionally would be a request to break
`ux_languages_single_default` (§16 decision 3).

The address is the path segment, and a body that could also name one would be two addresses
for one row with no rule about which wins (§16 decision 5).

### `pub name: String,`

One constant and one rule, shared with `CreateLanguageRequest::name`, so an edit cannot
introduce a name a create could not have.

### `pub is_rtl: bool,`

Required for `CreateLanguageRequest::is_rtl`'s reason. `Option<bool>` would make "absent"
and "false" two spellings the service would have to tell apart.

## `mod tests;`

### `fn the_summary_serializes_to_exactly_the_four_camel_case_fields()`

> `let json = serde_json::to_string(&english()).expect("the summary serializes");`

The test that fails if someone drops `rename_all` (CLAUDE rule 12 [HARD]): the whole
body as a literal, so both the key spellings and their order are pinned. Field order in
a serde struct is declaration order, and the cached body in technical-spec §5 is these
exact bytes.

### `fn a_right_to_left_locale_serializes_its_endonym_as_utf8_and_its_flags_as_booleans()`

> `let arabic = LanguageSummary {`

The other corner of both booleans, and the non-ASCII name unescaped — a `\u` escape
here would still be valid JSON but different bytes, which is the currency §5's cache
and §17's byte-identity test deal in.

### `fn the_summary_serializes_no_identifier_and_no_audit_or_soft_delete_field()`

> `let value: serde_json::Value =`

The omissions, asserted as an exact key set rather than four `!contains` checks: a
field added to this struct without a reason lands here as a failure, which is the point
(technical-spec §9).

> `let keys: Vec<&str> = object.keys().map(String::as_str).collect();`

`serde_json::Map` is itself key-ordered here (no `preserve_order` feature), so the
expected list is alphabetical rather than declaration order — declaration order is what
the literal-body test above pins.

### `fn each_field_name_matches_the_languages_column_it_reads_from()`

> `let LanguageSummary {`

`FromQueryResult` matches fields to columns **by name**, and `get_list_as` does not
narrow the select, so a renamed field is a read that compiles and then fails at
runtime. The struct literal below breaks if a field is renamed; these four assertions
break if a column is. Between them the correspondence the module doc calls load-bearing
cannot drift silently.

### `fn a_catalogue_map_serializes_at_the_top_level_with_no_envelope()`

> `let mut catalogue = BTreeMap::new();`

The absence this module documents: no DTO, no wrapper — the map *is* the body
(technical-spec §9, decision 7).

### `fn a_catalogue_map_serializes_byte_identically_whatever_order_it_was_built_in()`

> `let mut built_forwards = BTreeMap::new();`

Why `BTreeMap` and not `HashMap`, as an assertion: the same catalogue built in two
insertion orders produces the same bytes. This is the property technical-spec §5's
cached body and §17's byte-identity test both stand on; with a `HashMap` it would hold
by luck, per process. The router-tier test is the real one — this is the local pin so
the module doc's claim is checked where it is made.

### `fn create_body(code: &str, name: &str, is_rtl: bool) -> String`

---- the two administrator request bodies ---------------------------------------------

Everything below is about reference-data-crud technical-spec §12 and §16 decisions 3 and 4.
The handler-tier ordering — that `validated` runs before the service and that the `code`
reaches it as a `LanguageCode` — is pinned in `src/web/controllers/localization.rs`; what is pinned
here is the *shape*: which fields exist, which are refused, and what each rule admits.

### `fn a_well_formed_create_body_keeps_all_three_fields_as_sent()`

> `let request = accepted_create("pt-BR", "Português", false);`

Nothing is folded and nothing is trimmed on the way in: the endonym is display text and
the tag is folded by `LanguageCode::parse` in the handler, not here.

### `fn the_code_field_carries_no_rule_so_the_handler_is_the_only_grammar()`

> `assert_eq!(accepted_create("en:rl\n", "English", false).code, "en:rl\n");`

Reads as a hole and is the design: the grammar is `LanguageCode`'s, the service takes
that newtype, and a `validator` rule here would be the same check with a second chance
to drift. So a body whose code is nonsense **deserializes and validates** — and is
rejected by `LanguageCode::parse` in the handler, before the service, which
`src/web/controllers/localization.rs`'s `times(0)` tests assert. If somebody adds a rule here,
this test fails and they have to decide which of the two is the grammar.

### `fn a_create_body_missing_a_required_field_does_not_deserialize()`

> `for body in [`

`isRtl` above all: no `#[serde(default)]`, so an omitted direction is a 422 rather than
a silently left-to-right language. `code` too, whose absent `validator` rule reads like
"optional" and is not — serde's required-field check is the only thing between a
code-less body and the handler.

### `fn a_create_body_naming_the_default_flag_is_refused_rather_than_obeyed_or_ignored()`

> `for body in [`

§16 decision 3, from the client's side. The service forces `is_default` false for every
caller; `deny_unknown_fields` is what makes the *client* hear about it. A 201 whose body
said `"isDefault": false` in answer to a request that said `true` would leave the client
believing the API has an operation it does not have — the flag moves only through
`PUT /api/admin/languages/{code}/default`.

### `fn the_create_body_is_camel_case_and_refuses_anything_it_does_not_name()`

> `assert_eq!(`

CLAUDE rule 12 from the request side: `isRtl`, not `is_rtl`. And a body carrying a column
this type does not name is a client believing something untrue about the API, told so
with a 422 rather than silently ignored.

### `fn a_blank_or_whitespace_only_name_is_rejected()`

> `for name in ["", " ", "\t", "\n", "   "] {`

`length(min = 1)` alone would accept a run of spaces — the endonym would then be a
picker entry nobody can see, in a picker read by somebody who cannot read any other
entry in it. §12's "non-blank after trim" is the second rule.

### `fn a_name_is_stored_as_typed_and_not_trimmed()`

> `assert_eq!(accepted_create("en", " English ", false).name, " English ");`

The check is "is there anything here", not "rewrite what the administrator typed":
surrounding whitespace passes the blank rule and survives into the service unchanged.

### `fn the_name_bound_is_the_column_width_and_counts_characters()`

> `` assert_eq!(NAME_MAX_LEN, 64, "`languages.name` is varchar(64)"); ``

`validator`'s `length` counts characters and `varchar(64)` counts characters, so the two
agree even for an endonym whose bytes outnumber its characters — asserted with a
multi-byte name, because a byte-counting rule would reject a legitimate 40-character
Arabic or Japanese endonym the column would have stored.

### `fn the_update_body_keeps_the_two_editable_fields_under_the_create_bodys_rules()`

> `let updated = match accepted_or_rejected::<UpdateLanguageRequest>(`

One constant and one rule, shared, so an edit cannot introduce a name a create could not
have. Asserted rather than assumed: these are the two writers §12 says must not disagree.

### `fn the_update_body_refuses_a_smuggled_code_or_default_flag()`

> `for body in [`

§16 decisions 3 and 4, and the assertion that keeps `deny_unknown_fields` from being
deleted as noise. Without it, `{"code": …}` would be a 200 and a silently unrenamed row
— while the catalogue key of the code it claims to move to was never forgotten — and
`{"isDefault": true}` would be a request to break `ux_languages_single_default` answered
with a success.

### `fn an_update_body_missing_its_direction_does_not_deserialize()`

> `assert_eq!(`

A `PUT` replaces the editable fields: an omitted `isRtl` is a 422, not "leave it alone".
`Option<bool>` would make "absent" and "false" two spellings the service has to tell
apart, which is a `PATCH`'s problem and this is not a `PATCH` (§14).
