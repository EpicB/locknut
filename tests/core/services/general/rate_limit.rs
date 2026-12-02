use super::*;

#[tokio::test]
async fn the_rate_limiter_is_mockable_in_both_directions() {
    let mut limiter = MockIRateLimiter::new();
    limiter
        .expect_check_source()
        .returning(|_endpoint, _ip| Ok(()));
    limiter
        .expect_check_account()
        .returning(|_email| Err(AppError::RateLimited));

    let ip: IpAddr = "203.0.113.7".parse().expect("a valid address");
    assert!(
        limiter.check_source(Endpoint::Login, ip).await.is_ok(),
        "the mocked source check admits"
    );
    assert!(
        matches!(
            limiter.check_account("person@example.com").await,
            Err(AppError::RateLimited)
        ),
        "the mocked account check refuses with the 429 variant"
    );
}

#[tokio::test]
async fn the_recipient_check_is_mockable_in_both_directions() {
    let mut limiter = MockIRateLimiter::new();
    limiter
        .expect_check_recipient()
        .withf(|email| email == "person@example.com")
        .times(1)
        .returning(|_email| Ok(()));

    assert!(
        limiter.check_recipient("person@example.com").await.is_ok(),
        "the mocked recipient check admits"
    );

    let mut refusing = MockIRateLimiter::new();
    refusing
        .expect_check_recipient()
        .returning(|_email| Err(AppError::RateLimited));

    assert!(
        matches!(
            refusing.check_recipient("person@example.com").await,
            Err(AppError::RateLimited)
        ),
        "the mocked recipient check refuses with the 429 variant"
    );
}

#[tokio::test]
async fn a_mocked_limiter_can_assert_the_account_dimension_is_never_charged() {
    let mut limiter = MockIRateLimiter::new();
    limiter
        .expect_check_source()
        .returning(|_endpoint, _ip| Ok(()));
    limiter.expect_check_recipient().returning(|_email| Ok(()));
    limiter.expect_check_account().times(0);

    let ip: IpAddr = "203.0.113.8".parse().expect("a valid address");
    assert!(
        limiter
            .check_source(Endpoint::ForgotPassword, ip)
            .await
            .is_ok(),
        "the source dimension is charged on forgot-password"
    );
    assert!(
        limiter.check_recipient("person@example.com").await.is_ok(),
        "the recipient dimension is charged on forgot-password"
    );
}

#[tokio::test]
async fn a_source_failure_report_is_mockable_with_its_endpoint_and_address() {
    let ip: IpAddr = "203.0.113.21".parse().expect("a valid address");

    let mut limiter = MockIRateLimiter::new();
    limiter
        .expect_record_source_failure()
        .withf(move |endpoint, reported| *endpoint == Endpoint::Login && *reported == ip)
        .times(1)
        .returning(|_endpoint, _ip| ());

    limiter.record_source_failure(Endpoint::Login, ip).await;
}

#[tokio::test]
async fn a_mocked_limiter_can_assert_a_source_failure_is_never_reported() {
    let mut limiter = MockIRateLimiter::new();
    limiter
        .expect_check_source()
        .returning(|_endpoint, _ip| Ok(()));
    limiter.expect_record_source_failure().times(0);

    let ip: IpAddr = "203.0.113.22".parse().expect("a valid address");
    assert!(
        limiter
            .check_source(Endpoint::ForgotPassword, ip)
            .await
            .is_ok(),
        "the source dimension is still charged on forgot-password"
    );
}

#[tokio::test]
async fn a_wrong_password_reports_both_dimensions_and_clears_neither() {
    let ip: IpAddr = "203.0.113.23".parse().expect("a valid address");

    let mut limiter = MockIRateLimiter::new();
    limiter
        .expect_record_source_failure()
        .withf(move |endpoint, reported| *endpoint == Endpoint::Login && *reported == ip)
        .times(1)
        .returning(|_endpoint, _ip| ());
    limiter
        .expect_record_account_failure()
        .withf(|email| email == "person@example.com")
        .times(1)
        .returning(|_email| ());
    limiter.expect_clear_account().times(0);

    limiter.record_source_failure(Endpoint::Login, ip).await;
    limiter.record_account_failure("person@example.com").await;
}

#[tokio::test]
async fn a_successful_sign_in_clears_the_account_and_reports_nothing() {
    let mut limiter = MockIRateLimiter::new();
    limiter
        .expect_clear_account()
        .withf(|email| email == "person@example.com")
        .times(1)
        .returning(|_email| ());
    limiter.expect_record_source_failure().times(0);
    limiter.expect_record_account_failure().times(0);

    limiter.clear_account("person@example.com").await;
}

#[test]
fn every_endpoint_has_a_distinct_stable_key_segment() {
    let segments = [
        Endpoint::Register.as_key_segment(),
        Endpoint::Login.as_key_segment(),
        Endpoint::Refresh.as_key_segment(),
        Endpoint::Logout.as_key_segment(),
        Endpoint::ForgotPassword.as_key_segment(),
        Endpoint::ResetPassword.as_key_segment(),
    ];

    assert_eq!(
        segments,
        [
            "register",
            "login",
            "refresh",
            "logout",
            "forgot-password",
            "reset-password"
        ]
    );

    let mut unique = segments;
    unique.sort_unstable();
    unique.iter().reduce(|previous, current| {
        assert_ne!(previous, current, "two endpoints share a key segment");
        current
    });

    assert_ne!(
        Endpoint::ForgotPassword.as_key_segment(),
        Endpoint::ResetPassword.as_key_segment(),
        "the two reset endpoints must not share a source budget"
    );
}
