# `src/web/controllers/mod.rs`

## `pub async fn not_found() -> AppError`

Without this, axum returns a bare 404 with an empty body and clients get one
response shape for unknown paths and another for every real error.

## `pub(crate) fn validated<T: Validate>(body: Result<Json<T>, JsonRejection>) -> Result<T, AppError>`

Both failure shapes collapse to one 422 `VALIDATION`:

- a malformed, wrong-content-type, or oversized body is a [`JsonRejection`] — mapped with
  **no** field names, because there is no validated struct to name a field from (and the
  raw body, an auth-endpoint credential, must never reach a log — security §2);
- a well-formed body that fails a `validator` rule is mapped to the **field names** that
  failed and only the names ([`AppError::Validation`]'s element type is `&'static str`, so
  a client value cannot be parked there even by mistake — security §2).

Taking `Result<Json<T>, JsonRejection>` rather than `Json<T>` is what lets the handler keep
the rejection instead of letting axum turn it into its own default response, so every
boundary failure lands on the one [`AppError`] envelope the rest of the API uses.

## `pub(crate) fn validated_query<T: Validate>(`

Its sibling above is about a body; this one exists because `Query<T>`'s own rejection is
axum's `text/plain` **400**, which is neither this API's JSON envelope nor a status
`GET /api/admin/resource-keys` lists (that row lists 422). Same reasoning as taking a path
segment as a `String` and parsing it in the handler, applied to the other extractor that can
answer for itself: `Result<Query<T>, QueryRejection>` keeps the rejection here, so a
`?pageIndex=-1` lands on the one [`AppError`] envelope everything else uses.

The rejected query string goes **nowhere**. A `QueryRejection` is discarded rather than
rendered — it carries the caller's text and its `Display` would put it in a body — and a
`validator` failure keeps field *names* only, which are `&'static str` (security §2 \[HARD\]).

## `fn validate_extracted<T: Validate, E>(extracted: Result<T, E>) -> Result<T, AppError>`

Generic over the rejection type and never over its content, which is the point — `E` is
dropped, so neither the malformed body (an auth-endpoint credential) nor the malformed query
string can reach a response or a log line (security §2 \[HARD\]).

> `fields: errors`

`validator` keys field names as `Cow<'static, str>`; the derive always yields the
`Borrowed` static identifier, so this recovers the `&'static str` the error variant
requires and drops any (never-produced) owned key.
