# `src/core/services/general/upload.rs`

## `pub struct StoredUpload`

The service-layer return, in the same position [`IssuedTokens`] holds for the credential
paths: `src/core/dtos/upload.rs` maps `From` it, so the service knows nothing of the wire shape.
Unlike that one there *is* an entity behind it — but the `uploads` row is not the answer:
it carries `storage_name`, `is_deleted` and `deleted_on`, and the first of those must never
leave the process (§8). Returning the `Model` and trusting the DTO to drop three fields is
the shape where one careless `#[derive(Serialize)]` puts the on-disk name on the wire, so
the field is not here to drop.

**`Debug` is derived and that is safe**, which is worth one sentence because the type holds
a filename and §15 marks filenames never-logged `[HARD]`: the field is an
[`UploadFilename`], whose own `Debug` redacts. The guarantee travels with the value rather
than being restated here — which is the whole reason the newtype is carried through instead
of the `String` inside it.

## `pub trait IUploadService: Send + Sync`

One method, because there is one operation. This slice ships no retrieval, no listing and
no delete — `spec.md` §4 states that as its deliberate limit — so a trait with one method
is the whole capability rather than a stub of a larger one.

**What the arguments make impossible.** `filename` is an [`UploadFilename`] and not a
`&str`, so this cannot be called with a label that has not been through §9's table, exactly
as `&LookupType` and `&LanguageCode` do for the two existing validated inputs. `bytes` is
the file and *nothing describes it*: there is no declared content type in this signature to
pass, because the declared value is not consulted at all (§7) and a parameter for it would
be an invitation to start.

**`&CurrentUser`, not `&AdminActor`.** The route is mounted through `guarded`, so any
authenticated account may upload (§3), and there is no role to enforce twice — D46's double
enforcement has nothing to bite on. The actor is still a *type* rather than a bare
`user_id`, so if open question 1 ever resolves to administrators-only the change is one word
here and D46 applies unchanged. Its [`session`](crate::web::middlewares::current_user::CurrentUser::session)
is what stamps `created_by`, which is the row's owner (§10.2) and is a real account id on
every path because the guard guarantees one.

The impl (`src/services/general/upload.rs`, per this spec's amendment) holds a `RepositoryFactory`
and a `PathBuf` and reaches persistence only through `Repository<E>` and a `UnitOfWork`
(CLAUDE rule 7, code-style §7 \[HARD\], D17). Holding a directory path is not holding a
connection: the rule is about bypassing the soft-delete and audit invariants, and a path
bypasses neither. None of it appears here, so a handler test mocks this trait and touches
neither Postgres nor the disk (D15).

### `async fn store(`

The content type is decided **here**, from the leading bytes, rather than by the
handler: it is a rule about content, and the handler's job is to validate the *request*
(§7, §12). The name on disk is generated from 128 bits of randomness and a `&'static
str` extension, so no byte of `filename` reaches it (§8), and it is not returned —
[`StoredUpload`] has no field for it.

The row is inserted, the file written, and only then is the transaction committed
(§11), so a record naming a file that is not there is impossible and an orphan file is
possible. Nothing pre-checks either store: the unique index and `O_EXCL` are the
authorities (D44).

## `mod tests;`

### `async fn the_upload_service_is_mockable_and_returns_the_stored_record()`

> `let filename = UploadFilename::parse("report.pdf").expect("a valid filename");`

The substitutability `controllers::uploads` relies on (D15): a mocked `store` hands back
a `StoredUpload` with neither Postgres nor a disk in reach. The `withf` predicate is
the load-bearing half — it pins that the *bytes* cross this boundary and nothing
describing them, which is what makes "the leading bytes decide" (file-upload
technical-spec §7) a property of the signature rather than of the impl.

### `fn the_stored_upload_debug_redacts_the_filename()`

> `let stored = StoredUpload {`

§15 marks the sender's filename never-logged `[HARD]`, and this type is the one
that carries it out of the service. The redaction is inherited from
`UploadFilename`'s hand-written `Debug` rather than restated, so this asserts the
inheritance: a derived `Debug` on a struct holding a redacting field is still safe,
and that is why the newtype is carried through instead of the `String` inside it.
