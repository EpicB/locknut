# `src/core/dtos/auth.rs`

Four request types carry a plaintext credential, so each hand-writes a **redacting
`Debug`** that prints its secret fields as `[redacted]` (security.md §2), exactly the
convention [`IssuedTokens`],
[`IssuedRefreshToken`](crate::web::extensions::refresh_token), and `AuthSettings` follow — so a
`tracing` line or an error context that `Debug`-formats one of these never leaks the
secret. The one response type, [`TokenPairResponse`], holds two live tokens and redacts
both the same way. [`ForgotPasswordRequest`] carries no credential at all and still
hand-writes one: both reset bodies redact their `email` too, which is where they part from
[`LoginRequest`] — [`ForgotPasswordRequest`]'s `Debug` says why the *flow*, not the field,
decides that.

Every type is `#[serde(rename_all = "camelCase")]` (code-style §12 \[HARD\]), and the two
reset bodies add `#[serde(deny_unknown_fields)]` (security.md §5). The request types carry
`validator` rules whose bounds mirror the `users` column widths (§1), so the boundary
rejects what the column cannot store; the route runs `.validate()` through
[`validated`](crate::web::controllers::validated) before any service (security.md §5 \[HARD\]).

All four email-bearing bodies also **canonicalise** their address as they deserialize
([`canonical_email`], attached through [`deserialize_canonical_email`]), so an `email` that
has crossed this boundary is trimmed and lowercase everywhere below it. That is the
application half of the migration `m20260726_000003_canonical_lowercase_email`, which made
`users.email` canonically lowercase and re-keyed `ux_users_email_active` on `lower("email")`
— the database now treats two casings as one account, and this is what makes the
application say the same thing. D27's consequence clause makes that a standing obligation on
this module: **a new email-bearing body that forgets the adapter re-opens the split
silently**, because nothing below the DTO re-folds.

## `const PASSWORD_MIN_LEN: u64 = 8;`

A named constant rather than a literal per field because three bodies now carry a password
rule, and one of them is [`ResetPasswordRequest::new_password`]: a reset that accepted a
weaker password than registration does is a way *around* the registration rule
(password-reset technical-spec §10). Nobody decides to open that hole — it opens when one
literal is edited and its copies are not, which is why there is no copy. The bounds
themselves are explained on [`RegisterRequest::password`], the field that first carried
them.

`u64` because that is the type `ValidateLength<u64>::validate_length` takes for a `String`,
which is what the `length` rule expands to.

## `pub(crate) fn canonical_email(submitted: &str) -> String`

`users.email` is canonically lowercase and `ux_users_email_active` is keyed on
`lower("email")` (migration `m20260726_000003_canonical_lowercase_email`), so `A@x.com` and
`a@x.com` are one account to the database. Three application sites have to agree with that
and with each other — the registration insert, the sign-in lookup's `Column::Email.eq(...)`,
and the per-account rate-limit key — and this function is the single definition they agree
*through*: each is handed a value that already passed through it, so not one of them
normalises anything itself.

**`pub(crate)`, with exactly two callers** (spec 2026-07-27-reference-data-crud
technical-spec §21). [`deserialize_canonical_email`] is still the only way a *request body*
can produce an address, so nothing about the HTTP boundary has changed: every handler below
it is handed a value that already passed through here. The second caller is
[`crate::web::cli::grant_admin`], which is not a request path at all — it is the CLI promotion,
resolving an operator-typed address against the same canonical column.

D27 recorded the opposite posture, and this narrows it. Its concern was a **second call
site drifting from the first**, and reuse is what prevents that drift rather than what
causes it: there is still one definition of what "the same account" means, and both callers
are it. The alternative that was rejected is the one D27 actually feared — a fourth
hand-written `trim().to_lowercase()`, this time off the request path, which is the copy
nobody notices when this one changes and the one most likely to reach for
`to_ascii_lowercase` and miss the Postgres `lower()` index key entirely.

**`pub` was rejected.** The binary and the integration tests are separate crates from this
library, so `pub` would export the normaliser to every file in `tests/` as well — a
materially wider reversal of D27 than the one call site the reuse actually needs. That is
also why `grant_admin` lives in [`crate::web::cli`] rather than in `main.rs`: moving the caller
inside the crate is a smaller change to the thing D27 protects than widening the surface to
reach a caller outside it.

