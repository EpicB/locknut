# `src/web/middlewares/current_user.rs`

This is where a bearer token becomes an identity. The work is split in two so the
expensive half runs once per request rather than once per extraction:

- [`require_authenticated`] is the tower middleware that runs the whole §9 flow a
  single time — read `Authorization: Bearer <token>`, [`jwt::verify`] it for the
  caller's id and session version, load that account through the repository (so D16
  drops a soft-deleted one), refuse the token unless its session version is the row's
  (D108), build the [`CurrentUser`] from the **row** rather than from the claims (D28),
  and stash it in the request extensions. Everything after the header read is
  [`authenticate_carried_token`], which is a separate function because the WebSocket
  upgrade runs the same check on a token that arrived by a different carrier — one
  check, two carriers (realtime technical-spec §4). It is mounted as
  a `route_layer` on the protected sub-router in [`crate::web::startup::build`], which is the
  deny-by-default seam: a route is authenticated by being attached there, so an
  unmarked route is protected rather than protected-if-remembered (§10, security §9).

- [`CurrentUser`]'s [`FromRequestParts`] impl is then a cheap clone out of those
  extensions. A handler that names `CurrentUser` gets the already-verified identity
  without a second token parse or a second database read.

Two failure shapes are deliberate and different:

- **A client token that does not authenticate is one opaque 401.** Absent, malformed,
  expired, wrong issuer, wrong audience, forged signature, no `sessionVersion`, an
  un-parseable subject, a role integer that maps to nothing, an account the repository
  will not return, or a session version that is not the account's (D108) — every one
  collapses to [`AppError::Unauthenticated`], byte-identical, so nothing on the wire
  lets a caller tell an expired token from a forged one, or a retired one from either
  (§9, security §4).
  The token and the `Authorization` header are never logged (security §2).

- **The extension being absent is a server fault, not a 401.** It means a route named
  `CurrentUser` without sitting behind [`require_authenticated`] — a wiring bug that
  must fail loud (a coarse 500), never masquerade as a merely-unauthenticated request
  that an operator would chase as a client problem. See [`missing_guard_fault`].

Authorization then sits on top of that identity, at **two** enforcement points, because
security §4 `\[HARD\]` says the check "belongs next to the data access, not only in a
route guard" (reference-data technical-spec §9):

- [`require_role`] is the route-level half: a tower middleware that runs behind
  [`require_authenticated`] and refuses a caller whose role is not the one the route
  demands ([`AppError::Forbidden`], before the handler, so a refusal opens no
  transaction and issues no query).

- [`AdminActor`] is the operation-level half: a newtype whose only constructor is the
  role check, so an administrator service method — which takes `&AdminActor` — cannot
  be *called* without evidence the check ran. That covers the callers a layer cannot
  see: a background job, a CLI subcommand, a route mounted on the wrong sub-router.

Neither is a substitute for a per-resource entitlement check. A role says what kind of
caller this is, never that this caller may have *that row* (§9, security §4).

## `pub struct CurrentUser`

Produced by [`require_authenticated`] and read back by the [`FromRequestParts`] impl.
Holds the two things a handler needs to know about who is calling: the account id the
token authenticated, and the role that account **currently** holds.

Those two fields have two different sources, deliberately. `user_id` is the token's
verified `sub`; `role` is read off the account row the guard loads, never off the
token's `role` claim (D28). A token is a snapshot taken at signing time, and a demotion
does not retire it: a token is retired early only when its account's session version
moves, which only a password reset does (D108). So a role taken from a claim would
outlive a demotion by up to the access TTL, while a role taken from the row is as
current as the request.

A valid token proves *identity*. It never proves *entitlement* to a particular row —
that stays a per-resource check the service layer makes against this value
(technical-spec §10, security §4).

`Clone` is what lets the extractor hand a copy to every handler that asks; there is no
secret in it (no token, no hash), so `Debug` is safe.

## `impl CurrentUser`

### `pub fn session(&self) -> SessionContext`

This is the chosen bridge from "who is authenticated" to "who authored this row":
a service takes the [`CurrentUser`] out of the request and calls `.session()` to
stamp `created_by` / `updated_by` with the authenticated user id (technical-spec
§8, §10). The identity is *not* also duplicated into the request extensions as a
second `SessionContext` — one value, one place, derived on demand — so there is no
way for the two to disagree.

