# `src/infrastructure/notifications/email/mail.rs`

One `lettre::AsyncSmtpTransport<Tokio1Executor>`, constructed once before the listener
binds and cloned into every request's state. Construction validates the configuration
*shape* — a host or TLS mode the builder rejects fails here — but it does **not**
connect: there is no `ping` and no readiness probe, because an SMTP `NOOP` on every
orchestrator probe is a live exchange with a third-party relay for a signal that does not
describe this instance's ability to serve API traffic (infrastructure-wiring
technical-spec §5, §9). An unreachable relay is therefore discovered by a send, not at
boot.

[`MailTransport`] implements [`IEmailSender`] here rather than a new `SmtpEmailSender`
wrapping it (password-reset technical-spec §7): the struct exists, is built at boot, and
already holds exactly the thing a send needs. Message assembly is *not* here — it is the
pure functions in the crate-internal message modules beside this one, each over the shared
`envelope`, and this module is the thin call that hands what they return to the relay. A
second message is therefore a second method whose body is the same four lines over a
different builder, which is what "one method per message" buys
(outbound-notifications technical-spec §2, §7).

### The divergence from `testing.md`'s "in-memory `lettre` transport"

`testing.md`'s mocking table names an in-memory `lettre` transport for email. This slice
deliberately does not build one, and the reason is worth stating so it is not read as an
oversight (password-reset technical-spec §7).

**The seam is the trait, not the transport.** [`IEmailSender`] is where a test
substitutes, so the capture point is a sink implementing that trait — it records what it
was asked to send and sends nothing — and it lives in `tests/common/mod.rs`, needing only
the public trait and the public error type. Reaching lettre's stub transport instead
would mean making [`MailTransport`] generic over its transport: widening a production
type to serve a test, which D26 rejected the analogue of. The consequence is that **the
integration tier never constructs a `lettre` anything**. That row's actual rule — "no
SMTP server in CI" — is satisfied twice over: by the sink above this module, and by the
pure builder beside it, which needs no transport at all to prove the message is right.

#### SMS answers the same question the other way, and both answers are right

[`sms`](crate::infrastructure::notifications::sms::client) is tested against a **real local `wiremock` server**, which is the
opposite of what this module does with the same standard in front of it. That is not one
of the two being a mistake, and the difference is worth naming here so a reader who finds
the two conventions side by side does not go looking for which to fix.

**`testing.md` says both things, in two rows.** Its mocking table gives email "in-memory
`lettre` transport / no SMTP server in CI" and gives *outbound HTTP (SMS, OAuth)*
"`wiremock` / a real local server; tests the actual client, including timeouts and error
statuses". The rationale column is the whole argument: the email row asks for the absence
of a server, which the trait sink and the pure builder deliver, and the HTTP row asks for
the presence of one, on the ground that the client itself is the thing under test.

**And a timeout cannot be tested through a trait.** This is the reason that does not
reduce to a preference. `tests/sms.rs`'s
`a_provider_that_never_answers_fails_within_the_configured_timeout` points the client at a
server that holds the request open and asserts the elapsed time — a `mockall` mock
returning `Err` after a `sleep` would prove something about the mock's `sleep` and nothing
about `reqwest`'s deadline, and a client built with no timeout at all passes every
trait-level assertion in the suite. The evidence is measured rather than asserted (commit
`3d8818d`): five consecutive runs within 0.1 ms of one another at 1.0013s with
`TIMEOUT_SECS = 1`, and 3.0012s with it temporarily raised to 3, which is what says the
elapsed time tracks the *configured* deadline rather than some constant of the library's.
There is no trait-level equivalent of that measurement, and a deadline that silently is
not set is the thing that would actually break in production.

**This module has no such property to lose**, which is the last piece of why the answers
differ: `SmtpSettings` carries no timeout, so there is no client-set deadline here for an
integration test to observe, and the request `SmsClient` sends is a URL and a form body it
builds itself while the message this module sends is built by the pure builder beside it —
already provable without a socket. Same standard, two rows, two shapes of risk.

### Nothing here logs a credential, a recipient, or the SMTP password

