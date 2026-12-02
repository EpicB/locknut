# `src/utilities/file_system/storage.rs`

A leaf file, not a `src/storage/` module (infrastructure-wiring technical-spec §1,
decision 7 — **bare `§` references in this module are to that spec**): this is one
function, called once before the listener binds. The Phase 3 upload *service* was named
here as the work that might later justify a module and a decision entry. It landed, and
it did not: the leaf stays a leaf, keeps `ensure_upload_dir`, and gains nothing. None of
that slice is storage plumbing — the validated newtypes went to
[`crate::core::upload_filename`] and [`crate::core::upload_kind`], beside their
[`language_code`](crate::core::language_code) and
[`lookup_type`](crate::core::lookup_type) siblings; the
[`IUploadService`](crate::core::services::general::upload::IUploadService) contract went to
[`crate::core::services`] and its implementation to [`crate::services::general::upload`],
because the former holds contracts only (file-upload technical-spec §1, whose table says
`src/core/services/upload.rs` and whose dated amendment corrects it). **No
`decisions.md` entry was needed**: one was anticipated *if* a module appeared, and none
did, so the answer lives in that §1 and here rather than in a decision that decided
nothing.

Its rejected alternative names the condition under which this flips — putting the write
itself here, as a `write_new(dir, name, bytes)` helper, lost because the write is a few
lines with no logic in it, and wins the day a *second* writer appears (a retrieval slice
reading by stored name, an orphan reaper), because two callers then share a path-joining
convention and that convention wants one home. Today there is exactly one writer.

The directory path is not a secret, unlike the database and cache URLs, so errors here
name it freely. That is the whole point of the check: a missing volume mount surfaces as
a startup failure that names the path an operator must fix, rather than as a Phase 3 500
the first time an upload is written (technical-spec §2, §3).

## `pub fn ensure_upload_dir(settings: &UploadSettings) -> io::Result<()>`

Creates the directory and any missing parents — a no-op when it already exists — then
verifies it is actually writable by creating and removing a uniquely-named probe file
inside it. The probe is deliberate: permission bits can report a directory writable that
a write still rejects (under root, or on some filesystems), so the only honest check is
to write and remove rather than to inspect metadata (technical-spec §2). `main.rs`
treats a failure here as fatal: a directory that cannot be created or written is a
startup failure, not a Phase 3 500 (technical-spec §3).

> `let dir = Path::new(&settings.directory);`

Boot-only: called once, pre-bind, in the same startup-code category as `persistence::connect`'s
eager connect. This filesystem I/O is not the request-path blocking CLAUDE.md rule 11
targets — it runs once before the runtime serves anything (technical-spec §3).

> `let probe = dir.join(format!(".write-probe-{}", std::process::id()));`

Write-and-remove, not a permission-bit check: a uniquely-named probe file keyed by the
process id so two instances sharing a mount cannot collide on it.

## `fn named(directory: &str, source: io::Error) -> io::Error`

The directory is what an operator must fix — a wrong path, a missing mount — so it goes
in the message. The path is not a secret, so naming it is safe (technical-spec §2), and
preserving the original `kind` keeps a caller's `?`-propagated error accurate.

## `mod tests;`

### `fn settings_for(path: &Path) -> UploadSettings`

> `max_bytes: 5_242_880,`

The boot check reads the directory and nothing else; the cap belongs to the
upload route's body limit, so any valid value serves here.

### `fn creates_an_absent_directory()`

> `let _ = std::fs::remove_dir_all(&dir);`

Guarantee the precondition: the directory does not yet exist.

### `fn errors_on_a_non_creatable_path_and_names_the_directory()`

> `let blocker = temp_target("not-a-dir");`

Root-safe construction: a regular *file* stands where a parent directory should be,
so `create_dir_all` fails with NotADirectory (ENOTDIR) regardless of uid — unlike a
read-only-parent approach, which root would sail through.

> `let inside = blocker.join("sub");`

The configured directory sits *inside* the file, which cannot be a parent.
