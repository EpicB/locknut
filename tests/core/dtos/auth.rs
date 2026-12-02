use super::*;

/// A well-formed registration body every validation test mutates one field of. The inline
/// password is 8 chars (under the secret-scanner's 10-char trigger), so no line here reads
/// as a `password: "<literal>"` credential assignment.
fn valid_register() -> RegisterRequest {
    RegisterRequest {
        email: "person@example.com".to_owned(),
        password: "abcdefgh".to_owned(),
        full_name: "A Person".to_owned(),
    }
}

#[test]
fn a_blank_email_fails_validation() {
    let mut req = valid_register();
    req.email = String::new();

    assert!(
        req.validate().is_err(),
        "a blank email must fail the email rule"
    );
}

#[test]
fn a_password_below_the_minimum_fails_validation() {
    let mut req = valid_register();
    req.password = "abcdefg".to_owned();

    assert!(
        req.validate().is_err(),
        "a 7-char password must fail the length(min = 8) rule"
    );
}

#[test]
fn an_over_long_full_name_fails_validation() {
    let mut req = valid_register();
    req.full_name = "a".repeat(201);

    assert!(
        req.validate().is_err(),
        "a 201-char name must fail the length(max = 200) rule"
    );
}

#[test]
fn a_well_formed_registration_passes_validation() {
    assert!(
        valid_register().validate().is_ok(),
        "a well-formed body must pass every rule"
    );
}

#[test]
fn the_camel_case_rename_deserializes_full_name() {
    let body = r#"{"email":"person@example.com","password":"abcdefgh","fullName":"A Person"}"#;

    let req: RegisterRequest = serde_json::from_str(body).expect("a camelCase body deserializes");

    assert_eq!(req.full_name, "A Person");
}

#[test]
fn a_snake_case_full_name_key_does_not_deserialize() {
    let body = r#"{"email":"person@example.com","password":"abcdefgh","full_name":"A Person"}"#;

    assert!(
        serde_json::from_str::<RegisterRequest>(body).is_err(),
        "the snake_case key must not satisfy the camelCase field"
    );
}

#[test]
fn both_bodies_canonicalise_the_same_address_identically() {
    let register_body =
        r#"{"email":" Person@Example.COM ","password":"abcdefgh","fullName":"A Person"}"#;
    let login_body = r#"{"email":" Person@Example.COM ","password":"abcdefgh"}"#;

    let register: RegisterRequest =
        serde_json::from_str(register_body).expect("the registration body deserializes");
    let login: LoginRequest =
        serde_json::from_str(login_body).expect("the sign-in body deserializes");

    assert_eq!(
        register.email, "person@example.com",
        "registration must trim and lowercase the submitted address"
    );
    assert_eq!(
        login.email, "person@example.com",
        "sign-in must trim and lowercase it the same way"
    );
    assert_eq!(
        register.email, login.email,
        "the two endpoints must agree, or one address is two accounts"
    );
    assert!(
        register.validate().is_ok(),
        "the canonical registration body still passes every rule"
    );
    assert!(
        login.validate().is_ok(),
        "the canonical sign-in body still passes every rule"
    );
}

#[test]
fn canonicalisation_does_not_launder_an_invalid_address() {
    let body = r#"{"email":"NOT-AN-EMAIL","password":"abcdefgh","fullName":"A Person"}"#;

    let req: RegisterRequest = serde_json::from_str(body).expect("the body deserializes");

    assert_eq!(
        req.email, "not-an-email",
        "the transform still runs on an invalid address"
    );

    let errors = req
        .validate()
        .expect_err("an invalid address must still fail validation");
    assert!(
        errors.errors().contains_key("email"),
        "`email` must be among the failing keys: {errors:?}"
    );
}

#[test]
fn a_blank_login_email_fails_validation() {
    let req = LoginRequest {
        email: String::new(),
        password: "abcdefgh".to_owned(),
    };

    assert!(
        req.validate().is_err(),
        "a blank login email must fail the email rule"
    );

    let ok = LoginRequest {
        email: "person@example.com".to_owned(),
        password: "abcdefgh".to_owned(),
    };
    assert!(ok.validate().is_ok(), "a well-formed login body passes");
}

