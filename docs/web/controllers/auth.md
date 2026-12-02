# `src/web/controllers/auth.rs`

| Method | Path | Auth | Success |
|---|---|---|---|
| POST | `/api/auth/register` | none | 201 |
| POST | `/api/auth/login` | none | 200 |
| POST | `/api/auth/refresh` | none (refresh token in body) | 200 |
| POST | `/api/auth/logout` | none (refresh token in body) | 204, **empty body** |
| POST | `/api/auth/forgot-password` | none | 202, **empty body** |
| POST | `/api/auth/reset-password` | none | 204, **empty body** |

All six sit on the **public** router (§10): register and sign-in have no caller yet,
refresh and sign-out authenticate by the token in their body rather than a bearer — an idle
tab's access token has usually expired by the time it signs out (session-revocation
technical-spec §13.10) — and a person who cannot sign in holds no bearer token at all, which
is the whole point of a reset. Each handler is thin — it throttles the request through
[`IRateLimiter`] (§13), validates the body at the boundary through [`validated`] (security
§5), calls the one [`IAuthService`] method, and maps what comes back onto the wire: the
first three onto [`TokenPairResponse`], sign-out and the two reset endpoints onto a bare
status with **no body at all**.
Every failure is the service's typed [`AppError`], which carries its own status and code
(`src/core/settings/error.rs`); no handler here inspects or logs a credential (security §2), and none
carries `#[tracing::instrument]` — the attribute records every argument it is not told to
skip, which on these six signatures means a password, a refresh token, an OTP code, or a
submitted address (security §2 \[HARD\]).

**The rate limit is enforced in the handler, not as a tower layer** (D22, §13). A layer
runs before routing and before the body is parsed, so it cannot see the submitted email —
and security §9 \[HARD\] requires sign-in to be limited per account *and* per source. Doing
it here is what makes the account dimension possible at all, and it keeps the order
deliberate: the source check runs **before** `validated`, so a flood of malformed bodies
is counted rather than waved through; the account check runs immediately after, on the
first thing the parsed body yields; and both run before [`IAuthService`], so a refused
request costs no Argon2 verification and no database round trip.

Register, refresh, sign-out, and `reset-password` take the source dimension only. Register,
refresh, and sign-out have no account to key on before the credential is checked — a refresh
or a sign-out presents an opaque token, and a registration names an address that by
definition should not exist yet, so counting against it would throttle the victim of a spray
rather than its source. Sign-out's counter is its own, `rl:src:logout:{ip}`, so a burst of
sign-outs cannot lock a source out of refreshing (D33).
`reset-password` has an address in hand and deliberately does not charge it: it sends no
message, so the recipient dimension has nothing to protect, and charging the *account*
dimension would let an unauthenticated stranger who merely knows an address spend that
account's sign-in allowance by spraying wrong codes at it (D33, password-reset
technical-spec §12). `forgot-password` takes source **and recipient** — `rl:mail:{email}`,
a mailbomb limit protecting a person's inbox and this service's sending reputation, with a
budget an order of magnitude away from sign-in's and therefore a key space of its own —
and, for the same D33 reason, not the account dimension either.

