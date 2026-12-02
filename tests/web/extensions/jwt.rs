use std::collections::BTreeMap;

use super::*;

const SECRET: &[u8] = b"an-hs256-signing-key-32-bytes-ok";
const OTHER_SECRET: &[u8] = b"a-different-key-also-32-bytes-ok!";
const ISSUER: &str = "rust-backend";
const AUDIENCE: &str = "rust-backend-spa";
const USER_ID: i64 = 42;

/// A generous positive lifetime, so a freshly signed token is unambiguously unexpired.
fn valid_ttl() -> Duration {
    Duration::seconds(900)
}

#[test]
fn a_signed_token_verifies_and_round_trips_its_claims() {
    let token = sign(
        USER_ID,
        UserRole::Admin,
        0,
        SECRET,
        ISSUER,
        AUDIENCE,
        valid_ttl(),
    )
    .expect("signing succeeds");

    let claims = verify(&token, SECRET, ISSUER, AUDIENCE).expect("verification succeeds");

    assert_eq!(claims.sub, USER_ID.to_string());
    assert_eq!(claims.role, UserRole::Admin.to_value());
    assert_eq!(claims.iss, ISSUER);
    assert_eq!(claims.aud, AUDIENCE);
    assert!(claims.exp > claims.iat);
}

#[test]
fn the_role_discriminant_round_trips_for_each_role() {
    for role in [UserRole::User, UserRole::Admin] {
        let token = sign(USER_ID, role, 0, SECRET, ISSUER, AUDIENCE, valid_ttl())
            .expect("signing succeeds");

        let claims = verify(&token, SECRET, ISSUER, AUDIENCE).expect("verification succeeds");

        assert_eq!(
            claims.role,
            role.to_value(),
            "role must survive the round-trip"
        );
    }
}

#[test]
fn the_session_version_round_trips_under_its_wire_name() {
    let token = sign(
        USER_ID,
        UserRole::User,
        3,
        SECRET,
        ISSUER,
        AUDIENCE,
        valid_ttl(),
    )
    .expect("signing succeeds");

    let payload =
        jsonwebtoken::dangerous::insecure_decode::<BTreeMap<String, serde_json::Value>>(&token)
            .expect("the payload decodes")
            .claims;
    let names: Vec<String> = payload.into_keys().collect();
    let claims = verify(&token, SECRET, ISSUER, AUDIENCE).expect("verification succeeds");

    assert_eq!(
        names,
        ["aud", "exp", "iat", "iss", "role", "sessionVersion", "sub"],
        "the payload carries exactly these seven claim names"
    );
    assert_eq!(
        claims.session_version, 3,
        "the version decoded is the version signed"
    );
}

#[test]
fn a_token_with_a_wrong_issuer_is_rejected() {
    let token = sign(
        USER_ID,
        UserRole::User,
        0,
        SECRET,
        "some-other-issuer",
        AUDIENCE,
        valid_ttl(),
    )
    .expect("signing succeeds");

    let result = verify(&token, SECRET, ISSUER, AUDIENCE);

    assert!(
        matches!(result, Err(AppError::Unauthenticated)),
        "a wrong issuer must be an authentication failure, got {result:?}"
    );
}

#[test]
fn a_token_with_a_wrong_audience_is_rejected() {
    let token = sign(
        USER_ID,
        UserRole::User,
        0,
        SECRET,
        ISSUER,
        "some-other-audience",
        valid_ttl(),
    )
    .expect("signing succeeds");

    let result = verify(&token, SECRET, ISSUER, AUDIENCE);

    assert!(
        matches!(result, Err(AppError::Unauthenticated)),
        "a wrong audience must be an authentication failure, got {result:?}"
    );
}

#[test]
fn a_token_signed_with_a_different_secret_is_rejected() {
    let token = sign(
        USER_ID,
        UserRole::User,
        0,
        SECRET,
        ISSUER,
        AUDIENCE,
        valid_ttl(),
    )
    .expect("signing succeeds");

    let result = verify(&token, OTHER_SECRET, ISSUER, AUDIENCE);

    assert!(
        matches!(result, Err(AppError::Unauthenticated)),
        "a bad signature must be an authentication failure, got {result:?}"
    );
}

#[test]
fn a_token_with_a_tampered_byte_is_rejected() {
    let token = sign(
        USER_ID,
        UserRole::User,
        0,
        SECRET,
        ISSUER,
        AUDIENCE,
        valid_ttl(),
    )
    .expect("signing succeeds");

    let last_dot = token
        .rfind('.')
        .expect("a JWT has three dot-separated segments");
    let mut tampered = token[..=last_dot].to_owned();
    let original_first = token[last_dot + 1..]
        .chars()
        .next()
        .expect("the signature segment is non-empty");
    let replacement = if original_first == 'A' { 'B' } else { 'A' };
    tampered.push(replacement);
    tampered.push_str(&token[last_dot + 2..]);
    assert_ne!(tampered, token, "the tamper must actually change the token");

    let result = verify(&tampered, SECRET, ISSUER, AUDIENCE);

    assert!(
        matches!(result, Err(AppError::Unauthenticated)),
        "a tampered signature must be an authentication failure, got {result:?}"
    );
}

#[test]
fn a_token_with_a_past_exp_is_rejected() {
    let token = sign(
        USER_ID,
        UserRole::User,
        0,
        SECRET,
        ISSUER,
        AUDIENCE,
        Duration::seconds(-3600),
    )
    .expect("signing succeeds");

    let result = verify(&token, SECRET, ISSUER, AUDIENCE);

    assert!(
        matches!(result, Err(AppError::Unauthenticated)),
        "an expired token must be an authentication failure, got {result:?}"
    );
}

#[test]
fn a_structurally_malformed_token_is_rejected_without_panicking() {
    let result = verify("not.a.jwt", SECRET, ISSUER, AUDIENCE);

    assert!(
        matches!(result, Err(AppError::Unauthenticated)),
        "a malformed token must be an authentication failure, got {result:?}"
    );
}
