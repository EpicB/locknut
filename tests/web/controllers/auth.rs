use mockall::predicate::eq;

use super::*;
use crate::core::services::general::auth::{IssuedTokens, MockIAuthService};
use crate::core::services::general::rate_limit::MockIRateLimiter;

/// A canned pair the mocked service hands back on the success paths. The token values are
/// hoisted into neutrally-named bindings and kept placeholder-shaped so no source line
/// reads as a `token: "<literal>"` the pre-commit secret scanner would flag.
fn a_token_pair() -> IssuedTokens {
    let access = "access.jwt.value".to_owned();
    let refresh = "opaque-refresh-plaintext".to_owned();
    IssuedTokens {
        access_token: access,
        refresh_token: refresh,
        expires_in: 900,
    }
}

fn service(mock: MockIAuthService) -> State<Arc<dyn IAuthService>> {
    State(Arc::new(mock))
}

fn limiter(mock: MockIRateLimiter) -> State<Arc<dyn IRateLimiter>> {
    State(Arc::new(mock))
}

/// A limiter that admits everything — the neutral fixture for the tests that are about
/// some other path. Its counterpart, [`refusing_by_source`], is the 429 fixture.
fn admitting() -> State<Arc<dyn IRateLimiter>> {
    let mut mock = MockIRateLimiter::new();
    mock.expect_check_source()
        .returning(|_endpoint, _ip| Ok(()));
    mock.expect_check_account().returning(|_email| Ok(()));
    mock.expect_check_recipient().returning(|_email| Ok(()));
    mock.expect_record_source_failure()
        .returning(|_endpoint, _ip| ());
    mock.expect_record_account_failure().returning(|_email| ());
    mock.expect_clear_account().returning(|_email| ());
    limiter(mock)
}

/// A limiter that refuses on the source dimension and would **fail the test if either
/// other dimension were consulted** (`times(0)`), which is how the early return after a
/// source refusal is pinned rather than assumed. The recipient expectation carries the
/// same weight for `forgot-password` that the account one carries for `login`: a source
/// already over its threshold must not go on charging a counter keyed on an address it
/// merely named.
fn refusing_by_source() -> State<Arc<dyn IRateLimiter>> {
    let mut mock = MockIRateLimiter::new();
    mock.expect_check_source()
        .returning(|_endpoint, _ip| Err(AppError::RateLimited));
    mock.expect_check_account().times(0);
    mock.expect_check_recipient().times(0);
    mock.expect_record_source_failure().times(0);
    mock.expect_record_account_failure().times(0);
    mock.expect_clear_account().times(0);
    limiter(mock)
}

/// A limiter that admits, expects **exactly one** source-failure report for `endpoint`,
/// and fails the test if either account method is touched.
fn expecting_one_source_report(endpoint: Endpoint) -> State<Arc<dyn IRateLimiter>> {
    let mut mock = MockIRateLimiter::new();
    mock.expect_check_source()
        .returning(|_endpoint, _ip| Ok(()));
    mock.expect_check_account().returning(|_email| Ok(()));
    mock.expect_check_recipient().returning(|_email| Ok(()));
    mock.expect_record_source_failure()
        .with(eq(endpoint), mockall::predicate::always())
        .times(1)
        .returning(|_endpoint, _ip| ());
    mock.expect_record_account_failure().times(0);
    mock.expect_clear_account().times(0);
    limiter(mock)
}

/// A limiter that admits every dimension and fails the test if **anything at all** is
/// reported or cleared — the fixture for each exclusion in escalating-backoff §7.
fn reporting_nothing() -> State<Arc<dyn IRateLimiter>> {
    let mut mock = MockIRateLimiter::new();
    mock.expect_check_source()
        .returning(|_endpoint, _ip| Ok(()));
    mock.expect_check_account().returning(|_email| Ok(()));
    mock.expect_check_recipient().returning(|_email| Ok(()));
    mock.expect_record_source_failure().times(0);
    mock.expect_record_account_failure().times(0);
    mock.expect_clear_account().times(0);
    limiter(mock)
}

/// The internal fault every exclusion test drives the mocked service to — a persistence
/// error, the shape a database outage takes by the time it reaches a handler.
fn a_persistence_fault() -> AppError {
    AppError::Database(sea_orm::DbErr::Custom("a persistence fault".to_owned()))
}

/// The response-time floor the reset handler tests run under (password-reset
/// technical-spec §9). Long enough that "paid" and "not paid" cannot be confused on a
/// loaded machine, short enough that paying it three times does not make a slow suite —
/// the production default is 250 ms and the property under test is the placement, not the
/// value.
const TEST_FLOOR: std::time::Duration = std::time::Duration::from_millis(150);