#[test]
fn a_blank_refresh_token_fails_validation() {
    let req = RefreshRequest {
        refresh_token: String::new(),
    };

    assert!(
        req.validate().is_err(),
        "a blank refresh token must fail the length(min = 1) rule"
    );

    let ok = RefreshRequest {
        refresh_token: "present".to_owned(),
    };
    assert!(
        ok.validate().is_ok(),
        "a present-but-unvalidated token passes the boundary; validity is the service's"
    );
}

#[test]
fn issued_tokens_map_straight_onto_the_wire_pair() {
    let access = "header.payload.signature".to_owned();
    let refresh = "opaque-refresh-plaintext".to_owned();
    let issued = IssuedTokens {
        access_token: access,
        refresh_token: refresh,
        expires_in: 900,
    };

    let resp = TokenPairResponse::from(issued);

    assert_eq!(resp.access_token, "header.payload.signature");
    assert_eq!(resp.refresh_token, "opaque-refresh-plaintext");
    assert_eq!(resp.expires_in, 900);
}

#[test]
fn the_token_pair_serializes_to_camel_case_keys() {
    let access = "a.b.c".to_owned();
    let refresh = "opaque".to_owned();
    let resp = TokenPairResponse {
        access_token: access,
        refresh_token: refresh,
        expires_in: 900,
    };

    let json = serde_json::to_string(&resp).expect("the response serializes");

    assert!(json.contains("accessToken"), "expected accessToken: {json}");
    assert!(
        json.contains("refreshToken"),
        "expected refreshToken: {json}"
    );
    assert!(json.contains("expiresIn"), "expected expiresIn: {json}");
}

#[test]
fn the_register_debug_redacts_the_password() {
    let phrase = "distinctive-passphrase".to_owned();
    let mut req = valid_register();
    req.password = phrase;

    let rendered = format!("{req:?}");

    assert!(
        !rendered.contains("distinctive-passphrase"),
        "Debug must not print the password: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "Debug must redact the password field: {rendered}"
    );
    assert!(
        rendered.contains("person@example.com"),
        "the non-secret email stays visible: {rendered}"
    );
}

#[test]
fn the_login_debug_redacts_the_password() {
    let phrase = "another-distinct-phrase".to_owned();
    let req = LoginRequest {
        email: "person@example.com".to_owned(),
        password: phrase,
    };

    let rendered = format!("{req:?}");

    assert!(
        !rendered.contains("another-distinct-phrase"),
        "Debug must not print the password: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "Debug must redact the password field: {rendered}"
    );
    assert!(
        rendered.contains("person@example.com"),
        "the non-secret email stays visible: {rendered}"
    );
}

#[test]
fn the_refresh_debug_redacts_the_token() {
    let presented = "a-live-refresh-value".to_owned();
    let req = RefreshRequest {
        refresh_token: presented,
    };

    let rendered = format!("{req:?}");

    assert!(
        !rendered.contains("a-live-refresh-value"),
        "Debug must not print the refresh token: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "Debug must redact the refresh_token field: {rendered}"
    );
}

#[test]
fn the_token_pair_debug_redacts_both_tokens() {
    let access = "header.payload.signature".to_owned();
    let refresh = "a-live-refresh-plaintext".to_owned();
    let resp = TokenPairResponse {
        access_token: access,
        refresh_token: refresh,
        expires_in: 900,
    };

    let rendered = format!("{resp:?}");

    assert!(
        !rendered.contains("header.payload.signature"),
        "Debug must not print the access token: {rendered}"
    );
    assert!(
        !rendered.contains("a-live-refresh-plaintext"),
        "Debug must not print the refresh token: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "Debug must redact the credential fields: {rendered}"
    );
    assert!(
        rendered.contains("900"),
        "the non-secret lifetime stays visible: {rendered}"
    );
}

/// A well-formed reset body every rule test below mutates one field of. The inline password
/// is 8 chars (under the secret-scanner's 10-char trigger); the code is a fixed six digits.
fn valid_reset() -> ResetPasswordRequest {
    ResetPasswordRequest {
        email: "person@example.com".to_owned(),
        code: "135792".to_owned(),
        new_password: "abcdefgh".to_owned(),
    }
}

