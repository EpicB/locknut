use super::*;

/// Build a `user::Model` with every field set, including a realistic Argon2id PHC
/// `password_hash` — the value the non-leakage test proves never reaches the wire. The PHC
/// string starts with `$`, which the secret scanner's value class excludes, so this line is
/// not flagged.
fn sample_model(role: UserRole, created_on: DateTime<Utc>) -> user::Model {
    let stored_hash = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHQ$c29tZWhhc2g".to_owned();
    user::Model {
        user_id: 7,
        email: "person@example.com".to_owned(),
        password_hash: stored_hash,
        full_name: "A Person".to_owned(),
        user_type: role,
        last_login: None,
        created_on,
        created_by: String::new(),
        updated_on: None,
        updated_by: None,
        is_deleted: false,
        deleted_on: None,
        session_version: 0,
    }
}

#[test]
fn the_five_fields_map_and_the_role_is_a_lowercase_string() {
    let created = Utc::now();
    let model = sample_model(UserRole::Admin, created);

    let resp = UserProfileResponse::from(model);

    assert_eq!(resp.id, 7);
    assert_eq!(resp.email, "person@example.com");
    assert_eq!(resp.full_name, "A Person");
    assert_eq!(
        resp.role, "admin",
        "Admin maps to the lowercase wire string"
    );
    assert_eq!(resp.created_on, created);
}

#[test]
fn the_user_role_maps_to_its_lowercase_string() {
    let resp = UserProfileResponse::from(sample_model(UserRole::User, Utc::now()));

    assert_eq!(resp.role, "user", "User maps to the lowercase wire string");
}

#[test]
fn the_response_never_serializes_the_password_hash() {
    let stored_hash = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHQ$c29tZWhhc2g".to_owned();
    let mut model = sample_model(UserRole::User, Utc::now());
    model.password_hash = stored_hash.clone();

    let resp = UserProfileResponse::from(model);
    let json = serde_json::to_string(&resp).expect("the profile serializes");

    assert!(
        !json.contains(&stored_hash),
        "the password hash must never reach the wire: {json}"
    );
}

#[test]
fn the_response_serializes_to_camel_case_keys() {
    let resp = UserProfileResponse::from(sample_model(UserRole::User, Utc::now()));

    let json = serde_json::to_string(&resp).expect("the profile serializes");

    assert!(json.contains("fullName"), "expected fullName: {json}");
    assert!(json.contains("createdOn"), "expected createdOn: {json}");
}

#[test]
fn an_extra_role_field_is_rejected_at_deserialization() {
    let body = r#"{"fullName":"A Person","role":"admin"}"#;

    assert!(
        serde_json::from_str::<UpdateProfileRequest>(body).is_err(),
        "a smuggled role must be rejected at deserialization"
    );
}

#[test]
fn an_extra_email_field_is_rejected_at_deserialization() {
    let body = r#"{"fullName":"A Person","email":"evil@example.com"}"#;

    assert!(
        serde_json::from_str::<UpdateProfileRequest>(body).is_err(),
        "a smuggled email must be rejected at deserialization"
    );
}

#[test]
fn a_lone_full_name_deserializes_from_its_camel_case_key() {
    let body = r#"{"fullName":"New Name"}"#;

    let req: UpdateProfileRequest =
        serde_json::from_str(body).expect("a lone fullName deserializes");

    assert_eq!(req.full_name, "New Name");
}

#[test]
fn a_blank_update_name_fails_validation() {
    let req = UpdateProfileRequest {
        full_name: String::new(),
    };

    assert!(
        req.validate().is_err(),
        "a blank name must fail the length(min = 1) rule"
    );
}

#[test]
fn an_over_long_update_name_fails_validation() {
    let req = UpdateProfileRequest {
        full_name: "a".repeat(201),
    };

    assert!(
        req.validate().is_err(),
        "a 201-char name must fail the length(max = 200) rule"
    );
}

#[test]
fn a_well_formed_update_passes_validation() {
    let req = UpdateProfileRequest {
        full_name: "A Person".to_owned(),
    };

    assert!(req.validate().is_ok(), "a well-formed update passes");
}
