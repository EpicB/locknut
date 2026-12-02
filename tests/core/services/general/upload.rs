use super::*;
use crate::core::enums::UserRole;

#[tokio::test]
async fn the_upload_service_is_mockable_and_returns_the_stored_record() {
    let filename = UploadFilename::parse("report.pdf").expect("a valid filename");
    let mut uploads = MockIUploadService::new();
    uploads
        .expect_store()
        .withf(|actor, filename, bytes| {
            actor.user_id == 7 && filename.as_str() == "report.pdf" && bytes.starts_with(b"%PDF")
        })
        .returning(|_actor, filename, bytes| {
            Ok(StoredUpload {
                id: 42,
                filename: filename.clone(),
                content_type: "application/pdf".to_owned(),
                byte_size: i64::try_from(bytes.len()).expect("a short fixture"),
                created_on: Utc::now(),
            })
        });

    let stored = uploads
        .store(
            &CurrentUser {
                user_id: 7,
                role: UserRole::User,
            },
            &filename,
            b"%PDF-1.7 fixture",
        )
        .await
        .expect("the mocked store returns the record");

    assert_eq!(stored.id, 42);
    assert_eq!(stored.filename.as_str(), "report.pdf");
    assert_eq!(stored.content_type, "application/pdf");
    assert_eq!(stored.byte_size, 16);
}

#[test]
fn the_stored_upload_debug_redacts_the_filename() {
    let stored = StoredUpload {
        id: 1,
        filename: UploadFilename::parse("2026-mri-results-jane-doe.pdf").expect("a valid filename"),
        content_type: "application/pdf".to_owned(),
        byte_size: 1024,
        created_on: Utc::now(),
    };

    let rendered = format!("{stored:?}");

    assert!(
        !rendered.contains("jane"),
        "the filename reached a Debug rendering: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "the filename field must render redacted: {rendered}"
    );
}
