# `src/services/general/rate_limit.rs`

A fixed-window counter per subject, held in the cache the process already owns
([`RedisHandle`]) and incremented through [`RedisHandle::incr_in_window`], which does the
`INCR` and the first-increment `EXPIRE` in one atomic server-side step. Four key spaces,
one per dimension:

| Key | Threshold | Window | Callers |
|---|---|---|---|
| `rl:src:{endpoint}:{ip}` | `auth.rate_per_source_max_attempts` | `auth.rate_per_source_window_secs` | register, sign-in, refresh, sign-out, forgot-password, reset-password |
| `rl:acct:{email}` | `auth.rate_per_account_max_attempts` | `auth.rate_per_account_window_secs` | sign-in — **and nothing else** (D33) |
| `rl:mail:{email}` | `auth.rate_per_recipient_max_attempts` | `auth.rate_per_recipient_window_secs` | forgot-password |
| `rl:pub:{ip}` | `rate_limit.public_read_max_requests` | `rate_limit.public_read_window_secs` | the five public reads — the three catalogue reads `GET /api/languages`, `GET /api/resources/{lang}`, `GET /api/lookups/{type}`, and the two documentation reads `GET /openapi.json` and `GET /docs` — charged once per matched request by `limit_public_read` in `src/web/startup.rs`, which `public_read_limited` applies as a `route_layer` over the five of them, never by a handler (D72, D74; openapi-document technical-spec §5) |

**The fourth row is flat: one bucket for the five routes, no penalty key, nothing reported
to it** (public-read technical-spec §5). One bucket because the asset behind them is the
same one — server time spent on an unauthenticated request — and a caller who can spend the
budget on one of them can spend it on each (D33). Flat for the reason `rl:mail:`
is flat, and then for a stronger one. The structural reason: a penalty is earned by
failures, and a catalogue read has no failure outcome to report — a 404 for an unknown
language is the correct answer, not a wrong guess. The stronger one: the subject is a bare
address, so a penalty on a shared address is a way for one person to deny a whole office the
login screen for the length of the ceiling. The window is short (60 s by default) precisely
because a flat counter's window *is* its whole penalty, and this dimension's refusal is a
cost rather than a defence.

Source and account both exist because security §9 requires both for sign-in: per-source
alone misses a distributed attack on one account, per-account alone lets one source spray
many accounts. The three share no counter, so any one can trip while the others are
untouched — which is the property `check_recipient`'s independence test pins.

**Two of the three dimensions also consult a penalty key** (escalating-backoff
technical-spec §4). `check_source` and `check_account` go through
[`RedisHandle::incr_in_window_unless_penalised`], which reads `rlp:src:{endpoint}:{ip}` /
`rlp:acct:{email}` and increments the flat counter in one atomic step: a live penalty
refuses immediately and **without incrementing the counter**, so a subject already being
refused cannot make its own next window worse by hammering (§15 decision 12). The penalty's
*existence* is the refusal and its *TTL* is the delay, which is what leaves nothing to
schedule and nothing to unlock by hand.

**A penalty is earned by failures, not by requests** (§5, §15 decision 3). A handler calls
`record_source_failure` or `record_account_failure` after its service call has resolved, for
the one error variant that means the caller presented something wrong — so a subject that
keeps failing gets slower, while one whose attempts mostly succeed sees no change at all.
Each escalating dimension therefore has three keys beside its flat counter: `rlf:` the
failure tally within `auth.backoff_*_failure_window_secs`, `rlg:` the escalation step, and
`rlp:` the penalty. The arithmetic that turns the first into the third — the doubling, the
ceiling, the wholesale expiry of the step after a quiet period — is all inside the Lua the
cache runs ([`RedisHandle::record_failure`]) and none of it is computed here.

**A successful sign-in clears the account dimension and does not touch the source
dimension** (§5, §15 decision 7). `clear_account` deletes all three of that account's keys,
which is what leaves somebody who mistypes twice and then gets it right with no memory of
the two mistakes. There is no `clear_source` and there will not be one: a success that
cleared a source's escalation would let an attacker holding one valid account of their own
reset their penalty at will, from the very address being penalised.

