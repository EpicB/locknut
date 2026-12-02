# `src/core/services/general/rate_limit.rs`

## `pub enum Endpoint`

A closed enum rather than a `&str` for the same reason every other boundary value is one
(security §5): the limiter builds a Redis key from it, and an enum makes the set of keys
the process can ever produce finite and reviewable. `Copy` because it is a discriminant —
passing it costs nothing and nothing is gained by moving it.

There is no `Endpoint` for the profile routes: those are behind the bearer guard and are
not credential-guessing surfaces, so security §9's list — sign-in, register, reset, OTP —
does not reach them. The two password-reset endpoints this enum's earlier comment
predicted have now joined it, and the exhaustive [`Endpoint::as_key_segment`] match makes
adding a variant without a key a compile error.

**There is no `Endpoint` for the five public reads either, and that is not an omission
waiting to be filled in** (public-read technical-spec §5). They are limited —
[`IRateLimiter::admits_public_read`] — but they share **one** bucket across all five
routes and have no escalation, so their key carries no endpoint segment at all
(`rl:pub:{ip}`, not `rl:pub:{endpoint}:{ip}`). A variant here would have to discriminate
something, and there is nothing: one key space, one threshold, one window, no penalty key,
nothing reported. Adding one would be a discriminant that every call site had to choose
and that no key ever spelled.

## `impl Endpoint`

### `pub fn as_key_segment(self) -> &'static str`

Part of the on-the-wire key shape rather than a display detail: renaming one of these
resets every live counter for that endpoint (the old keys are simply orphaned until
their TTL runs out), so they are written out here rather than derived from the variant
name by a macro that a rename would silently follow.

> `Self::ForgotPassword => "forgot-password",`

Hyphenated to match the URL path segment, as the four above do. They are the
only two segments here that are not a single word, and the hyphen is part of
the stored key: changing it to an underscore later would orphan every live
counter, which is exactly the trap this whole function exists to make visible.

## `pub trait IRateLimiter: Send + Sync`

**Four independent key spaces, and which caller charges which** (password-reset
technical-spec §12, public-read technical-spec §5). This table is the contract; the call
sites in `controllers/auth.rs` and the read mounting in `startup.rs` are its only enforcement, so it
is written here where the methods are rather than left to be reassembled from seven places:

| Caller | Source `rl:src:{endpoint}:{ip}` | Account `rl:acct:{email}` | Recipient `rl:mail:{email}` | Public read `rl:pub:{ip}` | Reports a source failure | Reports an account failure | Clears the account |
|---|---|---|---|---|---|---|---|
| `register` | yes | no | no | no | on `EMAIL_EXISTS` | never | never |
| `login` | yes | **yes** | no | no | on `INVALID_CREDENTIALS` | on `INVALID_CREDENTIALS` | **on success** |
| `refresh` | yes | no | no | no | on `INVALID_REFRESH_TOKEN` | never | never |
| `logout` | yes | no | no | no | never | never | never |
| `forgot-password` | yes | **no** | **yes** | no | **never** | never | never |
| `reset-password` | yes | **no** | no | no | on `INVALID_OTP` | **never** | never |
| the five public reads | **no** | no | no | **yes** | never | never | never |

The first four columns are what a caller **charges** before it acts; the last three are
what it **reports** once the attempt has been decided (escalating-backoff technical-spec
§6). They are one table on purpose, so the place a reader looks to answer "what does this
caller charge" also answers "what does it report".

**The fourth column's six `no`s, and the last row's three, are the point of the row rather
than padding** (D33, public-read technical-spec §5): the reads and the credential endpoints
share no counter in either direction, so a visitor who has spent the read budget can still
sign in and a source that has exhausted `rl:src:login:` can still fetch the strings of the
screen telling it so. The last row is also the only one whose subject is a *set of routes*
rather than one endpoint: all five reads charge one flat bucket, which is why they are one
row and why there is no [`Endpoint`] variant for them. The set grows with the surface rather
than with this trait — the two documentation reads joined it at their mounting without a
signature changing here, which is what a key with no endpoint segment buys.

The last column has no source counterpart, and that is deliberate rather than an omission:
a success clears the account dimension and touches the source dimension not at all — see
[`IRateLimiter::clear_account`] for the bypass that asymmetry closes.

