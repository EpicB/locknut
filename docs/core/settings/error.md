# `src/core/settings/error.rs`

This replaces both the `Errors` enum and the `ExceptionHandler` middleware of the
reference architecture (D6). Every [`AppError`] variant maps to exactly one
[`ErrorCode`] and one status; the match is exhaustive, so adding a variant without
extending the mapping is a compile error rather than a surprise in production.

Variants are added alongside the code that produces them, so the list is short by
construction rather than by oversight.

The reference `ExceptionHandler` serialized `exception.Message` and the exception
type name into the response. This does the opposite, and that inversion is the
point of the port: the body carries a stable code and a message written to be safe
to show, while everything diagnostic — the cause chain, the client-supplied value
that was rejected — goes to the log and only to the log (code-style §3,
security §2).

## `pub enum AppError`

### `InvalidSortKey`

Produced by `QueryOptions::order_by_key` (technical-spec §5). Rejecting an
unknown key rather than ignoring it is deliberate: a silently dropped
`ORDER BY` hands the client an unordered page and no way to find out why.

The `Display` string is fixed and does **not** name the key. That is a
decision, not an omission (technical-spec §11):

- The client sent the key, and exactly one key is resolved per request, so
  echoing it back tells the client nothing it did not already know. The code
  `INVALID_SORT_KEY` is the actionable part and it is in the body.
- A message that never varies stays greppable in a log and safe for a client
  to match on. A message containing arbitrary input is neither.
- Reflecting an unbounded, client-controlled string into a response body is a
  surface with no upside here. `serde_json` escapes it today; the first
  consumer that renders an error message as HTML, or splices it into a
  downstream query, inherits the problem. Declining costs nothing.

The key still has to reach an operator or "invalid sort key" is unactionable
at both ends — hence `log_detail`, which puts it in the `debug` log line and
nowhere else.

### `Database(#[from] sea_orm::DbErr),`

The `Display` string is deliberately opaque: a client can do nothing
differently for a pool timeout than for a constraint violation, and a finer
message leaks schema shape (security.md §11). The `DbErr` is the `source()` and
belongs in the log, never in the body.

### `EmailExists,`

Produced both by the service's pre-insert existence check and, as a backstop
when two registrations race, by the partial unique index surfacing a `DbErr`
that the service translates to *this* — every other `DbErr` stays
[`AppError::Database`] and 500, so the constraint name never reaches the body
(technical-spec §12, §15; security §11).

No client input: the colliding email is the one the caller just sent, so
echoing it back tells them nothing and hands an unauthenticated caller a
registration oracle. The code `EMAIL_EXISTS` is the actionable part.

### `Conflict,`

Produced by translating `SqlErr::UniqueConstraintViolation` at a service edge and
**never** by a pre-check (§6, decision 6): the index is the authority, a
read-then-insert is a check-then-act race under concurrency, and it costs a second
round trip in the common case where nothing collides. Every other `DbErr` stays
[`AppError::Database`] and a 500, so nothing else arrives here by accident.

**No payload, and that is the security property rather than an omission.** What a
translation function is holding at the moment it decides to produce this is a
constraint name, and a constraint name is schema: `ux_lookups_type_code` hands a
caller the table, the columns, and the shape of the index (security §11). This
variant has no field to park it in, so `log_detail` has nothing to return and the
body has nothing to render — the diagnosis stays in the `DbErr` at the point the
service dropped it. The colliding value needs no echoing either: the caller sent it
one request ago.

The `Display` is generic on purpose. The variant is not — and must not become — "the
value already exists": a later state conflict that is not a uniqueness collision
would make a specific message a lie in every log line it produced, which is exactly
the objection §11 raises against reusing [`AppError::EmailExists`] here. The client
branches on [`ErrorCode::Conflict`] and renders its own copy.

[`AppError::EmailExists`] renders the same 409 and is **deliberately not folded into
this one** (§11). The two are wire-indistinguishable and are not the same thing to
the code that raises them: `EmailExists` is shipped behaviour with its own
`ErrorCode`, which a client branches on to say "sign in instead" rather than "pick
another value", and it carries tests that pin that body. The fold would buy nothing
observable and would cost a distinction the log lines already make.

### `InvalidCredentials,`

