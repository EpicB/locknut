# `src/infrastructure/notifications/email/password_reset.rs`

Split out of [`mail`](super::mail) rather than added to it: the transport module was
already past two thirds of code-style §8's ~300-line threshold, and the two halves have
genuinely different shapes. Everything here is **pure** — it takes configuration and the
four values the message is built from, and returns a `lettre::Message`. No socket, no
clock we depend on, no `self`. The half that needs a relay is the single `send` line in
[`mail`](super::mail).

What is *not* here any more is the assembly: the sender, the recipient parse, the subject
header and the content type moved to [`envelope`] when a second message
arrived, so that both messages inherit one envelope rather than writing two
(outbound-notifications technical-spec §3.1, §6). This module supplies the two things
that are its own — which subject, which body — and calls it.

That split is the point (password-reset technical-spec §7). The part of a send that can
actually be *wrong* — a `From` header assembled from configuration, an address the
library refuses, an encoding, a header a recipient value could inject into — is a
function a unit test calls directly. This is also where the divergence from
`testing.md`'s "in-memory `lettre` transport" row is paid for: that row's rule is "no
SMTP server in CI", and a pure builder satisfies it without a stub transport existing at
all. The rest of that reasoning is on [`mail`](super::mail)'s module doc, beside the
type it would have had to widen.

### What the message may and may not contain

**No link, anywhere** (§7, §14 decision 5). Corporate mail scanners and link-preview
services fetch URLs out of mail before a human opens it, which silently consumes a
single-use token; and a URL carrying a credential lands in browser history, in `Referer`
headers, and in every logging proxy between. A retyped six-digit code has neither
problem. The body says so in as many words, because "we never send you a link" is the
sentence that makes a phishing copy of this mail detectable by its recipient.

**No templating crate** (§14 decision 7): one message, three substitutions, a format
string. See `password_reset_body!` for why the template is a `macro_rules!` expanding
to a literal rather than a `const &str`.

**Nothing here logs.** There is no `tracing` call in this module and there must not be
one: `to` is PII and `code` is a live credential that security.md §2 `\[HARD\]` names
explicitly. That also rules out `#[tracing::instrument]` on anything below — the
attribute records every argument it is not told to skip, so on these signatures it would
put an OTP into a span field.

## `macro_rules! password_reset_body`

Content is fixed by technical-spec §7 — the code, how long it lasts, how many attempts
it allows, and a line telling a reader who did not ask for it that they can ignore it
and that nothing has changed. That last paragraph is not decoration: it is the only
signal a person gets that someone is probing their account, and it is what makes the
per-recipient cap a mailbomb limit rather than a silence. The exact wording is a product
question (§16 OQ 3) and is expected to be edited; the *substance* above is not optional.

Plain text, no HTML alternative: a six-digit number needs no layout, and a multipart
body doubles the template for nothing.

**ASCII, and hard-wrapped short.** `email-encoding` picks `7bit` only while every line
is under 76 bytes including its CRLF; one long line flips the whole body to
quoted-printable, which inserts soft breaks (`minute=\r\ns`) mid-word and makes the raw
message a different thing from the text below. Wrapping at ~63 columns leaves headroom
for the substitutions to grow — `{validity}` and `{attempts}` render from settings, so
their widths are not fixed here. A wording edit that runs a line long is not an error;
it just quietly changes the encoding, which is why the serialisation test pins `7bit`.

##### Why this is a `macro_rules!` and not a `const &str`

One mechanical reason: `format!` requires a **literal** in its format-string position,
and a `const` is not one — `format!(SOME_CONST, ..)` does not compile. A macro expanding
to the literal does, and it keeps the wording in exactly one place. The two alternatives
are both worse. `str::replace` over a `const` is a hand-rolled template engine, which is
the thing §14 decision 7 declines a *crate* for; and writing the text twice — once as a
`const` to read, once as a `format!` literal to render — gives the message two sources
of truth, which is how a wording fix lands in one of them.

## `pub(crate) fn build_password_reset_message(`

Everything message-independent — the `From` mailbox assembled from configuration, the
recipient parse that is the header-injection defence, the content type — is
[`envelope::build`]'s, and its doc is where that argument is made. What is decided here
is only which subject and which body, which is the whole of what distinguishes one
message from another (outbound-notifications technical-spec §3.1).

## `fn validity_phrase(ttl: Duration) -> String`

Minutes only when the span is a whole number of them, because "1 minute" for a 95-second
TTL is a lie a person will act on. The setting is validated non-zero (technical-spec §5),
so the degenerate "0 seconds" is unreachable through configuration rather than handled
here.

## `mod tests;`

### `fn the_from_header_comes_from_configuration()`

> `let from = headers`

Both halves are asserted separately rather than against one rendered line:
lettre quotes a display name containing a space (`From: "Reset Robot" <…>`), and
pinning that quoting style would make this test a test of lettre's formatter
instead of a test that the identity came from configuration.

### `fn no_bare_carriage_return_or_line_feed_reaches_a_header()`

> `for injection in [`

`to` is whatever address the forgot-password request named, so this is the one
input an attacker chooses. Each of these would add a header of their choosing if
the value were pasted into the message instead of parsed.

### `fn a_refused_message_is_a_notify_error_carrying_neither_address_nor_code()`

> `let cases = [`

The variant that retired the `AppError::Database(DbErr::Conn(…))` workaround these
three constructors used: a refused mail must not read as a database fault in a log
line, or the first person to debug a missing message starts with Postgres
(outbound-notifications technical-spec §14).

Two inputs, because two different constructors answer them — a sender the
configuration got wrong and a recipient the request got wrong — and both must land
on the same channel-only value.

> `let rendered = format!("{rejected} {:?}", rejected.source_chain());`

The security half, asserted from the outside. The type is what guarantees it —
`Notify` has nowhere to put a `String` — so this pins that nothing was added
around the error either: neither its message nor its cause chain mentions the
recipient, the sender, or the live code.
