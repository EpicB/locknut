# `src/web/extensions/jwt.rs`

The access token is a JWT signed with the HS256 symmetric key from configuration
(technical-spec §8). Everything the token carries — the signing key, the issuer, the
audience, the lifetime — arrives as a raw value rather than a config type, so this
module names nothing above it (technical-spec §7), exactly like the
[`password`](crate::core::extensions::password) module: the service layer composes it without this code
reaching back up into the request.

Issue and verify go through **one function each** ([`sign`], [`verify`]), so the key
type and algorithm are a single contained change if HS256 must become RS256 later
(technical-spec §8, decision 3). Both are plain synchronous functions: HS256 over a
small token is one HMAC-SHA256, microseconds of work, not the CPU-bound hashing that
CLAUDE rule 11 sends to `spawn_blocking` — that rule is for Argon2, and wrapping a
single HMAC in a blocking task would be cost with no benefit.

**Verification enforces all four checks** — signature, expiry, `iss`, and `aud`
(**\[HARD\]** security.md §4): a decode that skips any of them is a parse, not an
authentication. A token a client presents that fails any check collapses to one
opaque [`AppError::Unauthenticated`] (401), never a reason the client could use to
tell an expired token from a forged one (technical-spec §9).

Nothing here logs the secret, the token, or the claim set (security.md §2): the
functions take and return plain values and emit no `tracing` events. A client-token
rejection carries no detail at all (the opaque code is the whole point); only an
internal *signing* fault — which should never happen — records the library's own
description of the failure *kind* through the error's source chain, and that carries
neither the secret nor the token.

## `const ALGORITHM: Algorithm = Algorithm::HS256;`

Named once so [`sign`] and [`verify`] cannot drift apart, and so the HS256 → RS256
move of decision 3 is a single edit here rather than two.

## `pub struct Claims`

Produced by [`sign`] and returned by [`verify`] once every check has passed. It is not
an HTTP DTO, but it is a wire format all the same, so it carries the struct-level
`#[serde(rename_all = "camelCase")]` code-style §12 asks of one (spec
2026-11-23-session-revocation §13.3). The JWT's registered names (`sub`, `iat`, `exp`,
`iss`, `aud`) and the private `role` are one word each, so it renames none of them and
they keep their standard spellings. It is what makes
[`session_version`](Self::session_version) `sessionVersion`, and the next field added is
camel case without anyone having to remember. A field-level `rename` would have to be
remembered every time, and an abbreviation such as `sv` saves bytes on a name nobody can
read. `the_session_version_round_trips_under_its_wire_name` pins the seven names.

Only [`sub`](Self::sub), [`role`](Self::role) and
[`session_version`](Self::session_version) are public, and they are read for different
purposes: the `CurrentUser` extractor takes `sub` to identify the caller and load the
account, re-types `role` only to confirm the token is well-formed — it authorizes off the
loaded row, never off this claim (technical-spec §9, D28) — and compares
`session_version` with the loaded row's (D108). The remaining claims are consumed
entirely inside [`verify`]'s validation and are not part of the extractor's contract, so
they stay private. `exp` is private too but not sealed:
[`expires_at`](Self::expires_at) hands it out as a [`TokenExpiry`], because the WebSocket
upgrade bounds a connection's life by the credential's and needs the number to do it.

Deriving `Debug` is safe: a claim set holds a user id, a role, a session version,
timestamps, and the issuer/audience — none of them a secret, and never the signed token
string or the key (security.md §2). The module logs none of this regardless.

### `pub role: i16,`

It is **not authoritative for authorization, and must never be made so** (D28). A
token lives 900 seconds with zero leeway, so this number is only ever as fresh as the
moment it was minted: a guard reading it would keep honouring a demoted account's old
role until the token expired on its own. A token is retired early only when its
account's session version moves, which only a password reset does (D108). A demotion
does not move it, and takes effect on the next request because the role is read off the
row (D28): the `CurrentUser` guard reads `user_type` off the account row it loads
instead — a row it has to load anyway to check the account is live.

It is kept for two reasons. It is a **diagnostic**: during an incident it answers
"what role was this token minted for?", which the current row cannot say once the
account has changed. And it is still **re-typed through [`UserRole`]** at the
extractor's boundary, so a token whose claims do not fit the model is refused
wholesale rather than half-trusted.

### `pub session_version: i32,`

