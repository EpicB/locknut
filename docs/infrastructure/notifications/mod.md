# `src/infrastructure/notifications/mod.rs`

D97's home for `Infrastucture.Notifications` — the `EmailNotificationsEngine` and
`SMSNotificationsEngine` analogues, both of which now exist. Like `src/utilities/redis/`, this
`mod.rs` is the module's public surface and holds no logic (code-style §8). The two held
transports live in [`mail`](email::mail) and [`sms`], and everything above this module reaches them
through the re-exports below.

Split by what each part needs rather than by size alone (code-style §8), along one line:
I/O on one side, purity on the other. [`mail`](email::mail) holds the SMTP transport and the
`IEmailSender` implementation over it — the half that talks to a relay. Everything else
is pure, has unit tests, and needs no network: `envelope` owns the assembly every
outbound email goes through, and one module per message — `password_reset` and
`password_changed` — supplies the subject and body that distinguish it
(outbound-notifications technical-spec §3.1, §6). A new email message is a new leaf
beside those two.

Everything but the two transports is crate-internal: nothing outside `notifications` assembles
a message, because callers reach this module through the trait and hand it *data*, never
rendered text.

### What that split turned out to mean once a second channel arrived

Outbound HTTP was deferred to Phase 3 and landed there, behind its own trait exactly as
D15 said it would. What the deferral note written here got wrong was the clause "nothing
here needs to change when it lands": the claim was about this module's *surface*, and the
surface is precisely what changed.

[`sms`] is a second I/O leaf, and it takes **no `envelope` and no message module of its
own** (outbound-notifications technical-spec §6). That asymmetry is what a reader of this
doc needs, and it is not an omission: the email half shares an envelope because there is
something to share — a `From` header assembled from configuration, a recipient address
parsed as the header-injection defence, a content type, and a transfer encoding that stays
7bit only while every body line is under 76 bytes. The SMS half has none of them. Its body
is one `&'static str` constant behind a render function inside `sms/client.rs`; there is no
subject and no header; the recipient is a
[`PhoneNumber`](crate::core::phone_number::PhoneNumber) already validated before the
seam is reached, so there is nothing here to parse; and the wire form is `reqwest`'s form
encoding rather than anything this crate assembles. An assembly step shared between one
channel and no other would name nothing. What would reopen the question is a *second* SMS
message — "one message and no envelope has nothing to share" is the condition `sms/client.rs`
states, and it is the condition that would stop holding.

So the line is "does it touch the network", not "is it email", and the invariants follow
it: `message_invariants` enumerates both channels' rendered bodies and holds ASCII, no URL
scheme and no HTML tag over all of them, with the 76-byte line rule over the email ones
alone.

## `mod message_invariants;`

[`password_reset`](super::email::password_reset), [`password_changed`](super::email::password_changed) and
[`sms`](super::sms::client) own what is true of *their own* message: the code appearing exactly once,
the six-digit run that must not appear in the follow-up, the wording, the `7bit` encoding of
one body, the GSM-7 alphabet and segment budget of another. What only this module has is the
**enumeration** — the claim that the set of bodies asserted on is the set of bodies this system
can actually send, **on either channel**, so a further message cannot ship with none of these
properties checked. That claim is what §3.1 means by calling the mechanism real rather than
nominal: without it, "the invariants are properties of the mechanism" is a sentence in a
document and four assertions in one file about one message.

The four are asserted by five tests, because criterion 8's line rule has both a number and a
consequence and they are not the same assertion:
[`every_line_of_every_email_body_fits_in_76_bytes`] is the number,
[`every_email_message_stays_7bit`] is what the number is for, and the second is strictly
tighter than the first. Its doc has the arithmetic and the reason both are kept.

**Three of the five reach every channel and two reach only email**, and [`Renderings`] is where
that is decided rather than at each assertion. ASCII, no URL scheme and no HTML tag are
properties of *text*; a 76-byte line and a `7bit` transfer encoding are properties of a MIME
body an SMS does not have, and §2 settles that the analogous constraint on that channel is a
segment rather than a line. Everything an SMS body needs **beyond** the three — the GSM-7
default alphabet, the 160-character segment, the six-digit run — is channel-specific and stays
in `sms/client.rs`'s own tests, which is the same division the two email messages already keep with
theirs.

### The enumeration, and what happens when somebody adds a message and forgets

