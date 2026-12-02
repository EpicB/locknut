# `src/infrastructure/notifications/email/password_changed.rs`

The second message, and the one that makes [`envelope`] a mechanism rather than a
refactor with one customer (outbound-notifications technical-spec §3.1, §4). Same shape
as [`password_reset`](super::password_reset) — a subject, a `macro_rules!` body, a render
function, and a builder that hands both to [`envelope::build`] — minus the pluralisation
helpers, because this message substitutes nothing.

**Pure.** Configuration in, `lettre::Message` out. No socket, no clock, no `self`. The
half that needs a relay is the single `send` line in [`mail`](super::mail), and the
sender identity, the recipient parse and the content type are [`envelope::build`]'s.

### Its data: the address, and nothing else

No timestamp, no IP address, no user agent, no location (§4). Each of those is either
PII this process has no need to put in an email, or a value an attacker controls — an
`X-Forwarded-For` header, a `User-Agent` string, a GeoIP guess — and "your password was
changed at 14:03 from Berlin" is a sentence whose accuracy nobody here can guarantee. A
reader who acts on a wrong one is worse off than a reader who was told only what is
certainly true: the password on this account changed, and every session ended.

### What the message may and may not contain

**No link, anywhere**, inherited deliberately from
[`password_reset`](super::password_reset): a credential email containing a link is the
exact shape of the phishing mail it is trying to be distinguishable from, and "we never
send you a link" only works as a rule if every message keeps it. **No six-digit
sequence** (§4, criterion 4) — a reader who has just been phished must not find a code in
the follow-up mail about it. **No HTML**, and ASCII hard-wrapped short, for the reason
`password_changed_body!` gives.

**No contact route, because there is none to give.** Configuration holds no support
address, inventing one would be a lie in the one message a person reads while deciding
whether they have been robbed, and a link is out by the paragraph above. So the body
offers the action that is actually available to the reader and needs neither: ask for a
password reset, which is confirmed by a code sent to this same mailbox — the one they are
by definition holding — and which signs every session out again, including whoever made
the change. That is honest and it is actionable. What it does not cover is a reader whose
mailbox is also lost; nothing in this system can help them today, and the body says
nothing about it rather than pointing at a support desk that does not exist.

**Nothing here logs.** There is no `tracing` call in this module and there must not be
one: `to` is PII, which security.md §2 `\[HARD\]` names, and §13 makes it a rule for all
of `src/infrastructure/notifications/` — failures are returned, and the spawned caller logs a channel, a
failure shape and a `user_id`. That also rules out `#[tracing::instrument]` on anything
below, since the attribute records every argument it is not told to skip and would put
the recipient into a span field.

## `macro_rules! password_changed_body`

Content is fixed by technical-spec §4 — the password on the account at this address
changed, every signed-in session was signed out, and what to do if it was not them. The
last of those is the reason the message exists at all; the module doc argues why it is
worded as a password reset rather than as a support contact.

**ASCII, and hard-wrapped short.** `email-encoding` picks `7bit` only while every line
stays under 76 bytes including its CRLF; one long line flips the whole body to
quoted-printable, which inserts soft breaks mid-word and makes the raw message a
different thing from the text here. The longest line below is 64 bytes, 66 on the wire.
Nothing substitutes into it, so unlike the reset body those widths are fixed at compile
time — but a wording edit can still run a line long, which is why the serialisation test
pins `7bit` and why the enumeration test asserts the byte count over every message.

##### Why this is a `macro_rules!` with nothing to substitute

The mechanical reason that forces one on `password_reset_body!` — `format!` needs a
**literal** in its format-string position and a `const` is not one — does not bind here,
because there is nothing to `format!`. A `const &str` would work today.

It is a macro anyway, for the reason technical-spec §3.1 states the pattern in the first
place: *one `macro_rules!` per message body, expanding to a literal*, so that the two
message modules differ in their words and not in their shape, and so a reader who has
read one has read both. The cost of the alternative is paid at the worst moment — the
first substitution this message ever gains (§5's language parameter is the named
candidate) turns a `const` into a macro, and the diff that should show a wording change
under review instead shows a restructuring with a wording change inside it.

