# `src/core/dtos/upload.rs`

One type, [`UploadResponse`], and no request type at all. That absence is the design and not
an omission: the request is `multipart/form-data`, so there is no JSON body for serde to
deserialize and no struct for `validator` to carry rules on. The two things a client sends —
the part's filename and its bytes — are validated by [`UploadFilename::parse`] and by
`UploadKind::sniff` respectively, in the handler and in the service, and neither has a DTO
shape. `dtos/localization.rs` already writes down the precedent that a *deliberately absent*
DTO has to be said out loud to be readable as a choice.

### What is not on the wire

**No `storageName`, no path, no directory** (§13, criterion 8). The stored name is
server-generated randomness that names a file on a disk the client has no route to; putting
it in a body would turn an internal name into something clients start depending on, and
§8's whole argument is that it never crosses the wire. No audit pair either, and no
`isDeleted`: `created_by` is an actor id, and every row reaching this type was created by the
caller a moment ago.

### `filename` keeps its newtype right up to the serializer

The field is an [`UploadFilename`] rather than a `String`, and [`serialize_filename`] is the
single line that turns it into wire text. That is worth the four lines it costs, because it
is what makes §15's never-log rule survive contact with this struct: the newtype's `Debug` is
hand-written and redacting, so `#[derive(Debug)]` here inherits the redaction and a later
`tracing::error!(?response)` cannot print a sender's filename. Holding a bare `String` would
have undone the newtype's guarantee at the exact point the value stops being checked and
starts being carried around — and it would have done so silently, since a plain `Debug` derive
is what everyone writes without thinking.

The consequence is that this type is **`Serialize` only**. There is no `Deserialize`: nothing
caches an upload body (§5 of the reference-data spec is what a cached body looks like, and
this is not one), and a client that could deserialize into this shape could nominate the `id`
and the `contentType` of a row (code-style §12 \[HARD\]) — the `contentType` above all, which
§7 makes the *server's* decision precisely so a sender cannot declare it.

## `fn serialize_filename<S>(filename: &UploadFilename, serializer: S) -> Result<S::Ok, S::Error>`

The one place a [`UploadFilename`] becomes wire text, which is the point of it being a
function rather than a `Serialize` impl on the newtype: §9 declines `Serialize` there so that
no extractor and no incidental `serde_json::to_string` of some other struct can carry the
value, and this keeps that true while still letting the *response* — the one place the label
is meant to be echoed — say it.

## `pub struct UploadResponse`

camelCase on the wire (CLAUDE rule 12, code-style §12 \[HARD\]) — `contentType`, `byteSize`
and `createdOn` are the three fields that actually change spelling (file-upload
technical-spec §13).

`Debug` is derived and is **not** a leak: the only field that could carry sender text is
`filename`, whose type redacts itself. `PartialEq` is for the handler tests that compare a
served body against an expected one.

### `pub id: i64,`

Sequential and therefore enumerable; §13 records that as a known property with the
condition that keeps it acceptable, rather than as an oversight. It is also the address a
retrieval endpoint would use if this slice shipped one.

### `pub filename: UploadFilename,`

§9, criterion 22; §8 gives the three independent reasons it could name no path.
`value_type = String` because that is what `serialize_filename` puts on the wire, and
because the schema derive may not be added to `UploadFilename` itself — the domain module
belongs to data-agent and this slice may not annotate it (openapi-document tasks, rule 5).
The override lives beside the `serialize_with` it describes, so the two cannot drift apart
unnoticed. A plain comment and not a doc line: the derive lifts doc comments into the
document's descriptions, and criterion 11 forbids an internal path appearing there.

### `pub content_type: String,`

§7; the three values are `UploadKind`'s constants.

### `pub created_on: DateTime<Utc>,`

Stamped by `Repository::add` and never hand-set (CLAUDE rule 6).

## `impl From<StoredUpload> for UploadResponse`

### `fn from(stored: StoredUpload) -> Self`

The narrowing already happened a layer down: [`StoredUpload`] is the service's return
type and §12 gives it exactly these five members *because* the stored name is not among
them. So this conversion has nothing to omit — which is the property to preserve, since
the way `storageName` would reach the wire is by someone adding it to `StoredUpload`
first.

## `mod tests;`

### `fn the_body_is_exactly_the_five_camel_case_fields_in_declaration_order()`

> `let json =`

The whole body as a literal, so both the spellings and their order are pinned: §19's
happy-path snapshot compares these bytes, and a field renamed here is a client break.

### `fn the_body_carries_no_storage_name_no_path_and_no_audit_pair()`

> `let value =`

Criterion 8, asserted as an exact key set rather than a handful of `!contains` checks:
a field added to this struct without a reason fails here. The stored name is the one
that matters — it is the name of a file on a disk, and §8's argument is that it never
crosses the wire.

> `let keys: Vec<&str> = object.keys().map(String::as_str).collect();`

`serde_json::Map` is key-ordered here (no `preserve_order` feature), so this list is
alphabetical; declaration order is what the literal-body test above pins.

### `fn the_filename_is_echoed_byte_for_byte()`

> `for label in ["a b.png", "relatório.final.pdf", "ünïcödé 名前.jpg"] {`

Criterion 22 from the response side: the sender's spelling survives — spaces, several
dots, and non-ASCII letters included — because nothing on this path trims, folds or
normalises it. A conversion that "tidied" the label would fail here.

### `fn the_debug_of_a_response_does_not_print_the_filename()`

> `let response = UploadResponse::from(StoredUpload {`

§15 \[HARD\]: `original_filename` is never logged, at any level, on any path. The way
that rule breaks is not a deliberate `?filename` — it is the `{:?}` of a struct that
happens to hold one. Keeping the newtype as the field type is what makes the derive
safe, and this is the test that fails if someone "simplifies" it to a `String`.

> `assert!(rendered.contains("application/pdf"), "{rendered}");`

Guard against a false pass from an empty rendering: the fields that *are* loggable
must still be there.

### `fn the_filename_is_described_as_the_string_it_serializes_to()`

[`UploadFilename`] carries no schema of its own and will not get one: `src/core/` is not
this slice's to annotate. The `value_type` override on the field is what keeps the document
honest, and it is only honest while it agrees with `serialize_filename` — which is why both
are asserted here, one line apart.
