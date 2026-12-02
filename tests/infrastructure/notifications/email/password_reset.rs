use super::*;
use crate::core::settings::config::SmtpTls;

/// A six-digit code with no repeated run and no overlap with any number the template
/// itself produces, so "appears exactly once" cannot pass or fail by coincidence.
const CODE: &str = "246813";

/// The recipient for the well-formed cases. Attacker-influenced in production; the
/// injection attempts live in their own test below.
const RECIPIENT: &str = "person@example.com";

/// A sender identity that appears nowhere in the template, so a `From` assertion cannot
/// pass off a hard-coded string as configuration.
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

/// Build the message every test starts from: 15 minutes, five attempts — the committed
/// defaults.
fn built() -> Message {
    build_password_reset_message(
        &smtp_settings(),
        RECIPIENT,
        CODE,
        Duration::from_secs(900),
        5,
    )
    .expect("a well-formed sender, recipient, and code assemble a message")
}

/// The serialised message, split at the blank line RFC 5322 puts between the header
/// block and the body. Both halves are asserted on separately, because "in a header" and
/// "in the body" are different security questions for the same string.
fn header_block_and_body(message: &Message) -> (String, String) {
    let rendered = String::from_utf8(message.formatted()).expect("the message is valid UTF-8");
    let (headers, body) = rendered
        .split_once("\r\n\r\n")
        .expect("a serialised message separates its headers from its body");
    (headers.to_owned(), body.to_owned())
}

#[test]
fn the_from_header_comes_from_configuration() {
    let message = built();

    let (headers, _body) = header_block_and_body(&message);

    let from = headers
        .lines()
        .find(|line| line.starts_with("From: "))
        .expect("the assembled message carries a From header");
    assert!(
        from.contains("Reset Robot"),
        "the display name comes from SmtpSettings::from_name (technical-spec §7): {from}"
    );
    assert!(
        from.contains("<reset@sender.example>"),
        "the address comes from SmtpSettings::from_address (technical-spec §7): {from}"
    );
    assert_eq!(
        message
            .envelope()
            .from()
            .map(ToString::to_string)
            .as_deref(),
        Some("reset@sender.example"),
        "the envelope sender is the configured address, not just the header"
    );
}

#[test]
fn the_code_appears_in_the_body_exactly_once() {
    let message = built();

    let (headers, body) = header_block_and_body(&message);

    assert_eq!(
        body.matches(CODE).count(),
        1,
        "the code belongs in the body once — twice is a template that repeats a live \
         credential, zero is a message that cannot be acted on: {body}"
    );
    assert!(
        !headers.contains(CODE),
        "the code reached a header; a subject is displayed on lock screens and logged \
         by every hop (security.md §2): {headers}"
    );
    assert!(
        !body.contains("http"),
        "no link, anywhere in the message (technical-spec §7, §14 decision 5): {body}"
    );
}

#[test]
fn no_bare_carriage_return_or_line_feed_reaches_a_header() {
    for injection in [
        "person@example.com\r\nBcc: attacker@example.invalid",
        "person@example.com\nSubject: not the real subject",
        "person\r@example.com",
        "person\n@example.com",
    ] {
        let rejected = build_password_reset_message(
            &smtp_settings(),
            injection,
            CODE,
            Duration::from_secs(900),
            5,
        );
        assert!(
            rejected.is_err(),
            "a recipient carrying a line break must not produce a message at all"
        );
    }

    let (headers, _body) = header_block_and_body(&built());

    let bytes = headers.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'\r' {
            assert_eq!(
                bytes.get(index + 1),
                Some(&b'\n'),
                "a bare CR in the header block: {headers}"
            );
        }
        if *byte == b'\n' {
            assert_eq!(
                index
                    .checked_sub(1)
                    .and_then(|previous| bytes.get(previous)),
                Some(&b'\r'),
                "a bare LF in the header block: {headers}"
            );
        }
    }
    assert!(
        !headers.contains("Bcc:"),
        "an injected header survived into the header block: {headers}"
    );
}

#[test]
fn a_refused_message_is_a_notify_error_carrying_neither_address_nor_code() {
    let cases = [
        (
            {
                let mut settings = smtp_settings();
                settings.from_address = "not-an-address".to_owned();
                settings
            },
            RECIPIENT.to_owned(),
        ),
        (
            smtp_settings(),
            format!("{RECIPIENT}\r\nBcc: attacker@example.invalid"),
        ),
    ];

    for (settings, to) in cases {
        let rejected =
            build_password_reset_message(&settings, &to, CODE, Duration::from_secs(900), 5)
                .expect_err("neither a bad sender nor a bad recipient builds a message");

        assert!(
            matches!(rejected, AppError::Notify { channel: "email" }),
            "a refused mail must not be spelled as a database error: {rejected:?}"
        );

        let rendered = format!("{rejected} {:?}", rejected.source_chain());
        for secret in [
            RECIPIENT,
            CODE,
            "not-an-address",
            "attacker@example.invalid",
        ] {
            assert!(
                !rendered.contains(secret),
                "a rejection leaked {secret} into the value the caller logs: {rendered}"
            );
        }
    }
}

#[test]
fn the_message_serialises() {
    let message = built();

    let bytes = message.formatted();

    assert!(!bytes.is_empty(), "a message serialises to something");
    let rendered = String::from_utf8(bytes).expect("the serialised message is UTF-8");
    assert!(
        rendered.contains("Subject: Your password reset code"),
        "the subject survives serialisation: {rendered}"
    );
    assert!(
        rendered.contains("Content-Type: text/plain"),
        "plain text, no multipart alternative (technical-spec §7): {rendered}"
    );
    assert!(
        rendered.contains("Content-Transfer-Encoding: 7bit"),
        "the body stays 7bit, so the raw message reads as the template does; a line \
         run long in an edit would silently switch this to quoted-printable and break \
         words across soft line breaks: {rendered}"
    );
    assert!(
        rendered.contains("Date: "),
        "lettre stamps the Date a relay expects: {rendered}"
    );
    assert!(
        rendered.contains("It is valid for 15 minutes"),
        "the TTL is rendered as a span a person can read: {rendered}"
    );
    assert!(
        rendered.contains("entered 5 times"),
        "the attempt budget is stated: {rendered}"
    );
    assert_eq!(
        message.envelope().to().len(),
        1,
        "one recipient, and only the one that was asked for"
    );
}
