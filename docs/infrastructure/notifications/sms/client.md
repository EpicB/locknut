# `src/infrastructure/notifications/sms/client.rs`

One `reqwest::Client`, constructed once before the listener binds and held for the process's
lifetime behind the [`ISmsSender`] handle on `AppState` (§8, criterion 27). A `Client` owns a
connection pool and a TLS configuration, so building one per send is the standard way to
exhaust sockets. Construction validates nothing about reachability — there is no probe and no
readiness row for this channel, which D20 decided in advance and §16 agrees with rather than
re-argues.

## No provider is chosen, there is no account, and this request shape is provisional

Stated first because it is the thing a reader most needs and would otherwise infer wrongly
from the very specific path below (§21.2, answered 2026-08-03). The request this module sends
— a form-encoded `POST` to `/2010-04-01/Accounts/{sid}/Messages.json` with HTTP Basic auth —
is the shape most widely documented and the one most other providers are a variation on. It
was chosen because a client has to send *some* shape, not because an integration exists.
**Nothing here has ever spoken to a provider**, `config/default.toml`'s `[sms]` values are
placeholders in reserved ranges, and there is no account to authenticate to.

The cost of being wrong is **one module**, and that is the whole reason the seam is a trait: a
different provider is a different `ISmsSender` implementation beside this one (D15), not a
different value in [`SmsSettings`]. Do not add a provider discriminator to configuration when
the second provider arrives — add a module.

`base_url` is a setting rather than a constant **only so that a test can point it at a mock
server** (§10), and that is the entire justification. It is not multi-provider support, and
reading it as such is exactly the mistake the paragraph above is written to prevent.

## The provider's response body is never read

Not into a log line, not into an error, not into a variable (§10, criterion 21). The status
code is the whole classification. A provider's error body carries a human-readable message
that routinely echoes the recipient number back, and reading it "just for diagnosis" is
precisely how that number reaches a log (security.md §2 `\[HARD\]`). What an operator gets is
the channel and one of the four shapes below; the provider's own console has the rest.

This is also why the crate needs no JSON support at all — `reqwest`'s `json` feature is
deliberately off (§11), so there is no `Response::json` in scope to reach for absent-mindedly.

## What this module may log, and the two ways it could leak

§13 as narrowed on 2026-08-03: this module **may** emit a log event whose *every field is
fixed text written in this file*. No value derived from a message, a recipient, a credential
or a provider's response may appear — not in a field, not in a message, not through a cause
chain. [`provider_refused`] is the one event, it carries a literal `channel` and one of the
four `shape` constants, and it mirrors `mail.rs::relay_refused` deliberately so that one grep
answers "what happened to the message" across both channels.

**The `reqwest::Error` is discarded rather than propagated, and that is load-bearing.**
Verified against reqwest 0.12.28's `src/error.rs`: its `Display` ends with `" for url
({url})"` whenever the error carries a URL, and *this* request's URL contains the provider
account identifier in its path. [`AppError::source_chain`](crate::core::settings::error::AppError::source_chain)
renders a cause's `Display` straight into the spawning caller's log line, so attaching one
here would publish that identifier (criterion 14). `Error::without_url()` exists and would
blunt it, and it is still not used: the library's remaining text is not text this repository
wrote, and the rule above is about provenance rather than about one known bad substring. So
the error is classified into a fixed shape and dropped.

The second leak is not this module's to close and is recorded where it can be acted on:
`reqwest` and `hyper` log request detail at DEBUG and TRACE, and this request's body carries
the recipient number and the message text. `Cargo.toml`'s `reqwest` entry records that raising
a third-party log level captures them (§13 hazard 2).

## Testing: a real local server, where the mail half uses a trait

