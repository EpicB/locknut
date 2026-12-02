# `src/core/phone_number.rs`

**What it is for.** It is the only shape the SMS channel will send to: the seam takes
`&PhoneNumber` rather than `&str` (§8), and the configured sender number is parsed
through this same function at boot so a malformed `from_number` is a startup failure
rather than a provider `4xx` months later (§12). Nothing in this repository *stores* a
recipient number — §8 records that as the slice's deliberate limit, and an unverified
number on an account is what would make this service text a stranger at our expense.

**Why a type rather than a validated `&str`.** [`super::lookup_type`]'s sentence, for a
different reason. There the guarantee has to travel because the value is interpolated
into a Redis key; here it travels because the value is *billed* and *personal*. A
`String` recipient is one that some later call site can obtain without validating, and
the failure is not a 422 — it is a form field sent to a provider, charged, and delivered
to whoever the digits turned out to name. A private field is not a convention.

## Normalisation is refused, and that is the design

Nothing here strips a space, a hyphen, a bracket, or a leading `00`, and nothing infers a
country code. §9 fixes this and gives the reason: stripping punctuation means guessing,
guessing about a country code means sending a text to the wrong person, and a server
parsing a national format has strictly less context than the client that collected it.
`(555) 010-0100` is nine digits and a country; which country is not knowable from the
string, and a plausible answer that is wrong is worse than a rejection the sender can see.
**The SPA formats the input; this validates the result.**

So the accepted set is exactly E.164 and nothing else: a leading `+`, then one to
[`MAX_DIGITS`] ASCII digits, the first of them non-zero. A leading zero is the national
trunk prefix — no country code begins with one — so `+0…` is a national number wearing an
international `+`, which is the single most likely way to reach the wrong subscriber.

## Three properties it shares with [`super::upload_filename`], for the same reasons

**No [`Deserialize`](serde::Deserialize), and no [`Serialize`](serde::Serialize).** Every
sibling newtype declines them and the argument does not change: a newtype that can be
deserialized is a newtype whose invariant is whatever serde felt like (§9). Whoever wires
a request body to this type reads a `String` off the DTO and calls
[`PhoneNumber::parse`] — one greppable call, at the boundary, where a rejection is a 422.

**No [`Display`](std::fmt::Display), and no `AsRef<str>`.** A `Display` impl is precisely
what makes `tracing::warn!(%to, …)` and `format!("… {to}")` compile. §13 forbids any value
derived from a recipient reaching a log line from the notification path, and security.md
§2 `[HARD]` puts a phone number in the same class as the addresses and codes it names.
Reading the value back requires [`as_str`](PhoneNumber::as_str), which is one token to
grep for and one place to review.

**A redacting [`Debug`](fmt::Debug), not a derived one.** The reason it must be the
type's own behaviour rather than caller discipline is that this value is a *field of a
struct*: `SmsSettings` holds the sender number and derives nothing by accident, and a
request-shaped struct somewhere later will hold a recipient. A derived `Debug` leaks
through the `{:?}` of any container, which is the leak nobody reviews. Mirrors
[`UploadFilename`](super::UploadFilename),
[`IssuedRefreshToken`](crate::web::extensions::refresh_token::IssuedRefreshToken) and
[`DummyHash`](crate::core::extensions::password::DummyHash).

## Byte-wise, and it cannot disagree with a character reading

[`super::lookup_type`]'s argument holds here unchanged and is worth restating because
§9's charset is even narrower: every accepted byte is `+` or an ASCII digit, and every
byte of a multi-byte character is ≥ `0x80`, so no non-ASCII input can pass whatever
reading of "length" is taken. That is what rejects an Arabic-Indic `٤` — which
[`char::is_numeric`] accepts — without a rule naming it. There is **no indexing, no
slicing, and no computed offset anywhere in this file**, so nothing here has a failing
path (CLAUDE rule 1).

## `const MAX_DIGITS: usize = 15;`

Not a column width — no table stores a phone number (§8), so this bound answers to the
standard alone and there is no migration for it to drift against.

## `const MAX_LEN: usize = MAX_DIGITS + 1;`

Derived rather than written down, so the two numbers cannot come apart. Bytes and
characters coincide for anything that could be accepted (module docs), and the check is
made first so nothing longer is scanned byte by byte.

## `pub struct PhoneNumber(String);`

The field is private and [`parse`](Self::parse) is the only constructor, so possessing one
*is* the proof §9 ran. Read it back with [`as_str`](Self::as_str) — the only accessor,
deliberately (module docs).

`Clone`, `PartialEq`, `Eq` as the sibling domain value types derive them. `Debug` is
**hand-written and redacting**; the module docs say why, and a test pins it (criterion
16).

## `impl PhoneNumber`

### `pub const FIELD: &'static str = "phone";`

`&'static str` by [`AppError::Validation`]'s element type, which is what makes it
impossible to park the caller's number here (security §2). Public, as
[`UploadFilename::FIELD`](super::UploadFilename::FIELD) is and for the same reason:
a caller that has to raise a *missing* number — there being no string to hand to
[`parse`](Self::parse) at all — must name the same field without writing the literal
a second time.

