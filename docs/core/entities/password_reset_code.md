# `src/core/entities/password_reset_code.rs`

The third entity and the near-sibling of [`super::refresh_token`]: its columns mirror
`m20260726_000004_create_password_reset_codes` exactly, in the same order, so the
entity mapping and the schema stay a one-file diff apart.

It carries the **same marker set `refresh_token` does — [`Creatable`](crate::infrastructure::persistence::Creatable)
and nothing else** — and for the same two reasons, which technical-spec §3 states and
which are worth keeping next to the code because both are the kind of omission a later
reader "fixes":

- **Not [`SoftDeletable`](crate::infrastructure::persistence::SoftDeletable).** A dead credential is dead.
  `consumed_at IS NULL AND expires_at > now` *is* the liveness test — the one every
  statement in technical-spec §4 applies — so an `is_deleted` column beside it would be
  a second, weaker way to say the same thing, and D16's unconditional filter would then
  be running on a table where "deleted" means nothing. There is no `is_deleted` /
  `deleted_on` column to declare, so the D16 filter does not apply to reads here and
  `.include_deleted()` never arises.

- **Not [`Updatable`](crate::infrastructure::persistence::Updatable).** There is no field a caller edits. Every
  mutation a row in this table takes — `consumed_at` on success, on supersession, and on
  reaching the attempt cap; `attempts` on a failed presentation — goes through the
  guarded statements in technical-spec §4, whose predicates *are* the safety property.
  [`Repository::update`](crate::infrastructure::persistence::Repository::update)'s unconditional
  update-by-primary-key is exactly the unguarded shape D25 exists to avoid: two
  concurrent presentations both read `consumed_at IS NULL`, both write, and one code is
  redeemed twice. So `updated_by` would record nothing this table wants recorded, and
  the absent marker is what keeps the unguarded path from looking like the intended one
  (D25, D32).

Where the two entities differ is the sort allowlist, and only in form: this one declares
`createdOn`, where [`super::refresh_token`] declares no `sortable:` clause at all. **The
entry exists because the allowlist is declared per entity, not because any route can
reach these rows** — no route lists them and none should. A reset code is a live
credential; the only reads of this table are the by-owner lookups in technical-spec §4,
and `attempts` in particular is deliberately not exposed to a client (§16 OQ 4), because
a "you have N tries left" count tells a probing stranger that an address has a live code
— which is exactly what §9's response-time floor spends latency to hide.

Two shape decisions carry over from [`super::refresh_token`], for the same reasons:

- **Timestamps are [`DateTimeUtc`], not `DateTimeWithTimeZone`.** Both map to the
  migration's `TIMESTAMPTZ`, but code-style §10 fixes the Rust representation to
  `DateTime<Utc>`, which is also what the repository stamps (`Value::from(Utc::now())`)
  and what the guarded statements compare against. Choosing `DateTime<Utc>` here keeps
  audit stamping working with no change to `Repository::add`.

- **No `Serialize` / `Deserialize`.** This `Model` carries the stored `code_hash`, and a
  hash of a six-digit code is reversible by anyone who reads it (technical-spec §2:
  hashing here is hygiene, not secrecy). Nothing from this table ever reaches a response
  body — both endpoints return an empty one (§10) — and making the `Model`
  unserializable is the surest guarantee (code-style §12). `Debug` / `Clone` /
  `PartialEq` match the sibling entities.

The creation-audit columns are declared to the repository through a single
[`impl_repository_entity!`](crate::impl_repository_entity) invocation, which emits both the total
[`RepositoryEntity`](crate::infrastructure::persistence::RepositoryEntity) hooks the repository reads and the
[`Creatable`](crate::infrastructure::persistence::Creatable) marker a service bounds on, so the two can never
drift (`src/infrastructure/persistence/repositories/traits.rs`, technical-spec §3).

## `pub struct Model`

Field order and types are exactly `m20260726_000004_create_password_reset_codes` §1.
`consumed_at` is nullable because it is unset while the code is live; a non-null value
means dead, whatever killed it — success, supersession, or a spent budget — and nothing
reads which (technical-spec §1).

## `crate::impl_repository_entity!`

One invocation declares the single `created:` audit pair and the sort allowlist — and
nothing else. No `soft_delete:` (a dead credential is dead; `consumed_at` plus
`expires_at` is the liveness test) and no `updated:` (every mutation goes through a
guarded statement, so there is no field a caller edits): technical-spec §3, module docs.

The allowlist key is the wire (camelCase) spelling (code-style §12); any other key fails
closed at `QueryOptions::order_by_key`. `createdOn` is the only sortable column — and it
is here because the allowlist is declared per entity, not because a client can reach
these rows. `codeHash`, `attempts`, `expiresAt`, and `consumedAt` are deliberately
absent: a sortable credential column is an oracle, orderable by a caller who should not
be reading this table at all.