[`mail`](crate::infrastructure::notifications::email::mail)'s module doc argues that email needs no in-memory transport because
"the seam is the trait, not the transport". This module answers the same question the other
way, and both are right. `testing.md`'s mocking table names `wiremock` for outbound HTTP with
the rationale "a real local server; tests the actual client, including timeouts and error
statuses" — and the two properties that matter most here cannot be reached through the trait
at all: that the **request shape** is what §10 says it is (a mock substituted for
[`ISmsSender`] proves nothing about a URL), and that the **timeout is set on the client**
(criterion 20 asserts a send fails in roughly the configured time, which needs a server that
delays). The unit tests below cover what needs no socket — the body's invariants, the
classification, and the redacting `Debug`.

## `pub struct SmsClient`

Mirrors [`MailTransport`](crate::infrastructure::notifications::email::mail::MailTransport)'s shape field for field: the library
handle that does the I/O, and the section of configuration the request is assembled from,
behind an `Arc` so that holding it costs one atomic rather than two `String` clones.

It is **not** `Clone`, unlike its mail counterpart, and needs not be: nothing puts an
`SmsClient` on request state. `main.rs` moves it straight into an `Arc<dyn ISmsSender>` and
`AppState` clones *that*, which is one atomic bump either way.

`Debug` is written by hand below rather than derived, and it withholds more than
[`MailTransport`]'s does — see the impl for why each field is missing.

[`MailTransport`]: crate::infrastructure::notifications::email::mail::MailTransport

### `http: reqwest::Client,`

Private, and the timeout is set in exactly one place: a per-request timeout would be one
a later send could forget, and the failure of forgetting it is a task hung on a provider
that never answers, inside a spawn nobody is awaiting (§10, criterion 20).

### `sms: Arc<SmsSettings>,`

The whole [`SmsSettings`] rather than the four `String`s because that is what `build`
is handed, and behind an `Arc` for the reason its mail counterpart is. Nothing reads
`timeout_secs` after construction; it lives in the client above.

## `const PASSWORD_CHANGED_TEXT: &str = "Your password was changed and every session was signed \`

**This is not the email body shortened.** §2 settled that no single text renders into both
channels, and the reason is that the two are governed by contradictory constraints rather
than by length alone: an email has a subject line carrying half the meaning, a greeting whose
absence reads as phishing, and a 76-byte line rule; an SMS has none of those and is *billed
in segments*. What the two share is their **data** — nothing but the fact that the password
changed — and their rules, not their words. [`password_changed`](crate::infrastructure::notifications::email::password_changed) is
the same message for the other channel; read its doc, because every constraint it states
about what a credential message may contain carries over here unchanged.

**One segment, and the headroom is the point.** GSM-7 packs 160 characters into a segment;
161 characters is two segments and twice the price, and a message split into segments bills
153 characters each rather than 160. One character outside the GSM-7 alphabet is worse still:
it converts the *whole* message to UCS-2 and drops the segment to 70 characters. That is why
the tests below assert the alphabet rather than merely ASCII — ASCII is not a subset of
GSM-7, and `{`, `}`, `[`, `]`, `~`, `^`, `\` and `|` each cost two characters while a
backtick cannot be sent at all. The text is 147 characters, leaving 13 for a wording edit,
and a test pins the count so an edit that spends more than that fails rather than doubling an
invoice silently.

**What it says, and what it must not.** The three things §4 fixes for this message: the
password changed, every session was signed out, and what to do if it was not them. **No
link** — inherited from [`password_reset`](crate::infrastructure::notifications::email::password_reset) and sharper here, because a
text message saying "your password changed, tap here" *is* the smishing template, so "we
never send links" is worth its 21 characters. **No code**, and no six-digit run at all, for
the reason the email states: a reader who has just been phished must not find a code in the
follow-up about it. **No support address**, because configuration holds none and inventing
one would be a lie in the one message a person reads while deciding whether they have been
robbed. **No sender identity in the text**: an SMS has nowhere to put one, the sender number
is the identity, and spending characters on a name would be spending them twice.

#### Why a `const` here and a `macro_rules!` in the email modules

§3.1 fixes "one `macro_rules!` per message body, expanding to a literal" for *email*, and
[`password_changed`](crate::infrastructure::notifications::email::password_changed)'s doc explains what earns one: `format!`
requires a literal in its format-string position, so a body with substitutions must be a
macro, and the second email message is a macro with nothing to substitute purely so the two
message modules differ in their words rather than in their shape.

Neither half of that reaches here. There is nothing to substitute, and there is no sibling
SMS module for this one to resemble — §6 gives SMS no message module at all, because a
channel with one message and no envelope has nothing to share. A macro would also cost
something concrete rather than nothing: `message_invariants`'s macro census reads every
`macro_rules! …_body` in `src/infrastructure/notifications/` and requires each to have an `EnumeratedMessage` entry,
and an entry there renders through `build_…_message` into a `lettre::Message` — which this
body is not and cannot be. Naming it that way would demand an entry that cannot be written.

## `const MESSAGE_REJECTED: &str = "refused the message (4xx) — the credentials, the sender number \`

