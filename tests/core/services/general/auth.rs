use super::*;

#[tokio::test]
async fn the_auth_service_is_mockable_and_returns_a_token_pair() {
    let mut auth = MockIAuthService::new();
    auth.expect_login().returning(|_email, _password| {
        let access = "access.jwt.value".to_owned();
        let refresh = "opaque-refresh-plaintext".to_owned();
        Ok(IssuedTokens {
            access_token: access,
            refresh_token: refresh,
            expires_in: 900,
        })
    });

    let tokens = auth
        .login("person@example.com", "correct horse battery staple")
        .await
        .expect("the mocked login returns a token pair");

    assert_eq!(tokens.access_token, "access.jwt.value");
    assert_eq!(tokens.refresh_token, "opaque-refresh-plaintext");
    assert_eq!(tokens.expires_in, 900);
}

#[test]
fn the_issued_tokens_debug_redacts_both_credentials() {
    let access = "header.payload.signature".to_owned();
    let refresh = "a-live-refresh-token-plaintext".to_owned();
    let issued = IssuedTokens {
        access_token: access,
        refresh_token: refresh,
        expires_in: 900,
    };

    let rendered = format!("{issued:?}");

    assert!(
        !rendered.contains("header.payload.signature"),
        "Debug must not print the access token: {rendered}"
    );
    assert!(
        !rendered.contains("a-live-refresh-token-plaintext"),
        "Debug must not print the refresh token: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "Debug must redact the credential fields: {rendered}"
    );
    assert!(
        rendered.contains("900"),
        "the non-secret lifetime stays visible for diagnostics: {rendered}"
    );
}
