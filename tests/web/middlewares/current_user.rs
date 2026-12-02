use axum::Router;
use axum::body::Body;
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::from_fn_with_state;
use axum::routing::get;
use chrono::Duration;
use serde::Serialize;
use tower::ServiceExt;

use super::*;

/// The header carrier composed with [`verify_token`]: `Authorization` → the subject id.
fn authenticate_token(
    headers: &HeaderMap,
    secret: &[u8],
    issuer: &str,
    audience: &str,
) -> Result<i64, AppError> {
    verify_token(bearer_token(headers)?, secret, issuer, audience).map(|(user_id, _, _)| user_id)
}

const SECRET: &[u8] = b"an-hs256-signing-key-32-bytes-ok";
const OTHER_SECRET: &[u8] = b"a-different-key-also-32-bytes-ok!";
const ISSUER: &str = "rust-backend";
const AUDIENCE: &str = "rust-backend-spa";
const USER_ID: i64 = 42;

fn valid_ttl() -> Duration {
    Duration::seconds(900)
}

/// A headers map carrying `Authorization: Bearer <token>`.
fn bearer_header(token: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {token}")).expect("valid header value"),
    );
    headers
}

/// Claims exactly as [`jwt::verify`] expects them, so a hand-built token verifies. Used
/// only to reach the rejections the typed `jwt::sign` cannot produce: a `sub` that is not
/// an id, a `role` that maps to no `UserRole`, and a missing `sessionVersion`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RawClaims<'a> {
    sub: &'a str,
    role: i16,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_version: Option<i32>,
    iat: i64,
    exp: i64,
    iss: &'a str,
    aud: &'a str,
}

/// A validly-signed token with an arbitrary `sub` and `role`, and a `sessionVersion`
/// omitted when `None`, for the claims that `jwt::sign`'s types forbid. Everything else
/// (signature, expiry, issuer, audience) is valid, so the rejection lands on the claim
/// under test.
fn encode_raw(sub: &str, role: i16, session_version: Option<i32>) -> String {
    let now = chrono::Utc::now().timestamp();
    let claims = RawClaims {
        sub,
        role,
        session_version,
        iat: now,
        exp: now + 3600,
        iss: ISSUER,
        aud: AUDIENCE,
    };
    jsonwebtoken::encode(
        &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
        &claims,
        &jsonwebtoken::EncodingKey::from_secret(SECRET),
    )
    .expect("test token encodes")
}

#[test]
fn a_valid_token_yields_the_verified_subject() {
    let token = jwt::sign(
        USER_ID,
        UserRole::Admin,
        0,
        SECRET,
        ISSUER,
        AUDIENCE,
        valid_ttl(),
    )
    .expect("signing succeeds");

    let user_id = authenticate_token(&bearer_header(&token), SECRET, ISSUER, AUDIENCE)
        .expect("a valid token authenticates");

    assert_eq!(user_id, USER_ID);
}

#[test]
fn an_absent_authorization_header_is_unauthenticated() {
    let result = authenticate_token(&HeaderMap::new(), SECRET, ISSUER, AUDIENCE);

    assert!(
        matches!(result, Err(AppError::Unauthenticated)),
        "an absent header must be a 401, got {result:?}"
    );
}

#[test]
fn a_non_bearer_scheme_is_unauthenticated() {
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_static("Basic dXNlcjpwYXNz"),
    );

    assert!(matches!(
        bearer_token(&headers),
        Err(AppError::Unauthenticated)
    ));
}

#[test]
fn a_bearer_scheme_with_no_space_is_unauthenticated() {
    let mut headers = HeaderMap::new();
    headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer"));

    assert!(matches!(
        bearer_token(&headers),
        Err(AppError::Unauthenticated)
    ));
}

#[test]
fn an_empty_bearer_token_is_unauthenticated() {
    let mut headers = HeaderMap::new();
    headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer "));

    assert!(matches!(
        bearer_token(&headers),
        Err(AppError::Unauthenticated)
    ));
}

#[test]
fn a_non_ascii_header_value_is_unauthenticated() {
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_bytes(b"Bearer \xff\xfe").expect("bytes build a header value"),
    );

    assert!(matches!(
        bearer_token(&headers),
        Err(AppError::Unauthenticated)
    ));
}

#[test]
fn an_expired_token_is_unauthenticated() {
    let token = jwt::sign(
        USER_ID,
        UserRole::User,
        0,
        SECRET,
        ISSUER,
        AUDIENCE,
        Duration::seconds(-3600),
    )
    .expect("signing succeeds");

    let result = authenticate_token(&bearer_header(&token), SECRET, ISSUER, AUDIENCE);

    assert!(
        matches!(result, Err(AppError::Unauthenticated)),
        "an expired token must be a 401, got {result:?}"
    );
}