**`forgot-password` reports nothing, and that empty cell is the one most likely to be
helpfully filled in.** It is empty because the endpoint answers 202 for a registered and an
unregistered address alike, deliberately, so it has no failure outcome to report at all.
Worse, if it invented one — treating "no such address" as a failure — the escalation state
would *become* the enumeration oracle the endpoint exists to close: a prober could probe an
address and then watch whether their own source earned a penalty, reading the answer off
the limiter instead of off the response. The recipient cap is that endpoint's whole abuse
bound and stays exactly as it is.

**`logout` reports nothing either, for the same reason in another shape**
(session-revocation technical-spec §13.13, §13.14). It answers 204 whether the token was
live, spent, unknown or expired, so it has no failure outcome; counting a dead token would
make the limiter the liveness oracle that single answer closes. Its flat counter is its
own (`rl:src:logout:`) rather than a share of refresh's, so a burst of sign-outs cannot
spend the allowance a signed-in device needs to rotate (D33).

**`reset-password` reports to the source and never to the account**, which is D33 applied
without change: an unauthenticated stranger must not be able to spend — or now to escalate
— a known account's allowance from an endpoint that never proved anything about that
account. The per-code attempt budget bounds guessing at one account far more tightly than
any counter; the source escalation is aimed at a sprayer working across many accounts.

Source is charged **first** in every handler (D29): a source already over its threshold
returns early and so cannot go on inflating a counter keyed on somebody else's address.

Source and account both exist because security §9 requires **both** for sign-in:
per-source alone misses a distributed attack on one account, and per-account alone lets
one source spray many accounts.

**Why neither password-reset endpoint charges `rl:acct:`** (D33, password-reset
technical-spec §12). This is the least obvious row in the table and the one most likely to
be "corrected" by a later reader who reads the blank as an oversight. It is not. Both reset
endpoints are **unauthenticated and take an email in the body**, so if either charged the
sign-in bucket, a stranger who merely knows an address could spray it — with wrong codes,
or with nothing but repeated requests — and exhaust that account's **sign-in** allowance,
locking its owner out of the front door with no credential at all. That is a denial of
service handed out for free. Sign-in's own per-account limit carries a weaker version of
the same trade knowingly, because the alternative there is unmeasured credential stuffing;
adding a second, cheaper endpoint that drains the same bucket widens the hole for no gain.

The account dimension is not lost, it is expressed better: the per-code attempt budget
(`Repository::charge_attempt_and_consume_match`) is a stricter per-account control than any
counter — five wrong guesses kill the code outright, charged across *every* code
outstanding for that account, and it is IP-independent, so a botnet buys no extra guesses.

They are separate methods rather than one call taking every key so that an endpoint needing
only one dimension — register, refresh and sign-out, where there is no account to key on
before the credential is checked — cannot accidentally be handed a half-meaningful account
key. D29's "limited endpoint" wrapper was reconsidered at exactly this point and **not**
extracted (D33): six handlers show three *different* dimension combinations, so a wrapper would have
to be parameterised over which to charge and in what order — the same information the
two-line call site already states, one indirection further from the handler it governs.

The three **credential check** methods return `Ok(())` to *admit* the request and
[`AppError::RateLimited`] to refuse it; each call is itself the attempt being counted, so
calling twice for one request charges the subject twice. Handlers call before the
[`IAuthService`] method, so a refused request costs no Argon2 verification and no database
round trip. The **reporting** methods return nothing at all, which is a decision rather than
an omission — see [`IRateLimiter::record_source_failure`]. The **public-read** check returns
a bare `bool` and never a `Result`, which is the same kind of decision and is the whole of
its posture — see [`IRateLimiter::admits_public_read`].

The impl is Redis-backed (D22) because a per-instance in-memory counter multiplies every
threshold by the replica count, which does not satisfy the per-account dimension under the
horizontal scaling the product targets. It **fails closed** on every **credential**
dimension — source, account and recipient: when the counter store cannot answer, the answer
is [`AppError::RateLimited`], not admission, because these are the credential endpoints and
a limiter outage must not be a window in which brute force is unmeasured. The six-digit
reset code's security margin (password-reset technical-spec §12) is computed *assuming* the
recipient limit holds, so a fail-open path on [`IRateLimiter::check_recipient`] would not
degrade that arithmetic, it would void it.

