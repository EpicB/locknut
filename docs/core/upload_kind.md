# `src/core/upload_kind.rs`

`security.md` §7 is unambiguous: content type is checked by magic bytes, not the
`Content-Type` header and not the extension. §7 goes one step further and does not
consult the declared value **at all** — not to allowlist against, not to cross-check
against the sniffed value, not to store. [`UploadKind::sniff`] has no parameter for one,
which is how that decision is enforced rather than remembered.

The three alternatives, and why each lost:

- **Allowlist the declared value.** It is a free-text field the sender wrote. An
  allowlist over it rejects nothing anybody is actually trying to send, while producing
  a control that reviews as if it works.
- **Require the declared and sniffed values to agree.** Stricter-sounding and not
  stricter: the sniff already decides, so the agreement check adds no rejection an
  attacker cannot avoid by declaring the truth — and it adds one that fires for honest
  clients whose browser or SDK mislabels a file, which is common.
- **Derive the type from the filename's extension.** The filename is the input this
  slice exists to distrust ([`super::upload_filename`]).

## The allowlist, and what is compile-checked about it

| Kind | Leading bytes (hex) | Stored content type | Stored extension |
|---|---|---|---|
| [`UploadKind::Png`] | `89 50 4E 47 0D 0A 1A 0A` | `image/png` | `png` |
| [`UploadKind::Jpeg`] | `FF D8 FF` | `image/jpeg` | `jpg` |
| [`UploadKind::Pdf`] | `25 50 44 46 2D` (`%PDF-`) | `application/pdf` | `pdf` |

[`content_type`](UploadKind::content_type) and [`extension`](UploadKind::extension) both
return `&'static str`, and both are `const fn`, which is the property that matters: the
stored content type and the stored extension are **compile-time constants of this
crate**, so neither can carry a client byte even by mistake. That is the same argument
`AppError::Validation`'s `Vec<&'static str>` makes about field names, and a test states
it as a `const` item so the compiler is the one making it.

**Adding an entry is one table row plus one test row** — with one qualification worth
stating, because "by construction" is doing work in that sentence. The row is the arm of
`entry`'s exhaustive match, and a new variant is a compile error until that arm exists.
What the compiler cannot check is `ALL`, the list [`sniff`](UploadKind::sniff) walks: a
variant missing from it compiles fine and is simply never detected. `all_lists_every_kind`
is the test that catches it, and it is why the test row is not optional.

Notes on the entries, because each is a judgement:

- **The PDF signature is required at offset 0.** The PDF specification tolerates leading
  junk and most readers scan the first kilobyte for `%PDF-`. Requiring it first is
  stricter than the format and deliberately so: a file that needs a lenient scan to be
  recognised is a file that two readers will disagree about, which is the polyglot
  problem in miniature.
- **`FF D8 FF` is three bytes and is the standard JPEG signature.** Weaker than PNG's
  eight, and that is inherent to the format rather than a shortcut here.
- **PDF is the parse-hostile entry, and nothing here parses it.** The check is a prefix
  comparison, so `security.md` §7's "never parse an uploaded file with a library not
  chosen for hostile input" is satisfied vacuously. It stops being vacuous the day a
  retrieval endpoint serves one to a browser — a hazard that slice inherits and this one
  records.
- **Membership is provisional.** The product domain is unnamed (D8), so nobody can say
  today whether this API takes pictures, documents, or spreadsheets. Open question 3 is
  where that is settled. The migration declines to constrain `content_type` to this list
  for the same reason: a check there would make a fourth type a migration on top of a
  table row.

## No sniffing crate, and the condition under which one wins

**Rejected: `infer` or similar.** It knows hundreds of types and is well-tested. It lost
because the allowlist is three entries whose signatures are byte prefixes, so the check
is a `starts_with` per row and no dependency and no supply-chain surface — and because a
general sniffer returns types that then have to be filtered down to this same allowlist
anyway, so the crate would sit *behind* the table rather than replace it.

**It wins when either of these becomes true**, and this paragraph is here so the next
person does not have to re-derive it:

1. The allowlist grows past roughly six entries. Past that the hand-rolled table stops
   being obviously correct at a glance, which was its whole advantage.
2. An entry gains a **container format** — anything ZIP-based, such as an Office
   document or an `.odt`. There a prefix check identifies the *container* (`PK\x03\x04`)
   and not the content, so a `.docx` and a malicious `.zip` are the same five bytes. A
   prefix comparison cannot express that distinction at all, and a crate that can is
   worth the dependency.

## `struct AllowlistEntry`

Private, and returned by value from a `const fn`, so a row exists only as a compile-time
value. Grouping the three fields keeps the table a table: the signature that admits a
file and the strings recorded for it are one edit, not three that can drift apart.

## `pub enum UploadKind`

A closed enum rather than a string, and the closure is the security property: there is
no denylist to get wrong, and no way to name a type that is not one of these three
(`security.md` §7). Obtained only from [`sniff`](Self::sniff), so possessing one is the
proof that the file's own leading bytes said so.

`Copy` because it is a three-state tag; the accessors take `self` by value accordingly.

## `impl UploadKind`

### `const ALL: [Self; 3] = [Self::Png, Self::Jpeg, Self::Pdf];`

The order is immaterial to the answer and a test says why: the three signatures
differ in their **first** byte (`0x89`, `0xFF`, `0x25`), so no input can match two
rows and re-ordering this list cannot change a single verdict. It is written
longest-signature-first anyway, so that if a future entry ever *did* prefix another,
the more specific one would win by position rather than by luck.

This is the one part of the table the compiler does not check — module docs.

### `pub fn sniff(bytes: &[u8]) -> Result<Self, AppError>`

**Takes no declared content type, and that absence is the API.** §7 decided the
declared value is not consulted at all; a parameter for one is the only way that
decision could later be softened into "cross-check them", so there is no parameter.
A test binds this function to its signature as a `const` to make the absence a
compile error to remove.

Only a prefix is examined — never a scan, never a parse, never a decompression. A
slice shorter than a signature simply does not match it ([`slice::starts_with`] is
`false` for a needle longer than the haystack), so a one-byte body and an empty body
are ordinary refusals rather than a read past the end.

### `pub const fn content_type(self) -> &'static str`