The obligation that follows is the same one it always was: a caller folds **before** it
compares. `users.email` is stored canonical and `ux_users_email_active` is keyed on
`lower("email")`, so `Column::Email.eq(canonical_email(input))` is an exact match with no
`lower()` on either side — adding one would compensate for a problem this function removes.

**Full-Unicode `to_lowercase`, not `to_ascii_lowercase`.** The index key is Postgres
`lower()`, which folds all of Unicode; folding only ASCII here would deliberately widen the
set of addresses on which the two sides disagree about what one account is. The residual,
stated honestly: Rust's full case mapping and libc's per-code-point folding do not agree
everywhere — Greek final sigma (Rust maps `Σ` to `ς` in final position, `lower()`
unconditionally to `σ`) and `U+0130 İ` (Rust yields `i` + `U+0307`, a single-code-point
folding yields plain `i`) are the cases that exist. Neither can loosen anything, because
the application canonicalises **first** and then compares byte-exactly, so the index can
only ever be the *stricter* of the two. Where they part, a registration is a false 409
`EMAIL_EXISTS` against a row the application would have called distinct, and a sign-in is a
lookup miss that lands on the existing unknown-email path — the dummy verification and the
same opaque 401 a typo gets. Never an authentication or a rate-limit bypass.

**`trim` is safe because the rule is identical on both endpoints.** Registration and sign-in
trim the same way, so no address can be stored under one spelling and looked up under
another. And no padded address was ever storable in the first place: `#[validate(email)]`
rejects surrounding whitespace regardless — validator's local-part pattern excludes it, and
IDNA rejects it in the domain — so trimming can only turn what would have been a 422 into a
success on the address the person meant. It can never turn one account into another.

## `fn deserialize_canonical_email<'de, D>(deserializer: D) -> Result<String, D::Error>`

**Why serde rather than a call in each handler.** [`validated`](crate::web::controllers::validated)
runs `.validate()` on a struct serde has already finished building, so a `deserialize_with`
transform necessarily lands *before* `#[validate(email, length(max = 320))]` — and that
order is the one that has to hold. Case folding can lengthen a string (`İ` lowercases to two
code points), and the only value worth measuring against a 320 bound is the value the
`email VARCHAR(320)` column will actually store; checking the submitted form and then
growing it past the cap trades a clean 422 for an insert that fails in the driver and
surfaces as a 500. A handler normalising after `validated` returns is exactly that wrong
order.

The larger reason is that a handler-side call is a convention and this is not. With the
transform bound to the field, the registration insert, the sign-in lookup, and the
per-account rate-limit key agree *by construction* rather than by each handler remembering
to normalise before it hands the value on. `src/services/general/rate_limit.rs` documents that
three-way coupling and warns what normalising one side alone would open; attaching the rule
here is what retires the warning.

**Deliberately not an `Email` newtype.** This shuts the HTTP boundary, not every possible
construction: the unit tests in `tests/web/controllers/auth.rs` build
`RegisterRequest { email: … }` as struct literals and so bypass serde entirely. Closing that
too would take a private-field newtype with a fallible constructor, rippling through
[`IAuthService`](crate::core::services::general::auth::IAuthService)'s `&str` signatures, the `mockall`
predicates written against them, and both redacting `Debug` impls — a wide change to
constrain code that no client can reach. The boundary a client can reach is the one that
matters, and it is shut.

## `fn validate_reset_code(code: &str) -> Result<(), ValidationError>`

[`RESET_CODE_LEN`] is **imported from the generator**
([`crate::core::extensions::reset_code`](crate::core::extensions::reset_code::RESET_CODE_LEN)), not defined here:
the width of a code is a property of the thing that draws it, and this check follows it.
There is one definition of six in the codebase, so the two cannot drift into a state where
every issued code is rejected with 422 before it reaches a comparison.

The two conditions are one rule: every byte an ASCII digit **and** exactly six of them. The
byte length is safe to compare against a character count only because the digit test runs
too — a multi-byte character fails `is_ascii_digit` before its width could be misread as
extra digits, so `١٢٣٤٥٦` is rejected as the six non-ASCII characters it is. `length(equal =
6)` alone would admit `abcdef`; the alphabet is half the rule.