#[test]
fn a_wrong_issuer_token_is_unauthenticated() {
    let token = jwt::sign(
        USER_ID,
        UserRole::User,
        0,
        SECRET,
        "some-other-issuer",
        AUDIENCE,
        valid_ttl(),
    )
    .expect("signing succeeds");

    let result = authenticate_token(&bearer_header(&token), SECRET, ISSUER, AUDIENCE);

    assert!(matches!(result, Err(AppError::Unauthenticated)));
}

#[test]
fn a_wrong_audience_token_is_unauthenticated() {
    let token = jwt::sign(
        USER_ID,
        UserRole::User,
        0,
        SECRET,
        ISSUER,
        "some-other-audience",
        valid_ttl(),
    )
    .expect("signing succeeds");

    let result = authenticate_token(&bearer_header(&token), SECRET, ISSUER, AUDIENCE);

    assert!(matches!(result, Err(AppError::Unauthenticated)));
}

#[test]
fn a_token_signed_with_another_key_is_unauthenticated() {
    let token = jwt::sign(
        USER_ID,
        UserRole::User,
        0,
        OTHER_SECRET,
        ISSUER,
        AUDIENCE,
        valid_ttl(),
    )
    .expect("signing succeeds");

    let result = authenticate_token(&bearer_header(&token), SECRET, ISSUER, AUDIENCE);

    assert!(matches!(result, Err(AppError::Unauthenticated)));
}

#[test]
fn a_subject_that_is_not_an_integer_is_unauthenticated() {
    let token = encode_raw("not-a-number", UserRole::User.to_value(), Some(0));

    let result = authenticate_token(&bearer_header(&token), SECRET, ISSUER, AUDIENCE);

    assert!(
        matches!(result, Err(AppError::Unauthenticated)),
        "an un-parseable subject must be a 401, got {result:?}"
    );
}

#[test]
fn a_role_that_maps_to_no_user_role_is_unauthenticated() {
    let token = encode_raw(&USER_ID.to_string(), 99, Some(0));

    let result = authenticate_token(&bearer_header(&token), SECRET, ISSUER, AUDIENCE);

    assert!(
        matches!(result, Err(AppError::Unauthenticated)),
        "an unmapped role must be a 401, got {result:?}"
    );
}

#[test]
fn a_token_without_a_session_version_is_unauthenticated() {
    let token = encode_raw(&USER_ID.to_string(), UserRole::User.to_value(), None);

    let result = authenticate_token(&bearer_header(&token), SECRET, ISSUER, AUDIENCE);

    assert!(
        matches!(result, Err(AppError::Unauthenticated)),
        "a token with no sessionVersion must be a 401, got {result:?}"
    );
}

#[test]
fn a_raw_token_with_every_claim_valid_is_accepted() {
    let token = encode_raw(&USER_ID.to_string(), UserRole::User.to_value(), Some(0));

    let (user_id, session_version, _expires_at) = verify_token(&token, SECRET, ISSUER, AUDIENCE)
        .expect("a raw token with every claim valid verifies");

    assert_eq!(user_id, USER_ID);
    assert_eq!(session_version, 0);
}

#[tokio::test]
async fn extracting_without_the_guard_is_an_internal_fault_not_a_silent_401() {
    let request = axum::http::Request::builder()
        .body(axum::body::Body::empty())
        .expect("request builds");
    let (mut parts, _body) = request.into_parts();

    let result = CurrentUser::from_request_parts(&mut parts, &()).await;

    match result {
        Err(AppError::Database(_)) => {}
        other => panic!("a missing guard must be a 500-class internal fault, got {other:?}"),
    }
}

#[tokio::test]
async fn extracting_with_the_guard_present_returns_the_stashed_identity() {
    let request = axum::http::Request::builder()
        .body(axum::body::Body::empty())
        .expect("request builds");
    let (mut parts, _body) = request.into_parts();
    parts.extensions.insert(CurrentUser {
        user_id: 7,
        role: UserRole::User,
    });

    let user = CurrentUser::from_request_parts(&mut parts, &())
        .await
        .expect("the stashed identity extracts");

    assert_eq!(user.user_id, 7);
    assert_eq!(user.role, UserRole::User);
}