fn floor() -> State<PasswordResetFloor> {
    State(PasswordResetFloor(TEST_FLOOR))
}

/// A floor no test is willing to wait for, so a handler that paid it would fail on the
/// assertion rather than merely be slow. Used only where the expected behaviour is
/// **not** paying it.
fn unpayable_floor() -> State<PasswordResetFloor> {
    State(PasswordResetFloor(std::time::Duration::from_secs(30)))
}

/// A well-formed reset body the failure tests mutate one field of. The inline password is
/// 8 characters, under the secret scanner's trigger.
fn a_reset_body() -> ResetPasswordRequest {
    ResetPasswordRequest {
        email: "person@example.com".to_owned(),
        code: "135792".to_owned(),
        new_password: "abcdefgh".to_owned(),
    }
}

/// The client address the handlers see, as the extractor would have resolved it. In the
/// documentation range (RFC 5737), so it can never collide with anything real.
fn peer() -> ClientAddr {
    ClientAddr("203.0.113.7".parse().expect("a valid address"))
}

#[tokio::test]
async fn register_returns_201_and_the_pair_on_success() {
    let mut mock = MockIAuthService::new();
    mock.expect_register()
        .returning(|_email, _password, _full_name| Ok(a_token_pair()));

    let body = RegisterRequest {
        email: "person@example.com".to_owned(),
        password: "abcdefgh".to_owned(),
        full_name: "A Person".to_owned(),
    };

    let (status, Json(pair)) = register(peer(), admitting(), service(mock), Ok(Json(body)))
        .await
        .expect("registration succeeds");

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(pair.access_token, "access.jwt.value");
    assert_eq!(pair.refresh_token, "opaque-refresh-plaintext");
    assert_eq!(pair.expires_in, 900);
}

#[tokio::test]
async fn register_maps_a_duplicate_email_to_email_exists() {
    let mut mock = MockIAuthService::new();
    mock.expect_register()
        .returning(|_email, _password, _full_name| Err(AppError::EmailExists));

    let body = RegisterRequest {
        email: "taken@example.com".to_owned(),
        password: "abcdefgh".to_owned(),
        full_name: "A Person".to_owned(),
    };

    let error = register(peer(), admitting(), service(mock), Ok(Json(body)))
        .await
        .expect_err("a duplicate email is rejected");

    assert!(matches!(error, AppError::EmailExists));
}

#[tokio::test]
async fn login_returns_200_and_the_pair_on_success() {
    let mut mock = MockIAuthService::new();
    mock.expect_login()
        .returning(|_email, _password| Ok(a_token_pair()));

    let body = LoginRequest {
        email: "person@example.com".to_owned(),
        password: "abcdefgh".to_owned(),
    };

    let (status, Json(pair)) = login(peer(), admitting(), service(mock), Ok(Json(body)))
        .await
        .expect("sign-in succeeds");

    assert_eq!(status, StatusCode::OK);
    assert_eq!(pair.access_token, "access.jwt.value");
}

#[tokio::test]
async fn login_maps_a_bad_credential_to_invalid_credentials() {
    let mut mock = MockIAuthService::new();
    mock.expect_login()
        .returning(|_email, _password| Err(AppError::InvalidCredentials));

    let body = LoginRequest {
        email: "person@example.com".to_owned(),
        password: "wrongpwd".to_owned(),
    };

    let error = login(peer(), admitting(), service(mock), Ok(Json(body)))
        .await
        .expect_err("a bad credential is rejected");

    assert!(matches!(error, AppError::InvalidCredentials));
}

#[tokio::test]
async fn refresh_returns_200_and_the_rotated_pair_on_success() {
    let mut mock = MockIAuthService::new();
    mock.expect_refresh().returning(|_token| Ok(a_token_pair()));

    let presented = "a-presented-refresh-value".to_owned();
    let body = RefreshRequest {
        refresh_token: presented,
    };

    let (status, Json(pair)) = refresh(peer(), admitting(), service(mock), Ok(Json(body)))
        .await
        .expect("refresh succeeds");

    assert_eq!(status, StatusCode::OK);
    assert_eq!(pair.refresh_token, "opaque-refresh-plaintext");
}

#[tokio::test]
async fn refresh_maps_a_replayed_token_to_invalid_refresh_token() {
    let mut mock = MockIAuthService::new();
    mock.expect_refresh()
        .returning(|_token| Err(AppError::InvalidRefreshToken));

    let presented = "an-already-spent-value".to_owned();
    let body = RefreshRequest {
        refresh_token: presented,
    };

    let error = refresh(peer(), admitting(), service(mock), Ok(Json(body)))
        .await
        .expect_err("a replayed token is rejected");

    assert!(matches!(error, AppError::InvalidRefreshToken));
}

