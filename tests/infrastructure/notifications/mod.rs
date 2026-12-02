//! **The message invariants** — the four properties every rendered message body holds,
//! asserted once over an enumeration of every message rather than once per message
//! (outbound-notifications technical-spec §3.1, spec.md criteria 8 and 9; tasks.md box 5).
//! **Bare `§` references in this file are to that spec.**

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

use lettre::Message;

use super::email::password_changed::build_password_changed_message;
use super::email::password_reset::build_password_reset_message;
use super::sms::client::render_password_changed_body;
use crate::core::settings::config::SmtpSettings;
use crate::core::settings::config::SmtpTls;
use crate::core::settings::error::AppError;

/// One message, its module, its body macro if it has one, and the renderings the invariants are
/// checked over.
struct EnumeratedMessage {
    /// The file under `src/infrastructure/notifications/` this message lives in, relative to it and without the `.rs`. Audited against the
    /// directory by [`every_module_in_notifications_is_classified`].
    module: &'static str,

    /// The `macro_rules!` its body expands from (§3.1: one per *email* message), or `None` for a
    /// message whose body is not a macro at all. Audited against the source by
    /// [`every_body_macro_in_notifications_is_enumerated`], which reads only the `Some`s.
    body_macro: Option<&'static str>,

    /// Every rendering of this message worth asserting over, each labelled by the data that
    /// produced it — **and the channel it goes out on**, which is what decides which of the
    /// invariants below reach it.
    renderings: Renderings,
}