`build` does not log, neither [`MailTransport::send_password_reset`] nor
[`MailTransport::send_password_changed`] logs, and [`MailTransport`]'s hand-written
`Debug` prints an opaque placeholder rather than
deferring to lettre's own transport `Debug`, which can render the held credentials
(security.md §1, §2). A failed send returns the failure as a value; the caller decides
what to log against a `user_id` (password-reset technical-spec §11).

**One event is emitted from this module**, and it is the exception that the rule's own
reasoning produces: `relay_refused` writes a single WARN carrying a channel and its
eight-way classification of what the relay did. outbound-notifications technical-spec §13
asks that nothing in `src/infrastructure/notifications/` log at all, and that held while a refused relay came
back as a string inside `AppError::Database(DbErr::Conn(…))` and reached an operator
through `AppError::source_chain`. Its **2026-08-03 amendment** moved that return value to
[`AppError::Notify`], whose only field is a `&'static str` channel — so the classification
has nowhere to sit in the value, and the variant is deliberately not given a cause to
carry it, because `source_chain` renders a cause straight into a log line and an SMTP
rejection quotes the recipient back. The classification is the diagnostic an operator acts
on first, so it is written where it is computed rather than dropped. Every field in that
line is fixed text this file wrote; lettre's own message and the relay's response text are
withheld exactly as they were before.

One consequence of that for whoever next edits `Cargo.toml`: lettre's own **`tracing`
feature is deliberately not enabled**, and must not be. With it on, lettre's SMTP client
logs the wire conversation at DEBUG — `RCPT TO:<address>` and the `DATA` payload — which
would put a recipient address and a live six-digit code into log lines that
security.md §2 `\[HARD\]` forbids them from reaching.

## `pub struct MailTransport`

Wraps `lettre::AsyncSmtpTransport<Tokio1Executor>`, which carries an `Arc` internally
and is cheap to clone — a clone is an atomic bump, which is what keeps `AppState: Clone`
cheap. The sender identity beside it is behind an `Arc` for the same reason: two `String`
clones per request would quietly retire that property.

This is the `EmailNotificationsEngine` seam, and it is now load-bearing rather than
anticipated: the password-reset slice's send goes through this type.

`Debug` is written by hand below rather than derived: lettre's transport `Debug` may
render the credentials this holds, and a derived impl would carry them into any log line
that formats the transport (or `AppState`) (security.md §1, §2).

### `transport: AsyncSmtpTransport<Tokio1Executor>,`

Read by both sends. It carried an `#[expect(dead_code)]` from the boot-wiring slice,
written as an `expect` rather than
an `allow` (CLAUDE.md rule 3) precisely so that the lint would fire an
unfulfilled-expectation warning the moment a send landed and prompt its removal. It
landed; the attribute is gone.

### `smtp: Arc<SmtpSettings>,`

The whole `SmtpSettings` rather than those two `String`s because that is what the
pure builder takes (§7 fixes its signature), and behind an `Arc` so that cloning this
struct into request state stays an atomic bump. Nothing here reads the `password` it
also carries — lettre's `Credentials` already holds the copy the transport uses — and
neither the `Debug` below nor `SmtpSettings`' own `Debug` will print it.

## `impl MailTransport`

### `pub fn build(settings: &SmtpSettings) -> Result<Self, AppError>`

Maps [`SmtpTls`] onto lettre's three constructors: [`SmtpTls::Tls`] to
`relay` (implicit TLS from the first byte), [`SmtpTls::StartTls`] to
`starttls_relay` (opportunistic STARTTLS upgrade), and [`SmtpTls::None`] to
`builder_dangerous` (plaintext). The configured port is applied, and credentials
are attached only when the configuration carries auth material. Construction
validates the shape of the configuration; it opens no socket, so an unreachable
relay is not detected here (technical-spec §5).

> `SmtpTls::Tls => AsyncSmtpTransport::<Tokio1Executor>::relay(&settings.host)`

Implicit TLS (typically port 465): encrypted from the first byte.

> `SmtpTls::StartTls => {`

STARTTLS (submission, port 587): plaintext handshake upgraded in place.