#[test]
fn session_stamps_the_authenticated_user_id_as_the_author() {
    let user = CurrentUser {
        user_id: USER_ID,
        role: UserRole::User,
    };

    let session = user.session();

    assert!(session.is_authenticated());
    assert_eq!(session.actor_id(), USER_ID.to_string());
}

/// A [`CurrentUser`] as the guard would have left it, holding `role`.
fn identity(role: UserRole) -> CurrentUser {
    CurrentUser {
        user_id: USER_ID,
        role,
    }
}

/// Request extensions carrying that identity — what [`authorize_role`] reads.
fn extensions_for(role: UserRole) -> Extensions {
    let mut extensions = Extensions::new();
    extensions.insert(identity(role));
    extensions
}

#[test]
fn a_caller_holding_the_required_role_is_authorized() {
    let result = authorize_role(&extensions_for(UserRole::Admin), UserRole::Admin);

    assert!(result.is_ok(), "a matching role must pass, got {result:?}");
}

#[test]
fn a_caller_holding_another_role_is_forbidden_and_not_unauthenticated() {
    let result = authorize_role(&extensions_for(UserRole::User), UserRole::Admin);

    match result {
        Err(AppError::Forbidden) => {}
        Err(AppError::Unauthenticated) => {
            panic!("a role mismatch must be Forbidden, not Unauthenticated")
        }
        other => panic!("a role mismatch must be Forbidden, got {other:?}"),
    }
}

#[test]
fn authorizing_without_the_guard_is_an_internal_fault_not_a_401_or_a_403() {
    let result = authorize_role(&Extensions::new(), UserRole::Admin);

    match result {
        Err(AppError::Database(_)) => {}
        other => panic!(
            "a role layer mounted without the authentication layer must be a 500-class \
             internal fault, not a 401 and not a 403, got {other:?}"
        ),
    }
}

/// A one-route router with [`require_role`] applied exactly the way `admin_guarded`
/// will apply it.
fn role_layered(required: UserRole) -> Router {
    Router::new()
        .route("/guarded", get(|| async { StatusCode::NO_CONTENT }))
        .route_layer(from_fn_with_state(required, require_role))
}

/// One request through `router`, with `identity` in the extensions when there is one —
/// standing in for what `require_authenticated` would have inserted.
async fn status_through(router: Router, identity: Option<CurrentUser>) -> StatusCode {
    let mut builder = axum::http::Request::builder().uri("/guarded");
    if let Some(identity) = identity {
        builder = builder.extension(identity);
    }
    let request = builder.body(Body::empty()).expect("request builds");

    router
        .oneshot(request)
        .await
        .expect("the router answers")
        .status()
}

#[tokio::test]
async fn the_role_layer_passes_a_matching_role_through_to_the_handler() {
    let status = status_through(
        role_layered(UserRole::Admin),
        Some(identity(UserRole::Admin)),
    )
    .await;

    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn the_role_layer_answers_403_for_a_mismatched_role() {
    let status = status_through(
        role_layered(UserRole::Admin),
        Some(identity(UserRole::User)),
    )
    .await;

    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_ne!(
        status,
        StatusCode::UNAUTHORIZED,
        "403 and 401 mean different things to a client"
    );
}

#[tokio::test]
async fn the_role_layer_answers_500_when_the_authentication_layer_is_missing() {
    let status = status_through(role_layered(UserRole::Admin), None).await;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_ne!(
        status,
        StatusCode::UNAUTHORIZED,
        "a wiring bug must not read as a missing credential"
    );
    assert_ne!(
        status,
        StatusCode::FORBIDDEN,
        "a wiring bug must not read as a working guard refusing a caller"
    );
}

#[test]
fn elevating_an_administrator_yields_an_actor() {
    let result = AdminActor::elevate(&identity(UserRole::Admin));

    assert!(result.is_ok(), "an admin must elevate, got {result:?}");
}

#[test]
fn elevating_an_ordinary_caller_is_forbidden_and_not_unauthenticated() {
    let result = AdminActor::elevate(&identity(UserRole::User));

    match result {
        Err(AppError::Forbidden) => {}
        Err(AppError::Unauthenticated) => {
            panic!("a non-admin must be Forbidden, not Unauthenticated")
        }
        other => panic!("a non-admin must be Forbidden, got {other:?}"),
    }
}

#[test]
fn an_elevated_actor_stamps_writes_with_the_authenticated_user_id() {
    let actor = AdminActor::elevate(&identity(UserRole::Admin)).expect("an admin elevates");

    let session = actor.session();

    assert!(session.is_authenticated());
    assert_eq!(session.actor_id(), USER_ID.to_string());
}
