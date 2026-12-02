use std::error::Error;

use super::*;

/// A panic message that nothing else writes, so the leak assertions cannot pass or fail by luck.
const A_PANIC_MESSAGE: &str = "disk-fault-sentinel-7c2d";

/// The check constraint, restated here rather than imported, because that is the point:
/// if the migration's `^[0-9a-f]{32}\.[a-z0-9]{2,4}$` and the service's `format!` ever
/// disagree, the failure is an opaque 500 out of an `INSERT` in production, and these
/// tests are where it should surface instead.
fn matches_the_check_constraint(name: &str) -> bool {
    let Some((hex, extension)) = name.split_once('.') else {
        return false;
    };

    hex.len() == 32
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && (2..=4).contains(&extension.len())
        && extension
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase())
}

/// Everything a log line could carry from an `AppError`: its `Display`, its `Debug`, and every
/// error beneath it.
fn everything_rendered(error: &AppError) -> String {
    let mut rendered = format!("{error}\n{error:?}");
    let mut source = error.source();

    while let Some(current) = source {
        rendered.push_str(&format!("\n{current}\n{current:?}"));
        source = current.source();
    }

    rendered
}

#[test]
fn a_storage_name_is_thirty_two_hex_characters_and_an_allowlisted_extension() {
    for (kind, extension) in [
        (UploadKind::Png, "png"),
        (UploadKind::Jpeg, "jpg"),
        (UploadKind::Pdf, "pdf"),
    ] {
        let name = generate_storage_name(kind).expect("the OS CSPRNG answers");

        assert!(
            matches_the_check_constraint(&name),
            "{name:?} would be refused by ck_uploads_storage_name_format"
        );
        assert!(
            name.ends_with(&format!(".{extension}")),
            "{name:?} does not carry {kind:?}'s extension"
        );
        assert_eq!(
            name.len(),
            32 + 1 + extension.len(),
            "{name:?} is not the fixed width the varchar(64) column expects"
        );
    }
}

#[test]
fn two_storage_names_differ() {
    let first = generate_storage_name(UploadKind::Png).expect("the OS CSPRNG answers");
    let second = generate_storage_name(UploadKind::Png).expect("the OS CSPRNG answers");

    assert_ne!(first, second, "two draws produced the same storage name");
}

#[tokio::test]
async fn a_second_write_to_the_same_path_is_refused_rather_than_overwriting() {
    let dir = std::env::temp_dir().join(format!(
        "rust-backend-upload-service-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create the temp directory");
    let path = dir.join("create-new-probe.bin");
    let _ = std::fs::remove_file(&path);

    write_new_file(&path, b"first")
        .await
        .expect("the first write creates the file");
    let second = write_new_file(&path, b"second").await;

    assert!(
        matches!(second, Err(AppError::Storage(_))),
        "a second write to the same path must be refused: {second:?}"
    );
    assert_eq!(
        std::fs::read(&path).expect("read the file back"),
        b"first",
        "the refused write must not have touched the existing bytes"
    );

    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn a_write_into_a_missing_directory_is_a_storage_error_naming_no_filename() {
    let missing = std::env::temp_dir()
        .join(format!("rust-backend-absent-{}", std::process::id()))
        .join("nested")
        .join("deadbeefdeadbeefdeadbeefdeadbeef.png");

    let error = write_new_file(&missing, b"bytes")
        .await
        .expect_err("a write into a missing directory fails");

    assert!(matches!(error, AppError::Storage(_)), "{error:?}");
    assert_eq!(
        error.to_string(),
        "storage error",
        "the client-facing message must stay opaque"
    );
}

/// What `write_task_fault` makes of a task that panicked and of one that was cancelled: one fixed
/// text each, and nothing of the panic's message (D107).
#[tokio::test]
async fn a_failed_write_task_is_a_fixed_text_and_never_the_panics_message() {
    let unwinding: tokio::task::JoinHandle<()> = tokio::task::spawn_blocking(|| {
        std::panic::resume_unwind(Box::new(A_PANIC_MESSAGE.to_owned()))
    });
    let panicked = unwinding
        .await
        .expect_err("a blocking task that unwinds is joined with an error");
    let (displayed, debugged) = (panicked.to_string(), format!("{panicked:?}"));
    let never_finishes = tokio::spawn(std::future::pending::<()>());
    never_finishes.abort();
    let cancelled = never_finishes
        .await
        .expect_err("an aborted task is joined with an error");

    let from_the_panic = everything_rendered(&AppError::from(write_task_fault(&panicked)));
    let from_the_cancellation = everything_rendered(&AppError::from(write_task_fault(&cancelled)));

    assert!(
        displayed.contains(A_PANIC_MESSAGE) && debugged.contains(A_PANIC_MESSAGE),
        "nothing to keep out: the join error does not quote its message: {displayed} / {debugged}"
    );
    assert!(
        !from_the_panic.contains(A_PANIC_MESSAGE),
        "the panic's message reached the returned error: {from_the_panic}"
    );
    assert!(
        from_the_panic.contains("the upload write task panicked; its message is not recorded"),
        "a task that panicked is not said to have panicked: {from_the_panic}"
    );
    assert!(
        from_the_cancellation.contains("the upload write task was cancelled"),
        "a task that was cancelled is not said to have been: {from_the_cancellation}"
    );
}
