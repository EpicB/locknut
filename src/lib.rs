//! Application library.

// Justification (CLAUDE rule 3): the lint warns that a link from a public item to a private
// one will render as plain text. That is only true of docs built without
// `--document-private-items`, which nothing here does — see `docs/lib.md`. Scoping
// this per-item would mean 69 identical attributes saying the same thing.
#![allow(rustdoc::private_intra_doc_links)]

pub mod core;
pub mod infrastructure;
pub mod migrations;
pub mod services;
pub mod utilities;
pub mod web;
