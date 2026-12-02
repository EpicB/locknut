# `src/core/extensions/reset_code.rs`

A reset code is a **bearer credential** with 19.93 bits behind it, drawn from the OS
CSPRNG, mailed to the account's address once, and stored **only as its SHA-256 hex** —
the plaintext never touches the database (password-reset technical-spec §2,
security.md §3 \[HARD\]). Unlike a refresh token it is not looked up by that hash: the
account resolves by email first and the code row by `user_id`, so the stored hash is
*compared*, in constant time, rather than searched by (technical-spec §2).

**What hashing buys here, stated honestly**, because the answer differs from
[`refresh_token`]'s: a six-digit code has only 10⁶ preimages, so a
rainbow of every possible SHA-256 is under 32 MB and takes seconds to build. Against
somebody who reads the table the hash is **not** secret. It is hygiene — it keeps a live
credential out of a `SELECT *`, a backup, and a query log — and it satisfies security.md
§3's \[HARD\] "anything bearer-like that we store is stored hashed". What actually holds
this credential up is the per-code attempt cap and the per-recipient send limit
(technical-spec §12), never the entropy of six digits. The upgrade, if the threat model
tightens, is a keyed hash under a dedicated pepper (technical-spec §15).

Like [`password`](super::password) beside it and the [`jwt`](crate::web::extensions::jwt) and
[`refresh_token`] modules, this one names nothing above it: it
returns plain strings, so the service layer composes it without this code reaching back
up into a request, a DTO, or an entity.

[`generate`] is a plain **synchronous** function, not a `spawn_blocking` task: seeding a
ChaCha12 from 32 bytes of OS entropy, sampling one integer, and running one SHA-256 over
six bytes is microseconds of work, not the CPU-bound hashing CLAUDE rule 11 sends to a
blocking pool — that rule is for Argon2.

**Nothing here logs, and nothing here may ever be `#[tracing::instrument]`ed.** OTP codes
are named by hand in security.md §2's \[HARD\] never-log list, and `instrument` records
every argument it is not explicitly told to skip — so an attribute on a function taking or
returning a code is a leak by default. [`IssuedResetCode`] carries a redacting `Debug` so
a containing type can derive `Debug` without printing the live credential. The only
diagnostic that ever leaves is the *kind* of an entropy fault, which carries no code
bytes.

## `pub(crate) const RESET_CODE_LEN: usize = 6;`

Six is a **constant and must not become a setting** — technical-spec §5 says so and gives
the reason: §12's margin is 10⁶ codes against five attempts per code and three codes per
recipient per hour, and a shorter width set in one environment's toml would cut that by
orders of magnitude with nothing to notice.

**This is the definition, and it lives with the generator on purpose.** The width of the
code is a property of the thing that draws it; the boundary rule in
`crate::core::dtos::auth::validate_reset_code` follows it and imports this constant rather than
restating `6`. The two are the same number by definition — a generator drawing a different
width would emit codes the DTO rejects with 422 before they reached a comparison, breaking
every reset for roughly the fraction of draws that differ. There is exactly one `6` in the
codebase and it is here.

## `const RESET_CODE_MAX: u32 = 10u32.pow(RESET_CODE_LEN as u32) - 1;`

Derived from [`RESET_CODE_LEN`] rather than written out, so the width and the sampling
range cannot drift apart. Together with a `0` lower bound this is the inclusive range
[`generate`] samples — `000000`–`999999`, all 10⁶ of them, which is the count
technical-spec §12's arithmetic rests on. Evaluated at compile time; `10^6` is far inside
`u32`.

## `pub struct IssuedResetCode`

The two fields are named for their destinations so a caller cannot store the plaintext or
mail the hash by accident: [`plaintext`](Self::plaintext) goes to the email sender and
nowhere else, [`hash`](Self::hash) is the only value persisted. Destructure it at the call
site — `let IssuedResetCode { plaintext, hash } = generate()?;` — and the two roles stay
separate by construction. This mirrors
[`IssuedRefreshToken`](crate::web::extensions::refresh_token::IssuedRefreshToken) exactly, because the
hazard is exactly the same one.

`Debug` is hand-written to redact **both** fields (security.md §2 \[HARD\] names OTP codes,
and the stored hash of a six-digit code is trivially reversible — §2 of the technical
spec — so it is no safer to print than the code itself).

## `impl fmt::Debug for IssuedResetCode`

Mirrors [`IssuedRefreshToken`](crate::web::extensions::refresh_token::IssuedRefreshToken)'s redacting
`Debug`: security.md §2's \[HARD\] never-log list is honoured mechanically, so a containing
type can derive `Debug` and still never surface either value.

## `pub fn generate() -> Result<IssuedResetCode, AppError>`

