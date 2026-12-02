# `src/services/general/mod.rs`

The `src/services/general/` home for the concrete impls of the `#[async_trait]` contracts in
[`crate::core::services::general`]. A data-touching impl holds a
[`RepositoryFactory`](crate::infrastructure::persistence::RepositoryFactory) and the auth primitives it composes
(`src/core/extensions/`, `src/web/extensions/`) and reaches persistence only through `Repository<E>` (CLAUDE rule 7); one —
[`rate_limit`] — touches no data at all and holds the cache handle instead, and two —
[`localization`] and [`reference_data`] — hold both, reading through the cache to the
repository (db-driven-i18n technical-spec §8). [`reference_data`] is the first that also
**writes** to a table something else caches, so it owns the invalidation seam
(reference-data-crud technical-spec §8): after the commit, awaited, fail-open. [`upload`] is
the first that holds neither a cache handle nor an auth primitive but a **`PathBuf`**, and
the first whose work leaves the database entirely: it writes a file, inside the transaction
that records it (file-upload technical-spec §11). A path is not a connection, so CLAUDE rule
7 is untouched — that rule is about bypassing the soft-delete and audit invariants, and a
directory bypasses neither. Every impl is registered in `AppState` as `Arc<dyn I*>` so a
handler test can substitute a `mockall` mock (D15). This `mod.rs` is the module's public
surface and holds no logic (code-style §8).

[`upload`] lives here rather than at `src/core/services/upload.rs`, where the file-upload
spec's §1 and task 11 first placed it, because it holds a
[`RepositoryFactory`](crate::infrastructure::persistence::RepositoryFactory) and a `PathBuf` — exactly the state
`crate::core::services` exists to keep out, as that module's own doc says. That spec's
closing amendment records the correction; the trait stayed in `crate::core::services`, and
since D100 sits at `src/core/services/general/upload.rs`.