**The public-read dimension fails open, and only it** (public-read technical-spec §2, D37).
The three above share one private funnel in the impl precisely so that none of them can be
given a fail-open path by accident; the fourth is a sibling of that funnel rather than a
flag on it, and its own test asserts the two postures side by side over one dead cache.
[`IRateLimiter::admits_public_read`] carries the argument and the reason D36 is not
reopened by it.

### `async fn check_source(&self, endpoint: Endpoint, ip: IpAddr) -> Result<(), AppError>;`

The source is the client address the caller hands in, and `ClientAddr` decides it
(`web/startup.rs`, edge-hardening technical-spec §4, D101): the connection's peer, or the
last `X-Forwarded-For` address when that peer is listed in `server.trusted_proxies`, and
for IPv6 its /64. From any other peer the header is attacker-controlled and is not read,
because a spoofable source key is not a limit at all. Keyed per endpoint so a burst of
registrations does not spend the sign-in budget.

### `async fn check_account(&self, email: &str) -> Result<(), AppError>;`

Keyed on the **canonical** email the DTO produced from what was submitted — trimmed and
lowercased at deserialization, the same value the account lookup uses, so two casings of
one address are one bucket here as they are one row there. Not on a resolved user id:
the point is to throttle guessing at an account before anything is known about whether
it exists, and resolving the id first would both cost the lookup this is meant to
prevent and answer a different question for an unknown address (security §9 \[HARD\],
technical-spec §13).
One counter spans every endpoint — and sign-in is its **only** caller, deliberately and
permanently, not merely for now (D33). An account is one subject however it is attacked,
which is exactly why an unauthenticated endpoint must not be allowed to spend this
budget on the account's behalf; see the trait doc above before adding a second caller.

The email is PII: an impl may key on it but must never log it (security §2).

### `async fn check_recipient(&self, email: &str) -> Result<(), AppError>;`

