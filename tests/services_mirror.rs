//! `src/core/services/` mirrors `src/services/` file for file (D100;
//! spec 2026-11-21-core-services-mirror, criterion 2): each service's contract sits at its
//! implementation's path with `core/` in front, so both folders hold the same `.rs` files.
//! Nothing pins the three seams under `src/core/notifications/` and `src/core/utilities/`.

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
fn core_services_mirrors_services_file_for_file() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");

    let core_services = rs_files(&src.join("core/services"));
    let services = rs_files(&src.join("services"));

    let only_in_core_services: Vec<_> = core_services.difference(&services).collect();
    let only_in_services: Vec<_> = services.difference(&core_services).collect();
    assert!(
        only_in_core_services.is_empty() && only_in_services.is_empty(),
        "src/core/services/ does not mirror src/services/ (D100)\n\
         in src/core/services/ and not in src/services/: {only_in_core_services:#?}\n\
         in src/services/ and not in src/core/services/: {only_in_services:#?}"
    );
}
