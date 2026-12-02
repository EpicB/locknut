use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;

use axum::body::{Body, Bytes};
use axum::extract::FromRequest;
use axum::http::{Request, header};
use axum::response::IntoResponse;
use chrono::{TimeZone, Utc};
use futures_util::stream;
use http_body_util::Limited;

use super::*;
use crate::core::enums::UserRole;
use crate::core::services::general::upload::{MockIUploadService, StoredUpload};

/// The multipart boundary every request below is built with. Any token would do; naming it
/// once keeps the header and the body from drifting apart.
const BOUNDARY: &str = "----boundarybeef";

fn a_user() -> CurrentUser {
    CurrentUser {
        user_id: 7,
        role: UserRole::User,
    }
}

fn service(mock: MockIUploadService) -> State<Arc<dyn IUploadService>> {
    State(Arc::new(mock))
}

/// The upload switch as the router would resolve it out of `settings.upload.enabled`.
fn switch(enabled: bool) -> State<UploadsEnabled> {
    State(UploadsEnabled(enabled))
}

fn a_stored_record() -> StoredUpload {
    StoredUpload {
        id: 42,
        filename: UploadFilename::parse("report.pdf").expect("the fixture label parses"),
        content_type: "application/pdf".to_owned(),
        byte_size: 4,
        created_on: Utc
            .with_ymd_and_hms(2026, 7, 28, 9, 30, 0)
            .single()
            .expect("the fixture instant is unambiguous"),
    }
}

/// One `multipart/form-data` part, assembled by hand rather than with a builder crate — the
/// format is four lines and a test that writes them out is a test that can also write them
/// *wrong* on purpose, which half of these need.
fn part(name: &str, filename: Option<&str>, body: &[u8]) -> Vec<u8> {
    let disposition = match filename {
        Some(filename) => {
            format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"")
        }
        None => format!("Content-Disposition: form-data; name=\"{name}\""),
    };

    let mut bytes = format!("--{BOUNDARY}\r\n{disposition}\r\n\r\n").into_bytes();
    bytes.extend_from_slice(body);
    bytes.extend_from_slice(b"\r\n");
    bytes
}

/// The extractor as the router would produce it, over a body built from `parts`.
async fn extracted(parts: Vec<Vec<u8>>) -> Result<Multipart, MultipartRejection> {
    let mut body = parts.concat();
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());

    let request = Request::builder()
        .method("POST")
        .uri("/api/uploads")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(body))
        .expect("the fixture request is well formed");

    Multipart::from_request(request, &()).await
}

/// The one well-formed request every happy-path test starts from: a single `file` part, a
/// plausible label, and four bytes of PDF magic.
async fn a_pdf_upload() -> Result<Multipart, MultipartRejection> {
    extracted(vec![part("file", Some("report.pdf"), b"%PDF")]).await
}

/// Drives `body` through the real extractor and hands back the [`MultipartError`] the parse
/// produced — the input `multipart_failure` sees on the mounted route, obtained the same way.
async fn parse_failure(body: Body) -> MultipartError {
    let request = Request::builder()
        .method("POST")
        .uri("/api/uploads")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(body)
        .expect("the fixture request is well formed");

    let mut multipart = Multipart::from_request(request, &())
        .await
        .expect("the fixture request is multipart");

    multipart
        .next_field()
        .await
        .expect_err("the fixture body fails to parse")
}

/// A multipart request around a body that sets `polled` the first time anything polls it. The
/// body ends there, so it is an empty one to whoever does read it.
async fn a_request_that_flags_its_first_poll(
    polled: &Arc<AtomicBool>,
) -> Result<Multipart, MultipartRejection> {
    let flag = Arc::clone(polled);
    let body = Body::from_stream(stream::poll_fn(move |_| {
        flag.store(true, Ordering::SeqCst);
        Poll::Ready(None::<Result<Bytes, std::io::Error>>)
    }));

    let request = Request::builder()
        .method("POST")
        .uri("/api/uploads")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(body)
        .expect("the fixture request is well formed");

    Multipart::from_request(request, &()).await
}