`&'static str` and `const fn`: this value is a compile-time constant of this crate
and cannot carry a client byte. The declared content type on the multipart part is
not an input to it, or to anything (§7).

### `pub const fn extension(self) -> &'static str`

`&'static str` and `const fn`, for the same reason as
[`content_type`](Self::content_type) — no byte of the sender's filename reaches the
name on disk. Every value here is two to four lower-case alphanumerics, which is
what `ck_uploads_storage_name_format`'s `^[0-9a-f]{32}\.[a-z0-9]{2,4}$` requires; a
test ties the two so a future entry cannot be added that the database would refuse.

### `const fn entry(self) -> AllowlistEntry`

The match is exhaustive, so a new variant is a compile error until its row is
written, and the row is one place rather than three.

> `magic: b"%PDF-",`

`%PDF-`, and at offset 0. Most readers scan the first kilobyte for this;
requiring it first is stricter than the format on purpose (module docs).

## `mod tests;`

### `fn assert_rejected(bytes: &[u8])`

Callers are separate `#[test]`s so a failure names the shape in the test name; the
message names the exact input inside a shape.

### `fn each_allowlisted_signature_is_detected()`

---- each allowlist entry's exact prefix -----------------------------------------

> `assert_eq!(sniffed(&PNG), UploadKind::Png);`

The signature and nothing else: the shortest possible accepted input for each
row, which is also the case that proves the comparison does not require trailing
content to be present.

### `fn a_signature_followed_by_a_body_is_detected()`

> `let png = [PNG.as_slice(), b"IHDR\x00\x00\x00 not really a png"].concat();`

The realistic shape. Only the prefix is examined, so whatever follows is
irrelevant — including, deliberately, bytes that are not valid for the format:
nothing here parses the file (module docs).

### `fn the_stored_constants_are_the_ones_the_table_names()`

> `assert_eq!(UploadKind::Png.content_type(), "image/png");`

§7.1's table, read back. The `.jpg` for a `image/jpeg` is deliberate and is the
kind of thing that gets "corrected" to `.jpeg` by someone tidying up — which
would change every future storage name for no reason.

### `fn input_shorter_than_the_shortest_signature_is_refused_and_reads_nothing_past_its_end()`

---- truncation, emptiness, and reading past the end ------------------------------

> `assert_rejected(&[]);`

The shortest signature is JPEG's three bytes, so nothing below can match any row
— and the point of the case is that it must *refuse*, not panic. `starts_with` is
false for a needle longer than the haystack, which is the whole of why there is
no length check anywhere in `sniff`.

### `fn a_truncated_signature_is_refused()`

> `for kind in UploadKind::ALL {`

Every proper prefix of every row, exhaustively. Each is bytes that *begin* like an
allowlisted file and are not one, which is the case a naive "compare what we have"
implementation would wrongly admit.

### `fn an_empty_body_is_a_415_and_not_a_validation_failure()`

> `let err = UploadKind::sniff(&[]).expect_err("an empty body matches no signature");`

§14.4 files "including zero bytes" under this row and not under `Validation`, so
an empty upload is refused 415 here and never reaches
`ck_uploads_byte_size_positive` — the constraint is a backstop for a write that
did not come through the application, not the thing that catches an empty file.

### `fn a_real_file_of_a_non_allowlisted_type_is_refused()`

---- real files of non-allowlisted types ------------------------------------------

> `let cases: [(&str, &[u8]); 10] = [`