/// How a message's bodies are produced, and by the same token **which invariants apply to them**.
enum Renderings {
    /// Assembled `lettre::Message`s, built through the module's `build_…_message`. All five
    /// invariants apply; the body is read back out of the serialised message by [`body_of`].
    Email(fn() -> Vec<(&'static str, Message)>),

    /// Bodies as the module rendered them, with no envelope to extract them from — an SMS has no
    /// header block, no content type and no transfer encoding, so the text *is* the message and
    /// there is nothing to undo. The three portable invariants apply; the two email ones do not.
    Sms(fn() -> Vec<(&'static str, String)>),
}

/// **Every message this system can send, on either channel.** One entry per message; add a
/// message, add a line. The two censuses below are what make skipping that line a red suite rather
/// than a silently unchecked body — see this module's doc for the failure mode this design
/// accepts.
const EVERY_MESSAGE: &[EnumeratedMessage] = &[
    EnumeratedMessage {
        module: "email/password_reset",
        body_macro: Some("password_reset_body"),
        renderings: Renderings::Email(password_reset_renderings),
    },
    EnumeratedMessage {
        module: "email/password_changed",
        body_macro: Some("password_changed_body"),
        renderings: Renderings::Email(password_changed_renderings),
    },
    EnumeratedMessage {
        module: "sms/client",
        body_macro: None,
        renderings: Renderings::Sms(password_changed_sms_renderings),
    },
];

/// The modules in `src/infrastructure/notifications/` that render no message body, and therefore have no entry above.
const NON_MESSAGE_MODULES: &[&str] = &[
    "mod",
    "email/mod",
    "sms/mod",
    "email/mail",
    "email/envelope",
];

/// `src/infrastructure/notifications/`, resolved at **compile** time from the manifest, read at run time.
const NOTIFY_DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/infrastructure/notifications"
);

/// A six-digit code, the only width the generator emits (`otp_max_attempts`' doc fixes the
/// length as a constant rather than a setting).
const CODE: &str = "246813";

/// The recipient. Absent from every body — it lives in the envelope, not in the text — so it
/// cannot affect anything asserted here; it exists because a message needs one to assemble.
const RECIPIENT: &str = "person@example.com";

/// The reset message across the widths its three substitutions can take.
fn password_reset_renderings() -> Vec<(&'static str, Message)> {
    let widest_whole_minutes = u64::from(u32::MAX / 60 * 60);

    [
        ("the committed defaults", Duration::from_secs(900), 5),
        ("the singular boundaries", Duration::from_secs(60), 1),
        (
            "the widest a validated configuration allows, in seconds",
            Duration::from_secs(u64::from(u32::MAX)),
            u32::MAX,
        ),
        (
            "the widest a validated configuration allows, in minutes",
            Duration::from_secs(widest_whole_minutes),
            u32::MAX,
        ),
    ]
    .into_iter()
    .map(|(data, ttl, max_attempts)| {
        (
            data,
            assembled(build_password_reset_message(
                &smtp_settings(),
                RECIPIENT,
                CODE,
                ttl,
                max_attempts,
            )),
        )
    })
    .collect()
}

/// The password-changed notice. One rendering, because its body has no holes (§4: its only datum
/// is the recipient, and the recipient goes in the envelope).
fn password_changed_renderings() -> Vec<(&'static str, Message)> {
    vec![(
        "no substitutions",
        assembled(build_password_changed_message(&smtp_settings(), RECIPIENT)),
    )]
}

/// The password-changed **text message**. One rendering, because its body has no holes at all:
/// [`render_password_changed_body`] returns a constant, and the message's one datum — the
/// recipient's number — never reaches the text (§2, §4).
fn password_changed_sms_renderings() -> Vec<(&'static str, String)> {
    vec![(
        "no substitutions",
        render_password_changed_body().to_owned(),
    )]
}

/// A sender identity that appears in no template, so nothing below can pass by reading a
/// hard-coded string instead of the assembled message.
fn smtp_settings() -> SmtpSettings {
    SmtpSettings {
        host: "localhost".to_owned(),
        port: 1025,
        username: String::new(),
        password: String::new(),
        from_address: "notice@sender.example".to_owned(),
        from_name: "Notice Robot".to_owned(),
        tls: SmtpTls::None,
    }
}

/// Unwrap a builder's result. A message that will not assemble from a well-formed sender and a
/// well-formed recipient is a failure of the enumeration itself, not of an invariant.
fn assembled(built: Result<Message, AppError>) -> Message {
    built.expect("a well-formed sender and recipient assemble every enumerated message")
}

/// Every **email** rendering in the enumeration, labelled `module (data)`.
fn every_email_rendering() -> Vec<(String, Message)> {
    EVERY_MESSAGE
        .iter()
        .flat_map(|message| match message.renderings {
            Renderings::Email(render) => labelled(message.module, render()),
            Renderings::Sms(_) => Vec::new(),
        })
        .collect()
}

/// Every rendered body in the enumeration, on **every** channel, labelled `module (data)`.
fn every_body() -> Vec<(String, String)> {
    EVERY_MESSAGE
        .iter()
        .flat_map(|message| match message.renderings {
            Renderings::Email(render) => labelled(message.module, render())
                .into_iter()
                .map(|(label, rendered)| (label, body_of(&rendered)))
                .collect(),
            Renderings::Sms(render) => labelled(message.module, render()),
        })
        .collect()
}

/// Label one message's renderings `module (data)`, so a failure names the message *and* the input
/// that produced it — which is what this module's loops give back in place of `rstest`'s per-case
/// reporting (see the module doc).
fn labelled<T>(module: &str, renderings: Vec<(&'static str, T)>) -> Vec<(String, T)> {
    renderings
        .into_iter()
        .map(|(data, rendered)| (format!("{module} ({data})"), rendered))
        .collect()
}

/// The header block and the body of an assembled message, as a relay would receive them.
fn headers_and_body(message: &Message) -> (String, String) {
    let rendered = String::from_utf8(message.formatted()).expect("the message is valid UTF-8");

    let (headers, body) = rendered
        .split_once("\r\n\r\n")
        .expect("a serialised message separates its headers from its body");

    (headers.to_owned(), body.to_owned())
}

/// The body of an assembled message, as the module that owns it rendered it.
fn body_of(message: &Message) -> String {
    let (headers, body) = headers_and_body(message);

    if headers.contains("Content-Transfer-Encoding: 7bit") {
        return body;
    }

    assert!(
        headers.contains("Content-Transfer-Encoding: quoted-printable"),
        "this body is neither 7bit nor quoted-printable, and only those two can be read back to \
         what the module rendered. `email-encoding` reaches for base64 when more than a third of \
         a body needs escaping, so this is a body that is mostly non-ASCII — which is \
         `every_body_is_ascii`'s invariant, broken far enough that this extraction cannot show \
         you the character: {headers}"
    );

    decode_quoted_printable(&body)
}

/// Undo `quoted_printable`'s encoding: `=\r\n` is a soft line break and vanishes, `=XX` is a
/// hex-escaped byte, everything else is itself.
fn decode_quoted_printable(encoded: &str) -> String {
    let bytes = encoded.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;

    while index < bytes.len() {
        if bytes[index] != b'=' {
            decoded.push(bytes[index]);
            index += 1;
            continue;
        }

        match encoded.get(index + 1..index + 3) {
            Some("\r\n") => index += 3,
            Some(hex) => {
                let byte = u8::from_str_radix(hex, 16)
                    .expect("a quoted-printable `=` introduces a soft break or two hex digits");
                decoded.push(byte);
                index += 3;
            }
            None => panic!("a quoted-printable body ends mid-escape: {encoded}"),
        }
    }

    String::from_utf8(decoded).expect("the decoded body is the UTF-8 the module rendered")
}

#[test]
fn the_decoder_undoes_a_soft_break_and_a_hex_escape() {
    let decoded = decode_quoted_printable("a soft=\r\n break, =C3=A9, a literal =3D and =0A.");

    assert_eq!(
        decoded, "a soft break, é, a literal = and \n.",
        "the decoder restores the body lettre encoded, so an invariant fails on its own account"
    );
}

/// Criterion 8, first half — the criterion's own number, scanned directly.
#[test]
fn every_line_of_every_email_body_fits_in_76_bytes() {
    for (message, rendered) in every_email_rendering() {
        let body = body_of(&rendered);
        for (number, line) in body.lines().enumerate() {
            assert!(
                line.len() <= 76,
                "{message}: line {} is {} bytes. A body's lines are hard-wrapped short so the \
                 message stays `7bit` and the raw mail reads as the template does (§3.1, \
                 criterion 8): {line}",
                number + 1,
                line.len(),
            );
        }
    }
}

/// Criterion 8 as the mail actually enforces it — "this is what keeps `email-encoding` on
/// `7bit`", asserted on the encoding rather than on the number that was chosen to reach it.
#[test]
fn every_email_message_stays_7bit() {
    for (message, rendered) in every_email_rendering() {
        let (headers, _) = headers_and_body(&rendered);

        assert!(
            headers.contains("Content-Transfer-Encoding: 7bit"),
            "{message}: `email-encoding` did not choose `7bit`, so a line ran long or a byte was \
             not ASCII. The wire form is now quoted-printable or base64: words break across soft \
             line breaks and the raw mail stops reading as the template does (§3.1, criterion 8). \
             The test above this one names which of the two it was: {headers}"
        );
    }
}

/// Criterion 8, second half — and the first of the three that hold on **every** channel.
#[test]
fn every_body_is_ascii() {
    for (message, body) in every_body() {
        let offender = body.chars().find(|character| !character.is_ascii());

        assert!(
            offender.is_none(),
            "{message}: {offender:?} is not ASCII. A non-ASCII byte costs the `7bit` encoding \
             (quoted-printable or base64, depending on how many), and on the SMS side of the \
             same mechanism it converts a whole message to UCS-2 and halves its capacity (§2, \
             criterion 8)"
        );
    }
}

/// Criterion 9, first half. Not a courtesy rule: a credential mail carrying a link is the exact
/// shape of the phishing mail it is trying to be distinguishable from (§3 reason 1, §4), and
/// "we never send you a link" only works as a claim if it holds for every message.
#[test]
fn no_body_carries_a_url_scheme() {
    for (message, body) in every_body() {
        let haystack = body.to_ascii_lowercase();

        for scheme in URL_SCHEMES {
            assert!(
                !haystack.contains(scheme),
                "{message}: carries the URL scheme `{scheme}`. No message sends a link (§3 \
                 reason 1, criterion 9): {body}"
            );
        }
    }
}

/// The schemes a message body is checked against, plus the separator that catches the ones this
/// list does not name.
const URL_SCHEMES: &[&str] = &[
    "://",
    "http:",
    "https:",
    "mailto:",
    "ftp:",
    "tel:",
    "sms:",
    "data:",
    "file:",
    "javascript:",
];

/// Criterion 9, second half. Plain text is the whole content type (§4, and `envelope::build`
/// sets `text/plain` for every message), so a tag in a body is either markup that will be
/// displayed literally or markup a client will render — and the second is how a plain-text
/// message quietly grows a clickable link.
#[test]
fn no_body_carries_an_html_tag() {
    for (message, body) in every_body() {
        let offender = html_tag_in(&body);

        assert!(
            offender.is_none(),
            "{message}: `{}` is tag-shaped. Every message is plain text (§4, criterion 9): \
             {body}",
            offender.unwrap_or_default()
        );
    }
}

/// The first tag-shaped run in `text`: a `<` followed by a letter, `/`, `!` or `?`.
fn html_tag_in(text: &str) -> Option<String> {
    let bytes = text.as_bytes();

    bytes.iter().enumerate().find_map(|(index, byte)| {
        if *byte != b'<' {
            return None;
        }
        let next = bytes.get(index + 1)?;
        let tag_shaped = next.is_ascii_alphabetic() || matches!(next, b'/' | b'!' | b'?');

        tag_shaped.then(|| text[index..].chars().take(12).collect())
    })
}

/// Every `*.rs` file in `src/infrastructure/notifications/` is either a module that renders no message or a message
/// with an entry in [`EVERY_MESSAGE`]. This is the test a forgotten third message fails.
#[test]
fn every_module_in_notifications_is_classified() {
    let present = notify_module_stems();

    let classified: BTreeSet<String> = NON_MESSAGE_MODULES
        .iter()
        .copied()
        .chain(EVERY_MESSAGE.iter().map(|message| message.module))
        .map(str::to_owned)
        .collect();

    let unclassified: Vec<&String> = present.difference(&classified).collect();
    assert!(
        unclassified.is_empty(),
        "{unclassified:?} in src/infrastructure/notifications/ is neither in NON_MESSAGE_MODULES nor in \
         EVERY_MESSAGE. If it renders a message body, add an EnumeratedMessage entry for it, \
         with the Renderings variant of the channel it goes out on — that is the one edit a \
         new message costs, and it is what puts the body under criteria 8 and 9. If it renders \
         none, say so by listing it in NON_MESSAGE_MODULES. A module that renders a body *and* \
         holds a transport is a message, not an exemption: `sms/client` is the worked example"
    );

    let vanished: Vec<&String> = classified.difference(&present).collect();
    assert!(
        vanished.is_empty(),
        "{vanished:?} is classified here but is not a file in src/infrastructure/notifications/. A renamed or deleted \
         module leaves an entry asserting over a message nobody sends"
    );
}

/// Every `macro_rules! …_body` in `src/infrastructure/notifications/` belongs to a message in [`EVERY_MESSAGE`]. The
/// net under the file census: it catches a second message added inside a module that is already
/// classified, which no directory listing can see.
#[test]
fn every_body_macro_in_notifications_is_enumerated() {
    let declared: BTreeSet<String> = notify_module_stems()
        .iter()
        .flat_map(|stem| {
            let source = fs::read_to_string(Path::new(NOTIFY_DIR).join(format!("{stem}.rs")))
                .expect("a module listed in src/infrastructure/notifications/ is readable");
            body_macros_declared_in(&source)
        })
        .collect();

    let enumerated: BTreeSet<String> = EVERY_MESSAGE
        .iter()
        .filter_map(|message| message.body_macro)
        .map(str::to_owned)
        .collect();

    let unenumerated: Vec<&String> = declared.difference(&enumerated).collect();
    assert!(
        unenumerated.is_empty(),
        "{unenumerated:?} is a message body macro with no EnumeratedMessage entry, so nothing \
         asserts criteria 8 and 9 over what it renders. Add the entry"
    );

    let phantom: Vec<&String> = enumerated.difference(&declared).collect();
    assert!(
        phantom.is_empty(),
        "{phantom:?} is enumerated here but declared nowhere in src/infrastructure/notifications/. Either the macro \
         was renamed and this entry now audits nothing, or the message moved out of the \
         directory both censuses read"
    );
}

/// The `*.rs` files under `src/infrastructure/notifications/`, sub-folders included, each by its
/// path relative to that folder without the `.rs` (`email/mail`, `sms/client`).
fn notify_module_stems() -> BTreeSet<String> {
    let mut stems = BTreeSet::new();
    let mut folders = vec![String::new()];
    while let Some(folder) = folders.pop() {
        let entries = fs::read_dir(Path::new(NOTIFY_DIR).join(&folder)).expect(
            "src/infrastructure/notifications/ is readable from the checkout this test binary was built from",
        );
        for entry in entries {
            let entry =
                entry.expect("a directory entry in src/infrastructure/notifications/ is readable");
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.path().is_dir() {
                folders.push(format!("{folder}{name}/"));
            } else if let Some(stem) = name.strip_suffix(".rs") {
                stems.insert(format!("{folder}{stem}"));
            }
        }
    }
    stems
}

/// Every `macro_rules!` in `source` whose name ends in `_body`, which §3.1 fixes as the shape of
/// a message body.
fn body_macros_declared_in(source: &str) -> Vec<String> {
    source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .filter_map(|line| line.split_once("macro_rules!"))
        .map(|(_, rest)| {
            rest.trim_start()
                .chars()
                .take_while(|character| character.is_ascii_alphanumeric() || *character == '_')
                .collect::<String>()
        })
        .filter(|name| name.ends_with("_body"))
        .collect()
}

#[test]
fn the_scanner_reads_a_declaration_and_not_a_comment() {
    let source = "//! See `phantom_body!` for why it is a macro_rules! phantom_body.\n\
                  /// A doc line naming macro_rules! another_phantom_body.\n\
                  macro_rules! account_locked_body {\n\
                  macro_rules! impl_something_else {\n";

    let found = body_macros_declared_in(source);

    assert_eq!(
        found,
        vec!["account_locked_body".to_owned()],
        "the scanner reads declarations, skips the prose that discusses them, and ignores \
         macros that are not message bodies"
    );
}