`check_recipient` keeps calling [`RedisHandle::incr_in_window`] against the unchanged
script. That dimension deliberately never escalates — nothing reports failures to it, and
escalating a mailbox would let a stranger who knows an address deny that person a reset
code for the length of the ceiling — so giving it a penalty key that is never set would
make it pay for a mechanism it does not have (§4, §15 decision 10).

**Neither password-reset endpoint charges `rl:acct:`, on purpose** (D33). Both are
unauthenticated and name an account in the body, so charging the sign-in bucket from either
would let a stranger who knows an address exhaust that account's sign-in allowance and lock
its owner out of the front door with no credential at all. The reasoning is in full on the
[`IRateLimiter`] trait doc, which is where a reader inclined to "fix" the omission will
land; this note exists so the same reader, arriving at the table above instead, finds it
here too.

**Redis-backed, not per-instance** (D22): an in-memory counter multiplies every threshold
by the replica count, so the per-account dimension would not hold under the horizontal
scaling `mission.md` targets. **Fails closed on the three credential dimensions** (D22):
for source, account and recipient, a cache that cannot answer yields
[`AppError::RateLimited`], not admission — these are the credential endpoints, and a
limiter outage that admitted every request would remove brute-force protection at exactly
the moment it is worth removing. Readiness already flips to 503 on unreachable Redis
(D19), so an orchestrator pulls the instance out of rotation and bounds how long this
bites.

**And fails open on the public-read dimension** (public-read technical-spec §2, D37), which
is the opposite rule in the same file and is meant to be read beside the paragraph above.
[`RedisRateLimiter::admits_public_read`] returns `bool` and not `Result`, so a cache that
cannot answer is an admission and a `warn`, never a refusal — D22's own scope sentence puts
these routes among the "every other route" that still serves during an outage, and an
unreachable Redis has already cost each read its cache, so refusing would deny the request
*and* leave the database idle. D36 is untouched by this: the dimensions its 503 rests on
keep their posture. The two rules never meet in one function — the credential funnel below
([`RedisRateLimiter::check`]) states the closed one exactly once, and the open one lives in
its own sibling method rather than as a flag on that funnel.

**The account and recipient keys carry PII and are never logged** (security §2) — both
embed an email address, so both pass `None` as the loggable key and surface only their
dimension and thresholds. The source key is an IP and an endpoint name, and the public-read
key is a bare IP: both are safe to log and are what an operator needs to tell an attack from
a misconfigured client — so the two kinds of path log deliberately differently. No path
logs the connection string; the redis error's own `Display` describes the connection or the
server's reply and never repeats a key.

This service holds no `DatabaseConnection` and reads nothing through a repository: its
whole state is the cache handle and the resolved settings (CLAUDE rule 7 is satisfied
vacuously, but the shape is the same as every other service — a handle, never a
connection).

## `impl RedisRateLimiter`

### `pub fn new(cache: RedisHandle, settings: Arc<Settings>) -> Self`

Infallible and non-blocking on purpose: [`RedisHandle`] connects lazily and tolerates
an unreachable server (technical-spec §3), so a cache that is down at boot must not
stop the process from binding — D19's boot posture is unchanged by D22. The outage
surfaces on the first limited request, as a fail-closed 429.

### `async fn check(`

The one place the penalty check, the threshold comparison, and the fail-closed rule
live, so the three **credential** dimensions cannot drift apart — and, since the
public-read dimension's rule is the opposite one, that dimension is a sibling method and
not a fourth caller of this funnel (see
[`RedisRateLimiter::admits_public_read`]). `loggable` is the whole of what may
reach a log line: `Some(key)` for the source dimension, whose key is an IP and an
endpoint name, and `None` for the account and recipient dimensions, whose keys embed an
email address (security §2 \[HARD\] — PII may be a key, never a log field). The
redis error's own `Display` never repeats the key — it describes the connection or the
server's reply — so it is safe to log on both paths and is what distinguishes an
outage from a limit in the log.