### `pub fn parse(raw: &str) -> Result<Self, AppError>`

Accepts a leading `+`, then one to [`MAX_DIGITS`] ASCII digits whose first is not
`0`: `+15550100`, `+447700900123`, `+1`. The accepted value is returned
**byte-identical to the input** (criterion 23) — nothing is trimmed, spaced,
grouped, or otherwise rewritten, because normalisation is refused on purpose (module
docs).

Rejected, therefore: a number with no `+`; a `+` with nothing after it; a leading
`0` after the `+`; more than [`MAX_DIGITS`] digits; and any byte that is not an
ASCII digit, which covers spaces, hyphens, parentheses, dots, a second `+`, an `x`
extension, a trunk `00` prefix, and every non-ASCII digit.

A consequence worth stating because it will surprise somebody: **a number a person
would recognise is usually rejected.** `(555) 010-0100` and `+44 7700 900123` are
both refused, and that is §9's decision rather than an accident of this
implementation — the alternative is a server guessing which digits were decoration.

### `pub fn as_str(&self) -> &str`

The only accessor, and deliberately the only one: there is no `Display` and no
`AsRef<str>`, so every read of this value is one greppable `.as_str()` and no
`format!` or `tracing` macro can reach it implicitly (module docs, §13).

## `impl fmt::Debug for PhoneNumber`

A phone number is PII exactly as an email address is (security §2 `[HARD]`), and a
derived `Debug` is the way that rule breaks silently: not through a deliberate `?to`
field, but through the `{:?}` of some struct that holds one of these and derives `Debug`
without anyone thinking about it — `SmsSettings` (§12) being the first. Mirrors
[`UploadFilename`](super::UploadFilename), [`IssuedRefreshToken`] and [`DummyHash`].

[`IssuedRefreshToken`]: crate::web::extensions::refresh_token::IssuedRefreshToken
[`DummyHash`]: crate::core::extensions::password::DummyHash

## `fn is_well_formed(raw: &str) -> bool`

Byte-wise, in one pass, with no indexing and no slicing (module docs). The steps are
ordered so that each one's `None` case is a distinct rejection rather than a gap: an
empty input fails the `+`, and a bare `+` fails the first digit.

> `if raw.len() > MAX_LEN {`

Checked first, so nothing longer is scanned byte by byte. Bytes rather than
characters, and the two cannot disagree for anything that could be accepted.

> `if bytes.next() != Some(b'+') {`

The `+` is mandatory and is the whole of what makes a number international. A national
format is not "missing" it — it is a different thing that this type declines to guess
about, which is also why a `00` trunk prefix is refused here rather than translated.

> `if !matches!(bytes.next(), Some(b'1'..=b'9')) {`

The country code's first digit. `1..=9` rather than `0..=9` is §9's leading-zero rule:
no country code begins with `0`, so `+0…` is a national number wearing a `+`. `None`
here is the input that was nothing but a `+`.

> `bytes.all(|byte| byte.is_ascii_digit())`

Everything after it, and the length check above already bounds how many there are.
`is_ascii_digit` is what refuses a space, a hyphen, a bracket, a second `+`, and every
non-ASCII digit at once — none of those is on a list anywhere in this file, which is
the property that makes a character nobody anticipated rejected by default.

## `mod tests;`

### `fn assert_rejected(raw: &str)`

Note what it does *not* do on the success path: `PhoneNumber`'s `Debug` redacts, so an
unexpectedly-accepted value is reported through `as_str` rather than `{:?}`, or the
failure message would say `[redacted]` and name nothing.

### `fn an_international_number_is_accepted_unchanged()`

---- acceptances (criterion 23) --------------------------------------------------

> `for raw in ["+15550100", "+447700900123", "+81312345678", "+3312345678"] {`

Criterion 23's round trip: what comes out is what went in, byte for byte, which is
the assertion that nothing was normalised on the way through.

### `fn a_single_digit_number_is_accepted()`

> `assert_eq!(parsed("+1").as_str(), "+1");`

The lower bound of §9's `1–15`. Not a number anybody can be reached on, and
accepted anyway: the bound is the standard's, and inventing a stricter minimum here
would be this module deciding a question §9 already answered.

### `fn a_fifteen_digit_number_is_accepted()`

> `let longest = format!("+1{}", "5".repeat(MAX_DIGITS - 1));`

The upper bound, inclusive. E.164 stops at 15 digits including the country code,
and a number of exactly that length is a real number rather than an edge case.

### `fn a_zero_that_is_not_the_first_digit_is_accepted()`

> `assert_eq!(parsed("+10").as_str(), "+10");`

The leading-zero rule is about the *first* digit and only the first: `+1050…` is a
perfectly ordinary number and a rule that refused any zero would reject most of the
world.

### `fn an_accepted_number_re_parses_to_itself()`

> `for raw in ["+1", "+15550100", "+447700900123"] {`

