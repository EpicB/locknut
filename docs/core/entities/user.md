# `src/core/entities/user.rs`

The first non-fixture entity, and the first real use of `Repository<E>` against a
migration-backed table. Its columns mirror `m20260724_000001_create_users` exactly,
in the same order, followed by the `session_version` that
`m20261123_000011_add_session_versions` appends, so the entity mapping and the schema stay
easy to diff.

Three shape decisions are load-bearing:

- **`user_type` is typed [`UserRole`], not `i16`.** The [`DeriveActiveEnum`] mapping
  turns the `SMALLINT` column into a closed enum at the persistence boundary
  (code-style §10, D7), so an illegal role is unrepresentable in the `Model` rather
  than a validated integer. The discriminants are fixed in
  [`crate::core::enums`] and never renumbered.

- **Timestamps are [`DateTimeUtc`], not `DateTimeWithTimeZone`.** Both map to the
  migration's `TIMESTAMPTZ`, but code-style §10 fixes the Rust representation to
  `DateTime<Utc>`, which is also what the repository stamps (`Value::from(Utc::now())`)
  and what every existing fixture uses. Choosing `DateTime<Utc>` here keeps audit
  stamping working with no change to `Repository::add`/`update`/`delete` — see the
  handoff for why `DateTimeWithTimeZone` would have forced one.

- **No `Serialize` / `Deserialize`.** The wire types are separate DTOs (a later box);
  the entity is never a request or response body. `password_hash` in particular must
  never reach the wire, and the surest way to guarantee that is to make the `Model`
  unserializable (technical-spec §11, code-style §12). `Debug` / `Clone` / `PartialEq`
  match the fixtures.

The soft-delete (`is_deleted` / `deleted_on`) and audit (`created_*` / `updated_*`)
columns are declared to the repository through a single [`impl_repository_entity!`](crate::impl_repository_entity)
invocation, which emits both the total [`RepositoryEntity`](crate::infrastructure::persistence::RepositoryEntity)
hooks the repository reads and the [`SoftDeletable`](crate::infrastructure::persistence::SoftDeletable) /
[`Creatable`](crate::infrastructure::persistence::Creatable) / [`Updatable`](crate::infrastructure::persistence::Updatable) markers a
service bounds on, so the two can never drift (`src/infrastructure/persistence/repositories/traits.rs`, technical-spec §4).

## `pub struct Model`

Field order and types are exactly `m20260724_000001_create_users` §1, then
`session_version` from `m20261123_000011_add_session_versions`. `last_login`,
`updated_on`, `updated_by`, and `deleted_on` are nullable because they are unset
until, respectively, the first sign-in, the first update, or a soft delete.

### `pub email: String,`

Two indexes cover this column (`m20260726_000003_canonical_lowercase_email`), both
partial on `WHERE is_deleted = false` so a soft-deleted account releases its
address, and neither one a column constraint:

- `ux_users_email_active` — **unique**, keyed on `lower("email")`. The rule: it is
  what makes two casings of an address one address, including against a writer that
  bypasses the DTO layer (psql, an importer). Its name is what the driver reports on
  a collision, which is how the service layer maps it to 409 rather than a 500.
- `ix_users_email_active` — **non-unique**, keyed on `email` itself. The access
  path: an expression index answers only its expression, so the unique index above
  cannot serve `Column::Email.eq(...)`, and without this one the sign-in lookup
  would scan every live row.

`Column::Email.eq(...)` is therefore an exact match against an equally canonical
needle, with no `lower()` on either side of the comparison — the stored value is
canonical because the DTO layer normalises at deserialization, so a service asking
for `Func::lower(...)` would be compensating for a problem that no longer exists.

### `pub session_version: i32,`

The account's session version (D108). `INTEGER NOT NULL DEFAULT 0`, so every account that
existed before the migration reads `0` and nothing backfills it. Under D108 a completed
password reset moves it, which retires every token issued at an earlier version. Every refresh
row records the version it was issued under (D109, [`super::refresh_token`]).

[`Repository::bump_session_version`](crate::infrastructure::persistence::Repository::bump_session_version)
is the only thing that moves it: by one, in the database. A write that set it from a value read
earlier would lose any increment committed in between (spec 2026-11-23-session-revocation
§13.4). It is not sortable.

## `crate::impl_repository_entity!`

One invocation declares the soft-delete pair, both audit pairs, and the sort
allowlist. The allowlist keys are the wire (camelCase) spellings (technical-spec §4,
code-style §12); any other key fails closed at `QueryOptions::order_by_key`. `email`,
`fullName`, and `createdOn` are the only sortable columns — `passwordHash`,
`userType`, `sessionVersion`, and the audit/soft-delete bookkeeping are deliberately absent.
