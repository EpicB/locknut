//! `tests/` mirrors the unit tests of `src/` (D99; spec 2026-11-20-tests-mirror, criterion 2).
//! (a) A line of `src/` that contains `#[cfg(test)]` is exactly that, then `#[path = "<p>"]`, then
//! `mod NAME;`, where `<p>` climbs one `../` per folder between `src/` and the file, plus one, to
//! `tests/` and the file's path under `src/`. (b) The `.rs` files under `tests/<d>/`, for each
//! folder `<d>` of `src/`, plus `tests/main.rs`, are exactly the declared ones: an undeclared one
//! never compiles. Integration tests such as this one, and `tests/common/`, are not in the mirror.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// Every `.rs` file under `dir`, as a `/`-separated path relative to `dir`.
fn rs_files(dir: &Path) -> BTreeSet<String> {
    let entries = fs::read_dir(dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display()));
    let mut found = BTreeSet::new();
    for entry in entries.map(Result::unwrap) {
        let (path, name) = (entry.path(), entry.file_name().into_string().unwrap());
        if path.is_dir() {
            found.extend(rs_files(&path).iter().map(|rel| format!("{name}/{rel}")));
        } else if name.ends_with(".rs") {
            found.insert(name);
        }
    }
    found
}

#[test]
fn every_cfg_test_in_src_declares_its_mirror_and_every_mirror_file_is_declared() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let src = root.join("src");

    let (mut stray, mut declared) = (Vec::new(), BTreeSet::new());
    for rel in rs_files(&src) {
        let text = fs::read_to_string(src.join(&rel)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let up = "../".repeat(rel.matches('/').count() + 1);
        let path = format!("#[path = \"{up}tests/{rel}\"]");
        for (at, line) in lines.iter().enumerate() {
            if let ["#[cfg(test)]", path_line, mod_line, ..] = lines[at..]
                && path_line == path
                && let Some(rest) = mod_line.strip_prefix("mod ")
                && let Some(name) = rest.strip_suffix(';')
                && name.chars().all(|c| c == '_' || c.is_alphanumeric())
            {
                declared.insert(rel.clone());
            } else if line.contains("#[cfg(test)]") {
                stray.push(format!("src/{rel}:{}", at + 1));
            }
        }
    }
    // R4: the files under `tests/<d>/` for each folder `<d>` of `src/`, so an absent one such as
    // `tests/migrations/` adds nothing, and of the files directly under `tests/`, `main.rs` alone.
    let mirror: BTreeSet<String> = rs_files(&root.join("tests"))
        .into_iter()
        .filter(|rel| match rel.split_once('/') {
            Some((folder, _)) => src.join(folder).is_dir(),
            None => rel == "main.rs",
        })
        .collect();

    let in_tests = |rel: &String| format!("tests/{rel}");
    let missing: Vec<_> = declared.difference(&mirror).map(in_tests).collect();
    let orphaned: Vec<_> = mirror.difference(&declared).map(in_tests).collect();
    assert!(
        stray.is_empty() && missing.is_empty() && orphaned.is_empty(),
        "tests/ does not mirror the unit tests of src/ (D99)\n\
         stray, a #[cfg(test)] line that is not its file's three-line declaration: {stray:#?}\n\
         missing, declared and not in the mirror: {missing:#?}\n\
         orphaned, in the mirror and declared by nothing, so never compiled: {orphaned:#?}"
    );
}
