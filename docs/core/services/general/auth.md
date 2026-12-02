# `src/core/services/general/auth.rs`

## `pub struct IssuedTokens`

There is no entity for a token pair — the access token is signed on the fly
(`src/web/extensions/jwt.rs`) and the refresh token's only persisted form is its hash
(`src/web/extensions/refresh_token.rs`) — so the service returns this domain value and the
`TokenPairResponse` DTO (next box) maps `From` it. Keeping the service's return type out
of `dtos/` is the same inward dependency the entities keep: the service knows nothing of
the wire shape.

`Debug` is **hand-written to redact both token fields**, mirroring the redacting `Debug`
on [`IssuedRefreshToken`](crate::web::extensions::refresh_token) and
[`DummyHash`](crate::core::extensions::password). Both fields are **live credentials** — a signed
access JWT and a refresh-token plaintext — and security.md §2 forbids either reaching a
log line, so a containing type (a service, an error's context) can derive `Debug` and
still print neither. `expires_in` is not a secret, so it is shown.

## `impl fmt::Debug for IssuedTokens`

security.md §2's "never log an access or refresh token" is honoured mechanically, so a
containing type can derive `Debug` and never surface either credential — the same
convention [`IssuedRefreshToken`](crate::web::extensions::refresh_token)'s `Debug` sets.

## `pub trait IAuthService: Send + Sync`

The first three return a fresh [`IssuedTokens`] pair on success — register included
(spec.md: registering with an unused email is 201 **and a token pair**, exactly like
sign-in). The two reset methods return **nothing**: a successful reset deliberately does
not sign the person in, because an emailed six-digit code with 19.93 bits behind it must
not be a session-issuing credential on the same request that has just revoked every other
session (password-reset technical-spec §14 decision 8). Sign-out returns nothing either,
whatever the state of the token it was handed (D110).

All six belong on the **public** router with no `CurrentUser` (§9, §11): register and
sign-in have no caller yet, refresh authenticates by the refresh token in its body rather
than a bearer, sign-out takes that same token because an idle tab's access token has
usually expired (session-revocation technical-spec §13.10), and a person who cannot sign
in has no bearer token at all — which is the whole point of a reset. So each builds the
[`SessionContext`] it stamps writes with *itself*, after it knows the user — `anonymous()`
for the self-registration insert and for the reset-code row (`created_by = ""`, §9),
`for_actor(user_id)` for the token rows and the password write once the account is known —
and so takes no session argument. Sign-out never learns the user: its one statement is the
consume, run under `anonymous()`, and it stamps nothing.

**Why the two reset methods join this trait rather than forming an
`IPasswordResetService`** (password-reset technical-spec §14 decision 6): a fourth trait
would be a second service over the same `user` repository and the same session, with one
implementation, adding an `AppState` field and a `FromRef` impl to express a boundary that
is not there — password reset *is* authentication. The accepted cost is that register,
sign-in, refresh, and sign-out now share a service holding an email sender they never call.

The impl (`src/services/general/auth.rs`) holds the `RepositoryFactory`, the token, code, and
hashing helpers (`src/core/extensions/`, `src/web/extensions/`), the [`IEmailSender`], and the relevant `AuthSettings`; none
of that is on the contract, so a handler test mocks this trait and never touches a
database, a relay, or a cache (D15).

### `async fn register(`

Builds `SessionContext::anonymous()` for the account insert itself — a registration
is unauthenticated and has no prior actor, so `created_by` is stamped `""` (§9). The
three arguments are already boundary-validated by the DTO layer before this runs
(code-style §12 \[HARD\]): the service may assume them well-formed, never that they are
authorised.

### `async fn login(&self, email: &str, password: &str) -> Result<IssuedTokens, AppError>;`

An unknown email and a wrong password both return [`AppError::InvalidCredentials`],
byte-identical and in indistinguishable time: the impl runs a dummy-hash verification
on the unknown-email path so the two cannot be told apart by a stopwatch (§7, decision
4). A soft-deleted account falls out of the repository's default read (D16) and so
also fails here as `InvalidCredentials`, with no hand-written `is_deleted` condition
(spec.md, CLAUDE rule 5).

### `async fn refresh(&self, refresh_token: &str) -> Result<IssuedTokens, AppError>;`

Rotation is **one transaction** (D17, §8): the presented token's hash is looked up
(present, unexpired, `consumed_at IS NULL`), its `consumed_at` is set, and the
replacement is inserted — all inside one unit of work, so a concurrent replay is
detectable rather than redeemable twice. The impl learns the `user_id` from the
looked-up row and stamps the new rows `for_actor(user_id)` (§9). Unknown, expired, and
already-consumed collapse to one opaque answer.

The owning account is loaded in the same transaction, and a token whose session version
is not the account's — one issued before the account's latest password reset — gets
that same opaque answer (D109). The refusal rolls the transaction back, so the
presented row stays unconsumed and never rotates. The replacement pair is issued at the
account's version.

### `async fn logout(&self, refresh_token: &str) -> Result<(), AppError>;`

Sign-out is **one device**, and it ends **one credential**: the refresh token presented,
which can never rotate afterwards (D110; session-revocation technical-spec §6). It ends
nothing else, and each of these is the contract rather than an unfinished part of it:

- **The access token issued with it is not ended.** It is accepted until it expires, up to
  `auth.access_ttl_secs`. Nothing ties an access token to its refresh token, and ending one
  early would take D108's increment, which signs every device out, or a denylist
  (session-revocation technical-spec §18 Q7, at its default).
- **No socket is touched.** One opened with that access token closes at the token's expiry
  with `4002`. The account's sockets are every device's (§13.15 and Q8 there, at its
  default).
- **No other device is signed out.** The session version does not move and
  `revoke_all_for_user` is not called. Signing every device out has no route (Q4 there).

**One answer for every state of the token.** Live, spent, unknown and expired all return
`Ok(())` (§13.11 there). A 401 for a dead token would be a liveness oracle with a second
door, and there is nothing a client could do with the difference. The answer does not
depend on the token; its timing does, a little, and that is accepted: a live token writes
a row and a dead one does not, in the same statement, and a refresh already tells a holder
whether a token is live. A replayed token is not told apart either (D111), and a dead one
is reported to no rate limiter (§13.14 there).

**Its only error is [`AppError::Database`]**, for a persistence fault. As with
`request_password_reset`, the short list is the design: a token that is not live is not an
error here.

### `async fn request_password_reset(&self, email: &str) -> Result<(), AppError>;`

#### This method cannot fail for anything the caller did, and that is the contract

An unknown address, a soft-deleted account, and an address no relay will accept all
return `Ok(())`. That is not laxity and it is not an unfinished error path: the *only*
failure this method can report is a **persistence fault**, because every other outcome
is one the caller must not be able to tell apart (password-reset technical-spec §9,
and `spec.md`'s criterion that a registered and an unregistered address are
indistinguishable in body and in time).

A later reader's first instinct on meeting a method that cannot fail is to make it
fail. Resist it, and know what each tempting variant would cost: a `NotFound` for an
unregistered address *is* the enumeration oracle the empty 202 exists to close; a 5xx
when the relay refuses tells an attacker precisely which addresses cause this process
to contact a mail relay, which is the same oracle read off the error path (D31,
technical-spec §14 decision 10). Both are one line to add and neither would fail a
test that was not written for it — which is why the reasoning is here rather than in
a commit message.

**What the impl does on the registered branch**: draw a code, **supersede every live
code for the account and insert the new one in one transaction** (D17 — asking twice
replaces a code rather than accumulating one), then **spawn** the send and return
without awaiting it. The send is detached because relay latency on the response path
is itself the timing half of the same oracle (§9, D31); its failure is logged against
a `user_id` and reaches nobody. The response-time floor that equalises the residue —
two database round trips on the registered branch against one on the unregistered — is
the **handler's**, not this method's.

`email` arrives already canonicalised by the DTO layer (D27), as `login`'s does.

### `async fn reset_password(`

**One unit of work** (D17, password-reset technical-spec §13): the code is consumed,
the new hash is written, the account's session version moves on, and every live refresh
token for the account is revoked, in one transaction. There is no window in which the
password has changed and an intruder's sessions have not — which is the whole point,
since reset is the recovery path for a *compromised* account, and a reset that left a
refresh token live would hand the account straight back. Access tokens already minted
are retired by the same commit, with no denylist: each carries the session version it
was issued at, and the guard refuses one that is not the account's (D108). A socket
already open is checked no further, and the `session.revoked` push that follows the
commit closes it.

**A failed presentation revokes nothing**, or a wrong code would be a session-killing
weapon pointable at any known address. It does still spend attempt budget, and that
spend is durable: the charge is committed even though the call returns an error, or a
wrong guess would cost the guesser nothing (technical-spec §14 decision 4, §15).

Both arguments after `email` are boundary-validated before this runs (code-style §12):
`code` is exactly six ASCII digits and `new_password` clears the same length rule
registration applies, so a reset cannot be a way around the registration rule. `email`
is canonical (D27).

## `mod tests;`

### `async fn the_auth_service_is_mockable_and_returns_a_token_pair()`

> `let mut auth = MockIAuthService::new();`

`automock` produces a working `MockIAuthService` end to end (D15): set an
expectation on `login`, call it, read the canned pair back. This is the
substitutability a handler test relies on — no database in reach.

> `let access = "access.jwt.value".to_owned();`

Values hoisted to bindings so the fixture does not read as a literal
`token: "…"` credential assignment — that shape is what the pre-commit
secret scanner flags, and these are placeholders, not secrets.

### `fn the_issued_tokens_debug_redacts_both_credentials()`

> `let access = "header.payload.signature".to_owned();`

security.md §2: neither the access JWT nor the refresh plaintext may reach a log
line. The redacting `Debug` is what lets a containing service derive `Debug` and
still leak neither — `expires_in`, not a secret, stays visible.
Hoisted for the same reason as above: the fixture must not itself read as a
`token: "…"` literal the secret scanner would flag.