Distinct from [`PROVIDER_UNAVAILABLE`] by criterion 19, which requires exactly this
distinction to survive into the log — "a rejected recipient and a provider outage are not the
same event to an operator". This one is usually a configuration or credential fault: a
`from_number` the account does not own, an unroutable destination, an expired `auth_token`, a
spent balance. Which of those it is comes from the provider's console, not from here (§10).

## `const PROVIDER_UNAVAILABLE: &str = "returned a server error (5xx) — the provider is failing, \`

There is no retry — D31 governs, the send is spawned and never awaited, and §15 records that
building an outbox on the back of a notification slice is the mistake D31 already refused.
This shape is what tells an operator that the failure is the provider's rather than ours.

## `const PROVIDER_UNREACHABLE: &str = "was not reached: the request failed or timed out before \`

§10's table gives transport failure and timeout one shape between them, and this is that
shape. It is coarser than `mail.rs::relay_refused`'s equivalent split — see the module-level
note in the handoff — and it is deliberately not narrowed here by asking the discarded
`reqwest::Error` which it was, because the classification is the only thing this module keeps
and every predicate on that error is a reason to still be holding it.

## `const UNCLASSIFIED_STATUS: &str = "answered with a status this client does not classify (1xx, \`

**The branch exists so that nothing falls through to success**, which is the whole of its
job. `1xx` is consumed by the HTTP stack and never surfaces here; a `3xx` reaches it because
[`SmsClient::build`] disables redirect following (see there). Either way, "the message was
accepted" is a claim only a `2xx` supports, and a client that treated an unrecognised status
as success would report a delivery that never happened.

## `impl SmsClient`

### `pub fn build(sms: &SmsSettings) -> Result<Self, AppError>`

Called once, before the listener binds, mirroring
[`MailTransport::build`](crate::infrastructure::notifications::email::mail::MailTransport::build). What it fixes is the
**total request timeout** — from `sms.timeout_secs`, in this one place, covering
connect, TLS, request and response together. A per-send timeout would be one a later
send could omit; a client with none would hang a spawned task on a provider that never
answers, and nothing is awaiting that task to notice (§10, criterion 20).

**Redirects are not followed.** Two independent reasons, both worth the one line.
§10 classifies "from the status code only" and gives `3xx` no success row — a client that
followed redirects could never *see* the status that table describes, so the branch would
be unreachable rather than merely rare. And a redirect replays the request body, which
carries a phone number and the message text, to whatever host the response named;
`reqwest` strips the `Authorization` header across origins (verified in 0.12.28's
`redirect.rs`) but not the body. The provider's real API does not redirect, so nothing is
lost.

> `.timeout(Duration::from_secs(sms.timeout_secs))`

The one place the deadline is set (criterion 20). Total, not per-read.

### `fn messages_url(&self) -> String`

`{base_url}/2010-04-01/Accounts/{account_sid}/Messages.json`. Both halves come from
configuration validated at boot: `base_url` parses as an absolute `http`/`https` URL and
`account_sid` is a committed identifier, so neither is caller-influenced and there is
nothing here to escape. `base_url` carries no trailing slash by convention — the
committed files are asserted on it — and a stray one would produce a doubled separator
rather than a request somewhere unintended.