Rust has no reflection over module items, so nothing here can discover a render function
that was never named. [`EVERY_MESSAGE`] is therefore a hand-written list, and a hand-written
list is exactly the shape that fails silently: whoever writes `src/infrastructure/notifications/account_locked.rs`
and does not add a line to it gets a green suite with the new body unchecked, which is the
failure this module exists to prevent.

**So the list is not trusted; it is audited, against the source tree, by two tests that
nobody has to remember to update:**

1. [`every_module_in_notifications_is_classified`] reads `src/infrastructure/notifications/` at test time and
   partitions every `*.rs` file in it across [`NON_MESSAGE_MODULES`] and the `module` field of
   [`EVERY_MESSAGE`]. A new leaf beside the existing ones — which is exactly what
   [`notifications`](super)'s module doc tells the next person a new message is — fails this test
   until somebody says out loud which of the two it is.
2. [`every_body_macro_in_notifications_is_enumerated`] scans those same files for every
   `macro_rules! …_body` declaration and requires each to appear in [`EVERY_MESSAGE`]. That
   catches the case the file census cannot see: a second message added *inside* a module that
   is already classified.

**The honest summary: this is "one obvious edit", not "covered by existing".** A further
message costs one [`EnumeratedMessage`] entry, in this module, in the one place that is
already a list of them. What the two censuses buy is that skipping the edit is **loud** —
the suite goes red, naming the file or the macro that has no entry — rather than silent.
"Covered with no edit at all" would need the bodies to be discoverable from source text, and
they are not: a body is a `format!` of a macro's literal with the message's own data
substituted in, and substituting data is the *normal* case here rather than the exception
(`password_reset_body!` takes three arguments; `password_changed_body!` takes none). Only
running the code produces the string these invariants are about. The SMS body *would* be
readable from source — it is a `const` — and that changes nothing: a discovery mechanism that
worked for one body shape would be one that silently stopped covering the other, which is the
failure this module is about rather than a step towards fixing it.

#### What this still cannot catch

Named here rather than left to be discovered, because an enumeration that quietly covers
only what somebody remembered is worth less than it looks:

- **A message rendered outside `src/infrastructure/notifications/`.** Both censuses read that one directory. §6
  fixes the layout and [`notifications`](super)'s doc says a new message is a new leaf in it; that
  is a convention, not an enforced property.
- **A channel [`Renderings`] does not yet name, and a channel's own rules.** This was the SMS
  bullet until 2026-08-03. `sms/client.rs` landed, the file census fired on it exactly as that bullet
  said it would, and the answer it pre-wrote is the answer taken: §2 settles that an SMS body
  is governed by segments rather than 76-byte lines, so the three text invariants carry over to
  it *through the enumeration* — a second SMS message inherits them by adding a line — and the
  two encoding ones do not, because an SMS has no MIME body and no transfer encoding for them
  to be about. `sms` is enumerated as a message and **not** filed under
  [`NON_MESSAGE_MODULES`], because it renders one.

  Two limits survive that, and neither is fixable here. A **third** channel is a third
  [`Renderings`] variant, and which invariants apply to it is a judgement made in that enum —
  the file census forces the question to be asked out loud, and cannot check the answer. And
  the enumeration carries only what is true of *every* body: a second SMS message would inherit
  ASCII, scheme and tag from here and inherit nothing about the GSM-7 alphabet or the
  160-character segment, which `sms/client.rs` asserts for its one body and would have to be extended
  to hold over two. That is the same limit `password_reset`'s "the code appears exactly once"
  has always had, stated for the channel that is newest.
- **A body macro named without the `_body` suffix**, which the macro census would miss. The
  file census is the net under it: the *module* is still unclassified, so the suite is still
  red.
- **A `macro_rules! …_body` written inside a block comment or a string literal**, which the
  scanner reads as a declaration ([`body_macros_declared_in`] skips `//` line comments and
  nothing else). That direction is fail-closed — a phantom macro demands an entry that cannot
  be written — so it is annoying rather than dangerous.

### Why a loop over data rather than `rstest` cases

`testing.md` prefers `rstest` to hand-rolled loops, because a loop reports one failure for
the whole set. It cannot apply here: `#[case]` and `#[values]` are attributes, so a
table-driven form would put the message list in *annotations*, where a third message is added
by editing every test rather than one list — the property this module is for. The loops
recover what `rstest` was buying by naming the message and the data in every assertion
message, so a failure still says which one broke and with what input.

### `struct EnumeratedMessage`

