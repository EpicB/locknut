# `src/core/lookup_type.rs`

**Why a type rather than a validated `&str`.** The category is interpolated into a Redis
key — `lookup:v1:{type}` (§7) — and it arrives twice from outside: as a path segment on an
unauthenticated read, and as a field of an administrator's create body. A value that still
carried a `:` could address a key space this service does not own (the rate limiter's `rl:`
/ `rlf:` / `rlg:` / `rlp:` families are one `:` away), and one of arbitrary length and
charset lets a caller shape keys the process never meant to write. So the guarantee has to
*travel*, not merely happen once at the boundary: the service method takes a `LookupType`
and so does the cache-key builder, which means neither is reachable from a `String` at all.
Validation that returned a `String` would be a convention the next call site can forget; a
private field is not a convention. This is [`super::language_code::LanguageCode`]'s argument
verbatim, because it is the same argument about the same key space.

**What the charset excludes, by construction rather than by blocklist.** The accepted set is
ASCII letters, ASCII digits, and `_`. It therefore excludes `:`, excludes every whitespace
character, excludes every control character, and excludes `%`, `*`, `?` and `[` — not
because any of those is named in a rejection list here, but because nothing outside the
permitted set is admitted in the first place. That is what makes a character nobody thought
about safe by default, and it is why a percent-decoded path segment cannot forge a log
record (§4).

**Narrower than the lookup `code` beside it, deliberately.** A `code` admits `-` as well
(§12); a category does not. The category is the value that reaches a key space, so it gets
the smaller alphabet, and `-` buys nothing a `_` does not: nothing has to spell a category
two ways.

**Where the number 64 comes from.** It is the `lookups.lookup_type` column width,
`VARCHAR(64)`. The migration's module doc states the same relationship from its side — "64
characters is the same bound the `LookupType` pattern imposes, so the column and the
validator agree on the number" — so the two move together or a test here fails.

**Why `src/core/` and not `src/core/dtos/`.** It is a domain value carrying an invariant, named
in a service trait's own signature (§10) — not a wire shape. It has no `Serialize` and,
deliberately, no `Deserialize`: a handler takes `Path<String>` and calls
[`LookupType::parse`], because a `Deserialize` impl would let a `Path<LookupType>` extractor
mint one wherever serde runs and quietly reopen the second way in that the private field
exists to close.

## `const FIELD: &str = "type";`

`&'static str` by [`AppError::Validation`]'s element type, which is what makes it impossible
to park the caller's value here (security §2). It is the route's own spelling of the segment
— `/api/lookups/{type}` (§14) — matching how the sibling newtype and the DTO rejections name
their fields.

The same value also arrives as a create body's `lookupType` field (§12), and that rejection
reports `type` too. One constant rather than a parameter: a field name passed in is one more
thing a call site can get wrong, the two spellings name the same thing, and the name reaches
only the operator's log — never a response body — so the cost of the mismatch is nil and the
cost of a second way to construct one is not.

## `pub struct LookupType(String);`

The field is private and [`parse`](Self::parse) is the only constructor, so possessing one
*is* the proof that technical-spec §4 ran. Read it back with [`as_str`](Self::as_str),
[`AsRef<str>`], or [`Display`](fmt::Display) — all three yield the same lowercased form.

`Clone`, `Debug`, `PartialEq`, `Eq` as the sibling domain types derive them. No `Serialize` /
`Deserialize`: the module doc says why.

## `impl LookupType`

### `pub fn parse(raw: &str) -> Result<Self, AppError>`

Accepts one to [`MAX_LEN`] ASCII letters, digits, and underscores, in any letter case:
`countries`, `document_types`, `iso3166_1`.

**The net contract is §4's "lower-cases, then requires `^[a-z0-9_]{1,64}$`", and the two
statements are in the other order here on purpose.** They accept exactly the same set and
produce exactly the same string, because the lowering is ASCII-only: `to_ascii_lowercase`
maps `A-Z` onto `a-z` and touches nothing else, so "lower then match `[a-z0-9_]`" and
"match `[A-Za-z0-9_]` then lower" admit the same inputs. Validating first is the safer of
the two identical orders and is the sibling newtype's, for the reason its doc gives: after
validation every remaining character is ASCII, so no lowering can change the string's
length or introduce a character the shape check never saw (`'İ'.to_lowercase()` is two
chars). It also means a rejected input is never allocated.