#[tokio::test]
async fn a_doubly_wrapped_length_refusal_is_a_413_and_not_the_generic_422() {
    let mut oversized = part("file", Some("big.png"), b"\x89PNG");
    oversized.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());

    let refusal = parse_failure(Body::new(Limited::new(Body::from(oversized), 1))).await;

    assert!(
        matches!(multipart_failure(refusal), AppError::PayloadTooLarge),
        "a length refusal two wraps down must still be a 413"
    );
}

#[tokio::test]
async fn an_ordinary_parse_failure_is_still_a_422_naming_file() {
    let mut body = format!("--{BOUNDARY}\r\nnot-a-header-at-all\r\n\r\n").into_bytes();
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());

    let malformed = parse_failure(Body::from(body)).await;
    let error = multipart_failure(malformed);

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec![FILE_FIELD]),
        "expected a 422 naming `file`, got {error:?}"
    );
}

#[tokio::test]
async fn a_single_file_part_answers_201_with_the_stored_record() {
    let mut mock = MockIUploadService::new();
    mock.expect_store()
        .times(1)
        .returning(|_actor, _filename, _bytes| Ok(a_stored_record()));

    let (status, Json(body)) = upload(a_user(), service(mock), switch(true), a_pdf_upload().await)
        .await
        .expect("the upload succeeds");

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body, UploadResponse::from(a_stored_record()));
}

#[tokio::test]
async fn the_service_receives_the_acting_account_the_label_and_the_bytes() {
    let mut mock = MockIUploadService::new();
    mock.expect_store()
        .withf(|actor, filename, bytes| {
            actor.user_id == 7 && filename.as_str() == "report.pdf" && bytes == b"%PDF"
        })
        .times(1)
        .returning(|_actor, _filename, _bytes| Ok(a_stored_record()));

    let served = upload(a_user(), service(mock), switch(true), a_pdf_upload().await).await;

    assert!(served.is_ok(), "the upload succeeds: {served:?}");
}

#[tokio::test]
async fn a_body_that_is_not_multipart_is_a_422_naming_file() {
    let request = Request::builder()
        .method("POST")
        .uri("/api/uploads")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"file":"nope"}"#))
        .expect("the fixture request is well formed");
    let rejected = Multipart::from_request(request, &()).await;

    let mut mock = MockIUploadService::new();
    mock.expect_store().times(0);

    let error = upload(a_user(), service(mock), switch(true), rejected)
        .await
        .expect_err("a non-multipart body is rejected");

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec![FILE_FIELD]),
        "expected a 422 naming `file`, got {error:?}"
    );
}

#[tokio::test]
async fn a_part_named_something_else_is_a_422_naming_file() {
    let mut mock = MockIUploadService::new();
    mock.expect_store().times(0);

    let error = upload(
        a_user(),
        service(mock),
        switch(true),
        extracted(vec![part("document", Some("report.pdf"), b"%PDF")]).await,
    )
    .await
    .expect_err("a wrongly-named part is rejected");

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec![FILE_FIELD]),
        "expected a 422 naming `file`, got {error:?}"
    );
}

#[tokio::test]
async fn a_multipart_body_with_no_parts_is_a_422_naming_file() {
    let mut mock = MockIUploadService::new();
    mock.expect_store().times(0);

    let error = upload(
        a_user(),
        service(mock),
        switch(true),
        extracted(Vec::new()).await,
    )
    .await
    .expect_err("an empty multipart body is rejected");

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec![FILE_FIELD]),
        "expected a 422 naming `file`, got {error:?}"
    );
}

#[tokio::test]
async fn a_second_part_is_a_422_and_the_service_is_never_called() {
    let mut mock = MockIUploadService::new();
    mock.expect_store().times(0);

    let error = upload(
        a_user(),
        service(mock),
        switch(true),
        extracted(vec![
            part("file", Some("report.pdf"), b"%PDF"),
            part("file", Some("second.pdf"), b"%PDF"),
        ])
        .await,
    )
    .await
    .expect_err("a second part is rejected");

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec![FILE_FIELD]),
        "expected a 422 naming `file`, got {error:?}"
    );
}

#[tokio::test]
async fn a_part_with_no_filename_is_a_422_naming_filename() {
    let mut mock = MockIUploadService::new();
    mock.expect_store().times(0);

    let error = upload(
        a_user(),
        service(mock),
        switch(true),
        extracted(vec![part("file", None, b"%PDF")]).await,
    )
    .await
    .expect_err("a part with no filename is rejected");

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec![UploadFilename::FIELD]),
        "expected a 422 naming `filename`, got {error:?}"
    );
}