**`penalty_key` selects which counter primitive runs, and it is the only difference
between an escalating dimension and the one that does not escalate.** `Some(key)` runs
[`RedisHandle::incr_in_window_unless_penalised`], which reads that key's TTL and
increments the counter in one atomic step; `None` runs the unchanged
[`RedisHandle::incr_in_window`] and stands in a zero TTL, because "no penalty key" and
"no penalty in force" are the same admission decision. It is **not** `loggable`, though
both are `Option<&str>`: this one is a Redis key that is read and never printed, and
the other is the only string permitted to be printed. The account dimension passes a
penalty key and `None` for `loggable` in the same call, which is the pair worth reading
twice.

A positive TTL refuses **before** the threshold comparison and without the counter
having moved: the guarded script short-circuits its own `INCR`, so a penalised subject
costs a read rather than a write and cannot spend its own next window's budget while it
is being refused anyway (§15 decision 12). The refusal is [`AppError::RateLimited`],
byte-identical to the threshold one and to the outage one — an attacker must not be
able to read their own escalation off our answers (§11).

`count > max_attempts` and not `>=`: the count returned is *this* attempt's, so a
threshold of 5 admits five attempts in the window and refuses the sixth. A threshold
of 0 therefore refuses everything, which is the right direction for a misconfiguration
on a credential path.

> `let counted = match penalty_key {`

One round trip either way, and the flat primitive's single count is widened onto the
guarded one's pair rather than the other way round — so everything below this match
is written once and no dimension can be given a check of its own by accident.

> `tracing::warn!(`

Fail closed (D22). Logged at `warn` because it is an infrastructure fault
an operator should see, not the routine outcome an over-threshold client
is; readiness is already reporting the same outage.

> `tracing::info!(`

