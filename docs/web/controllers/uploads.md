# `src/web/controllers/uploads.rs`

| Method | Path | Auth | Success |
|---|---|---|---|
| POST | `/api/uploads` | authenticated | 201, the stored record |

The route is mounted through [`guarded`](crate::web::startup::guarded) in `startup::build`, so an
anonymous request is a 401 before this file runs (§3). Nothing here chooses that, and nothing
here *can*: there is no role to check — §3 decides any authenticated account may upload, so
D46's `AdminActor` double enforcement has nothing to bite on and [`CurrentUser`] travels to
the service as itself. What that identity is *for* is the audit column: `Repository::add`
stamps `created_by` from the acting session, which makes it the row's owner (§10.2), and the
guard is what guarantees it is a real account id rather than the empty string an
unauthenticated writer would leave.

## Every multipart failure is caught here, and the rejection is dropped

[`Multipart`] is extracted as a `Result`, exactly as [`validated`](super::validated) takes
`Result<Json<T>, JsonRejection>`, and for exactly the same reason: a rejection rendered by
the parser is the parser's own `text/plain` response *and* it carries the caller's text —
`MultipartError::body_text` returns `self.source.to_string()`, which for a malformed part is
the caller's bytes. `security.md` §2 \[HARD\] keeps that out of a body and out of a log line,
so the rejection type is **discarded** and never `Display`ed, never `Debug`ged, and never
logged. [`multipart_failure`] is the whole of the mapping, and the only two things it reads
off the error are its status and whether a [`LengthLimitError`] is anywhere in its source
chain — a type test, not a rendering — before dropping it.

The one distinction that mapping makes is the one §5 carves out: a size cap surfacing
*mid-stream* — `multer`'s own `FieldSizeExceeded` and `StreamSizeExceeded`, and the
[`LengthLimitError`] either of this route's two body limits produces — becomes
[`AppError::PayloadTooLarge`] rather than being collapsed into the generic 422. Everything
else — a missing boundary, a non-multipart body, a truncated part, a wrong field name, no
part at all, more than one part — is one 422 naming `file` (§14.4).

## No `#[tracing::instrument]`

The attribute records every argument it is not told to skip, and on [`upload`] one of those
arguments is the **file's bytes** and another would be the sender's **filename**. §15 marks
`original_filename` never-logged at any level on any path \[HARD\], for the reason that a
filename is routinely personal data — `2026-mri-results-jane-doe.pdf` — and a log line is
forever. `controllers/lookups.rs` and `controllers/localization.rs` decline the attribute for the
neighbouring reason (a client-controlled path segment). The access log in `startup::build`
records the method and path of every request, which is where a request's identity belongs,
and the service emits the loggable facts — `upload_id`, `storage_name`, `content_type`,
`byte_size`, the acting account id — once the write has happened.

Nothing in this module logs at all. That is not an omission: every value it holds is either
the never-log filename, the file's bytes, or a rejection carrying the caller's text.

## The field is collected into memory, bounded before it gets there

[`Field::bytes`](axum::extract::multipart::Field::bytes) buffers the part in full. §6 accepts
that with its arithmetic written down — peak is `upload.max_bytes × concurrent uploads` — and
the bound is not this handler's to enforce: `RequestBodyLimitLayer` and the matching
`DefaultBodyLimit`, both from `settings.upload.max_bytes` and both applied at the route's
mounting (§4), refuse an oversized body *while it streams* rather than after it is buffered
(`security.md` §7 \[HARD\]). A length check written here would be the third of §6's three
candidates, the one it marks unacceptable alone, because by the time it could run the bytes
are already in the process.

Taking `State<Arc<dyn IUploadService>>` (resolved from `AppState` by its `FromRef` impl,
`src/web/startup.rs`) rather than `State<AppState>` is what lets the unit tests below inject a
`MockIUploadService` and drive every path with neither Postgres nor a writable directory in
reach (D15).

## `const FILE_FIELD: &str = "file";`

`&'static str` by [`AppError::Validation`]'s element type, which is what makes it impossible
to park the caller's text here (security §2).

## `fn a_bad_file_part() -> AppError`

A function rather than a literal at each of the five call sites, so the field list cannot
drift between "no part at all" and "the part is named something else" — §14.4 gives them one
row, and a client distinguishing them would be reading a distinction this API does not make.

## `fn is_a_length_refusal(error: &(dyn Error + 'static)) -> bool`

The whole chain, not one link of it, and that is the entire point of the function. A body
wrapped in `http_body_util::Limited` surfaces its overflow as a [`LengthLimitError`] boxed
inside whatever the layers above it wrap the body in, and this route wraps it **twice** —
`RequestBodyLimitLayer` for the declared length and the matching `DefaultBodyLimit` for the
streamed one, both from `upload.max_bytes` (§4). The refusal therefore arrives as
`Limited → axum::Error → Limited → axum::Error → LengthLimitError`, one level deeper than
[`MultipartError::status`] inspects, which is why that status alone cannot be the signal
(see [`multipart_failure`]). Walking to the end of the chain is indifferent to how many
times the body is wrapped, so a future axum or tower-http changing the depth cannot silently
turn a `413` back into a `422`.