Body and timing are byte-identical for both causes (technical-spec §7,
decision 4): distinguishing them hands an unauthenticated caller an account
enumeration oracle. The variant carries **no** data — nothing about the attempt
is safe to render or to log (security §2). The `Display` names neither cause.

### `Unauthenticated,`

Which of the three it was is a diagnostic distinction only; the client's
recovery ("obtain a valid token") is identical, and naming the reason on the
wire narrows an attacker's guesses. Carries no client input — a rejected token
in a log line is a credential-leak surface (security §2).

### `InvalidRefreshToken,`

Collapsed to one answer for the same reason as [`AppError::InvalidCredentials`]:
telling a caller *which* of the three failed is an enumeration and replay-probe
oracle. Carries no client input — the token itself must never reach a log
(security §2).

### `InvalidOtp,`

**Six causes, one answer.** Distinguishing them *in a log* is fine and useful;
distinguishing them *to the client* is the enumeration leak — "no live code" and
"wrong code" together tell a stranger whether an address is registered and
whether somebody is mid-reset on it, which is precisely what the flow's empty
202 and its response-time floor spend effort to hide.

**401, not 400.** Presenting a code is an authentication attempt, so failing it
is an authentication failure, and authentication failures return 401
(security §4). The code is a credential, not a malformed field; a malformed one —
not six ASCII digits — never gets this far, because the DTO rejects it at the
boundary as [`AppError::Validation`] (security §5).

**Its own variant, not a reuse of [`AppError::InvalidCredentials`].** Being
separate leaks nothing, because the endpoint only ever answers this one 401 for
all six causes — the distinction is between *endpoints*, which the caller already
knows it chose, not between causes within one. What it buys is a client that can
say "that code is not valid" on a screen where no password was typed, instead of
"invalid credentials".

Carries no data, and `log_detail` returns `None`: the log line gets the variant
name through `code`, and nothing the caller sent has anywhere to go — not the
email, which is PII, and emphatically not the code, which security §2 `\[HARD\]`
names in the never-log list beside passwords and refresh tokens.

### `Forbidden,`

Identical in body to every other 403 (security §4, §11): a caller learns that
they may not, never why, and never that the resource exists. Carries no client
input.

### `Validation`

Carries the **field names** that failed and only the names — never the values,
never the request body (security §2). The names are `&'static str` on purpose:
they are the DTO's own compile-time field identifiers, so the type makes it
*impossible* to park a client-supplied value here. `log_detail` logs the names
for the operator; the body carries the code alone, so the response says which
endpoint rejected the request but never what was in it.

### `RateLimited,`

Carries no client input; the code is the whole message. Retryable after a
back-off the client does not get to read off the body.

### `PayloadTooLarge,`

**Why the variant exists at all**, when `RequestBodyLimitLayer` already answers a
declared over-length body by itself: it answers with a *bare* 413 and an empty
body, short-circuiting before the handler, so a client that parses
`{"error":{"code":…}}` for every other failure on this API gets nothing to parse
for this one. A thin mapping layer outside each limit turns that refusal into this
variant, so the envelope is the same shape everywhere (§14.3).

Carries no data. The cap is a server setting, not a client's business — naming it
in the body tells a caller exactly how large a body it may send before the cheap
refusal stops firing, and the number is in the API documentation for the callers
who are not probing.

### `UnsupportedMediaType,`

**415, not 422.** 422 is what [`AppError::Validation`] renders, and its payload is
*field names* — `["file"]` says something about the file part was wrong and
nothing about what. A client has to distinguish "you sent no file" from "we do not
take TIFFs", because those are different sentences on a screen. 415 is also
literally what the status means.

Carries no data, and deliberately does not name the sniffed type, the declared
type, or the allowlist: the declared type is not consulted at all (§7), the
sniffed one is derived from bytes the caller sent one request ago, and the
allowlist is this API's documentation rather than an error body's job.

### `Storage(#[from] std::io::Error),`

Mirrors [`AppError::Database`] exactly, and for the same reasons. The `Display` is
opaque: a client can do nothing differently for a full disk than for a permissions
problem, and a finer message leaks internal paths (security §11). The
[`std::io::Error`] is the `source()`, so it reaches the log through
[`source_chain`](Self::source_chain) and nowhere else.