#[test]
fn all_four_email_bearing_bodies_canonicalise_one_address_identically() {
    let forgot_body = r#"{"email":" Person@Example.COM "}"#;
    let reset_body = r#"{"email":" Person@Example.COM ","code":"135792","newPassword":"abcdefgh"}"#;
    let login_body = r#"{"email":" Person@Example.COM ","password":"abcdefgh"}"#;

    let forgot: ForgotPasswordRequest =
        serde_json::from_str(forgot_body).expect("the forgot-password body deserializes");
    let reset: ResetPasswordRequest =
        serde_json::from_str(reset_body).expect("the reset-password body deserializes");
    let login: LoginRequest =
        serde_json::from_str(login_body).expect("the sign-in body deserializes");

    assert_eq!(
        forgot.email, "person@example.com",
        "forgot-password must trim and lowercase the submitted address"
    );
    assert_eq!(
        reset.email, "person@example.com",
        "reset-password must trim and lowercase it the same way"
    );
    assert_eq!(
        forgot.email, login.email,
        "the request body and sign-in must agree, or the lookup misses the account"
    );
    assert_eq!(
        reset.email, login.email,
        "the reset body must agree too, or a correct code is answered with a 401"
    );
    assert!(
        forgot.validate().is_ok(),
        "the canonical forgot-password body still passes every rule"
    );
    assert!(
        reset.validate().is_ok(),
        "the canonical reset-password body still passes every rule"
    );
}

#[test]
fn a_code_of_the_wrong_length_is_rejected_at_the_boundary() {
    for wrong in ["12345", "1234567", ""] {
        let mut req = valid_reset();
        req.code = wrong.to_owned();

        let errors = req
            .validate()
            .expect_err("a code that is not six digits must be rejected");
        assert!(
            errors.errors().contains_key("code"),
            "`code` must be among the failing keys for {wrong:?}: {errors:?}"
        );
    }
}

#[test]
fn a_five_digit_code_deserializes_and_then_fails_validation() {
    let body = r#"{"email":"person@example.com","code":"12345","newPassword":"abcdefgh"}"#;

    let req: ResetPasswordRequest =
        serde_json::from_str(body).expect("a five-digit code is still valid JSON");

    assert!(
        req.validate().is_err(),
        "the five-digit code must fail at the boundary, not below it"
    );
}

#[test]
fn a_code_that_is_not_all_ascii_digits_is_rejected_at_the_boundary() {
    for wrong in ["abcdef", "12345a", "12 456", "12-456", "١٢٣٤٥٦", "1234.5"] {
        let mut req = valid_reset();
        req.code = wrong.to_owned();

        let errors = req
            .validate()
            .expect_err("a code with a non-digit must be rejected");
        assert!(
            errors.errors().contains_key("code"),
            "`code` must be among the failing keys for {wrong:?}: {errors:?}"
        );
    }
}

#[test]
fn a_six_digit_code_passes_including_its_leading_zeros() {
    for accepted in ["000000", "135792", "999999"] {
        let mut req = valid_reset();
        req.code = accepted.to_owned();

        assert!(
            req.validate().is_ok(),
            "{accepted:?} is exactly six ASCII digits and must pass"
        );
    }
}

#[test]
fn a_short_new_password_is_rejected() {
    let mut req = valid_reset();
    req.new_password = "abcdefg".to_owned();

    let errors = req
        .validate()
        .expect_err("a 7-char new password must be rejected");
    assert!(
        errors.errors().contains_key("new_password"),
        "`new_password` must be among the failing keys: {errors:?}"
    );
}

