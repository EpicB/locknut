use super::*;

/// Values that appear nowhere else, so a leak assertion cannot pass by luck. The token is
/// kept short — the pre-commit secret scan trips on a keyword-keyed quoted value of ten or
/// more characters, and a test fixture is not worth loosening that pattern for.
const SENTINEL_TOKEN: &str = "smstok9";
const SENTINEL_SID: &str = "ACsentinelsid";
const SENTINEL_NUMBER: &str = "+15550199";

/// An `SmsSettings` mirroring the committed dev defaults (`config/default.toml`), with
/// sentinel credentials substituted so the leak tests below have something to look for.
fn sms_settings() -> SmsSettings {
    SmsSettings {
        base_url: "https://sms-provider.invalid".to_owned(),
        account_sid: SENTINEL_SID.to_owned(),
        auth_token: SENTINEL_TOKEN.to_owned(),
        from_number: SENTINEL_NUMBER.to_owned(),
        timeout_secs: 10,
    }
}

fn client() -> SmsClient {
    SmsClient::build(&sms_settings()).expect("a client builds from the committed defaults")
}

#[test]
fn build_succeeds_from_the_committed_defaults() {
    let result = SmsClient::build(&sms_settings());

    assert!(
        result.is_ok(),
        "the committed [sms] defaults must produce a client at boot: {result:?}"
    );
}

#[test]
fn the_request_url_is_the_providers_messages_endpoint() {
    assert_eq!(
        client().messages_url(),
        format!("https://sms-provider.invalid/2010-04-01/Accounts/{SENTINEL_SID}/Messages.json")
    );
}

#[test]
fn the_body_fits_in_one_gsm7_segment() {
    let body = render_password_changed_body();

    assert!(
        body.chars().count() <= 160,
        "one GSM-7 segment is 160 characters; this body is {}: {body}",
        body.chars().count()
    );
    assert_eq!(
        body.chars().count(),
        147,
        "the body's length changed; 13 characters of headroom were the budget: {body}"
    );
}

#[test]
fn the_body_is_in_the_gsm7_default_alphabet() {
    let offender = render_password_changed_body()
        .chars()
        .find(|character| !GSM7_BASIC.contains(*character));

    assert!(
        offender.is_none(),
        "{offender:?} is outside the GSM-7 default alphabet: it either costs two characters \
         from the 160-character budget or forces the whole message to UCS-2"
    );
}

/// The GSM 03.38 default alphabet, less the characters a message body has no business
/// carrying (`\r`, `\n`, and the escape). Written out rather than derived: it is a fixed
/// table from a 1990s standard, and a rule that computed it would be a rule that could be
/// wrong in the same direction as the code it checks.
const GSM7_BASIC: &str = "@£$¥èéùìòÇØøÅåΔ_ΦΓΛΩΠΨΣΘΞÆæßÉ !\"#¤%&'()*+,-./0123456789:;<=>?\
                          ¡ABCDEFGHIJKLMNOPQRSTUVWXYZÄÖÑÜ§¿abcdefghijklmnopqrstuvwxyzäöñüà";

#[test]
fn the_body_carries_no_six_digit_run() {
    let body = render_password_changed_body();

    assert!(
        !body
            .as_bytes()
            .windows(6)
            .any(|window| window.iter().all(u8::is_ascii_digit)),
        "the SMS body contains a six-digit run: {body}"
    );
}

#[test]
fn the_body_states_the_change_the_sign_out_and_the_way_back() {
    let body = render_password_changed_body();

    assert!(
        body.contains("password was changed"),
        "the message says what happened: {body}"
    );
    assert!(
        body.contains("signed out"),
        "the message says active sessions were ended: {body}"
    );
    assert!(
        body.contains("ask for a password reset"),
        "the message says what to do if it was not them, with the one route that needs \
         neither a link nor a support address (§4): {body}"
    );
}

#[test]
fn the_body_names_no_support_route_and_no_sender_identity() {
    let body = render_password_changed_body();

    assert!(
        !body.contains('@'),
        "no support address: configuration holds none, and inventing one is a lie in the \
         message a person reads while deciding whether they have been robbed: {body}"
    );
    assert!(
        !body.chars().any(|character| character.is_ascii_digit()),
        "the body carries no digits at all — no code, no number to call back: {body}"
    );
}

