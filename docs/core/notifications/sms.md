# `src/core/notifications/sms.rs`

## `pub trait ISmsSender: Send + Sync`

[`IEmailSender`]'s rule applied to a second channel, which is the whole of the design. §2
settled that the unit of design is the *message* and not the text: "password changed" is one
message with two renderings, so carrying it over a second channel is a method with the same
data on a second seam, and there is no shared template because there is no shared text. A
`send(to, body)` is refused here for [`IEmailSender`]'s reason and for one of its own — an
SMS body is billed in segments (160 characters of GSM-7, 70 of UCS-2), so a caller composing
the text is a caller who can double an invoice by adding one character that is not GSM-7,
and nothing above this line would show it (§2).

### This trait has no production caller, and that is the slice's stated limit

Not an oversight and not an unfinished wiring. **Nothing in this repository stores a phone
number**, so nothing can construct the [`PhoneNumber`] this method takes; the only number
the process holds at all is `SmsSettings::from_number` (§12), which is the *sender*. The
callers of this trait are its tests — the `MockISmsSender` used below, and the mock-server
tier that exercises the impl.

The alternative was considered and is worse. Giving it a caller means a phone number on an
account, and an **unverified** number on an account is a way to make this service send a
text to a stranger, on our bill, at a rate the sender chooses — security.md §9 \[HARD\] is
exact about it: *"OTP and email sends are throttled per recipient. Unthrottled SMS is a
bill."* Verification is a flow of its own — send a code, confirm it, record a `verified_at`
— and folding it in here would have doubled the slice and put a new PII column into a spec
whose other half is about message text. §21.1 asked the question and was answered on
2026-08-03: **no caller, deliberately**; a number on an account is its own spec.

**No provider is chosen either** (§21.2, answered the same day). The request the impl sends
is the most widely documented *shape*, explicitly provisional, with no account behind it.
That costs this contract nothing, which is the point of it being a contract: a different
provider is a different module behind this trait (D15), so the provisional part is confined
to `src/infrastructure/notifications/sms/client.rs` and none of it is visible here.

### What would give it a caller, and what that caller has to read first

A verified phone number on an account — its own spec (§21.1), not an amendment to this one.
When it lands, two things belong in the same commit as the first call, and neither is
discoverable from this signature:

1. **`rl:sms:{recipient}` has to exist first** — a recipient throttle mirroring
   `rl:mail:`'s, with a budget of its own, *before* the caller ships (§18). Neither send
   this slice adds is throttled, and both are safe for reasons that do not survive a
   caller: the email notice can only follow a reset that was itself gated three ways, and
   this one is bounded by having nobody to send to. A first caller removes the only bound
   this channel has.
2. **§21.1's verification question has to be answered**, because an unverified number is
   the hazard above and no throttle repairs it — a per-recipient budget bounds how often
   this service texts a stranger, not whether it does.

The enforcement is not this paragraph. Criterion 24 is a test asserting that no production
source calls this method, so a first real caller has to **delete that test deliberately** —
which is the moment these two obligations get read, by force rather than by diligence.

### Why this is not the empty thing D21 refused

It is the second time the project has met "build the capability with nothing behind it, or
do not", and the first time — D21, on `src/utilities/realtime/` — refused. The answers differ because
the situations do, and the argument is recorded here because the next reader will ask
exactly this question (§8).

D21 declined an empty directory "standing in for a design not yet made", and cited
`AppError::Cache` — a variant nothing produces — as the same principle. Neither reading
reaches this. The impl behind this trait — [`SmsClient`](crate::infrastructure::notifications::SmsClient) — has
**observable behaviour**: it makes one specific HTTP request and classifies the response
four ways, and every part of that is exercised against a real local server rather than
asserted. And D20 anticipated this exact state when
it wrote that a third-party client's readiness *"is proven the first time it is actually
used (Phase 3), not by a synthetic probe"* — a client constructed at boot, held in
`AppState`, and never contacted is what that decision describes, not a gap in it. So
`/health/ready` gains no row for this (§16, D20), and the absence is D20's rather than an
omission of this slice's.

### Why a held, uncalled trait builds under `-D warnings`

Mechanically rather than hopefully, and it is worth writing down because it is the property
the paragraphs above rest on: `src/` is a **library** crate (`src/lib.rs`) with a thin
binary over it, so every `pub` item here is the library's API and `dead_code` does not fire
on it. The box that added [`PhoneNumber`] confirmed that empirically, its only non-test
consumer being this signature. It **stops being true if the crate ever becomes
binary-only** — at which point this trait and its impl start warning, and the answer is not
an `#[allow]` (CLAUDE rule 3) but the caller §21.1 defers.