**This string is never logged.** It contains the account identifier, which criterion 14
names among the values a failed send must not put in front of an operator.

## `impl ISmsSender for SmsClient`

Rendering lives **inside** the sender, as it does for [`IEmailSender`], and for one reason
more than that trait's: an SMS body is billed in segments, so a caller that composed the text
would be a caller that can double an invoice with one character (§2). The method takes the
data — a recipient, and nothing else — and the text it pairs with is a constant in this file.

[`IEmailSender`]: crate::core::notifications::email::IEmailSender

### `async fn send_password_changed(&self, to: &PhoneNumber) -> Result<(), AppError>`

Three parts, and no fourth: the request §10 fixes, one round trip with the client's
timeout on it, and the status classification. There is no retry, no queue and no outbox
(D31, §15), and the response body is **not read** — the status is the entire
classification, for the reason the module doc gives.

**Not instrumented, and deliberately so.** `#[tracing::instrument]` records every
argument it is not told to skip, and the only argument here is a phone number — PII on
exactly the terms an address is (security.md §2 `\[HARD\]`). [`PhoneNumber`] has no
`Display` precisely so that the convenient spelling of that mistake does not compile.

> `.form(&[`

`To` is the parsed recipient byte for byte (criterion 23); `From` is the sender
number configuration validated through the same `PhoneNumber::parse` at boot; the
text is this file's constant. Form encoding is `reqwest`'s, so nothing here builds
a body by hand — and nothing accepted by `PhoneNumber::parse` could carry a `&`,
an `=` or a newline into one anyway.

> `.map_err(|_| provider_refused(PROVIDER_UNREACHABLE))?;`

The error is dropped, not wrapped and not rendered. Its `Display` appends
`" for url (…)"`, and this URL carries the provider account identifier (module
docs, §13 hazard 1, criterion 14). What an operator needs is the shape, and the
shape is written above.

> `match classify(response.status()) {`

The status, and nothing else. `response` is dropped here without its body ever being
touched (§10, criterion 21).

## `pub(in crate::infrastructure::notifications) fn render_password_changed_body() -> &'static str`

The same seam [`password_changed`](crate::infrastructure::notifications::email::password_changed)'s render function is, for the
same reason: §5 leaves a language parameter as the expected next change to every message, and
it lands here, on a signature the send above does not have to know about. It also gives the
tests one thing to call — the thing the send calls — rather than asserting over a constant that
the send might one day stop using.

`pub(in crate::infrastructure::notifications)` rather than private for that last reason: `message_invariants` renders this body
through the same function the send uses, so the shared ASCII, scheme and tag assertions hold
over what actually goes on the wire. That is the second caller, and the reason this is a
function at all.

Returns `&'static str` rather than `String`: there is nothing to allocate, and the form body
borrows it.

## `fn classify(status: StatusCode) -> Option<&'static str>`

Pure and total, which is why it is a free function rather than a branch inside the send: it
takes no client, opens no socket, and every status a `u16` can name reaches exactly one arm,
so the whole table is a unit test rather than four mock-server round trips.

The order is the table's. `2xx` is the only success — the fallthrough arm is `1xx` and `3xx`
together, and it is a *failure*, because "the message was accepted" is a claim only a `2xx`
supports.

## `fn provider_refused(shape: &'static str) -> AppError`