> `let builder = if settings.username.is_empty() && settings.password.is_empty() {`

Attach credentials only when the configuration carries auth material. The dev
default relay needs none (both empty), so no `AUTH` is negotiated there; a
configured username or password means a relay that expects one.

## `impl IEmailSender for MailTransport`

Rendering lives **inside** the sender by design: a `send(to, subject, body)` seam would
push wording up into the calling service, and then Phase 3's i18n slice would have to
change every caller. Each method therefore takes the *data* and calls its own message's
builder — `build_password_reset_message`, `build_password_changed_message` — which is where
a translated resource lookup will eventually replace a `format!` without anything above
this module moving.

### `async fn send_password_reset(`

Two steps, and the split matters: everything that can be wrong about the *message* is
decided by a pure function with unit tests, and everything this method adds is the
relay round trip. **There is no retry and no queue in this module** — there is an
outbox in this process now (`outbox_messages`, `src/utilities/workflows/worker.rs`), and *this message is
deliberately not on it*: a durable row for a reset would hold a live one-time code in
plaintext at rest, which security.md §3 hashes reset codes precisely to prevent
(background-task-runner technical-spec §2(b), D31, which still governs this send). So
for this message the old sentence still holds end to end: a refused send is a value
the caller logs from a detached task, and the caller has already answered its client
(§14 decision 10). Its neighbour below is the one that changed.

**Not instrumented, and deliberately silent.** `#[tracing::instrument]` records every
argument it is not told to skip, so on this signature it would put an OTP code and a
recipient address into a span field; security.md §2 `\[HARD\]` names both. Nor is the
failure logged here — it is returned, and the service that spawned the send logs the
shape of it against a `user_id` (technical-spec §11) from inside the request's span, so
that `WARN` carries the request id too (correlation-ids technical-spec §6.1).

### `async fn send_password_changed(&self, to: &str) -> Result<(), AppError>`

The same two steps as the send above, over a different builder, and deliberately
nothing else: everything that can be wrong about the *message* is decided by
`password_changed`'s pure function and its unit tests, and everything this method adds
is the relay round trip.

**There is no retry, no queue, and no outbox *in this module* — and there is all three
immediately above it.** The caller is the delivery worker
(`src/utilities/workflows/worker.rs::Worker::deliver_next`), draining an `outbox_messages` row the reset
committed in its own transaction; a refused send here is an `Err` the worker turns
into a reschedule on an exponential backoff, and into a buried row once the attempt
budget is spent (background-task-runner technical-spec §7.2, §8; D63 supersedes D31
for this one message). This method stays a single attempt with no memory of the
previous one, which is what keeps the retry policy in one place instead of two: the
worker decides how many times, and this decides what is sent.

**Not instrumented, and deliberately silent**, for the reason the neighbour above gives
and one narrower: `to` is the only argument, so `#[tracing::instrument]` here would put
the recipient — an account address, PII, security.md §2 `\[HARD\]` — into a span field
with nothing else in it. Nothing in `src/infrastructure/notifications/` logs (§13); the **worker** logs the
shape of a failure, against a message id, a kind and an account id — never an address
(background-task-runner technical-spec §14).

## `fn relay_refused(error: &SmtpError) -> AppError`

The library's own message is withheld for a specific reason rather than by reflex: an
SMTP rejection quotes the envelope back (`550 5.1.1 <someone@example.com> User unknown`),
so passing the relay's text through would put a recipient address into a log line — PII,
and security.md §2 `\[HARD\]`. The classification below is derived from lettre's own
predicates and mentions no address, no code, and no response text, which leaves "was this
us, the relay, or the network" answerable without any of them.

Order matters: a timeout is also a client error in lettre's taxonomy, and the transient /
permanent split is the one an operator acts on first.

**The last arm catches the commonest production failure, and that is a gap rather than a
design.** Checked against lettre 0.11.22 and confirmed against a running server: a relay
that refuses the TCP connection produces `Kind::Connection`, and a socket that dies
mid-conversation produces `Kind::Network` — neither of which has a public predicate, so
both land on "failed for a reason the client did not classify". The seven predicates above
are the whole of what the library exposes. Narrowing this without parsing lettre's `Debug`
(which renders its `source`) needs something upstream, and is worth doing when there is one:
"the relay is unreachable" and "the relay did something we have no name for" are different
pages for an operator.