=== The enumeration ===========================================================

#### `body_macro: Option<&'static str>,`

**`None` is not a way out of that census**, because the census runs in both directions:
what it forbids is a `macro_rules! …_body` *declared* in `src/infrastructure/notifications/` with no entry here,
and writing `None` does not make a declaration disappear. What `None` says is that this
message's body is spelled some other way — `sms/client.rs`'s is a `const`, and its own doc argues
the case at length: `format!` is what forces a body with substitutions to be a macro, this
one has none, and there is no sibling SMS module for it to match the shape of. `Option` is
how this list accepts that without either demanding a rename or inventing a macro name the
census would then go hunting for.

A separate field rather than `{module}_body` derived from the one above: both email
messages happen to follow that naming today, and baking it in would turn a message that
names its macro differently into a forced rename instead of a one-line entry.

#### `renderings: Renderings,`

A `Vec` inside either variant rather than one rendering, because **substituted data is the
normal case**: `password_reset_body!` has three holes whose widths are set by
configuration, so one rendering of it would assert the invariants for the committed
defaults and nothing else. A message with nothing to substitute returns a one-element `Vec`
and needs no special case anywhere below.

### `enum Renderings`

Three of the five tests below are properties of the *text*: [`every_body_is_ascii`],
[`no_body_carries_a_url_scheme`] and [`no_body_carries_an_html_tag`]. They hold on any channel
this system acquires, and every variant here feeds them. The other two are properties of an
**email**: [`every_line_of_every_email_body_fits_in_76_bytes`] is a MIME line-length rule and
[`every_email_message_stays_7bit`] is a choice of transfer encoding. An SMS has neither a MIME
body nor an encoding to choose, so those two are not *waived* for it and are not quietly
*passing* for it — they are meaningless for it (§2), and this enum is where that is said once
rather than re-derived at each assertion.

The cost of the shape is one `match` arm per channel in [`every_body`]. What it buys is that a
**second SMS message inherits the three portable invariants by adding a line**, exactly as a
second email message does — which is the whole property this module exists for, extended to
the channel that arrived without it. A third channel is a third variant, and which invariants
apply to it is then a decision made here, in the open, rather than by whichever list somebody
happened to append to.

#### `Sms(fn() -> Vec<(&'static str, String)>),`

`String` rather than `&'static str`, although today's one body is a constant: §5 names a
language parameter as the expected next change to every message, and a rendering that
substitutes one allocates. The email arm has been that shape from the start.

### `const EVERY_MESSAGE: &[EnumeratedMessage] = &[`

> `EnumeratedMessage {`

The one module that is both a transport and a message, which is why it is enumerated here
and `mail` is not: §6 gives the SMS channel no message module of its own — a channel with
one message and no envelope has nothing to share — so the client and the body it sends live
in one file. The body is what decides the classification.

### `const NON_MESSAGE_MODULES: &[&str] = &[`

This list and [`EVERY_MESSAGE`]'s `module` fields together have to account for **every** file
in the directory. Adding a file to this list is a deliberate statement that it sends nothing —
which is true of the mail transport, of the shared envelope.

**`sms` is deliberately not on this list**, although it holds an HTTP client exactly as `mail`
holds a relay connection. Filing it here was the cheap answer and would have been a false one:
that module renders a body, and calling it a non-message module would leave this module's
central claim — that the set of bodies asserted on is the set of bodies this system can send —
true of email while still reading as though it were true of everything.

> `"mod",`

The module surfaces: re-exports and documentation, no logic (code-style §8).

> `"email/mail",`

The half that talks to a relay. It sends messages; it renders none.

> `"email/envelope",`

The shared assembly every message goes through (§6). It supplies the sender, the recipient
parse and the content type — never a body, which its caller hands it.

### `const NOTIFY_DIR: &str = concat!(`

The directory listing is the point — a new message is a new file — and no compile-time
mechanism can list a directory without a build script. The cost is stated rather than hidden:
these two censuses need the source tree beside the test binary. That holds for `cargo test`
and for CI, which compiles from the same checkout it runs; it would not hold for a binary
shipped somewhere else, and nothing does that with a test target.

### `const CODE: &str = "246813";`

=== The renderings ============================================================

### `fn password_reset_renderings() -> Vec<(&'static str, Message)>`