The remaining delay and the dimension, and — on the account dimension — no key
at all, because `loggable` is `None` there and the subject is an email address
(security §2 [HARD]). `info` rather than `warn`: a backed-off subject is the
mechanism working, the same class of event as an over-threshold one, and the
one line an operator has to answer "is this happening, and to which dimension"
(spec.md's operator story, §17 open question 3).

### `async fn report_failure(`

The one place a failure report is written, so the escalating dimensions cannot drift
apart the way three hand-rolled copies would — and, more to the point, so the rule that
a store error is **swallowed** is stated once. Recording deliberately does not fail
closed, because by the time it runs there is nothing left to close: the response is
already decided (technical-spec §12, §15 decision 5). During an outage no escalation is
earned, and during an outage every admission check is already refusing, so nothing
reaches a service to fail in the first place — the two degrade coherently rather than
one covering for the other.

`loggable` carries the same rule it carries on the admission path: `Some(key)` for the
source dimension, whose keys are an endpoint name and a client address, and `None` for the
account dimension, whose keys embed an email address (security §2 \[HARD\]).

> `Ok(0) => {}`

The ordinary case: a failure counted, no threshold reached, nothing to say. Kept
deliberately silent — this runs on every wrong password, and a line each would be
the noise an operator filters out, taking the escalation lines below it along.

> `tracing::info!(`

The one line the escalation is worth (technical-spec §5). It is what answers
the operator's "is this happening, and on which dimension"; the delay implies
the step without this path having to read it back.

> `tracing::warn!(`

Swallowed, never propagated: the caller has already earned its answer, and
an error escaping here would end up a 500 replacing it. Logged at `warn`
because an escalation mechanism that silently records nothing looks, from
the outside, exactly like one that is working — readiness is already
reporting the same outage, and this is what ties the two together.

### `fn backoff_policy(&self, failure_threshold: u32, failure_window_secs: u64) -> BackoffPolicy`

The base delay, the ceiling, and the generation TTL are read from configuration **once,
here**, which is what makes "shared across the two escalating dimensions" (technical-
spec §8, §19) a property of the code rather than of two call sites agreeing. If a later
slice buys per-dimension ceilings, this is the one signature that changes.

## `impl IRateLimiter for RedisRateLimiter`

### `async fn check_source(&self, endpoint: Endpoint, ip: std::net::IpAddr) -> Result<(), AppError>`

> `let key = format!("rl:src:{}:{ip}", endpoint.as_key_segment());`

`IpAddr`'s `Display` is the canonical textual form, so v4 and v6 clients land in
disjoint key spaces without any formatting of our own. The address is the client address
(`ClientAddr` in `web/startup.rs`, D101), so an IPv6 one arrives as its /64 and its key
ends in `::`.

> `let penalty_key = format!("rlp:src:{}:{ip}", endpoint.as_key_segment());`

Per endpoint, exactly as the flat counter above it is (§15 decision 11): one
escalation per address across every endpoint was rejected because a burst of failed
registrations would then delay sign-in for everyone behind a shared address.

> `Some(&key),`

Safe to log: an endpoint name and a client address, which is exactly the
breadcrumb an operator needs to tell an attack from a broken client.

### `async fn check_account(&self, email: &str) -> Result<(), AppError>`

> `let key = format!("rl:acct:{email}");`

Used exactly as given, deliberately: `email` is `LoginRequest::email`, which the DTO
layer canonicalised (trimmed, lowercased) as it deserialized, and it is the same
value `AuthService::login` hands to `Column::Email.eq(email)`. So the counter's
notion of "the same account" is the database's structurally, not by coincidence —
one value, one definition, no casing that is a fresh bucket here and an existing row
there.

Which is exactly why nothing is normalised *here*. A `to_lowercase` on this line
would be a second statement of a rule that already has one home
(`dtos::auth::canonical_email`), free to drift from it, and it would make this
dimension silently wrong the moment the two disagreed. If a future caller arrives
with an email that did not come from a DTO, the fix is to canonicalise it at that
boundary, not to re-fold it in the limiter.

> `let penalty_key = format!("rlp:acct:{email}");`

The same canonical value, for the same reason: two casings of one address are one
subject to the penalty as they are one bucket to the counter and one row to the
database. Nothing is re-folded here.

> `None,`

`None`: this key embeds an email address, which is PII and must not reach a log
line (security §2). The dimension and the thresholds are logged; the subject is
not.

### `async fn check_recipient(&self, email: &str) -> Result<(), AppError>`

> `let key = format!("rl:mail:{email}");`

A third key space, not a share of `rl:acct:` (D33). The two protect different things
with budgets an order of magnitude apart: `rl:acct:` protects an account from
guessing, `rl:mail:` protects a mailbox from being mailbombed and this service's
sending reputation from being used as a weapon.

And — the part worth stopping on, because the natural instinct is to reuse
`rl:acct:` and delete this method — neither password-reset endpoint may charge the
account dimension at all. Both are unauthenticated and name an account in the body,
so a stranger who merely knows an address could otherwise spray it and exhaust that
account's *sign-in* allowance, locking its owner out of the front door with no
credential of any kind. The trait doc carries the full argument.

Used exactly as given, for the same reason `check_account` is: `email` is the
canonical address the DTO produced (D27), so this counter's notion of "the same
mailbox" is the account lookup's and the sender's, structurally rather than by
coincidence. Nothing is normalised here.

> `None,`

`None`, and permanently: this dimension has no penalty key and never escalates
(§4, §15 decision 10). Two independent reasons, either sufficient — nothing
reports failures to it, since the endpoint that charges it answers 202 for a
registered and an unregistered address alike and so has no failure outcome; and
escalating a mailbox would hand a stranger who knows an address a way to deny
that person a reset code for the length of the ceiling. Passing a key here that
nothing ever sets would make the one dimension this mechanism does not touch pay
a `TTL` per request for it.

> `None,`

`None`, exactly as the account dimension: this key embeds an email address
(security §2).

### `async fn admits_public_read(&self, ip: std::net::IpAddr) -> bool`

**Deliberately not through [`RedisRateLimiter::check`], and this is the part most likely
to be "tidied up" later** (public-read technical-spec §2). That funnel exists for one
reason: so the three credential dimensions cannot drift apart in their fail-closed rule.
A fourth dimension whose rule is the *opposite* one cannot be folded into it without a
flag deciding which way a store error goes — and a flag on that path is a thing that can
be wrong on a credential dimension, which is the failure the funnel exists to make
impossible. So this is a sibling with its own test, not a parameter on the funnel, and
the two postures are asserted side by side in this module's tests over one dead cache.

Reading the `Err` arm as a mistake is the other likely misreading: mapping it to `true`
**is** the posture (D37). There is no `Result` here to match, at this level or at the
call site, which is what stops the layer from inventing a policy of its own.

> `let key = format!("rl:pub:{ip}");`

Flat and endpoint-free, unlike `rl:src:`: one bucket across all five reads, because
the asset behind them is the same one (D33, §5). `IpAddr`'s `Display` is the
canonical textual form, so v4 and v6 clients land in disjoint key spaces without any
formatting of our own — the same property `check_source`'s key relies on.

> `let count = match self.cache.incr_in_window(&key, window).await {`

The flat primitive, not the penalty-guarded one: this dimension has no penalty key
and never will (§5), so there is no TTL to read and nothing a guarded script could
short-circuit on.

> `tracing::warn!(`

Fail **open** (§2, D37) — the opposite arm of the one in `check`, and the
reason this method returns `bool`. An unreachable Redis has already cost this
read its cache, so refusing would deny the request *and* leave the database
idle, for a brute-force margin a catalogue read does not have. Logged at
`warn` for the same reason the fail-closed arm is: it is an infrastructure
fault an operator should see, not the routine outcome an over-budget client
is, and readiness is already reporting the same outage.

The key is named because it is a bare IP — safe to log, and exactly what an
operator needs (security §2). The error's own `Display` describes the
connection or the server's reply and never repeats the key, so the
connection string reaches no log line here.

> `tracing::info!(`

The same `info!` shape and the same message as the credential over-budget path,
so one grep answers "is this happening" across every dimension and the
`dimension` field is what tells them apart. `>` and not `>=` for the reason
`check` gives: the count returned is *this* request's, so a budget of 600 admits
six hundred reads in the window and refuses the six hundred and first.

### `async fn record_source_failure(&self, endpoint: Endpoint, ip: std::net::IpAddr)`

> `let subject = format!("{}:{ip}", endpoint.as_key_segment());`

The same subject the flat counter above keys on — endpoint, then address — so a
source's escalation state and its attempt budget describe the same thing (§15
decision 11). Built once and shared by all three keys, which is what makes a
transposition between them impossible rather than merely unlikely.

