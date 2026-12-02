use super::*;
use crate::core::settings::config::SmtpTls;

/// The recipient for the well-formed cases. Attacker-influenced in production — it is
/// the address the reset flow loaded — so the rejection case below drives the same
/// input a request can choose.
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

/// The message every test starts from.
fn built() -> Message {
    build_password_changed_message(&smtp_settings(), RECIPIENT)
        .expect("a well-formed sender and recipient assemble a message")
}

/// The serialised message, split at the blank line RFC 5322 puts between the header
/// block and the body. Both halves are asserted on separately, because "in a header"
/// and "in the body" are different security questions for the same string.
fn header_block_and_body(message: &Message) -> (String, String) {
    let rendered = String::from_utf8(message.formatted()).expect("the message is valid UTF-8");
    let (headers, body) = rendered
        .split_once("\r\n\r\n")
        .expect("a serialised message separates its headers from its body");
    (headers.to_owned(), body.to_owned())
}

#[test]
fn the_body_renders_the_template() {
    let body = render_password_changed_body();

    assert_eq!(
        body,
        password_changed_body!(),
        "with nothing to substitute, the rendered body is the template verbatim"
    );
}

/// Criterion 5's byte-exact pin, and the one sentence the criterion names.
#[test]
fn the_body_is_pinned_byte_exact_and_states_the_sign_out() {
    let body = render_password_changed_body();

    insta::assert_snapshot!(body, @r###"
        The password for the account at this address was changed.

        Every session that was signed in has been signed out. Signing in
        again needs the new password.

        If you did not make this change, ask for a password reset from
        the sign-in page straight away. A reset is confirmed with a code
        sent to this address, and setting a new password signs every
        session out again.

        We will never ask you for your password, and we will never send
        you a link to click. A message that asks you for either is not
        from us.
        "###);

    assert!(
        body.contains("Every session that was signed in has been signed out."),
        "criterion 5's sentence: the message states that active sessions were signed out"
    );
    assert_eq!(
        body.len(),
        500,
        "byte-exact, including the trailing newline and the absence of trailing spaces — \
         neither of which an inline snapshot can express: {body:?}"
    );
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
        "the display name comes from SmtpSettings::from_name: {from}"
    );
    assert!(
        from.contains("<reset@sender.example>"),
        "the address comes from SmtpSettings::from_address: {from}"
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
fn the_body_states_the_change_the_sign_out_and_the_way_back() {
    let (_headers, body) = header_block_and_body(&built());

    assert!(
        body.contains("password for the account at this address was changed"),
        "the message says what happened: {body}"
    );
    assert!(
        body.contains("has been signed out"),
        "the message says active sessions were ended (criterion 5): {body}"
    );
    assert!(
        body.contains("ask for a password reset"),
        "the message says what to do if it was not them, and does it with the one route \
         that needs neither a link nor a support address (§4): {body}"
    );
}

#[test]
fn the_body_carries_no_code_and_no_link() {
    let (_headers, body) = header_block_and_body(&built());

    assert!(
        !contains_six_digit_run(&body),
        "a reader who has just been phished must not find a code in the follow-up mail \
         about it (technical-spec §4): {body}"
    );
    for scheme in ["http", "mailto:"] {
        assert!(
            !body.contains(scheme),
            "no link, anywhere in the message — a credential mail carrying one is the \
             shape of the phishing copy it must be distinguishable from: {body}"
        );
    }
}

/// Six consecutive ASCII digits anywhere in `text`. Applied to the body only: lettre's
/// `Date` header is digits by construction and is not this message's content.
fn contains_six_digit_run(text: &str) -> bool {
    text.as_bytes()
        .windows(6)
        .any(|window| window.iter().all(u8::is_ascii_digit))
}

#[test]
fn the_message_serialises() {
    let message = built();

    let bytes = message.formatted();

    assert!(!bytes.is_empty(), "a message serialises to something");
    let rendered = String::from_utf8(bytes).expect("the serialised message is UTF-8");
    assert!(
        rendered.contains("Subject: Your password was changed"),
        "the subject survives serialisation: {rendered}"
    );
    assert!(
        rendered.contains("Content-Type: text/plain"),
        "plain text, no multipart alternative and no HTML part (technical-spec §4): \
         {rendered}"
    );
    assert!(
        rendered.contains("Content-Transfer-Encoding: 7bit"),
        "the body stays 7bit, so the raw message reads as the template does; a wording \
         edit running a line past 76 bytes would silently switch this to \
         quoted-printable and break words across soft line breaks: {rendered}"
    );
    assert!(
        rendered.contains("Date: "),
        "lettre stamps the Date a relay expects: {rendered}"
    );
    assert_eq!(
        message.envelope().to().len(),
        1,
        "one recipient, and only the account whose password changed"
    );
}

#[test]
fn a_refused_recipient_is_a_notify_error_carrying_nothing() {
    let rejected = build_password_changed_message(
        &smtp_settings(),
        "person@example.com\r\nBcc: attacker@example.invalid",
    )
    .expect_err("a recipient carrying a line break must not produce a message");

    assert!(
        matches!(rejected, AppError::Notify { channel: "email" }),
        "a refused mail is one channel-only value, not a database error: {rejected:?}"
    );

    let rendered = format!("{rejected} {:?}", rejected.source_chain());
    for secret in [RECIPIENT, "attacker@example.invalid"] {
        assert!(
            !rendered.contains(secret),
            "a rejection leaked {secret} into the value the caller logs: {rendered}"
        );
    }
}
