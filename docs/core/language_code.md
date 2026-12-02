# `src/core/language_code.rs`

**Why a type rather than a validated `&str`.** The code is interpolated into a Redis
key — `i18n:v1:res:{code}` (§5) — and it arrives as a path segment from an
unauthenticated caller. A segment that still carried a `:` could address a key space
this endpoint does not own (the rate limiter's `rl:` / `rlf:` / `rlg:` / `rlp:`
families are one `:` away), and one of arbitrary length and charset lets a caller
shape keys the process never meant to write. So the guarantee has to *travel*, not
merely happen once at the boundary: the service method takes `&LanguageCode` and so
does the cache-key builder, which means neither is reachable from a `String` at all.
Validation that returned a `String` would be a convention the next call site can
forget; a private field is not a convention.

**What the charset excludes, by construction rather than by blocklist.** The accepted
set is ASCII letters, ASCII digits, and one interior hyphen. It therefore excludes
`:`, excludes every whitespace character, and excludes every control character — not
because any of those is named in a rejection list here, but because nothing outside
the permitted set is admitted in the first place. That is the property §5's criteria
assert directly, and it is why a character nobody thought about (`*`, `{`, a NUL byte)
is rejected too.

What the type bounds is key *length* and key *charset*, not key *cardinality*: twelve
characters is still a large space, so a caller can ask for many distinct codes that do
not exist. Those are 404s against the database, not cache growth, and the wider
miss-storm exposure on these unauthenticated routes is named in §12 and in spec.md's
out-of-band section. This type's job is that none of those requests can escape the
`i18n:v1:res:` namespace.

**Why `src/core/` and not `src/core/dtos/`.** It is a domain value carrying an invariant,
named in a service trait's own signature (§8) — not a wire shape. It has no
`Serialize` and, deliberately, no `Deserialize`: a handler takes `Path<String>` and
calls [`LanguageCode::parse`], because a `Deserialize` impl would let a
`Path<LanguageCode>` extractor mint one wherever serde runs and quietly reopen the
second way in that the private field exists to close.

## `pub(crate) const FIELD: &str = "lang";`

`&'static str` by [`AppError::Validation`]'s element type, which is what makes it
impossible to park the caller's value here (security §2). It is the route's own
spelling of the segment — `/api/resources/{lang}` — matching how the DTO rejections
name their fields.