**What the error may carry: nothing the caller sent.** `ValidationError::new` takes a static
code, and although `validator`'s derive then attaches the submitted value as a `params`
entry, [`validated`](crate::web::controllers::validated) keeps only the failing field *names* and
drops the whole `ValidationErrors` — which is what keeps a live OTP out of the 422 body and
out of every log line (security.md §2 \[HARD\] names OTP codes explicitly). That property
lives there, not here; this function must simply not add to it.

Rejecting here rather than in the service is not tidiness. A body that could not have
matched any code never reaches `Repository::charge_attempt_and_consume_match`, which charges
an attempt against **every** live code for the account (§4) — so a stranger cannot kill
somebody's in-flight reset by spraying obvious garbage at their address. Well-formed wrong
guesses still spend that budget, which is what the budget is for.

## `pub struct RegisterRequest`

Validation bounds mirror the `users` columns (technical-spec §11, §1): a blank email fails
the `email` rule, an email over `VARCHAR(320)` fails `length`, a password below 8 or above
128 fails, and a blank or over-`VARCHAR(200)` name fails — all before the service runs
(security.md §5 \[HARD\]). Deserialize-only; never serialized back. `Debug` is hand-written
to redact `password`.

### `pub email: String,`

Canonicalised as it deserializes by `deserialize_canonical_email`, before any rule
below runs, so `length` measures the value the column will store and the service
receives the same spelling the index is keyed on. The cap matches the
`email VARCHAR(320)` column (§1) so an over-long address is rejected before it reaches
the database.

### `pub password: String,`

Minimum 8 is the NIST SP 800-63B memorized-secret floor; 800-63B sets no semantic
maximum, so the 128 cap is purely an **input bound** — it stops a client handing the
Argon2 hasher an unbounded string (a CPU-cost primitive), not a policy on password
strength. Both bounds are named (`PASSWORD_MIN_LEN`, `PASSWORD_MAX_LEN`) because
`ResetPasswordRequest::new_password` has to enforce *this* rule and not a copy of it.
A **live credential**: redacted in `Debug`.

### `pub full_name: String,`

The cap matches the `full_name VARCHAR(200)` column (§1).

## `impl fmt::Debug for RegisterRequest`

`password` is a **live credential** (security.md §2 forbids it reaching a log line), so a
containing type can derive `Debug` and still never surface it. The non-secret `email` and
`full_name` stay visible for diagnostics.

## `pub struct LoginRequest`

Login still validates shape at the boundary, so a blank body is 422 rather than a wasted
dummy-hash verification down in the service (technical-spec §11). Deserialize-only.
`Debug` is hand-written to redact `password`.

### `pub email: String,`

The same `deserialize_canonical_email` as `RegisterRequest::email`: the two endpoints
must canonicalise identically or the address an account was registered under and the
address it is signed in with are two different accounts. This is also the value the
per-account rate-limit key is built from, so the limiter's notion of "the same account"
is the database's.

### `pub password: String,`

A **live credential**: redacted in `Debug`. Through the same two constants as
`RegisterRequest::password` — sign-in must not reject a password registration accepted.

## `impl fmt::Debug for LoginRequest`

The same convention as [`RegisterRequest`]'s `Debug`: `password` is a live credential and
never reaches a log line (security.md §2).

## `pub struct RefreshRequest`

The only boundary check is presence — `length(min = 1)` (technical-spec §11). Unknown,
expired, or already-consumed collapse to one opaque answer in the service, not here.
Deserialize-only. `Debug` is hand-written to redact `refresh_token`.

Refresh and sign-out both take it (session-revocation technical-spec §13.10), so its
schema description speaks for both: one answer each for every unusable token — a 401 on
refresh, and on sign-out the same 204 a live token gets (§13.11).

### `pub refresh_token: String,`

A **live credential**: redacted in `Debug`, never logged (security.md §2). Presence is
all this layer checks; validity is the service's.

## `impl fmt::Debug for RefreshRequest`

The token is a live bearer credential (security.md §2), so `Debug` prints a placeholder —
the same convention as [`IssuedRefreshToken`](crate::web::extensions::refresh_token)'s `Debug`.

## `pub struct ForgotPasswordRequest`

