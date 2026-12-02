# `src/core/settings/config.rs`

`config/default.toml` → `config/{RUN_ENV}.toml` → environment variables prefixed
`APP__`. This is the `appsettings.{Environment}.json` model of the reference
architecture: later sources win, and the whole thing deserializes into one struct
so a missing setting is a boot failure rather than a `None` surfacing inside a
handler three hours later.

## `pub struct ServerSettings`

### `pub trusted_proxies: Vec<IpAddr>,`

**The reverse proxies trusted to name the client (D101).** Exact addresses, IPv4 or
IPv6, with no subnets and no hostnames. `config/default.toml` commits an empty list
and no other committed layer sets it, so out of the box nobody is trusted: the
client address is the peer address and `X-Forwarded-For` is never read. When the
peer is on the list, the client address is the last value of the last
`X-Forwarded-For` line. That rule — which value, what a listed proxy with no usable
header counts as, the /64 an IPv6 address is reduced to — belongs to
`src/web/startup.rs` and is written up with it. Like its four neighbours the field
takes no serde default, so a base file without the key is a boot failure rather
than a silently empty list.

**From the environment** it is `APP__SERVER__TRUSTED_PROXIES`, comma-separated, and
that is how a deployment sets it: which peers are its proxies is a fact about one
deployment. `.env.example` names it on a commented line, because an uncommented
blank one, copied into `.env`, is a blank variable. A mistyped variable name is not
refused — the config crate ignores a name it does not know (D73) — and leaves the
list empty with no warning.

**What refuses the boot.** The list is typed, so every entry is parsed as an address
while the configuration is deserialized, and the request path never parses or
validates one. The config crate splits the variable on `,` without trimming, and
reads an empty variable as one empty entry rather than as no entries. So a hostname
(`nginx`), a subnet (`10.0.0.0/24`), a space after the comma (`10.0.0.5, 10.0.0.6`)
and a variable set to nothing each refuse to start — the server and every
subcommand, since `load` runs before either. Leaving the variable unset is how a
deployment says "nobody".

**The refusal names the key, not the variable.** It is `ConfigError::Source`, raised
in `try_deserialize` before `validate` runs. For `10.0.0.5, 10.0.0.6` the process
prints:

```text
Error: loading configuration

Caused by:
    0: configuration could not be read: invalid IP address syntax for key `server.trusted_proxies[1]`
    1: invalid IP address syntax for key `server.trusted_proxies[1]`
```

The index is the entry that failed, counted from zero: `[1]` is the second. The
operator set `APP__SERVER__TRUSTED_PROXIES` and is told `server.trusted_proxies`,
and a blank variable reads exactly as a hostname does, as entry `[0]`. That is the
stated cost of a typed list. The alternative — strings checked in `validate`, with
a message that names the variable and tolerates a blank — needs a second parse on
every request or a parsed copy kept beside the strings, all to soften a message.
`server.host` and `docs.enabled` are refused the same way.

**An empty list in production is legal and silent.** A deployment with no proxy in
front of it is a legitimate one, so nothing checks that production lists a proxy.
Behind a proxy with the list left empty, every request is keyed on the proxy's
address and all clients share one bucket.

## `pub struct DatabaseSettings`

`Debug` is written by hand below rather than derived, so the URL — which carries
a password — cannot reach a log line that formats `Settings` (security.md §1).

### `pub url: String,`

Environment only, as `APP__DATABASE__URL`. Deliberately absent from every
committed toml — a "development-only" default is the shape of thing that gets
copied into a staging deployment (security.md §1). `serde(default)` is here so
that an unset value arrives as an empty string and fails validation with a
message that explains itself, instead of as serde's "missing field `url`".

### `pub statement_timeout_secs: u64,`

**How long Postgres lets one statement run on the server's pool before cancelling it
(D106).** In seconds, as every other pool key is. `config/default.toml` says 10 and no
other committed file states it, so production inherits it with the rest of the pool's
sizing. `APP__DATABASE__STATEMENT_TIMEOUT_SECS` overrides it. `.env.example` does not list
the variable, as it lists no pool key but the URL.

**The server's pool only.** `migrate` and `grant-admin` connect without it. A migration is
the one statement that may legitimately run long.

**Why 10.** Waiting for a connection (5) and one statement (10) fit inside the request
timeout (30), so a request stuck on one statement is answered as the 500 it is and not as
the client's 408. No statement this service sends should take a second. The number is a
ceiling on a fault, not a budget.

**Refused at boot** when it is 0, and when it is not below `server.request_timeout_secs`.
`validate_database` below has both rules and the reason for each.

**No serde default.** A missing key refuses the boot, and the loader's message names
`database.statement_timeout_secs`.

The field lands one commit ahead of the connect that applies it to the server's pool (a
setting lands before its reader), and for that one commit nothing reads it.

## `pub struct ObservabilitySettings`

### `pub otlp_endpoint: String,`

Not a secret, which is why `Debug` on this struct stays derived: a credential typed
into it (`http://user:pass@host`) is refused at boot by `validate_observability`
rather than carried, so there is nothing here to redact.

## `pub struct RedisSettings`

`Debug` is written by hand below rather than derived, so the URL — which may carry
a password (`redis://:pw@host`) — cannot reach a log line that formats `Settings`
(security.md §1). It is treated exactly as `DatabaseSettings.url` is.

### `pub url: String,`

Environment only, as `APP__REDIS__URL`. Deliberately absent from every
committed toml — it may carry a password, and a "development-only" default is
the shape of thing that gets copied into a staging deployment (security.md §1).
`serde(default)` is here so that an unset value arrives as an empty string and
fails validation with a message that explains itself, instead of as serde's
"missing field `url`".

## `pub struct SmtpSettings`

`Debug` is written by hand below rather than derived, so `password` — a secret —
cannot reach a log line that formats `Settings` (security.md §1). Only `password`
is redacted; the remaining fields are operational and safe to print.

## `pub struct SmsSettings`

**No provider is chosen and there is no account** (§21.2, as amended 2026-08-03).
The request the client sends is one provider's shape because a client has to send
some shape; a different provider is a *different module behind the same trait*
(D15), not a different value in this struct. Nothing in this repository calls the
channel yet (§8), so every committed value here is a placeholder standing in for an
account that does not exist — an operator reading this file must not conclude
otherwise.

`Debug` is written by hand below rather than derived, so `auth_token` — a secret —
cannot reach a log line that formats `Settings` (security.md §1). Only `auth_token`
is redacted, exactly as `SmtpSettings` redacts `password` and nothing else: the
remaining fields are operational and safe to print.

### `pub base_url: String,`

**It is a setting rather than a constant only so that a test can point it at a
mock server** (§10), and that is the whole justification. It is not
multi-provider support: a second provider is a second module behind the same
trait, not a second URL here.

Validated at boot to parse as an absolute `http`/`https` URL, and at boot rather
than at the first send on purpose — the send is spawned and its failure is a log
line nobody is waiting for (§13, D31), so a value the client cannot use has to be
refused while somebody is still watching the process start.

### `pub account_sid: String,`

**Not a credential.** It names the account; `auth_token` is what proves the
caller owns it. So it is committed per environment like `smtp.username` rather
than injected — and, there being no account, every committed value is a
placeholder.

### `pub auth_token: String,`

Environment only, as `APP__SMS__AUTH_TOKEN` — a secret, so no committed toml
holds a default (security.md §1). `serde(default)` lets an unset value arrive as
an empty string.

**An empty value is accepted and must stay accepted** (criterion 26). This is the
SMTP password's precedent and it is load-bearing rather than lenient: development
runs against a mock, nothing calls this channel at all, and a credential-less
startup failure would mean every developer needs a provider account before
`cargo run` works. The failure it defers is a provider `401` on a send that
nothing makes.

### `pub from_number: String,`

Validated at boot through [`PhoneNumber::parse`] — the same function a recipient
goes through (§9), so the sender is not held to a weaker standard than the people
it writes to. A malformed sender is otherwise a provider rejection discovered
months later, on a path whose failures are logged rather than returned.

Committed rather than injected: it is the service's own outbound identity, like
`smtp.from_address`, not a secret. There being no account, the committed value is
a placeholder in the reserved fictional range.

Read through [`de_phone_string`] rather than as a plain `String`, because the
environment loader would otherwise eat the `+`. See that function.

### `pub timeout_secs: u64,`

Validated non-zero: a zero timeout is not "no timeout", it is a deadline that has
already passed, and the resulting failure would surface inside a spawned task
nobody is waiting on.

## `pub struct UploadSettings`

No secret, so `Debug` is derived: a switch, a directory path and a byte count are safe
to log, unlike a URL or a password.

### `pub enabled: bool,`

**Whether `POST /api/uploads` accepts files (D104).** `config/default.toml` says `true`.
`config/production.toml` states `false` in full rather than inheriting it, so a deploy
meets the value in the file it reads. Staging has no committed layer and inherits
`true`. `APP__UPLOAD__ENABLED` overrides either, which makes turning uploads on in one
environment a restart and not a rebuild.

**Why production ships with it off.** Nothing bounds what one account may store: there
is no quota, no delete route, and nothing reaps. `max_bytes` below caps one file and not
how many of them an account sends. So the writer stays off in production until a quota
exists.

**Off is a 404, not an unmounted route.** The route stays mounted behind its body limit
and its credential check under either value, so an oversized body is still a 413 and a
missing credential is still a 401. A signed-in caller gets the `NOT_FOUND` envelope an
unknown path gets, before the service reads any of the body. Nothing in the router, in
any census or in the body-limit matrix changes with the value. `docs.enabled` is the
precedent: its routes are mounted under either value too.