Actual signatures of actual formats, not random bytes: these are the files people
genuinely try to upload, and the executable ones are the files people try to
upload on purpose. Every one of them is refused because it is not on the list —
there is no denylist here that could have missed one (`security.md` §7).

### `fn a_pdf_signature_that_is_not_at_offset_zero_is_refused()`

> `assert_rejected(b"\n%PDF-1.7");`

The polyglot row (§7.1). The PDF specification tolerates leading junk and most
readers scan the first kilobyte, so each of these is a file some reader would
happily open as a PDF — and this API will not, because a file two readers
disagree about is the whole hazard.

### `fn a_polyglot_is_decided_by_its_first_bytes_and_never_by_what_it_also_contains()`

> `let polyglot = [PNG.as_slice(), b"IHDR", PDF.as_slice(), b"1.7"].concat();`

A real PNG whose body happens to contain `%PDF-`. It is a PNG, stored with a
`.png` extension and an `image/png` content type, because the prefix is the whole
of the question — there is no scan that a second, later signature could win.

### `fn sniff_has_no_parameter_for_a_declared_content_type()`

---- the declared content type has nowhere to go ----------------------------------

> `const SNIFF: fn(&[u8]) -> Result<UploadKind, AppError> = UploadKind::sniff;`

§7's decision, asserted by the compiler rather than by a comment. Binding `sniff`
to this exact function type fails to compile the moment somebody adds a
`declared: &str` parameter — which is the only way "do not consult it at all"
could soften into "cross-check them", the alternative §7 explicitly rejected.

### `fn bytes_that_disagree_with_a_declared_type_are_decided_by_the_bytes_in_both_directions()`

> `let parts: [(&str, &[u8], UploadKind); 4] = [`

Both directions of the disagreement, modelled the way a multipart part models it:
a declared string beside a byte body. The declared half is deliberately never
passed to anything — there is no argument to pass it to — so a sender who labels a
PDF as a PNG gets a PDF, and a sender who labels a PNG as a PDF gets a PNG.

### `fn a_declared_type_cannot_rescue_bytes_that_match_no_row()`

> `assert_rejected(b"MZ\x90\x00\x03\x00\x00\x00");`

The direction that matters for security rather than for correctness: declaring
`image/png` over a Windows executable buys nothing, because the declaration is
read by no line of this module.

### `fn the_stored_strings_are_compile_time_constants_of_this_crate()`

---- structural claims -----------------------------------------------------------

> `const PNG_CONTENT_TYPE: &str = UploadKind::Png.content_type();`

The load-bearing property of §7.1, stated so that the *compiler* proves it: these
items are evaluated at compile time, which is only possible because the accessors
are `const fn` returning `&'static str` with no input but `self`. A future edit
that derived either value from a client byte — the multipart part's declared type,
the filename's extension — could not compile these lines.

### `fn every_extension_is_one_the_storage_name_constraint_admits()`

> `for kind in UploadKind::ALL {`

`ck_uploads_storage_name_format` is `^[0-9a-f]{32}\.[a-z0-9]{2,4}$`, so an
extension outside `[a-z0-9]{2,4}` makes every storage name for that type
unwritable — an `INSERT` failure at run time for a table row somebody added at
compile time. This is the `the_length_bound_is_the_column_width` of this module:
the two move together or this line fails first.

### `fn every_content_type_fits_the_column()`

> `for kind in UploadKind::ALL {`

`uploads.content_type` is `varchar(64)`. Every value is ASCII, so bytes and
characters coincide here and the two readings cannot disagree — unlike
`original_filename`, where they do.

### `fn all_lists_every_kind()`

> `for kind in [UploadKind::Png, UploadKind::Jpeg, UploadKind::Pdf] {`

The one part of the table the compiler cannot check (module docs): a variant
missing from `ALL` compiles and is simply never detected, so an accepted format
would silently become a 415. The match is exhaustive, so adding a variant breaks
*this test's compilation* until somebody looks at this list — which is the moment
to notice the omission.

### `fn every_kind_sniffs_back_to_itself_from_its_own_signature()`

> `for kind in UploadKind::ALL {`

Round-trip over the table rather than over a hand-written list, so a fourth entry
is covered by this test the day its row is written.

### `fn no_two_kinds_share_a_signature_a_content_type_or_an_extension()`

> `for (index, kind) in UploadKind::ALL.iter().enumerate() {`

Three collisions that would each be silent. Two rows with the same first bytes
would make the second unreachable; two with the same content type or extension
would make the stored record ambiguous about which row admitted the file.

### `fn the_order_of_the_allowlist_cannot_change_a_verdict()`

> `for (index, kind) in UploadKind::ALL.iter().enumerate() {`

`ALL`'s doc claims the order is immaterial because the three signatures differ in
their first byte. This is that claim: no input can match two rows, so no
re-ordering can change an answer. If a future entry ever does prefix another, this
line fails and the ordering becomes a decision rather than an accident.