Samples one integer **uniformly over the inclusive range `0..=999_999`** and formats it to
[`RESET_CODE_LEN`] digits with [`format_code`], so every one of the 10⁶ codes is equally
likely and `000007` is as reachable as `429315`. The [`hash`](IssuedResetCode::hash) is
[`hash()`] of that plaintext, so the issue path and the verify path can never disagree
about how a code maps to its stored form.

### Why this is unbiased, and why `% 1_000_000` is not

The obvious "simplification" — draw four bytes and take the remainder modulo 10⁶ — is
**biased**, and this comment exists because that is exactly what a later reader will
reach for. `2^32` is not a multiple of `10^6`: it is `4294 × 10^6 + 967_296`, so the
967,296 codes below `967296` would each come up on 4295 of the 2³² words and the rest on
4294 — about 0.023% more likely. Small, real, and free to avoid.

What is used instead is [`Uniform`]'s integer sampler, which is Lemire's method **with**
its rejection zone: it draws a full 32-bit word, widening-multiplies by the range, and
**rejects** the draws whose low word falls in the `2^32 mod range` residue zone, drawing
again. Every one of the 10⁶ outcomes is therefore backed by exactly the same number of
words, which is what "uniform" means. Rejection is expected on about one draw in 4441 and
the loop is rand's, not ours (code-style §10: this is a well-tested sampler, and a
hand-rolled one would be our own primitive to keep right).