**Boot does not read it.** `ensure_upload_dir` creates and verifies `directory` whether
this is on or off, so a deploy with uploads off still needs the writable volume.

**No serde default.** A missing key refuses the boot, as a missing `docs.enabled` does. A
default would make a mistyped section silently mean one value or the other.

**No rule in `validate_upload`.** A boolean has no invalid value. What the loader cannot
read as one, a blank included, it refuses before `validate` runs, and its message names
`upload.enabled`. What it can read is wider than `true` and `false`, and
`a_documentation_setting_that_is_not_a_boolean_is_refused_at_boot` says how wide. That
test pins the refusal once, for `docs.enabled`, and it is not pinned again for this key.

The field lands one commit ahead of the check in the upload handler that reads it (a
setting lands before its reader), and for that one commit nothing reads it.

### `pub max_bytes: usize,`

It is a *request-body* limit rather than a length checked after the fact: the
upload route is mounted with this as its own limit, so an oversized body is
refused while it streams and the process never holds more than the cap
(security.md §7 `[HARD]`, upload technical-spec §4, §6). The route and the layer
that read it land with the upload endpoint; the setting lands first because the
rules that reject a nonsensical value are startup rules.

**Deliberately independent of `server.max_body_bytes`, and no startup check
relates the two.** Each routing surface carries exactly one body limit applied at
its own mounting, so neither setting is a ceiling on the other — a rule that
tied them would be describing a shape this router does not have (§16).

Whoever raises it does the arithmetic in `validate_upload` first: an accepted
upload is held in memory in full while it is sniffed and written, so peak upload
memory is this value times the number of uploads in flight.

## `pub struct AuthSettings`

`Debug` is written by hand below rather than derived, so `jwt_secret` — the HS256
signing key — cannot reach a log line that formats `Settings` (security.md §1). It
is treated exactly as `DatabaseSettings.url` is: environment-only, no committed
default, redacted in `Debug`, and never quoted in a validation message. Everything
else here is a non-secret cost or claim parameter, safe to print and to commit.

### `pub otp_ttl_secs: u32,`

`u32` rather than the `u64` the neighbouring `*_ttl_secs` fields use, deliberately:
this belongs to the family of reset thresholds below, which are counts, and the
repository primitive that consumes the pair already takes `u32`
(`Repository::charge_attempt_and_consume_match`). A code lifetime that needed 64 bits
would be 136 years.

### `pub otp_max_attempts: u32,`

The code's **length and alphabet are deliberately not settings** and must not become
ones (technical-spec §5). Six digits is a constant in the generator, so making either
configurable would be configuration for a value that never changes — and, worse, it
would let one environment's toml weaken the arithmetic §12 rests on: 10^6 codes
against five attempts per code and three codes per recipient per hour is what makes a
six-digit secret defensible, and a four-digit alphabet set in a single file would cut
that by two orders of magnitude with nothing to notice it. If the length or the
alphabet ever has to change, change the constant, in a commit that redoes §12's
arithmetic — do not add a field here.

### `pub rate_per_recipient_window_secs: u64,`

`u64`, matching `rate_per_account_window_secs` and `rate_per_source_window_secs` — the
two fields this is the third of, and the type the rate limiter's shared window helper
takes. The reset thresholds above are `u32` for reasons of their own; a window is not
one of them.

### `pub backoff_source_failure_window_secs: u64,`

**Its own setting rather than a reuse of `rate_per_source_window_secs`, which it
happens to equal today** (technical-spec §8). The hidden coupling — "the source
failure window is whatever the source attempt window is" — breaks silently the first
time somebody tunes one of them, and the two bound different things: one how many
requests are admitted, the other how concentrated the failures have to be to count.

`u64` like `rate_per_source_window_secs`, and for the same reason: it is handed to the
counter store as a key expiry.

### `pub backoff_account_failure_window_secs: u64,`

Its own setting rather than a reuse of `rate_per_account_window_secs`, on the same
argument (technical-spec §8) — the coupling is invisible and breaks the first time
somebody tunes one of them.

## `pub struct RealtimeSettings`

**Three fields, and deliberately only three** (§9.2). The missed-beat count before a
connection is reaped, the outbound queue depth, and the largest inbound frame are
constants in `src/utilities/realtime/` instead: nothing about a deployment changes the right
answer for any of them, and a configuration key for a value nobody tunes is a key
somebody eventually sets wrong. The three here are settings because a deployment
genuinely has a reason to change them — the idle timeout of the proxy in front,
the expected number of clients per person, the orchestrator's kill grace.

No secret, so `Debug` is derived: three numbers are safe to log, unlike a URL or a
password. Nothing here belongs in `.env.example` either.

### `pub heartbeat_interval_secs: u64,`

The probe is the only thing that finds a half-open socket: a peer that vanished
without a close frame is indistinguishable from an idle one from this side, and
its registry entry holds a slot against the cap below until something notices
(§9.1). A connection is reaped after this interval times one more than the
missed-beat constant — about 90 seconds at the default 30.

**Deliberately not validated against `server.request_timeout_secs`, and no
startup check relates the two.** That timeout bounds an HTTP request, and an
upgraded socket is not one, so a rule tying them would describe a relationship
that does not exist. The relationship that *does* matter is with the idle
timeout of whatever intermediary sits in front of this process — typically 60
seconds — and that is not knowable from inside the process, so it is a comment
in `config/default.toml` and an operator's job rather than a boot rule (§15).

It also interacts with `max_connections_per_user`; that field says how.

### `pub max_connections_per_user: u32,`

**It interacts with `heartbeat_interval_secs`, and eroding the headroom between
them is silent** (§19 risk 6). A client on a bad network drops without a close
frame and reconnects; each dead entry keeps its cap slot until the heartbeat
reaps it. Eight slots against a ~90-second reap is headroom for exactly that.
Lowering the cap, or raising the interval, takes the headroom away with nothing
to notice it but people on flaky connections who cannot reconnect. Change one and
redo the arithmetic on the other.

### `pub shutdown_grace_secs: u64,`

Long enough to write a close frame to every socket, short enough that the
orchestrator's kill timeout is not the thing that ends the process (§9.2).

## `pub struct WorkerSettings`

**Ten fields against realtime's three, and the difference is not appetite.** Six are
numbers whose right answer belongs to whoever runs this service rather than to this
repository — the budget of pick-ups, the two delays that shape it, how often the queue is
looked at, how often the sweep runs, and how long a settled row is kept. Two are the
pair only a *deployment* can answer, because only a deployment knows how slow its relay
is: the send timeout and the lease that has to outlive it. One is the reference
architecture's own switch (`IsEnabled`, in `HappyCompany/Utilities/Workflows/`), kept
because a legal hold has to be able to stop deletion. The last is the shutdown grace.

**Two things are deliberately not here.** The sweep's batch size is a constant in the
worker rather than a key: nothing about a deployment changes the right answer for it,
and a key nobody tunes is a key somebody eventually sets wrong. And there is no switch
for *delivery* — `tests/common/mod.rs` already records why a flag that can silently
swallow every message is not a thing this codebase ships. If background work ever has to
run somewhere other than the API instances, that is a `worker` subcommand: a process,
not a flag (§18.12).

No secret, so `Debug` is derived: nine numbers and a boolean are safe to log, unlike a
URL or a password (security.md §1). Nothing here belongs in `.env.example` either.

### `pub poll_interval_secs: u64,`

It is the healthy-path delay between a password reset committing and its notice
being handed to the relay, which is what keeps the shipped user story's "within
seconds" true. What lowering it costs is one indexed read per interval per instance,
against a partial index that is normally empty (§18.2).

Zero does not mean "poll continuously": it is the period of a
`tokio::time::interval`, which panics on a zero period, so the worker's first tick
would take the process down rather than speed it up.

### `pub send_timeout_secs: u64,`

`SmtpSettings` carries no timeout of its own, so this is the only thing bounding a
send: without it a relay that accepts a connection and then says nothing parks the
worker for as long as it likes, and the lease below becomes a fiction. Zero does not
mean "no limit" — it is a deadline that has already passed, so every send is
abandoned before it is attempted and every notice retries until it is buried unsent.

**It is half of a pair. `lease_secs` says how the two interact and why the boot check
between them exists.**

### `pub lease_secs: u64,`

**READ THIS BEFORE CHANGING EITHER NUMBER.** There is no `claimed_by`, no heartbeat
and no reaper for a stuck claim: crash recovery is the *absence* of a write, so a row
becomes deliverable again by itself the moment its lease passes (§5). A lease that a
legal send can outlive is therefore not a tight lease, it is a scheduled duplicate —
a second copy of the notice, sent by whoever claims the row next while the first send
is still in flight, and nothing about the configuration that produced it looks wrong
in a toml. The boot check is the only thing between the two.

The default is four times the send timeout rather than barely above it, and the
margin is doing three jobs: the account read that resolves the recipient, the settle
that records the outcome, and whatever the instances' clocks disagree by — the lease
is judged on the application's clock, not the database's (§5).

### `pub max_attempts: u32,`

Attempts are counted at the claim, in the database, before any send is tried, so a
message that kills the process it was claimed by spends budget each time it does —
that is what stops a poisoned row from crash-looping forever, and it is why a buried
row's `attempts` is a pick-up count and not a send count: the message reached the
relay that many times **or fewer**. With the committed numbers the budget spans a
little over 24 hours, which is the longest relay outage the system rides out without
a human: a night and most of the day after (§18.1). Exhausting it buries the
message and never deletes it, so a budget set too low costs an operator a re-queue
statement rather than an account holder a notice.