> `Some(&penalty),`

Safe to log, as the source dimension's admission key is: an endpoint name and a
client address, no more. The *penalty* key of the three is the one named, because
it is the one an operator asking "how long is this address held for" would look
at, and it is the key whose TTL the check path reports back.

### `async fn record_account_failure(&self, email: &str)`

> `let failures = format!("rlf:acct:{email}");`

Used exactly as given, for the reason `check_account`'s comment sets out in full: the
canonical address the DTO produced is the one value the counter, the penalty, and the
database row all key on, and re-folding it here would be a second statement of a rule
that already has one home and is free to drift from it.

> `None,`

`None`, exactly as `check_account` passes: all three of these keys embed an email
address, which may be a key and may never be a log field (security §2 [HARD]).
The dimension and the delay earned are logged; the subject is not.

### `async fn clear_account(&self, email: &str)`

> `let failures = format!("rlf:acct:{email}");`

The same three keys the report writes, on the same canonical value — a clear that
computed its keys differently would leave a live penalty behind and look like a
flaky mechanism rather than a bug.

> `if let Err(error) = self`

One `DEL` over the three, which is already one atomic command — there is no partial
state to guard against, and a key that expired a moment ago is the outcome being
asked for anyway.

There is deliberately **no `clear_source`** to sit beside this (§15 decision 7): a
success that cleared the source's escalation would hand a bypass to any attacker
holding one valid account of their own, who would sign in every few guesses and reset
their own penalty from the very address being penalised. The trait doc carries the
full argument and the D29 clause it supersedes.