#[tokio::test]
async fn a_rejected_filename_never_reaches_the_service_and_is_never_echoed() {
    for label in [
        "../../etc/ZZZ_sentinel",
        "photo\u{202E}ZZZ_sentinel.exe",
        " ",
        ".",
    ] {
        let mut mock = MockIUploadService::new();
        mock.expect_store().times(0);

        let error = upload(
            a_user(),
            service(mock),
            switch(true),
            extracted(vec![part("file", Some(label), b"%PDF")]).await,
        )
        .await
        .expect_err("a malformed label is rejected");

        assert!(
            matches!(&error, AppError::Validation { fields } if fields == &vec![UploadFilename::FIELD]),
            "{label:?} should be a 422 naming `filename`, got {error:?}"
        );

        let response = error.into_response();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("the error body is finite");
        let body = String::from_utf8(bytes.to_vec()).expect("the error body is utf-8");

        assert!(
            body.contains("VALIDATION"),
            "the stable wire code went missing from the body: {body}"
        );

        if label.contains("ZZZ_sentinel") {
            assert!(
                !body.contains("ZZZ_sentinel"),
                "the rejected label reached the response body: {body}"
            );
        }
    }
}

#[tokio::test]
async fn the_services_own_failures_surface_unaltered() {
    let faults: [fn() -> AppError; 2] = [
        || AppError::UnsupportedMediaType,
        || AppError::Storage(std::io::Error::other("a filesystem fault")),
    ];

    for fault in faults {
        let mut mock = MockIUploadService::new();
        mock.expect_store()
            .returning(move |_actor, _filename, _bytes| Err(fault()));

        let error = upload(a_user(), service(mock), switch(true), a_pdf_upload().await)
            .await
            .expect_err("the service's failure is an error");

        assert_eq!(
            std::mem::discriminant(&error),
            std::mem::discriminant(&fault()),
            "expected {:?}, got {error:?}",
            fault()
        );
    }
}

#[tokio::test]
async fn nothing_in_a_multipart_rejection_reaches_the_response_body() {
    let mut body = format!("--{BOUNDARY}\r\nZZZ_sentinel_header\r\n\r\n").into_bytes();
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());

    let request = Request::builder()
        .method("POST")
        .uri("/api/uploads")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(body))
        .expect("the fixture request is well formed");

    let mut mock = MockIUploadService::new();
    mock.expect_store().times(0);

    let error = upload(
        a_user(),
        service(mock),
        switch(true),
        Multipart::from_request(request, &()).await,
    )
    .await
    .expect_err("a malformed part is rejected");

    let response = error.into_response();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the error body is finite");
    let rendered = String::from_utf8(bytes.to_vec()).expect("the error body is utf-8");

    assert!(
        !rendered.contains("ZZZ_sentinel_header"),
        "the parser's complaint reached the response body: {rendered}"
    );
    assert!(
        rendered.contains("VALIDATION"),
        "the stable wire code went missing from the body: {rendered}"
    );
}

#[tokio::test]
async fn a_switched_off_upload_is_not_found_before_its_body_is_polled() {
    let polled = Arc::new(AtomicBool::new(false));
    let request = a_request_that_flags_its_first_poll(&polled).await;

    let error = upload(
        a_user(),
        service(MockIUploadService::new()),
        switch(false),
        request,
    )
    .await
    .expect_err("a switched-off upload is refused");

    assert!(
        matches!(error, AppError::NotFound),
        "expected the not-found an unknown path gets, got {error:?}"
    );
    assert!(
        !polled.load(Ordering::SeqCst),
        "the body was polled with uploads switched off"
    );

    // The control: the same request with the switch on.
    let request = a_request_that_flags_its_first_poll(&polled).await;

    let answer = upload(
        a_user(),
        service(MockIUploadService::new()),
        switch(true),
        request,
    )
    .await;

    assert!(
        polled.load(Ordering::SeqCst),
        "arrangement: with the switch on this body must be polled, or the assertion above \
         proves nothing; the handler answered {answer:?}"
    );
}