### `pub retry_base_secs: u64,`

Validated non-zero: a zero base makes every computed delay zero, so a failing message
is retried as fast as the poll allows and the whole budget above is spent in the time
it takes to make `max_attempts` connections — the retry configuration would then be
fully populated and doing nothing.

### `pub retry_max_secs: u64,`

The rule of thumb it buys somebody reading a queue during an incident: with the
committed numbers, eight attempts cover the first hour and every attempt after that
buys one more hour.

### `pub sweep_enabled: bool,`

It governs deletion and nothing else. The count of undeliverable messages is logged
on every sweep tick whether or not the deletions run, so switching this off makes the
service forget nothing and hide nothing — which is what it is for: a legal hold or a
forensic freeze, where the irreversible half of this component is the half that has
to stop (§9).

**There is no matching switch for delivery, and one must not be added here.** See the
type's doc for why.

### `pub sweep_interval_secs: u64,`

An hour, against a poll interval of seconds, because the two loops answer different
questions — one is a latency the person who reset their password feels, the other is
a table that must not grow forever. They are two intervals rather than one loop with
a counter so that changing either is one number (§9).

### `pub retention_days: u32,`

**Never deleted at any age, whatever this says:** a message still waiting to be sent,
and a message that was never delivered. The second is the only record that a security
notice failed to reach somebody, and a sweep that tidied it away would be a deletion
with extra steps (§8.3).

### `pub shutdown_grace_secs: u64,`

**Deliberately separate from `realtime.shutdown_grace_secs`, and no startup check
relates the two.** The socket drain and the worker are awaited concurrently, so the
process's shutdown is the longer of the two rather than their sum. What each has to
stay under is the orchestrator's termination grace, which is not knowable from in
here — it is a comment in the committed tomls and an operator's job rather than a
boot rule.

A message abandoned at this deadline is not lost: nothing was written, so its lease
expires and a later pass sends it again. That is the same recovery path a crash
takes, which is why it is a path that gets exercised rather than one that waits for a
disaster (§10).

## `pub struct RateLimitSettings`

**A block of its own rather than two more fields on `[auth]`.** The credential
thresholds stay where they are, with the names they have: an operator reading
`APP__AUTH__…` reads "credentials", and a limit on anonymous reads is not one. Moving
them here instead would be worse than misnaming — the config crate does not deny
unknown fields, so every `APP__AUTH__RATE_*` already set in a deployment would be
silently ignored and the default used, and the limiter would run on numbers nobody
chose. Both field names below carry their dimension (`public_read_*`), so a second
non-credential limit is a new pair of keys here rather than a rename of these.

**There is deliberately no enable/disable flag, and one must not be added.** The
budget is the knob, for the reason `config/default.toml` gives about the credential
limiter: a boolean is the shape of thing that is switched off in staging and copied
into production, and it is invisible in a configuration review in a way that a raised
threshold is not.

No secret, so `Debug` is derived: two numbers are safe to log, unlike a URL or a
password (security.md §1). Nothing here belongs in `.env.example` either.

### `pub public_read_max_requests: u32,`

**Where 600 comes from (§5).** An SPA cold load is one `languages`, one
`resources/{lang}` and one `lookups/{type}` per dropdown on the first screen —
three to six reads; a language switch is one more, the registration form two to
four more. Six reads per cold load against a hundred cold loads a minute is 600:
an office behind one NAT address can all open the application inside one minute
and nobody sees a 429. Against the exposure: one address can then force at most
600 cache misses a minute — ten indexed queries a second — where today it can
force as many as it can send.

One flat counter for the three routes rather than one each (D33): the asset behind
them is the same one, database time spent on an unauthenticated request, and a
caller who can spend the budget on one of them can spend it on each.

Zero is refused at boot because it is neither "refuse nothing" nor a way to switch
the limit off: the first request of every window is already over budget, so every
read from every source is refused and the sign-in screen has no strings to show.

### `pub public_read_window_secs: u64,`

**Short on purpose (§5).** This counter is flat — no escalation, no penalty key —
so its window *is* its whole penalty. At 900 seconds, the credential limiter's
window, a tripped address would show a wordless login screen to everybody behind
it for fifteen minutes; at 60, for at most a minute. The credential limiter wants
a long window because a long window is the brute-force margin. This one wants a
short window because its refusal is a cost, not a defence.

**The blast radius is a shared address (§7).** The key is the client address: the
peer, or what a proxy listed in `server.trusted_proxies` forwards for it, and for
IPv6 the /64 it is in. So one office is one address is one bucket, and everybody
behind it spends this budget together. That is stated rather than solved: both
numbers here are sized for it.

Zero is refused at boot: a zero-second window is a counter key that expires as it
is created, so the budget never accrues, no request is ever over it, and the limit
is silently off while the configuration says it is on.

## `pub struct DocsSettings`

**One boolean, and it is the whole block.** Two routes read it: `GET /openapi.json`,
the document generated from the handlers and the DTOs, and — only if a human narrows
D10 to admit one self-contained page — `GET /docs`, which **is not built**. Nothing
reads this field yet; the route that does arrives with the commit that mounts it.

`config/default.toml` says `true`; `config/production.toml` states `false` in full
rather than inheriting it (D12), so a deploy meets the value in the file it reads
instead of inferring it from an absence. A staging deployment inherits `true`, on
purpose. `APP__DOCS__ENABLED` overrides either, which is what makes turning the
document on for one environment a restart rather than a rebuild.

**Off is a 404 from a route that is still mounted.** Both routes are mounted under
every value of this setting, and `false` makes each handler answer
`AppError::NotFound` — the fallback's own envelope, produced by construction rather
than imitated. The request is charged a unit of the public-read budget first: the
limiter is a `route_layer` and runs before the handler, which is D72's behaviour for
every public read and not a new one. So an operator who expected `false` to remove the
path finds it in every route census, answering 404, having spent budget.

**Public or off, never by role.** A browser navigation carries no `Authorization`
header and there is no mechanism for it to, and the only browser-native credential is
the cookie D23 forbids with its reason — so a role gate would gate the JSON for tools
and leave a page broken, or gate nothing.

**A block of its own rather than a field on `[server]`**, which holds the listener —
bind address, port, body cap, request timeout — and would otherwise gain its first
setting that is not about the listener. `[rate_limit]` was given its own block for the
same reason (D73). The name covers both routes and a future `server_url` without a
rename.

**A setting rather than `env == production`**: deriving "off" from the environment
would be one line and no block, and would leave a production-like staging unable to
opt in without lying about its `env` — which keys the log format and every other
environment-shaped behaviour. And a setting rather than a cargo feature, which would
ship production a binary CI never tested.

**This is not the boolean D73 refuses.** That rule is about a *limit* switched off in
staging and copied into production invisibly. Here `false` is the production state,
stated in the production file, and the question a configuration review asks is the
opposite one: did somebody turn the document **on**?

No validator beyond deserialization: the only invalid value for a boolean is a
non-boolean, and the loader refuses that at boot with its own message. No secret, so
`Debug` is derived — one boolean is safe to log, unlike a URL or a password
(security.md §1).

## `impl fmt::Debug for DatabaseSettings`

Written out rather than derived on purpose: `Settings` derives `Debug`, so a
derived impl here would put the database password into the first log line that
formats the whole configuration (security.md §1).

## `impl fmt::Debug for RedisSettings`

Written out rather than derived on purpose, for the same reason as
`DatabaseSettings`: the URL may carry a password, and `Settings` derives `Debug`, so
a derived impl here would put that password into the first log line that formats the
whole configuration (security.md §1).

## `impl fmt::Debug for SmtpSettings`

Written out rather than derived on purpose, for the same reason as
`DatabaseSettings`: `password` is a secret, and `Settings` derives `Debug`, so a
derived impl here would put it into the first log line that formats the whole
configuration (security.md §1).

## `impl fmt::Debug for SmsSettings`

Written out rather than derived on purpose, for the same reason as `SmtpSettings`:
`auth_token` is a secret, and `Settings` derives `Debug`, so a derived impl here
would put it into the first log line that formats the whole configuration
(security.md §1, criterion 15). `account_sid` stays visible — it identifies the
account rather than authenticating to it — as `smtp.username` does beside
`smtp.password`.

## `fn de_phone_string<'de, D>(deserializer: D) -> Result<String, D::Error>`

`load` builds `config::Environment` with `try_parsing(true)` — it has to, or
`APP__SERVER__PORT` never deserializes as a `u16`. That parse tries `i64` before it
gives up and keeps the string, and `i64::from_str` **accepts a leading `+`**: so
`APP__SMS__FROM_NUMBER=+15550100` reaches serde as the integer `15550100`, and a
plain `String` field would take it as `"15550100"` with the sign gone. Every E.164
number is a `+` followed by digits, so this is not an edge case — *every* override
of this setting through the environment would be mangled, and `validate_sms` would
then tell an operator that the correct number they typed is not E.164.

The `+` is put back rather than the integer rejected, and that is lossless in the
direction that matters: E.164 forbids a leading zero, so digits that survived the
parse are the digits that were typed. A negative number keeps its sign, becomes
`+-155`, and is rejected by `PhoneNumber::parse` like any other malformed value.

Nothing here validates — `validate_sms` does that, at boot, in one place.

## `impl fmt::Debug for AuthSettings`

Written out rather than derived on purpose, for the same reason as
`DatabaseSettings`: `jwt_secret` is the HS256 signing key, and `Settings` derives
`Debug`, so a derived impl here would put it into the first log line that formats
the whole configuration (security.md §1). The Argon2 costs, claims, TTLs, and
rate-limit thresholds are not secrets and stay visible.

