# `src/core/entities/upload.rs`

The seventh entity, and the first that is a *record of something outside the database*:
every other row in this crate is the whole fact, while a row here names bytes on a disk
and is worthless if they are missing. Its columns mirror
`m20260728_000009_create_uploads` exactly, in the same order, so the entity mapping and
the schema stay a one-file diff apart.

It declares **`soft_delete` and `created`, and nothing else** — the shape
[`super::resource_key`] has, arrived at for a different reason. Both absences are
recorded below because each is the kind of thing a later reader either "fixes" or copies
without knowing why.

## No `updated:` clause — an upload has no editable field

The table carries no `updated_on` / `updated_by` pair and the entity declares no
[`Updatable`](crate::infrastructure::persistence::Updatable) marker, because there is nothing to update. The
stored name, the content type, and the size are properties of bytes that were written
once; the display label is what the sender called the thing they sent, and a different
label would be a claim about a different act. There is no `PUT`, no service method that
takes an id and a change, and no field one could name (technical-spec §10.1).

This follows [`super::refresh_token`] and [`super::password_reset_code`], which decline
`Updatable` because their one mutation *is* their audit, and diverges from
[`super::lookup`], which declares it because `code` and `name` are genuinely edited.

What the absent clause means for a future writer, stated plainly because the consequence
is silent: [`Repository::update`](crate::infrastructure::persistence::Repository::update) on this entity stamps
**nothing**. It will still emit an `UPDATE` for whatever column an `ActiveModel` marks
as set, with no `updated_on` and no `updated_by`, because there are no such columns to
stamp. So an endpoint that offered a rename would be changing a record the audit trail
cannot describe — and that is not a gap to fix by adding the columns, it is the signal
that the operation does not belong on this table, exactly as [`super::resource_key`]
argues about its `key`.

## [`SoftDeletable`](crate::infrastructure::persistence::SoftDeletable) — declared, and unused in this slice

Stated so it is not mistaken for a live feature: **nothing in this slice deletes an
upload.** There is no `DELETE /api/uploads/{id}`, no service method, and no call to
[`Repository::delete`](crate::infrastructure::persistence::Repository::delete). The marker's only effect here is
that D16's unconditional filter is *already in force* on the id lookup a retrieval
endpoint will add, so that endpoint cannot be written against a table where retired rows
are visible by default (CLAUDE rule 5). Deleted rows are reachable only through the
greppable `.include_deleted()`, which nothing calls.

**The alternative was to omit the pair and add it with the delete endpoint**, and it
lost for two reasons (technical-spec §10.1). Retrofitting soft delete onto a table that
already has readers means auditing every existing read for the filter — precisely the
class of mistake D16's unconditionality exists to abolish. And a hard delete is not
implementable correctly here anyway: the row is transactional and the file is not, so a
`DELETE` that succeeded and an `unlink` that failed would leave bytes nothing references
and no way to find them again. "Delete" can only ever mean "stop referencing" on this
table, which is what soft delete already is.

## The unique index is plain, and this entity is where that is visible

Every other soft-deletable entity in this crate sits behind a **partial** unique index
(`WHERE is_deleted = false`), so retiring a row releases its value: re-creating a
retired `("currencies", "usd")` succeeds ([`super::lookup`]), and a soft-deleted account
releases its email ([`super::user`]). **`ux_uploads_storage_name` is plain.** A
soft-deleted row keeps its `storage_name` forever, because the file it names is still on
the disk — nothing unlinks it — and releasing the name would let a second row claim one
a first row's bytes still occupy.

Nothing in this slice collides regardless: the name is 128 bits of server-chosen
randomness (technical-spec §8) and the write path never pre-checks it, because the index
is the authority and a `SELECT` before an `INSERT` is check-then-act under concurrency
(D44). A refusal is a bug or an entropy failure rather than a client condition, so it
stays a `500` and is never translated to `AppError::Conflict` (§14.2).

## `created_by` is the owner

Not a convention — the design. There is deliberately **no `uploaded_by` column and no
foreign key onto `users`** (technical-spec §10.2): `created_by` already holds exactly
this fact, stamped mechanically by [`Repository::add`](crate::infrastructure::persistence::Repository::add) from
the acting session, and a second column holding the same fact is a column that can
disagree with the first. The route is mounted through `guarded` (§3), so the value is
always a real account id and never the `""` an unauthenticated writer would leave, which
is what makes it a complete owner record rather than an approximation. The condition
under which a typed column wins is named in §10.2, and the backfill from here would be
total.

## No `sortable:` clause

The [`super::language`], [`super::resource_key`] and [`super::lookup`] precedent, for
the same reason. **No route in this slice accepts a sort key** — the one endpoint is a
`POST` that takes a multipart body and no query parameters at all, and there is no list
endpoint to sort (technical-spec §10.3) — so the allowlist has nothing to admit, and
[`RepositoryEntity::sort_column`](crate::infrastructure::persistence::RepositoryEntity::sort_column) falls
through to its fail-closed default, which rejects **every** key rather than passing an
unknown one through. CLAUDE rule 8 and security §6 are satisfied **vacuously**: no
client string reaches `ORDER BY`, because no client string reaches this entity.

**The absence is deliberate, not a gap to fill in helpfully.** The condition for adding
the clause is a route that accepts a sort key — a "list my uploads" endpoint is the
obvious candidate — at which point the clause is added with the wire (camelCase)
spellings, and `createdOn`, `byteSize` and `filename` are the plausible entries.
`storageName` is not: it never crosses the wire in either direction (§8, §13), so a
client could not name it. Adding the clause before that route exists widens an injection
surface for a caller that does not exist.