The author is the decimal user id, matching the subject the token carried and the
string [`crate::web::extensions::jwt`] round-trips through `sub`.

## `pub(crate) fn bearer_token(headers: &HeaderMap) -> Result<&str, AppError>`

Every rejection is the same opaque 401: absent header, a non-`Bearer` scheme, a header
whose bytes are not visible ASCII, or a `Bearer` with an empty token. None of them is
distinguished to the caller, and the header value is never logged (security §2, §4).

`pub(crate)` for one caller outside this module: the WebSocket upgrade
([`crate::web::controllers::ws`]), which checks this carrier **first** and falls back to its own
only when the header is absent (realtime technical-spec §2). It reuses this function
rather than reading `Authorization` itself so the four rejection shapes above stay
written once; what it must not do — and does not — is the reverse, teaching *this*
function about the subprotocol header, which would let every HTTP route accept a
credential from it.

> `if token.is_empty() {`

A present header with an empty token ("Bearer ") is not a credential.

## `fn verify_token(`

Runs the checks that need nothing but the token and the configured key, so they are
unit-testable without an [`AppState`] or a connection (this is the seam the box's tests
exercise, through `authenticate_token`). In order: [`jwt::verify`] the token
(signature, expiry, issuer, audience — all four, [`AppError::Unauthenticated`] on any
miss, and on a claim set without `sessionVersion`, which does not decode), parse `sub`
back to the `i64` account id, and check the `role` claim through
[`UserRole::try_from_value`].

**It takes the token, not the request**, so it is silent on how the credential arrived.
[`bearer_token`] reads the `Authorization` header for the ordinary HTTP path and the
WebSocket upgrade picks its own carrier, but neither carrier gets its own copy of these
four checks — see [`authenticate_carried_token`], which is the same argument one level
up.

**It returns no role, and that is the point (D28).** Authorization runs on the
account row, so this function deliberately leaves no claim-derived [`UserRole`] in
scope anywhere — there is nothing here for a later edit to reach for, and the only
role that can reach a [`CurrentUser`] is the one [`require_authenticated`] reads off
the loaded row.

The `role` parse stays even though its value is discarded, because it is a
**validation** step and not a lookup: a token carrying a claim that does not fit the
model is unauthentic as a *whole*, not partially trustworthy, so it is refused rather
than half-honoured. Dropping the parse would quietly turn an unmapped-role token into
a *success* on whatever the row says — a weakening smuggled in under a hardening. The
`a_role_that_maps_to_no_user_role_is_unauthenticated` test below pins that.

A `sub` that is not an integer and a `role` that maps to no [`UserRole`] are both
rejected tokens, not panics: a token whose claims do not fit the model is exactly as
unauthentic as a forged one, and every one of them returns the same opaque 401 (§9).

**It returns the expiry beside the id, and that is not a hole in the paragraph above.**
D28's argument is that a claim which is a stale copy of row state must not be authorized
off; an `exp` is not a copy of anything and authorizes nothing. It is here because the
WebSocket upgrade closes a connection when the credential that opened it dies (realtime
technical-spec §10) and the `exp` is the only place that instant is written. It is a
[`TokenExpiry`] rather than a second `i64` so it cannot be swapped with the id it travels
beside. Callers with no deadline to set — [`require_authenticated`] — discard it at the
binding, which is one `_` and no branch.

**It returns the session version too, and that is a refusal, never a grant.** The
version is a copy of row state, which is what D28 says not to authorize off, and nothing
does: [`authenticate_carried_token`] compares it with the version on the row it loads and
refuses the token when the two differ (D108). A version that matches grants nothing the
row does not already say.

