# `src/web/extensions/refresh_token.rs`

A refresh token is a **bearer credential**: whoever holds the plaintext can redeem it,
so it is not a JWT and carries no claims. It is drawn from the OS CSPRNG, handed to the
client once in the issuing response, and stored **only as its SHA-256 hex** — the
lookup is by that hash, and the plaintext never touches the database (technical-spec §8,
security.md §3). A stolen `refresh_tokens` table therefore holds hashes, not usable
tokens.

Like the [`password`](crate::core::extensions::password) and [`jwt`](super::jwt) modules, this one
names nothing above it (technical-spec §7): it takes and returns plain strings, so the
service layer composes it without this code reaching back up into the request or an
entity. The generated hash is exactly what the `refresh_tokens.token_hash VARCHAR(64)`
column stores — 64 lowercase hex chars (`src/core/entities/refresh_token.rs`).

Both functions are plain **synchronous** functions, not `spawn_blocking` tasks. Reading
32 bytes from `OsRng` and running one SHA-256 over 32 bytes is microseconds of work, not
the CPU-bound hashing CLAUDE rule 11 sends to a blocking pool — that rule is for Argon2,
and wrapping this would be cost with no benefit, the same call [`jwt::sign`](super::jwt)
made for a single HMAC.

Nothing here logs the plaintext or the hash (security.md §2): the functions emit no
`tracing` events, and the plaintext-carrying [`IssuedRefreshToken`] has a redacting
`Debug` so a containing type can derive `Debug` without ever printing the live
credential. The only diagnostic that ever leaves — an `OsRng` read fault, which should
never happen — is `getrandom`'s own description of the failure *kind*, which carries no
token bytes.

## `pub struct IssuedRefreshToken`

The two fields are named for their destinations so a caller cannot store the plaintext
or return the hash by accident (the box's explicit concern): [`plaintext`](Self::plaintext)
goes in the issuing response and nowhere else, [`hash`](Self::hash) is the only value
persisted. Destructure it at the call site — `let IssuedRefreshToken { plaintext, hash }
= generate()?;` — and the two roles stay separate by construction.

`Debug` is hand-written to redact **both** fields (security.md §2 forbids logging a
refresh token *and* its stored hash), so a service that derives `Debug` over a struct
holding one of these leaks neither.

## `impl fmt::Debug for IssuedRefreshToken`

Mirrors [`DummyHash`](crate::core::extensions::password::DummyHash)'s redacting `Debug`: security.md §2's "never log
a refresh token or its hash" is honoured mechanically, so a containing type can derive
`Debug` and still never surface either value.

## `pub fn generate() -> Result<IssuedRefreshToken, AppError>`

Draws [`TOKEN_ENTROPY_BYTES`] (256 bits) from `rand::rngs::OsRng` — the OS CSPRNG named
by technical-spec §8, never a timestamp, counter, or a UUID treated as unguessable
(security.md §3) — and encodes them as **lowercase hex** for the plaintext. Hex is
chosen over base64url because it is URL-safe with no dependency: the token travels in a
JSON body and is echoed back in the refresh request, and encoding 32 bytes as 64 hex
chars preserves all 256 bits while pulling no `base64` crate in for one encode. The
[`hash`](IssuedRefreshToken::hash) is [`hash()`] of that plaintext, so the two can never
disagree about how a token maps to its stored form.

> `OsRng`

`OsRng` in rand 0.9 implements only the fallible `TryRngCore`, because an OS RNG read
can fail; there is no infallible `fill_bytes` to reach for, so the failure is mapped
the coarse-internal way (technical-spec §8; box constraint).

## `pub fn hash(presented_token: &str) -> String`

The refresh path calls this on the token a client presents and looks the row up by the
result: the lookup itself is the check, because a client that holds the matching
plaintext is the only one that can produce this hash (technical-spec §8). The output is
exactly 64 lowercase hex chars — the `token_hash VARCHAR(64)` contract
(`src/core/entities/refresh_token.rs`). SHA-256 is a fixed-output digest with no
parameters, so this is a pure function of its input and needs no configuration.

This is deterministic and total: it never fails and never logs its input.

> `let digest = Sha256::digest(presented_token.as_bytes());`

`Sha256::digest` returns a `GenericArray<u8, 32>`; `&digest` deref-coerces to `&[u8]`
for `to_lower_hex` without the deprecated `as_slice`.

## `fn to_lower_hex(bytes: &[u8]) -> String`

Dependency-free on purpose: both the plaintext encoding and the stored hash must be
lowercase hex, and pulling a `hex` crate in for two short encodes would be a dependency
edge for nothing. Each byte becomes exactly two chars, so a slice of `n` bytes yields
`2n` chars — the `token_hash` column's 64-char width is the 32-byte SHA-256 output
through this function. Both nibble expressions are in `0..16`, provably valid indices
into the 16-entry table, so there is no panicking path (CLAUDE rule 1).

## `fn internal_fault(stage: &str, detail: impl fmt::Display) -> AppError`

Mirrors `core/extensions/password.rs::internal_fault` and `web/extensions/jwt.rs::internal_fault`: a CSPRNG
read fault is a server defect, not a rejected credential, so it is **not** mapped to a
client-facing auth code. [`AppError::Database`]'s `Display` is opaque ("database
error"), so the detail below reaches the log through the source chain and never the
response body (technical-spec §8, security.md §11). Including the `OsError` text is safe:
it describes the *kind* of `getrandom` failure, never any token bytes (security.md §2).

## `mod tests;`

### `fn the_same_plaintext_hashes_stably()`

> `let a = hash("a-fixed-refresh-token");`

Hashing is deterministic: the refresh path relies on it, since it hashes a
presented token and looks the row up by the result (technical-spec §8).

### `fn the_plaintext_never_equals_its_stored_hash()`

> `let issued = generate().expect("a token generates");`

Storing the plaintext by accident would defeat the point; the two are distinct
values (a random draw vs its digest), and the hash is what is persisted.

### `fn the_struct_hash_matches_hashing_the_plaintext()`

> `let issued = generate().expect("a token generates");`

`generate` derives its hash from its own plaintext through `hash`, so the refresh
path (which hashes the presented plaintext) recomputes the exact stored value.

### `fn the_hash_is_exactly_sixty_four_lowercase_hex_chars()`

> `let issued = generate().expect("a token generates");`

Guards the `token_hash VARCHAR(64)` contract: a wider or non-hex value would be
truncated or rejected by the column (src/core/entities/refresh_token.rs).

### `fn the_plaintext_carries_the_full_entropy_as_lowercase_hex()`

> `let issued = generate().expect("a token generates");`

32 bytes of entropy encode to exactly 64 hex chars; a shorter plaintext would be
a narrowed keyspace (technical-spec §8's 256-bit target).

### `fn a_known_vector_hashes_to_its_published_sha256()`

> `assert_eq!(`

Pin the algorithm to SHA-256 against a published test vector, so a future swap to
a different digest (which would silently invalidate every stored hash) fails here.
SHA-256("abc") is a standard NIST vector.

### `fn the_debug_impl_redacts_both_the_plaintext_and_the_hash()`

> `let issued = IssuedRefreshToken {`

security.md §2: never log a refresh token or its hash. The redacting Debug is what
lets a containing service derive Debug without leaking either value.