The account's session version when the token was signed: a counter on `users` that starts
at 0 (D108). The guard compares it with the version on the account row it already loads,
for **equality**, and refuses a token whose version is not the account's with the same
[`AppError::Unauthenticated`] as a token for no account. Not "less than": a claim ahead of
its row can only come from a migration reverted and re-applied, or from a minting bug, and
refusing it costs one refresh (spec 2026-11-23-session-revocation §3). The comparison adds
no statement, because the guard reads the row anyway (D28).

**Required, with no serde default** (spec 2026-11-23-session-revocation §13.2). A token
without the claim fails to decode, and [`verify`] maps every decode failure to the one
opaque 401, so it is refused like any other bad token and no code path names the
missing-claim case. A default of 0 would accept every token from before the claim for as
long as one exists, hide a minting bug, and could never be removed without the deploy it
avoided (code-style §10). So the deploy that introduces the claim refuses every access
token issued before it, once, and each client refreshes; whether to accept a claim-less
token for one release instead is that spec's Q1, the human's to answer.

What moves the version is a password reset, and nothing else (D108). A demotion and a soft
delete take effect without it, because the guard reads both off the row. [`sign`] stamps
whatever number it is given; every caller takes it from the account read that authorised
the issue (D109).

It is not a secret: a counter inside a signed token, which tells its holder how many times
the account's password has been reset. The guard compares it with `!=`, and a constant-time
comparison would protect nothing.

## `impl Claims`

### `pub fn expires_at(&self) -> TokenExpiry`

[`verify`] has already enforced it by the time a caller can read this — a token past
its `exp` never becomes a [`Claims`] — so this is not a check anyone repeats. It is
read to bound something else by the credential's remaining life: the WebSocket upgrade
closes a connection when the token that opened it expires, rather than letting one
live forever on a credential that died fifteen minutes in (realtime-websocket-push
technical-spec §10).

**This does not weaken the argument that keeps [`role`](Self::role) unauthoritative
(D28).** That argument is about a claim being a stale *copy* of state the row owns, so
authorizing off it grants an account something the row no longer says. An `exp` is not
state anything owns a fresher copy of, and nothing is granted by reading it: it can
only ever end a connection sooner. A shorter deadline than the truth costs a reconnect;
a longer one is impossible, because [`verify`] refused the token.

The field itself stays private, so this is the only way to it and the only place a doc
has to say the above.

## `pub struct TokenExpiry(i64);`

A newtype rather than a bare `i64` because of the company it keeps. `verify_token` returns
it beside the subject id and the session version, and `authenticate_carried_token` passes
it on beside the identity to the WebSocket upgrade, so as bare `i64`s the id and the
expiry would be silently interchangeable at every one of those signatures and
destructurings — two same-typed numbers meaning entirely different
things, with nothing to catch a swap and a socket that would simply live for the wrong
length of time. This type makes the swap a compile error everywhere except the one line that
unwraps it.

`Copy` because it is one `i64` and threading a reference through would be noise. `Debug`
is safe for the reason [`Claims`]' is: an expiry timestamp says when a token dies, never
what it is, and no part of the token can be reconstructed from it (security.md §2).

## `impl TokenExpiry`

### `pub fn as_unix_seconds(self) -> i64`

Deliberately the only way out of the newtype, and deliberately not an
`impl From<TokenExpiry> for i64`: a named call is greppable, so the places where the
distinction is dropped can be counted, and today there is exactly one — the
`SocketLimits::new` argument in `src/web/controllers/ws.rs`.

## `pub fn sign(`

Builds the claim set of technical-spec §8 (`sub`, `role`, `iat`, `exp`, `iss`, `aud`),
plus `sessionVersion` (D108), and signs it with HS256 under `secret`. The version is
taken third, as the caller read it: registration passes the inserted account's, sign-in
the verified account's, and rotation its own account read's (D109). `sign` reads no row
and cannot check it. `ttl` is a [`chrono::Duration`] rather than a
bare number so the lifetime reads as a span (code-style §10); the caller derives it
from `access_ttl_secs`. A negative `ttl` is meaningful — it yields an already-expired
token, which is how the tests exercise the expiry path without sleeping.

`secret` is taken as bytes because that is what the signer consumes; the caller passes
the configured `jwt_secret`'s bytes and this function never copies or logs them.

## `pub fn verify(`

Enforces, in one [`Validation`] the library applies atomically (**\[HARD\]**
security.md §4, technical-spec §8):

- the **HS256 signature** under `secret` — a token signed with a different key, or
  with a byte flipped, is rejected;
- the **algorithm** — only HS256 is accepted, so the `alg: none` and
  algorithm-confusion downgrades are refused before any signature check;