## `impl Settings`

### `pub fn load() -> Result<Self, ConfigError>`

`RUN_ENV` selects the per-environment file and defaults to `development`. A
missing per-environment file is not an error; a malformed one is.

> `let env_source = config::Environment::with_prefix("APP")`

try_parsing turns "8080" into a number and "a,b" into a list. Without it
every environment variable stays a string and APP__SERVER__PORT fails to
deserialize as u16 — which is the documented way to set the port.

Only the keys named with `with_list_parse_key` are split on the comma:
`cors.allowed_origins` and `server.trusted_proxies`. The split does not trim, and
an empty variable is one empty entry rather than no entries, which is why a blank
`APP__SERVER__TRUSTED_PROXIES` refuses the boot (see `trusted_proxies` above).

### `fn validate(&self) -> Result<(), ConfigError>`

A wildcard CORS origin is the one that matters: it is harmless in
development and a vulnerability in production, which is exactly the shape of
mistake that survives review (security.md §8).

### `fn validate_database(&self) -> Result<(), ConfigError>`

No message below quotes the URL. Validation failures are printed and logged,
and the URL carries a password (security.md §1) — which is also why the first
check has to say enough on its own to send the reader to the right file.

> `if database.statement_timeout_secs == 0 {`

**Zero is refused, and does not mean "off" (D106).** Postgres reads a statement timeout
of 0 as no timeout, so a zero that slipped in would undo the bound and say nothing. Nor
has an operator a use for a server without one that a subcommand does not already serve:
`migrate` and `grant-admin` connect without it. The message names the key and says both.

> `if database.statement_timeout_secs >= self.server.request_timeout_secs {`

**So is a value not below `server.request_timeout_secs`, equal included.** A statement
allowed to outlive its request holds a connection for a client already given up on. Kept
below, a statement that began with its request is cancelled before the request's own
deadline, and the caller is answered with the database error it is and not with the
client's timeout. The message names both keys and prints both values, as the
acquire-timeout rule above it does.

**The rule compares the two keys and nothing else.** It does not add in the wait for a
connection, so a request that waited and then stuck on a statement can still reach its
own deadline before the statement reaches its. The committed 5 and 10 inside 30 leave
room for both waits, and a pair such as 5 and 29 passes this rule without leaving it.

Both come after the acquire-timeout rule, zero first, so 0 is answered by the rule that
explains it.

### `fn validate_redis(&self) -> Result<(), ConfigError>`

No message below quotes the URL, exactly as `validate_database` does not: the
URL may carry a password (security.md §1), so the empty-url message has to say
enough on its own to send the reader to the right file.

### `fn validate_smtp(&self) -> Result<(), ConfigError>`

Three rules, in this order: a blank `host`, a blank `from_address`, a zero `port`.
Blank is empty or whitespace only. Nothing else is looked at. The transport
constructs without connecting, so an empty password and an unreachable relay are
not a boot failure, and an empty `username` stays legal because a relay may take no
credentials. No message quotes the password, which is not among the fields checked
here anyway.

**Why production commits two blanks (D103).** `config/production.toml` used to
override only the port and TLS, so a production deploy that set neither variable
inherited development's `localhost` and `no-reply@example.com`, booted cleanly, and
answered 202 to a password-reset request whose mail then failed in a detached task
that nothing retries. Production now sets `host = ""` and `from_address = ""`, and
the first two rules turn the forgotten variable into a refusal at boot. There is no
production-only branch here and no comparison against a placeholder string:
`localhost` is a legitimate relay on a host that runs one. The rule is the same in
every environment, and what differs is what each layer commits. Development keeps
its defaults in `config/default.toml`, and staging, which has no committed layer,
still inherits them.

**The two messages** each name the key and the variable that sets it, and
`ConfigError::Invalid` puts `invalid configuration: ` in front:

- `smtp.host is not set. Development has a default in config/default.toml.
  Production has none and must set APP__SMTP__HOST.`
- `smtp.from_address is not set. Development has a default in config/default.toml.
  Production has none and must set APP__SMTP__FROM_ADDRESS.`

A deploy with neither variable is told about the host first, and a deploy missing
everything is told about the database first, because `validate` checks the database
and Redis before mail. `load` runs before the subcommand dispatch in `main`, so
`migrate` and `grant-admin` under production refuse exactly as the server does. A
variable set to nothing is blank as well, in any environment: `APP__SMTP__HOST=` in
a development `.env` overrides the default with an empty string and is refused,
which is why `.env.example` names both variables on commented lines.

**What this does not find.** The sender is checked for presence and is not parsed,
and the relay is not probed. A sender that is set but malformed, and a relay that
does not answer, are still found at the first send.

### `fn validate_sms(&self) -> Result<(), ConfigError>`

Every rule here fires **at boot rather than at the first send**, and that ordering
is the whole point of the function: the send is spawned and its result is logged
rather than returned (D31), so a value the client cannot use would otherwise
surface as a warning line in a task nobody is waiting on — months after the
deploy that introduced it, if the channel is quiet.

**An empty `auth_token` is deliberately accepted** and no rule below looks at it:
the field's own doc says why, and the cost of getting it wrong is that nobody can
`cargo run` without a provider account. No message quotes it either, which is free
given that it is not among the fields checked.

No message quotes `from_number` either, and that is a choice rather than an
oversight: validation failures are printed and logged, and a phone number is PII
in the same class as the addresses security.md §2 `[HARD]` names. The accepted
form is short enough to state instead, which is what an operator needs anyway.

> `let Ok(base_url) = reqwest::Url::parse(&sms.base_url) else {`

`reqwest::Url` rather than a prefix check like the database and cache rules
above: `reqwest` is already a direct dependency — it is this channel's HTTP
stack — so this costs nothing, and parsing with the *same parser the client
will use* makes the check exact instead of an approximation of one. What it
catches is a value with no scheme, a malformed authority, or an invalid port;
`Url::parse` accepts any absolute URL, including `mailto:` and `file:`, which
is why the scheme is tested separately below rather than assumed.

> `if !matches!(base_url.scheme(), "http" | "https") {`

Neither message above nor the one below repeats the configured value, and that
follows the database and cache rules rather than the numeric ones: a URL is the
one kind of setting a credential can be typed into (`https://user:token@host`),
validation failures are printed and logged, and the accepted form is short
enough to state instead. The scheme is safe to name — it is the part that was
wrong — and naming it is what tells a `mailto:` apart from a typo.

> `if PhoneNumber::parse(&sms.from_number).is_err() {`

The recipient's own function, deliberately: the sender must not be held to a
weaker standard than the people it writes to. Its `AppError::Validation` is a
*request* rejection — a 422 shape carrying a DTO field name — which says nothing
to somebody reading a boot failure, so it is discarded here and this function
raises what its siblings raise. Note the value is not trimmed first: `parse`
refuses surrounding whitespace on purpose, and trimming here would accept a
value the client then parses again and rejects.

### `fn validate_observability(&self) -> Result<(), ConfigError>`

**Empty is accepted and means export is off.** It is the committed value in every
environment. Anything else has to be the collector's scheme, host and port, and
nothing more. `src/utilities/logging/telemetry.rs` appends the traces path, so a path here would be
doubled. The field is not a secret, so a credential typed into it is refused rather
than carried: a derived `Debug` would print it, and it has no rotation entry.

No message repeats the value, for `validate_sms`'s reason: a URL is the one kind of
setting a credential can be typed into, and a refusal is printed. Messages point at
the variable, never at a toml, because no committed file may set this.

> `let url = match reqwest::Url::parse(endpoint) {`

A value with no `//` authority is refused here, before the scheme is named below.
`Url::parse` reads a forgotten `http://` as a scheme: `user:pass@host:4318` parses
with the scheme `user`, which is a username. Only a value written as
`scheme://…` gets as far as the rule that names its scheme.

### `fn validate_upload(&self) -> Result<(), ConfigError>`

Neither value is a secret, so the messages name their settings and quote their
values directly. Whether the directory can actually be created and written is a
separate boot check (storage.rs); this only rejects an empty value.

**Nothing here relates `upload.max_bytes` to `server.max_body_bytes`**, and a
check that did would be wrong rather than merely redundant: each routing surface
carries exactly one body limit at its own mounting, so neither is a ceiling on
the other (upload technical-spec §16).

> `const MAX_BYTES_CEILING: usize = 67_108_864;`

A ceiling on the cap, and **not a security control** — an operator who
genuinely needs a larger one raises this constant, in a commit somebody reads.
What it catches is the typo: a value out by an order of magnitude, or one
written in kibibytes like the Argon2 cost beside it, turns the memory *bound*
in upload technical-spec §6 into a memory *ceiling*, because an accepted upload
is held in memory in full while it is sniffed and written. It is a coarse net
and deliberately so — a mistyped 50 MiB is still accepted, because a rule tight
enough to refuse that would refuse deliberate configurations too.

The number is provisional, like the cap it bounds: the product domain is
unnamed (D8), so what is being uploaded — and therefore how large it can
reasonably be — is an open question, and both values are expected to be
revisited together rather than treated as measured.

> `const MAX_BYTES_CEILING: usize = 67_108_864;`

64 MiB

### `fn validate_auth(&self) -> Result<(), ConfigError>`

No message below quotes `jwt_secret`: it is the HS256 signing key (security.md
§1), validation failures are printed and logged, and a message that repeated the
value would put the signing key in the process's first line of output — which is
why the empty-secret message has to say enough on its own to send the reader to
the right variable. The remaining fields are non-secret costs and claims, so
their messages may name their values.

