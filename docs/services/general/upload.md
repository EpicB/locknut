# `src/services/general/upload.rs`

Two stores, one transactional and one not, and this file is where the asymmetry between
them is decided. The order is **open the unit of work, insert the row, write the file,
then commit** (§11), which makes a record naming a file that is not there impossible and
an orphan file possible. That is the correct direction: a dangling record is a 500 on
somebody's later read, an orphan file is some wasted disk nothing will ever look at.
Nothing here reaps them, and nothing anywhere does yet — but the *place* for it now exists
and is settled. §11 asked for "a startup or scheduled pass, not a spawn" (open question 5,
and D31 for why not a spawn); the background-task-runner slice built that pass —
`src/utilities/workflows/worker.rs::Worker::sweep`, an interval of idempotent deletions with an off switch
(that spec's §9). The orphan reaper is deliberately **not** on it yet: it is the first job
that would delete *files* rather than rows, so it needs a listing seam `src/utilities/file_system/storage.rs`
does not have and a grace window so it cannot reap an upload between its write and its
insert. When both exist it is one call in `sweep` and one field in `SweepReport`, and open
question 5's *where* is answered in advance.

**Neither store is pre-checked** (D44). There is no `SELECT` for an existing
`storage_name` — the unique index is the authority, and a 128-bit collision is a bug or an
entropy failure rather than a client condition, so it stays a 500 and is *not* translated
to [`AppError::Conflict`]. There is no `exists()` on the path either: the file is opened
with `create_new`, so the kernel refuses atomically. A check-then-act on a filesystem is
the same race as a read-then-insert in a store with no index to fall back on.

It holds a [`RepositoryFactory`] and a [`PathBuf`] and reaches persistence only through
`Repository<E>` and [`UnitOfWork`] (CLAUDE rule 7, code-style §7 `[HARD]`, D17). Holding a
directory path is not holding a connection: the rule is about bypassing the soft-delete and
audit invariants, and a path bypasses neither. Nothing here hand-writes an `is_deleted`
filter (CLAUDE rule 5 — this service performs no read at all) and nothing hand-sets an
audit column: `Repository::add` stamps `created_on` and `created_by` from the acting
session (CLAUDE rule 6), and `created_by` *is* the row's owner (§10.2).

## `spawn_blocking` around `std::fs`, and not `tokio::fs`

Task 11 asks for `tokio::fs`, "which is `spawn_blocking` by construction". It would
compile — but only by accident: `Cargo.toml` declares `tokio` with `rt-multi-thread`,
`macros` and `signal`, and neither `fs` nor `io-util` is among them. Both are on in this
build solely because `sqlx-core` turns them on, and a crate that calls an API it did not
ask for is one dependency bump away from not compiling. Declaring the features is an edit
to infra-agent's file, so the write is spelled explicitly instead, which costs two lines
and buys three things: CLAUDE rule 11 is satisfied greppably rather than by a claim about
what `tokio::fs` does internally; the peak-memory arithmetic in §6 is unchanged, because
`tokio::fs`'s own write path copies the buffer exactly as [`write_new_file`] does; and a
blocking task that panics or is cancelled becomes an [`AppError::Storage`] whose text is
written in this file and names the write (`write_task_fault`, D107), where `tokio::fs`
would hand back one of tokio's own, which name nothing: `background task failed` from its
`asyncify`, `task panicked` or `task was cancelled` from a `File`'s write. Neither
spelling resumes the panic (CLAUDE rule 1).

## Logging

§15's table is `[HARD]` on one row: **`original_filename` is never logged, at any level,
on any path.** The one event this module emits carries the record id, the generated
storage name, the decided content type, the size and the acting account — every one of
them server-derived or a number. The sender's label is held as an
[`UploadFilename`], whose `Debug` redacts, so even a `?`-formatted field could not surface
it.

[`PathBuf`]: std::path::PathBuf

## `const STORAGE_NAME_ENTROPY_BYTES: usize = 16;`

Named rather than inlined because it is tied to the format below in two directions — a
`u128` is exactly this many bytes, and 32 hex characters is exactly this many bytes
rendered — and `ck_uploads_storage_name_format` refuses anything else.

## `pub struct UploadService`

Both are cheap to clone and neither is a connection (module docs). The directory is held
rather than read from `settings.upload.directory` per call so the service takes no
`Arc<Settings>` to reach one string — and so a unit test can point it at a temporary
directory without assembling a whole [`Settings`](crate::core::settings::config::Settings).

## `impl UploadService`

### `pub fn new(db: RepositoryFactory, directory: PathBuf) -> Self`

Sync and infallible: the directory is *verified* at boot by
[`storage::ensure_upload_dir`](crate::utilities::file_system::storage::ensure_upload_dir), before the listener
binds, so there is nothing to check here that has not already been checked more
usefully — a directory that cannot be written is a startup failure, not a 500 on the
first upload (§3).

Takes the [`PathBuf`] by value because the service owns it for the process's life;
code-style §5's "`&Path`, never `&PathBuf`" is about *borrowing* parameters, and
[`write_new_file`] below is where it applies.

### `async fn insert_then_write(`

Split out so the caller's `match` has a single future to drive and exactly one place
to roll back from, the shape `reference_data`'s multi-write paths already use.

The insert going first is the load-bearing half: the unique index gets to refuse a
duplicate `storage_name` *before* a byte is written, so a collision cannot orphan or
overwrite a file. Writing first would invert only the commit-failure case and would
hand a name to the filesystem that the database had not yet accepted.

> `let model = uow`

`add` stamps `created_on` and `created_by` from `session` (CLAUDE rule 6). The
repository is built from the unit of work, so the statement runs inside the
transaction and rolls back with it.

## `impl IUploadService for UploadService`

### `async fn store(`

> `let kind = UploadKind::sniff(bytes)?;`

§7, and it happens *here* rather than in the handler: deciding what a file is, is a
rule about content, and the handler's job is to validate the request. An empty body
is refused by this line as a 415 (§14.4), which is also what keeps `byte_size`
positive below without a second check — `ck_uploads_byte_size_positive` is a
backstop for a write that did not come through here.

> `let byte_size = i64::try_from(bytes.len()).map_err(|_| AppError::PayloadTooLarge)?;`

The cap (`upload.max_bytes`, enforced two layers out) is orders of magnitude below
`i64::MAX`, so this conversion cannot fail on any body that reached the service. It
is still a conversion and not a cast: a body that somehow exceeded `i64::MAX` is a
body far past any cap, which is exactly what a 413 says.

> `storage_name: Set(storage_name.clone()),`

Server-generated, from randomness and a `&'static str` (§8). No byte of
`filename` is an input to it.

> `original_filename: Set(filename.as_str().to_owned()),`

The sender's label, display only, stored exactly as sent (§9).

> `content_type: Set(kind.content_type().to_owned()),`

The *decided* type, never the declared one (§7).

> `..Default::default()`

Every other column is left `NotSet`: `upload_id` is the database's,
`created_on` / `created_by` are `add`'s (CLAUDE rule 6), and the soft-delete
pair takes its column defaults — nothing in this slice retires a row.

> `uow.rollback().await?;`

Rolled back explicitly rather than dropped: `UnitOfWork::drop` logs at
`error!` when neither terminal was called, precisely so this branch cannot
be forgotten. A failed write therefore leaves no record — the assertion
§11's ordering exists for.

> `uow.save_changes().await?;`

The commit is last, so its failure is the one case that leaves an orphan file (§11).

> `tracing::info!(`

The one event this module emits, and every field in it is server-derived or a
number (§15). `original_filename` is absent, at this level and every other.

> `filename: filename.clone(),`

The value that was validated and inserted, cloned rather than read back out of
the model: the column is `varchar(255)` in *characters* where the newtype bounds
255 *bytes*, so re-parsing a round-tripped string is a second place the two
bounds could be made to disagree.

> at the end of the block, after `created_on: model.created_on,`

Deliberately no `storage_name` — `StoredUpload` has no field for it (§8, §12).

## `fn generate_storage_name(kind: UploadKind) -> Result<String, AppError>`

Both halves are server-side by construction — 128 bits drawn from the OS CSPRNG and a
`&'static str` from a closed enum — so the sender's filename is not an input to this
function and *cannot* become one without changing its signature. The result is what
`ck_uploads_storage_name_format`'s `^[0-9a-f]{32}\.[a-z0-9]{2,4}$` accepts, which the
database re-checks for any write that did not come through here.

**No UUID crate** (§8): a v4 UUID would be a new dependency for a formatting concern, and
its hyphens and version nibble buy nothing — they would spend four of the 128 bits and
break the check constraint's character class.

`OsRng` in rand 0.9 implements only the fallible `TryRngCore`, matching
[`refresh_token::generate`](crate::web::extensions::refresh_token::generate); `rand::random` was
rejected for the reason that file gives, that its infallible surface panics on a failed
reseed and CLAUDE rule 1 forbids a panic on a handler-reachable path.

> `let value = u128::from_be_bytes(seed);`

Endianness is immaterial for a uniformly random value; `from_be_bytes` is named for
determinism of reading, not of result. `{:032x}` is exactly 32 lower-case hex
characters, zero-padded, for every `u128` — including the ones with leading zero bytes,
which is what the padding is for.

## `async fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), AppError>`

`create_new` is `O_EXCL`: the kernel refuses atomically if the name is taken, so there is
no `exists()` call to lose a race with (D44, §11). A refusal is an ordinary
[`AppError::Storage`] and is not special-cased — at 128 bits it means an entropy failure,
not a client condition.

Takes `&Path`, never `&PathBuf` or `&str` (code-style §5), and the caller built it by
joining the upload root with a generated name — no path is built by string concatenation
anywhere in this slice (§8).

The blocking work runs under [`spawn_blocking`](tokio::task::spawn_blocking) (CLAUDE rule
11), which the module docs argue for in preference to `tokio::fs`. Both arguments are
copied into the task because it outlives this frame's borrows; the copy of `bytes` is what
`tokio::fs` would make internally anyway, so §6's peak-memory arithmetic is unchanged.

> `.map_err(|err| write_task_fault(&err))?;`

A `JoinError` is a panic inside the closure or a cancelled runtime; neither is an
`io::Error`, and both are the same 500 to a caller. Mapped to an error rather than resumed
so no handler-reachable path can panic (CLAUDE rule 1), and mapped by `write_task_fault`,
below, rather than formatted into one: `JoinError`'s `Display` and `Debug` quote a panic's
message (D107).

## `fn write_task_fault(err: &tokio::task::JoinError) -> io::Error`

What `write_new_file` maps its join's error through. Neither failure should happen. The
closure opens a file and writes to it, and both calls return their errors. A blocking task
that has started cannot be cancelled, and nothing aborts this one before it starts, because
`write_new_file` awaits the handle where it makes it: a cancelled join can only mean the
runtime is being torn down and the task never ran. A join failure is a server fault all the
same, and never a silent success: `store` rolls its insert back as it does for any failed
write.

**The text is one of two fixed ones** (D107; spec 2026-11-22-resource-bounds, technical-spec
§9): `the upload write task panicked; its message is not recorded`, or
`the upload write task was cancelled`. It is the whole of the `io::Error`'s text, and the
`?` in `write_new_file` makes that error an [`AppError::Storage`], as it does one the
filesystem produced.

**Why the join error is not formatted.** tokio quotes a panic's message in a join error's
`Display` and in its `Debug`, whenever the payload is a string
(`tokio-1.53.1/src/runtime/task/error.rs:135-167`). A panic message is arbitrary text from
arbitrary depth, and the closure that would be panicking here holds an upload's bytes and
the path they go to. Before D107 this join's `map_err` formatted the join error into the
`io::Error` it returned, and the renderer logs an error's source chain in the `source` field
of `request failed`. So a write task's panic message would have been written to the log,
where security.md §2 wants the shape of a failure and not its contents, and to no response.

> `let text = if err.is_panic() {`

Whether the task panicked is the one thing read from the join error, as in the worker's loop
(`src/utilities/workflows/worker.rs`) and in `join_fault`
(`src/core/extensions/password.rs`). The error is only borrowed, the closure in
`write_new_file` drops it, and neither its `Display` nor its `Debug` is ever rendered.

**What does not change.** The variant, and with it the answer: 500, code `INTERNAL`, message
`storage error`. D80 said a fixed text would not change the label, and D107 does not
(resource-bounds technical-spec §13.19). `AppError::Internal` at this site is that spec's
§18 Q7, not built.

**What this does not close.** No panic hook is installed, so Rust's default one still prints
a panic's message and location to standard error, and the collector ships that stream
(`observability/collector.yaml`). The service's own lines no longer carry a write task's
panic message. The log store can still receive it. A hook is edge-hardening's §18 Q4, not
built.

## `mod tests;`

### `fn a_storage_name_is_thirty_two_hex_characters_and_an_allowlisted_extension()`

> `for (kind, extension) in [`

Every kind, because the extension half comes from the allowlist and a future entry
that broke the character class would be refused by the database rather than here.

### `fn two_storage_names_differ()`

> `let first = generate_storage_name(UploadKind::Png).expect("the OS CSPRNG answers");`

The weakest possible statement of "128 bits of randomness", and the one that
actually catches the failure worth catching: a constant seed, a forgotten draw, or
a name derived from something stable would collide here on the second call and be
refused by the unique index in production.

### `async fn a_second_write_to_the_same_path_is_refused_rather_than_overwriting()`

> `let dir = std::env::temp_dir().join(format!(`

`create_new` is the whole file-side guard (§11, D44). Asserted directly because the
failure mode of losing it is silent: `create(true)` compiles, passes every
happy-path test, and truncates somebody else's file the day two names collide.

`temp_dir()` plus the process id, following `src/utilities/file_system/storage.rs`'s pattern — `tempfile`
is not a dependency and adding one for a two-line path is not this box's business.

### `async fn a_write_into_a_missing_directory_is_a_storage_error_naming_no_filename()`

> `let missing = std::env::temp_dir()`

The failure path a full disk or an unmounted volume takes, and the §15 assertion
that rides on it: whatever the filesystem said, the rendered error carries no
sender-supplied text. It cannot — this function is never given any.

### `async fn a_failed_write_task_is_a_fixed_text_and_never_the_panics_message()`

The join test (D107; resource-bounds technical-spec §11), the counterpart of the one in
`tests/core/extensions/password.rs`. It calls `write_task_fault` itself, reached through
`use super::*` (D99), on two real join errors. Each result is made the `AppError` a caller
of `write_new_file` gets, by the `From` that function's `?` applies, and read through
`everything_rendered`: the error's `Display`, its `Debug`, and every error beneath it, which
is more than the renderer logs of it. Rendering the `AppError` and not the bare `io::Error`
loses nothing, because the `io::Error` is the first error beneath it. That helper is a copy
of the one in `tests/infrastructure/persistence/context/pool.rs`, which is private to its
module. The test writes no file.

It pins the mapping function and not its call site: nothing here makes `write_new_file` join
a task that panics. That `write_new_file` maps its join through `write_task_fault` is read
from the source (resource-bounds spec, criterion 23).

> `std::panic::resume_unwind(Box::new(A_PANIC_MESSAGE.to_owned()))`

The blocking task unwinds with the sentinel as its payload, a `String`, which is what a
formatted panic message is. `resume_unwind` was chosen over the panic macro, which `tests/`
allows. It does not call the panic hook, so nothing is printed to standard error, and when
the test fails every sentinel in its output is from the returned error. tokio builds the
join error from the payload either way, and the first assertion checks that it quotes it.

> `let never_finishes = tokio::spawn(std::future::pending::<()>());`

The cancelled half. A blocking task cannot be aborted once it has started, so this join
error comes from an async task that never finishes, aborted. It is the same type either way,
and `is_panic()` is all `write_task_fault` reads of it.

> `displayed.contains(A_PANIC_MESSAGE) && debugged.contains(A_PANIC_MESSAGE),`

Asserted first, on the join error's own two renderings. Without this the test would pass
against a tokio that quoted nothing, and would prove nothing.

> `!from_the_panic.contains(A_PANIC_MESSAGE),`

The assertion the fix is for. With `write_task_fault` formatting the join error again, the
test fails here, and its message prints the chain with the sentinel in it.