> `tracing::warn!(`

Swallowed and logged, as a failed report is: the caller has already signed in
successfully and must not be handed a 500 for a bookkeeping fault. The stale
state expires on its own — the tally within its window, the step within its TTL,
and the penalty within the delay it was set to — so the worst case is one person
who has just proved they hold the credential being refused for the remainder of a
delay they had already earned. No key is named: they embed an email address
(security §2 [HARD]).

## `mod tests;`

### `struct CapturedLogs(Arc<Mutex<Vec<u8>>>);`

A near-copy of `tests/common/mod.rs`'s `LogCapture` rather than a use of it: that module
belongs to the integration binaries and is not reachable from a unit test in `src/` —
the same duplication, for the same reason, as `redis/operations.rs`'s
`DEFAULT_TEST_REDIS_URL`. A poisoned lock is recovered from rather than propagated: a
panicking test elsewhere must not turn this into a second, misleading failure.

**Installed per-thread (`tracing::subscriber::set_default`), never globally**, which is
the opposite of what the integration harness does and is deliberate in both places. A
global subscriber installed by one unit test sits under every other test in the same
binary, which `notifications/email/mail.rs` declined for exactly that reason. The scoped form works
here because of what the harness's own doc warns about — `tracing` caches a callsite's
interest the first time it is reached, so a callsite first hit with no subscriber
installed caches "never" and a thread-local subscriber added afterwards never sees it.
**Every test that reaches the `warn!` in `admits_public_read` therefore installs this
writer, including the one that asserts nothing about it**, because the two run
concurrently and whichever hits the callsite first decides its interest for both. There
are two such tests today (`the_public_read_dimension_admits_over_the_same_dead_cache` and
`an_admitted_public_read_over_a_dead_cache_is_logged_at_warn`); a third calling
`admits_public_read` over a dead cache joins them or reintroduces the intermittent empty
buffer this rule exists to rule out.

### `fn settings_with_dead_cache() -> Settings`

> `base_url: "https://sms-provider.invalid".to_owned(),`

Inert: no code path calls the SMS channel (outbound-notifications
technical-spec §8), and nothing in this module constructs a client.

> `rate_per_account_max_attempts: 1_000,`

Deliberately generous: nothing here may be refused because a *threshold*
was reached, or the fail-closed assertions below would pass for the wrong
reason.

> `rate_per_recipient_max_attempts: 1_000,`

Generous for the same reason as the two above: the recipient counter is a
third dimension these tests cross, and a real threshold of 3 would let a
fail-closed assertion pass because the limit was reached instead.

> `backoff_source_failure_threshold: 10,`

The production defaults, now read by the failure reports as well as by the
checks. These tests are about the *unreachable store*, so no report can
reach a threshold and no penalty key can exist to interfere with them.

> `realtime: RealtimeSettings {`

The committed defaults; nothing in this module reads them.

> `worker: WorkerSettings {`

The committed defaults; nothing in this module reads them.

> `rate_limit: RateLimitSettings {`

The committed defaults; nothing in this module reads them.

> `docs: DocsSettings { enabled: true },`

The committed development default. Nothing in this module reads it yet —
the route that does arrives with the commit that mounts the document.

### `async fn limiter_over_a_dead_cache() -> RedisRateLimiter`

> `let cache = RedisHandle::connect(&settings.redis)`

Tolerant by design: `connect` returns `Ok` against a dead port so an unreachable
cache degrades readiness rather than aborting boot (technical-spec §3).