**A mailbomb limit, not a guessing limit** (security §9's "OTP and email sends are
throttled per recipient", D33). What it bounds is how many messages one address can be
made to receive, so it protects a person's inbox and this service's sending reputation
from being used as a weapon — a different thing from [`IRateLimiter::check_account`],
with a budget an order of magnitude apart (three messages an hour against five sign-in
attempts a quarter-hour). Sharing one bucket would either permit five emails per
quarter-hour, which is mailbombing, or throttle sign-in to three an hour, which is not
usable — which is why this is its own key space (`rl:mail:{email}`) with its own
`auth.rate_per_recipient_*` thresholds rather than a share of either neighbour's.

**Charged on the resolved recipient, before anything is known about the account**
(password-reset technical-spec §9, §12). `forgot-password` charges it after the source
check and before the account lookup — *never* conditionally on the account existing.
Charging it only for a known address would make the limiter itself an enumeration
oracle: a registered address would start being refused after three requests while an
unregistered one was accepted forever, and the difference in status code would answer
the exact question `spec.md` requires the endpoint not to answer.

Keyed on the **canonical** email the DTO produced (D27) — trimmed and lowercased at
deserialization, the same value the account lookup and the send both use — so two
casings of one address are one mailbox here as they are one row there. Nothing is
re-folded in the impl, for the reason [`IRateLimiter::check_account`] gives.

The email is PII: an impl may key on it but must never log it (security §2).

### `async fn admits_public_read(&self, ip: IpAddr) -> bool;`

`true` admits, `false` refuses, and the name carries the polarity so the call site reads
as a sentence — `if !limiter.admits_public_read(ip).await { … }` — rather than asking a
reader to remember which way round a bare boolean went. One call is one read counted, as
on the three checks above.

#### It fails **open**, and the return type is the reason (D37)

This method is deliberately **not** `Result`, and that is not a convenience: D37 makes a
cache posture a property of the signature rather than a claim in a comment. A fail-open
shape leaves no `Err` in scope at the call site, so a counter-store fault physically
cannot be `?`-ed into an [`AppError`]; a caller that wanted the other posture would have
to construct one by hand and would be visibly doing something the type is refusing.
D37's letter names `Option<T>` and `()` as the fail-open shapes; `bool` joins them for
exactly the reason they qualify. So an impl **admits** when the store cannot be reached,
and logs that admission at `warn` — an unreachable counter is an infrastructure fault an
operator should see, never a value a handler can branch on.

code-style §3 prefers `Result` for anything fallible and says not to signal failure with
a boolean. This is D37's documented divergence from it, the same one `cached_get`'s
`Option` makes: "the store did not answer" and "the budget is not spent" collapse into
one value **on purpose**, because a caller that could tell them apart could write the
refusal this posture exists to prevent.

#### Why the opposite posture to the three above is not a contradiction of D22

D22's own scope sentence is the argument: a Redis outage "returns 429 on
register/login/refresh, **while every other route still serves**". The public reads are
"every other route". What failing closed buys on a credential endpoint is a brute-force
margin — a counter that stops counting at the moment an attacker is counting on it. A
catalogue read has no such margin: the asset behind it is database time, and an
unreachable Redis has already cost each of these reads its cache, so refusing here would
deny the request *and* leave the database idle. A login screen that renders in the
visitor's language during a cache outage is a promise the tests and the README already
make.

**D36 is not reopened.** D36 ties readiness's 503-on-unreachable-Redis to *the credential
limiter* failing closed, and names "the limiter ceasing to fail closed" as a reopening
condition. That has not happened: the three dimensions above keep their posture, their
funnel and their tests, so an instance that cannot count sign-ins is still not ready and
the 503 keeps its reason. This is a fourth dimension with a different posture, not a
change to the posture D36 rests on — which is worth stating here because the word
"limiter" in D36 now names something with two of them.

#### The subject, and the key

`ip` is the client address [`IRateLimiter::check_source`] is handed, decided by the same
rule and for the reason given there: a spoofable subject is not a limit at all. The key
is flat — `rl:pub:{ip}`, **one** bucket across all five reads, no
endpoint segment, no penalty key and nothing reported to it (see the table above and
[`Endpoint`]). An IP is safe to log, so unlike the two dimensions keyed on an email
address an impl may name this key in its `warn`; the connection string never appears
(security §2).

The cost of one bucket per address is stated rather than discovered: an office behind
one NAT address shares one budget, which is why the budget is generous and the window
short. A flat counter's window *is* its whole penalty.

### `async fn record_source_failure(&self, endpoint: Endpoint, ip: IpAddr);`

Called *after* the [`IAuthService`] call has resolved and before any response is built,
so it says what happened rather than asking what may. Nothing about it is visible on the
wire: the delay it may earn shows up only as a later 429 that is byte-identical to a
flat-threshold one and to an unreachable-store one (§11).

#### It returns `()` and not `Result`, and that is the decision

By the time this runs the response is already decided — the service has answered, the
caller has earned their 401 or 409, and all that is left is bookkeeping. The only
correct handling of a write that fails here is to log it and carry on, and a `Result`
in a handler attracts a `?`. That `?` would turn a counter-store blip into a **500 that
replaces the 401 the caller earned**: a contract break, and — worse — a new
distinguishable outcome, which is precisely the signal this whole mechanism exists to
deny an attacker. Making the type unable to express the mistake is cheaper than a doc
comment asking nicely (§15 decision 5). An impl therefore swallows its own store errors
and logs them at `warn`; recording does not fail closed, because there is nothing to
close (§12), and during an outage every admission check is already refusing, so nothing
reaches a service to fail in the first place.

#### What counts as a failure

**One named error variant per handler, never a catch-all `Err(_)`** (§7, §15 decision
6): `EMAIL_EXISTS` on register, `INVALID_CREDENTIALS` on sign-in,
`INVALID_REFRESH_TOKEN` on refresh, `INVALID_OTP` on reset-password — see the table on
the trait doc. A catch-all would make a database outage escalate every source and every
account, turning an incident into a lockout that outlives it by the length of the
generation TTL. A validation error and a refusal by this limiter are both excluded too:
the boundary rejected the body without testing a credential, and being refused is not
failing. Because the classification is an explicit match, a new error variant added
later defaults to "not a failure", which is the safe default.

**`forgot-password` and `logout` report nothing at all** — see the trait doc's table
before adding a call to either.

#### Keyed per endpoint, matching the flat counter

The escalation state is `rlf:src:{endpoint}:{ip}` (the failure tally),
`rlg:src:{endpoint}:{ip}` (the step), and `rlp:src:{endpoint}:{ip}` (the penalty), so a
source's escalation is per endpoint exactly as its attempt budget already is (§15
decision 11). One step per address across every endpoint is stronger against a host
spraying several endpoints and was rejected anyway: it is incoherent with the flat
counter being per endpoint — a property an existing test pins — and it would mean a
burst of failed registrations delays *sign-in* for everyone behind a shared address.

