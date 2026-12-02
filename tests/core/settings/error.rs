use std::collections::BTreeSet;

use sea_orm::DbErr;

use super::*;

#[test]
fn not_found_maps_to_404_and_a_stable_code() {
    let err = AppError::NotFound;

    assert_eq!(err.status(), StatusCode::NOT_FOUND);
    assert_eq!(err.code(), ErrorCode::NotFound);
}

#[test]
fn error_code_serializes_as_screaming_snake_case() {
    let json = serde_json::to_string(&ErrorCode::NotFound).expect("serializable");

    assert_eq!(json, "\"NOT_FOUND\"");
}

#[test]
fn invalid_sort_key_maps_to_400_and_a_stable_code() {
    let err = AppError::InvalidSortKey {
        key: "whatever".to_owned(),
    };

    assert_eq!(err.status(), StatusCode::BAD_REQUEST);
    assert_eq!(err.code(), ErrorCode::InvalidSortKey);
}

#[test]
fn database_error_maps_to_500_and_the_internal_code() {
    let err = AppError::Database(DbErr::Custom("anything".to_owned()));

    assert_eq!(err.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(err.code(), ErrorCode::Internal);
}

#[test]
fn invalid_sort_key_code_serializes_as_screaming_snake_case() {
    let json = serde_json::to_string(&ErrorCode::InvalidSortKey).expect("serializable");

    assert_eq!(json, "\"INVALID_SORT_KEY\"");
}

#[tokio::test]
async fn a_database_error_body_carries_no_sql_or_source_text() {
    let sentinel = "no_such_table_ZZZ_sentinel";
    let err = AppError::Database(DbErr::Custom(format!("relation {sentinel} does not exist")));

    let response = err.into_response();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the error body is finite");
    let body = String::from_utf8(bytes.to_vec()).expect("the error body is utf-8");

    assert!(
        !body.contains(sentinel),
        "the database error's source text reached the body: {body}"
    );
    assert!(
        body.contains("database error") && body.contains("INTERNAL"),
        "the stable code/message pair went missing from the body: {body}"
    );
}

#[tokio::test]
async fn an_invalid_sort_key_body_does_not_echo_the_rejected_key() {
    let sentinel = "secret_sort_key_ZZZ";
    let err = AppError::InvalidSortKey {
        key: sentinel.to_owned(),
    };

    let response = err.into_response();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the error body is finite");
    let body = String::from_utf8(bytes.to_vec()).expect("the error body is utf-8");

    assert!(
        !body.contains(sentinel),
        "the rejected sort key was echoed into the body: {body}"
    );
    assert!(
        body.contains("INVALID_SORT_KEY"),
        "the stable code went missing from the body: {body}"
    );
}

#[test]
fn email_exists_maps_to_409_and_a_stable_code() {
    let err = AppError::EmailExists;

    assert_eq!(err.status(), StatusCode::CONFLICT);
    assert_eq!(err.code(), ErrorCode::EmailExists);
}

#[test]
fn conflict_maps_to_409_and_a_stable_code() {
    let err = AppError::Conflict;

    assert_eq!(err.status(), StatusCode::CONFLICT);
    assert_eq!(err.code(), ErrorCode::Conflict);
}

#[test]
fn conflict_and_email_exists_share_a_status_and_keep_separate_codes() {
    assert_eq!(AppError::Conflict.status(), AppError::EmailExists.status());
    assert_ne!(AppError::Conflict.code(), AppError::EmailExists.code());
}

#[test]
fn conflict_code_serializes_as_screaming_snake_case() {
    let json = serde_json::to_string(&ErrorCode::Conflict).expect("serializable");

    assert_eq!(json, "\"CONFLICT\"");
}

#[test]
fn conflict_has_nothing_to_log_and_names_no_constraint() {
    let err = AppError::Conflict;

    assert!(err.log_detail().is_none());
    assert_eq!(err.to_string(), "conflict");

    for leak in ["ux_", "constraint", "index", "lookups", "unique", "column"] {
        assert!(
            !err.to_string().contains(leak),
            "the conflict message leaked schema shape ({leak}): {err}"
        );
    }
}

#[tokio::test]
async fn a_conflict_body_is_the_stable_code_and_message_and_nothing_else() {
    let response = AppError::Conflict.into_response();

    assert_eq!(response.status(), StatusCode::CONFLICT);

    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the error body is finite");
    let body = String::from_utf8(bytes.to_vec()).expect("the error body is utf-8");

    assert_eq!(
        body,
        r#"{"error":{"code":"CONFLICT","message":"conflict"}}"#
    );
}

#[test]
fn invalid_credentials_maps_to_401_and_a_stable_code() {
    let err = AppError::InvalidCredentials;

    assert_eq!(err.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(err.code(), ErrorCode::InvalidCredentials);
}

#[test]
fn unauthenticated_maps_to_401_and_a_stable_code() {
    let err = AppError::Unauthenticated;

    assert_eq!(err.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(err.code(), ErrorCode::Unauthenticated);
}

#[test]
fn invalid_refresh_token_maps_to_401_and_a_stable_code() {
    let err = AppError::InvalidRefreshToken;

    assert_eq!(err.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(err.code(), ErrorCode::InvalidRefreshToken);
}

#[test]
fn invalid_otp_maps_to_401_and_a_stable_code() {
    let err = AppError::InvalidOtp;

    assert_eq!(err.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(err.code(), ErrorCode::InvalidOtp);
}

#[test]
fn forbidden_maps_to_403_and_a_stable_code() {
    let err = AppError::Forbidden;

    assert_eq!(err.status(), StatusCode::FORBIDDEN);
    assert_eq!(err.code(), ErrorCode::Forbidden);
}

#[test]
fn validation_maps_to_422_and_a_stable_code() {
    let err = AppError::Validation {
        fields: vec!["email"],
    };

    assert_eq!(err.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(err.code(), ErrorCode::Validation);
}

#[test]
fn rate_limited_maps_to_429_and_a_stable_code() {
    let err = AppError::RateLimited;

    assert_eq!(err.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(err.code(), ErrorCode::RateLimited);
}

#[test]
fn payload_too_large_maps_to_413_and_a_stable_code() {
    let err = AppError::PayloadTooLarge;

    assert_eq!(err.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(err.code(), ErrorCode::PayloadTooLarge);
}

#[test]
fn unsupported_media_type_maps_to_415_and_a_stable_code() {
    let err = AppError::UnsupportedMediaType;

    assert_eq!(err.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(err.code(), ErrorCode::UnsupportedMediaType);
    assert_ne!(
        err.status(),
        AppError::Validation {
            fields: vec!["file"]
        }
        .status()
    );
}

#[test]
fn storage_error_maps_to_500_and_the_internal_code() {
    let err = AppError::Storage(std::io::Error::other("anything"));

    assert_eq!(err.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(err.code(), ErrorCode::Internal);
}

#[test]
fn storage_and_database_are_wire_indistinguishable_and_stay_two_variants() {
    let storage = AppError::Storage(std::io::Error::other("anything"));
    let database = AppError::Database(DbErr::Custom("anything".to_owned()));

    assert_eq!(storage.status(), database.status());
    assert_eq!(storage.code(), database.code());
    assert_ne!(storage.to_string(), database.to_string());
}

#[tokio::test]
async fn a_storage_error_body_carries_no_filesystem_detail() {
    let sentinel = "/srv/uploads_ZZZ_sentinel";
    let err = AppError::Storage(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        format!("failed to create {sentinel}: permission denied"),
    ));

    let response = err.into_response();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the error body is finite");
    let body = String::from_utf8(bytes.to_vec()).expect("the error body is utf-8");

    assert!(
        !body.contains(sentinel),
        "the storage error's source text reached the body: {body}"
    );
    assert!(
        !body.contains("permission denied"),
        "the storage error's cause reached the body: {body}"
    );
    assert!(
        body.contains("storage error") && body.contains("INTERNAL"),
        "the stable code/message pair went missing from the body: {body}"
    );
}

#[test]
fn a_storage_error_keeps_its_cause_for_the_log_and_only_for_the_log() {
    let sentinel = "/srv/uploads_ZZZ_sentinel";
    let err = AppError::Storage(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        format!("failed to create {sentinel}: permission denied"),
    ));

    let chain = err
        .source_chain()
        .expect("a storage error wraps an io error");
    assert!(
        chain.contains(sentinel),
        "the io error's message did not reach the log field: {chain}"
    );
    assert!(err.log_detail().is_none());
    assert_eq!(err.to_string(), "storage error");
}

#[test]
fn the_new_upload_variants_have_nothing_to_log() {
    assert!(AppError::PayloadTooLarge.log_detail().is_none());
    assert!(AppError::UnsupportedMediaType.log_detail().is_none());
}

#[tokio::test]
async fn the_new_upload_bodies_are_the_stable_code_and_message_and_nothing_else() {
    let cases = [
        (
            AppError::PayloadTooLarge,
            StatusCode::PAYLOAD_TOO_LARGE,
            r#"{"error":{"code":"PAYLOAD_TOO_LARGE","message":"payload too large"}}"#,
        ),
        (
            AppError::UnsupportedMediaType,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            r#"{"error":{"code":"UNSUPPORTED_MEDIA_TYPE","message":"unsupported media type"}}"#,
        ),
    ];

    for (err, expected_status, expected_body) in cases {
        let response = err.into_response();

        assert_eq!(response.status(), expected_status);

        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("the error body is finite");
        let body = String::from_utf8(bytes.to_vec()).expect("the error body is utf-8");

        assert_eq!(body, expected_body);
    }
}

#[test]
fn notify_maps_to_500_and_the_internal_code() {
    let err = AppError::Notify { channel: "email" };

    assert_eq!(err.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(err.code(), ErrorCode::Internal);
}

#[test]
fn notify_logs_its_channel_and_has_nowhere_to_put_anything_else() {
    let email = AppError::Notify { channel: "email" };
    let sms = AppError::Notify { channel: "sms" };

    assert_eq!(
        email
            .log_detail()
            .expect("a notification failure logs its channel"),
        "email"
    );
    assert_eq!(
        sms.log_detail()
            .expect("a notification failure logs its channel"),
        "sms"
    );
    assert_ne!(email.to_string(), sms.to_string());

    assert!(email.source_chain().is_none());
}

#[tokio::test]
async fn a_notify_body_is_the_stable_code_and_the_channel_and_nothing_else() {
    let response = AppError::Notify { channel: "email" }.into_response();

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the error body is finite");
    let body = String::from_utf8(bytes.to_vec()).expect("the error body is utf-8");

    assert_eq!(
        body,
        r#"{"error":{"code":"INTERNAL","message":"email notification failed"}}"#
    );
}

#[test]
fn notify_is_wire_indistinguishable_from_the_other_internal_failures() {
    let notify = AppError::Notify { channel: "email" };
    let database = AppError::Database(DbErr::Custom("anything".to_owned()));
    let storage = AppError::Storage(std::io::Error::other("anything"));

    assert_eq!(notify.status(), database.status());
    assert_eq!(notify.code(), database.code());
    assert_ne!(notify.to_string(), database.to_string());
    assert_ne!(notify.to_string(), storage.to_string());
}

#[tokio::test]
async fn an_internal_fault_is_a_500_that_says_only_that_one_happened() {
    let sentinel = "the_cause_ZZZ_sentinel";
    let err = AppError::Internal { cause: sentinel };

    assert_eq!(err.code(), ErrorCode::Internal);

    let response = err.into_response();

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the error body is finite");
    let body = String::from_utf8(bytes.to_vec()).expect("the error body is utf-8");

    assert_eq!(
        body,
        r#"{"error":{"code":"INTERNAL","message":"internal error"}}"#
    );
    assert!(
        !body.contains(sentinel),
        "the internal fault's cause reached the body: {body}"
    );
}

#[test]
fn new_error_codes_serialize_as_screaming_snake_case() {
    let cases = [
        (ErrorCode::EmailExists, "\"EMAIL_EXISTS\""),
        (ErrorCode::InvalidCredentials, "\"INVALID_CREDENTIALS\""),
        (ErrorCode::Unauthenticated, "\"UNAUTHENTICATED\""),
        (ErrorCode::InvalidRefreshToken, "\"INVALID_REFRESH_TOKEN\""),
        (ErrorCode::InvalidOtp, "\"INVALID_OTP\""),
        (ErrorCode::Forbidden, "\"FORBIDDEN\""),
        (ErrorCode::Validation, "\"VALIDATION\""),
        (ErrorCode::RateLimited, "\"RATE_LIMITED\""),
        (ErrorCode::PayloadTooLarge, "\"PAYLOAD_TOO_LARGE\""),
        (
            ErrorCode::UnsupportedMediaType,
            "\"UNSUPPORTED_MEDIA_TYPE\"",
        ),
    ];

    for (code, expected) in cases {
        let json = serde_json::to_string(&code).expect("serializable");
        assert_eq!(json, expected);
    }
}

#[test]
fn credential_variant_displays_do_not_distinguish_their_causes() {
    let creds = AppError::InvalidCredentials.to_string();
    assert_eq!(creds, "invalid credentials");
    assert!(!creds.contains("email") && !creds.contains("password"));

    let unauth = AppError::Unauthenticated.to_string();
    assert_eq!(unauth, "unauthenticated");
    assert!(!unauth.contains("expired") && !unauth.contains("malformed"));

    let refresh = AppError::InvalidRefreshToken.to_string();
    assert_eq!(refresh, "invalid refresh token");
    assert!(
        !refresh.contains("expired")
            && !refresh.contains("consumed")
            && !refresh.contains("unknown")
    );

    let forbidden = AppError::Forbidden.to_string();
    assert_eq!(forbidden, "forbidden");
    assert!(!forbidden.contains("role") && !forbidden.contains("owner"));
}

#[test]
fn invalid_otp_display_does_not_distinguish_its_six_causes() {
    let otp = AppError::InvalidOtp.to_string();
    assert_eq!(otp, "invalid one-time code");

    for cause in [
        "account",
        "unknown",
        "expired",
        "consumed",
        "attempt",
        "exhausted",
        "email",
    ] {
        assert!(
            !otp.contains(cause),
            "the one-time-code message named a cause ({cause}): {otp}"
        );
    }
}

#[test]
fn validation_display_does_not_carry_the_failing_field_names() {
    let sentinel = "secret_field_ZZZ";
    let err = AppError::Validation {
        fields: vec![sentinel],
    };

    assert_eq!(err.to_string(), "validation failed");
    assert!(!err.to_string().contains(sentinel));
}

#[test]
fn validation_log_detail_carries_the_field_names_for_the_operator() {
    let err = AppError::Validation {
        fields: vec!["email", "fullName"],
    };

    let detail = err.log_detail().expect("validation logs its fields");
    assert!(detail.contains("email") && detail.contains("fullName"));
}

#[test]
fn credential_variants_log_no_client_input() {
    assert!(AppError::InvalidCredentials.log_detail().is_none());
    assert!(AppError::Unauthenticated.log_detail().is_none());
    assert!(AppError::InvalidRefreshToken.log_detail().is_none());
    assert!(AppError::InvalidOtp.log_detail().is_none());
}

#[tokio::test]
async fn a_validation_body_does_not_echo_the_failing_field_names() {
    let sentinel = "secret_field_ZZZ";
    let err = AppError::Validation {
        fields: vec![sentinel],
    };

    let response = err.into_response();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the error body is finite");
    let body = String::from_utf8(bytes.to_vec()).expect("the error body is utf-8");

    assert!(
        !body.contains(sentinel),
        "a validation error echoed a field name into the body: {body}"
    );
    assert!(
        body.contains("VALIDATION"),
        "the stable code went missing from the body: {body}"
    );
}

/// Every code this module can put on the wire, in declaration order.
const EVERY_CODE: [ErrorCode; 14] = [
    ErrorCode::NotFound,
    ErrorCode::InvalidSortKey,
    ErrorCode::EmailExists,
    ErrorCode::Conflict,
    ErrorCode::InvalidCredentials,
    ErrorCode::Unauthenticated,
    ErrorCode::InvalidRefreshToken,
    ErrorCode::InvalidOtp,
    ErrorCode::Forbidden,
    ErrorCode::Validation,
    ErrorCode::RateLimited,
    ErrorCode::PayloadTooLarge,
    ErrorCode::UnsupportedMediaType,
    ErrorCode::Internal,
];

/// Where `code` sits in [`EVERY_CODE`].
fn declaration_index(code: ErrorCode) -> usize {
    match code {
        ErrorCode::NotFound => 0,
        ErrorCode::InvalidSortKey => 1,
        ErrorCode::EmailExists => 2,
        ErrorCode::Conflict => 3,
        ErrorCode::InvalidCredentials => 4,
        ErrorCode::Unauthenticated => 5,
        ErrorCode::InvalidRefreshToken => 6,
        ErrorCode::InvalidOtp => 7,
        ErrorCode::Forbidden => 8,
        ErrorCode::Validation => 9,
        ErrorCode::RateLimited => 10,
        ErrorCode::PayloadTooLarge => 11,
        ErrorCode::UnsupportedMediaType => 12,
        ErrorCode::Internal => 13,
    }
}

#[test]
fn the_code_list_holds_every_variant_exactly_once() {
    for (index, code) in EVERY_CODE.iter().enumerate() {
        assert_eq!(
            declaration_index(*code),
            index,
            "EVERY_CODE has drifted from the enum at index {index}"
        );
    }

    assert_eq!(
        EVERY_CODE.len(),
        14,
        "fourteen codes — the vocabulary the API document publishes \
         (openapi-document spec criterion 4)"
    );
}

/// The generated schema's enumeration is exactly what `serde` writes, for every variant.
#[test]
fn the_error_code_schema_enumerates_exactly_every_variants_serialized_form() {
    let schema = serde_json::to_value(<ErrorCode as utoipa::PartialSchema>::schema())
        .expect("the schema serializes");

    assert_eq!(schema["type"], "string", "one string enumeration: {schema}");

    let declared: BTreeSet<String> = schema["enum"]
        .as_array()
        .expect("the schema declares an enumeration")
        .iter()
        .map(|value| {
            value
                .as_str()
                .expect("every enumerated value is a string")
                .to_owned()
        })
        .collect();

    let on_the_wire: BTreeSet<String> = EVERY_CODE
        .iter()
        .map(
            |code| match serde_json::to_value(code).expect("a code serializes") {
                serde_json::Value::String(text) => text,
                other => panic!("a code serialized to something other than a string: {other}"),
            },
        )
        .collect();

    assert_eq!(
        declared, on_the_wire,
        "the schema's enumeration and the serialized codes have parted company"
    );
    assert_eq!(declared.len(), 14, "fourteen codes, all distinct");

    for value in &declared {
        assert!(
            value
                .chars()
                .all(|character| character.is_ascii_uppercase() || character == '_'),
            "{value} is not SCREAMING_SNAKE_CASE on the wire"
        );
    }
}
