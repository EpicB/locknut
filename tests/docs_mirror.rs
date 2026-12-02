//! `docs/` mirrors `src/` file for file (D98; spec 2026-11-20-docs-mirror, criterion 1): every
//! `src/a/b.rs` has exactly one `docs/a/b.md`, every `.md` has its `.rs`, and a file under `src/`
//! that is not `.rs`, such as `src/web/controllers/docs.html`, has no `.md`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Every `*.{extension}` file under `dir`, as a path relative to `dir` with the extension dropped.
fn stems(dir: &Path, extension: &str) -> BTreeSet<PathBuf> {
    let entries = fs::read_dir(dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display()));
    let mut found = BTreeSet::new();
    for entry in entries.map(Result::unwrap) {
        let (path, name) = (entry.path(), PathBuf::from(entry.file_name()));
        if path.is_dir() {
            found.extend(stems(&path, extension).iter().map(|stem| name.join(stem)));
        } else if name.extension().is_some_and(|actual| actual == extension) {
            found.insert(name.with_extension(""));
        }
    }
    found
}

#[test]
fn docs_mirrors_src_file_for_file() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));

    let rs = stems(&root.join("src"), "rs");
    let md = stems(&root.join("docs"), "md");

    let mirror = |stem: &PathBuf| format!("docs/{}.md", stem.display());
    let missing: Vec<_> = rs.difference(&md).map(mirror).collect();
    let orphaned: Vec<_> = md.difference(&rs).map(mirror).collect();
    assert!(
        missing.is_empty() && orphaned.is_empty(),
        "docs/ does not mirror src/ (D98)\n\
         missing, the .rs exists and the .md does not: {missing:#?}\n\
         orphaned, the .md exists and the .rs does not: {orphaned:#?}"
    );
}