### The implementation, and where it is held

[`SmsClient`](crate::infrastructure::notifications::SmsClient) in `src/infrastructure/notifications/sms/client.rs`, built from `SmsSettings` at
boot and held on `AppState` as `Arc<dyn ISmsSender>` with a `FromRef` impl (§8, D15) — **not** a
constructor dependency of a service, which is the one structural difference from
[`IEmailSender`]. That trait is held one layer down because the auth service sends mail;
this one has no service to be a dependency of, and putting it on the state is literally what
D20's "constructed at boot, held in `AppState`, and never contacted by a health probe"
describes. Unit tests use the `MockISmsSender` `automock` generates, as every
other contract is used.

### `async fn send_password_changed(&self, to: &PhoneNumber) -> Result<(), AppError>;`

[`IEmailSender::send_password_changed`]'s message over the other channel, and
deliberately the same *message* rather than a shortened copy of the same *text* (§2):
the two renderings share their data and nothing else, because a subject line does not
exist here, a greeting and a sign-off are billed, and one character outside GSM-7 turns
the whole body into UCS-2 and less than halves what fits in a segment.

**The number is the whole of the data**, as the address is for the email notice (§4):
no timestamp, no location, no device. Each of those is either PII with no business in a
notification or a value an attacker controls, and a notice whose details are wrong is
worse for the person reading it than one that says only what is certainly true.

#### `&PhoneNumber` and not `&str`, and there is deliberately no `Display`

The type *is* the boundary check (§9): the field is private and
[`PhoneNumber::parse`] is the only constructor, so **this method is not callable with
an unvalidated number**. A `&str` parameter would be one that some later call site
fills from a column or a request body without validating, and the consequence of that
is not a 422 — it is a paid message delivered to whoever the digits turned out to name.

The same type carries the logging rule. A number is PII on exactly the terms an address
is (security.md §2 \[HARD\]), and [`PhoneNumber`] has a **redacting `Debug` and no
`Display`**, so `warn!(%to, …)` and `format!("… {to}")` do not compile. That absence is
load-bearing rather than an omission: adding a `Display` for convenience would silently
re-open every log line on this path, which is the hazard §13 exists to close and the
one the sentinel log-capture tests watch. Read the value back with
[`PhoneNumber::as_str`] — one token to grep for, and one place to review.

## `mod tests;`

### `async fn the_sms_sender_is_mockable_and_carries_a_validated_number()`

> `let mut sms = MockISmsSender::new();`

The second seam's shape, pinned before anything is built behind it: `automock`
generates a working `MockISmsSender`, and the `withf` predicate *sees* the
`&PhoneNumber` — the property the localization and reference-data tests pin for
`&LanguageCode` and `&LookupType`, and the one a request-shape test needs in order
to assert which number reached the provider.

The predicate reads the argument through `as_str` rather than `{:?}` deliberately:
`PhoneNumber`'s `Debug` redacts (outbound-notifications technical-spec §9), so a
predicate written against a rendering would compare two `[redacted]`s and admit
every number.

### `fn the_sms_seam_cannot_be_handed_an_unvalidated_number()`

> `for unvalidated in ["(555) 010-0100", "07700 900123", "555-010-0100", "", "+"] {`

Why the signature takes `&PhoneNumber` and not `&str` (§8, §9). There is no way to
reach `send_password_changed` with any of the strings below, because the only
constructor for its argument refuses them — the check is the type rather than a rule
some later call site has to remember. A `&str` parameter would make this test
unwritable, which is the whole argument for the newtype: what it prevents is not a
422 but a paid message delivered to whoever the digits turned out to name.

### `async fn the_sms_seam_is_callable_through_an_arc_dyn_and_refuses_with_a_value()`

> `let mut refusing = MockISmsSender::new();`

`AppState` holds this as `Arc<dyn ISmsSender>` (§8, D15), so what is pinned is the
*erased* call: `_ASSERT_DYN` proves the trait is dyn-compatible at compile time, and
this proves async-trait's boxed future actually resolves through the `Arc`.

The refusal is the second half. A provider failure is an `AppError` a caller may
inspect, never an `anyhow` and never a crash (code-style §3 [HARD], CLAUDE rule 1),
and `Notify { channel: "sms" }` is the variant §14 defined for it — whose
`&'static str` payload is what makes it impossible for the recipient's number to
ride along inside the error and out through a log line (security.md §2 [HARD]).