**Nothing in the chain is rendered.** Only [`Error::source`] and a type test are used; there
is no `Display`, no `Debug`, and no `to_string()` on any link, which matters because the
links below `multer`'s are the caller's own bytes (security §2 \[HARD\]).

## `fn multipart_failure(error: MultipartError) -> AppError`

Takes the error by value precisely so that it is consumed and gone: there is no path from
here to `body_text()`, to `Display`, to `Debug`, or to a `tracing` macro, and the compiler
enforces that by moving it (§5, security §2 \[HARD\]). What it carries is the caller's bytes —
`MultipartError::body_text` is `self.source.to_string()` for every non-limit variant.

### Two signals, because one of them is not enough

[`MultipartError::status`] is `413` for `multer`'s own size family, `FieldSizeExceeded` and
`StreamSizeExceeded`, and that is worth keeping. It is **not** reliable for the body limits
this route actually runs on: `status_code_from_multer_error`
(`axum-0.8.9/src/extract/multipart.rs`) reaches for a `LengthLimitError` exactly one level
down, and with both of §4's limits wrapping the body it sits two levels down, so the downcast
misses and the status is `500`. Read on its own that collapsed an oversized body with no
declared `Content-Length` — what `Transfer-Encoding: chunked` produces from every real
client — into the generic 422, against §14.4's "declared **or actual**".

So the chain is walked by [`is_a_length_refusal`] as well, and either signal is a
[`AppError::PayloadTooLarge`]. Everything that is neither is one 422 naming `file`.

That is the mid-stream half of the cap. The declared-`Content-Length` half never reaches a
handler at all — `RequestBodyLimitLayer` short-circuits it before the inner service is
called — and is enveloped by the layer §14.3 puts outside each mounting.

## `pub async fn upload(`

> `if !enabled {`

The switch (D104), ahead of everything below. With `upload.enabled` false the answer is the
[`AppError::NotFound`] the router's fallback returns, so the body is an unknown path's, byte
for byte. The multipart result is not looked at, so a body that is not multipart at all is
this 404 too and not the 422 of the next statement. No byte of the body is read either: the
extractor took the boundary from `Content-Type` and wrapped the body, and it polls nothing
until `next_field`.

The route stays mounted, so what answers ahead of the handler is what answers with uploads
on, in this order: 413 from the body limit for a declared oversize, 401 from the guard, 405
from the router. The guard is a `route_layer`, so it is ahead of the 405 as well: another
method with no credential is a 401. The check sits inside the guard on purpose — a caller
with no credential cannot tell on from off (resource-bounds technical-spec §4, §13.2 and
§13.3).

> `let mut multipart = multipart.map_err(|_| a_bad_file_part())?;`

A missing boundary or a body that is not multipart at all. The rejection is dropped rather
than rendered: its own response is a `text/plain` 400, which is neither this API's envelope
nor a status §14.4 lists.

> `return Err(a_bad_file_part());`

A well-formed multipart body with no parts in it.

> `let filename = match field.file_name() {`

Before the bytes, deliberately: `parse` is what stands between a sender-chosen string and
everything downstream, and the `?` here returns 422 without the body ever being read.

> `None => {`

"No label" and "an unusable label" are one answer to the sender, and both name
`filename` rather than `file` (§14.4).

> `let bytes = field.bytes().await.map_err(multipart_failure)?;`

Bounded by the two limits at this route's mounting, not by anything measured here (§6).

> `if multipart`

Only now, because `next_field` invalidates the field the bytes just came from. §5: more
than one part is a rejection, not a part this endpoint quietly ignores.

## `mod tests;`

### `async fn extracted(parts: Vec<Vec<u8>>) -> Result<Multipart, MultipartRejection>`

Going through `FromRequest` rather than constructing a `Multipart` directly is the point:
these tests then exercise the same extraction path routed traffic does, including the
rejection branch.

### `async fn a_doubly_wrapped_length_refusal_is_a_413_and_not_the_generic_422()`

> `let mut oversized = part("file", Some("big.png"), b"\x89PNG");`