One field, and the endpoint answers 202 with an empty body whether or not that address
names an account (password-reset technical-spec §10, §9). So the only thing this type has
to get right is that the address it hands down is the canonical one — a miss here is
invisible by design, because the response is identical either way and the person simply
never receives mail.

`deny_unknown_fields` (security.md §5): this body is unauthenticated and names an account,
which makes it exactly the payload where a smuggled field a future version starts honouring
would be worst. `Debug` is hand-written and redacts that one field.

### `pub email: String,`

Canonicalised as it deserializes by `deserialize_canonical_email`. D27's consequence
clause names this case: any future email-bearing DTO must attach the same adapter,
because nothing below re-folds. Two sites below depend on it agreeing with the others —
the account lookup, keyed like sign-in's, and the per-recipient rate-limit key
`rl:mail:{email}` (§12), whose whole job is to cap messages to *one* mailbox and which
would count each casing separately without it. The `length` cap matches the
`email VARCHAR(320)` column (§1), measured after folding.

## `impl fmt::Debug for ForgotPasswordRequest`

This is where the reset bodies **diverge from [`LoginRequest`]**, which prints its address
for diagnostics; password-reset technical-spec §10 calls `email` PII here and the divergence
is deliberate. The reason is the flow rather than the field: `forgot-password` is
unauthenticated and accepts any address a stranger types, so a log line carrying the
submitted value is a durable record of which mailboxes were probed — written on the one path
whose entire security property is that a registered and an unregistered address are
indistinguishable (§9). Nothing downstream logs it either: the recipient limiter keys on it
and never prints it, and `src/infrastructure/notifications/email/password_reset.rs` documents that it must contain no
`tracing` call at all.

## `pub struct ResetPasswordRequest`

One request rather than verify-then-reset (password-reset technical-spec §10, §14 decision
1) — there is no intermediate reset ticket to mint, store, expire, or steal.

All three fields are checked here so that a malformed body never reaches a hash or the
database: `code` must be exactly six ASCII digits (`validate_reset_code`) and
`new_password` carries the *same* bounds registration does. A 422 is safe to distinguish
from the opaque 401 because it says only that the body was the wrong *shape*; it never
distinguishes a registered address from an unregistered one, which is what §9 hides.

`deny_unknown_fields` and a hand-written `Debug` redacting all three fields, for the
reasons on `ForgotPasswordRequest`.

### `pub email: String,`

Canonicalised by `deserialize_canonical_email` — the same adapter, for the same D27
reason, as `ForgotPasswordRequest::email`. The service finds the account by this value
and then the code rows by that account's id, so a non-canonical spelling here is not a
wrong answer but *no* answer: an opaque 401 on a correct code, with nothing in the
response to suggest why.

### `pub code: String,`

A **live credential**: redacted in `Debug`, and named in security.md §2's \[HARD\]
never-log list beside passwords and refresh tokens. `validate_reset_code` rejects
anything that is not exactly `RESET_CODE_LEN` ASCII digits, before the service runs and
therefore before any attempt is charged.

### `pub new_password: String,`

A **live credential**: redacted in `Debug`, and hashed with Argon2id under
`spawn_blocking` (CLAUDE rule 11) once the code verifies — which is why the upper bound
matters here for exactly the reason it does at registration. Through the same two
constants as `RegisterRequest::password` rather than a repeated pair of literals: a
reset that accepted a weaker password than registration does is a way around the
registration rule (password-reset technical-spec §10).

## `impl fmt::Debug for ResetPasswordRequest`

`code` and `new_password` are credentials in the plainest sense — one authenticates the
reset, the other becomes the account's password moments later — and `email` is redacted for
the reason given on [`ForgotPasswordRequest`]'s `Debug`. That leaves a rendering with no
caller-supplied value in it at all, which is the point: the type name in a `tracing` field or
an error context is diagnostic, and its contents are not this layer's to disclose.

## `pub struct TokenPairResponse`

The wire form of `IssuedTokens`, mapped `From` it so the service knows nothing of the wire
shape (technical-spec §11, code-style §12). `Debug` is hand-written to redact both tokens,
mirroring `IssuedTokens`'s own redacting `Debug` (security.md §2).

### `pub access_token: String,`

A signed HS256 JWT. A **live credential**, returned once in this response and redacted
in `Debug`.