- the **expiry** (`exp`) with **zero leeway** — a token past its `exp` is refused
  with no grace window, so the short access-token TTL is a hard deadline (the signer
  and verifier are one fleet sharing one clock and one key, so the usual clock-skew
  leeway buys nothing and only extends a leaked token's life);
- the **issuer** (`iss`) against `expected_issuer`;
- the **audience** (`aud`) against `expected_audience`;
- and the **presence** of `exp`, `iss`, and `aud` — a token that simply omits one is
  refused rather than treated as unconstrained.

The presence of `sessionVersion` is enforced by deserialization, not by this list:
[`Claims`] has no default for it, so a token without it fails to decode and collapses to
the same 401 (spec 2026-11-23-session-revocation §3). That it is the account's version is
not this function's to know; the guard checks it against the row.

`secret` is taken as bytes, as in [`sign`]; the caller passes the configured
`jwt_secret`'s bytes.

> `validation.leeway = 0;`

A hard deadline: no grace past `exp` (see the doc comment above).

> `validation.validate_exp = true;`

The default is already `true` for both; set them so the guarantee is stated at the
call site and cannot be silently lost if a default ever changes upstream.

> `validation.set_required_spec_claims(&["exp", "iss", "aud"]);`

Require the three security-relevant claims to be *present*, not merely consistent
when present: a token missing `iss` or `aud` must fail closed. `exp` is required by
default; `iss` and `aud` are added here.

> `.map_err(|_| AppError::Unauthenticated)`

Every decode failure collapses to one opaque 401; the reason is deliberately
not distinguished to the client (technical-spec §9, security.md §4).

## `fn internal_fault(stage: &str, detail: impl fmt::Display) -> AppError`

Mirrors `core/extensions/password.rs::internal_fault`: a signing fault is a server defect, not a
rejected credential, so it is **not** mapped to [`AppError::Unauthenticated`] and never
becomes a client-facing auth code. [`AppError::Database`]'s `Display` is opaque
("database error"), so the detail below reaches the log through the source chain and
never the response body (technical-spec §11, security.md §11).

Including the jsonwebtoken error text is safe: its `ErrorKind` describes the *kind* of
failure (an unusable key, an unsupported algorithm), never the secret or the token
bytes — so this logs the shape of the fault, not a credential (security.md §2).

## `mod tests;`

### `const SECRET: &[u8] = b"an-hs256-signing-key-32-bytes-ok";`

Any byte length is accepted by `from_secret`, but 32 bytes matches the HS256 floor
`validate_auth` enforces on the real key, so the tests sign as production does.

### `fn a_signed_token_verifies_and_round_trips_its_claims()`

> `assert_eq!(claims.sub, USER_ID.to_string());`

`sub` is the user id as its decimal string; `role` is the enum discriminant.

> `assert_eq!(claims.iss, ISSUER);`

The verified issuer/audience are exactly what was signed.

> `assert!(claims.exp > claims.iat);`

`exp` sits after `iat` for a positive ttl.

### `fn the_session_version_round_trips_under_its_wire_name()`

Criterion 3 of spec 2026-11-23-session-revocation. A nonzero version, so a version dropped
on the way and read back as a default could not pass.

> `jsonwebtoken::dangerous::insecure_decode::<BTreeMap<String, serde_json::Value>>(&token)`

The payload read without verification, to see the names as they are on the wire rather
than as [`Claims`] maps them. A `BTreeMap` sorts its keys, so the comparison does not
depend on the order the encoder wrote them in.

> `["aud", "exp", "iat", "iss", "role", "sessionVersion", "sub"],`

Exactly seven: the struct-level `rename_all` renamed none of the six one-word names, and
the version is `sessionVersion`.

### `fn a_token_signed_with_a_different_secret_is_rejected()`

> `let token = sign(`

Verifying against a different key is a signature mismatch — the tamper case
without hand-mutating the token.

### `fn a_token_with_a_tampered_byte_is_rejected()`

> `let token = sign(`

Flip a byte in the signature segment (after the last '.') so the payload still
parses but the signature no longer matches.

> `let replacement = if original_first == 'A' { 'B' } else { 'A' };`

A base64url character guaranteed to differ from the original.

### `fn a_token_with_a_past_exp_is_rejected()`

> `let token = sign(`

A negative ttl puts `exp` in the past at signing time, so the expiry check fires
with no sleep. Leeway is zero, so an hour-stale token cannot slip through.

### `fn a_structurally_malformed_token_is_rejected_without_panicking()`

> `let result = verify("not.a.jwt", SECRET, ISSUER, AUDIENCE);`

Not a JWT at all: proves the malformed path also collapses to the opaque 401
rather than an error variant that leaks a reason (or a panic).
