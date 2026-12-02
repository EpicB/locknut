# `src/lib.rs`

Everything lives here rather than in `main.rs` so integration tests in `tests/`
can build the router directly, without binding a port. `main.rs` is the thin
process wrapper over it.

Docs are read with `cargo doc --document-private-items` — this crate has no external
consumers, so the interesting reasoning lives on private items as often as public ones.
