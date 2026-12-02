# `src/infrastructure/persistence/mod.rs`

The generic repository, unit of work, and query builder of the reference
architecture (D14, D16, D17), rebuilt on SeaORM. Nothing above this module names a
`DatabaseConnection`: the pool is opened here, wrapped here, and handed out here,
which is what makes the soft-delete and audit invariants unbypassable rather than
merely conventional.

This file is the module's public surface and holds no logic (code-style §8). It
grows a line per submodule as the rest of the slice lands.

[`outbox`](repositories::outbox) is the first **per-entity** submodule: it adds an inherent method to
[`Repository`] for one concrete entity and therefore exports nothing of its own — an
inherent method needs no re-export, and the absent `pub use` below is not an omission.
That shape is D32's call, made in D66; the next concrete-entity method belongs in a file
beside it rather than in `repository.rs`, and `outbox.rs`'s own doc says why.