The mapping itself, pinned below the router so it survives an axum upgrade that changes
how deeply a body error is wrapped — which is the thing that broke it in the first
place. A real `LengthLimitError` rather than a hand-built one (it is `#[non_exhaustive]`
and cannot be constructed here anyway): the `Limited` below is the outer of §4's two
caps, standing in for `RequestBodyLimitLayer`, and `Multipart::from_request`'s own
`with_limited_body()` — which is `Body::new(Limited::new(..))` — is the inner one,
standing in for `DefaultBodyLimit`. Each contributes an `axum::Error`, so the refusal
sits two levels down, exactly as on the mounted route, and at that depth
`MultipartError::status()` is a `500` because axum's own lookup stops one level short.
A mapping reading that status alone answered 422 here, against §14.4's "declared **or
actual**".

### `async fn an_ordinary_parse_failure_is_still_a_422_naming_file()`

> `let mut body = format!("--{BOUNDARY}\r\nnot-a-header-at-all\r\n\r\n").into_bytes();`

The other half of the same seam, and the reason the walk is a *test* for one specific
type rather than "anything with a source": a malformed part header is a parse failure,
not a size one, and §14.4 gives it the 422 naming `file`. The body is the same shape as
`nothing_in_a_multipart_rejection_reaches_the_response_body`'s, minus the sentinel.

### `async fn the_service_receives_the_acting_account_the_label_and_the_bytes()`

> `let mut mock = MockIUploadService::new();`

Three properties in one `withf`, because all three are about the same call: the actor
is the authenticated caller (its session stamps `created_by`, §10.2), the label is the
*validated* newtype rather than the raw string, and the bytes reach the service
unaltered — which is what makes the sniff in the service a sniff of the real file.

### `async fn a_body_that_is_not_multipart_is_a_422_naming_file()`

> `let request = Request::builder()`

The extraction rejection, mapped and dropped. Its own response would be axum's
`text/plain` 400 — neither this API's envelope nor a status §14.4 lists.

### `async fn a_part_named_something_else_is_a_422_naming_file()`

> `let mut mock = MockIUploadService::new();`

§14.4 gives "no `file` part" and "a wrongly-named part" one row: from the sender's
side they are the same mistake and the same fix.

### `async fn a_second_part_is_a_422_and_the_service_is_never_called()`

> `let mut mock = MockIUploadService::new();`

§5: more than one part is a rejection, not a part quietly ignored. `times(0)` is the
assertion that matters — a handler that read the first part and shrugged at the rest
would have already written a file by the time anyone noticed.

### `async fn a_part_with_no_filename_is_a_422_naming_filename()`

> `let mut mock = MockIUploadService::new();`

"No label" and "an unusable label" are one answer to the sender, and both name
`filename` rather than `file` — the distinction §14.4 *does* make, because the two
have different fixes.

### `async fn a_rejected_filename_never_reaches_the_service_and_is_never_echoed()`

> `for label in [`

The ordering property of §9 and security §5 [HARD], asserted where it is cheapest:
`times(0)` means the label is refused before the sniff, before the insert and before
any file is created. The first two labels are the ones that matter — a separator,
which is the path-traversal shape §8 rules out three ways, and a bidi override, which
renders as a different name than it is — and both carry a sentinel so an echo would be
unmistakable. The last two are degenerate labels whose single character occurs in any
English sentence, so they assert the status only.

### `async fn the_services_own_failures_surface_unaltered()`

> `let faults: [fn() -> AppError; 2] = [`

The handler adds no error mapping of its own past the multipart seam: an unsniffable
file is the service's 415 and a failed write is the service's 500, and `IntoResponse`
owns both statuses (code-style §3). A handler that "helpfully" folded either into its
own 422 would take the one distinction §14.2 argues a client needs.
Constructed twice per case — once for the mock to return, once to compare against —
because `AppError::Storage` holds an `io::Error`, which is neither `Clone` nor `PartialEq`.

### `async fn nothing_in_a_multipart_rejection_reaches_the_response_body()`

> `let mut body = format!("--{BOUNDARY}\r\nZZZ_sentinel_header\r\n\r\n").into_bytes();`

security §2 [HARD], at the seam that produces it: the caller's bytes are inside the
parser's error and its `body_text()` would render them. `multipart_failure` reads the
status and drops the value, so this sentinel — sitting in a header the parser will
complain about — cannot come back out.

### `async fn a_switched_off_upload_is_not_found_before_its_body_is_polled()`

> `let polled = Arc::new(AtomicBool::new(false));`

That the switch answers before the body is read (D104), asserted where it can be seen: the
request's body is a stream that raises this flag the first time anything polls it. With the
switch off the answer is [`AppError::NotFound`] and the flag is still down. The mock has no
expectation, so a call to the service would fail the test as well.

> `// The control: the same request with the switch on.`

Without it the flag assertion proves nothing, because a body that nothing could ever poll
would pass it too. The same request with the switch on must raise the flag. The stream ends
on that first poll, so the handler sees a multipart body with no parts; what it answers to
that is the earlier tests' business and is not asserted here, only printed if the flag
stayed down.

Removing the handler's check fails the first assertion, with the 422 the empty body earns.