It reuses [`ErrorCode::Internal`] rather than adding a code of its own, which is
the same choice `Database` made: a distinct wire code would tell a client that the
failure was filesystem-shaped, and the shape of an internal failure is internal.

The `io::Error` this wraps must not be constructed with the sender's filename in
its message — the whole point of `source_chain` is that this text *is* logged, and
a filename is on security §2's never-log list (§15).

### `Notify`

**The `&'static str` is a security property, not a convenience.** It is the same trick
[`AppError::Validation`]'s `Vec<&'static str>` plays: a recipient address, a phone
number, and a message body are all runtime `String`s, so the type makes it
*impossible* to park one in this variant, by mistake or otherwise. `log_detail`
therefore returns a channel name and **can never return anything else**, and the
`Display` interpolates that same `&'static str` and has nothing else it could
interpolate. Both are guarantees of the type rather than of anybody's discipline —
which is what security.md §2 `\[HARD\]` needs them to be, since it names addresses and
codes in its never-log list.

**It maps to 500 and [`ErrorCode::Internal`] although no handler will ever render
it** — still true, but for two reasons now rather than one, because the sends stopped
being alike. The reset-code send is spawned and never awaited (D31, §15), so its value
dies at the WARN line the spawning service writes. The password-changed notice **is**
awaited — by the delivery worker (`src/utilities/workflows/worker.rs`, background-task-runner
technical-spec §7.2, D63), which is not a request: nothing is waiting on the other end
of it, so a value of this variant ends there as a WARN and a reschedule, or as an
ERROR and a buried row once the attempt budget is spent. Neither route reaches
[`IntoResponse`].

The mapping is defined anyway for two reasons: the matches in this file are
exhaustive, so a variant without one does not compile; and the day something *does*
surface a delivery failure to a caller — an admin surface that re-queues a dead letter
and waits for it is the shape to expect, background-task-runner technical-spec §8.3 —
it should get the same opaque answer
every other internal failure gets, rather than a bespoke one invented under deadline
(security §11).

It replaces the `AppError::Database(DbErr::Conn(RuntimeErr::Internal(…)))` workaround
the mail path used while email was the only channel — `notifications/email/envelope.rs`'s three
assembly rejections, and `notifications/email/mail.rs::relay_refused`, which followed one commit
later under the 2026-08-03 amendment to §14. That spelling was survivable with one
channel and stops being survivable at two: an operator greps for a database problem and
finds an SMS provider outage, and nothing in the line tells an SMTP refusal from an HTTP
one (§14). The channel is what makes that distinction, so it is the whole payload.

`notifications/email/mail.rs::transport_rejected` deliberately did **not** follow: it is a boot-time
configuration failure, pre-bind and logged rather than rendered, and it mirrors
`redis/operations.rs::url_rejected` and `persistence/context/pool.rs::sanitized` by construction.

Wraps nothing, and that is a decision. The constructors that produce it discard the
library error they saw rather than propagating it, because a mail rejection quotes the
envelope back and an HTTP client's `Display` can render the request URL — both of
which [`source_chain`](Self::source_chain) would put straight into a log line (§13
hazard 1). A cause added here later has to be a type whose `Display` is fixed text this
codebase wrote. The price is paid where the diagnosis is: a producer with something an
operator needs — `relay_refused`'s eight-way classification of what the relay did — logs
it at the point it is computed, in fixed text of its own, rather than parking it in the
value.

### `Internal`

A fault that is the service's own: not the database's ([`AppError::Database`]), not the
disk's ([`AppError::Storage`]), not a notification provider's ([`AppError::Notify`]). It is
for two of them (edge-hardening technical-spec §5): a panic caught while a request is being
handled (§8), and a request to a rate-limited route that arrives with no peer address on
it, which is a wiring fault and never a client's doing (§4).

**A variant of its own, because none of the three before it is true of these** (§13.9).
Each names a subsystem in its message — `database error`, `storage error`,
`{channel} notification failed` — and a panic is none of them. Dressing the fault as
[`AppError::Database`] tells the client and the log that a database failed. Building the
JSON by hand where the fault is caught would be a second renderer beside this file's one.

