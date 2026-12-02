use sea_orm::{DbErr, RuntimeErr};

use super::*;

#[tokio::test]
async fn the_email_sender_is_mockable_and_carries_the_message_data() {
    let mut mail = MockIEmailSender::new();
    mail.expect_send_password_reset()
        .withf(|to, code, ttl, max_attempts| {
            to == "person@example.com"
                && code == "123456"
                && *ttl == Duration::from_secs(900)
                && *max_attempts == 5
        })
        .returning(|_to, _code, _ttl, _max_attempts| Ok(()));

    let sent = mail
        .send_password_reset("person@example.com", "123456", Duration::from_secs(900), 5)
        .await;

    assert!(
        sent.is_ok(),
        "the mocked send accepts the reset message's data: {sent:?}"
    );
}

#[tokio::test]
async fn a_refused_send_is_an_app_error_and_not_a_panic() {
    let mut mail = MockIEmailSender::new();
    mail.expect_send_password_reset()
        .returning(|_to, _code, _ttl, _max_attempts| {
            Err(AppError::Database(DbErr::Conn(RuntimeErr::Internal(
                "the relay refused the message".to_owned(),
            ))))
        });

    let sent = mail
        .send_password_reset("person@example.com", "654321", Duration::from_secs(900), 5)
        .await;

    assert!(
        matches!(sent, Err(AppError::Database(_))),
        "a refused send returns the typed error the caller logs: {sent:?}"
    );
}

#[tokio::test]
async fn the_password_changed_notice_carries_the_address_and_nothing_else() {
    let mut mail = MockIEmailSender::new();
    mail.expect_send_password_changed()
        .withf(|to| to == "person@example.com")
        .times(1)
        .returning(|_to| Ok(()));
    mail.expect_send_password_reset().times(0);

    let sent = mail.send_password_changed("person@example.com").await;

    assert!(
        sent.is_ok(),
        "the mocked send accepts the notice's only datum: {sent:?}"
    );
}