Idempotence, and it is load-bearing rather than tidy: the accepted form is the form
that would be stored and the form that reaches the provider's `To` field (§10), so
a value round-tripped through configuration, a fixture, or a response must be the
same value and not a second rejection.

### `fn a_number_without_a_leading_plus_is_rejected()`

---- rejections, one per §9 row ---------------------------------------------------

> `assert_rejected("447700900123");`

The `+` is the whole of what makes a number international. `00` is the trunk prefix
that means the same thing in most of Europe and nothing in North America, so it is
refused rather than translated — translating it is the guess §9 declines.

### `fn a_plus_with_no_digits_is_rejected()`

> `assert_rejected("+");`

`{1,15}`, not `{0,15}`. Its own row because it is the input that gets furthest: it
has the right first byte and nothing else.

### `fn a_leading_zero_after_the_plus_is_rejected()`

> `assert_rejected("+0");`

No country code begins with `0`, so `+0…` is a national number with an
international marker glued on — the shape most likely to reach a different
subscriber than the one intended.

### `fn a_number_containing_a_space_is_rejected()`

> `assert_rejected("+44 7700 900123");`

Grouping is how a person reads a number and is not part of one. Nothing is trimmed
either: a surrounding space is a rejection, not something to normalise away.

### `fn a_number_containing_parentheses_is_rejected()`

> `assert_rejected("+1(555)0100");`

The North American area-code convention, and the one a browser's autofill is most
likely to hand over. Refused with the rest of the punctuation: the SPA formats, the
server validates.

### `fn a_number_containing_any_other_non_digit_is_rejected()`

> `for raw in [`

None of these is named in `is_well_formed` — they are refused because the byte
after the first digit must be an ASCII digit and nothing else. That is what makes a
character nobody anticipated safe by default, and it is why the extension syntaxes
below need no rule of their own.

### `fn a_non_ascii_digit_is_rejected()`

> `assert_rejected("+٤٤٧٧٠٠٩٠٠١٢٣");`

`char::is_numeric` accepts every one of these; `is_ascii_digit` accepts none, and
the length check counts their bytes rather than their characters, so both readings
refuse them. Arabic-Indic, Devanagari, and the full-width forms an East Asian input
method produces — the last is the one a real user can send by accident.

> `assert_rejected("+1５550100");`

A full-width digit hidden among ASCII ones: the length is plausible, the shape is
not.

### `fn a_sixteen_digit_number_is_rejected()`

> `let over_long = format!("+1{}", "5".repeat(MAX_DIGITS));`

The upper bound is exclusive on the far side: E.164 stops at 15 digits, and a
sixteenth is either a typo or a number that no network can route.

### `fn a_national_format_is_rejected_rather_than_normalised()`

> `for raw in [`

The module's central decision, asserted rather than left to the doc. Every one of
these is a number a person would recognise, and a normalising parser would accept
them by guessing a country code. The guess is the failure: it is invisible, it is
wrong for at least one caller, and its consequence is a text to a stranger.

### `fn the_digit_bound_is_e164s()`

---- structural claims -------------------------------------------------------------

> `assert_eq!(MAX_DIGITS, 15, "E.164 allows at most 15 digits");`

The bound answers to the standard rather than to a column (§8: nothing stores a
number), so this is where the number 15 is written down a second time and where a
change to it has to be deliberate. `MAX_LEN` is derived, so the pair cannot drift.

### `fn no_accepted_number_can_carry_anything_but_a_plus_and_digits()`

> `for byte in u8::MIN..=u8::MAX {`

The construction argument over the whole single-byte space rather than a sample:
for every one of the 256 code points a byte can name, a number containing it is
either rejected outright or contains only `+` and ASCII digits — with the `+` at
the front and nowhere else. That is the invariant §10's form-encoded `To` field
rests on, and it is what makes it impossible for an accepted value to carry a `&`,
a `=`, a newline, or a `%` into that body.

The byte is placed after a valid prefix so the earlier checks do not reject the
candidate before the scan is reached — a sweep whose every case is refused for the
wrong reason proves nothing.

### `fn a_rejection_carries_the_field_name_and_never_the_value()`

> `let sentinel = "+44 7700 900123 ZZZ";`

The variant's element type is `&'static str`, so the caller's number cannot be
parked in it even by mistake — this asserts the consequence at the one call site
that could try (security §2). The `Display` is the client-facing half and names
nothing at all.

### `fn the_debug_impl_redacts_the_held_number()`

> `let sentinel = "+447700900123";`

Criterion 16. The assertion is against the digits of a number built here rather
than against the wording of the redaction, so weakening the redaction fails this
test and rewording it does not.

> `assert_eq!(number.as_str(), sentinel);`

A redacted `Debug` is only useful if the value is still reachable deliberately.

### `fn a_number_inside_a_derived_debug_is_redacted_too()`

> `struct Holder {`

The reason the redaction is the type's behaviour rather than caller discipline:
the leak that nobody reviews is a containing struct that derives `Debug`, which is
what `SmsSettings` (§12) and any future request-shaped struct will be.
