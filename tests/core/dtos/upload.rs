use chrono::TimeZone;

use super::*;

/// A stored record with every field distinguishable, so a conversion test can assert what is
/// carried *and* what is not.
fn stored() -> StoredUpload {
    StoredUpload {
        id: 42,
        filename: UploadFilename::parse("Quarterly Report.pdf")
            .expect("the fixture filename is well formed"),
        content_type: "application/pdf".to_owned(),
        byte_size: 1234,
        created_on: Utc
            .with_ymd_and_hms(2026, 7, 28, 9, 30, 0)
            .single()
            .expect("the fixture instant is unambiguous"),
    }
}

#[test]
fn the_body_is_exactly_the_five_camel_case_fields_in_declaration_order() {
    let json = serde_json::to_string(&UploadResponse::from(stored())).expect("the body serializes");

    assert_eq!(
        json,
        r#"{"id":42,"filename":"Quarterly Report.pdf","contentType":"application/pdf","byteSize":1234,"createdOn":"2026-07-28T09:30:00Z"}"#
    );
}

#[test]
fn the_body_carries_no_storage_name_no_path_and_no_audit_pair() {
    let value = serde_json::to_value(UploadResponse::from(stored())).expect("the body serializes");
    let object = match value {
        serde_json::Value::Object(map) => map,
        other => panic!("an upload response serializes to a JSON object, got {other}"),
    };

    let keys: Vec<&str> = object.keys().map(String::as_str).collect();

    assert_eq!(
        keys,
        vec!["byteSize", "contentType", "createdOn", "filename", "id"],
        "exactly the five wire fields — no storageName, no path, no directory, no \
         createdBy/createdOn pair, no isDeleted"
    );
}

#[test]
fn the_filename_is_echoed_byte_for_byte() {
    for label in ["a b.png", "relatório.final.pdf", "ünïcödé 名前.jpg"] {
        let response = UploadResponse::from(StoredUpload {
            filename: UploadFilename::parse(label).expect("the label is well formed"),
            ..stored()
        });

        let value = serde_json::to_value(&response).expect("the body serializes");
        assert_eq!(
            value.get("filename").and_then(serde_json::Value::as_str),
            Some(label)
        );
    }
}

#[test]
fn the_debug_of_a_response_does_not_print_the_filename() {
    let response = UploadResponse::from(StoredUpload {
        filename: UploadFilename::parse("ZZZ_sentinel.pdf").expect("the label is well formed"),
        ..stored()
    });

    let rendered = format!("{response:?}");

    assert!(
        !rendered.contains("ZZZ_sentinel"),
        "the sender's filename reached a Debug rendering: {rendered}"
    );
    assert!(rendered.contains("application/pdf"), "{rendered}");
}

/// The domain newtype is described as the string it serializes to.
#[test]
fn the_filename_is_described_as_the_string_it_serializes_to() {
    use utoipa::PartialSchema;

    let schema = serde_json::to_value(<UploadResponse as PartialSchema>::schema())
        .expect("the schema serializes");

    assert_eq!(schema["properties"]["filename"]["type"], "string");

    let body = serde_json::to_value(UploadResponse::from(stored())).expect("the body serializes");
    assert!(
        body["filename"].is_string(),
        "the description and the serializer agree: {body}"
    );
}