The extremes are **configuration-reachable, not type-reachable**: `otp_ttl_secs` and
`otp_max_attempts` are `u32` validated only non-zero (`validate_auth`), so `u32::MAX` is a
deployment away, and a line length that depends on a toml is not a line length one committed
default proves. The seconds and whole-minutes shapes are both here because `validity_phrase`
picks between them and they render different widths.

**How close that runs:** 63 bytes at the committed defaults, **74** at the widest — which is
the last byte an interior line may hold before `email-encoding` re-encodes the message
([`every_line_of_every_email_body_fits_in_76_bytes`]). The reset body has no headroom left for a
fourth substitution or a wider phrase on the `{validity}` / `{attempts}` line, and this is the
test that says so rather than a deployment discovering it.

> `let widest_whole_minutes = u64::from(u32::MAX / 60 * 60);`

The whole-minutes branch needs a multiple of 60; this is the largest one a `u32` holds.

### `fn password_changed_sms_renderings() -> Vec<(&'static str, String)>`

It calls the render function rather than reading the constant, for the reason that function
exists: it is the seam a language parameter lands on (§5), and it is what the send itself
calls, so this asserts over the string a provider would actually receive rather than over one
the send might one day stop using.

What is **not** here is everything that makes this channel different — the GSM-7 default
alphabet, the 160-character segment, the six-digit run. Those are `sms/client.rs`'s own tests, exactly
as the reset code appearing once is `password_reset.rs`'s: this module holds what is true of
*every* body, and a channel's own arithmetic belongs beside the body it bills.

### `fn every_email_rendering() -> Vec<(String, Message)>`

=== The bodies ================================================================

The two encoding invariants take this rather than [`every_body`], because they assert on a
serialised `lettre::Message` and the [`Renderings::Sms`] arm has none. That is a channel with
nothing for them to be about rather than a channel skipping them — see [`Renderings`], which is
the one place that distinction is argued.

### `fn every_body() -> Vec<(String, String)>`

The three portable invariants take this one. An email body has to be recovered from the
serialised message by [`body_of`], which undoes the transfer encoding; an SMS body is already
the text that goes on the wire, so its arm is the identity.

### `fn headers_and_body(message: &Message) -> (String, String)`

> `let (headers, body) = rendered`

Split at the blank line RFC 5322 puts between the header block and the body. `split_once`
takes the first occurrence, which is that boundary — a body's own blank lines are `\n\n`.

### `fn body_of(message: &Message) -> String`

`lettre::Message` exposes no accessor for the unencoded body — `formatted()` is the only way
out, and what it returns is the body *after* transfer encoding. That matters here more than it
looks: `email-encoding` picks an encoding precisely when one of these invariants is broken, so
asserting on the encoded form would report on a string the module never wrote. A
quoted-printable body is re-wrapped at 76 columns with `=` soft breaks — which would make
[`every_line_of_every_email_body_fits_in_76_bytes`] pass by construction on exactly the
message that broke it — and every non-ASCII byte in it is spelled `=C3=A9`, which would make
[`every_body_is_ascii`] pass on exactly the message that broke *that*.

So the encoding is undone rather than refused, and each invariant then fails on its own
account, naming its own cause. What cannot be undone is base64, and the assertion below says
what reaching it means rather than pretending it is impossible.

### `fn decode_quoted_printable(encoded: &str) -> String`

Checked against quoted_printable 0.5.2, the version lettre 0.11.22 encodes with, in text mode:
`needs_encoding` escapes `=` and every byte outside `\t` and ` `..=`~`, which includes the bare
`\n` these bodies are written with (`=0A`), and `append` inserts a soft break at column 76. A
hand-rolled decoder rather than the crate: `quoted_printable` is lettre's transitive
dependency, not one this crate may name, and requesting a dev-dependency for twelve lines
would be the more expensive answer.

### `fn every_line_of_every_email_body_fits_in_76_bytes()`

=== The invariants ============================================================

[`every_email_message_stays_7bit`] is the tighter half of the same rule and the one that fires
first in practice; this is the one that keeps holding if the encoder's threshold ever moves.
Neither subsumes the other, and that test's doc has the arithmetic.

**Email only, and the name says so.** A 76-byte line is a MIME rule about a body a relay will
re-encode; an SMS has no MIME body, and its analogous limit is a 160-character *segment* that
counts the whole message rather than a line of it (§2). `sms/client.rs` pins that where the billing
is. This taking [`every_email_rendering`] is what keeps the two from being confused for one
rule with two numbers.

### `fn every_email_message_stays_7bit()`