Deliberately **not** `rng.random_range(0..=999_999)`: that lowers to
`UniformSampler::sample_single_inclusive`, which rand documents as *biased* unless its
`unbiased` feature is enabled (Canon's method, one draw, no rejection loop). Constructing
the [`Uniform`] and sampling it takes the branch rand documents as unbiased, with no
feature flag to get wrong.

### Why the entropy arrives through a seeded [`StdRng`]

The bytes are the OS CSPRNG's, as security.md §3 \[HARD\] requires:
[`SeedableRng::try_from_os_rng`] fills a 256-bit ChaCha12 seed from `rand::rngs::OsRng`
and returns the read fault as an `Err` rather than swallowing it. The indirection exists
because rand's sampler takes an **infallible** `Rng`, while `OsRng` in rand 0.9 implements
only the fallible `TryRngCore` — and its two bridges to `RngCore` (`unwrap_err` /
`unwrap_mut`) **panic** when the OS RNG read fails, which CLAUDE rule 1 forbids anywhere
reachable from a handler. Seeding is the fallible-friendly path to the same entropy: no
timestamp, no counter, no UUID treated as unguessable.

> `let codes = Uniform::new_inclusive(0, RESET_CODE_MAX)`

`new_inclusive` fails only on an empty range, and `0 <= RESET_CODE_MAX` holds for every
`RESET_CODE_LEN >= 1`. Mapped rather than unwrapped anyway: CLAUDE rule 1 admits no
"this cannot happen" panic on a handler-reachable path.

## `pub fn hash(presented_code: &str) -> String`

The verify path calls this on the code a client submits and compares the result, in
constant time, against the `code_hash` of each live row for the account — the comparison
is the check, and it is a comparison rather than a lookup because the row is addressed by
its owner (technical-spec §2, §4). The output is exactly 64 lowercase hex chars, the
`code_hash VARCHAR(64)` contract.

**One implementation, two credentials.** This delegates to
[`refresh_token::hash`] rather than repeating
`Sha256::digest` and a hex encoder: SHA-256-to-lowercase-hex is a parameterless, general
function, and two copies of it are two things that can drift apart while both look right.
The wrapper exists so the reset path names *this* credential's helper instead of reaching
into the refresh module for something unrelated to refresh tokens. Extracting a shared
`digest` module is the tidier end state and is deliberately deferred: it would be a third
module for one three-line function, and the trigger for it is a **third** hashed
credential, not a second.

This is deterministic and total: it never fails and never logs its input.

## `fn format_code(value: u32) -> String`

This is the whole of the leading-zero contract, and it is a separate function so it can be
asserted on directly rather than waited for statistically. The bug it exists to prevent:
a generator that returns an integer and a caller that reaches for `to_string()` produces
`"7"` where the mailed code must be `"000007"` — a short code that
`dtos::auth::validate_reset_code` then rejects with 422. Every value below `100_000` renders
short, so that is roughly 10% of requests: often enough to be noticed, rarely enough to
survive a smoke test.

The width is [`RESET_CODE_LEN`] rather than a literal `{:06}` so the padding cannot drift
from the constant the boundary check enforces. `value <= RESET_CODE_MAX` by construction,
so the formatted string is never *wider* than the constant either — padding only ever adds
the digits a shorter number is missing.

## `fn internal_fault(stage: &str, detail: impl fmt::Display) -> AppError`

Mirrors `web/extensions/refresh_token.rs::internal_fault` (and `password.rs`, and `jwt.rs`): a
CSPRNG read fault is a server defect, not a rejected credential, so it is **not** mapped
to a client-facing auth code — a person asking for a reset must not be told "invalid" when
the server's entropy source broke. [`AppError::Database`]'s `Display` is opaque ("database
error"), so the detail below reaches the log through the source chain and never the
response body. Including the error text is safe: it describes the *kind* of failure, never
any code digits (security.md §2).

## `mod tests;`

### `const DECADE_TOLERANCE: f64 = 0.25;`

**Why a quarter and not something tighter.** Each of the ten buckets expects
`20_000 / 10 = 2000` draws with a standard deviation of `sqrt(20_000 × 0.1 × 0.9) ≈
42.4`, so this band is roughly 11.8σ wide. A run that trips it is a real defect, not the
tail of a fair sampler: the probability of a fair draw escaping ~11.8σ is far below one
in every run this suite will ever have. Tightening it to, say, 5% (2.4σ) would fail
about one run in sixty, and a test that cries wolf monthly gets deleted.

### `fn every_draw_is_inside_the_sampled_range_and_the_bottom_decade_is_reachable()`

> `let mut zero_padded_draws = 0usize;`

Upper bound: the formatted code parses back to a value the DTO's six-digit rule and
§12's 10⁶ arithmetic both assume. Lower bound: at least one draw must be genuinely
zero-padded, which is what proves the range starts at 0 rather than at 100_000 — a
sampler written as `100_000..=999_999` to "avoid" leading zeros would pass every
other test in this module while throwing away 10% of the keyspace. One draw in ten
qualifies, so twenty thousand of them missing is not a flake.

### `fn a_low_value_keeps_its_leading_zeros()`

> `assert_eq!(format_code(7), "000007", "a single digit is left-padded");`

Asserted directly rather than waited for: one draw in 100,000 is below 10, so a
statistical test for this would pass for months before failing. `7` must format as
"000007" — `to_string()` would give "7" and the boundary would answer 422.

### `fn the_same_code_hashes_stably()`

> `let first = hash("000007");`

The verify path hashes a submitted code and compares the result against the stored
value, so a hash that varied between calls would refuse every correct code.

### `fn the_stored_hash_is_reproducible_from_the_plaintext()`

> `let issued = generate().expect("a code generates");`

`generate` derives its hash from its own plaintext through `hash`, so the verify
path (which hashes the submitted code) recomputes the exact stored value.

### `fn the_plaintext_never_equals_its_stored_hash()`

> `let issued = generate().expect("a code generates");`

Storing the plaintext by accident would defeat the point of hashing at all: the two
are distinct values (six digits vs a 64-char digest), and only the hash is
persisted.

### `fn the_debug_impl_redacts_both_the_code_and_its_hash()`

> `let issued = IssuedResetCode {`

security.md §2 [HARD] names OTP codes; the stored hash of six digits is trivially
reversible (technical-spec §2), so neither may reach a log line.

### `fn no_decade_of_the_keyspace_is_missing_and_none_is_favoured()`

> `let mut decade_counts = [0usize; DECADES];`

§12's margin is 10⁶ codes against five attempts per code and three codes per
recipient per hour. That arithmetic is only true if the sampler actually reaches all
10⁶ — a range written `100_000..=999_999`, a `% 900_000`, or a digit loop that skips
a value silently shrinks the keyspace while every other test in this module still
passes. Bucketing by the leading digit is the coarsest split that catches each of
those: a missing bottom decade is an empty bucket, and a skewed sampler is a bucket
outside the band.

> at the end of the block, after `{low:.0}–{high:.0} band a uniform sampler holds to — counts {decade_counts:?}"`

What this test deliberately does **not** claim: it cannot see the `% 1_000_000`
bias the module doc rules out. That bias tilts the 967,296 lowest codes by 0.023%,
which needs on the order of 10⁸–10⁹ draws to separate from sampling noise — a
sample this suite will never take. Uniformity of the *sampler* is Lemire-with-
rejection's property, argued in `generate`'s doc and owned by `rand`; what is
checked here is that the code above it feeds that sampler the whole range.

### `fn every_digit_reaches_every_position()`

> `let mut seen = [[false; 10]; RESET_CODE_LEN];`

A per-position check, because a whole-value distribution can look fair while one
column is stuck: a generator assembled digit by digit (six draws instead of one) can
pin a position to a subset without moving the decade counts far enough to notice,
and a `{:6}` in place of `{:06}` pads with spaces so position 0 never holds a digit
for a low draw. Each of the 60 cells expects 2000 of 20,000 draws; an empty one is
a defect, never luck.

### `proptest!`

> `fn a_sampled_value_renders_to_six_digits_and_parses_back_to_itself(`

The `parse` half is the load-bearing one: a formatter that padded to the wrong
width, truncated, or grouped thousands would still produce a string, and only
reading it back as a number catches that the string still *means* the draw.
