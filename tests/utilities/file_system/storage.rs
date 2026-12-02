use super::*;

/// A unique path under the system temp root, keyed by process id and a per-test suffix
/// so parallel test binaries and sibling tests never collide on the same directory.
fn temp_target(suffix: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "rust-backend-upload-{}-{suffix}",
        std::process::id()
    ))
}

fn settings_for(path: &Path) -> UploadSettings {
    UploadSettings {
        enabled: true,
        directory: path.to_str().expect("temp path is valid utf-8").to_owned(),
        max_bytes: 5_242_880,
    }
}

#[test]
fn creates_an_absent_directory() {
    let dir = temp_target("absent");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!dir.exists(), "the directory must start absent: {dir:?}");

    let result = ensure_upload_dir(&settings_for(&dir));

    assert!(
        result.is_ok(),
        "an absent directory must be created: {result:?}"
    );
    assert!(dir.exists(), "the directory was not created at {dir:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn succeeds_on_an_existing_writable_directory() {
    let dir = temp_target("existing");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("pre-create the directory");

    let result = ensure_upload_dir(&settings_for(&dir));

    assert!(
        result.is_ok(),
        "an existing writable directory must be accepted idempotently: {result:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn errors_on_a_non_creatable_path_and_names_the_directory() {
    let blocker = temp_target("not-a-dir");
    let _ = std::fs::remove_dir_all(&blocker);
    let _ = std::fs::remove_file(&blocker);
    std::fs::write(&blocker, b"a file, not a directory").expect("create the blocking file");
    let inside = blocker.join("sub");
    let settings = settings_for(&inside);

    let error = ensure_upload_dir(&settings)
        .expect_err("create_dir_all under a file must fail with NotADirectory");

    assert!(
        error.to_string().contains(&settings.directory),
        "the error must name the configured directory an operator has to fix: {error}"
    );

    let _ = std::fs::remove_file(&blocker);
}