The lowercased form is what reaches the cache key (§7) and the `lookups.lookup_type`
equality filter (§5); the `ck_lookups_type_lowercase` constraint guarantees the stored
side already matches, so the comparison stays a plain equality that
`ux_lookups_type_code` can answer on its leading column.

Nothing is trimmed. A surrounding space is a rejection, not something to normalise away:
a path segment is not a form field, and silently accepting two spellings of one category
would put two spellings into the cache key space for one list.

## `fn is_well_formed(raw: &str) -> bool`

Byte-wise rather than char-wise, and the two cannot disagree: `len()` counts bytes while §4
counts characters, they differ only for an input carrying a multi-byte character, and every
byte of a multi-byte character is ≥ `0x80` and so fails `is_ascii_alphanumeric` regardless.
No indexing and no slicing by computed offset, so there is no panicking path here
(CLAUDE rule 1).

## `mod tests;`

### `fn an_underscore_separated_category_is_accepted()`

> `assert_eq!(parsed("document_types").as_str(), "document_types");`

The house spelling for a multi-word category, and the one separator there is: `-` is
rejected below, so `document_types` is not merely allowed but the only form.

### `fn digits_are_accepted()`

> `assert_eq!(parsed("iso3166_1").as_str(), "iso3166_1");`

Real category names carry standard numbers — `iso3166_1`, `iso4217` — and a
letters-only rule would make them unspellable.

### `fn a_single_character_category_is_accepted()`

> `assert_eq!(parsed("a").as_str(), "a");`

The lower bound of `{1,64}`, one character from each of the three admitted classes.

### `fn mixed_case_input_is_lowercased()`

> `assert_eq!(parsed("Countries").as_str(), "countries");`

§1's `ck_lookups_type_lowercase` is the backstop; this is the primary defence. A
category that got in as `Countries` would be invisible to every read for `countries`
and would occupy a second cache entry for the same list.

### `fn two_spellings_of_one_category_compare_equal()`

> `assert_eq!(parsed("Countries"), parsed("cOUNTRIES"));`

Equality after construction is what makes the cache key and the filter agree for
callers who spelled the category differently — one list, one key (§7).

### `fn every_accessor_yields_the_same_lowercased_form()`

> `let lookup_type = parsed("Document_Types");`

Three readers — the key builder, the repository filter, and anything generic — must
not disagree about what the category is.

### `fn the_longest_accepted_category_is_exactly_the_column_width()`

> `let longest = "a".repeat(MAX_LEN);`

The bound is not redundant here, unlike the sibling newtype's: the grammar admits any
length, so this check is the only thing standing between a caller and a value the
`varchar(64)` column would refuse at INSERT time. `MAX_LEN` and the migration's width
are asserted equal below; this pins that a category of exactly that length is
*accepted*, so the boundary is inclusive on the side the column is.

### `fn the_length_bound_is_the_column_width()`

> `` assert_eq!(MAX_LEN, 64, "`lookups.lookup_type` is varchar(64)"); ``

The migration's module doc claims the column and the validator agree on 64. This is
that claim, from this side. If someone widens one, this line is where the pair comes
apart — before an INSERT does.

### `fn an_empty_category_is_rejected()`

> `assert_rejected("");`

`{1,64}`, not `{0,64}`: an empty segment would build the key `lookup:v1:` and make
the namespace itself a cache entry.

### `fn a_category_containing_a_colon_is_rejected()`

> `assert_rejected("countries:");`

Singled out because it is the one character that reaches another subsystem's key
namespace: `lookup:v1:{type}` is built by interpolation, and the rate limiter's `rl:`
/ `rlf:` / `rlg:` / `rlp:` families are one `:` away (§4, §7). A caller who could put
a `:` in this value would be shaping keys in a key space this service does not own —
and on the public read that caller is unauthenticated.