#### Why the classification is logged here and not returned

It used to travel as the string inside `AppError::Database(DbErr::Conn(RuntimeErr::
Internal(…)))`, reaching an operator through `AppError::source_chain` as the `shape` field
of the WARN the spawning service writes. The **2026-08-03 amendment** to
outbound-notifications technical-spec §14 retired that spelling on this path: it is the
path that actually fires in production — the relay is down, times out, or rejects the
envelope — so a mail outage read as a database fault, and at two channels nothing in the
line told an SMTP refusal from an HTTP one. §14's own verdict, that leaving one channel on
the workaround is the worst available option, applied to it.

[`AppError::Notify`] makes that distinction and holds a `&'static str` channel and nothing
else — which is the security property §14 chose the shape for, and it leaves the
classification no seat in the value. No field is added to give it one, and no cause is
attached: `source_chain` renders a cause's `Display` straight into the caller's log line,
and lettre's `Display` is the text quoting the recipient back. So the classification is
written where it is computed, which is the only place that still has it. The cost is two
lines instead of one — this one carries the shape without a `user_id`, the caller's
carries a `user_id` without the shape — and they are written microseconds apart on the
same task.

The neighbouring `transport_rejected` is deliberately **not** on this path: it is
boot-time, pre-bind, and mirrors `redis/operations.rs::url_rejected` and `persistence/context/pool.rs::sanitized`
by construction, so moving it would diverge those three for no operator benefit.

> `tracing::warn!(`

Two fields, and every character of both is fixed text written above: `channel` is a
literal, and `shape` is one of the eight classifications. lettre's own message and the
relay's response text are **not** here and must not be added — a rejection quotes the
recipient address back, which is PII (security.md §2 [HARD]). `shape` is the field name
the spawning service's own WARN uses, so one grep answers "what did the relay do" across
both lines.

## `fn transport_rejected() -> AppError`

Mirrors `redis/operations.rs::url_rejected` and `persistence/context/pool.rs::sanitized`: no new `AppError`
variant is warranted for a boot-time configuration failure that is logged rather than
rendered, so it maps onto the existing coarse internal path (technical-spec §5). The
library's own message is withheld and replaced with one that names the setting an
operator sets. The password is not among the inputs to `relay`/`starttls_relay` and so
cannot appear in the library text either way, but withholding it keeps this on the same
judgement as the database and cache paths (security.md §1).

It stayed here when `relay_refused` moved to [`AppError::Notify`] (the 2026-08-03
amendment), and the divergence is the point rather than an oversight: this fires before
the listener binds, is logged rather than rendered, and names `APP__SMTP__HOST` in its own
text, so nobody greps Postgres over it. `SmsClient::build` will follow this constructor and
not the other, for the same reason.

## `impl fmt::Debug for MailTransport`

Written out rather than derived on purpose: `lettre`'s transport `Debug` can render the
credentials this holds, and `MailTransport` is cloned into `AppState`, so a derived impl
would put the SMTP password into any log line that formats the state (security.md §1,
§2). No field of the transport is safe to print, so none is.

The sender identity is: `from_address` and `from_name` are committed, non-secret
configuration — the service's own mailbox, not a person's address — and "which identity
is this instance sending as" is a question worth being able to answer from a log line.
The rest of `smtp` is omitted rather than redacted: `host`, `port`, and `username` are
already printed by `Settings`' own `Debug` at boot, and `password` is printed by nobody.

## `mod tests;`

### `const RECIPIENT: &str = "person@example.com";`