`pub(crate)` for one caller: `ReferenceDataService`'s resource-key writes reject a code
that is well-formed but names no *live* language, which is a 422 this type cannot
produce — it needs the database to detect (reference-data-crud technical-spec §6). That
rejection has to report the same word this one does (that spec's Amendment 2 §C.4), and
importing the constant is the only version of "the same word" that cannot drift.

## `pub struct LanguageCode(String);`

The field is private and [`parse`](Self::parse) is the only constructor, so possessing
one *is* the proof that technical-spec §11 ran. Read it back with
[`as_str`](Self::as_str), [`AsRef<str>`], or [`Display`](fmt::Display) — all three
yield the same lowercased form.

`Clone`, `Debug`, `PartialEq`, `Eq` as the sibling domain types derive them. No
`Serialize` / `Deserialize`: the module doc says why.

## `impl LanguageCode`

### `pub fn parse(raw: &str) -> Result<Self, AppError>`

Accepts two or three ASCII letters, optionally followed by a hyphen and a
two-to-eight-character ASCII alphanumeric subtag, in any letter case: `en`, `eng`,
`pt-BR`, `zh-Hant`, `es-419`.

Lowercasing is ASCII-only and happens **after** validation. Both halves matter.
After validation every remaining character is ASCII, so `to_ascii_lowercase` and
`str::to_lowercase` agree on the whole accepted set — but only the ASCII one cannot
change the string's length or introduce a character the shape check never saw
(`'İ'.to_lowercase()` is two chars). The lowercased form is what reaches the cache
key (§5) and the `languages.code` filter (§4); the `ck_languages_code_lowercase`
constraint guarantees the stored side already matches, so the comparison stays a
plain equality that the `ux_languages_code` index can answer.

**Narrower than BCP 47, deliberately — this is the edge worth knowing.** Exactly
one subtag is admitted, so `zh-Hant-TW` is rejected even though `VARCHAR(16)` could
store `zh-hant-tw`. §11's grammar says "a hyphen and a subtag", singular, and this
implements what it says rather than what BCP 47 permits. The condition for widening
is a `languages` row that needs two subtags; then the grammar here and the seed
data change together, and the length bound is already wide enough.

The length bound is, today, redundant: the longest code the shape admits is
`eng-abcdefgh` at twelve characters, four short of the column. It stays because §11
states it, because it is the check that keeps this type honest about `VARCHAR(16)`
if the grammar is ever widened, and because a test pins the relationship rather
than leaving it to be rediscovered.

Nothing is trimmed. A surrounding space is a rejection, not something to normalise
away: a path segment is not a form field, and silently accepting two spellings of
one code would put two spellings into the cache key space for one catalogue.

## `fn is_well_formed(raw: &str) -> bool`

Split on the **first** hyphen, which is what limits the tag to one subtag: for
`zh-Hant-TW` the trailing part is `Hant-TW`, and a hyphen is not alphanumeric, so it
fails. No indexing and no slicing by computed offset — `split_once` and iterators only,
so there is no panicking path here (CLAUDE rule 1).

## `fn is_primary(candidate: &str) -> bool`

`len()` counts bytes while §11 counts characters; the two can only disagree on an input
carrying a multi-byte character, and the `is_ascii_alphabetic` check rejects that
regardless of which reading is applied. So the accepted set is the same either way.

## `fn is_subtag(candidate: &str) -> bool`

Digits are admitted because §11 says alphanumeric and the real codes need them:
`es-419` is a language tag. Byte-versus-character counting is the same non-issue as in
[`is_primary`], for the same reason.

## `mod tests;`

### `fn a_subtag_is_accepted_and_lowercased()`

> `assert_eq!(parsed("pt-BR").as_str(), "pt-br");`

The canonical wire spelling of a region subtag is upper case, and the column
stores lower case (`ck_languages_code_lowercase`). The type absorbs that
difference so the query never wraps the indexed column in `lower()` (§4, §11).

### `fn a_four_character_script_subtag_is_accepted()`

> `assert_eq!(parsed("zh-Hant").as_str(), "zh-hant");`

`zh-Hant` is the example the `languages.code` entity doc names, so it must round
trip through this type or the documented example is unreachable by the endpoint.

### `fn a_numeric_subtag_is_accepted()`

> `assert_eq!(parsed("es-419").as_str(), "es-419");`

§11 says alphanumeric, not alphabetic: `es-419` is a real language tag and a
letters-only subtag rule would silently make it unaddressable.

### `fn two_spellings_of_one_code_compare_equal()`

> `assert_eq!(parsed("pt-BR"), parsed("PT-br"));`

Equality after construction is what makes the cache key and the filter agree for
callers who spelled the tag differently — one catalogue, one key (§5).

### `fn every_accessor_yields_the_same_lowercased_form()`

> `let code = parsed("PT-br");`

Three readers — the key builder, the repository filter, and anything generic —
must not disagree about what the code is.

### `fn the_longest_accepted_code_fits_the_column()`

> `let longest = parsed("eng-abcdefgh");`

Pins the redundancy the constructor's doc claims: the shape is strictly narrower
than `VARCHAR(16)`, so no accepted code can overflow the column. If a future
grammar widening breaks this, it breaks here rather than at an INSERT.

### `fn an_all_digit_code_is_rejected()`

> `assert_rejected("12");`

The primary subtag is letters; only the trailing subtag admits digits.

### `fn a_seventeen_character_code_is_rejected()`

> `let over_long = "en-abcdefghijklmn";`

One character past the column width. Because the shape is narrower than the
column, both the length bound and the subtag rule refuse this — the criterion
being pinned is the outcome (an over-long code never reaches the database), not
which of the two rules fired first.

### `fn a_code_containing_a_colon_is_rejected()`

> `assert_rejected("en:");`

Singled out because it is the one character that reaches another subsystem's key
namespace: `i18n:v1:res:{code}` is built by interpolation, and the rate
limiter's `rl:` / `rlf:` / `rlg:` / `rlp:` families are one `:` away (§5, §11).

### `fn a_percent_encoded_control_character_is_rejected()`

> `assert_rejected("en%0a");`

Both readings of the same criterion. `%` is outside the permitted set, so the
literal text is rejected; and axum hands the handler the *decoded* segment, so
the form that actually arrives is asserted too.

### `fn a_subtag_containing_an_underscore_is_rejected()`

> `assert_rejected("pt-b_r");`

`_` is neither a letter nor a digit, in the separator position or inside the
subtag. `pt_BR` is the spelling a POSIX locale habit produces; it is not a
language tag.

### `fn a_second_subtag_is_rejected()`

> `assert_rejected("zh-Hant-TW");`

Documented narrowness, asserted so widening the grammar is a deliberate act:
§11 admits one subtag, so the three-part BCP 47 forms are rejected even though
the column could store them.

### `fn a_non_ascii_letter_is_rejected()`

> `assert_rejected("ên");`

Two bytes, one character, and neither reading of the length rule saves it: the
charset is ASCII (§11).

### `fn a_character_outside_the_permitted_set_is_rejected_by_construction()`

> `for raw in [`

None of these is on a blocklist anywhere in this file — they are rejected
because the grammar admits letters, digits, and one hyphen and nothing else.
That is the property that makes a character nobody anticipated safe by default.