The pattern is `mail.rs::relay_refused`'s, down to the field names, so that one grep answers
"what happened to the message" across both channels — and it is here for the same reason that
one is. [`AppError::Notify`]'s only field is a `&'static str` channel, chosen in §14 precisely
so that a recipient or a body is *unrepresentable* in it, which leaves the classification no
seat in the returned value. No cause is attached to give it one: `AppError::source_chain`
renders a cause's `Display` into the caller's log line, and `reqwest`'s `Display` is the text
that ends `" for url (…)"` with the provider account identifier inside it.

So the shape is written where it is known. The cost is two lines instead of one — this one
carries the shape without a `user_id`, a future spawning caller's carries a `user_id` without
the shape — and they are written microseconds apart on the same task.

**Every character of both fields is fixed text from this file**, which is the whole of what
the 2026-08-03 narrowing of §13 permits: `channel` is a literal and `shape` is one of the four
constants above. The recipient, the message text, the request URL, the account identifier and
the provider's response body are **not** here, and none of them may be added — the first four
are named by security.md §2 `\[HARD\]` and criterion 14, and the fifth is never read at all
(§10, criterion 21).

## `fn client_rejected() -> AppError`

Mirrors `mail.rs::transport_rejected`, `redis/operations.rs::url_rejected` and
`persistence/context/pool.rs::sanitized`: a boot-time failure that is logged rather than rendered warrants no
`AppError` variant of its own, and `Notify` is deliberately reserved for the operational
path — a send that failed — so that an operator meeting one knows a message was actually
attempted (the 2026-08-03 amendment to §14 says this in as many words for this function).

The library's message is withheld and replaced with one naming the settings an operator sets.
On this feature set the only way here is a TLS backend or resolver that would not initialise,
which no `[sms]` value influences — so the text says what is true rather than blaming
configuration for something it did not do.

## `impl fmt::Debug for SmsClient`

Hand-written for [`MailTransport`](crate::infrastructure::notifications::email::mail::MailTransport)'s reason — `AppState` holds
this behind an `Arc<dyn ISmsSender>`, so anything that formats the state formats this — and
it **withholds more than that impl does**, which is the interesting part:

- `http` is opaque. `reqwest::Client`'s own `Debug` is modest today, and relying on a
  third-party `Debug` to stay modest is the arrangement this whole family of impls exists to
  avoid (security.md §1).
- **`from_number` is absent.** Its mail counterpart prints `from_address`, because "which
  identity is this instance sending as" is worth answering from a log line. The analogue here
  is a phone number, which security.md §2 `\[HARD\]` puts in the same class as an address —
  and [`PhoneNumber`] exists, redacts its own `Debug`, and has no `Display` precisely so this
  never happens. That the field is a plain `String` in [`SmsSettings`] does not make it a
  different kind of value.
- **`account_sid` is absent.** It is not a credential (§12), and criterion 14 still names "an
  account identifier belonging to the provider credential" among the things a failure must
  not put in front of an operator. It is half of an HTTP Basic pair; printing the half that
  is not secret narrows a search for the other.
- **`base_url` is absent.** `Url::parse` accepts embedded userinfo, so
  `https://sid:token@host` is a value this field can legitimately hold — recorded as a known
  gap by the 2026-08-03 amendment to §12, which leaves it open because the channel has no
  caller. Printing it here would be the line that turns that gap into a leak.

What is left is `timeout_secs`, which answers the one operational question about a held HTTP
client — is the deadline the one that was configured — and which is a number.
`finish_non_exhaustive` prints the trailing `..`, so a reader sees that fields were withheld
rather than that there are none.

## `mod tests;`

### `fn build_succeeds_from_the_committed_defaults()`

---- construction -----------------------------------------------------------------

> `let result = SmsClient::build(&sms_settings());`

The boot path, and the only assertion available without a socket: that the settings
shape the process actually ships produces a client. That the *timeout* on it is the
configured one is criterion 20's, and it needs a server that delays — `tests/sms.rs`.

### `fn the_request_url_is_the_providers_messages_endpoint()`

> `assert_eq!(`

§10's path, pinned where it is built rather than only where it is sent. The
mock-server tier asserts the same path as the server sees it; this one fails with a
readable diff when somebody edits the format string, and needs no runtime.

### `fn the_body_fits_in_one_gsm7_segment()`

---- the message body -------------------------------------------------------------

ASCII, no URL scheme and no HTML tag left this module on 2026-08-03: `notifications::
message_invariants` now enumerates this body beside the two email ones and asserts all
three over it, so a second SMS message inherits them rather than being added to them. What
stays below is what only this channel has.

> `assert!(`

