use super::*;

/// A password that appears nowhere else, so a leak assertion cannot pass by luck.
/// Kept short — the pre-commit secret scan trips on a keyword-keyed quoted value of ten
/// or more characters, and a test fixture is not worth loosening that pattern for.
const SENTINEL_PASSWORD: &str = "mailpw";

/// An `SmtpSettings` mirroring the committed dev defaults (`config.rs::valid_settings`).
/// Every test varies only `tls` and `password`, so a failure names the thing under test.
fn smtp_settings(tls: SmtpTls, password: &str) -> SmtpSettings {
    SmtpSettings {
        host: "localhost".to_owned(),
        port: 1025,
        username: String::new(),
        password: password.to_owned(),
        from_address: "no-reply@example.com".to_owned(),
        from_name: "rust-backend".to_owned(),
        tls,
    }
}

#[test]
fn build_succeeds_from_a_valid_plaintext_config() {
    let settings = smtp_settings(SmtpTls::None, "");

    let result = MailTransport::build(&settings);

    assert!(
        result.is_ok(),
        "the dev/plaintext (tls = none) path is infallible and must build: {result:?}"
    );
}

/// The recipient the seam tests hand over, and the one they then assert appears in no
/// error a caller would log.
const RECIPIENT: &str = "person@example.com";

/// A transport pointed at a port nothing listens on.
fn unreachable_transport() -> MailTransport {
    let mut settings = smtp_settings(SmtpTls::None, "");
    settings.host = "127.0.0.1".to_owned();
    settings.port = 1;

    MailTransport::build(&settings).expect("a plaintext config builds")
}

#[tokio::test]
async fn a_recipient_the_envelope_refuses_is_one_channel_only_failure() {
    let transport = unreachable_transport();
    let injection = "person@example.com\r\nBcc: attacker@example.invalid";

    let refused = transport
        .send_password_changed(injection)
        .await
        .expect_err("a recipient carrying a line break must not produce a message");

    assert!(
        matches!(refused, AppError::Notify { channel: "email" }),
        "every way this seam fails is one channel-only value (§14): {refused:?}"
    );

    let rendered = format!("{refused} {:?}", refused.source_chain());
    for secret in [injection, "attacker@example.invalid"] {
        assert!(
            !rendered.contains(secret),
            "a refused send leaked {secret} into the value the caller logs: {rendered}"
        );
    }
}

#[tokio::test]
async fn a_refused_relay_is_the_same_failure_for_both_messages() {
    let transport = unreachable_transport();

    let changed = transport
        .send_password_changed(RECIPIENT)
        .await
        .expect_err("nothing is listening on 127.0.0.1:1");
    let reset = transport
        .send_password_reset(RECIPIENT, "123456", Duration::from_secs(600), 5)
        .await
        .expect_err("nothing is listening on 127.0.0.1:1");

    for (label, refused) in [("password changed", &changed), ("password reset", &reset)] {
        assert!(
            matches!(refused, AppError::Notify { channel: "email" }),
            "a refused relay is the email channel's failure, not a database one \
             ({label}): {refused:?}"
        );
        assert!(
            refused.source_chain().is_none(),
            "a refused relay must reach the caller with nothing beneath it ({label}): {:?}",
            refused.source_chain()
        );
    }

    assert_eq!(
        changed.to_string(),
        reset.to_string(),
        "both messages go through one transport and one classifier, so one unreachable \
         relay is one failure"
    );

    let rendered = format!("{changed} {:?}", changed.source_chain());
    assert!(
        !rendered.contains(RECIPIENT),
        "a refused relay leaked the recipient into the value the caller logs — an SMTP \
         rejection quotes the envelope back, which is why the library's text is withheld \
         (security.md §2): {rendered}"
    );
}

#[test]
fn debug_of_the_transport_carries_no_password() {
    let settings = smtp_settings(SmtpTls::None, SENTINEL_PASSWORD);
    let transport = MailTransport::build(&settings).expect("a plaintext config builds");

    let rendered = format!("{transport:?}");

    assert!(
        !rendered.contains(SENTINEL_PASSWORD),
        "the SMTP password reached the transport's Debug — the hand-written impl was \
         replaced with a derive through lettre's transport: {rendered}"
    );
}

#[test]
fn debug_of_the_settings_carries_no_password() {
    let settings = smtp_settings(SmtpTls::None, SENTINEL_PASSWORD);

    let rendered = format!("{settings:?}");

    assert!(
        !rendered.contains(SENTINEL_PASSWORD),
        "the SMTP password reached the settings' Debug: {rendered}"
    );
}