#[test]
fn the_reset_and_registration_password_rules_are_one_rule() {
    let too_long = "a".repeat((PASSWORD_MAX_LEN + 1) as usize);
    let at_max = "a".repeat(PASSWORD_MAX_LEN as usize);
    let at_min = "a".repeat(PASSWORD_MIN_LEN as usize);
    let too_short = "a".repeat((PASSWORD_MIN_LEN - 1) as usize);

    for candidate in [
        too_short.as_str(),
        at_min.as_str(),
        at_max.as_str(),
        too_long.as_str(),
    ] {
        let mut register = valid_register();
        register.password = candidate.to_owned();
        let mut reset = valid_reset();
        reset.new_password = candidate.to_owned();

        assert_eq!(
            register.validate().is_err(),
            reset.validate().is_err(),
            "registration and reset must answer the same way for a {}-char password",
            candidate.len()
        );
    }

    let mut reset = valid_reset();
    reset.new_password = at_min;
    assert!(reset.validate().is_ok(), "the floor length is accepted");
    reset.new_password = too_short;
    assert!(reset.validate().is_err(), "one below the floor is rejected");
    reset.new_password = too_long;
    assert!(reset.validate().is_err(), "one above the cap is rejected");
}

#[test]
fn a_blank_reset_email_fails_validation() {
    let mut req = valid_reset();
    req.email = String::new();
    assert!(
        req.validate().is_err(),
        "a blank reset email must fail the email rule"
    );

    let forgot = ForgotPasswordRequest {
        email: String::new(),
    };
    assert!(
        forgot.validate().is_err(),
        "a blank forgot-password email must fail the email rule"
    );
}

#[test]
fn the_camel_case_rename_deserializes_new_password() {
    let body = r#"{"email":"person@example.com","code":"135792","newPassword":"abcdefgh"}"#;

    let req: ResetPasswordRequest =
        serde_json::from_str(body).expect("a camelCase reset body deserializes");

    assert_eq!(req.new_password, "abcdefgh");
}

#[test]
fn a_snake_case_new_password_key_does_not_deserialize() {
    let body = r#"{"email":"person@example.com","code":"135792","new_password":"abcdefgh"}"#;

    assert!(
        serde_json::from_str::<ResetPasswordRequest>(body).is_err(),
        "the snake_case key must not satisfy the camelCase field"
    );
}

#[test]
fn an_unknown_field_is_rejected_on_both_reset_bodies() {
    let forgot_body = r#"{"email":"person@example.com","userId":1}"#;
    let reset_body =
        r#"{"email":"person@example.com","code":"135792","newPassword":"abcdefgh","role":"admin"}"#;

    assert!(
        serde_json::from_str::<ForgotPasswordRequest>(forgot_body).is_err(),
        "an extra field on the request body must be rejected at deserialization"
    );
    assert!(
        serde_json::from_str::<ResetPasswordRequest>(reset_body).is_err(),
        "a smuggled role on the reset body must be rejected at deserialization"
    );
}

#[test]
fn the_forgot_password_debug_redacts_the_address() {
    let mailbox = "distinctive-mailbox@example.com".to_owned();
    let req = ForgotPasswordRequest { email: mailbox };

    let rendered = format!("{req:?}");

    assert!(
        !rendered.contains("distinctive-mailbox"),
        "Debug must not print the submitted address: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "Debug must redact the email field: {rendered}"
    );
    assert!(
        rendered.contains("ForgotPasswordRequest"),
        "the type name stays visible for diagnostics: {rendered}"
    );
}

#[test]
fn the_reset_password_debug_redacts_every_field() {
    let mailbox = "distinctive-mailbox@example.com".to_owned();
    let presented = "246810".to_owned();
    let phrase = "distinctive-new-phrase".to_owned();
    let req = ResetPasswordRequest {
        email: mailbox,
        code: presented,
        new_password: phrase,
    };

    let rendered = format!("{req:?}");

    assert!(
        !rendered.contains("distinctive-mailbox"),
        "Debug must not print the submitted address: {rendered}"
    );
    assert!(
        !rendered.contains("246810"),
        "Debug must not print the one-time code: {rendered}"
    );
    assert!(
        !rendered.contains("distinctive-new-phrase"),
        "Debug must not print the new password: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "Debug must redact the fields it drops: {rendered}"
    );
    assert!(
        rendered.contains("ResetPasswordRequest"),
        "the type name stays visible for diagnostics: {rendered}"
    );
}
