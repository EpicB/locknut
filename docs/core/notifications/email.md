# `src/core/notifications/email.rs`

## `pub trait IEmailSender: Send + Sync`

That shape is the load-bearing decision here, and it is not the obvious one. A
`send(to, subject, body)` seam looks more general, and is worse: it pushes rendering *up*
into the calling service, which makes the caller responsible for the wording of every
message — and then Phase 3's i18n slice has to change every caller. Because rendering
lives **inside** the sender, swapping a `format!` for a translated resource lookup is a
change to one function body and nothing above it moves. The accepted cost is the obvious
one: a second message is a second method here, not a second call to an existing one.

What the absence of translation tables actually forecloses is **the recipient's
language**, and only that. `users` carries no language column, so even a fully translated
sender would have nothing to key on. This doc forecast that the Phase 3 i18n slice would
have to add one (or default it); **it landed and did not**, and the outbound-notifications
slice then owned the question and declined it too — with a reason the forecast did not
have, so the correction is worth more than the deletion would be. The reason is that a
language has to be *data the sender is handed*: both messages are English literals with
nothing to key on, and the request header is not an answer because a spawned send has no
request left to read one from by the time it renders (outbound-notifications
technical-spec §5, which also records the condition that will settle it — the first body
that exists in two languages, and the column goes on `users` at that point because a
Phase 4 background send has no request at all). What the forecast got right is the part
that mattered: at that point [`IEmailSender::send_password_reset`] either grows a language
parameter or reads the language off the account the caller has already loaded. Both are
**additive**: nothing written here has to be undone.

Two implementations will exist, and **no `cfg(test)` attribute and no configuration flag selects
between them** (technical-spec §8): `MailTransport` in `src/infrastructure/notifications/` (the next task box),
and a capturing sink that lives in `tests/common/mod.rs` — in the harness, **not** in
`src/`, since it needs only this trait and [`AppError`], both public. Selection is made by
whoever assembles the state and constructs the service: `main.rs` hands over the
transport, the integration harness hands over the sink, and neither knows the other
exists. That is exactly what the D15 registry pattern is for, and it is why there is no
production code path branching on "am I a test". Unit tests use the
`MockIEmailSender` `automock` generates, as every other contract is used.

### `async fn send_password_reset(`

Every argument is *data the message is built from*, never built text: `ttl` and
`max_attempts` are in the signature because the body has to tell the recipient how
long the code lasts and how many attempts it allows (technical-spec §7), and turning
those into words is this method's job, not its caller's.

`to` is the canonical email the DTO produced (D27) — the same value the account
lookup used. `code` is a **live credential**: security.md §2 names OTP codes
explicitly, so an impl may put it in a message and must never put it in a log line,
and the same holds for `to`, which is PII.

`max_attempts` is **`u32`, deviating from the `u8` technical-spec §7's snippet
shows**. The setting landed in the previous box as `AuthSettings::otp_max_attempts:
u32`, matching every neighbouring threshold in `AuthSettings` and the `max_attempts`
parameter of [`Repository::charge_attempt_and_consume_match`](crate::infrastructure::persistence::Repository),
so narrowing here would buy nothing and leave a truncating conversion sitting at the
call site. `ttl` is a [`std::time::Duration`], for the same reason
`services/general/rate_limit.rs`'s windows are: it is a span built from a `*_secs` setting for
display, not an offset added to a timestamp, and `Duration::from_secs` is total where
`chrono::Duration::seconds` panics outside its range (CLAUDE rule 1).

### `async fn send_password_changed(&self, to: &str) -> Result<(), AppError>;`

The second message, and the one that makes the "one method per message" rule above
something the code does rather than something it says (outbound-notifications
technical-spec §2, §7). Nothing about the first method moved to accommodate it, which
is the property that shape was chosen for.

**The address is the whole of the data** (§4). No timestamp, no IP address, no user
agent, no location: each is either PII this process has no need to put in a message, or
a value an attacker controls, and a notice whose details are wrong is worse for the
person reading it than one that says only what is certainly true. There is
correspondingly nothing here for an implementation to get wrong except *which mailbox*,
and `to` is the account's own address — the one the reset just completed against, not
one a request named.

`to` is PII on the same terms as the first method's, so an implementation may put it in
an envelope and must never put it in a log line (security.md §2 `\[HARD\]`). Unlike the
first method there is no credential in the signature at all, which is a consequence of
the message and not a relaxation: this notice deliberately carries no code and no link
(§4), so a reader who has just been phished finds neither in the mail about it.

## `mod tests;`

### `async fn the_email_sender_is_mockable_and_carries_the_message_data()`

> `let mut mail = MockIEmailSender::new();`

The substitutability the service-level units will rely on (password-reset
technical-spec §7, §8): a mocked sender admits or refuses with no relay in reach.
The `withf` predicate is the point of the test — it pins that the *data* crosses
this boundary and not a rendered subject and body, which is the property the
Phase 3 i18n slice depends on. The capturing sink the integration tier uses is a
different object entirely, in `tests/common/mod.rs`; nothing in `src/` selects
between them.

### `async fn a_refused_send_is_an_app_error_and_not_a_panic()`

> `let mut mail = MockIEmailSender::new();`

A relay failure is an `AppError` the caller may inspect, never an `anyhow` and
never a panic (code-style §3 [HARD], CLAUDE rule 1). The reset flow will spawn
this call and log the failure rather than surfacing it (technical-spec §14
decision 10), which is only possible because the failure is a value.

`Database` stands in for the coarse internal path `MailTransport::build` already
maps a rejected configuration onto; which variant the next box's impl actually
returns is that box's call, and this test does not pin it.

### `async fn the_password_changed_notice_carries_the_address_and_nothing_else()`

> `let mut mail = MockIEmailSender::new();`

The second message across the same seam, and the `withf` is again the point: the
signature's one argument is the account's address, so what this pins is that a
caller cannot hand the sender a rendered subject, a body, or a timestamp it would
have to be trusted with (outbound-notifications technical-spec §4, §7). The mock is
what the spawn in `AuthService::reset_password` will be unit-tested against.