**The message is fixed, and the cause is the operator's.** The body is
`{"error":{"code":"INTERNAL","message":"internal error"}}` whatever the cause: a 500 body
says a 500 happened (security §11). `log_detail` returns the cause, so it is the `detail`
field of the `request failed` line, and nothing renders it. [`AppError::Validation`]'s
field names are the precedent for a static field that is logged and never shown.
[`AppError::Notify`]'s `channel` is static and logged too, but its message interpolates it.
The variant wraps nothing, so [`source_chain`](Self::source_chain) adds nothing and the
cause is the whole diagnosis.

**`&'static str` keeps a runtime string out, and that is all it keeps out.** A header's
value and a formatted message are `String`s, so neither can be parked here by mistake. A
panic raised from a bare string literal carries a `&'static str` payload, though, so the
type alone does not stop one being passed here. The rule is the producer's: the cause is
text written where the variant is built, and a panic's payload is never read to find it
(§8).

**`missing_guard_fault` is not migrated to it.** `src/web/middlewares/current_user.rs`
answers the same kind of fault — `CurrentUser` extracted on a route with no guard in front
of it, a wiring bug — with `AppError::Database(DbErr::Conn(RuntimeErr::Internal(…)))`, a
database error with no database behind it. That is the spelling this variant is the
alternative to, and it stays as it is here because the file is auth-agent's (§5). It is
not the only one: the `internal_fault` helpers in `web/extensions/jwt.rs`,
`web/extensions/refresh_token.rs`, `core/extensions/reset_code.rs`,
`core/extensions/password.rs` and `utilities/workflows/worker.rs` spell their faults the
same way, and none of them is migrated here either.

## `impl AppError`

### `fn code(&self) -> ErrorCode`

> `Self::Storage(_) => ErrorCode::Internal,`

The second variant to render `Internal`, and deliberately not a code of its
own (file-upload technical-spec §14.2): a client cannot act on "the disk
refused" any differently than on "the database refused", and saying which
one it was describes internal shape.

> `Self::Notify { .. } => ErrorCode::Internal,`

The third, on the same reasoning and with less at stake: no handler returns
this one at all, because a send is either spawned rather than awaited
(outbound-notifications technical-spec §14, §15) or awaited by the delivery
worker, which answers no client (background-task-runner technical-spec §7.2).
A wire code of its own would
tell a client that some *other* request's side effect failed, which is neither
its business nor anything it can act on.

### `fn status(&self) -> StatusCode`

> `Self::Database(_) | Self::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,`

One status, two variants, for the same reason they share an `ErrorCode`: a
database refusal and a filesystem refusal are the same event to a client,
and both keep their whole diagnosis in the `source()` chain that only the
log sees (file-upload technical-spec §14.2).

> `Self::EmailExists | Self::Conflict => StatusCode::CONFLICT,`

One status, two variants, and they stay two (technical-spec §11). A
registration colliding on an email and a write colliding on any other unique
index are wire-indistinguishable and are not the same event to the code that
raises them; the `ErrorCode` is what tells them apart, for a client that
offers "sign in instead" for one and "pick another value" for the other.

> `Self::InvalidCredentials`

One status, four variants: the transport does not distinguish an absent
token from a wrong password from a spent refresh token from a rejected
one-time code. Every one of them is a failed authentication (security §4).
The `ErrorCode` distinguishes them (they are separately actionable); the
HTTP status does not need to.

> `Self::UnsupportedMediaType => StatusCode::UNSUPPORTED_MEDIA_TYPE,`

415, not the 422 `Validation` renders: the client has to be able to tell
"you sent no file" from "we do not take that kind of file", and those are
different sentences on a screen (file-upload technical-spec §14.2).

> `Self::Notify { .. } => StatusCode::INTERNAL_SERVER_ERROR,`

A status for a variant no handler returns. Of the two sends that produce it,
one is spawned and its value logged and dropped (the reset code, D31) and one
is awaited by the delivery worker, which reschedules or buries the message
rather than answering anybody (background-task-runner technical-spec §7.2).
Neither reaches a response — but the match is exhaustive, and the answer
anything that one day *does* surface a delivery failure should give is the same
opaque 500 every other internal failure gets rather than one chosen later under
pressure (outbound-notifications technical-spec §14, security §11).

### `pub(crate) fn source_chain(&self) -> Option<String>`