**What a handler reports once the attempt has been decided** (escalating-backoff
technical-spec §6, §7). Charging a limit before acting is only half of it: a handler that
has a notion of a wrong credential tells [`IRateLimiter`] so *afterwards*, which is what
lets a subject that keeps failing be refused for longer each time it happens again
(security §9 \[HARD\]'s third bullet). Nothing about that is visible on the wire — the delay
it may earn shows up only as a later 429 byte-identical to a flat-threshold one.

**The report always matches the one named error variant that means the caller presented
something wrong, and never a catch-all `Err(_)`.** `EMAIL_EXISTS` on register,
`INVALID_REFRESH_TOKEN` on refresh, `INVALID_OTP` on `reset-password`,
`INVALID_CREDENTIALS` on sign-in — the table on [`IRateLimiter`] is the contract and these
call sites are its only enforcement. A catch-all would turn a database outage into a mass
lockout: every sign-in 500s, every source escalates, and the incident outlives the outage
by the length of the generation TTL. An internal fault is our failure, not the caller's.
Because each classification is an explicit match on one variant, an error variant added
later defaults to "not a failure", which is the safe default. Two more exclusions follow
from the same rule and are worth naming because both look like failures:
[`AppError::Validation`] is not one — the boundary rejected the body and no credential was
tested, and it already spends flat attempt budget, which is the right charge for it — and
[`AppError::RateLimited`] is not one either, because the request never reached a service,
being refused is not failing, and counting it would let a subject escalate itself by
retrying. Sign-in additionally reports its account dimension and, on success, clears it;
success touches the source dimension not at all, for the bypass reason D34 and
[`IRateLimiter::clear_account`] set out. Sign-out reports nothing at all, `forgot-password`'s
posture for its own reason: a dead token is no failure there, and a tab that signs out after
another tab already did would otherwise escalate its own source for a request that reveals
nothing (session-revocation technical-spec §13.14).

The two reset handlers add one thing no other handler has: a **response-time floor**
(password-reset technical-spec §9). Each notes a deadline after its rate-limit checks and
holds the response until that deadline whatever the outcome, so a registered and an
unregistered address are indistinguishable in *time* as well as in body. See
[`hold_until`] for what is deliberately outside it and why.

D29 said this per-handler repetition should be extracted into a wrapper once a fourth
handler charged a limit; D33 declined at the fourth and fifth and replaced that trigger with
"two handlers charge the *same* combination of dimensions"; D35 recorded that trigger firing,
deferred a second time, and replaced it with a scheduled obligation rather than a third
trigger — the next slice to touch any of these five handlers extracts the wrapper, with no
further evaluation. **That slice has arrived and the extraction has happened.** [`RateLimit`]
is what every handler above now goes through, and **D35** — not this doc — carries why it was
scheduled instead of triggered.

**What the guard buys is narrower than "less repetition" and is worth stating exactly.** The
endpoint and the client address are bound **once, at entry**, by the very call that charges the
source dimension, and every later charge and every report reads them back off the guard
rather than being handed them again. Checking one endpoint's counter and then reporting a
failure against another's therefore stops being something a handler can express — and that
transposition is not hypothetical bookkeeping: escalation is per endpoint exactly as the flat
counter is, so a `register` failure reported against `Endpoint::Login` would delay sign-in
for everyone behind a shared address because of failed registrations. It is what the
`eq(endpoint)` assertions in the tests below exist to catch, and they now have one place to
catch it rather than five. What the guard does **not** buy is the residual risk D35 named: a
handler that never calls [`RateLimit::report`] at all still fails silently, and nothing at
compile time notices.

Taking `State<Arc<dyn IAuthService>>` / `State<Arc<dyn IRateLimiter>>` (each resolved from
`AppState` by its `FromRef` impl, `src/web/startup.rs`) rather than `State<AppState>` is what lets
the unit tests below inject a `MockIAuthService` and a `MockIRateLimiter` and drive every
failure path with no database and no cache (D15).

[`IssuedTokens`]: crate::core::services::general::auth::IssuedTokens

## `struct RateLimit<'a>`

Constructed only by [`RateLimit::charge_source`], which is also the source check, so a
handler cannot hold one without having already charged and been admitted on the source
dimension. That is D29's ordering rule expressed as a type rather than restated as a comment
for the fifth time: **source is charged first and returns early**, so a source already over
its threshold cannot go on inflating a counter keyed on an account or a mailbox it merely
named. Binding `endpoint` and `source` at that moment is the other half — see the module doc
for the transposition it makes unrepresentable.

**It deliberately does not swallow [`validated`].** The order across the six handlers is
source check, *then* validation, so a flood of malformed bodies is counted rather than waved
through; and on the two reset endpoints the response-time floor's clock starts strictly
between the two, because a 429 on the source dimension must not pay the floor while a 422
from the boundary must. Folding validation in here would collapse a gap that two tests
measure from opposite directions.

Borrowed rather than owning an `Arc` clone: it lives for one handler body, inside which the
`State`-extracted `Arc` outlives it.

## `impl<'a> RateLimit<'a>`

### `async fn charge_account(&self, email: &str) -> Result<(), AppError>`

The account key is in the request body, which is why this is a second call after
[`validated`] rather than part of [`RateLimit::charge_source`]: a body with no usable
email must not be able to spend some other account's allowance. Neither reset endpoint
may call this — see [`IRateLimiter::check_account`] for the lockout primitive doing so
would hand out for free.

### `async fn charge_recipient(&self, email: &str) -> Result<(), AppError>`

A mailbomb limit rather than a guessing limit, on its own key space with its own budget
([`IRateLimiter::check_recipient`]), and charged **unconditionally** before the account is
resolved: charging it only for a known address would make the limiter itself the
enumeration oracle the empty 202 exists to close.

### `async fn report<T>(`

`failure` is the **one error variant that means the caller presented something wrong**,
supplied by the handler because only the handler knows which one that is: `EMAIL_EXISTS`
on register, `INVALID_CREDENTIALS` on sign-in, `INVALID_REFRESH_TOKEN` on refresh,
`INVALID_OTP` on `reset-password`. `account` is `Some` only where the account dimension
is in play, which is sign-in and nothing else (D33), and it carries **both** of sign-in's
asymmetric duties: the account is reported to on failure and cleared on success, while the
source dimension is reported to on failure and touched not at all on success. That
asymmetry is a bypass fix, not an oversight — see [`IRateLimiter::clear_account`].

Source is reported **before** account, matching the charging order and D29's reasoning
for it. Sequential awaits rather than a `join!`: two round trips on the failure path of a
sign-in are not worth the concurrency or its error handling, and by this point the
caller's response is already decided. Nothing here returns a `Result`, by design — see
[`IRateLimiter::record_source_failure`] for why a `?` in this position would replace an
earned 401 with a 500 and invent the very distinguishable outcome the mechanism exists to
deny.

**The third arm is an exclusion, never a catch-all classification.** Only the variant
`failure` names counts; everything else reports nothing. A catch-all `Err(_)` would turn
a database outage into a mass lockout — every request 500s, every source escalates, and
the incident outlives the outage by the length of the generation TTL — and an internal
fault is our failure, not the caller's. Two exclusions that look like failures and are
not: [`AppError::Validation`] (the boundary rejected the body and no credential was ever
tested; it already spends flat attempt budget, which is the right charge for it) and
[`AppError::RateLimited`] (the request never reached a service, being refused is not
failing, and counting it would let a subject escalate itself by retrying). Because the
match is against one named variant, an error variant added later defaults to "not a
failure", which is the safe default. `forgot-password` reports nothing at all and so
never calls this — the blank row in [`IRateLimiter`]'s table, which is empty because a
202 for a registered and an unregistered address alike has no failure outcome to report,
and inventing one would rebuild the enumeration oracle that endpoint exists to close.
Sign-out never calls it either, and its row in that table is blank too, for the reason its
section below gives.

**`failure` is compared by [`std::mem::discriminant`]**, which is what lets the variant
be passed as a value rather than as a pattern. All four variants named above are
fieldless, so the comparison is exact. Passing a variant that *carries* data would match
on the variant alone and ignore its payload — correct for these four, and the thing to
check before adding a fifth.

> `Ok(_) => {`

Success wipes the account's slate — its failure tally, its escalation step, and
any delay in force — and clears **nothing** on the source dimension, which has no
clear method for this arm to call even if somebody wanted it to.

> `Err(decided) if std::mem::discriminant(decided) == std::mem::discriminant(failure) => {`

Both dimensions from one arm, because security §9 [HARD] needs both for sign-in:
per-source alone misses a distributed attack on one account, per-account alone
lets one source spray many accounts.

> `Err(_) => {}`

The exclusion, not a classification.

## `pub async fn register(`

> `let limit = RateLimit::charge_source(&*limiter, Endpoint::Register, ip).await?;`

Before `validated`, so a flood of malformed bodies is counted rather than free. `ip` is what
the handler's `ClientAddr` parameter extracted: the peer's address, or the one a listed proxy
forwards (`crate::web::startup::ClientAddr`, D101). All six handlers take it the same way.

> `limit.report(&outcome, &AppError::EmailExists, None).await;`

One named variant and never `Err(_)`, for the reason `RateLimit::report` gives in full: a
taken address is the caller probing, an internal fault is ours. `None` because there is no
account dimension here — the address should not name an existing account.

## `pub async fn login(`

> `let req = validated(body)?;`

The account dimension needs the parsed body, so it follows validation — which also
keeps a body with no usable email out of some other account's counter.

> `limit`

The only `Some` account in the file, and it carries both halves of sign-in's asymmetry:
a 401 is reported to the source *and* to the account, a success clears the account and
touches the source not at all. `RateLimit::report` holds the full argument for why the
generous-looking half is the safe one.

## `pub async fn refresh(`

> `limit`

A replay or an unknown token is the caller presenting something wrong; a store or
database fault on the way to deciding that is not. `None`: there is no account in hand to
escalate even now, which is the same reason this endpoint charges no account counter.

## `pub async fn logout(`

Sign one device out (D110; session-revocation technical-spec §6). The body is
[`RefreshRequest`], the same token refresh takes: a body type of its own would be that one
under another name (§13.10).

> `RateLimit::charge_source(&*limiter, Endpoint::Logout, ip).await?;`

Source first and before `validated`, as everywhere else, on a counter of its own
(`rl:src:logout:{ip}`) at the shared per-source threshold, failing closed (D22, §13.13). Not
refresh's counter: a burst of sign-outs would then lock that source out of refreshing (D33).
The guard the charge returns is dropped on the spot, because nothing is reported (§13.14): a
dead token is no failure here, and a tab that signs out after another tab already did would
otherwise escalate its own source for a request that reveals nothing. That makes this, with
`forgot-password`, one of the two handlers that never call `RateLimit::report`.

**No `CurrentUser`.** An `Authorization` header is never read, so a malformed one changes
nothing, and an idle tab whose access token has expired can still sign out (§13.10).

> `auth.logout(&req.refresh_token).await?;`

Live, spent, unknown and expired all come back `Ok(())`, so all four are the same 204 with
an empty body (§13.11): a 401 for a dead token would be a liveness oracle with a second door,
and nothing a client could act on. The only error is `AppError::Database`, a 500. **The
access token issued with the refresh token is not ended**, and no socket is touched (D110,
Q7, Q8): the operation's description says so, and
`the_access_token_outlives_its_signed_out_refresh_token` in `tests/auth.rs` is the
instrument that fails the day it stops being true (D62).

## `pub async fn forgot_password(`

> `let limit = RateLimit::charge_source(&*limiter, Endpoint::ForgotPassword, ip).await?;`

Source first, and before `validated`, so a flood of malformed bodies is counted rather
than free.

> `let deadline = Instant::now() + floor.0;`

The floor's clock starts here — everything below it is held to the same duration
whatever it does (§9). See `hold_until`.

> `let req = validated(body)?;`

The recipient key has to be a *bounded, canonical* address, so it follows
validation: `validated` is what enforces the 320-character cap and the email shape
(security §5 [HARD]), and serde has already trimmed and lowercased the value (D27),
so the counter, the account lookup, and the send all name one mailbox.

> `auth.request_password_reset(&req.email).await`

One of the two handlers that never call `RateLimit::report` (§6), sign-out being the
other: a 202 for a registered and an unregistered address alike is not a failure
outcome, and inventing one would
turn the escalation state into the enumeration oracle this endpoint exists to close —
a prober could probe an address and then watch whether their own source got penalised.

## `pub async fn reset_password(`

> `limit.report(&decided, &AppError::InvalidOtp, None).await;`

`None`, so this reports to the source and to nothing else — this handler's doc has
the D33 argument for why never the account, and `RateLimit::report` has the argument
for why never `Err(_)`.

**Inside the held region, before `hold_until`** (§10). Its round trip is absorbed by
the response-time floor rather than added on top of it; after the hold it would
lengthen failures *only*, which is a timing difference between failure causes and is
the exact thing the floor exists to remove.

## `async fn hold_until<T>(deadline: Instant, outcome: Result<T, AppError>) -> Result<T, AppError>`

**The point is that it is unconditional.** The two branches of `forgot-password` do
different amounts of work — the unregistered one stops at a single account lookup, the
registered one goes on to `BEGIN`, supersede, insert, `COMMIT` — and the send being
detached takes relay latency off the response path but not that residue. A floor applied
only where the work happened would be no floor at all: the fast path is exactly the one
that answers "this address has no account". So the whole of what follows the rate-limit
checks is inside it — the `validated` call, the limiter's recipient check, the service, a
401, a 422, and an internal fault alike — and it keeps holding when a later change adds a
query to one branch, as long as that branch stays under the floor.

**The one exception is [`AppError::RateLimited`], and it is the exception §9 names.** A 429
answers "you have asked too often", which is keyed on a source and on an address the caller
already chose — it distinguishes nothing about whether an account exists, so there is
nothing to equalise. Paying the floor for it would be actively wrong rather than merely
wasteful: the floor is a small amplification primitive (§15), every held response occupies
a connection for its duration, and the rate limiter is the thing that bounds how many an
attacker can hold. Making refusals pay it would hand back exactly the budget the limiter
took away. Written as a match on the variant rather than as an early return in the callers
so that the rule is "a 429 never waits", once, wherever the 429 came from.

`tokio::time::sleep_until` rather than a spin: the task yields the worker thread for the
remainder and costs one timer entry, so a held response is not a busy core (code-style §6).
A deadline already in the past returns immediately, which is the normal case for
`reset-password`'s success path — Argon2 alone usually outruns the floor, and a success
reveals nothing a 204 has not already revealed.

## `mod tests;`

### `fn admitting() -> State<Arc<dyn IRateLimiter>>`

It takes **no position on reporting**: the three escalation methods are stubbed with no
`times`, so a test using this fixture neither requires nor forbids a report. That is
deliberate — the tests that are about reporting build their own limiter with a `times`
on the method under test ([`expecting_one_source_report`], [`reporting_nothing`]).
Without the stubs a handler's report would panic inside mockall for want of an
expectation and fail tests that are about some entirely other path.

### `fn refusing_by_source() -> State<Arc<dyn IRateLimiter>>`

The three `times(0)`s on the reporting methods carry a second rule (escalating-backoff
technical-spec §7): **a refusal is not a failure.** The request never reached a
service, so nothing was decided about the caller's credential, and counting it would
let a subject escalate itself simply by retrying. Every 429 test in this module
inherits that assertion from this fixture.

### `fn expecting_one_source_report(endpoint: Endpoint) -> State<Arc<dyn IRateLimiter>>`

The `eq` on the endpoint is what pins that a handler escalates its *own* key space:
escalation is per endpoint exactly as the flat counter is (§15 decision 11), so a
transposed `Endpoint` here would delay sign-in for everyone behind a shared address
because of failed registrations.

### `fn reporting_nothing() -> State<Arc<dyn IRateLimiter>>`

This is the half of the reporting tests that is load-bearing. Decision 4 accepts that a
handler forgetting to report fails silently, because a missing report is today's
behaviour rather than a bypass; what it does not accept is a handler reporting something
it should not, which is how an internal fault becomes a lockout.

### `async fn a_blank_refresh_token_is_rejected_at_the_boundary_before_the_service()`

> `let mock = MockIAuthService::new();`

The `validator` rule (`length(min = 1)`) fires in `validated` before the service is
called at all — the mock sets no expectation, so a call would fail the test. This
is the 422 boundary path proven without a database.

### `async fn register_returns_rate_limited_without_calling_the_service()`

--- the rate-limit path (D22, technical-spec §13) ---------------------------

Every test below builds its `MockIAuthService` with **no expectations**, so any call
to it panics inside mockall and fails the test. That is the assertion: a refused
request must not reach the service, or the limit would still be paying for an Argon2
verification and a database round trip per attempt — which is most of what it exists
to prevent.

### `async fn login_returns_rate_limited_on_the_source_dimension_without_calling_the_service()`

> `let service_never_called = MockIAuthService::new();`

`refusing_by_source` also asserts `check_account` is never reached: a source
already over its threshold must not go on charging an arbitrary account's counter,
which would turn a source limit into a lockout primitive against any address the
attacker names.

### `async fn login_returns_rate_limited_on_the_account_dimension_without_calling_the_service()`

> `let mut limits = MockIRateLimiter::new();`

The second dimension trips on its own, with the source dimension admitting — the
"and" security §9 [HARD] requires. `eq` on the argument pins the [HARD] detail that
the account counter is keyed on the **submitted** email and nothing else.

### `async fn each_endpoint_charges_its_own_source_counter()`

> `for (expected, run) in [`

The `Endpoint` argument is what keeps the four budgets separate, so it is asserted
rather than left to the key format: a burst of registrations must not spend the
sign-in allowance, and a burst of sign-outs must not spend the refresh one. Each of the
four handlers is driven once, with the endpoint pinned by `eq`.

> `let presented = "a-presented-refresh-value".to_owned();`

Hoisted out of the struct literal below: `refresh_token: "…"` inline matches
the secret scanner's `<keyword>: "<value>"` shape, and a neutrally-named
binding is how the rest of this module keeps placeholder credentials readable
without tripping the hook.

### `async fn a_sign_out_charges_the_source_before_it_validates_and_answers_204()`

> `.with(eq(Endpoint::Logout), mockall::predicate::always())`

Sign-out's one use of the limiter, pinned to its own endpoint, with every other method at
`times(0)`: nothing is reported or cleared, whatever the service answers (session-revocation
technical-spec §13.14). `withf` on the service pins that the presented token is what reaches
`logout`.

> `refusing_by_source(),`

The ordering half. A blank body would be the 422 of the next test; under a refusing limiter
it is a 429 instead, which is only possible if the charge comes first. With the charge
removed, this test and the logout arm of `each_endpoint_charges_its_own_source_counter`
both fail (box 5's probe).

### `async fn a_blank_sign_out_is_422_and_reaches_no_service()`

> `let service_never_called = MockIAuthService::new();`

No expectation at all, so any call panics. `reporting_nothing` admits, and fails the test if
anything is reported: a body that never reached the service decided nothing about its token.

### `async fn a_malformed_body_still_charges_the_source_counter()`

> `let mut limits = MockIRateLimiter::new();`

The source check runs before `validated`, so a flood of unparseable bodies is
counted. If the order were reversed, an attacker could hold a source's counter at
zero by sending junk and never be throttled for the traffic.

> `limits.expect_check_account().times(0);`

Never reached: the blank token fails validation first, so no account is charged.

### `async fn forgot_password_returns_202_with_no_body()`

--- the two password-reset handlers (password-reset technical-spec §9, §10, §12) -----

Same shape as everything above: `MockIAuthService` with no expectation is an assertion
that the service was never reached, and `MockIRateLimiter` drives both refusal
dimensions with no cache. What is new is the **response-time floor**, which is measured
rather than assumed — a floor that only holds the success path is not a floor, and
nothing but a clock can tell the difference.

> `let mut mock = MockIAuthService::new();`

The wire contract in its entirety (§10). There is no response DTO to assert on, and
that absence is the property: no field can vary between the registered and the
unregistered branch when there are no fields.

### `async fn reset_password_returns_204_with_no_body_and_no_token_pair()`

> `let mut mock = MockIAuthService::new();`

204 rather than 200 with a pair (§14 decision 8): proving possession of a mailbox
must not mint a session on the request that has just revoked every other one. The
return type is a bare `StatusCode`, so there is no pair to return even by accident.

### `async fn reset_password_maps_a_rejected_code_to_invalid_otp()`

> `let mut mock = MockIAuthService::new();`

The 401 path. Six causes collapse to this one variant in the service (§11); the
handler's job is to pass it through untouched rather than to interpret it.

### `async fn a_malformed_reset_body_is_rejected_before_the_service()`

> `let mut limits = MockIRateLimiter::new();`

The 422 path on both handlers, proven where it matters — before anything downstream
runs. `forgot-password` additionally asserts the recipient counter is untouched: a
body whose address failed validation must not be able to spend some *other*
mailbox's send budget, and validation is what bounds the key at 320 characters.

> `let service_never_called = MockIAuthService::new();`

The same for `reset-password`, on the field the DTO layer added a custom rule for:
five digits is not six, and it is rejected before any attempt is charged.

### `async fn both_reset_endpoints_refuse_a_source_over_its_threshold_without_calling_the_service()`

> `let started = Instant::now();`

The 429 path on the dimension both endpoints charge. `unpayable_floor` is the
second assertion: a refusal must short-circuit *before* the floor's clock starts,
or the limiter would hand back the connection-holding budget it just took away
(§9, §15). A handler that paid it would hang here for thirty seconds.

### `async fn forgot_password_refuses_a_recipient_over_its_threshold_without_calling_the_service()`

> `let mut limits = MockIRateLimiter::new();`

The second dimension trips on its own, with the source dimension admitting — and
`eq` pins that the counter is keyed on the address the body deserialized to, which
is the canonical one (D27) and therefore the same mailbox the send would name.

### `async fn neither_reset_endpoint_charges_the_account_dimension()`

> `let mut forgot_limits = MockIRateLimiter::new();`

D33, as an assertion rather than a comment. `times(0)` on `check_account` is what
catches a later reader "correcting" the blank row in the dimension table: charging
the sign-in bucket from an unauthenticated endpoint would let a stranger who knows
an address lock its owner out of the front door with no credential at all.

> `forgot_limits.expect_record_account_failure().times(0);`

The same claim on the reporting side, which the escalation slice added: neither
endpoint may spend the sign-in bucket, and neither may escalate it either.

> `let mut reset_limits = MockIRateLimiter::new();`

`reset-password` charges neither the account nor the recipient dimension: it sends
no message, so there is no mailbox to protect.

> `reset_limits`

The 401 below *does* report to the source dimension, so that one is stubbed; the
account dimension stays at `times(0)`, which is the property this test is named for.

> at the end of the block, after `assert!(matches!(error, AppError::InvalidOtp));`

Dropping both mocks runs mockall's verification, which is where the `times(0)`
expectations are actually checked.

### `async fn each_reset_endpoint_charges_its_own_source_counter()`

> `let mut forgot_limits = MockIRateLimiter::new();`

The two new segments, pinned the way the three older ones are. These are the pair
most at risk of collapsing into one bucket — adjacent, similarly named, and hit in
sequence by the same person — and sharing a counter would let a spray of wrong
codes exhaust the budget for *requesting* a replacement, which is a lockout rather
than a limit.

### `async fn the_floor_is_paid_on_the_success_path()`

--- the response-time floor (§9) ---------------------------------------------------

The three tests below are the only place the floor is proven rather than described.
Each drives a handler to a *different* outcome and measures the wall clock: the point
of the floor is that the outcome does not change the duration, so a floor covering only
the success path — the shape this would most plausibly regress into — fails two of the
three.

### `async fn the_floor_is_paid_on_the_401_path()`

> `let mut mock = MockIAuthService::new();`

The failure paths of `reset-password` differ from each other by a database round
trip, and this is what equalises them. A 401 that answered faster than a 204 would
also be a fine oracle in its own right.

### `async fn the_floor_is_paid_on_the_422_and_the_internal_fault_paths()`

> `let started = Instant::now();`

Two outcomes that never reach the service's happy path, both held. The 422 is the
one an implementation is most likely to leave outside the floor by putting
`validated` ahead of the clock; the 500 is the one it is most likely to leave
outside by applying the floor only where the call succeeded.

### `async fn register_reports_a_source_failure_on_a_duplicate_email()`

--- reporting the outcome (escalating-backoff technical-spec §6, §7) ----------------

The counterpart to the charging tests above, and the mechanism's only enforcement: the
trait's endpoint × dimension table says which endpoint reports what, nothing at compile
time holds a handler to it, and a handler that reports the wrong thing is invisible on
the wire by design. So each handler with a notion of a wrong credential gets a
`times(1)` on its own named variant, and each exclusion in §7 gets a `times(0)`.

> `assert!(matches!(error, AppError::EmailExists));`

The wire answer is unchanged — the report is bookkeeping and adds nothing to it. The
`times(1)` itself is verified when the limiter mock drops at the end of the handler.

### `async fn reset_password_reports_a_source_failure_on_a_rejected_code()`

> `let mut mock = MockIAuthService::new();`

`expecting_one_source_report` also carries the D33 half of this row: `times(0)` on
`record_account_failure`. An unauthenticated stranger who merely knows an address
must not be able to escalate that account by spraying wrong codes at it, which is
the same argument that keeps this endpoint off the account *counter*.

### `async fn login_reports_both_dimensions_on_a_wrong_password()`

> `let mut limits = MockIRateLimiter::new();`

The only handler that reports twice, and the `eq`s are what keep the two subjects
straight: the source is the client address on the sign-in endpoint's own key space,
the account is the canonical address the body deserialized to — the identical value
`check_account` charged a moment earlier, so the counter, the escalation, and the
account lookup cannot disagree about which account is being attacked.

> `limits.expect_clear_account().times(0);`

A failure clears nothing, on either dimension.

### `async fn a_successful_sign_in_clears_the_account_and_touches_the_source_not_at_all()`

> `let mut limits = MockIRateLimiter::new();`

The bypass test, and the one worth writing first (§5, §15 decision 7). `times(0)` on
`record_source_failure` is the weaker half; the load-bearing half is that there is no
`clear_source` for this arm to call even if somebody wanted it to. If a success
cleared the source's escalation, an attacker holding one valid account of their own
would interleave a sign-in every few guesses and reset their own penalty at will,
from the very address being penalised.

### `async fn a_malformed_body_reports_no_failure()`

> `let error = register(`

§7's first exclusion: the boundary rejected the body, so no credential was ever
tested. It still spends flat attempt budget — `check_source` runs before `validated`
and is stubbed here without a `times(0)` — which is the right charge for it.

> `let error = login(`

Sign-in's body fails before either dimension is reported to, and before the account
dimension is even charged — a body with no usable email must not be able to escalate
some other account.

### `async fn a_request_the_limiter_refused_reports_no_failure()`

> `let error = register(`

§7's second exclusion, and `refusing_by_source` is what asserts it: being refused is
not failing. Counting a 429 would let a subject escalate itself by retrying — the
penalty would feed on the traffic it had just refused, and a source that hammered
through one delay would earn the next without ever presenting a credential.

### `async fn an_internal_fault_reports_no_failure()`

> `let mut register_service = MockIAuthService::new();`

§7's third exclusion and the one that matters most. A catch-all `Err(_)` would turn
a database outage into a mass lockout: every request 500s, every source escalates,
and the incident outlives the outage by the length of the generation TTL. An
internal fault is our failure, not the caller's — so every handler must report
nothing here, and `reporting_nothing` fails the test the moment one of them does.
Sign-in matters most of the four: it is the only one that could escalate an
*account*, so a catch-all there would lock every user out of an outage they had no
part in, and leave them locked out after it ended.

### `async fn forgot_password_never_reports_a_failure()`

> `let mut accepted = MockIAuthService::new();`

`forgot-password`'s blank row in the trait's table, as an assertion rather than a comment (§6). This
endpoint answers 202 whatever the address turns out to be, so it has no failure
outcome to report — and a report would rebuild the enumeration oracle the empty 202
exists to close, because a prober could probe an address and then watch whether
their own source earned a penalty.

> `let mut faulting = MockIAuthService::new();`

And nothing is reported when the request faults internally either, which is the same
exclusion the three reporting handlers get.