> `const MIN_JWT_SECRET_BYTES: usize = 32;`

RFC 7518 §3.2 requires an HS256 key at least as long as the 256-bit hash it
feeds — 32 bytes. A shorter key is weaker than the algorithm signing with it.

> `if auth.backoff_max_secs < auth.backoff_base_secs {`

The second cross-field rule in this function, and the counterpart of the
access/refresh ordering one above. It sits *after* the zero rules deliberately: a
ceiling of zero violates both, and the reader is better served by the message that
explains what zero means than by this one.

### `fn validate_realtime(&self) -> Result<(), ConfigError>`

Three numbers, none of them a secret, so each message names its setting and is
free to quote its value. Each says what zero would actually *do* rather than
"must be greater than 0", following the auth rules above: every one of these has
a zero that reads like "off" and is not.

**Nothing here relates `heartbeat_interval_secs` to `server.request_timeout_secs`**,
and a check that did would be wrong rather than merely redundant: that timeout
bounds an HTTP request and an upgraded socket is not one. The relationship that
matters is with the idle timeout of whatever proxy sits in front of this process,
which cannot be known from in here — it is a comment in the committed tomls
(§15).

### `fn validate_worker(&self) -> Result<(), ConfigError>`

Nine rejections for ten settings — `sweep_enabled` means both of its values honestly
— and none of them is a secret, so each message names its setting, quotes the values
where a comparison is what failed, and names the `APP__WORKER__…` variable that sets
it. Each says what the value would actually *do* rather than "must be greater than
0", following the auth and realtime rules above: every zero here reads like "off" and
is not.

**The one rule relating two settings is `lease_secs` against `send_timeout_secs`, and
it is the reason this function is worth more than its length.** A claim marks a row as
taken by pushing its next attempt to `now + lease` and in no other way, so the row
becomes deliverable again the instant that lease passes. A lease a legal send can
outlive is a second copy of the notice, scheduled by the configuration, arriving while
the first send is still in flight — and a toml that says it looks perfectly tidy.

### `fn validate_rate_limit(&self) -> Result<(), ConfigError>`

Two numbers, neither a secret, so each message names its setting and its variable
and is free to quote a value. Each says what zero would actually *do* rather than
"must be greater than 0", as the auth and worker rules above do: one zero refuses
every read, and the other switches the limit off while the configuration still
says it is on. There is no flag to check here — the budget is the only knob,
deliberately (§5).

## `mod tests;`

### `fn valid_settings() -> Settings`

> `trusted_proxies: Vec::new(),`

The committed value: nobody is trusted.

> `otlp_endpoint: String::new(),`

The committed value: export off.

> `auth_token: String::new(),`

Empty, which is the *accepted* state (criterion 26) and therefore the
right baseline: the tests that care set it, and the one that asserts
the acceptance does not have to undo a fixture first.

> `worker: WorkerSettings {`

The committed defaults, so that every rejection test below starts from a
configuration the shipped tomls would produce.

> `rate_limit: RateLimitSettings {`

The committed defaults, for the same reason the worker block above states.

> `docs: DocsSettings { enabled: true },`

The committed development default. `validate` has no rule about it — a
boolean has no invalid value except a non-boolean, which never reaches
here — so no test below changes this field to be rejected.

### `fn rejection_message(settings: &Settings) -> String`

Every rule in `validate` returns the same `ConfigError::Invalid` variant, so
the message is the only thing that distinguishes which rule fired. The variant
is asserted here, once; each caller then asserts on the setting its own rule
names, which is what stops a test from passing because a *different* rule
rejected the configuration.

### `fn a_postgresql_scheme_url_is_accepted()`

> `let mut settings = valid_settings();`

`postgresql://` does not start with `postgres://` — the second branch of the
scheme check is load-bearing, not a convenience.

### `fn the_scheme_rejection_message_never_repeats_the_url()`

> `let mut settings = valid_settings();`

security.md §1: validation failures are printed and logged, and this is the
one rule whose input is a populated connection string. A message that quotes
the value it rejected puts the database password in the process's first line
of output.

### `fn the_redis_scheme_rejection_message_never_repeats_the_url()`

> `let mut settings = valid_settings();`

security.md §1, the cache-url analogue of the database scheme rule: the redis
url may carry a password (`redis://:pw@host`), validation failures are printed
and logged, and a message that quotes the value it rejected would put that
password in the process's first line of output.

### `fn a_zero_statement_timeout_is_rejected()`

> `settings.database.statement_timeout_secs = 0;`

Resource-bounds criterion 15, the first half. Zero is what Postgres reads as no timeout
(D106). Without the rule this configuration validates: 0 is below the request timeout, so
the comparison after it does not fire.

### `fn a_statement_timeout_equal_to_or_above_the_request_timeout_is_rejected()`

> `for (shape, statement_timeout_secs) in [("equal to", 30), ("above", 31)] {`

Criterion 15, the second half. Equal is the case that pins the rule as "not below" rather
than "above". Each case asserts on both key names, and only this rule's message carries
both: the zero rule names the statement timeout alone, and the acquire-timeout rule names
its own key.

### `fn a_wildcard_cors_origin_is_rejected_in_production()`

> `let mut settings = valid_settings();`

security.md §8: harmless in development, a vulnerability in production —
which is exactly the shape of mistake that survives review.

### `fn an_upload_max_bytes_above_the_sanity_ceiling_is_rejected()`

> `let mut settings = valid_settings();`

One byte over 64 MiB, so this pins the boundary rather than merely being large.
The mistake the rule is for is grosser than this — a value out by an order of
magnitude, or one written in kibibytes as the Argon2 cost beside it is — and an
accepted upload is held in memory in full, so a cap that big is a per-request
memory ceiling rather than a bound (upload technical-spec §6, §16).

### `fn an_upload_max_bytes_at_the_sanity_ceiling_is_accepted()`

> `let mut settings = valid_settings();`

The ceiling is inclusive, and which side of it 64 MiB falls on is the whole
content of the rule — the same reason the backoff ceiling has a boundary test.

### `fn the_upload_cap_is_not_related_to_the_server_body_limit()`

> `let mut settings = valid_settings();`

upload technical-spec §16, asserted rather than left as an absence: each routing
surface carries exactly one body limit at its own mounting, so an upload cap far
above `server.max_body_bytes` is a valid configuration and not a boot failure.
A future cross-field check would fail here, which is where it should be argued.

### `fn a_blank_mail_sender_is_rejected()`

> `for blank in ["", "   \t "] {`

Criterion 17 at the rule itself, on the baseline every other rejection test edits.
Empty and whitespace-only are both blank, and each failure names the value it was
given. The variable is asserted as well as the key because of who reads this
message: an operator whose production boot was just refused, and the variable is
what they have to set (D103). The host rule has no test of this kind. It is pinned
through `load`, by `production_refuses_to_boot_without_a_mail_host`.

### `fn an_absent_sms_base_url_is_rejected()`

--- `[sms]` (outbound-notifications technical-spec §12) ----------------------

Criterion 25 is the three rejections; criterion 26 is the acceptance below them,
and it is the one that matters most in daily use: get it wrong and nobody can
`cargo run` without a provider account.

### `fn a_sms_base_url_without_a_scheme_is_rejected()`

> `let mut settings = valid_settings();`

The whole point of parsing at boot rather than at the first send: this value
looks like an address to a person and is not a URL to the client, and the send
that would discover it is spawned, so its failure is a log line nobody awaits.

### `fn a_non_http_sms_base_url_scheme_is_rejected()`

> `let mut settings = valid_settings();`

An absolute URL that the URL parser is perfectly happy with and the client
cannot send an HTTP request to. This is why the scheme is checked separately
rather than assumed from a successful parse.

### `fn a_local_mock_server_url_is_accepted()`

> `let mut settings = valid_settings();`

§10: `base_url` is a setting at all so that a test can point the client at a
mock server, so the shape a mock server has — plain http, a loopback host, an
ephemeral port — has to validate. If this fails, the setting does not do the one
job it exists for.

### `fn the_sms_base_url_rejection_message_never_repeats_the_url()`

> `let mut settings = valid_settings();`

The database and cache rules' discipline, applied for the same reason: a URL is
the one setting somebody can type a credential into, and validation failures are
printed and logged. The port here is out of range, so the value fails to parse
while still carrying the token.

### `fn a_zero_sms_timeout_is_rejected()`

> `let mut settings = valid_settings();`

A zero timeout is not a timeout: it is the total deadline the client is built
with, so every send is abandoned before it is made — silently, because the send
is detached.

### `fn a_sms_from_number_that_is_not_e164_is_rejected()`

> `for raw in [`

One rejection per shape `PhoneNumber` refuses, driven through configuration
rather than through the type, because what is under test here is that the boot
check runs at all — a `from_number` nobody validates is a provider rejection
discovered months later on a path whose failures are only logged.

### `fn the_sms_from_number_rejection_message_never_repeats_the_number()`

> `let mut settings = valid_settings();`

A phone number is personal data in the same class as an address (security.md §2
`[HARD]`), and a boot failure is printed and logged. The accepted form is stated
in the message instead, which is what an operator needs in order to act.

### `fn an_empty_sms_auth_token_is_accepted()`

> `let mut settings = valid_settings();`

Criterion 26, and the SMTP password's precedent exactly. Development runs
against a mock and nothing calls this channel, so a credential-less startup
failure would mean every developer needs a provider account before `cargo run`
works. The `is_empty` assertion is not decoration: it is what proves the
acceptance was of an *empty* token rather than of the baseline's value.