### `async fn the_source_check_fails_closed_when_the_counter_store_is_unreachable()`

> `let limiter = limiter_over_a_dead_cache().await;`

D22, the whole of it: with the store down the answer is 429, not admission. If this
ever returns `Ok`, an outage has become an unmetered window on the credential
endpoints — which is the failure mode D22 exists to rule out.

### `async fn the_account_check_fails_closed_when_the_counter_store_is_unreachable()`

> `let limiter = limiter_over_a_dead_cache().await;`

The same rule on the other dimension — the two share one `check`, and this pins
that neither can be given a fail-open path independently.

### `async fn the_recipient_check_fails_closed_when_the_counter_store_is_unreachable()`

> `let limiter = limiter_over_a_dead_cache().await;`

The same rule on the third dimension. This one is load-bearing beyond D22's general
argument: password-reset technical-spec §12 computes the six-digit code's security
margin (≈ 7.6 years to one expected success) from fifteen guesses an hour, and that
number is fifteen only because the recipient limit caps code *generation* at three
an hour. A fail-open path here would not weaken that arithmetic, it would void it —
unlimited fresh codes means unlimited fresh five-guess budgets.

### `async fn every_credential_dimension_shares_one_fail_closed_path()`

> `let limiter = limiter_over_a_dead_cache().await;`

The three *credential* checks funnel through one `check`, and this is what stops one
of them from being given a fail-open path of its own by accident: with the store
down, all three refuse identically, and a credential dimension that did not would
have to be an edit to this list.

**The name says `credential` because a fourth dimension exists and does not belong
here.** `admits_public_read` deliberately does *not* fail closed and deliberately does
not go through `check` (public-read technical-spec §2), so its absence from this list
is the posture rather than an omission, and adding it would assert the opposite of
what it promises. The sibling directly below is where it is pinned, against the same
dead cache, so neither posture can be changed without the other being read.

### `async fn the_public_read_dimension_admits_over_the_same_dead_cache()`

> `let limiter = limiter_over_a_dead_cache().await;`

The two postures side by side, in one test, over one unreachable store (criterion 9):
the credential dimensions refuse and the public read is admitted, at the same moment
and against the same refused port. Written as one test rather than two so that
unifying the postures — in either direction — cannot pass.

The argument for the asymmetry, since this is where a reader meets it: D22's own
scope sentence puts the reads among the "every other route" that still serves during
a Redis outage, and an unreachable Redis has already cost each read its cache, so
refusing here would deny the request *and* leave the database idle — for a
brute-force margin a catalogue read does not have. D36 is untouched: the credential
dimensions above still refuse, so an instance that cannot count sign-ins is still not
ready.

> `let subscriber = tracing_subscriber::fmt()`

The capture is installed for the callsite's sake, not for this test's: the call below
reaches the same `warn!` the log test asserts on, and [`CapturedLogs`] states the
obligation that follows. `tracing` fixes a callsite's interest at its first hit, the
two tests run concurrently, and a first hit from a thread with no subscriber caches
"never" and leaves the other test reading an empty buffer — intermittently, which is
the worst way to learn it. What is written here is thrown away; that a subscriber was
installed while it was written is the whole point.

### `async fn an_admitted_public_read_over_a_dead_cache_is_logged_at_warn()`

> `let capture = CapturedLogs::default();`

Criterion 8: the admission an operator would otherwise never see. A fail-open limiter
is indistinguishable from a working one on the wire — that is the whole point — so
the log line is the only place the outage is visible from, and it has to name the
dimension and the key. The key here is a bare IP, which is safe to log and is the
breadcrumb an operator needs; the connection string is not, and is asserted absent
(security §2).

### `async fn the_guarded_and_the_flat_counter_paths_refuse_indistinguishably()`

> `let limiter = limiter_over_a_dead_cache().await;`