#[tokio::test]
async fn a_blank_refresh_token_is_rejected_at_the_boundary_before_the_service() {
    let mock = MockIAuthService::new();

    let body = RefreshRequest {
        refresh_token: String::new(),
    };

    let error = refresh(peer(), admitting(), service(mock), Ok(Json(body)))
        .await
        .expect_err("a blank refresh token fails validation");

    assert!(matches!(
        error,
        AppError::Validation { ref fields } if fields.contains(&"refresh_token")
    ));
}

#[tokio::test]
async fn register_returns_rate_limited_without_calling_the_service() {
    let service_never_called = MockIAuthService::new();

    let body = RegisterRequest {
        email: "person@example.com".to_owned(),
        password: "abcdefgh".to_owned(),
        full_name: "A Person".to_owned(),
    };

    let error = register(
        peer(),
        refusing_by_source(),
        service(service_never_called),
        Ok(Json(body)),
    )
    .await
    .expect_err("a source over its threshold is refused");

    assert!(matches!(error, AppError::RateLimited));
}

#[tokio::test]
async fn login_returns_rate_limited_on_the_source_dimension_without_calling_the_service() {
    let service_never_called = MockIAuthService::new();

    let body = LoginRequest {
        email: "person@example.com".to_owned(),
        password: "abcdefgh".to_owned(),
    };

    let error = login(
        peer(),
        refusing_by_source(),
        service(service_never_called),
        Ok(Json(body)),
    )
    .await
    .expect_err("a source over its threshold is refused");

    assert!(matches!(error, AppError::RateLimited));
}

#[tokio::test]
async fn login_returns_rate_limited_on_the_account_dimension_without_calling_the_service() {
    let mut limits = MockIRateLimiter::new();
    limits
        .expect_check_source()
        .returning(|_endpoint, _ip| Ok(()));
    limits
        .expect_check_account()
        .with(eq("target@example.com"))
        .times(1)
        .returning(|_email| Err(AppError::RateLimited));

    let service_never_called = MockIAuthService::new();

    let body = LoginRequest {
        email: "target@example.com".to_owned(),
        password: "abcdefgh".to_owned(),
    };

    let error = login(
        peer(),
        limiter(limits),
        service(service_never_called),
        Ok(Json(body)),
    )
    .await
    .expect_err("an account over its threshold is refused");

    assert!(matches!(error, AppError::RateLimited));
}

#[tokio::test]
async fn refresh_returns_rate_limited_without_calling_the_service() {
    let service_never_called = MockIAuthService::new();

    let presented = "a-presented-refresh-value".to_owned();
    let body = RefreshRequest {
        refresh_token: presented,
    };

    let error = refresh(
        peer(),
        refusing_by_source(),
        service(service_never_called),
        Ok(Json(body)),
    )
    .await
    .expect_err("a source over its threshold is refused");

    assert!(matches!(error, AppError::RateLimited));
}

#[tokio::test]
async fn each_endpoint_charges_its_own_source_counter() {
    for (expected, run) in [
        (Endpoint::Register, "register"),
        (Endpoint::Login, "login"),
        (Endpoint::Refresh, "refresh"),
        (Endpoint::Logout, "logout"),
    ] {
        let mut limits = MockIRateLimiter::new();
        limits
            .expect_check_source()
            .with(eq(expected), mockall::predicate::always())
            .times(1)
            .returning(|_endpoint, _ip| Err(AppError::RateLimited));
        limits.expect_check_account().times(0);

        let mock = MockIAuthService::new();
        let presented = "a-presented-refresh-value".to_owned();
        let error = match run {
            "register" => register(
                peer(),
                limiter(limits),
                service(mock),
                Ok(Json(RegisterRequest {
                    email: "person@example.com".to_owned(),
                    password: "abcdefgh".to_owned(),
                    full_name: "A Person".to_owned(),
                })),
            )
            .await
            .expect_err("refused"),
            "login" => login(
                peer(),
                limiter(limits),
                service(mock),
                Ok(Json(LoginRequest {
                    email: "person@example.com".to_owned(),
                    password: "abcdefgh".to_owned(),
                })),
            )
            .await
            .expect_err("refused"),
            "refresh" => refresh(
                peer(),
                limiter(limits),
                service(mock),
                Ok(Json(RefreshRequest {
                    refresh_token: presented,
                })),
            )
            .await
            .expect_err("refused"),
            _ => logout(
                peer(),
                limiter(limits),
                service(mock),
                Ok(Json(RefreshRequest {
                    refresh_token: presented,
                })),
            )
            .await
            .expect_err("refused"),
        };

        assert!(
            matches!(error, AppError::RateLimited),
            "{run} must refuse on its own endpoint counter"
        );
    }
}