### `fn a_populated_sms_auth_token_is_accepted_too()`

> `let mut settings = valid_settings();`

The other half of the acceptance: no rule looks at the token's shape, length, or
alphabet, because no provider is chosen and inventing a format check would be
guessing at one.

### `fn debug_formatting_settings_never_prints_the_database_url()`

> `let settings = valid_settings();`

security.md §1. `Settings` derives Debug, so anything that formats the whole
configuration — one `tracing::info!` in main.rs — would otherwise put the
database password in a log line. This is the test that fails if the
hand-written Debug on DatabaseSettings is ever replaced with a derive.

### `fn debug_formatting_database_settings_keeps_every_other_field()`

> `let settings = valid_settings();`

Redaction is not allowed to cost the diagnostics it sits next to.

### `fn debug_formatting_settings_never_prints_the_cache_url_or_the_mail_password()`

> `let mut settings = valid_settings();`

security.md §1, the database-url guard extended to the two secrets this slice
adds. `Settings` derives Debug, so one `tracing::info!` in main.rs that formats
the whole configuration would otherwise print the cache URL (which may carry a
password) and the SMTP password. This is the test that fails if either
hand-written Debug — on RedisSettings or SmtpSettings — is replaced with a derive.

### `fn debug_formatting_smtp_settings_redacts_the_password_and_keeps_every_other_field()`

> `let mut settings = valid_settings();`

Redaction is not allowed to cost the diagnostics it sits next to: the password
value is gone, every operational field stays.

### `fn debug_formatting_settings_never_prints_the_sms_auth_token()`

> `let mut settings = valid_settings();`

Criterion 15, and it is asserted over the **whole** settings structure rather
than over `SmsSettings` alone because that is where the leak would happen:
`Settings` derives Debug, so one `tracing::info!` in main.rs that formats the
configuration would print the token if the hand-written impl below were ever
replaced by a derive. The assertion is against the token *value* set here, so
weakening the redaction fails this test and rewording it does not.

> `assert_eq!(settings.sms.auth_token, SECRET_SMS_TOKEN);`

The value is still reachable deliberately — a redaction that also hid it from
the client that needs it would pass the assertion above for the wrong reason.

### `fn debug_formatting_sms_settings_redacts_the_token_and_keeps_every_other_field()`

> `let mut settings = valid_settings();`

Redaction is not allowed to cost the diagnostics it sits next to: the token is
gone, and every operational field — including `account_sid`, which identifies
the account rather than authenticating to it — stays.

### `fn debug_formatting_settings_never_prints_the_jwt_secret()`

> `let settings = valid_settings();`

security.md §1, the database-url guard applied to the signing key this slice
adds. `Settings` derives Debug, so one `tracing::info!` in main.rs that formats
the whole configuration would otherwise print the HS256 secret. This is the
test that fails if the hand-written Debug on AuthSettings is replaced with a
derive.

### `fn debug_formatting_auth_settings_redacts_the_secret_and_keeps_every_other_field()`

> `let settings = valid_settings();`

Redaction is not allowed to cost the diagnostics it sits next to: the secret
value is gone, every non-secret cost, claim, and threshold stays.

### `fn a_too_short_jwt_secret_is_rejected()`

> `settings.auth.jwt_secret = "too-short".to_owned();`

Non-empty, so it clears the empty check, but under the 32-byte HS256 floor.

### `fn the_short_secret_rejection_message_never_repeats_the_secret()`

> `let mut settings = valid_settings();`

security.md §1: validation failures are printed and logged, and this rule's
input is a populated signing key. A message that quotes the value it rejected
would put the HS256 secret in the process's first line of output. The value is
31 bytes — one under the floor — so the length rule fires, not the empty one.

> `let under_floor = "value-that-is-31-bytes-long-abc";`

Held in a local, not inlined on the `jwt_secret =` line, so the commit-time
secret scanner does not read a quoted secret-shaped literal next to the field
name (it is a test-only fake). The assertion below reads the field back, so
the value only has to be non-empty and under the 32-byte floor.

### `fn a_zero_password_reset_min_duration_is_rejected()`

> `let mut settings = valid_settings();`

technical-spec §9: the floor is the whole mechanism that makes a registered and an
unregistered address indistinguishable in time, so a zero value is not "the floor
turned off", it is the enumeration oracle turned back on.

### `fn a_zero_backoff_source_failure_threshold_is_rejected()`

> `let mut settings = valid_settings();`

escalating-backoff technical-spec §8: zero is not "escalate off", it is "escalate on
the first failure" — which delays every person behind a shared address the first
time any one of them mistypes.

### `fn a_zero_backoff_account_failure_threshold_is_rejected()`

> `let mut settings = valid_settings();`

technical-spec §8, §19: the account dimension escalates, so its threshold at zero
means an account is delayed by its owner's first typo — the cost this dimension is
most careful about is exactly the one zero makes unbounded in frequency.

### `fn a_zero_backoff_base_is_rejected()`

> `let mut settings = valid_settings();`

A zero first delay is no delay, which leaves security.md §9's third bullet exactly
as unmet as it was before the mechanism existed.

### `fn a_zero_backoff_max_is_rejected()`

> `let mut settings = valid_settings();`

A zero ceiling clamps every computed delay to nothing, disabling the mechanism while
leaving the rest of its configuration in place.

> `assert!(`

A zero ceiling is also below the (non-zero) base, so it breaks the cross-field rule
too. Naming `backoff_base_secs` is what that rule's message does and this one's does
not, so its absence is what proves the zero rule is the one that fired — the reader
gets the message that explains zero, not the one that explains ordering.

### `fn a_zero_backoff_generation_ttl_is_rejected()`

> `let mut settings = valid_settings();`

A zero TTL expires the escalation step as it is written, so nothing ever escalates
past the first, shortest delay however long the failures continue.

### `fn a_backoff_ceiling_below_the_base_is_rejected()`

> `let mut settings = valid_settings();`

The cross-field rule, and the reason it exists: this is legal arithmetic rather than
an error — every delay is clamped to the ceiling — so it flattens the escalation to
one constant delay that never grows, which looks exactly like the feature working.

### `fn a_backoff_ceiling_equal_to_the_base_is_accepted()`

> `let mut settings = valid_settings();`

The boundary is `>=`, not `>`: a ceiling equal to the base is a deliberate "one
delay, no doubling" configuration, which is weaker than the default but coherent —
unlike a ceiling below the base, which silently means the same thing while reading
as though it meant something else.

### `fn a_zero_realtime_heartbeat_interval_is_rejected()`

> `let mut settings = valid_settings();`

A zero interval is not "no heartbeat": the probe that exists to find a half-open
socket would fire without pause against every live one instead.

### `fn a_zero_realtime_connection_cap_is_rejected()`

> `let mut settings = valid_settings();`

A zero cap refuses every upgrade, so push would be configured, running, and
unreachable — which is a typo rather than a way to switch the feature off.

### `fn a_zero_realtime_shutdown_grace_is_rejected()`

> `let mut settings = valid_settings();`

A zero grace is not a grace: no close frame could be written at all, so every
client would read an orderly shutdown as a crash.

### `fn a_zero_worker_poll_interval_is_rejected()`

> `let mut settings = valid_settings();`

A zero interval is not "poll continuously": it is a timer period, and a zero
period panics, so the first tick would end the process rather than hurry it.

### `fn a_zero_worker_send_timeout_is_rejected()`

> `let mut settings = valid_settings();`

A zero timeout is a deadline that has already passed, so every handoff to the
relay is abandoned before it is attempted and every notice is buried unsent.

### `fn a_worker_lease_no_longer_than_the_send_timeout_is_rejected()`

> `let mut settings = valid_settings();`

The rule this section exists for. A claim marks a message taken by pushing its
next attempt to now + the lease and in no other way, so a lease a legal send can
outlive is a second copy of the notice, scheduled by the configuration.

Equal, not shorter: the boundary is the case a plausible edit produces.

### `fn a_worker_lease_one_second_longer_than_the_send_timeout_is_accepted()`

> `let mut settings = valid_settings();`

"Strictly greater" is the floor the boot check enforces, and the committed
four-times margin is advice on top of it — the check must not quietly become the
advice. This is the other side of the boundary above.

### `fn a_zero_worker_retry_budget_is_rejected()`

> `let mut settings = valid_settings();`

A zero budget buries every notice unsent on its first claim — this component's
own failure mode, configured on.

### `fn a_zero_worker_retry_base_delay_is_rejected()`

> `let mut settings = valid_settings();`

The base is also the first delay, so zero makes every computed delay zero and the
whole attempt budget is spent as fast as connections can be made.

### `fn a_worker_delay_ceiling_below_the_base_is_rejected()`

> `let mut settings = valid_settings();`

A ceiling below the base clamps the *first* delay, so what reads like a cap is a
shorter base and the outage the budget rides out is quietly shortened.

### `fn a_worker_delay_ceiling_equal_to_the_base_is_accepted()`

> `let mut settings = valid_settings();`

"At or above", not "above": a flat retry schedule is a deliberate configuration —
every attempt one base delay apart — and not a mistake to refuse at boot.

### `fn a_zero_worker_sweep_interval_is_rejected()`

> `let mut settings = valid_settings();`

The second timer period, refused for the first one's reason. Switching the sweep
off is `sweep_enabled = false`, which stops the deletions and keeps the loop.

### `fn a_zero_worker_retention_window_is_rejected()`

> `let mut settings = valid_settings();`

A zero window makes a settled row eligible for deletion the instant it is
written, so the sweep deletes the evidence as it is recorded.

### `fn a_zero_worker_shutdown_grace_is_rejected()`

