# `src/core/entities/mod.rs`

D97's `Core/Entities` home: the SeaORM entities the repository reads and writes, and
their [`impl_repository_entity!`](crate::impl_repository_entity) marker-trait
declarations. [`user`] is soft-deletable, audited, and sortable; the two credential
tables — [`refresh_token`] and [`password_reset_code`] — are `Creatable` only, because a
credential is spent rather than soft-deleted and every mutation it takes goes through a
guarded statement (spec 2026-07-24-user-authentication §2, spec
2026-07-26-password-reset-otp §3), and the queue table [`outbox_message`] joins them on
both counts, because a message is **delivered or undeliverable rather than deleted** and
its one contended mutation is a guarded claim (spec 2026-09-21-background-task-runner §3);
[`language`] is soft-deletable and fully audited but
declares **no** sort allowlist, because retiring a locale must leave the translations
pointing at it intact while no i18n endpoint accepts a client sort key (spec
2026-07-27-db-driven-i18n §2); [`resource_key`] is soft-deletable and `Creatable` but
**not** `Updatable`, because the key is the identity client code references, so a rename
is a delete plus a create (same spec, §1); [`resource_value`] is soft-deletable, fully
audited, and likewise unsortable, and is the first entity here with **non-empty
`Relation` variants** — one per foreign key, declared as schema truth rather than as a
read path, because the catalogue read joins three reads in memory instead (same spec, §4,
§14 decision 2); [`lookup`] is soft-deletable, fully audited, and likewise unsortable, and
is the first entity here that is neither an account, a credential, nor part of the i18n
set — it declares `Updatable` where the reference's `Lookup` implements no updation
interface despite exposing a `PUT`, and its module doc carries the rule nothing else can
enforce: `lookup_type` is a cache-key segment and must never reach `Repository::update`
(spec 2026-07-27-reference-data-crud §2); [`upload`] is soft-deletable and `Creatable`
but **not** `Updatable` and likewise unsortable, because an upload has no editable field
— the name, type and size are properties of bytes written once — and it is the first
entity here that records something *outside* the database, which is why its unique index
is plain rather than partial and why it declares `SoftDeletable` before anything deletes
(spec 2026-07-28-file-upload-endpoint §10.1, §10.3); and [`outbox_message`], introduced
above beside the credentials whose marker set it shares, is the first entity here that
backs **no request at all** — its two terminal timestamps are states a reader needs to see
(the sweep prunes delivered rows, the hourly warning counts undeliverable ones), which is
why an `is_deleted` column beside them would put D16's unconditional filter between an
operator and exactly the rows they came looking for, and its own module says so at length
because that is the omission a later reader would "fix" (same spec, §3, §8.3). Like the
sibling modules, this `mod.rs` is the module's public surface and holds no logic
(code-style §8).