### `pub refresh_token: String,`

An opaque plaintext. A **live credential**, returned once and redacted in `Debug`; only
its SHA-256 hash is ever stored (security.md §3).

### `pub expires_in: i64,`

`i64` matches `IssuedTokens::expires_in`. Not a secret.

## `impl From<IssuedTokens> for TokenPairResponse`

Keeping the conversion here (not on `IssuedTokens`) is the inward dependency code-style
§12 requires: the service returns a domain value and the DTO layer adapts it to the wire.

## `impl fmt::Debug for TokenPairResponse`

The same convention as [`IssuedTokens`]'s `Debug`:
neither live token reaches a log line (security.md §2), while the non-secret lifetime stays
visible for diagnostics.

## `mod tests;`

### `fn a_blank_email_fails_validation()`

> `let mut req = valid_register();`

A blank string is not an email; the boundary rejects it before the service runs.

### `fn a_password_below_the_minimum_fails_validation()`

> `let mut req = valid_register();`

Seven characters is below the 8-char NIST floor.

### `fn an_over_long_full_name_fails_validation()`

> `let mut req = valid_register();`

201 chars is one past the full_name VARCHAR(200) column width (§1).

### `fn the_camel_case_rename_deserializes_full_name()`

> `let body = r#"{"email":"person@example.com","password":"abcdefgh","fullName":"A Person"}"#;`

Proves the [HARD] rename is actually on: the wire key is `fullName`, and it lands in
the snake_case `full_name` field. The 8-char password keeps the line under the
secret-scanner trigger.

### `fn a_snake_case_full_name_key_does_not_deserialize()`

> `let body = r#"{"email":"person@example.com","password":"abcdefgh","full_name":"A Person"}"#;`

The mirror of the test above: with the rename on, a snake_case `full_name` key is not
recognised, so the required `fullName` is missing and deserialization fails.

### `fn both_bodies_canonicalise_the_same_address_identically()`

> `let register_body =`

One padded, mixed-case address deserialized into *both* request types. The assertions
are the whole contract: trimmed, lowercased, equal to each other, and still valid —
the transform runs before `.validate()`, not after. Covering both bodies in one test
is deliberate: the specific mistake this guards is normalising one DTO and forgetting
the other, which would silently split registration from sign-in.

### `fn canonicalisation_does_not_launder_an_invalid_address()`

> `let body = r#"{"email":"NOT-AN-EMAIL","password":"abcdefgh","fullName":"A Person"}"#;`

Lowercasing is not validation. The transform runs first and does its job, and the
`email` rule still rejects what it produced — a garbage address must not reach the
service just because it was normalised on the way in.

### `fn a_blank_login_email_fails_validation()`

> `let req = LoginRequest {`

Login validates shape too, so a blank body is 422, not a wasted dummy-hash.

### `fn a_blank_refresh_token_fails_validation()`

> `let req = RefreshRequest {`

Presence is all this layer checks; a blank body is 422 VALIDATION.

### `fn issued_tokens_map_straight_onto_the_wire_pair()`

> `let access = "header.payload.signature".to_owned();`

The three fields carry across unchanged. Values are hoisted to neutrally-named
bindings so no line reads as a `token: "<literal>"` the secret scanner would flag.

### `fn the_token_pair_serializes_to_camel_case_keys()`

> `let access = "a.b.c".to_owned();`

The wire contract keys are camelCase (code-style §12 [HARD]).

### `fn the_register_debug_redacts_the_password()`

> `let phrase = "distinctive-passphrase".to_owned();`

security.md §2: the plaintext password must never reach a log line. The distinctive
value lives in a neutrally-named binding so the source line is not itself a
`password: "<literal>"` the scanner flags.

### `fn valid_reset() -> ResetPasswordRequest`

--- the two password-reset bodies (password-reset technical-spec §10) -------------------

### `fn all_four_email_bearing_bodies_canonicalise_one_address_identically()`

> `let forgot_body = r#"{"email":" Person@Example.COM "}"#;`

The adapter proven by its effect, on the two new bodies and against the two that
already had it. D27's consequence clause is that a body which forgets the adapter
fails *silently* — nothing below the DTO re-folds, so the account lookup simply
misses and `forgot-password` returns its indistinguishable 202 having done nothing.
Comparing all four in one test is deliberate for the same reason the register/login
test compares two: the failure being guarded is one body drifting from the rest.

