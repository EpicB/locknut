# `src/infrastructure/notifications/email/envelope.rs`

One function, [`build`], and the three constructors for the ways it can refuse. It owns
the message-independent half of a send — the `From` mailbox assembled from
[`SmtpSettings`], the recipient parse, the subject, the plain-text content type — and
knows nothing about which message is being sent. A message module supplies a subject and
a rendered body; everything else is here.

**Pure, and no I/O.** No socket, no clock this depends on, no `self`. That is why it is
its own module rather than a section of [`mail`](super::mail): `mail` is the half that
talks to a relay, and this is the half a unit test can call directly
(outbound-notifications technical-spec §6). Putting the assembly beside the transport
would erase the split [`notifications`](crate::infrastructure::notifications)'s own module doc claims between the two.

**What a second message inherits by calling this.** The address parsing that is the
header-injection defence, the `text/plain` content type, the `From` identity coming from
configuration rather than from source, and the three rejections below — none of which it
writes for itself, and none of which it can get subtly different. That inheritance is
precisely what technical-spec §3.1 means by "templated": one envelope, one
`macro_rules!` body per message, and the invariants asserted once over the set. It is not
a template *engine*, and §3 records why there will not be one.

**Nothing here logs.** There is no `tracing` call in this module and there must not be
one: `to` is PII, and `body` is whatever a message rendered into it — for the reset
message, a live credential. security.md §2 `\[HARD\]` names both. That also rules out
`#[tracing::instrument]` on [`build`], since the attribute records every argument it is
not told to skip.

## `pub(crate) fn build(`

The `From` header is built from configuration — [`SmtpSettings::from_address`] and
[`SmtpSettings::from_name`], the two values `MailTransport::build` used to discard — so
a deployment changes the sender identity in a toml and not in this source file.

`to` is **attacker-influenced**: in the forgot-password flow it is whatever address the
request named. It is therefore parsed into a [`Address`] rather than pasted into a
header, and that parse is the header-injection defence — lettre's address grammar
rejects a CR, an LF, and everything else that would end a header line early. The
display-name and subject positions are covered a second way, by lettre's `RFC 2047`
header encoder, which encodes a control character rather than emitting it.

`subject` is `&'static str` for the reason [`AppError::Notify`]'s channel is: technical-
spec §3 fixes message text as compile-time literals, and the type is what keeps a subject
from quietly becoming runtime data — a value read from a row, or worse, interpolated from
a request. `body` is a `String` because it is a `format!` of literals with the message's
own data substituted in, which is a different thing from the wording being data.

> `let from = Mailbox::new(Some(smtp.from_name.clone()), sender);`

An empty `from_name` is not an error: lettre omits a blank display name and emits the
bare address, which is what a deployment that leaves the name unset should get.

## `fn sender_rejected() -> AppError`

A boot-time misconfiguration that only surfaces at send time, because `validate_smtp`
refuses a blank sender (D103) and does not parse one that is set. The setting to correct is
`APP__SMTP__FROM_ADDRESS`, and it is named **here** rather than in the returned error:
[`AppError::Notify`] carries a channel and nothing besides, which is the same constraint
that makes a recipient address unparkable in it (outbound-notifications technical-spec
§14). The three constructors below therefore return equal values, and which one fired is
recorded by the name at the call site and by these comments — the honest cost of a variant
that cannot hold a runtime string.

It no longer mirrors `mail.rs::transport_rejected`, which is a *boot-time* transport
failure and stays on the coarse `AppError::Database` path this one has left.

## `fn recipient_rejected() -> AppError`

**The address is not in the error and now cannot be**: this value is whatever the
forgot-password request named, so it is both PII and attacker-supplied
(security.md §2 `\[HARD\]`). Withholding it used to be a property of the string this
function wrote; with [`AppError::Notify`] it is a property of the type, which has no field
a `String` fits in (§14). What an operator gets is the channel; correlating it to a person
is `user_id` and a timestamp at the call site (password-reset technical-spec §11).

## `fn message_rejected() -> AppError`

**Unreachable through [`build`] as written, and kept anyway.** This doc said the opposite
until the outbound-notifications slice — "reachable, not defensive: an address whose
domain is non-ASCII cannot be put in an envelope without `SMTPUTF8`, and lettre reports
that here rather than at parse time" — and that was checked against the source and found
to be false. Recorded rather than quietly deleted, because a claim a reader would
otherwise re-derive is worth one paragraph.

Against **lettre 0.11.22**: `MessageBuilder::body` fails only on a missing `From`, on more
than one `From` without a `Sender`, and on an envelope with no recipient. [`build`] sets
exactly one `From` and exactly one `To`, both after a parse that has already succeeded, so
none of the three can happen. The non-ASCII case named above is real but lands elsewhere:
`Address::check_domain` runs a domain through IDNA and *accepts* a non-ASCII one, storing
it verbatim, and the `SMTPUTF8` refusal is `Envelope::has_non_ascii_addresses`, called from
`transport/smtp/client/async_connection.rs` at **send** time — which is `mail.rs`'s
`relay_refused`, not this.

It stays for two reasons. It is the honest answer if lettre's builder ever gains a failure
mode — a version bump then changes nothing here, and the alternative is discovering the
new branch by reading a panic. And deleting it means asserting that the `Result` `body`
returns cannot fail, with an `unwrap` or an `expect`, on a path a handler reaches — which
CLAUDE.md rule 1 forbids outright. Its unit test therefore drives this constructor
directly and says so; there is no input to [`build`] that would reach it.

The library's own error is discarded rather than wrapped, for the reason
[`AppError::Notify`] records: `source_chain` renders a cause straight into a log line, and
this one can quote the address (security.md §2).

## `mod tests;`

### `fn assert_channel_only_and_leaks_nothing(rejected: &AppError, secrets: &[&str])`

The rendered form includes the cause chain, because that is what the call site logs —
a leak added *around* the error would not be visible in `Display` alone.

### `fn a_well_formed_envelope_assembles()`

> `let (headers, body) = rendered`

Split at the blank line RFC 5322 puts between the header block and the body:
"in a header" and "in the body" are different questions about the same string.

### `fn a_from_address_that_will_not_parse_is_a_notify_error()`

> `let mut settings = smtp_settings();`

The first of the three places a message can fail to be built (criterion 10):
configuration `validate_smtp` does not parse, discovered at send time.

### `fn a_recipient_that_will_not_parse_is_a_notify_error()`

> `for injection in [`

The second: the one input an attacker chooses. Each of these would add a header of
their choosing if the value were pasted into the message instead of parsed, so the
parse failing *is* the defence — `password_reset`'s injection test asserts the same
property from the far side of the function that calls this one.

### `fn a_message_the_library_refuses_is_a_notify_error()`

> `let rejected = message_rejected();`

The third, driven through the constructor rather than through `build`: no input to
`build` reaches it, and `message_rejected`'s own doc is where that is established
against lettre 0.11.22 and why the branch is kept regardless. Faking an input that
cannot exist would make this a test of a mock, and `#[ignore]` has no condition to
name (CLAUDE.md rule 10), so what is asserted is what the branch guarantees: the
value it returns, which is the half a caller logs.

All three constructors return equal values by design — §14's `&'static str` field is
what makes an address unparkable, and equality is its stated cost. Criterion 10's
"distinct failure" is therefore answered by the constructor name at the call site,
not by the value.