Source and account now run a *different* Redis script from recipient's (§4), and the
property that must survive that split is indistinguishability: a client can tell the
two paths apart only if one of them answers differently. Both refuse with the same
unit variant rendering the same text, so which primitive a dimension uses is
invisible on the wire (§11) — which is what keeps a future escalation refusal
indistinguishable from a flat one and from an outage.

What is deliberately **not** asserted here, because this tier's cache is a refused
port: that a subject with *no* penalty key is admitted with exactly today's count.
That needs a live store, and it is already pinned twice in `tests/rate_limit.rs` —
at the primitive, by the guarded script counting like the flat one when no penalty
exists, and at the limiter, by the whole existing per-source and per-account suite,
which sets no penalty key anywhere and must keep passing verbatim.

### `async fn a_fail_closed_refusal_carries_no_detail_to_the_client()`

> `let limiter = limiter_over_a_dead_cache().await;`

`RateLimited` is a unit variant, so there is nothing in it to leak — but the point
worth pinning is that the *reason* (the cache is down) is not distinguishable by
the client from an ordinary over-threshold refusal. An attacker who could tell the
two apart would know when the limiter is blind (security §11).

### `async fn a_source_failure_report_swallows_an_unreachable_store()`

--- the failure reports: what is provable without a live store ------------------

The escalation *semantics* — a report below the threshold changing no admission
decision, enough reports making the next check refuse, the delay doubling, the ceiling
holding — all need a real counter, and this tier deliberately has none (its cache is a
refused port). They belong in `tests/rate_limit.rs`, which is where the store primitives'
own semantics were pinned for exactly the same reason.

What belongs here is the property that has nothing to do with the store answering: a
report is infallible to its caller. It returns `()`, so an outage has nowhere to go but a
log line — and that is the whole of §15 decision 5. If reporting ever grew a `Result`, a
handler's `?` would turn a bookkeeping blip into a 500 that *replaces* the 401 the caller
earned: a contract break, and a new outcome an attacker could distinguish, which is the
one signal this mechanism exists to deny them.

> `let limiter = limiter_over_a_dead_cache().await;`

Recording does not fail closed, because by the time it runs there is nothing left to
close: the response is already decided (§12). Completing at all is the assertion —
no panic, no error, nothing for a handler to propagate.

### `async fn a_source_failure_report_leaves_the_next_admission_decision_alone()`

> `let limiter = limiter_over_a_dead_cache().await;`

The other half of "changes nothing": a report that could not be written must not
change what the caller after it is told. With the store down that answer is the
fail-closed refusal, before the report and after it — the report neither refused
anything itself nor turned the outage into some other outcome.

### `async fn an_account_failure_report_swallows_an_unreachable_store()`

> `let limiter = limiter_over_a_dead_cache().await;`

The same infallibility on the account dimension. It matters more here than on the
source: this call sits on the wrong-password path, where the caller has already
earned a 401, and the one thing that must not happen is the bookkeeping turning it
into a 500 — a new, distinguishable outcome on exactly the endpoint whose outcomes
are meant to be indistinguishable.

### `async fn an_account_clear_swallows_an_unreachable_store()`

> `let limiter = limiter_over_a_dead_cache().await;`

A clear that cannot reach the store must not fail a sign-in that has already
succeeded: the tokens are issued either way, and the only cost of the lost clear is
that the account keeps failure tallies it had earned honestly. Refusing the login
over it would be an outage denying valid credentials — strictly worse than a stale
counter that expires on its own.

### `async fn an_account_clear_leaves_the_next_admission_decision_alone()`

> `let limiter = limiter_over_a_dead_cache().await;`

A clear is not an admission decision and must not become one. With the store down
the answer either side of it is the same fail-closed refusal — the clear neither
admitted anybody itself nor turned the outage into some other outcome.

What needs a live store, and so belongs in `tests/rate_limit.rs`: that a fill
actually penalises the account, that a clear actually releases it, and that a
clear releases *only* the account — a source penalty earned from the same address
must survive it, or one valid credential would launder an address's escalation.