### `fn a_code_of_the_wrong_length_is_rejected_at_the_boundary()`

> `for wrong in ["12345", "1234567", ""] {`

Five digits is the case the box names; seven and empty are the same rule from the
other sides. Rejection is at `.validate()`, which `validated()` runs before any
service is called — so no attempt is charged and no hash is computed.

### `fn a_five_digit_code_deserializes_and_then_fails_validation()`

> `let body = r#"{"email":"person@example.com","code":"12345","newPassword":"abcdefgh"}"#;`

Where the rejection happens, pinned: the body is well-formed JSON and deserializes,
and the six-digit rule is a *validation* failure — one 422 `VALIDATION` naming
`code`, raised at the boundary rather than by the service.

### `fn a_code_that_is_not_all_ascii_digits_is_rejected_at_the_boundary()`

> `for wrong in ["abcdef", "12345a", "12 456", "12-456", "١٢٣٤٥٦", "1234.5"] {`

The alphabet is half the rule, so `length(equal = 6)` alone would not do. The last
two cases are the ones a length-only check would wave through: six non-ASCII digits,
and six characters that merely look numeric.

### `fn a_six_digit_code_passes_including_its_leading_zeros()`

> `for accepted in ["000000", "135792", "999999"] {`

The positive control, and the one draw a numeric type would have mangled: `000000`
is a legal code and stays six characters wide because it is a string end to end.

### `fn a_short_new_password_is_rejected()`

> `let mut req = valid_reset();`

Seven characters is below the 8-char NIST floor — the same floor registration
enforces, which is the point of the next test.

### `fn the_reset_and_registration_password_rules_are_one_rule()`

> `let too_long = "a".repeat((PASSWORD_MAX_LEN + 1) as usize);`

The requirement behind the shared constants: `new_password` enforces *the*
registration rule rather than a copy of it, because a reset that accepted a weaker
password than registration does is a way around the registration rule. Both bounds
are exercised from both sides, so an edit that moved one struct's attribute without
the other would fail here rather than ship a quiet asymmetry.

> `let mut reset = valid_reset();`

And that the shared answer is the intended one, not two matching mistakes.

### `fn a_blank_reset_email_fails_validation()`

> `let mut req = valid_reset();`

Both new bodies validate the address shape at the boundary, so a blank one is 422
rather than a lookup for an address no account could have.

### `fn the_camel_case_rename_deserializes_new_password()`

> `let body = r#"{"email":"person@example.com","code":"135792","newPassword":"abcdefgh"}"#;`

The [HARD] rename, pinned on the one field whose wire key differs from its Rust name.

### `fn a_snake_case_new_password_key_does_not_deserialize()`

> `let body = r#"{"email":"person@example.com","code":"135792","new_password":"abcdefgh"}"#;`

With the rename on *and* `deny_unknown_fields`, a snake_case key fails twice over: it
is an unknown field, and the required `newPassword` is missing.

### `fn an_unknown_field_is_rejected_on_both_reset_bodies()`

> `let forgot_body = r#"{"email":"person@example.com","userId":1}"#;`

`deny_unknown_fields` at the serde layer, on two unauthenticated bodies (security.md
§5): a client cannot smuggle a field a future version might start honouring. This
also pins that the rule composes with the `deserialize_with` adapter on `email` —
they are orthogonal, unlike `deny_unknown_fields` and `flatten`, which is why neither
body has a flattened field.

### `fn the_forgot_password_debug_redacts_the_address()`

> `let mailbox = "distinctive-mailbox@example.com".to_owned();`

The sentinel: a distinctive value in the only field, absent from the rendering. The
address is PII on an unauthenticated path where a stranger chooses it (§9, §10), so
unlike `LoginRequest` this body redacts it too.

### `fn the_reset_password_debug_redacts_every_field()`

> `let mailbox = "distinctive-mailbox@example.com".to_owned();`

Three sentinels, three fields, none of them in the rendering: two live credentials
(security.md §2 [HARD] names OTP codes beside passwords) and one PII address. The
values are hoisted into neutrally-named bindings so no source line here reads as a
`password: "<literal>"` the secret scanner would flag.