No test drives `MailTransport::build` to `Err`. Under the `tokio1-rustls-tls` backend
this crate is built with, `relay`/`starttls_relay` build a rustls `ClientConfig` and
store the host verbatim as a `String` — `ServerName` validation is deferred to connect
time, so no host (spaces, a null byte, emoji, a 1000-char string, an unterminated IPv6
literal, or the empty string; all tried) makes construction fail. The `transport_rejected`
branch is therefore unreachable through `build`'s inputs with this TLS backend. Verified
empirically and against lettre 0.11.22's `build_rustls`. Flagged to `infra-agent` in the
handoff rather than faked with an `#[ignore]` (there is no condition under which such a
test would run) or a synthetic assertion.

### `fn unreachable_transport() -> MailTransport`

`127.0.0.1:1` is refused by the kernel immediately rather than hanging, which is the
same choice `redis/operations.rs`'s unit tests make and for the same two reasons: no server
has to be running for the failure path to be exercised, and no test can accidentally
deliver a message to anywhere real.

### `async fn a_recipient_the_envelope_refuses_is_one_channel_only_failure()`

What the two tests below cover, and what they deliberately do not. The *message* — its
subject, its wording, its `7bit` encoding, the absence of a code and a link — is proven
by `password_changed`'s own unit tests and by `message_invariants`, over a pure function
that needs no transport. What only this module can be asked is the **seam**: that both
trait methods hand the address they were given to a message builder and then to one
transport, and that every way a send can fail arrives at the caller as one value that
holds neither the recipient nor the relay's text. Neither needs an SMTP server, which is
the property `mail.rs`'s module doc claims for this tier.

**What these two stopped being able to ask, in the 2026-08-03 amendment's commit.** Until
`relay_refused` moved to `AppError::Notify`, an assembly rejection and a relay refusal
were *different variants*, and the first test below used that difference to prove the
envelope had rejected the address before any socket was opened. They are now one value by
design — §14 chose a variant that can hold nothing but a channel — so no assertion over
the returned error can tell the two apart, and the test that claimed to has been rewritten
rather than left asserting something weaker under its old name. Where that property is
proven instead: `envelope`'s `a_recipient_that_will_not_parse_is_a_notify_error` pins the
parse rejecting exactly this input, and the `?` on the builder call in each method above
is what stands between it and `self.transport.send`. Reproving it here would need the
relay side observable — a listening socket, or the WARN `relay_refused` now writes — and
both belong to the integration tier's `LogCapture` box, not to a unit test that installs
a global subscriber under every other test in this binary.

> `let injection = "person@example.com\r\nBcc: attacker@example.invalid";`

The shape a header injection arrives as. `envelope` has its own test for this input;
what driving it through the *transport* adds is that the seam a service actually
calls returns the same channel-only value, and leaks nothing, for an address that
never became a message.

> `let rendered = format!("{refused} {:?}", refused.source_chain());`

The rendered form includes the cause chain, because that is what the spawning
service logs: a leak added around the error would not show in `Display` alone.

### `async fn a_refused_relay_is_the_same_failure_for_both_messages()`

> `for (label, refused) in [("password changed", &changed), ("password reset", &reset)] {`

Reaching this branch at all means the message assembled — the envelope accepted this
recipient — so what failed is the relay round trip, which is the only thing these
methods add to the pure builder. That it is `Notify` and no longer
`Database(DbErr::Conn(…))` is the whole of the 2026-08-03 amendment: the path that
fires in production must not read as a database fault, or the first person to debug
a missing message starts with Postgres (§14).

> `assert!(`

Not "no recipient in the chain" but "no chain at all", which is the stronger
claim and the one `relay_refused` is written to hold: a cause would be rendered
into the caller's log line by `source_chain`, and lettre's `Display` is the text
that quotes the envelope — and therefore the recipient — back (security.md §2).
If this fails, something attached a cause, and the question to ask is whether its
`Display` is fixed text this codebase wrote.

> `assert_eq!(`

Equal to each other rather than to a fixed string: what is pinned is that the second
message goes to the same transport and through the same classification as the first,
not what lettre happens to call a refused connection this week.

### `fn debug_of_the_settings_carries_no_password()`

> `let settings = smtp_settings(SmtpTls::None, SENTINEL_PASSWORD);`

Belt and braces alongside the transport guard: the settings' own hand-written
Debug (config.rs) also holds the password and must redact it.