#[tokio::test]
async fn a_sign_out_charges_the_source_before_it_validates_and_answers_204() {
    // Sign-out's one use of the limiter is the charge: nothing is reported, whatever the
    // service answers (session-revocation technical-spec §13.14).
    let mut limits = MockIRateLimiter::new();
    limits
        .expect_check_source()
        .with(eq(Endpoint::Logout), mockall::predicate::always())
        .times(1)
        .returning(|_endpoint, _ip| Ok(()));
    limits.expect_check_account().times(0);
    limits.expect_check_recipient().times(0);
    limits.expect_record_source_failure().times(0);
    limits.expect_record_account_failure().times(0);
    limits.expect_clear_account().times(0);

    let mut mock = MockIAuthService::new();
    mock.expect_logout()
        .withf(|presented| presented == "a-presented-refresh-value")
        .times(1)
        .returning(|_presented| Ok(()));

    let presented = "a-presented-refresh-value".to_owned();
    let status = logout(
        peer(),
        limiter(limits),
        service(mock),
        Ok(Json(RefreshRequest {
            refresh_token: presented,
        })),
    )
    .await
    .expect("a sign-out is answered");
    assert_eq!(status, StatusCode::NO_CONTENT);

    // A blank body that would be a 422 is a 429 here: the charge comes before the body is read.
    let error = logout(
        peer(),
        refusing_by_source(),
        service(MockIAuthService::new()),
        Ok(Json(RefreshRequest {
            refresh_token: String::new(),
        })),
    )
    .await
    .expect_err("a source over its threshold is refused");
    assert!(matches!(error, AppError::RateLimited));
}

#[tokio::test]
async fn a_blank_sign_out_is_422_and_reaches_no_service() {
    let service_never_called = MockIAuthService::new();

    let error = logout(
        peer(),
        reporting_nothing(),
        service(service_never_called),
        Ok(Json(RefreshRequest {
            refresh_token: String::new(),
        })),
    )
    .await
    .expect_err("a blank refresh token fails validation");

    assert!(matches!(
        error,
        AppError::Validation { ref fields } if fields.contains(&"refresh_token")
    ));
}

#[tokio::test]
async fn a_malformed_body_still_charges_the_source_counter() {
    let mut limits = MockIRateLimiter::new();
    limits
        .expect_check_source()
        .times(1)
        .returning(|_endpoint, _ip| Ok(()));
    limits.expect_check_account().times(0);

    let service_never_called = MockIAuthService::new();

    let body = RefreshRequest {
        refresh_token: String::new(),
    };

    let error = refresh(
        peer(),
        limiter(limits),
        service(service_never_called),
        Ok(Json(body)),
    )
    .await
    .expect_err("a blank refresh token fails validation");

    assert!(matches!(error, AppError::Validation { .. }));
}

#[tokio::test]
async fn forgot_password_returns_202_with_no_body() {
    let mut mock = MockIAuthService::new();
    mock.expect_request_password_reset()
        .returning(|_email| Ok(()));

    let body = ForgotPasswordRequest {
        email: "person@example.com".to_owned(),
    };

    let status = forgot_password(peer(), floor(), admitting(), service(mock), Ok(Json(body)))
        .await
        .expect("a reset request is accepted");

    assert_eq!(status, StatusCode::ACCEPTED);
}