The IP is the client address [`IRateLimiter::check_source`] was handed for the same
request, never a header from a peer that is not a listed proxy, for the reason given
there: a spoofable subject is not a limit, and here it would also be a way to escalate
somebody else's address.

#### There is no `record_source_success`

Success does nothing to the source dimension (§5, §15 decision 7), so such a method
would be a round trip that provably does nothing. The asymmetry is deliberate and is
load-bearing: if a success cleared a source's escalation, an attacker holding one valid
account of their own would interleave a successful sign-in every few guesses and reset
their own penalty at will, from the very address being penalised. A source's failure
tally is cleared only by its own window expiring and its step only by its TTL.

### `async fn record_account_failure(&self, email: &str);`

Returns `()` for the reason [`IRateLimiter::record_source_failure`] gives in full, and
an impl swallows and logs its own store errors the same way. Keyed on
`rlf:acct:{email}` / `rlg:acct:{email}` / `rlp:acct:{email}`, on the **canonical** email
the DTO produced (D27) — the same value [`IRateLimiter::check_account`] keys its counter
on and the account lookup keys its row on, so an escalation follows the account and not
a casing of its address. Nothing is re-normalised by the limiter.

The email is PII: an impl may key on it and must **never** log it (security §2 \[HARD\]).
The dimension and the delay earned are what a log line carries; the subject is not.

**Sign-in is its only caller, for the same reason it is `check_account`'s only caller**
(D33). `reset-password` reports to the source and never here: an unauthenticated
stranger who merely knows an address must not be able to spend — or now to escalate —
that account's allowance from an endpoint that never proved anything about the account.
The per-code attempt budget is the per-account control there, and a stricter one.

**What this costs, stated rather than discovered** (technical-spec §16, §19). An
attacker who knows an address can now drive that account to the ceiling and keep it
there, so a targeted person's worst case grows from "most of a quarter-hour, repeatedly"
to "up to the ceiling, repeatedly". The flat limiter already sells a weaker version of
the same lockout knowingly (security §9, D29). What is bought is a four-fold cut in an
attacker's sustained guessing rate against one account — twenty an hour to five — and,
decisively, closure of D29's distributed pacer, who is defined per account and untouched
by any amount of source escalation.

### `async fn clear_account(&self, email: &str);`

Called from the **success** arm of sign-in and nowhere else. Safe there without
qualification: a success can only follow an admitted request, an account under penalty
is not admitted, so nobody can clear an account's escalation without knowing its
password — and the person who knows the password is the person the escalation exists to
protect. This is what makes the person who mistypes twice and then gets it right carry
no memory of the two mistakes.

Returns `()` for the reason [`IRateLimiter::record_source_failure`] gives: the response
is already decided, and a failed clear leaves a tally and a step that expire on their
own, inconveniencing only somebody who has just proved they hold the credential.

#### There is deliberately no `clear_source`

The asymmetry reads as an oversight and is the opposite of one (§5, §15 decision 7). If
a success cleared the *source's* escalation, an attacker holding one valid account of
their own would interleave a successful sign-in every few guesses and reset their own
penalty at will — from the very address being penalised, which is the resource the
penalty exists to constrain. Every weaker version has the same shape and is cheaper for
the attacker to trigger: clearing only the source's failure tally on success, or
decrementing it, merely change the price of the bypass.

**This contradicts a parenthetical inside D29**, which asserted that a success must
clear "or a shared office IP degrades for everyone". The shared office is protected
instead by three properties that did not need a success-clear: escalation counts
*failures* rather than attempts, a whole failure window's worth of them must land before
any step is earned, and the flat attempt cap is unchanged, so nothing about ordinary
traffic gets harder. Fifty people behind one address with a five percent typo rate
produce on the order of one failure per ten windows, against a threshold of ten in one.
The residual cost is real and is not eliminated: a shared address under sustained attack
does degrade for everyone behind it, for up to the ceiling. **A decision-log entry
superseding that clause of D29 lands with this slice** — it is a later box of the same
spec, and if this doc and that entry ever disagree, the entry is the record.

## `mod tests;`