It is also what keeps the `WARN` line honest: `namespace_of` logs everything up to a
key's last `:`, so a category carrying one would push its own text into the part of
the key that *is* logged (security §2 [HARD]).

### `fn a_category_containing_a_hyphen_is_rejected()`

> `assert_rejected("document-types");`

The deliberate difference from the lookup `code` beside it, which does admit `-`
(§12). Asserted rather than left to be rediscovered, because the two bounds sit in the
same request body and a reader will assume they match.

### `fn a_category_containing_a_space_is_rejected()`

> `assert_rejected("document types");`

Nothing is trimmed: a surrounding space is a rejection, not something to normalise
away, or one list would have two cache keys.

### `fn a_category_containing_a_newline_is_rejected()`

> `assert_rejected("countries\n");`

A newline in a value that reaches a log line is a forged log record; this one never
reaches a log line at all, and it also never gets past here (security §2).

### `fn a_percent_encoded_control_character_is_rejected()`

> `assert_rejected("countries%0a");`

Both readings of the same criterion. `%` is outside the permitted set, so the literal
text is rejected; and axum hands the handler the *decoded* segment, so the form that
actually arrives is asserted too.

### `fn a_redis_glob_character_is_rejected()`

> `assert_rejected("countr*");`

`*`, `?`, `[` and `]` are the characters a `KEYS`/`SCAN` pattern is made of. There is
no pattern deletion in this codebase and §7 says why there never should be — but the
alphabet here is what makes that a decision rather than a dependency: no accepted
category can *become* a pattern if some future caller passes one to a glob.

### `fn a_non_ascii_letter_is_rejected()`

> `assert_rejected("países");`

Two bytes, one character, and neither reading of the length rule saves it: the charset
is ASCII (§4).

### `fn a_character_outside_the_permitted_set_is_rejected_by_construction()`

> `for raw in [`

None of these is on a blocklist anywhere in this file — they are rejected because the
grammar admits letters, digits and `_` and nothing else. That is the property that
makes a character nobody anticipated safe by default.

### `fn no_accepted_category_can_carry_a_key_separator_or_a_glob()`

> `for byte in u8::MIN..=u8::MAX {`

The construction argument, checked over the whole single-byte space rather than over a
sample: for every one of the 256 code points a byte can name, a category containing it
is either rejected outright or contains only `[a-z0-9_]` once parsed. That is the
invariant `lookup:v1:{type}` rests on (§7) and the one `namespace_of` needs in order to
log a namespace and never a subject.

### `fn a_rejection_carries_the_field_name_and_never_the_value()`

> `let sentinel = "secret_category_ZZZ:leaked";`

The variant's element type is `&'static str`, so a caller's value cannot be parked in
it even by mistake — this asserts the consequence at the one call site that could try
(security §2). The `Display` is the client-facing half and names nothing at all.

> `let err = AppError::Validation {`

The client-facing half. `AppError::Validation`'s `Display` is fixed and names no
field, so nothing about the rejected category reaches a response body either.

### `fn an_accepted_category_re_parses_to_itself()`

> `for raw in ["countries", "Document_Types", "ISO3166_1", "_"] {`

Idempotence, and it is load-bearing rather than tidy: the lowercased form is what the
column stores, so a value read back out of `lookups.lookup_type` and re-parsed — by a
later endpoint, a fixture, or a test — must be the same value and not a second
spelling with its own cache key.

### `fn a_digits_only_category_is_accepted()`

> `assert_eq!(parsed("2026").as_str(), "2026");`

The grammar is a character set, not a shape: unlike a language tag there is no
leading-letter rule, so a numeric category is well-formed. Asserted so nobody adds
one by analogy with the sibling newtype.

### `fn a_full_width_mixed_case_category_is_accepted_and_lowered()`

> `let raw = "A".repeat(MAX_LEN);`

Length and lowering at the same boundary, which is where an ordering mistake would
show: `to_ascii_lowercase` preserves byte length, so a 64-character mixed-case
category is accepted and comes back 64 lowercase characters. A lowering that could
change the length — any non-ASCII fold — would break this line rather than the
column.