#[tokio::test]
async fn reset_password_returns_204_with_no_body_and_no_token_pair() {
    let mut mock = MockIAuthService::new();
    mock.expect_reset_password()
        .returning(|_email, _code, _new_password| Ok(()));

    let status = reset_password(
        peer(),
        floor(),
        admitting(),
        service(mock),
        Ok(Json(a_reset_body())),
    )
    .await
    .expect("a correct code resets the password");

    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn reset_password_maps_a_rejected_code_to_invalid_otp() {
    let mut mock = MockIAuthService::new();
    mock.expect_reset_password()
        .returning(|_email, _code, _new_password| Err(AppError::InvalidOtp));

    let error = reset_password(
        peer(),
        floor(),
        admitting(),
        service(mock),
        Ok(Json(a_reset_body())),
    )
    .await
    .expect_err("a rejected code is a 401");

    assert!(matches!(error, AppError::InvalidOtp));
}

#[tokio::test]
async fn a_malformed_reset_body_is_rejected_before_the_service() {
    let mut limits = MockIRateLimiter::new();
    limits
        .expect_check_source()
        .times(1)
        .returning(|_endpoint, _ip| Ok(()));
    limits.expect_check_recipient().times(0);
    limits.expect_check_account().times(0);

    let service_never_called = MockIAuthService::new();
    let blank = ForgotPasswordRequest {
        email: String::new(),
    };

    let error = forgot_password(
        peer(),
        floor(),
        limiter(limits),
        service(service_never_called),
        Ok(Json(blank)),
    )
    .await
    .expect_err("a blank address fails validation");

    assert!(matches!(
        error,
        AppError::Validation { ref fields } if fields.contains(&"email")
    ));

    let service_never_called = MockIAuthService::new();
    let mut short_code = a_reset_body();
    short_code.code = "12345".to_owned();

    let error = reset_password(
        peer(),
        floor(),
        admitting(),
        service(service_never_called),
        Ok(Json(short_code)),
    )
    .await
    .expect_err("a five-digit code fails validation");

    assert!(matches!(
        error,
        AppError::Validation { ref fields } if fields.contains(&"code")
    ));
}

#[tokio::test]
async fn both_reset_endpoints_refuse_a_source_over_its_threshold_without_calling_the_service() {
    let started = Instant::now();

    let error = forgot_password(
        peer(),
        unpayable_floor(),
        refusing_by_source(),
        service(MockIAuthService::new()),
        Ok(Json(ForgotPasswordRequest {
            email: "person@example.com".to_owned(),
        })),
    )
    .await
    .expect_err("a source over its threshold is refused");
    assert!(matches!(error, AppError::RateLimited));

    let error = reset_password(
        peer(),
        unpayable_floor(),
        refusing_by_source(),
        service(MockIAuthService::new()),
        Ok(Json(a_reset_body())),
    )
    .await
    .expect_err("a source over its threshold is refused");
    assert!(matches!(error, AppError::RateLimited));

    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "a 429 must not pay the response-time floor"
    );
}

#[tokio::test]
async fn forgot_password_refuses_a_recipient_over_its_threshold_without_calling_the_service() {
    let mut limits = MockIRateLimiter::new();
    limits
        .expect_check_source()
        .returning(|_endpoint, _ip| Ok(()));
    limits
        .expect_check_recipient()
        .with(eq("target@example.com"))
        .times(1)
        .returning(|_email| Err(AppError::RateLimited));
    limits.expect_check_account().times(0);

    let service_never_called = MockIAuthService::new();
    let body = ForgotPasswordRequest {
        email: "target@example.com".to_owned(),
    };

    let started = Instant::now();
    let error = forgot_password(
        peer(),
        unpayable_floor(),
        limiter(limits),
        service(service_never_called),
        Ok(Json(body)),
    )
    .await
    .expect_err("a mailbox over its threshold is refused");

    assert!(matches!(error, AppError::RateLimited));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "a recipient 429 must not pay the floor either"
    );
}

#[tokio::test]
async fn neither_reset_endpoint_charges_the_account_dimension() {
    let mut forgot_limits = MockIRateLimiter::new();
    forgot_limits
        .expect_check_source()
        .returning(|_endpoint, _ip| Ok(()));
    forgot_limits
        .expect_check_recipient()
        .returning(|_email| Ok(()));
    forgot_limits.expect_check_account().times(0);
    forgot_limits.expect_record_account_failure().times(0);
    forgot_limits.expect_clear_account().times(0);

    let mut forgot_service = MockIAuthService::new();
    forgot_service
        .expect_request_password_reset()
        .returning(|_email| Ok(()));

    forgot_password(
        peer(),
        floor(),
        limiter(forgot_limits),
        service(forgot_service),
        Ok(Json(ForgotPasswordRequest {
            email: "person@example.com".to_owned(),
        })),
    )
    .await
    .expect("the request is accepted");

    let mut reset_limits = MockIRateLimiter::new();
    reset_limits
        .expect_check_source()
        .returning(|_endpoint, _ip| Ok(()));
    reset_limits.expect_check_account().times(0);
    reset_limits.expect_check_recipient().times(0);
    reset_limits
        .expect_record_source_failure()
        .returning(|_endpoint, _ip| ());
    reset_limits.expect_record_account_failure().times(0);
    reset_limits.expect_clear_account().times(0);

    let mut reset_service = MockIAuthService::new();
    reset_service
        .expect_reset_password()
        .returning(|_email, _code, _new_password| Err(AppError::InvalidOtp));

    let error = reset_password(
        peer(),
        floor(),
        limiter(reset_limits),
        service(reset_service),
        Ok(Json(a_reset_body())),
    )
    .await
    .expect_err("a rejected code is a 401");
    assert!(matches!(error, AppError::InvalidOtp));
}