### `async fn the_rate_limiter_is_mockable_in_both_directions()`

> `let mut limiter = MockIRateLimiter::new();`

The substitutability the handler tests in `controllers/auth.rs` rely on: a mocked
limiter admits or refuses on demand, with no Redis in reach (D15).

### `async fn the_recipient_check_is_mockable_in_both_directions()`

> `let mut limiter = MockIRateLimiter::new();`

The third dimension has to mock as cleanly as the other two, because the
`forgot-password` handler unit (a later box) injects a `MockIRateLimiter` that
admits on source and refuses on recipient to prove the 429 path without a cache.
Adding a trait method is exactly the change that can quietly break `automock`, so
it is pinned here rather than discovered in that box.

### `async fn a_mocked_limiter_can_assert_the_account_dimension_is_never_charged()`

> `let mut limiter = MockIRateLimiter::new();`

D33 in the form a later handler unit will assert it: neither password-reset endpoint
may spend the sign-in bucket, and `times(0)` on `check_account` is how that is
*tested* rather than merely documented. If a future edit adds a `check_account` call
to either reset handler, the expectation below is the shape that catches it — this
test proves the shape works before there is a handler to point it at.

> at the end of the block, after `"the recipient dimension is charged on forgot-password"`

Dropping the mock here runs mockall's verification: `check_account` was never
called, which is the whole assertion.

### `async fn a_source_failure_report_is_mockable_with_its_endpoint_and_address()`

> `let ip: IpAddr = "203.0.113.21".parse().expect("a valid address");`

Adding a trait method is exactly the change that can quietly break `automock`, and a
method returning `()` rather than a `Result` is the shape most likely to. Pinned here
rather than discovered in the handler box that depends on it: those units assert
`times(1)` on the right error path with the right endpoint and address, which is only
possible if `withf` sees both arguments.

### `async fn a_mocked_limiter_can_assert_a_source_failure_is_never_reported()`

> `let mut limiter = MockIRateLimiter::new();`

The `times(0)` assertion four later units are built on, and the most important of
them: a handler must report **only** on the one named error variant that means the
caller presented something wrong, so a 422, a 429, and above all a database error
must report nothing (§7). A catch-all `Err(_)` would make an outage escalate every
source and every account, turning an incident into a lockout that outlives it by a
day — and this expectation is the shape that catches one. `forgot-password` reports
nothing at all, and is asserted the same way.

> at the end of the block, after `"the source dimension is still charged on forgot-password"`

Dropping the mock runs mockall's verification: no source failure was reported, which
is the whole assertion.

### `async fn a_wrong_password_reports_both_dimensions_and_clears_neither()`

> `let ip: IpAddr = "203.0.113.23".parse().expect("a valid address");`

The shape of the login handler's failure arm, pinned before there is a handler to
point it at. Both dimensions are charged — per-IP alone misses a distributed attack
on one account, per-account alone lets one address spray many — and nothing is
cleared, because a wrong password is precisely the event the escalation exists to
count. `clear_account` at `times(0)` is what would catch a "clear on every attempt"
edit, which would make the mechanism count to one for ever.

### `async fn a_successful_sign_in_clears_the_account_and_reports_nothing()`

> `let mut limiter = MockIRateLimiter::new();`

The other arm, and the one that makes the mechanism livable: somebody who mistypes
twice and then gets it right carries no memory of the two mistakes. `times(0)` on
both reports is the assertion that a success is not also counted as a failure —
an easy edit to make when the reporting call sits outside the match rather than
inside its one error arm. There is no `clear_source` to assert on, deliberately
(§15 decision 7): a success that cleared the source would let an attacker holding
one account of their own reset their address's penalty at will.

### `fn every_endpoint_has_a_distinct_stable_key_segment()`

> `let segments = [`

The key segments are part of the Redis key shape, so a rename orphans live
counters — and a collision would silently merge two endpoints' budgets, letting a
burst of registrations spend the sign-in allowance. Both are pinned here.

> `assert_ne!(`

The pair added by the password-reset slice is the one most at risk of collapsing
into one bucket: the two endpoints are adjacent, similarly named, and hit in
sequence by the same person. Sharing a segment would let a spray of wrong codes at
`reset-password` exhaust the budget for *requesting* a new one, which is a lockout
rather than a limit — so they are asserted distinct by name and not only by the
sweep above.