160 is the segment; the exact count is pinned beside it so that a wording edit shows
up as a deliberate change to a number rather than as silent spend of the headroom.
If this fails after an edit, the question is not "raise the number" — it is whether
the message still fits in one segment, and 161 characters is two segments and twice
the price at a volume that scales with account takeovers (§2).

### `fn the_body_is_in_the_gsm7_default_alphabet()`

> `let offender = render_password_changed_body()`

Strictly tighter than `message_invariants::every_body_is_ascii`, which holds over this
body through the enumeration, and it is this one that actually decides the bill. ASCII
is **not** a subset of GSM-7: `{ } [ ] ~ ^ \ |` live in the extension table and cost two
characters each, and a backtick has no GSM-7 encoding at all, so a provider re-encodes
the message to UCS-2 to carry one. Both are kept, in their two places, because they fail
with different explanations — and because "is this ASCII" is a question every body
answers while this one is a question only a billed channel asks.

### `fn the_body_carries_no_six_digit_run()`

> `let body = render_password_changed_body();`

§4's rule, inherited from the email notice: a reader who has just been phished must
not find something code-shaped in the message telling them they were. It matters more
over SMS, because a six-digit run in a text *is* what every OTP in the world looks
like.

### `fn the_body_states_the_change_the_sign_out_and_the_way_back()`

> `let body = render_password_changed_body();`

The three things §4 requires this message to say, asserted as phrases rather than
byte-exactly — the character count above is the pin, and two byte-exact assertions
would be two things to update for one reviewed wording change.

### `fn the_body_names_no_support_route_and_no_sender_identity()`

> `let body = render_password_changed_body();`

Both absences are decisions rather than omissions (§4 and the constant's doc), so
they are asserted rather than left to a reader of the literal. An `@` would be an
address; a digit run would be a number to call.

### `fn only_a_2xx_is_a_success()`

---- the classification -----------------------------------------------------------

### `fn a_4xx_and_a_5xx_are_distinguishable()`

> `for status in [400_u16, 401, 403, 404, 422, 429, 499] {`

Criterion 19, at the point the distinction is made. A rejected recipient and a
provider outage are different operator actions, so they must not share a shape — the
assertion is that the two are unequal, not what either says, so rewording a
classification does not fail this test and merging them does.

### `fn a_1xx_or_an_unfollowed_3xx_is_a_failure_and_not_a_success()`

> `for status in [100_u16, 101, 199, 300, 301, 302, 304, 307, 308, 399] {`

The fourth branch, and the reason it exists: falling through to `Ok(())` here would
report a delivery that never happened. `1xx` cannot reach the client through hyper;
a `3xx` can, because `build` does not follow redirects.

### `fn every_status_a_provider_can_return_classifies()`

> `for code in 100_u16..1000 {`

The whole space rather than a sample, which is cheap here and is what makes the four
constants a partition rather than four cases somebody remembered. The property: a
status classifies as success **iff** it is a 2xx, and every other status yields one
of the three failure shapes and nothing else.

### `fn every_failure_shape_is_a_distinct_fixed_string()`

> `let shapes = [`

The four constants are what an operator greps for, so two that happen to be equal
would silently merge two events. Fixed text is the other half of the rule the
2026-08-03 narrowing of §13 states, and it is a property of these being `const`s.

### `fn debug_of_the_client_reveals_no_credential_no_number_and_no_endpoint()`

---- the redacting Debug ----------------------------------------------------------

> `let rendered = format!("{:?}", client());`

Four sentinels, one assertion each, because each is absent for its own reason (the
impl's doc gives them). A derived `Debug` — or one that grew a "useful" field — fails
this and names which value it published.

> `assert!(`

The one field it does print, so that a redaction that redacted everything would be
caught as the different mistake it is.

### `fn debug_of_the_settings_carries_no_token()`

> `let rendered = format!("{:?}", sms_settings());`

Belt and braces beside the client guard, mirroring `mail.rs`: `SmsSettings` has its
own hand-written `Debug` (config.rs, criterion 15) and this holds one.