> `let mut settings = valid_settings();`

A zero grace is not a grace: a send already handed to the relay is abandoned
without its outcome recorded, on every deploy, so the notice goes twice.

### `fn a_disabled_worker_sweep_is_accepted()`

> `let mut settings = valid_settings();`

The one worker setting with no rule, asserted rather than assumed: `false` is a
legal hold or a forensic freeze, not a misconfiguration, and it must not acquire
a rejection by somebody pattern-matching the nine above.

### `fn a_zero_public_read_budget_is_rejected()`

> `let mut settings = valid_settings();`

Not "do not limit": the first request of every window is already over budget, so
every public catalogue read from every source is refused.

### `fn a_zero_public_read_window_is_rejected()`

> `let mut settings = valid_settings();`

A zero-second window is a counter key that expires as it is created, so the
budget never accrues and the limit is silently off while the configuration says
it is on — the one failure here that nothing else would surface.

### `fn the_otlp_endpoint_accepts_only_a_base_address_and_never_repeats_a_refused_one()`

> `let refused = [`

Criterion 5. Each refused value carries `sentinel` where a credential or a hostname
sits, so a message that echoed any part of the value would fail the second
assertion. The scheme is named by design, so in that row the sentinel is in the
host. The third column is a phrase only the intended rule uses, so a row cannot
pass because a different rule refused it.

### `fn no_committed_configuration_file_sets_the_database_url()`

> `for run_env in ["development", "staging", "production"] {`

security.md §1: a "development-only" default is the shape of thing that gets
copied into a staging deployment. The url is environment-only, and this is
the assertion that keeps it that way.

### `fn no_committed_configuration_file_sets_a_cache_url_or_a_mail_password()`

> `for run_env in ["development", "staging", "production"] {`

security.md §1, the database-url invariant applied to the two secrets this slice
adds: the cache url may carry a password and the SMTP password is one outright,
so both are environment-only and no committed file may hold a default. A
"development-only" default is the shape of thing that reaches a staging deploy.

### `fn no_committed_configuration_file_sets_the_sms_auth_token()`

> `for run_env in ["development", "staging", "production"] {`

security.md §1 and criterion 17, the SMTP-password invariant applied to the
other channel's credential: it is a secret outright, so it is environment-only
and no committed file may hold a default — not even a "development-only" one,
which is the shape of thing that reaches a staging deploy.

### `fn no_committed_configuration_file_sets_the_otlp_endpoint()`

> `for run_env in ["development", "staging", "production"] {`

Criterion 6. The endpoint is not a secret, but empty is off, and D82's cold-start
rig and every test that spawns the binary rely on export being off unless the test
sets the endpoint for itself. A committed value would turn export on in all of them
without any of them asking for it.

### `fn no_committed_configuration_file_lists_a_trusted_proxy()`

> `for run_env in ["development", "staging", "production"] {`

The default D101 rests on: with nothing set, nobody is trusted and
`X-Forwarded-For` is never read. An address on the list is a peer whose word about
the client is believed, and which peers those are is a fact about one deployment,
so it arrives as `APP__SERVER__TRUSTED_PROXIES`. A committed entry would be trusted
by every environment that inherits the file, including the ones with no proxy in
front of them, where that address is whoever happens to hold it.

### `fn every_committed_environment_carries_a_usable_sms_section()`

> `for run_env in ["development", "staging", "production"] {`

Two claims at once. First, every environment resolves an `[sms]` section that
passes its own validation — production states the section in full rather than
inheriting it, so a missing key surfaces here instead of as a boot failure in
the one environment nobody runs locally.

Second, and the reason the endpoint is asserted rather than merely present: no
provider is chosen and no account exists (§21.2, amended 2026-08-03), so the
committed endpoint is deliberately in the reserved never-resolvable TLD. A send
from an unconfigured instance fails to resolve rather than reaching somebody
else's API, and this is the assertion that notices if a real endpoint is
committed without the account, the credential, and the review that go with it.

### `fn no_committed_configuration_file_sets_the_jwt_secret()`

> `for run_env in ["development", "staging", "production"] {`

security.md §1, the database-url invariant applied to the HS256 signing key:
it is a secret outright, so it is environment-only and no committed file may
hold a default. A "development-only" default is the shape of thing that reaches
a staging deploy.

### `fn an_unset_database_url_deserializes_to_empty_rather_than_failing_to_parse()`

> `let settings = committed_files_only("development");`

`#[serde(default)]` on `url` is deliberate: an unset value has to reach
`validate`, which explains where the value comes from, instead of failing as
serde's "missing field `url`".

### `fn the_committed_defaults_validate_once_a_url_is_supplied()`

> `settings.redis.url = "redis://localhost:6379".to_owned();`

`redis.url` is environment-only like `database.url`, so it is absent from the
committed defaults and has to be supplied before `validate` can pass.

> `settings.auth.jwt_secret = SECRET_JWT_SIGNING_KEY.to_owned();`

`auth.jwt_secret` is environment-only for the same reason, so it too is absent
from the committed defaults and has to be supplied before `validate` can pass.

### `fn every_committed_environment_carries_the_password_reset_settings()`

> `for run_env in ["development", "staging", "production"] {`

technical-spec §5: all five are non-secret, so unlike `jwt_secret` they belong in
the committed files — and `production.toml` states its `[auth]` section in full
rather than inheriting, so that the thresholds are reviewed against the production
target rather than silently carried over. A missing key would otherwise surface as
a boot failure in the one environment nobody runs locally.

### `fn every_committed_environment_carries_the_backoff_settings()`

> `for run_env in ["development", "staging", "production"] {`

escalating-backoff technical-spec §8, the same argument as the test above: none of
these is a secret, so they belong in the committed files, and `production.toml`
states its `[auth]` section in full rather than inheriting — the ceiling in
particular is a trade to be reviewed against the production target, not carried over
silently. A missing key surfaces here rather than as a boot failure in the one
environment nobody runs locally.

### `fn every_committed_environment_carries_the_upload_cap()`

> `for run_env in ["development", "staging", "production"] {`

The cap is not a secret, so it belongs in the committed files rather than in the
environment — and `production.toml` states it rather than inheriting, because it
is a per-request memory bound to be reviewed against the deploy target rather
than carried over silently from a development default. A missing key surfaces
here rather than as a boot failure in the one environment nobody runs locally.

### `fn every_committed_environment_carries_the_same_statement_timeout()`

> `for run_env in ["development", "staging", "production"] {`

Resource-bounds criterion 16. Not a secret, so it lives in the committed files. Unlike the
cap above, `production.toml` does not state it: production inherits 10 with the rest of
the pool's sizing, because there is no measurement to pick a production value by (D106).
So this pins one number in three environments, and a layer that states a different one
fails here and has to say why.

> `settings.validate_database().is_ok(),`

The value alone is not the criterion. The rule compares it with
`server.request_timeout_secs`, which is in another section and which any layer may
restate, so a layer that lowered the request timeout to 10 would refuse to boot with this
key untouched. The url is supplied first because no committed file carries one, and
without it the first rule in `validate_database` would answer instead.

### `fn every_committed_environment_carries_the_realtime_settings()`

> `for run_env in ["development", "staging", "production"] {`

None of the three is a secret, so all three belong in the committed files — and
`production.toml` states them rather than inheriting, because two of them are
judgements about infrastructure a developer's machine does not have (the proxy
in front, the orchestrator's kill grace). A missing key surfaces here rather
than as a boot failure in the one environment nobody runs locally.

### `fn every_committed_environment_carries_the_worker_settings()`

> `for run_env in ["development", "staging", "production"] {`

None of the ten is a secret, so all ten belong in the committed files — and
`production.toml` states them rather than inheriting, because three are judgements
about infrastructure a developer's machine does not have (the relay's speed, the
orchestrator's grace, how far several instances' clocks drift apart) and the rest
are the owner's numbers, to be reviewed before a deploy rather than carried over
silently. A missing key surfaces here rather than as a boot failure in the one
environment nobody runs locally.

> `assert!(`

The committed lease is four times the committed send timeout, and the margin
is load-bearing: it covers the recipient read, the settle, and clock
disagreement between instances. `validate_worker` only enforces "strictly
greater", so nothing but this asserts that the shipped files kept the margin.

### `fn every_committed_environment_carries_the_rate_limit_settings()`

> `for run_env in ["development", "staging", "production"] {`

Neither is a secret, so both belong in the committed files — and
`production.toml` states them rather than inheriting, because the right budget
depends on how many people a deployment puts behind one address, which a
developer's machine cannot tell anybody (D12). A missing key surfaces here rather
than as a boot failure in the one environment nobody runs locally.

The values are asserted rather than merely resolved: 600 is six reads per SPA
cold load against a hundred cold loads a minute, and 60 is how long a tripped
shared address shows a login screen with no strings on it. Moving either is a
change to that arithmetic rather than a tidy-up.

### `fn the_committed_layers_serve_the_document_everywhere_but_production()`

> `for run_env in ["development", "staging"] {`

Criterion 15, the half that does not need the process environment: the committed
default says `true` and the committed production file states `false` in full
rather than inheriting it (D12). It is not a secret, so the value lives in the
committed files rather than arriving from the platform; `.env.example` names
the variable as an override, not as the source of the value.

Staging is in the loop and expects `true` deliberately: there is no
`config/staging.toml`, so staging inherits the default, and that inheritance is
the stated limit (spec §6) rather than an oversight. The day a staging layer
lands, this assertion is what asks whether it meant to state this key.

### `fn the_committed_layers_accept_uploads_everywhere_but_production()`