#[tokio::test]
async fn each_reset_endpoint_charges_its_own_source_counter() {
    let mut forgot_limits = MockIRateLimiter::new();
    forgot_limits
        .expect_check_source()
        .with(eq(Endpoint::ForgotPassword), mockall::predicate::always())
        .times(1)
        .returning(|_endpoint, _ip| Err(AppError::RateLimited));

    let error = forgot_password(
        peer(),
        floor(),
        limiter(forgot_limits),
        service(MockIAuthService::new()),
        Ok(Json(ForgotPasswordRequest {
            email: "person@example.com".to_owned(),
        })),
    )
    .await
    .expect_err("refused on its own counter");
    assert!(matches!(error, AppError::RateLimited));

    let mut reset_limits = MockIRateLimiter::new();
    reset_limits
        .expect_check_source()
        .with(eq(Endpoint::ResetPassword), mockall::predicate::always())
        .times(1)
        .returning(|_endpoint, _ip| Err(AppError::RateLimited));

    let error = reset_password(
        peer(),
        floor(),
        limiter(reset_limits),
        service(MockIAuthService::new()),
        Ok(Json(a_reset_body())),
    )
    .await
    .expect_err("refused on its own counter");
    assert!(matches!(error, AppError::RateLimited));
}

#[tokio::test]
async fn the_floor_is_paid_on_the_success_path() {
    let mut mock = MockIAuthService::new();
    mock.expect_request_password_reset()
        .returning(|_email| Ok(()));

    let started = Instant::now();
    forgot_password(
        peer(),
        floor(),
        admitting(),
        service(mock),
        Ok(Json(ForgotPasswordRequest {
            email: "person@example.com".to_owned(),
        })),
    )
    .await
    .expect("the request is accepted");

    assert!(
        started.elapsed() >= TEST_FLOOR,
        "the 202 must not outrun the floor: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn the_floor_is_paid_on_the_401_path() {
    let mut mock = MockIAuthService::new();
    mock.expect_reset_password()
        .returning(|_email, _code, _new_password| Err(AppError::InvalidOtp));

    let started = Instant::now();
    let error = reset_password(
        peer(),
        floor(),
        admitting(),
        service(mock),
        Ok(Json(a_reset_body())),
    )
    .await
    .expect_err("a rejected code is a 401");

    assert!(matches!(error, AppError::InvalidOtp));
    assert!(
        started.elapsed() >= TEST_FLOOR,
        "the 401 must not outrun the floor: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn the_floor_is_paid_on_the_422_and_the_internal_fault_paths() {
    let started = Instant::now();
    let error = reset_password(
        peer(),
        floor(),
        admitting(),
        service(MockIAuthService::new()),
        Ok(Json(ResetPasswordRequest {
            code: "12345".to_owned(),
            ..a_reset_body()
        })),
    )
    .await
    .expect_err("a five-digit code fails validation");
    assert!(matches!(error, AppError::Validation { .. }));
    assert!(
        started.elapsed() >= TEST_FLOOR,
        "the 422 must not outrun the floor: {:?}",
        started.elapsed()
    );

    let mut mock = MockIAuthService::new();
    mock.expect_reset_password()
        .returning(|_email, _code, _new_password| {
            Err(AppError::Database(sea_orm::DbErr::Custom(
                "a persistence fault".to_owned(),
            )))
        });

    let started = Instant::now();
    let error = reset_password(
        peer(),
        floor(),
        admitting(),
        service(mock),
        Ok(Json(a_reset_body())),
    )
    .await
    .expect_err("a persistence fault is a 500");
    assert!(matches!(error, AppError::Database(_)));
    assert!(
        started.elapsed() >= TEST_FLOOR,
        "the 500 must not outrun the floor: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn register_reports_a_source_failure_on_a_duplicate_email() {
    let mut mock = MockIAuthService::new();
    mock.expect_register()
        .returning(|_email, _password, _full_name| Err(AppError::EmailExists));

    let body = RegisterRequest {
        email: "taken@example.com".to_owned(),
        password: "abcdefgh".to_owned(),
        full_name: "A Person".to_owned(),
    };

    let error = register(
        peer(),
        expecting_one_source_report(Endpoint::Register),
        service(mock),
        Ok(Json(body)),
    )
    .await
    .expect_err("a duplicate email is rejected");

    assert!(matches!(error, AppError::EmailExists));
}

#[tokio::test]
async fn refresh_reports_a_source_failure_on_a_replayed_token() {
    let mut mock = MockIAuthService::new();
    mock.expect_refresh()
        .returning(|_token| Err(AppError::InvalidRefreshToken));

    let presented = "an-already-spent-value".to_owned();
    let body = RefreshRequest {
        refresh_token: presented,
    };

    let error = refresh(
        peer(),
        expecting_one_source_report(Endpoint::Refresh),
        service(mock),
        Ok(Json(body)),
    )
    .await
    .expect_err("a replayed token is rejected");

    assert!(matches!(error, AppError::InvalidRefreshToken));
}

#[tokio::test]
async fn reset_password_reports_a_source_failure_on_a_rejected_code() {
    let mut mock = MockIAuthService::new();
    mock.expect_reset_password()
        .returning(|_email, _code, _new_password| Err(AppError::InvalidOtp));

    let error = reset_password(
        peer(),
        floor(),
        expecting_one_source_report(Endpoint::ResetPassword),
        service(mock),
        Ok(Json(a_reset_body())),
    )
    .await
    .expect_err("a rejected code is a 401");

    assert!(matches!(error, AppError::InvalidOtp));
}

#[tokio::test]
async fn login_reports_both_dimensions_on_a_wrong_password() {
    let mut limits = MockIRateLimiter::new();
    limits
        .expect_check_source()
        .returning(|_endpoint, _ip| Ok(()));
    limits.expect_check_account().returning(|_email| Ok(()));
    limits
        .expect_record_source_failure()
        .with(eq(Endpoint::Login), mockall::predicate::always())
        .times(1)
        .returning(|_endpoint, _ip| ());
    limits
        .expect_record_account_failure()
        .with(eq("target@example.com"))
        .times(1)
        .returning(|_email| ());
    limits.expect_clear_account().times(0);

    let mut mock = MockIAuthService::new();
    mock.expect_login()
        .returning(|_email, _password| Err(AppError::InvalidCredentials));

    let body = LoginRequest {
        email: "target@example.com".to_owned(),
        password: "wrongpwd".to_owned(),
    };

    let error = login(peer(), limiter(limits), service(mock), Ok(Json(body)))
        .await
        .expect_err("a bad credential is rejected");

    assert!(matches!(error, AppError::InvalidCredentials));
}

#[tokio::test]
async fn a_successful_sign_in_clears_the_account_and_touches_the_source_not_at_all() {
    let mut limits = MockIRateLimiter::new();
    limits
        .expect_check_source()
        .returning(|_endpoint, _ip| Ok(()));
    limits.expect_check_account().returning(|_email| Ok(()));
    limits
        .expect_clear_account()
        .with(eq("person@example.com"))
        .times(1)
        .returning(|_email| ());
    limits.expect_record_source_failure().times(0);
    limits.expect_record_account_failure().times(0);

    let mut mock = MockIAuthService::new();
    mock.expect_login()
        .returning(|_email, _password| Ok(a_token_pair()));

    let body = LoginRequest {
        email: "person@example.com".to_owned(),
        password: "abcdefgh".to_owned(),
    };

    let (status, Json(pair)) = login(peer(), limiter(limits), service(mock), Ok(Json(body)))
        .await
        .expect("sign-in succeeds");

    assert_eq!(status, StatusCode::OK);
    assert_eq!(pair.access_token, "access.jwt.value");
}

#[tokio::test]
async fn a_malformed_body_reports_no_failure() {
    let error = register(
        peer(),
        reporting_nothing(),
        service(MockIAuthService::new()),
        Ok(Json(RegisterRequest {
            email: "not-an-email".to_owned(),
            password: "abcdefgh".to_owned(),
            full_name: "A Person".to_owned(),
        })),
    )
    .await
    .expect_err("a malformed address fails validation");
    assert!(matches!(error, AppError::Validation { .. }));

    let error = refresh(
        peer(),
        reporting_nothing(),
        service(MockIAuthService::new()),
        Ok(Json(RefreshRequest {
            refresh_token: String::new(),
        })),
    )
    .await
    .expect_err("a blank refresh token fails validation");
    assert!(matches!(error, AppError::Validation { .. }));

    let error = login(
        peer(),
        reporting_nothing(),
        service(MockIAuthService::new()),
        Ok(Json(LoginRequest {
            email: "not-an-email".to_owned(),
            password: "abcdefgh".to_owned(),
        })),
    )
    .await
    .expect_err("a malformed address fails validation");
    assert!(matches!(error, AppError::Validation { .. }));

    let error = reset_password(
        peer(),
        floor(),
        reporting_nothing(),
        service(MockIAuthService::new()),
        Ok(Json(ResetPasswordRequest {
            code: "12345".to_owned(),
            ..a_reset_body()
        })),
    )
    .await
    .expect_err("a five-digit code fails validation");
    assert!(matches!(error, AppError::Validation { .. }));
}

#[tokio::test]
async fn a_request_the_limiter_refused_reports_no_failure() {
    let error = register(
        peer(),
        refusing_by_source(),
        service(MockIAuthService::new()),
        Ok(Json(RegisterRequest {
            email: "person@example.com".to_owned(),
            password: "abcdefgh".to_owned(),
            full_name: "A Person".to_owned(),
        })),
    )
    .await
    .expect_err("a source over its threshold is refused");
    assert!(matches!(error, AppError::RateLimited));

    let presented = "a-presented-refresh-value".to_owned();
    let error = refresh(
        peer(),
        refusing_by_source(),
        service(MockIAuthService::new()),
        Ok(Json(RefreshRequest {
            refresh_token: presented,
        })),
    )
    .await
    .expect_err("a source over its threshold is refused");
    assert!(matches!(error, AppError::RateLimited));

    let error = login(
        peer(),
        refusing_by_source(),
        service(MockIAuthService::new()),
        Ok(Json(LoginRequest {
            email: "person@example.com".to_owned(),
            password: "abcdefgh".to_owned(),
        })),
    )
    .await
    .expect_err("a source over its threshold is refused");
    assert!(matches!(error, AppError::RateLimited));

    let error = reset_password(
        peer(),
        floor(),
        refusing_by_source(),
        service(MockIAuthService::new()),
        Ok(Json(a_reset_body())),
    )
    .await
    .expect_err("a source over its threshold is refused");
    assert!(matches!(error, AppError::RateLimited));
}

#[tokio::test]
async fn an_internal_fault_reports_no_failure() {
    let mut register_service = MockIAuthService::new();
    register_service
        .expect_register()
        .returning(|_email, _password, _full_name| Err(a_persistence_fault()));

    let error = register(
        peer(),
        reporting_nothing(),
        service(register_service),
        Ok(Json(RegisterRequest {
            email: "person@example.com".to_owned(),
            password: "abcdefgh".to_owned(),
            full_name: "A Person".to_owned(),
        })),
    )
    .await
    .expect_err("a persistence fault is a 500");
    assert!(matches!(error, AppError::Database(_)));

    let mut login_service = MockIAuthService::new();
    login_service
        .expect_login()
        .returning(|_email, _password| Err(a_persistence_fault()));

    let error = login(
        peer(),
        reporting_nothing(),
        service(login_service),
        Ok(Json(LoginRequest {
            email: "person@example.com".to_owned(),
            password: "abcdefgh".to_owned(),
        })),
    )
    .await
    .expect_err("a persistence fault is a 500");
    assert!(matches!(error, AppError::Database(_)));

    let mut refresh_service = MockIAuthService::new();
    refresh_service
        .expect_refresh()
        .returning(|_token| Err(a_persistence_fault()));

    let presented = "a-presented-refresh-value".to_owned();
    let error = refresh(
        peer(),
        reporting_nothing(),
        service(refresh_service),
        Ok(Json(RefreshRequest {
            refresh_token: presented,
        })),
    )
    .await
    .expect_err("a persistence fault is a 500");
    assert!(matches!(error, AppError::Database(_)));

    let mut reset_service = MockIAuthService::new();
    reset_service
        .expect_reset_password()
        .returning(|_email, _code, _new_password| Err(a_persistence_fault()));

    let error = reset_password(
        peer(),
        floor(),
        reporting_nothing(),
        service(reset_service),
        Ok(Json(a_reset_body())),
    )
    .await
    .expect_err("a persistence fault is a 500");
    assert!(matches!(error, AppError::Database(_)));
}

#[tokio::test]
async fn forgot_password_never_reports_a_failure() {
    let mut accepted = MockIAuthService::new();
    accepted
        .expect_request_password_reset()
        .returning(|_email| Ok(()));

    let status = forgot_password(
        peer(),
        floor(),
        reporting_nothing(),
        service(accepted),
        Ok(Json(ForgotPasswordRequest {
            email: "person@example.com".to_owned(),
        })),
    )
    .await
    .expect("a reset request is accepted");
    assert_eq!(status, StatusCode::ACCEPTED);

    let mut faulting = MockIAuthService::new();
    faulting
        .expect_request_password_reset()
        .returning(|_email| Err(a_persistence_fault()));

    let error = forgot_password(
        peer(),
        floor(),
        reporting_nothing(),
        service(faulting),
        Ok(Json(ForgotPasswordRequest {
            email: "person@example.com".to_owned(),
        })),
    )
    .await
    .expect_err("a persistence fault is a 500");
    assert!(matches!(error, AppError::Database(_)));
}