**It is strictly tighter than 76, and that gap is the reason both tests exist.** Reading
`body/chooser.rs` in email-encoding 0.4.2: `line_too_long` measures each line *including* the
`\n` that precedes it, so a first line of 76 bytes and any later line of **75** already flip
the message to quoted-printable. A 75-byte interior line therefore satisfies
[`every_line_of_every_email_body_fits_in_76_bytes`] and fails here — which is the correct
outcome, because the invariant the spec cares about is the encoding, and 76 is its stated
proxy.

The reverse gap is why the scan is kept: if a version bump raised that threshold to RFC 5322's
998, this test would pass a 400-byte line and only the scan would say no.

Distinct from `password_reset.rs`'s and `password_changed.rs`'s own `7bit` tests, which pin
the header of one serialised message each and stay exactly as they are. This one holds over
the enumeration, including over renderings those tests do not build.

**Email only, and unlike the test above this one could not be written for an SMS at all.** A
transfer encoding is a choice a MIME body's encoder makes; there is no encoder in the SMS path,
no `Content-Transfer-Encoding` to read back, and nothing an assertion here would be about
([`Renderings`]). The neighbouring question on that channel — does one character force the
whole message from GSM-7 to UCS-2 — is real, is not this one, and is `sms/client.rs`'s.

### `fn every_body_is_ascii()`

The rule is one rule and the consequence of breaking it is per channel, which is why the
failure message names both: on email a non-ASCII byte costs the `7bit` encoding, and on SMS it
re-encodes the whole message to UCS-2 and drops the segment from 160 characters to 70. `sms/client.rs`
holds the strictly tighter form of the same question — ASCII is *not* a subset of GSM-7 — and
this is the one a reader looking for "is this ASCII" finds answered by name.

### `fn no_body_carries_a_url_scheme()`

**Sharper on SMS than on email**, which is why it is the same test rather than a second one: a
text message reading "your password changed, tap here" *is* the smishing template verbatim, and
the SMS body spends 21 of its 160 characters promising that we never send links — a promise
worth nothing if a later edit adds one.

> `let haystack = body.to_ascii_lowercase();`

Lowercased rather than matched case-insensitively per needle, so `HTTPS://` cannot
walk past a lowercase list. Safe on any input: `to_ascii_lowercase` leaves non-ASCII
alone, and `every_body_is_ascii` owns that question anyway.

### `const URL_SCHEMES: &[&str] = &[`

An explicit list rather than a general "letters then a colon" rule, which would fire on
ordinary prose — `Note:`, `Warning:` and any sentence a future message writes are all
scheme-shaped. `://` is the backstop: an unlisted scheme still has to be spelled that way to
be a URL a mail client will linkify.

### `fn no_body_carries_an_html_tag()`

On SMS there is no content type to get wrong at all, so the rule is not about rendering there:
it is that `<a href=` is a link by another name, and handsets and gateways linkify. Same
assertion, same reason underneath, one channel's worth of markup less.

### `fn html_tag_in(text: &str) -> Option<String>`

The rule catches `<b>`, `</p>`, `<!doctype`, `<?xml` and `<a href=…>`, and does not fire on a
bare `<` used as prose or arithmetic. Its known false positive is an address or URL written in
angle brackets — `<person@example.com>` reads as an opening tag — which is stated rather than
engineered around: a body wanting one can write it without the brackets, and a body wanting a
URL fails [`no_body_carries_a_url_scheme`] first.

### `fn every_module_in_notifications_is_classified()`

=== The two censuses ==========================================================

### `fn every_body_macro_in_notifications_is_enumerated()`

It reads the `Some`s of [`EnumeratedMessage::body_macro`] and is unmoved by the `None`s, which
costs it nothing: the direction that matters is a *declared* macro with no entry, and an entry
declaring no macro cannot hide one. A message whose body is not a macro — `sms/client.rs`'s `const`,
today's only one — is audited by the file census instead, which is the census that can see a
whole module.

### `fn body_macros_declared_in(source: &str) -> Vec<String>`

Separated from the files it is aimed at so it can be tested against input designed to break
it — the difference between a scanner known to skip a commented-out declaration and one that
has merely never met one.

Line comments are skipped because `src/infrastructure/notifications/` discusses `macro_rules!` in prose constantly:
both message modules carry a doc section arguing why their body is a macro. Block comments and
string literals are **not** skipped; this module's doc records that as a fail-closed
limitation.
