use super::*;
use crate::core::settings::config::SmtpTls;

/// A subject that appears in no message module, so a rejection test cannot pass because
/// something else supplied the text.
const SUBJECT: &str = "Envelope subject";

/// The recipient for the well-formed cases. Attacker-influenced in production; the
/// injection attempts are exercised by `password_reset`'s own tests against the function
/// that calls this one.
const RECIPIENT: &str = "person@example.com";

/// Body text that is not any real message's, for the same reason as `SUBJECT`. No
/// trailing newline: lettre rewrites line endings to the CRLF the wire format requires,
/// so a `\n` here would not be the `\n` that comes out.
const BODY: &str = "Envelope body.";

/// A sender identity that appears in no template, so a `From` assertion cannot pass off
/// a hard-coded string as configuration.
fn smtp_settings() -> SmtpSettings {
    SmtpSettings {
        host: "localhost".to_owned(),
        port: 1025,
        username: String::new(),
        password: String::new(),
        from_address: "reset@sender.example".to_owned(),
        from_name: "Reset Robot".to_owned(),
        tls: SmtpTls::None,
    }
}

/// Assert the two properties every rejection has to have, together: the channel-only
/// value (technical-spec §14) and the absence of anything the caller must not log.
fn assert_channel_only_and_leaks_nothing(rejected: &AppError, secrets: &[&str]) {
    assert!(
        matches!(rejected, AppError::Notify { channel: "email" }),
        "a refused mail is one channel-only value, not a database error: {rejected:?}"
    );

    let rendered = format!("{rejected} {:?}", rejected.source_chain());
    for secret in secrets {
        assert!(
            !rendered.contains(secret),
            "a rejection leaked {secret} into the value the caller logs: {rendered}"
        );
    }
}

#[test]
fn a_well_formed_envelope_assembles() {
    let message = build(&smtp_settings(), RECIPIENT, SUBJECT, BODY.to_owned())
        .expect("a well-formed sender, recipient, subject and body assemble a message");

    let rendered = String::from_utf8(message.formatted()).expect("the message is UTF-8");
    let (headers, body) = rendered
        .split_once("\r\n\r\n")
        .expect("a serialised message separates its headers from its body");

    assert!(
        headers.contains("<reset@sender.example>"),
        "the From address comes from configuration, not from this module: {headers}"
    );
    assert!(
        headers.contains("Subject: Envelope subject"),
        "the caller's subject is the one that is sent: {headers}"
    );
    assert!(
        headers.contains("Content-Type: text/plain"),
        "plain text, no multipart alternative (technical-spec §7): {headers}"
    );
    assert_eq!(
        body.trim_end_matches("\r\n"),
        BODY,
        "the caller's body is the one that is sent, altered only by the CRLF line \
         endings the wire format requires: {rendered}"
    );
}

#[test]
fn a_from_address_that_will_not_parse_is_a_notify_error() {
    let mut settings = smtp_settings();
    settings.from_address = "not-an-address".to_owned();

    let rejected = build(&settings, RECIPIENT, SUBJECT, BODY.to_owned())
        .expect_err("a sender the library will not parse cannot produce a message");

    assert_channel_only_and_leaks_nothing(&rejected, &["not-an-address", RECIPIENT, BODY]);
}

#[test]
fn a_recipient_that_will_not_parse_is_a_notify_error() {
    for injection in [
        "person@example.com\r\nBcc: attacker@example.invalid",
        "person@example.com\nSubject: not the real subject",
        "not-an-address",
    ] {
        let rejected = build(&smtp_settings(), injection, SUBJECT, BODY.to_owned())
            .expect_err("a recipient the library will not parse cannot produce a message");

        assert_channel_only_and_leaks_nothing(
            &rejected,
            &[injection, "attacker@example.invalid", BODY],
        );
    }
}

#[test]
fn a_message_the_library_refuses_is_a_notify_error() {
    let rejected = message_rejected();

    assert_channel_only_and_leaks_nothing(&rejected, &[RECIPIENT, BODY, "sender.example"]);
}
