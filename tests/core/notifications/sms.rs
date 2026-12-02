use std::sync::Arc;

use super::*;

#[tokio::test]
async fn the_sms_sender_is_mockable_and_carries_a_validated_number() {
    let mut sms = MockISmsSender::new();
    sms.expect_send_password_changed()
        .withf(|to| to.as_str() == "+15550100")
        .times(1)
        .returning(|_to| Ok(()));

    let to = PhoneNumber::parse("+15550100").expect("a valid E.164 number");
    let sent = sms.send_password_changed(&to).await;

    assert!(
        sent.is_ok(),
        "the mocked send accepts the notice's only datum: {sent:?}"
    );
}

#[test]
fn the_sms_seam_cannot_be_handed_an_unvalidated_number() {
    for unvalidated in ["(555) 010-0100", "07700 900123", "555-010-0100", "", "+"] {
        assert!(
            PhoneNumber::parse(unvalidated).is_err(),
            "{unvalidated:?} would have to pass validation before it could reach the seam"
        );
    }
}

#[tokio::test]
async fn the_sms_seam_is_callable_through_an_arc_dyn_and_refuses_with_a_value() {
    let mut refusing = MockISmsSender::new();
    refusing
        .expect_send_password_changed()
        .times(1)
        .returning(|_to| Err(AppError::Notify { channel: "sms" }));

    let sender: Arc<dyn ISmsSender> = Arc::new(refusing);
    let to = PhoneNumber::parse("+447700900123").expect("a valid E.164 number");
    let refused = sender.send_password_changed(&to).await;

    assert!(
        matches!(refused, Err(AppError::Notify { channel: "sms" })),
        "a refused send returns the typed error a caller would log: {refused:?}"
    );
}