`Display` on an `AppError` is written for a client, which for
[`AppError::Database`] means it says nothing at all. Logging `%self` alone
therefore loses the cause from the log as well as from the body, and a
production database failure becomes undiagnosable — the one moment the log is
all anyone has (technical-spec §11).

The whole chain, not one level: `DbErr` nests its real message one or two
`source()` levels down (`DbErr::Query` → `RuntimeErr::SqlxError` →
`sqlx::Error::Database` → the driver's message). This is the same walk
`persistence::context::pool`'s leak check performs, for the same reason.

Returns `None` when nothing is beneath — every variant that wraps nothing.

`pub(crate)` because the readiness handler logs a failed `ping()`'s cause the
same way [`IntoResponse`] logs a request failure's: one reviewed walk, one place
the "log the chain, never the URL" judgement lives (technical-spec §11).

> `rendered.push_str(": ");`

`: ` rather than a newline. One event is one line, or the line-oriented
half of every log pipeline turns this into four unrelated records.

### `fn log_detail(&self) -> Option<Cow<'_, str>>`

It goes in the log and never in the body; [`AppError::InvalidSortKey`] carries
the reasoning. [`AppError::Validation`] returns its **field names** and only the
names, never the submitted values (security §2); the `&'static str` element type
is what makes that guarantee mechanical rather than a matter of discipline. The
credential variants ([`AppError::InvalidCredentials`],
[`AppError::Unauthenticated`], [`AppError::InvalidRefreshToken`],
[`AppError::InvalidOtp`]) deliberately return `None` — a submitted email, token,
or one-time code in a log line is an enumeration and credential-leak surface
(security §2, whose `\[HARD\]` never-log list names OTP codes by name). What their
log line does carry is the variant name, through the `code` field of the event,
which is on the same section's safe-to-log list.

`Cow` because most detail borrows the error (a single rejected `key`), but a
validation failure joins several static field names into one owned string.

The match is exhaustive on purpose. A new variant holding client input has to
say here whether that input is worth logging, rather than inheriting a blanket
`{:?}` of the whole error — which is how a credential someone parked in a variant
ends up in a log line (security §2).

> `Self::NotFound`

No client input to log — either the variant wraps nothing, or the only
input it saw is a credential that must never reach a log (security §2).
`Conflict` is in the first group by construction: it has no field, so the
constraint name the service was holding when it produced this has no way
through to a log line either (reference-data-crud technical-spec §11).

> `| Self::Storage(_) => None,`

`Storage` is in the first group for the same reason `Database` is: its whole
diagnosis is the `io::Error`, which the log already gets through
`source_chain`, so a `detail` field would either duplicate it or invent
something. In particular it must not carry the filename — a filename is on
security §2's never-log list (file-upload technical-spec §15).

> `Self::Validation { fields } => Some(Cow::Owned(fields.join(", "))),`

Field names only, never the values, never the auth-endpoint body
(security §2). The `&'static str` element type means this line cannot
carry client input even by mistake.

> `Self::Notify { channel } => Some(Cow::Borrowed(*channel)),`

The channel, and nothing else is representable: the field is `&'static str`,
so a recipient address, a phone number and a message body — all runtime
`String`s — have nowhere to be parked (outbound-notifications technical-spec
§14). Same guarantee as `Validation`'s, for the same reason.

## `pub(crate) struct ErrorBody`

`pub(crate)` rather than private so the generated API document can name **one** envelope
schema that every error response references, instead of each operation carrying an inline copy
of the same object (openapi-document technical-spec §4). Nothing outside this crate can
construct or read one: the only producer is `into_response` below and the only other reader is
the document root. A plain comment and not a doc line, because the schema derive lifts doc
comments into the document and this reasoning is for the crate, not for a client.

## `pub(crate) struct ErrorDetail`

`pub(crate)` for the reason `ErrorBody` is, and reachable only through it.

## `impl IntoResponse for AppError`

### `fn into_response(self) -> Response`

> `let source = self.source_chain().unwrap_or_default();`

Three fields, and only the first of them can ever reach a client:
  `error`  — the `Display` impl, written to be safe to show
  `source` — the cause chain; `Database`'s entire diagnosis lives here
  `detail` — client input we decline to echo back
Internal detail is logged, never returned (code-style §3, security §2). The
body below is built from `code` and `Display` alone — neither `source` nor
`detail` is read again after this block, which is the asymmetry that makes
an opaque `Display` safe to have.

> `if status.is_server_error() {`

Both branches carry the same fields; only the level differs, because only
the level is about who gets woken. A 4xx that wraps a cause deserves that
cause logged too, at a level nobody pages on.

## `mod tests;`

### `async fn a_database_error_body_carries_no_sql_or_source_text()`

> `let sentinel = "no_such_table_ZZZ_sentinel";`

The `DbErr`'s text is diagnostic — a table name, a failing statement — and
belongs in the log, never in the response body (technical-spec §11). A
sentinel that appears nowhere else proves the body does not echo it: if the
opaque `Display` ever regressed to rendering the source, this string would
surface in the bytes below.

> `assert!(`

Guard against a false pass from an empty body: the safe, stable pair a client
branches on must still be present.

### `async fn an_invalid_sort_key_body_does_not_echo_the_rejected_key()`

> `let sentinel = "secret_sort_key_ZZZ";`

The rejected key is client-controlled and is logged, never rendered
(technical-spec §11). A sentinel key proves the body never reflects it.

### `fn conflict_maps_to_409_and_a_stable_code()`

> `let err = AppError::Conflict;`

409, not 422: a colliding value is well-formed input that conflicts with state,
and 422 is this application's boundary-validation status
(reference-data-crud technical-spec §11).

### `fn conflict_and_email_exists_share_a_status_and_keep_separate_codes()`

> `assert_eq!(AppError::Conflict.status(), AppError::EmailExists.status());`

The deliberate non-fold (§11). One status, because a client's transport-level
handling is the same; two codes, because the recovery it offers a person is not
— "sign in instead" against "pick another value". A future edit that collapses
the variants breaks this line rather than a body a test elsewhere pins.

### `fn conflict_has_nothing_to_log_and_names_no_constraint()`

> `let err = AppError::Conflict;`

The security property of the empty payload, from both ends. The variant holds no
field, so the constraint name the service was holding when it translated the
`DbErr` cannot reach the `detail` of the log event; and the `Display`, which is
the whole of the client-facing message, names no constraint, column, or table
(§11, security §11).

### `async fn a_conflict_body_is_the_stable_code_and_message_and_nothing_else()`

> `let response = AppError::Conflict.into_response();`

Byte-exact, because "no constraint name can reach the body" is a claim about the
whole body and not about one substring. With no payload there is no sentinel to
inject, so the assertion is that the body is exhaustively the pair a client
branches on.

### `fn invalid_otp_maps_to_401_and_a_stable_code()`

> `let err = AppError::InvalidOtp;`

401, not 400: presenting a code is an authentication attempt, so failing it
is an authentication failure (security §4; password-reset technical-spec §11).

### `fn payload_too_large_maps_to_413_and_a_stable_code()`

> `let err = AppError::PayloadTooLarge;`

413 is new to this enum. The exhaustive matches make a *missing* mapping a
compile error; only a test catches a wrong one (file-upload technical-spec §14.2).

### `fn unsupported_media_type_maps_to_415_and_a_stable_code()`

> `let err = AppError::UnsupportedMediaType;`

415, deliberately not the 422 `Validation` renders: "we do not take that kind of
file" and "you sent no file" are different sentences on a screen, and a
`Validation` payload of `["file"]` cannot tell them apart (§14.2).

### `fn storage_error_maps_to_500_and_the_internal_code()`

> `let err = AppError::Storage(std::io::Error::other("anything"));`

It reuses `Internal` rather than adding a code, which is `Database`'s choice
repeated: a distinct wire code would say the failure was filesystem-shaped, and
the shape of an internal failure is internal (§14.2, security §11).

### `fn storage_and_database_are_wire_indistinguishable_and_stay_two_variants()`

> `let storage = AppError::Storage(std::io::Error::other("anything"));`

The intended fold, stated from both sides. One status *and* one code, because a
client's recovery for a full disk and for a dead pool is identical; two variants,
because the `Display` a log line carries is not — "storage error" and "database
error" are what tell an operator which half of the write failed before they open
the cause chain.

### `async fn a_storage_error_body_carries_no_filesystem_detail()`

> `let sentinel = "/srv/uploads_ZZZ_sentinel";`

The `io::Error`'s text names an internal path, an errno, or both — diagnostic,
and on security §11's never-return list beside SQL. This is
`a_database_error_body_carries_no_sql_or_source_text` for the other half of the
write path, with a sentinel that appears nowhere else so a regression to a
source-rendering `Display` would surface it in the bytes below.

> `assert!(`

Guard against a false pass from an empty body: the safe, stable pair a client
branches on must still be present.

### `fn a_storage_error_keeps_its_cause_for_the_log_and_only_for_the_log()`

> `let sentinel = "/srv/uploads_ZZZ_sentinel";`

The other half of the asymmetry the test above pins. The `io::Error` is the
`source()`, so the operator gets it through `source_chain` — the same walk
`Database` relies on — while `log_detail` adds nothing, because everything there
is to say is already in the chain and a filename must never be added to it (§15).

> `assert_eq!(err.to_string(), "storage error");`

The client-facing half names neither the path nor the kind.

### `fn the_new_upload_variants_have_nothing_to_log()`

> `assert!(AppError::PayloadTooLarge.log_detail().is_none());`

Neither carries client input, so neither has a `detail` field to fill: the cap is
a server setting and the sniffed type is derived from bytes the caller sent one
request ago. The variant name reaches the line through `code` either way.

### `async fn the_new_upload_bodies_are_the_stable_code_and_message_and_nothing_else()`

> `let cases = [`

Byte-exact, following `a_conflict_body_is_…`: with no payload there is no
sentinel to inject, so the claim "nothing else can reach the body" is a claim
about the whole body. These two are also the envelope §14.3's mapping layer has
to produce in place of `RequestBodyLimitLayer`'s bare, empty 413 — pinning the
bytes here is what gives that layer something to be compared against.

### `fn notify_maps_to_500_and_the_internal_code()`

> `let err = AppError::Notify { channel: "email" };`

Asserted although **no handler returns this variant**: the reset-code send is
spawned and never awaited, so its value dies at a log line (outbound-notifications
technical-spec §14, §15), and the password-changed send is awaited by the delivery
worker, which reschedules or buries the message rather than answering a client
(background-task-runner technical-spec §7.2, D63). The mapping exists because the
matches are exhaustive and because anything that one day does surface a delivery
failure should get the opaque answer every other internal failure gets
(security §11) — and a mapping nothing exercises is exactly the kind that rots, so
it is pinned here.

### `fn notify_logs_its_channel_and_has_nowhere_to_put_anything_else()`

> `let email = AppError::Notify { channel: "email" };`

`log_detail` returns a channel name and can never return anything else: the field
is `&'static str`, and a recipient address, a phone number and a message body are
runtime `String`s (§14). The *type* is the guarantee — this asserts the behaviour
that guarantee produces, and that the channel is genuinely carried through rather
than dropped, since it is the whole diagnostic payload the variant has.

> `assert_ne!(email.to_string(), sms.to_string());`

The distinction the retired `DbErr::Conn` workaround could not make: an SMTP
refusal and an HTTP one are two different lines in a log, not two spellings of a
database problem (§14).

> `assert!(email.source_chain().is_none());`

Wraps nothing today, and a cause added later is a decision to review rather than a
detail: `source_chain` renders `Display` straight into the log line the spawning
service writes, an SMTP rejection quotes the recipient back, and a `reqwest::Error`
can render the request URL (§13 hazard 1). If this line ever fails, the type that
was attached has to be one whose `Display` is fixed text this codebase wrote.

### `async fn a_notify_body_is_the_stable_code_and_the_channel_and_nothing_else()`

> `let response = AppError::Notify { channel: "email" }.into_response();`

Byte-exact, following `a_conflict_body_is_…`. The claim is about the *whole* body,
which is the only way to state "nothing but the channel can reach it" for a variant
whose message interpolates a field.

The channel word is in the message deliberately, and is the same class of
disclosure as `Database`'s "database error" and `Storage`'s "storage error": a
coarse subsystem name this codebase wrote, on a body no handler even produces. What
cannot reach it is everything a runtime value would be — the recipient, the code,
the provider's response text — and that is guaranteed by the field's type rather
than by this assertion (§14).

`ErrorCode::Internal` is reused rather than added, so
`new_error_codes_serialize_as_screaming_snake_case` needs no new row: its wire
spelling is already pinned by the `Database` and `Storage` body tests, and once
more, byte-exactly, on the line below.

### `fn notify_is_wire_indistinguishable_from_the_other_internal_failures()`

> `let notify = AppError::Notify { channel: "email" };`

One status and one code across all three, because a client's recovery for a dead
pool, a full disk and a refused relay is identical and none of them is its business
(security §11). Three variants, because the `Display` an operator reads is not —
"database error", "storage error" and "email notification failed" are what say
which half of the process failed before anyone opens a cause chain.

### `async fn an_internal_fault_is_a_500_that_says_only_that_one_happened()`

> `let sentinel = "the_cause_ZZZ_sentinel";`

The cause is the operator's and no part of it is the client's (edge-hardening
technical-spec §5). A sentinel that appears nowhere else is what would surface in the
bytes below if the message ever came to interpolate the field, as `Notify`'s does.

> `assert!(`

Implied today by the byte-exact line above it, and kept for the day that line is edited:
a reworded message changes the expected bytes, and this assertion still says what no
rewording may do.

### `fn new_error_codes_serialize_as_screaming_snake_case()`

> `let cases = [`

The wire spelling is the client's contract; a Rust rename must not change it.

### `fn credential_variant_displays_do_not_distinguish_their_causes()`

> `let creds = AppError::InvalidCredentials.to_string();`

The whole point of these variants is a byte-identical, enumeration-safe
answer. The client-facing `Display` names neither the failing cause nor any
client input (technical-spec §7, §8, §12; security §2).

### `fn invalid_otp_display_does_not_distinguish_its_six_causes()`

> `let otp = AppError::InvalidOtp.to_string();`

Six causes collapse to this one variant — unknown account, no live code,
wrong code, expired, consumed, budget exhausted. Which one fired is a
diagnostic distinction; putting it on the wire hands a stranger an account
and reset-in-progress oracle (password-reset technical-spec §9, §11).

### `fn validation_display_does_not_carry_the_failing_field_names()`

> `let sentinel = "secret_field_ZZZ";`

The field names are the operator's, not the client's: the body is the stable
code alone (technical-spec §12, security §2).

### `fn validation_log_detail_carries_the_field_names_for_the_operator()`

> `let err = AppError::Validation {`

Field names are safe and useful in a log line; values are not (security §2).

### `fn credential_variants_log_no_client_input()`

> `assert!(AppError::InvalidCredentials.log_detail().is_none());`

A submitted email or token in a log line is an enumeration / credential-leak
surface (security §2), so these variants carry nothing to log at all — the
`detail` field of their log event is empty.

> `assert!(AppError::InvalidOtp.log_detail().is_none());`

The one-time code is on security §2's `[HARD]` never-log list by name, and the
email that accompanied it is PII. The variant holds neither, so the `detail`
field of its log event is empty and the variant name — through `code` — is the
whole of what the line says about it.

### `async fn a_validation_body_does_not_echo_the_failing_field_names()`

> `let sentinel = "secret_field_ZZZ";`

The field names go to the operator's log, never the client's body
(technical-spec §12, security §2). A sentinel field name proves the body
never reflects it.

### `const EVERY_CODE: [ErrorCode; 14] = [`

Hand-written because Rust cannot enumerate a plain enum's variants and no crate here does
it for us; kept honest by [`declaration_index`], whose exhaustive match stops compiling
the day a variant is added. The pair is what makes the schema test below a check on the
*type* rather than on a list someone typed twice.

### `fn declaration_index(code: ErrorCode) -> usize`

The match is exhaustive, so a new variant is a compile error here — which is the whole
mechanism: the author of the variant has to say where it belongs, and the test below then
fails until [`EVERY_CODE`] and the generated schema both carry it.

### `fn the_error_code_schema_enumerates_exactly_every_variants_serialized_form()`

The document's error vocabulary is one reusable enumeration (openapi-document
technical-spec §4), and a client branches on these strings. Two things could make it lie:
the schema derive not honouring `rename_all` (it would publish `NotFound` where the wire
says `NOT_FOUND`), or a variant added to the enum and not to the document. Both are this
assertion, and both are why the expected set is *serialized* here rather than typed out.