The returned id is *token-verified* but not yet *account-confirmed* — the caller still
has to load the row (that is [`authenticate_carried_token`]'s next step), so that a
soft-deleted account's still-valid token, and a token behind its account's session
version, are refused.

> `UserRole::try_from_value(&claims.role).map_err(|_| AppError::Unauthenticated)?;`

Validation only; the value is deliberately dropped. A claim that maps to no role
makes the whole token unauthentic, but the role that is actually *used* comes from
the account row (see the doc comment above, D28).

## `pub(crate) async fn authenticate_carried_token(`

**Why this is a function rather than [`require_authenticated`]'s middle: two carriers,
one check.** The guard takes its token from `Authorization: Bearer` ([`bearer_token`]);
the WebSocket upgrade takes its own from the `Sec-WebSocket-Protocol` offer, because a
browser cannot set headers on an upgrade (realtime technical-spec §2, §4). Those are two
ways of *carrying* one credential, not two credentials, so the verify-then-load sequence
they share lives here once. Written twice, the copies would agree on the day they were
written and the socket's would be the one that quietly missed a later hardening.

It deliberately does **not** look at the request. The carrier is the caller's business
and teaching this function (or [`bearer_token`]) about a second header would let *every*
HTTP route accept a credential from it — a widening of the credential surface to buy a
shared line (realtime technical-spec §2).

After the token-only checks ([`verify_token`], which yield the subject id, the session
version and the expiry, and no role), the account is loaded **through the repository**
under an anonymous session. That indirection is the whole point: the D16 default
soft-delete filter is applied by the repository, so a soft-deleted account's still-valid
token yields `None` and is refused — with no hand-written `is_deleted` predicate here
(CLAUDE rule 5, security §4). A missing row is likewise `None`. Both collapse to the same
opaque 401 as a bad token.

**The [`CurrentUser`]'s role is then taken from that row, not from the token (D28).**
The row is the authority and the claim is not: the claim is only a copy of `user_type`
as it stood at signing time, and a token lives 900 seconds with zero leeway. A token is
retired early only when its account's session version moves, which only a password
reset does (D108). A demotion does not move it, and takes effect on the next request
because the role is read off the row (D28). Authorizing off the claim would instead keep
granting a demoted account its old role for as long as its last token lived.

This costs nothing. The row was already loaded, one statement up, for the liveness
check that has to happen regardless, and [`UserRole`] is `Copy` — so taking the role is
a two-byte read out of an already-materialised model, not a clone and not a second
query.

The token is never logged and never stored — it is dropped when this returns, and what
travels on is an id, a role and an expiry instant (security §2). None of the three can
reconstruct the credential.

**Why the [`TokenExpiry`] rides along rather than living on [`CurrentUser`].** Every
authenticated request has an expiry and exactly one caller cares: the WebSocket upgrade,
which bounds a long-lived connection by its credential's remaining life (§10). Putting it
on [`CurrentUser`] would push it into every handler and every `CurrentUser` literal in the
test suite to serve one route — and would tempt a later reader into treating a
request-scoped identity as if it had a deadline, which for a request that lasts
milliseconds means nothing. A tuple keeps it visible to the one caller that uses it and
invisible everywhere else; [`require_authenticated`] drops it in the destructuring.

> `let account = state`

Existence + liveness, through the repository so D16 filters soft-deleted rows for
us. `get_single` returns `None` for a deleted or absent account; a real DB failure
is a 500, not a 401 (see the doc comment).

> `if session_version != account.session_version {`

The token's session version against the row's, after the read and before the
[`CurrentUser`] is built (D108; spec 2026-11-23-session-revocation §3). **Equality, not
"less than"**: a claim behind its row is a token issued before the version moved, and a
claim ahead of it can only come from a migration reverted and re-applied or from a
minting bug, which costs its holder one refresh. A mismatch is the same
[`AppError::Unauthenticated`] as an absent account, so on the wire a retired token is a
token for no account. It adds no statement: the row is the one just loaded for the
liveness check. The version is a counter, not a secret, so `!=` is right and a
constant-time comparison would protect nothing.

> `Ok((`

The row is the authority; the claim is not (D28). `account.user_type` is the role
this account holds *now*, while the token's `role` is a copy of it from signing
time — and with a 900s TTL, no `jti` and no denylist, a demotion authorized off that
copy would keep granting the old role for as long as the token lived. It is free:
the row is already loaded above for the liveness check that has to happen anyway,
and `UserRole` is `Copy`, so this is a two-byte read, not a clone or a second query.

## `pub async fn require_authenticated(`

Mounted as a `route_layer` on the protected router ([`crate::web::startup::build`]), so it runs
once ahead of every authenticated handler and the [`CurrentUser`] extractor is then a
cheap read of what this left behind.

It reads the credential and nothing else: the `Authorization` header is this route
surface's carrier ([`bearer_token`]), and the token it yields goes to
[`authenticate_carried_token`], which verifies it and confirms the account is live. The
WebSocket upgrade reaches that same function with a token it took from its own carrier,
so the check the two share is written once (realtime technical-spec §4).

> `let (identity, _expires_at) = authenticate_carried_token(&state, token).await?;`

The expiry is dropped here: an HTTP request has no deadline to bound by its
credential's, because it is over before one could matter. Only the upgrade route uses it
(realtime technical-spec §10).

> `request.extensions_mut().insert(identity);`

Hand the verified identity to the handlers downstream. The token itself is dropped
here — never stored, never logged (security §2).

## `fn missing_guard_fault() -> AppError`

A route that names `CurrentUser` but is not mounted behind [`require_authenticated`]
has no identity in its extensions. That is a router wiring bug, and it must fail loud:
returning [`AppError::Unauthenticated`] would let an unguarded route look like an
ordinary missing-token request, so a genuinely unprotected endpoint could sit behind a
plausible 401 indefinitely. Instead it is the opaque internal-fault shape
([`AppError::Database`] → 500, body says nothing), whose cause reaches the log and
never the wire (security §11), mirroring `jwt::internal_fault` / `password`'s.

## `fn authorize_role(extensions: &Extensions, required: UserRole) -> Result<(), AppError>`

Split out for the same reason [`verify_token`] is: it is the part that needs
nothing but the request, so all three outcomes are unit-testable without a router, a
`Next`, or an [`AppState`] — and the three are genuinely different answers, not shades
of one.

- **Role matches** → `Ok(())`, and the request goes on to the handler.
- **Role differs** → [`AppError::Forbidden`] (403). The caller authenticated; they are
  simply not entitled. Collapsing this into [`AppError::Unauthenticated`] would tell a
  client to re-authenticate against a problem no credential of theirs can fix.
- **No [`CurrentUser`] at all** → [`missing_guard_fault`], the coarse 500 — *not* a 401
  and *not* a 403. It means this layer was mounted without [`require_authenticated`] in
  front of it, so there is no identity to compare against and never was. The reasoning
  is verbatim the extractor's: a router wiring bug fails loud rather than passing for a
  client problem, because a 403 here would look exactly like a working guard refusing an
  ordinary caller, and the route would sit unauthenticated behind a plausible answer.

The comparison is **equality, not "at least"**. [`UserRole`] is a closed set of two with
no ordering (D7), and §9 builds no role hierarchy, so a route asking for one role admits
that role only. Reading an order into the enum here would be this module inventing a
permission model out of variant declaration order — when a hierarchy is genuinely
needed, it is written down, not inferred.

## `pub async fn require_role(`

Mounted as a `route_layer` **inside** [`guarded`](crate::web::startup::guarded), with the
required role supplied as the layer's state:

```ignore
routes.route_layer(from_fn_with_state(UserRole::Admin, require_role))
```

The role is a parameter rather than a constant so one function serves every role-gated
group — no trait, no builder, no `require_admin` / `require_user` pair to keep in step.
`startup::admin_guarded` composes it with [`require_authenticated`] so an administrator
group cannot be mounted with only one of the two.

**Order is load-bearing and its failure is silent from the call site.** This layer reads
what [`require_authenticated`] leaves behind, so authentication must run first. Get the
composition backwards and an unauthenticated request reaches this layer with empty
extensions and returns **500 instead of 401** — which is why "no credential on an
administrator route returns 401" is a stated acceptance criterion rather than an assumed
one (reference-data spec.md, §9).

Running as a layer rather than inside the handler is what makes a refusal cheap and
clean: no service is constructed, no transaction opens, no statement runs, so a
forbidden request leaves nothing behind.

This guards the *route*. It does not — and cannot — decide whether this caller may touch
a particular row; that check belongs beside the data access (security §4 `\[HARD\]`), and
[`AdminActor`] is the seam that makes it unforgettable for administrator operations.

## `pub struct AdminActor(CurrentUser);`

Every administrator service method takes `&AdminActor`, and [`elevate`](Self::elevate)
is the **only** way to obtain one: the field is private, and there is deliberately no
public constructor, no `new`, no `Default`, and no `From<CurrentUser>`. The consequence
is the entire point of the type — **an administrator operation cannot be invoked without
the role check having run**, because the value that lets you call it cannot exist
otherwise. Adding any of those escape hatches later silently deletes that property, so
this paragraph is the reason not to.

That is why the type is not redundant with [`require_role`]. The layer protects the
route; the actor protects the *operation*, including from callers that are not routes at
all — a background job, a CLI subcommand, a second route accidentally mounted on the
public list. Security §4 `\[HARD\]` requires the check next to the data access and not
only in a route guard, and this is that check, made structural instead of repeated: one
`elevate` at the boundary rather than the same `if role != Admin` written twelve times,
the twelfth of which is the one that gets forgotten.

The role it checks comes from the account row, because that is where [`CurrentUser`]'s
comes from (D28) — never from the token's claim, so a demotion takes effect on the next
request rather than at the end of the access token's life.

It proves *role*, not *entitlement to a row*. A per-resource ownership check stays a
separate service-layer decision (§9, security §4); reference data is owned by nobody, so
this slice needs only the role half.

`Debug` is safe for the same reason it is on [`CurrentUser`]: an id and a role, no
secret. It is deliberately **not** `Clone` — nothing needs a second one, and every
derive on this type is surface that has to be re-argued against the invariant above.

## `impl AdminActor`

### `pub fn elevate(user: &CurrentUser) -> Result<Self, AppError>`

The one constructor, and the check is the whole body. A handler calls this once,
after the extractor hands it a [`CurrentUser`], and passes the result to the
service.

### `pub fn session(&self) -> SessionContext`

Delegates to [`CurrentUser::session`], so `created_by` / `updated_by` carry the real
administrator's id rather than an anonymous or service-shaped author — one derivation
of "who authored this row", in one place, for authenticated and administrator writes
alike (technical-spec §8, §10).

## `mod tests;`

### `fn authenticate_token(`

The same two steps [`require_authenticated`] takes before the account is loaded —
[`bearer_token`], then [`verify_token`] (which it reaches through
[`authenticate_carried_token`]) — under one name, because the *composition* is what the
token-only tests below assert on: an absent header, a non-`Bearer` scheme, a forged
signature, an expired token and an unmodellable claim are all one opaque 401, and that
is a property of the pair rather than of either half.

It lives in the test module because the extraction of [`authenticate_carried_token`] left it
with no production caller: the guard now reads the header with [`bearer_token`] and
hands the token straight to the function the WebSocket upgrade also calls, so a second
header-shaped entry point in the shipped binary would be an invitation to drift. Both
halves it composes are production code; only the gluing is the test's.

It yields the subject id alone, dropping the session version and the [`TokenExpiry`]
[`verify_token`] returns beside it: no test that goes through it asserts on either — they
assert that an expired token is refused, which happens a layer lower, inside
[`jwt::verify`], and the version is compared against a row this seam never loads — and
narrowing here is what keeps every one of those tests passing unmodified. The one test
that reads the version, the positive control below, calls [`verify_token`] directly.

### `const SECRET: &[u8] = b"an-hs256-signing-key-32-bytes-ok";`

32 bytes: the HS256 floor `validate_auth` enforces on the real key, so the tests
sign exactly as production does.

### `fn a_valid_token_yields_the_verified_subject()`

> `let token = jwt::sign(`

Signed as `Admin`, and that `Admin` lands in the claim and goes no further: this
seam returns the subject id alone, because the guard takes the role from the
account row (D28). The role is here for the parse the token must survive, not
for a value anything downstream reads.

### `fn a_non_ascii_header_value_is_unauthenticated()`

> `headers.insert(`

Bytes that are not visible ASCII: `to_str` refuses them before any parse.

### `fn a_token_signed_with_another_key_is_unauthenticated()`

> `let token = jwt::sign(`

A signature the configured key will not verify — the tamper case without
hand-mutating bytes.

### `fn a_subject_that_is_not_an_integer_is_unauthenticated()`

> `let token = encode_raw("not-a-number", UserRole::User.to_value(), Some(0));`

A validly-signed token whose `sub` is not a decimal id. `verify` passes; the
`i64` parse is where it fails — still one opaque 401.

### `fn a_role_that_maps_to_no_user_role_is_unauthenticated()`

> `let token = encode_raw(&USER_ID.to_string(), 99, Some(0));`

A validly-signed token whose `role` is not a known discriminant. The claim
authorizes nothing — the guard reads the role off the account row (D28) — but it
is still checked, because a token carrying a claim that does not fit the model is
unauthentic as a *whole*, not partially trustworthy. Failing closed here is what
stops such a token from silently succeeding on whatever the row happens to say.

### `fn a_token_without_a_session_version_is_unauthenticated()`

Criterion 4 of spec 2026-11-23-session-revocation: the claim is required (§13.2).

> `let token = encode_raw(&USER_ID.to_string(), UserRole::User.to_value(), None);`

Every claim valid except that `sessionVersion` is left out of the payload, not set to
0. [`jwt::verify`] fails to decode it into [`jwt::Claims`], which has no default for the
field, and the failure is the same opaque 401 as every other bad token.

### `fn a_raw_token_with_every_claim_valid_is_accepted()`

The positive control for the raw-token tests above (spec 2026-11-23-session-revocation
§11, §17). Each of them forges or omits one claim and expects a 401. Were `encode_raw` to
build a token that fails for some other reason — a missing `sessionVersion` above all,
now that the claim is required — the subject and role tests would pass on that failure,
whatever they meant to show. This one fails instead.

> `let (user_id, session_version, _expires_at) = verify_token(&token, SECRET, ISSUER, AUDIENCE)`

Through [`verify_token`] itself rather than `authenticate_token`, so the version it
returns can be read. The `sub` is `USER_ID`'s decimal and the role a real one: the
spec's `encode_raw("42", 0)` was written against the two-argument helper, where a role
of 0 is no [`UserRole`], so its reading here is a valid role and a version of 0.

### `async fn extracting_without_the_guard_is_an_internal_fault_not_a_silent_401()`

> `let request = axum::http::Request::builder()`

No `CurrentUser` in the extensions: the route was not placed behind the guard.

> `match result {`

A 500-class server fault — never `Unauthenticated`, which would let an unguarded
route pass for a merely token-less one.

### `fn a_caller_holding_another_role_is_forbidden_and_not_unauthenticated()`

> `match result {`

403, never 401. The caller authenticated perfectly well; they are not entitled.
Collapsing the two would tell a client to go and fetch a credential it already
has, against a refusal no credential of theirs can lift (security §4).

### `fn authorizing_without_the_guard_is_an_internal_fault_not_a_401_or_a_403()`

> `let result = authorize_role(&Extensions::new(), UserRole::Admin);`

No `CurrentUser` in the extensions: the role layer was mounted without
`require_authenticated` in front of it. Mirrors
`extracting_without_the_guard_is_an_internal_fault_not_a_silent_401`, and for the
same reason — a 403 here would be indistinguishable from the guard working, and
an unauthenticated route would sit behind a plausible answer indefinitely.

### `fn role_layered(required: UserRole) -> Router`

The seam tests above pin the decision; these pin the *composition* — that
`from_fn_with_state(role, require_role)` type-checks against the middleware's
signature, and that each outcome renders to the status a client actually sees. Until
the first administrator route exists, nothing else in the crate proves either.

### `async fn the_role_layer_answers_500_when_the_authentication_layer_is_missing()`

> `let status = status_through(role_layered(UserRole::Admin), None).await;`

The composition-order bug, seen from the wire: no identity in the extensions
because nothing put one there. It is a server fault and reads as one.

### `fn elevating_an_ordinary_caller_is_forbidden_and_not_unauthenticated()`

> `match result {`

Reaching `elevate` at all means the caller authenticated, so 401 is never the
right answer here — only "you may not" (security §4).
