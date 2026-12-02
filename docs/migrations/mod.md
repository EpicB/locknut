# `src/migrations/mod.rs`

[`Migrator`] is the `sea-orm-migration` runner the `migrate` subcommand drives
(technical-spec §10). It is a top-level module beside `persistence/`, not inside it:
migrations are a process concern the CLI reaches directly, not part of the
repository's public surface. `persistence/` opens the pool and applies the soft-delete and
audit invariants; this module only owns the ordered list of schema changes.

## The set

[`Migrator::migrations`] returns the ordered list, oldest first. Phase 1b shipped
**zero** migrations — an empty migrator was correct, not a stub, because
`Migrator::up` on an empty set still creates SeaORM's `seaql_migrations` bookkeeping
table, so `migrate status` against a fresh database succeeded and reported nothing
pending. Phase 2 (spec 2026-07-24-user-authentication) adds the first entry,
`m20260724_000001_create_users`, and the set grows from there.

## Adding a migration (the convention the next person follows)

`sea-orm-migration` puts each migration in its own file, named for the moment it was
authored so the set has a stable, sortable order:

```text
m{YYYYMMDD}_{NNNNNN}_{description}.rs
```

`YYYYMMDD` is the authoring date, `NNNNNN` a six-digit sequence that runs across the
whole set rather than within a day: each migration takes the next number, whatever its
date (`000001` to `000011` so far), so the sequence alone fixes the order. `description`
is `snake_case`. The Phase 2 spec's first migration is
`m20260724_000001_create_users.rs`.

Each file declares a unit struct named `Migration` and implements `MigrationTrait`
for it, whose `up` and `down` are `async`. Every migration has a working `down`:
the `migrate up -> down -> up` round-trip in the handoff checklist proves it. Use
`#[derive(DeriveMigrationName)]`, which derives the migration's recorded name from
the module path, so the file name is the source of truth.

```ignore
// src/migrations/m20260724_000001_create_users.rs
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> { /* ... */ }
    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> { /* ... */ }
}
```

Then wire it in, here, in two places: declare the module and push its `Migration`
onto the vector, in authoring order (oldest first):

```ignore
mod m20260724_000001_create_users;

fn migrations() -> Vec<Box<dyn MigrationTrait>> {
    vec![Box::new(m20260724_000001_create_users::Migration)]
}
```

## Two standing rules for the author (data-agent's specification)

- **Migrations are immutable after merge.** Never edit a merged migration to fix a
  schema mistake — every deployed database has already run it. Fix forward with a
  new migration appended to the vector.
- **Unique indexes on soft-deletable columns are partial** (`WHERE is_deleted =
  false`). A plain unique index makes soft-deleting a row permanently burn that
  value, because the deleted row keeps occupying it.

  **One exception exists and it is the only one:** `ux_uploads_storage_name`
  ([`m20260728_000009_create_uploads`]) is plain, because the value it makes unique
  names a file on a disk that a soft delete does not unlink — so releasing it for
  reuse would let a second row claim a name a first row's file still occupies.
  Burning the value is the *correct* outcome exactly when the value names something
  outside the database that outlives the row; everywhere else — an email, a locale
  code, a `(type, code)` pair — it is the bug this rule prevents. Departing from the
  rule means making that argument in the migration's module documentation, as that
  one does.

## `pub struct Migrator;`

Implements `MigratorTrait` so the `migrate` subcommand (technical-spec §10) can
apply, revert, and report on schema changes through one entry point. The set is
empty in Phase 1b; see the module documentation for how to add the first migration.

## `impl MigratorTrait for Migrator`

### `fn migrations() -> Vec<Box<dyn MigrationTrait>>`

The first entry (Phase 2, spec 2026-07-24-user-authentication) creates `users`;
the second creates `refresh_tokens`, which carries a foreign key onto `users`
and so must apply after it. The third canonicalises `users.email` to lowercase
and re-keys its unique index onto `lower("email")`; it follows both because it
rewrites data and replaces an index the first one created, and a fix-forward can
only ever come after the migration it corrects — the first is immutable now that
it has merged. The fourth (Phase 2's OTP box, spec 2026-07-26-password-reset-otp) creates
`password_reset_codes`, which carries a foreign key onto `users` and so must
apply after it. The fifth (Phase 3's i18n slice, spec 2026-07-27-db-driven-i18n)
creates `languages`, the first table in the set that depends on nothing before it
— it is appended rather than inserted because the set is an authoring order, not a
dependency graph, and a merged set never reorders. The sixth (same slice) creates
`resource_keys`, which likewise depends on nothing before it and is likewise
appended; it is the only table in the set that is soft-deletable *without* carrying
`updated_on` / `updated_by`, which is deliberate and argued in its module
documentation rather than left to be inferred here. The seventh (same slice) creates
`resource_values`, and unlike the two before it this position is a **dependency**
rather than an authoring order: it carries foreign keys onto both `languages` and
`resource_keys`, so it must apply after both and revert before either. The eighth
(Phase 3's reference-data CRUD slice, spec 2026-07-27-reference-data-crud) creates
`lookups`, and its position is an authoring order again: it carries no foreign key
and nothing references it, so it could sit anywhere after the bookkeeping table and
sits here because a merged set never reorders. The ninth (Phase 3's file-upload
slice, spec 2026-07-28-file-upload-endpoint) creates `uploads`, likewise unattached
in both directions and likewise appended, and it is the one table in the set whose
unique index is **plain rather than partial** — a deliberate exception to the
standing rule below, argued in its module documentation rather than left to be
inferred here, because the value it makes unique names a file on a disk that
outlives the row's retirement. The tenth (Phase 4's background-runner slice, spec
2026-09-21-background-task-runner) creates `outbox_messages`, the durable queue behind
the password-changed notice, and its position is a **dependency** again: it carries a
foreign key onto `users`, so it must apply after the first and revert before it. It is
the first table in the set created for something other than a request path, and the
first whose *absent* columns are a stated design — no payload, no address, no body, so
the row is structurally unable to hold a code or an address, with a column census
pinning that against the live schema — argued in its module documentation rather than
left to be inferred here. The eleventh (spec 2026-11-23-session-revocation) adds
`session_version` to `users` and to `refresh_tokens`, the first migration to add a column
to a table that already exists. Its position is a dependency on both tables, and its
module documentation argues why the default stays, what its lock can queue behind, and
what a revert reopens. Each new migration is `Box::new(module::Migration)`, appended
in authoring order — see the module documentation for the file-naming convention.