> `for run_env in ["development", "staging"] {`

Resource-bounds criterion 5, the half that needs no process environment: the committed
default says `true`, and the committed production file states `false` in full rather
than inheriting it (D104). Staging is in the loop for the reason the test above gives:
there is no `config/staging.toml`, so it inherits the default.

> `!production.upload.enabled,`

Take `enabled = false` out of `config/production.toml` and production inherits `true`,
which is what this assertion catches. The default being `true` is what lets it tell a
stated `false` from an inherited one.

### `fn a_complete_configuration_deserializes_with_every_field_intact()`

> `settings.server.trusted_proxies,`

Two entries, one of each address family, where every committed file has none: this
is the one place a file layer's list is read back as addresses rather than as empty.

> `assert!(settings.sms.auth_token.is_empty());`

`auth_token` is environment-only, so the inline toml above deliberately omits
it and it deserializes empty — and, unlike `jwt_secret`, it stays empty:
`validate` accepts an absent SMS credential (criterion 26).

> `assert!(settings.auth.jwt_secret.is_empty());`

`jwt_secret` is environment-only, so the inline toml above deliberately omits
it and it deserializes empty; every other auth field comes from the toml.

> `settings.auth.jwt_secret = SECRET_JWT_SIGNING_KEY.to_owned();`

Supplied here for the same reason the database url is: environment-only, so
`validate` cannot pass until it is present.

### `const CHILD_MARKER: &str = "RUST_BACKEND_CONFIG_TEST_CHILD";`

--- `Settings::load()`, which reads the process environment ------------------

`load` resolves committed files *and* `APP__*` environment variables, and a test
that asserts on it has to control both. Changing this process's environment is
not an option: `std::env::set_var` is `unsafe` in edition 2024 and CLAUDE.md
rule 2 forbids `unsafe` here, and mutating it would race every other test in the
binary regardless. `Command::env` / `Command::env_remove` are safe, so the test
runs again in a child process that was *born* with the environment it needs.

### `fn rerun_in_child(test_name: &str, env: &[(&str, Option<&str>)])`

Panics with the child's own output when it fails, so a failure here reads like
the failure it stands for. The `1 passed` assertion is not decoration: libtest
exits 0 when a filter matches nothing, so a renamed test would otherwise pass
vacuously forever.

> `.current_dir(env!("CARGO_MANIFEST_DIR"))`

`load` reads `config/default.toml` relative to the working directory.

### `fn load_fails_when_the_environment_carries_no_database_url()`

> `assert!(`

Not `ConfigError::Source`: `#[serde(default)]` means deserialization
succeeds with an empty string and `validate` is what rejects it.

### `fn load_fails_when_the_environment_carries_no_cache_url()`

> `("APP__DATABASE__URL", Some(SECRET_URL)),`

A valid database url so `validate_database` passes and the failure
below is the *cache* rule, not the database one. Without it the
process would fail on the database url first and this test would
pass for the wrong reason.

> `let ConfigError::Invalid(message) = error else {`

Not `ConfigError::Source`: `#[serde(default)]` means deserialization succeeds
with an empty string and `validate` is what rejects it.

> `assert!(`

Naming `redis.url` is what proves the cache rule fired and not the database one:
the database url above is valid, so `validate_database` passed and only
`validate_redis` could have rejected the configuration.

### `fn load_applies_environment_overrides_over_the_committed_files()`

> `("APP__REDIS__URL", Some("redis://localhost:6379")),`

Environment-only like the database url, so `load`'s `validate`
would otherwise reject the configuration for a missing redis url.

> `("APP__AUTH__JWT_SECRET", Some(SECRET_JWT_SIGNING_KEY)),`

Environment-only for the same reason; absent it, `validate_auth`
rejects the configuration for a missing jwt secret.

> `assert_eq!(settings.server.port, 9191);`

Proves `try_parsing(true)`: without it the port stays a string and fails to
deserialize as u16, which is the documented way to set the port.

### `fn load_keeps_the_plus_on_a_sender_number_set_in_the_environment()`

> `if !is_child() {`

The other side of `try_parsing(true)`, and the reason `from_number` is read
through `de_phone_string`: the same parse that turns "9191" into a port turns
"+15550111" into the integer 15550111, because `i64::from_str` accepts a
leading `+`. A plain `String` field takes that as "15550111" and `validate_sms`
then refuses to start, telling an operator that the correct E.164 number they
typed is not E.164. Every E.164 value goes through this path, so without the
fix the variable named in `.env.example` and in two rejection messages does not
work at all.

### `fn the_environment_switches_the_document_off_over_the_committed_default()`

> `if !is_child() {`

Criterion 15: the variable overrides the default layer's `true`. This is the
direction a developer uses to see what production sees.

> `("APP__DATABASE__URL", Some(SECRET_URL)),`

The three environment-only values `validate` refuses a
configuration without, so this test fails on its own rule or not
at all.

### `fn the_environment_switches_the_document_on_over_the_committed_production_value()`

> `if !is_child() {`

Criterion 15, the other direction, and the one the setting exists for: a
production-shaped deployment opts in with one variable and a restart, without a
rebuild and without lying about its `env` — which is the whole argument in §6
for a setting rather than a rule about the environment name.

> `("APP__SMTP__HOST", Some("localhost")),`

Production has no default mail host or sender (D103), so this load needs both. They
are the values production inherited until then. `APP__SMTP__USERNAME` is removed
so that one exported in the developer's shell cannot reach the child.

> `settings.smtp.username.is_empty(),`

Edge-hardening criterion 18: with both set and the three secrets, production boots
with no mail username. The assertion is what proves the load was of an *empty*
username.

### `fn the_environment_switches_uploads_on_over_the_committed_production_value()`

> `if !is_child() {`

Resource-bounds criterion 5, the other half: under the production layering,
`APP__UPLOAD__ENABLED=true` turns uploads on with no other change. It is the one
direction this key is pinned in. Switching off over the default, and the refusal of a
value that is not a boolean, go through the same loader path the three `docs.enabled`
tests around this one pin, and are not pinned again.

> `("APP__SMTP__HOST", Some("localhost")),`

Production has no default mail host or sender (D103), so the load needs both, as the
test above does. Neither they nor the three secrets are the change under test: they are
what production needs to load at all.

### `fn a_documentation_setting_that_is_not_a_boolean_is_refused_at_boot()`

> `if !is_child() {`

Criterion 15's last clause, and the reason `DocsSettings` needs no validator: a
boolean has no invalid value except a non-boolean, and the loader refuses that
before `validate` is ever reached — `ConfigError::Source`, not `Invalid`.

"maybe" rather than "yes": the config crate coerces `1`, `on` and `yes` (and
`0`, `off`, `no`) from the environment, case-insensitively, and any number, so
those are values this setting *has* — they are not refusals. What is refused is
a string it cannot read as a boolean at all. `.env.example` says so, because an
operator who writes `APP__DOCS__ENABLED=yes` gets a served document and no
complaint.

> `("APP__DATABASE__URL", Some(SECRET_URL)),`

Supplied so the load reaches deserialization on its own terms; it
never gets as far as `validate`, which is the point.

> `assert!(`

Naming the key is what makes the boot failure actionable, and it is the reason
no hand-written rule is needed here: the loader's own message is better than one
this module could write.

### `fn a_comma_separated_variable_becomes_a_list_of_two_trusted_proxies()`

> `if !is_child() {`

The variable is how a deployment sets the list, so this is the path that has to
work: one variable, one comma, two addresses, one of each family. It is also what
pins the second `with_list_parse_key` in `load`. Without that line the variable
stays one string, a string is not a list, and `load` fails here.

### `fn a_trusted_proxy_that_is_not_an_address_is_refused_at_boot()`

> `for not_an_address in ["nginx", "10.0.0.0/24", "", "10.0.0.5, 10.0.0.6"] {`

The four mistakes an operator makes: a hostname, because that is what a compose
file calls the proxy; a subnet, because that is what other software's trusted list
takes; a variable left blank, which the config crate reads as one empty entry
rather than as no entries; and a space after the comma, which it does not trim.
Each runs in its own child process, and the value is in every failure message, so
a failure names its case.

> `let ConfigError::Source(source) = error else {`

Deserialization refuses these before `validate` runs: the list is typed, so there
is no rule in this module to write and none to forget.

> `assert!(`

The key is all the message offers. It does not name the `APP__` variable, and a
blank reads as `server.trusted_proxies[0]` exactly as a hostname does, so the key
is what this pins.

### `fn production_refuses_to_boot_without_a_mail_host()`

> `("APP__SMTP__HOST", None),`

Criterion 16. Both mail variables are removed, which is the deploy D103 is about:
one that has never set either. `None` is `Command::env_remove`, so a value exported
in the developer's shell cannot reach the child. The database and Redis URLs are
supplied because `validate` checks both before mail, and the failure has to be the
mail rule. The signing key is checked after mail and is never reached; it is there
so the child has everything else production needs.

> `assert!(`

With neither set, the host is the one named, which is the order `validate_smtp`
checks them in. The sender's message contains neither `smtp.host` nor
`APP__SMTP__HOST`, so it cannot satisfy this.

No test reads the two blanks back out of `config/production.toml`, because these
two already fail without them. Take `host = ""` out and production inherits
`localhost`, the sender rule is the one that fires, and this assertion fails. Take
`from_address = ""` out and the next test's load succeeds.

### `fn production_refuses_to_boot_without_a_mail_sender()`

> `("APP__SMTP__HOST", Some("localhost")),`

Criterion 17. The host is set so that the host rule passes and the refusal can only
be the sender's.