#[test]
fn only_a_2xx_is_a_success() {
    for status in [200_u16, 201, 202, 204, 299] {
        let status = StatusCode::from_u16(status).expect("a valid status code");

        assert_eq!(
            classify(status),
            None,
            "{status} is a success: the provider accepted the message"
        );
    }
}

#[test]
fn a_4xx_and_a_5xx_are_distinguishable() {
    for status in [400_u16, 401, 403, 404, 422, 429, 499] {
        let status = StatusCode::from_u16(status).expect("a valid status code");
        assert_eq!(classify(status), Some(MESSAGE_REJECTED), "{status}");
    }
    for status in [500_u16, 502, 503, 504, 599] {
        let status = StatusCode::from_u16(status).expect("a valid status code");
        assert_eq!(classify(status), Some(PROVIDER_UNAVAILABLE), "{status}");
    }

    assert_ne!(
        MESSAGE_REJECTED, PROVIDER_UNAVAILABLE,
        "criterion 19: a rejection and an outage are not the same event to an operator"
    );
}

#[test]
fn a_1xx_or_an_unfollowed_3xx_is_a_failure_and_not_a_success() {
    for status in [100_u16, 101, 199, 300, 301, 302, 304, 307, 308, 399] {
        let status = StatusCode::from_u16(status).expect("a valid status code");

        assert_eq!(
            classify(status),
            Some(UNCLASSIFIED_STATUS),
            "{status} is neither an acceptance nor one of the two named failures"
        );
    }
}

#[test]
fn every_status_a_provider_can_return_classifies() {
    for code in 100_u16..1000 {
        let Ok(status) = StatusCode::from_u16(code) else {
            continue;
        };

        match classify(status) {
            None => assert!(status.is_success(), "{status} classified as a success"),
            Some(shape) => {
                assert!(!status.is_success(), "{status} classified as a failure");
                assert!(
                    [MESSAGE_REJECTED, PROVIDER_UNAVAILABLE, UNCLASSIFIED_STATUS].contains(&shape),
                    "{status} produced a shape that is not one of the three: {shape}"
                );
            }
        }
    }
}

#[test]
fn every_failure_shape_is_a_distinct_fixed_string() {
    let shapes = [
        MESSAGE_REJECTED,
        PROVIDER_UNAVAILABLE,
        PROVIDER_UNREACHABLE,
        UNCLASSIFIED_STATUS,
    ];

    for (index, shape) in shapes.iter().enumerate() {
        assert!(!shape.is_empty());
        assert!(
            !shapes
                .iter()
                .enumerate()
                .any(|(other, candidate)| other != index && candidate == shape),
            "two classifications share the text `{shape}`"
        );
    }
}

#[test]
fn debug_of_the_client_reveals_no_credential_no_number_and_no_endpoint() {
    let rendered = format!("{:?}", client());

    for (secret, why) in [
        (SENTINEL_TOKEN, "the HTTP Basic password is a secret"),
        (
            SENTINEL_SID,
            "the account identifier is half of the credential pair (criterion 14)",
        ),
        (
            SENTINEL_NUMBER,
            "a phone number is PII (security.md §2 [HARD])",
        ),
        (
            "sms-provider.invalid",
            "base_url can legitimately carry userinfo credentials (§12 amendment)",
        ),
    ] {
        assert!(
            !rendered.contains(secret),
            "SmsClient's Debug published `{secret}` — {why}: {rendered}"
        );
    }

    assert!(
        rendered.contains("timeout_secs: 10"),
        "the configured deadline is the one operational question worth answering from a log \
         line: {rendered}"
    );
}

#[test]
fn debug_of_the_settings_carries_no_token() {
    let rendered = format!("{:?}", sms_settings());

    assert!(
        !rendered.contains(SENTINEL_TOKEN),
        "the SMS auth token reached the settings' Debug: {rendered}"
    );
}
