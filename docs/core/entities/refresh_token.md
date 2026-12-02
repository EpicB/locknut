# `src/core/entities/refresh_token.rs`

The second non-fixture entity, and the sibling of [`super::user`]. Its columns mirror
`m20260724_000002_create_refresh_tokens` exactly, in the same order, followed by the
`session_version` that `m20261123_000011_add_session_versions` appends, so the entity
mapping and the schema stay easy to diff.

This is the **first entity that is `Creatable` and nothing else** — no
[`SoftDeletable`](crate::infrastructure::persistence::SoftDeletable), no [`Updatable`](crate::infrastructure::persistence::Updatable),
and no sort allowlist. Where [`super::user`] declares all three column pairs and a
list-endpoint sort allowlist, this one declares only `created:`. Technical-spec §2
records why:

- **Not soft-deletable.** A security credential wants to be either gone or
  unambiguously spent, not soft-deleted into a state where `.include_deleted()` could
  still surface it. There is no `is_deleted` / `deleted_on` column, so the D16 filter
  simply does not apply to reads of this table — `get_single` on a `token_hash` is
  already the exact-match lookup the refresh path needs.

- **Not updatable.** The one mutation this row ever takes — setting `consumed_at` when
  the token is redeemed — is itself the "when it was spent" audit, so a separate
  `updated_on` / `updated_by` pair would only duplicate it. That mutation still routes
  through [`Repository::update`](crate::infrastructure::persistence::Repository::update), which for a
  non-`Updatable` entity stamps nothing and emits only the changed column.

- **No sort allowlist.** This entity backs no list endpoint (technical-spec §4), so it
  declares no `sortable:` clause. [`RepositoryEntity::sort_column`](crate::infrastructure::persistence::RepositoryEntity::sort_column)
  therefore falls through to its fail-closed default and rejects every key.

Two shape decisions carry over from [`super::user`], for the same reasons:

- **Timestamps are [`DateTimeUtc`], not `DateTimeWithTimeZone`.** Both map to the
  migration's `TIMESTAMPTZ`, but code-style §10 fixes the Rust representation to
  `DateTime<Utc>`, which is also what the repository stamps (`Value::from(Utc::now())`)
  and what every fixture uses. Choosing `DateTime<Utc>` here keeps audit stamping
  working with no change to `Repository::add`/`update` — `DateTimeWithTimeZone` would
  have forced one (see `super::user`'s note and the handoff).

- **No `Serialize` / `Deserialize`.** A raw refresh token is a credential; the wire
  types are separate DTOs (a later box), and this `Model` — which carries the stored
  `token_hash` — must never reach the wire. Making it unserializable is the surest
  guarantee (technical-spec §11, code-style §12). `Debug` / `Clone` / `PartialEq`
  match the fixtures and [`super::user`].

The creation-audit columns are declared to the repository through a single
[`impl_repository_entity!`](crate::impl_repository_entity) invocation, which emits both the total
[`RepositoryEntity`](crate::infrastructure::persistence::RepositoryEntity) hook the repository reads and the
[`Creatable`](crate::infrastructure::persistence::Creatable) marker a service bounds on, so the two can never
drift (`src/infrastructure/persistence/repositories/traits.rs`, technical-spec §4).

## `pub struct Model`

Field order and types are exactly `m20260724_000002_create_refresh_tokens` §1, then
`session_version` from `m20261123_000011_add_session_versions`.
`consumed_at` is nullable because it is unset until the token is redeemed; a non-null
value on presentation is a replay (technical-spec §2, §8).

### `pub session_version: i32,`

The owning account's session version when this token was issued (D109). It is taken from the
read that authorised the issue (spec 2026-11-23-session-revocation §5):
the inserted account at registration, the verified account at sign-in, and rotation's own
account read. Rotation compares it with the account's current version and refuses a token issued
under an older one, so a refresh token a reset left behind cannot rotate.

It is written once, on insert, and never updated, so `consumed_at` stays this row's one
mutation. A row inserted without it takes the column's default, `0`.

## `crate::impl_repository_entity!`

One invocation declares the single `created:` audit pair — and nothing else. No
`soft_delete:` (technical-spec §2: a credential is gone or spent, never soft-deleted),
no `updated:` (its one mutation, `consumed_at`, is its own audit), and no `sortable:`
(it backs no list endpoint). The absent `sortable` clause leaves
`RepositoryEntity::sort_column` at its fail-closed default, which rejects every key.