## Shape decisions carried over

- **Timestamps are [`DateTimeUtc`], not `DateTimeWithTimeZone`.** Both map to the
  migration's `TIMESTAMPTZ`, but code-style §10 fixes the Rust representation to
  `DateTime<Utc>`, which is also what the repository stamps (`Value::from(Utc::now())`)
  and what every fixture uses, so audit stamping works with no change to
  `Repository::add` / `update` / `delete`.

- **No `Serialize` / `Deserialize`.** The wire type is a separate DTO carrying `id`,
  `filename`, `contentType`, `byteSize` and `createdOn` — and, pointedly, **not
  `storage_name`** (technical-spec §13, criterion 8). An entity that could serialize
  itself is the shortest path to putting the on-disk name in a response body, which is
  the one field §8 keeps off the wire by never returning it (code-style §12). `Debug` /
  `Clone` / `PartialEq` match the sibling entities and are what the round-trip test
  compares with.

Both declared column pairs are handed to the repository through a single
[`impl_repository_entity!`](crate::impl_repository_entity) invocation, which emits both
the total [`RepositoryEntity`](crate::infrastructure::persistence::RepositoryEntity) hooks the repository reads
and the marker traits a service bounds on, so the two can never drift
(`src/infrastructure/persistence/repositories/traits.rs`).

## `pub struct Model`

Field order and types are exactly `m20260728_000009_create_uploads` §10.1. `deleted_on`
is nullable because it is unset until a soft delete, which nothing in this slice
performs. There is no `updated_on` / `updated_by` pair — see the module docs.

### `pub upload_id: i64,`

Like [`super::lookup`]'s and unlike the credential entities', this one **does** cross
the wire: it is the response's `id` and the identifier a retrieval endpoint would
address by (technical-spec §13). It is sequential and therefore enumerable, which is
acceptable only while authorization is by owner rather than by knowledge of the id —
§13 states that plainly and open question 6 is where it gets revisited.

### `pub storage_name: String,`

**Server-generated and never client-derived.** The hex is 128 bits of randomness and
the extension is a `&'static str` from `UploadKind`, so no byte of the sender's
filename reaches it (technical-spec §8). `ck_uploads_storage_name_format` refuses
anything else at the database, which is the guarantee that holds even for a write
that did not come through the application.

**It never crosses the wire**, in either direction: it is in no DTO, no response
body, and no request. It *is* logged, unlike [`Self::original_filename`], because it
carries no sender information (§15).

Unique via the **plain** index `ux_uploads_storage_name` — not partial, so a
soft-deleted row keeps its name forever (module docs).

### `pub original_filename: String,`

Never a path component, never an input to [`Self::storage_name`], and — this one is
a `[HARD]` rule rather than a preference — **never logged, at any level, on any
path**: a filename is routinely personal data, and once it is in a log line it is in
log retention and everything that searches it (security §2, technical-spec §15).

Validated by the `UploadFilename` newtype before the service is reached, which
rejects separators, `.` and `..`, control characters, and the bidi overrides that
make a rendered name lie about itself (technical-spec §9). The newtype bounds 255
**bytes** where the column bounds 255 **characters**, so the newtype is the stricter
of the two for any non-ASCII name and the column is never what refuses a value that
came through the application.

### `pub content_type: String,`

The declared content type on the multipart part is not consulted at all: not to
allowlist against, not to cross-check, not to store (technical-spec §7). The value
here is one of the `&'static str` constants `UploadKind::content_type` returns, so
it cannot carry a client byte even by mistake. No check constraint pins it to that
list, because the list is provisional while the product domain is unnamed (D8).

### `pub byte_size: i64,`

`i64` rather than `i32`: a size is not a count of things that fit in 2 GiB by
nature, and the cap that bounds it today is a setting (`upload.max_bytes`,
technical-spec §16) rather than a property of the column.

### `pub created_by: String,`

Non-null, `VARCHAR(64)` in the migration: the audit columns are one shape across
every table in this codebase. Under `guarded` (§3) it is always a real account id,
never the `""` an unauthenticated writer would leave, so it is a complete owner
record rather than an approximation. The bound is not expressible in a `String`, so
it is the database that refuses an over-long author, loudly, rather than anything
here silently truncating one.

## `pub enum Relation {}`

This table is unattached in both directions: it carries no foreign key and nothing
points at it. The owner is [`Model::created_by`], a string stamped from the session
rather than a foreign key onto `users` — technical-spec §10.2 argues that and names the
condition under which a typed column would win. [`super::resource_value`] is the entity
that declares real `Relation` variants; typed eager loading remains out of scope
(`src/infrastructure/persistence/repositories/query.rs`).

## `crate::impl_repository_entity!`

One invocation declares the soft-delete pair and the creation-audit pair — and
deliberately neither `updated:` nor `sortable:`. The clauses are in the macro's fixed
order (`soft_delete`, `created`, `updated`, `sortable`), each comma-terminated.

The absent `updated:` clause is the table's shape, not an oversight: there are no
`updated_on` / `updated_by` columns to name, because an upload has no editable field
(module docs, technical-spec §10.1). `Repository::update` on this entity therefore stamps
nothing.

The absent `sortable:` clause leaves `RepositoryEntity::sort_column` at its fail-closed
default, which rejects every key — including one naming a column this entity has. That is
the intended state: the one route in this slice is a `POST` that accepts no query
parameters, so there is no client string to allowlist (technical-spec §10.3). The clause
gets added the day a route accepts a sort key, and not before.