## `pub(crate) fn build_password_changed_message(`

Takes the recipient address and nothing else, per technical-spec §4 — the module doc
records what was deliberately left out and why. Everything message-independent is
[`envelope::build`]'s; what is decided here is only which subject and which body, which
is the whole of what distinguishes one message from another (§3.1).

## `fn render_password_changed_body() -> String`

The seam is worth one line for three reasons. It keeps this module the same four parts as
[`password_reset`](super::password_reset) — subject, body macro, render, build — so a
diff between the two message modules shows only their words, which is what technical-spec
§3.1's "one module per message" is supposed to buy. It is the named place the first
substitution goes: §5 leaves a language parameter as the expected next change, and it
lands here, on a signature no caller of [`build_password_changed_message`] has to know
about. And it keeps [`build_password_changed_message`] a single expression whose four
arguments are all *what to send*, rather than one that inlines *how it is spelled* into
the middle of the envelope call.

`.to_owned()` rather than `format!`: with no holes the `format!` is
`clippy::useless_format`, and an `#[allow]` to keep symmetry with the neighbour's
`format!` would be paying for the resemblance with a suppressed lint.

## `mod tests;`

### `fn the_body_is_pinned_byte_exact_and_states_the_sign_out()`

**Why the snapshot is here rather than in `tests/notifications.rs`**, which task 8 lists
it under: [`render_password_changed_body`] is private and
[`build_password_changed_message`] is `pub(crate)`, so no integration binary can render
a body to pin, and `CapturingEmailSender` records only the recipient. Technical-spec §19
lists this under **Snapshot** rather than under that file's criteria, which is the tier
it belongs to; the integration file's module doc says where it went.

**Why a snapshot when [`the_body_renders_the_template`] already compares against the
macro.** That test pins the render against the template in the same file, so editing the
template keeps it green — which is correct, it is a test of the *render*. The snapshot is
the second place the wording lives, so a wording change fails until somebody accepts the
diff. That acceptance is the "reviewed change" the criterion asks for (`testing.md`:
accepting a snapshot is a deliberate act, not a formality).

The two assertions after it are not decoration. `insta` normalises an inline snapshot —
it dedents and drops the leading and trailing newline — so the snapshot alone cannot
speak for the body's final `\n` or for trailing whitespace on any line; the byte count
closes both. And an accepted diff that quietly *deleted* the sign-out sentence would pass
a snapshot test, which is why the sentence criterion 5 actually names is asserted
separately from the bytes that happen to contain it today.

### `fn the_from_header_comes_from_configuration()`

> `let from = headers`

Display name and address are asserted separately rather than against one rendered
line: lettre quotes a display name containing a space, and pinning that quoting
style would make this a test of lettre's formatter instead of a test that the
identity came from configuration.

### `fn the_body_states_the_change_the_sign_out_and_the_way_back()`

> `assert!(`

The three things technical-spec §4 requires the message to say. Asserted as
phrases rather than byte-exactly: the byte-exact pin is criterion 5's `insta`
snapshot in `the_body_is_pinned_byte_exact_and_states_the_sign_out` above, and
repeating the whole body here would mean two snapshots to accept for one reviewed
wording change.

### `fn the_body_carries_no_code_and_no_link()`

> `assert!(`

Criterion 4's two message-specific halves. The shared invariants — every line
under 76 bytes, ASCII, no HTML tag, no scheme in *any* message — are asserted once
over the enumeration of all bodies rather than copied per message (§3.1,
criteria 8 and 9); the `7bit` assertion below is this message's own check on the
line-length consequence.

### `fn a_refused_recipient_is_a_notify_error_carrying_nothing()`

> `let rejected = build_password_changed_message(`

This message goes to an address loaded from the account rather than typed into a
request, so a header injection here is less reachable than in the reset flow — but
the property being pinned is that this builder goes *through* `envelope::build`
rather than assembling headers of its own, which is what makes the injection
defence, the content type and the error shape inherited rather than re-written
(technical-spec §3.1).

> `let rendered = format!("{rejected} {:?}", rejected.source_chain());`

The rendered form includes the cause chain, because that is what a call site logs:
a leak added around the error would not show in `Display` alone.
