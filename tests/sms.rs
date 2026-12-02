//! **The SMS client against a real HTTP server** — the request it sends, what it makes of the
//! answer, and what it does when no answer comes (spec 2026-08-02-outbound-notifications,
//! criteria 18, 19, 20, 21, and 23's last clause; technical-spec §10, §11, §19) — **and the one
//! assertion that is not about the client at all: criterion 24, that nothing calls it.** **Bare
//! `§` references in this file are to that technical spec.**
//!
//! # Why a server rather than a mock
//!
//! `testing.md`'s mocking table names `wiremock` for outbound HTTP with the rationale "a real
//! local server; tests the actual client, including timeouts and error statuses", and this file
//! is the whole of what that buys. Substituting the [`ISmsSender`] trait — which is how the
//! *email* half of this slice is tested, and correctly so — proves nothing about a URL, a
//! header, a form field or a deadline, because a mock of the trait never builds a request. The
//! two properties that only a socket can establish are the ones below:
//!
//! - the **request shape** is §10's table row for row (criterion 18), and
//! - the **timeout is set on the client** (criterion 20), which needs a server that *delays*.
//!
//! [`SmsClient::build`] is handed settings whose `base_url` is [`MockServer::uri`]. That
//! substitution is the entire reason `base_url` is configuration rather than a constant (§10) —
//! not multi-provider support, which `src/infrastructure/notifications/sms/client.rs`'s module doc warns at length against
//! reading it as.
//!
//! # Every value here is a sentinel, and that is a rule rather than a habit
//!
//! security.md §2 `[HARD]`: the account identifier, the auth token and both phone numbers are
//! values that exist nowhere else, and the numbers come from the `+1555…` range reserved for
//! fiction — the same range `config/default.toml` and the unit tests use. Nothing in this file
//! is a real credential or a real number, and a leak assertion below can therefore only pass by
//! the property holding rather than by luck.
//!
//! # What this file cannot assert, and where it is asserted instead
//!
//! **The `4xx`/`5xx` distinction (criterion 19) is invisible from here, by design.** §14 gives
//! [`AppError::Notify`] one `&'static str` channel and nothing else precisely so that a
//! recipient or a provider's words are unrepresentable in it — so a rejection and an outage
//! return *equal values*, and no assertion over the returned error could tell them apart. The
//! distinction lives in the WARN `provider_refused` emits, and it is pinned in two places:
//! `src/infrastructure/notifications/sms/client.rs`'s unit test `a_4xx_and_a_5xx_are_distinguishable` asserts the two
//! classifications are different fixed strings, and tasks.md box 16 owns the `LogCapture` tier
//! that reads the emitted line. **No log-capture harness is built here** — this file asserts
//! what this tier can: that a `2xx` is `Ok`, that both failure classes are `Err`, and that each
//! is `Notify { channel: "sms" }`.
//!
//! **The message text is duplicated into [`EXPECTED_MESSAGE_TEXT`] below**, because
//! `render_password_changed_body` is `pub(super)` and no integration binary can call it. That
//! duplication is deliberate: this is the tier that sees what actually goes on the wire, and a
//! wording edit should fail here *as well as* at the character-count pin in `src/infrastructure/notifications/sms/client.rs`.
//! Two sites, one reviewed edit.
//!
//! # The last section is a different kind of test
//!
//! [`no_production_source_calls_the_sms_sender`] starts no server and sends nothing. It reads
//! `src/` as text and asserts that no production line calls this channel — criterion 24, the
//! mechanism §18 and §21.1 both rely on. Its own doc is written for the person who deletes it,
//! which is the first person to give this channel a caller, and it is the longest comment in this
//! file for that reason.
//!
//! # What this binary needs
//!
//! **Neither Postgres nor Redis, and no network beyond loopback.** Every test starts its own
//! [`MockServer`] on an ephemeral loopback port and points one client at it. Nothing resolves a
//! name, nothing leaves the machine, and there is no `#[ignore]` anywhere in this file and no
//! condition under which a test here is skipped.
//!
//! The one exception to "needs nothing" is the census at the end, which needs **the source tree
//! beside the test binary** — it reads `src/` from the manifest directory. That holds for
//! `cargo test` and for CI, which compiles from the checkout it runs.

mod common;

use std::collections::BTreeSet;
use std::error::Error as StdError;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use reqwest::Url;
use rust_backend::core::PhoneNumber;
use rust_backend::core::notifications::sms::ISmsSender;
use rust_backend::core::settings::config::SmsSettings;
use rust_backend::core::settings::error::AppError;
use rust_backend::infrastructure::notifications::SmsClient;
use wiremock::matchers::{any, basic_auth, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

// === Sentinels =================================================================

/// The account identifier every request in this file is expected to carry, in the path *and* as
/// the HTTP Basic user.
///
/// Deliberately unlike anything a hard-coded path could contain by accident: a test whose
/// expected path were a literal `/2010-04-01/Accounts/AC…/Messages.json` copied from provider
/// documentation would pass against a client that ignored configuration entirely, which is the
/// exact failure `messages_url` could have.
const SENTINEL_SID: &str = "ACsentinelaccountsid";

/// The HTTP Basic password. Short on purpose — the pre-commit secret scan trips on a
/// keyword-keyed quoted value of ten or more characters, and a fixture is not worth loosening
/// that pattern for. It appears nowhere else in the repository.
const SENTINEL_TOKEN: &str = "smstok7";

/// The configured sender, expected in the body's `From`. In the `+1555…` range reserved for
/// fiction, and distinct from [`SENTINEL_TO`] by more than one digit so a transposition of the
/// two fields cannot read as a near miss.
const SENTINEL_FROM: &str = "+15550142";

/// The recipient, parsed through [`PhoneNumber::parse`] and expected in the body's `To` **byte
/// for byte, `+` included** (criterion 23's last clause).
const SENTINEL_TO: &str = "+15550187";

/// A provider error body shaped like the real thing: a human-readable message that quotes the
/// recipient number back (§10 — this is *why* the body is never read).
///
/// Criterion 21 asserts that neither the sentinel token in it nor the number it quotes reaches
/// the returned error's `Display`, its `Debug`, or its rendered cause chain.
const PROVIDER_ERROR_BODY: &str = "{\"code\":21211,\"message\":\"The 'To' number +15550187 is \
                                   not a valid phone number.\",\"more_info\":\
                                   \"https://provider.invalid/errors/21211-sentinel-9f3a\"}";

/// The one distinguishing substring of [`PROVIDER_ERROR_BODY`], searched for on its own so a
/// failure names the leak rather than the whole body.
const PROVIDER_BODY_SENTINEL: &str = "21211-sentinel-9f3a";

/// The message the client renders, byte for byte.
///
/// A copy of `sms/client.rs`'s private `PASSWORD_CHANGED_TEXT`, and the module docs explain why the
/// copy is deliberate rather than a smell: this tier is the only one that sees the wire, the
/// constant is unreachable from an integration binary, and a wording change is meant to be a
/// reviewed edit at both sites. If this fails after such an edit, the question is not "paste the
/// new text" — it is whether the new text still fits one GSM-7 segment, which
/// `the_body_fits_in_one_gsm7_segment` in `src/infrastructure/notifications/sms/client.rs` answers.
const EXPECTED_MESSAGE_TEXT: &str = "Your password was changed and every session was signed \
                                     out. If this was not you, ask for a password reset on the \
                                     sign-in page. We never send links.";

/// The content type §10's table fixes for the request.
const FORM_CONTENT_TYPE: &str = "application/x-www-form-urlencoded";

// === Harness ===================================================================

/// The settings a client is built from, pointed at `base_url`.
///
/// Starts from [`common::mock_settings`] rather than a fresh literal so a new [`SmsSettings`]
/// field is a one-file edit for the whole suite, then overwrites every field this file asserts
/// on with a sentinel. `timeout_secs` is left at the fixture's value; the one test that cares
/// sets its own.
fn sms_settings(base_url: &str) -> SmsSettings {
    SmsSettings {
        base_url: base_url.to_owned(),
        account_sid: SENTINEL_SID.to_owned(),
        auth_token: SENTINEL_TOKEN.to_owned(),
        from_number: SENTINEL_FROM.to_owned(),
        ..common::mock_settings().sms
    }
}

/// A client pointed at `server`, built the way `main.rs` builds the real one.
///
/// [`SmsClient::build`] is the only constructor, so this is the production path with one
/// setting changed — which is the point of the whole tier.
fn client_for(server: &MockServer) -> SmsClient {
    SmsClient::build(&sms_settings(&server.uri())).expect("the SMS client builds from settings")
}

/// The recipient every send in this file addresses.
///
/// [`PhoneNumber::parse`] is the only constructor there is (§9, deliberately), so a test cannot
/// smuggle an unvalidated number onto the wire even by accident.
fn recipient() -> PhoneNumber {
    PhoneNumber::parse(SENTINEL_TO).expect("the sentinel recipient is E.164")
}

/// The path §10 fixes, with the *configured* account identifier in it.
///
/// Built from [`SENTINEL_SID`] rather than written out, so the assertion is "the path carries
/// the sid that was configured" rather than "the path is this string" — the second would pass
/// against a client that ignored `sms.account_sid` altogether.
fn expected_path() -> String {
    format!("/2010-04-01/Accounts/{SENTINEL_SID}/Messages.json")
}

/// A mock that answers every request with `status`, mounted on `server`.
///
/// [`any`] rather than the shape matchers on purpose for the assertion-by-inspection tests
/// below: a matcher that does not match produces "no matching mock" and a 404, which turns a
/// wrong header into a *classification* failure several assertions away from the cause. These
/// tests want the request to succeed at the server and then be read field by field.
async fn mount_accepting(server: &MockServer, status: u16) {
    Mock::given(any())
        .respond_with(ResponseTemplate::new(status))
        .mount(server)
        .await;
}

/// The single request `server` received, or a panic naming how many it actually got.
///
/// **Exactly one is its own assertion** and every caller goes through here: the send is one
/// round trip with no retry (D31, §15), so both zero and two are failures with distinct causes —
/// a client that never sent, and a client that grew a retry loop nobody asked for.
async fn the_one_request(server: &MockServer) -> wiremock::Request {
    let mut requests = server
        .received_requests()
        .await
        .expect("request recording is on by default");

    assert_eq!(
        requests.len(),
        1,
        "one send is exactly one request: no retry (D31, §15), no probe, no preflight"
    );

    requests.remove(0)
}

/// A header's value as text, or a panic naming the header.
fn header_value(request: &wiremock::Request, name: &str) -> String {
    let value = request
        .headers
        .get(name)
        .unwrap_or_else(|| panic!("the request carries no `{name}` header"));

    value
        .to_str()
        .unwrap_or_else(|_| panic!("the `{name}` header is not text"))
        .to_owned()
}

/// The form body decoded into `(name, value)` pairs, in the order the client wrote them.
///
/// Decoded rather than string-matched, because the assertion criterion 23 asks for is about the
/// *value* the provider will read — `To=%2B15550187` and a hypothetical `To=+15550187` are
/// different bytes and the same field, and only one of them means what the client intended.
/// Parsing goes through [`Url`]'s query decoder, which is `application/x-www-form-urlencoded` by
/// definition (`+` is a space, `%2B` is a plus), so nothing here hand-rolls an unescape.
fn form_fields(request: &wiremock::Request) -> Vec<(String, String)> {
    let body = std::str::from_utf8(&request.body).expect("the form body is UTF-8");
    let parsed = Url::parse(&format!("http://form.invalid/?{body}")).expect("a parseable body");

    parsed
        .query_pairs()
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect()
}

/// The value of form field `name`, or a panic naming it and listing what was actually sent.
///
/// The field names are listed on failure and the *values* are not: a failure here is most likely
/// a renamed field, and the values are a recipient and a message body.
fn form_field(fields: &[(String, String)], name: &str) -> String {
    fields
        .iter()
        .find(|(field, _)| field == name)
        .map(|(_, value)| value.clone())
        .unwrap_or_else(|| {
            let sent: Vec<&str> = fields.iter().map(|(field, _)| field.as_str()).collect();
            panic!("the form body has no `{name}` field; it carries {sent:?}")
        })
}

/// Decode standard base64 (RFC 4648, the alphabet HTTP Basic uses) into text.
///
/// Hand-rolled because the crate pulls no base64 dependency of its own
/// (`web/extensions/refresh_token.rs` says why) and a dev-dependency for twenty lines of table lookup is
/// not worth a supply-chain entry. Decoding rather than re-encoding the expectation is the point:
/// a failure then reads "the credential decoded to X" instead of "two opaque strings differ".
///
/// Returns `None` for anything that is not well-formed base64 of UTF-8 text, which is itself an
/// assertion — a header this cannot decode is a header no provider could authenticate.
fn decode_base64(encoded: &str) -> Option<String> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    let mut bits: u32 = 0;
    let mut held: u32 = 0;
    let mut decoded: Vec<u8> = Vec::new();

    for byte in encoded.bytes() {
        if byte == b'=' {
            break;
        }

        let index = ALPHABET.iter().position(|candidate| *candidate == byte)?;
        bits = (bits << 6) | u32::try_from(index).ok()?;
        held += 6;

        if held >= 8 {
            held -= 8;
            decoded.push(u8::try_from((bits >> held) & 0xFF).ok()?);
        }
    }

    String::from_utf8(decoded).ok()
}

/// Every error beneath `error`, rendered the way the log line renders it.
///
/// A copy of `AppError::source_chain`, which is `pub(crate)` and therefore unreachable from an
/// integration binary. The copy is worth its lines because the chain is exactly what criterion
/// 14 constrains and criterion 21 is the mechanism for: a provider's body that reached a cause
/// would appear *here* and nowhere else, and asserting over `Display` alone would miss it.
fn render_source_chain(error: &AppError) -> Option<String> {
    let mut current = error.source()?;
    let mut rendered = current.to_string();

    while let Some(next) = current.source() {
        rendered.push_str(": ");
        rendered.push_str(&next.to_string());
        current = next;
    }

    Some(rendered)
}

/// Assert that `result` failed with the one error the SMS channel can return.
///
/// Every failure path — `4xx`, `5xx`, an unclassified status, a transport failure and a timeout
/// — returns `Notify { channel: "sms" }` and nothing else (§14). Matching the variant *and* the
/// channel is what distinguishes this from "some error happened": a `Database` or a `Validation`
/// arriving here would be a real regression and reads as one.
fn assert_sms_notify_failure(result: Result<(), AppError>, context: &str) -> AppError {
    let error = match result {
        Ok(()) => panic!("{context}: the send reported success"),
        Err(error) => error,
    };

    assert!(
        matches!(error, AppError::Notify { channel: "sms" }),
        "{context}: expected AppError::Notify {{ channel: \"sms\" }}, got {error:?}"
    );

    error
}

// === Criterion 18: the request shape ===========================================

#[tokio::test]
async fn a_send_posts_exactly_once_to_the_accounts_messages_path() {
    let server = MockServer::start().await;
    mount_accepting(&server, 201).await;

    let result = client_for(&server)
        .send_password_changed(&recipient())
        .await;

    assert!(result.is_ok(), "a 201 is an acceptance: {result:?}");
    let request = the_one_request(&server).await;
    assert_eq!(request.method, "POST", "§10 fixes the method");
    assert_eq!(
        request.url.path(),
        expected_path(),
        "the path is §10's, with the *configured* account identifier in it — a client that \
         ignored sms.account_sid would fail here and nowhere else"
    );
    assert_eq!(
        request.url.query(),
        None,
        "every parameter travels in the form body; a query string would put the recipient in a \
         request line that proxies and access logs record"
    );
}

#[tokio::test]
async fn the_request_presents_the_configured_credential_as_http_basic() {
    let server = MockServer::start().await;
    mount_accepting(&server, 201).await;

    client_for(&server)
        .send_password_changed(&recipient())
        .await
        .expect("a 201 is an acceptance");

    let request = the_one_request(&server).await;
    let authorization = header_value(&request, "authorization");
    let encoded = authorization
        .strip_prefix("Basic ")
        .unwrap_or_else(|| panic!("the credential is not HTTP Basic: `{authorization}`"));
    let decoded = decode_base64(encoded)
        .unwrap_or_else(|| panic!("the credential is not base64 text: `{authorization}`"));

    assert_eq!(
        decoded,
        format!("{SENTINEL_SID}:{SENTINEL_TOKEN}"),
        "§10: the account identifier is the user and the auth token is the password, both from \
         configuration"
    );
}

#[tokio::test]
async fn the_request_body_carries_the_recipient_the_sender_and_the_message_text() {
    let server = MockServer::start().await;
    mount_accepting(&server, 201).await;

    client_for(&server)
        .send_password_changed(&recipient())
        .await
        .expect("a 201 is an acceptance");

    let request = the_one_request(&server).await;
    assert_eq!(
        header_value(&request, "content-type"),
        FORM_CONTENT_TYPE,
        "§10 fixes the encoding; a provider reading form fields out of a JSON body finds none"
    );
    let fields = form_fields(&request);
    assert_eq!(
        form_field(&fields, "To"),
        SENTINEL_TO,
        "criterion 23: the parsed number reaches the wire unchanged, `+` and all — a client that \
         normalised, trimmed or re-grouped it would send the message to a different number"
    );
    assert_eq!(
        form_field(&fields, "From"),
        SENTINEL_FROM,
        "the sender is `sms.from_number` from configuration, not a literal"
    );
    assert_eq!(
        form_field(&fields, "Body"),
        EXPECTED_MESSAGE_TEXT,
        "the text the client renders, byte for byte (see EXPECTED_MESSAGE_TEXT on why the copy \
         is deliberate)"
    );
    let names: Vec<&str> = fields.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        ["To", "From", "Body"],
        "three fields and no fourth: §10's table is the whole request, and an added field is a \
         value nobody decided to send"
    );
}

#[tokio::test]
async fn the_request_matches_every_matcher_of_the_shape_at_once() {
    // The conjunction, which the three tests above cannot give: each of them reads its *own*
    // request, so in principle a client that sent the right path to the wrong credential would
    // satisfy all three. Here one request has to satisfy every matcher simultaneously.
    //
    // The body is matched by field in the test above rather than by an exact `body_string` here,
    // because a byte-exact body pins reqwest's percent-encoding choices as well as the values,
    // and a failure would read as a wrong message when it was a library upgrade. What a matcher
    // is good at — method, path, header, credential — it carries; what wants a per-field diff
    // stays where the diff is.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(expected_path()))
        .and(basic_auth(SENTINEL_SID, SENTINEL_TOKEN))
        .and(header("content-type", FORM_CONTENT_TYPE))
        .respond_with(ResponseTemplate::new(201))
        .expect(1)
        .mount(&server)
        .await;

    let result = client_for(&server)
        .send_password_changed(&recipient())
        .await;

    // `verify` first: its panic prints the mock's unmet expectation *and* the request that was
    // actually received, which is the diff. Asserting `is_ok` first would report a classification
    // failure caused by the 404 an unmatched request gets, one step removed from the cause.
    server.verify().await;
    assert!(
        result.is_ok(),
        "the matched request is answered 201: {result:?}"
    );
}

// === Criterion 19: what the status means =======================================

#[tokio::test]
async fn a_2xx_is_a_success() {
    let server = MockServer::start().await;
    mount_accepting(&server, 201).await;

    let result = client_for(&server)
        .send_password_changed(&recipient())
        .await;

    assert!(
        result.is_ok(),
        "§10: a 2xx is the only shape that supports the claim `the message was accepted`: \
         {result:?}"
    );
}

#[tokio::test]
async fn a_4xx_is_a_failure_on_the_sms_channel() {
    let server = MockServer::start().await;
    mount_accepting(&server, 400).await;

    let result = client_for(&server)
        .send_password_changed(&recipient())
        .await;

    // That this is *distinguishable* from the 5xx below is not assertable here — both return an
    // equal value by §14's design. The distinction is in the WARN shape, pinned by
    // `a_4xx_and_a_5xx_are_distinguishable` in `src/infrastructure/notifications/sms/client.rs` and read by box 16's capture.
    assert_sms_notify_failure(result, "a refused message");
}

#[tokio::test]
async fn a_5xx_is_a_failure_and_is_not_retried() {
    let server = MockServer::start().await;
    mount_accepting(&server, 503).await;

    let result = client_for(&server)
        .send_password_changed(&recipient())
        .await;

    assert_sms_notify_failure(result, "a provider outage");
    // The retryable-looking failure is the one a client would be tempted to retry, and D31 says
    // it does not: there is no outbox and no queue, so a second attempt would be invented here.
    the_one_request(&server).await;
}

#[tokio::test]
async fn a_redirect_is_not_followed_and_the_body_is_not_replayed_to_its_target() {
    // Two decisions in `SmsClient::build`'s doc, and neither is observable without two servers.
    // A followed redirect would replay a body carrying a phone number and the message text to
    // whatever host the response named (`reqwest` strips `Authorization` across origins, not the
    // body), and it would make §10's `3xx` row unreachable — the client would classify the
    // *target's* status instead.
    let elsewhere = MockServer::start().await;
    mount_accepting(&elsewhere, 201).await;
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(
            ResponseTemplate::new(302).insert_header("location", elsewhere.uri().as_str()),
        )
        .mount(&server)
        .await;

    let result = client_for(&server)
        .send_password_changed(&recipient())
        .await;

    assert_sms_notify_failure(result, "an unfollowed redirect");
    assert!(
        elsewhere
            .received_requests()
            .await
            .expect("request recording is on by default")
            .is_empty(),
        "the redirect target received the request: a recipient number and the message body were \
         replayed to a host the provider named"
    );
}

#[tokio::test]
async fn a_provider_that_is_not_listening_is_a_failure_rather_than_a_panic() {
    // The transport row of §10's table, which no status can produce. The port is one the OS just
    // handed out and nothing is bound to any more, so the connect is refused immediately rather
    // than resolving a name or waiting for a deadline. (A port freed a microsecond ago could in
    // principle be taken by another process before the send; that would make the test flake in
    // the direction of a *different* failure, and there is no arrangement without a race that
    // does not involve assuming some port is free.)
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let address = listener.local_addr().expect("the bound address");
    drop(listener);
    let settings = sms_settings(&format!("http://{address}"));
    let client = SmsClient::build(&settings).expect("the SMS client builds from settings");

    let result = client.send_password_changed(&recipient()).await;

    assert_sms_notify_failure(result, "a provider that is not listening");
}

// === Criterion 20: the timeout =================================================

/// The timeout the client under test is configured with, in seconds.
///
/// One, because `timeout_secs` is a `u64` of seconds and `validate_sms` refuses zero — so this
/// is the shortest deadline the configuration surface can express, and the test costs about a
/// second.
const TIMEOUT_SECS: u64 = 1;

/// How long the server sits on the request. Well past [`TIMEOUT_SECS`], so a client with **no**
/// timeout — or with `reqwest`'s default, which is none at all — would take this long and fail
/// the upper bound by a wide margin rather than a narrow one.
const SERVER_DELAY: Duration = Duration::from_secs(10);

/// The floor on the elapsed time. Just under the configured deadline: timers do not fire early,
/// and anything materially faster than this is a send that failed for some *other* reason —
/// a refused connect, a rejected client build — which would otherwise pass a one-sided
/// assertion silently.
const ELAPSED_FLOOR: Duration = Duration::from_millis(900);

/// The ceiling. Three times the configured deadline, which is a deliberate choice rather than a
/// tight one, and the number in this file most likely to be argued with.
///
/// What it has to separate is ~1s (the timeout fired) from [`SERVER_DELAY`] (it did not), so any
/// value strictly between the two leaves the assertion meaningful; what it must not do is fail on
/// a loaded CI box, where a tokio timer wake and the task poll after it can be delayed by well
/// over a second under contention. **Measured**: five consecutive runs on this machine returned
/// 1.0013s, 1.0014s, 1.0013s, 1.0013s and 1.0013s, so the chosen margin is two full seconds of
/// scheduling slack over the worst observed value. The same test with `TIMEOUT_SECS` temporarily
/// raised to 3 returned 3.0012s, which is what says the elapsed time tracks the *configured*
/// deadline rather than some constant of the library's.
///
/// It would therefore flake only on a box so oversubscribed that a 1s timer landed 2s late — at
/// which point every timing assertion in the suite is already unreliable, and the answer is a
/// less loaded runner rather than an `#[ignore]` here.
const ELAPSED_CEILING: Duration = Duration::from_secs(3);

#[tokio::test]
async fn a_provider_that_never_answers_fails_within_the_configured_timeout() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(201).set_delay(SERVER_DELAY))
        .mount(&server)
        .await;
    let client = SmsClient::build(&SmsSettings {
        timeout_secs: TIMEOUT_SECS,
        ..sms_settings(&server.uri())
    })
    .expect("the SMS client builds from settings");

    let started = Instant::now();
    let result = client.send_password_changed(&recipient()).await;
    let elapsed = started.elapsed();

    assert_sms_notify_failure(result, "a provider that never answers");
    // **This is the only assertion in the suite that proves a timeout is set at all.** Without
    // it, a client with no deadline whatsoever passes the line above — ten seconds later, and
    // in production a spawned send nobody awaits would hang for as long as the provider held
    // the socket open (§10, criterion 20). The bounds' reasoning is on the two constants.
    assert!(
        elapsed >= ELAPSED_FLOOR && elapsed <= ELAPSED_CEILING,
        "the send failed after {elapsed:?}; the configured deadline is {TIMEOUT_SECS}s and the \
         server held the request for {SERVER_DELAY:?}, so anything outside \
         {ELAPSED_FLOOR:?}..={ELAPSED_CEILING:?} means the client is not using the configured \
         timeout"
    );
}

// === Criterion 21: the provider's body is never read ===========================

#[tokio::test]
async fn the_providers_error_body_reaches_no_part_of_the_returned_error() {
    // The property behind criterion 14 rather than a claim about the code as written: the
    // provider answers a 4xx whose body is the human-readable message a real provider sends,
    // quoting the recipient number back. If any of it were read — into a variable, an error, a
    // cause — the only place it could surface from an integration binary is one of the three
    // renderings below, and all three are searched.
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(
            ResponseTemplate::new(400).set_body_raw(PROVIDER_ERROR_BODY, "application/json"),
        )
        .mount(&server)
        .await;

    let result = client_for(&server)
        .send_password_changed(&recipient())
        .await;

    let error = assert_sms_notify_failure(result, "a refused message with a diagnostic body");
    // The round trip happened, so the body really was there to be read. Without this the test
    // would also pass against a client that failed before it ever connected — a `Notify` error
    // with no provider body anywhere near it, and an assertion proving nothing.
    the_one_request(&server).await;
    let rendered = format!(
        "{error} | {error:?} | {}",
        render_source_chain(&error).unwrap_or_default()
    );
    for (leaked, what) in [
        (PROVIDER_BODY_SENTINEL, "the provider's response body"),
        (
            SENTINEL_TO,
            "the recipient's number (security.md §2 [HARD])",
        ),
        (
            SENTINEL_SID,
            "the provider account identifier (criterion 14)",
        ),
        (SENTINEL_TOKEN, "the auth token"),
        (
            &server.uri(),
            "the request URL, which carries the account identifier",
        ),
    ] {
        assert!(
            !rendered.contains(leaked),
            "{what} reached the returned error: {rendered}"
        );
    }
}

// === Criterion 24: the caller this channel does not have =======================

/// The tree the census reads: every `*.rs` under `src/`, which is the whole of this crate's
/// production code — `src/lib.rs` is the library and `src/main.rs` a thin binary over it (§8).
///
/// Resolved at **compile** time from the manifest and read at **run** time, as
/// `tests/infrastructure/notifications/mod.rs`'s two censuses are, and with the same cost stated the same
/// way: this needs the source tree beside the test binary. That holds for `cargo test` and for CI,
/// which compiles from the checkout it runs; it would not hold for a binary shipped somewhere
/// else, and nothing does that with a test target.
const PRODUCTION_SRC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src");

/// The method name the census searches for, matched on identifier boundaries so that `mockall`'s
/// generated `expect_send_password_changed` is not a hit.
///
/// **Both notification traits spell their method this way**, which is the whole difficulty:
/// [`ISmsSender`]'s and `IEmailSender`'s carry one name because they carry one message (§2, §4),
/// and no text scan can resolve which trait a receiver implements. So the census does not try to
/// recognise an SMS send — it classifies *every* production line that names this method, and a
/// line nobody has classified is red. See [`CLASSIFIED_MENTIONS`].
const METHOD: &str = "send_password_changed";

/// The attribute that marks the text below it as test code rather than production code.
///
/// Matched literally. A conditional spelled any other way — `#[cfg(all(test, …))]`, a
/// `cfg_attr` — is **not** recognised and its item is scanned as production, which is the
/// fail-closed direction: the census asks for a classification it might not need rather than
/// skipping code it should have read.
const CFG_TEST: &str = "#[cfg(test)]";

/// One production line that names [`METHOD`], and what it is.
struct ClassifiedMention {
    /// The file, relative to the manifest directory.
    file: &'static str,

    /// The line, trimmed of indentation. **Exact, not a pattern.** A reworded line is a line
    /// somebody edited, and the whole value of this census is that a human looks at the edit; a
    /// pattern loose enough to survive rewording is one loose enough to match the send this test
    /// exists to forbid.
    line: &'static str,

    /// Why it is not an SMS send — printed when the mention **vanishes**, so a stale entry
    /// explains what it used to be auditing rather than just naming a line that is gone.
    why_it_is_not_a_send: &'static str,
}

/// **Every production line that names [`METHOD`], classified.** Five — and not one of them
/// calls [`ISmsSender::send_password_changed`].
///
/// The fifth is `src/utilities/workflows/worker.rs`'s, and it is the one that **moved**: the password-changed
/// notice used to be sent by a task `src/services/general/auth.rs` spawned from the reset request, and
/// is now a queued row the background delivery pass sends (spec
/// 2026-09-21-background-task-runner §16, criterion 32). The move spanned two commits rather
/// than one — the worker's call arrived with the delivery pass (task 8) and the auth service's
/// went away with the switch-over (task 19) — so this list carried a sixth, transitional entry
/// in between, which is the census doing exactly what D57 built it for: two real production
/// mentions existed, and both were classified by a human until one of them stopped existing.
///
/// The three cases a naive scan gets wrong are what this list exists to settle:
///
/// 1. **`IEmailSender` has a method of the same name, and `src/utilities/workflows/worker.rs` calls it.** A scan
///    for the bare method name matches that and fails on the day it is written. It is
///    classified here, with the argument type in the trait entries as the discriminator — email
///    takes `&str`, SMS takes `&PhoneNumber`, and that difference is visible in text where the
///    receiver's type is not.
/// 2. **`src/infrastructure/notifications/sms/client.rs` *defines* the method.** An `impl ISmsSender for SmsClient` block is
///    the one place the SMS method's name must appear; defining a method is not calling it.
/// 3. **`tests/sms.rs` calls it constantly** — every send above this section. Test sources are
///    not production sources, and that distinction is structural here rather than a rule the
///    scanner has to remember: the census reads `src/`, and this file is not in `src/`.
const CLASSIFIED_MENTIONS: &[ClassifiedMention] = &[
    ClassifiedMention {
        file: "src/core/notifications/email.rs",
        line: "async fn send_password_changed(&self, to: &str) -> Result<(), AppError>;",
        why_it_is_not_a_send: "`IEmailSender`'s declaration. `&str`, not `&PhoneNumber` — the \
                               parameter type is what tells the two traits apart in text, and it \
                               is the discriminator this census rests on",
    },
    ClassifiedMention {
        file: "src/core/notifications/sms.rs",
        line: "async fn send_password_changed(&self, to: &PhoneNumber) -> Result<(), AppError>;",
        why_it_is_not_a_send: "`ISmsSender`'s own declaration — the method this test is about. A \
                               declaration is not a call, and this is the entry that proves the \
                               census can see the SMS method at all rather than passing because \
                               it is looking in the wrong place",
    },
    ClassifiedMention {
        file: "src/infrastructure/notifications/email/mail.rs",
        line: "async fn send_password_changed(&self, to: &str) -> Result<(), AppError> {",
        why_it_is_not_a_send: "`MailTransport`'s implementation of the email declaration above",
    },
    ClassifiedMention {
        file: "src/infrastructure/notifications/sms/client.rs",
        line: "async fn send_password_changed(&self, to: &PhoneNumber) -> Result<(), AppError> {",
        why_it_is_not_a_send: "`SmsClient`'s implementation of the SMS declaration above. The \
                               method's body is here; nothing reaches it",
    },
    ClassifiedMention {
        file: "src/utilities/workflows/worker.rs",
        line: "let send = self.mail.send_password_changed(&account.email);",
        why_it_is_not_a_send: "the background worker's **call**, and it is the email one: \
                               `self.mail` is an `Arc<dyn IEmailSender>` and `&account.email` is \
                               the `String` address on the account's own row, read at send time. \
                               The queued notice is email only — D55 said \"both channels\", and \
                               the SMS half still has no recipient, no throttle and no answer to \
                               D57's verification question",
    },
];

/// **Nothing in the production code base calls [`ISmsSender::send_password_changed`]** — spec
/// criterion 24, technical-spec §8, and the enforcement mechanism §18 and §21.1 both name.
///
/// # If you are reading this because it failed
///
/// It was true when it was written, for a reason [`ISmsSender`]'s own doc argues in full and this
/// comment will not repeat: the SMS channel was built with no caller **on purpose** (§8), because
/// a caller means a phone number on an account, nothing stores one, and nothing could construct a
/// [`PhoneNumber`] to pass. "Held, uncalled" is a property of this code base, and this test is
/// what makes it a fact rather than a claim in a document.
///
/// **If you have written the first real caller, delete this test.** That is the correct move and
/// not a nuisance to be worked around: the assertion has no meaning once the channel is used, and
/// there is no weakened version of it worth keeping. Deleting it is a *deliberate* act, and that
/// is the entire design — this test exists so that the two obligations below are read at the one
/// moment they are cheap to meet.
///
/// # Two things belong in the same commit as that deletion
///
/// Neither is discoverable from the signature you just called, and `cargo build` will not raise
/// either of them.
///
/// 1. **`rl:sms:{recipient}` has to exist first** (§18) — a per-recipient throttle mirroring
///    `rl:mail:`'s, with a budget of its own, **before** the caller ships. `security.md` §9
///    `[HARD]` is one line and it is exact: *"OTP and email sends are throttled per recipient.
///    Unthrottled SMS is a bill."* (§9, at `security.md:171` — §8 and §18 both cite §11 for that
///    sentence and both are wrong; the technical spec's 2026-08-03 amendment records the
///    correction.) Neither send this slice added is throttled and both were safe for reasons that
///    do not survive a caller: the email notice can only follow a reset that was itself gated
///    three ways, and this one is bounded by having nobody to send to. **Your caller removes the
///    only bound this channel has**, and an unthrottled send is a bill whose size is chosen by
///    whoever calls your endpoint.
/// 2. **§21.1's verification question has to be answered.** An *unverified* number on an account
///    is a way to make this service text a stranger, and no throttle repairs it — a per-recipient
///    budget bounds how often this service texts that stranger, not whether it does. Verification
///    is a flow of its own: send a code, confirm it, store a `verified_at`. §21.1 was answered on
///    2026-08-03 with "not in this slice; a number on an account is its own spec", which is a
///    deferral and not a dismissal.
///
/// **The point of the tripwire is timing.** Both are cheap to design before the first caller and
/// expensive after: a throttle added afterwards is added to a live path with traffic on it, and a
/// verification flow added afterwards is a migration over numbers collected without one. Nothing
/// in the type system raises them at that moment. A red test with the argument written on it is
/// the only thing that can.
///
/// # Why this lives in `tests/sms.rs`
///
/// It is the SMS channel's file — criteria 18 to 21 are above — and the person who adds the first
/// caller opens it to write that caller's tests. A tripwire in the file they already have open is
/// one they read.
///
/// The second reason is mechanical: **a test in `tests/` is not in its own scan set.** This file
/// names [`METHOD`] several dozen times, in prose and in every send above. The same test in a
/// `#[cfg(test)]` block under `src/` would sit inside the region its own scanner deletes — which
/// would work, and is circular to reason about. From outside `src/`, nothing is skipped merely
/// for being this test, and the deletion the section above asks for takes the whole apparatus
/// with it rather than leaving an exclusion behind for somebody to wonder about.
///
/// # What it sees, and what it cannot
///
/// It reads text and cannot resolve a type, so it does not know which trait a receiver
/// implements. What it asserts is therefore a census rather than a type-level property: **the set
/// of production lines naming [`METHOD`] is exactly the set in [`CLASSIFIED_MENTIONS`], and none
/// of them is an SMS send.** Any new line — an email send included — is red until somebody says
/// which it is. That is stricter than criterion 24 asks, and it is the only form in which a text
/// scan can be honest about what it knows.
///
/// The gaps, named here rather than left for somebody to find, in `message_invariants`'s
/// style:
///
/// - **A caller outside `src/`** — another crate in some future workspace, a build script, a
///   binary elsewhere. `src/` is the whole of the production code today (§8) and that is a layout,
///   not an enforced property.
/// - **A name assembled rather than written**: a macro pasting the identifier together, or a
///   function pointer taken under one name and called under another on a line that never spells
///   this one. Neither exists here and both would pass.
/// - **A second call whose line is byte-for-byte a classified one, in the same file.** The census
///   is a set, so a duplicate collapses into the entry it matches. To hide an SMS send that way, a
///   receiver named `mail` would have to hold an `Arc<dyn ISmsSender>` on a line otherwise
///   identical to `auth.rs`'s email one, which is not an accident anybody has.
/// - **Production code the `#[cfg(test)]` skip swallows.** [`production_text`] reads layout, not
///   Rust: it skips from the attribute to the closing brace at the attribute's own indentation.
///   A multi-line string literal holding such a line would end the skip early — noisy, and
///   fail-closed, since the test lines that leak in are then unclassified — and a hand-formatted
///   item with no such closing line ends it late, hiding whatever followed. `cargo fmt --check`
///   runs ahead of `cargo test` in `scripts/ci.sh`, which is what makes the layout dependable, and
///   the skip panics rather than guessing when it runs off the end of a file. The first draft of
///   this counted braces instead and was wrong on the tree it was written against —
///   `src/services/general/localization.rs`'s test module contains a `{` inside a string literal.
///
/// The direction that is **not** a gap is a rename. If the method is renamed, the census finds
/// none of its entries and fails on the vanished direction below, rather than passing
/// quietly while scanning for a token that no longer exists.
#[test]
fn no_production_source_calls_the_sms_sender() {
    let found = mentions_in_production_sources();

    let classified: BTreeSet<String> = CLASSIFIED_MENTIONS
        .iter()
        .map(|mention| mention_fingerprint(mention.file, mention.line))
        .collect();

    let unclassified: Vec<&String> = found.difference(&classified).collect();
    assert!(
        unclassified.is_empty(),
        "{unclassified:?} names `{METHOD}` in a production source and is classified nowhere in \
         CLASSIFIED_MENTIONS. **If it is an SMS send, this test has just done its job** — read \
         this test's doc before deleting it, because §18's `rl:sms:` throttle and §21.1's \
         verification question are cheap today and expensive once the caller ships. If it is an \
         email send, or one of the five classified lines reworded or moved, add or update the \
         entry: a call on `IEmailSender` is not what criterion 24 forbids"
    );

    let vanished: Vec<String> = CLASSIFIED_MENTIONS
        .iter()
        .filter(|mention| !found.contains(&mention_fingerprint(mention.file, mention.line)))
        .map(|mention| {
            format!(
                "{}: `{}` — {}",
                mention.file, mention.line, mention.why_it_is_not_a_send
            )
        })
        .collect();
    assert!(
        vanished.is_empty(),
        "{vanished:?} is classified here but appears in no production source. Either the line was \
         reworded or moved — update the entry — or `{METHOD}` was renamed, in which case this \
         census is scanning for a token that no longer exists and criterion 24 is asserted by \
         nothing. This direction exists for the second case"
    );
}

/// `file: line`, the form both directions of the census compare and both failures print.
fn mention_fingerprint(file: &str, line: &str) -> String {
    format!("{file}: {line}")
}

/// Every production line under [`PRODUCTION_SRC`] that names [`METHOD`], as fingerprints.
///
/// "Production" is three exclusions, each of which is a statement about what the code *is* rather
/// than a convenience: a `//` comment cannot call anything, a `#[cfg(test)]` item is not compiled
/// into the binary, and a module declared `#[cfg(test)] mod name;` is a whole file of test code
/// that happens to live under `src/` — none does since D99, and one is discovered from the
/// declaration rather than named here, so it needs no edit.
fn mentions_in_production_sources() -> BTreeSet<String> {
    let root = Path::new(PRODUCTION_SRC);
    let sources: Vec<(PathBuf, String)> = rust_sources_under(root)
        .into_iter()
        .map(|path| {
            let source = fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("{} is readable: {error}", path.display()));
            (path, source)
        })
        .collect();

    let mut test_only: Vec<PathBuf> = Vec::new();
    let mut production: Vec<(&PathBuf, Vec<&str>)> = Vec::new();
    for (path, source) in &sources {
        let text = production_text(path, source);
        let directory = path.parent().unwrap_or(root);
        // `mod name;` reaches `name.rs` or `name/mod.rs` and everything under the second.
        test_only.extend(
            text.test_only_modules
                .iter()
                .map(|name| directory.join(name)),
        );
        production.push((path, text.lines));
    }

    let mut mentions = BTreeSet::new();
    for (path, lines) in production {
        if is_test_only(path, &test_only) {
            continue;
        }

        let file = relative_to_manifest(path);
        for line in lines.into_iter().filter(|line| names_the_method(line)) {
            mentions.insert(mention_fingerprint(&file, line.trim()));
        }
    }

    mentions
}

/// Every `*.rs` under `directory`, recursively.
fn rust_sources_under(directory: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(directory).unwrap_or_else(|error| {
        panic!(
            "{} is readable from the checkout this test binary was built from: {error}",
            directory.display()
        )
    });

    let mut sources = Vec::new();
    for entry in entries {
        let path = entry
            .expect("a directory entry under src/ is readable")
            .path();

        if path.is_dir() {
            sources.extend(rust_sources_under(&path));
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            sources.push(path);
        }
    }

    sources
}

/// Whether `path` is a module some file declared under `#[cfg(test)]`, or lives inside one.
fn is_test_only(path: &Path, test_only: &[PathBuf]) -> bool {
    test_only
        .iter()
        .any(|module| path == module.with_extension("rs") || path.starts_with(module))
}

/// A path as the classification writes it: relative to the manifest directory.
fn relative_to_manifest(path: &Path) -> String {
    path.strip_prefix(env!("CARGO_MANIFEST_DIR"))
        .unwrap_or(path)
        .display()
        .to_string()
}

/// Whether `line` names [`METHOD`] as a whole identifier.
///
/// The boundary check is what keeps `mockall`'s `expect_send_password_changed` out of the census:
/// it contains the method's name and is a *set-up call on a mock*, which exists only in test code
/// and would be classified noise if it reached here.
fn names_the_method(line: &str) -> bool {
    let bytes = line.as_bytes();

    line.match_indices(METHOD).any(|(index, _)| {
        let before = index.checked_sub(1).map(|previous| bytes[previous]);
        let after = bytes.get(index + METHOD.len()).copied();

        !before.is_some_and(is_identifier_byte) && !after.is_some_and(is_identifier_byte)
    })
}

/// A byte Rust would read as part of an identifier.
fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// One source file, reduced to the text that can actually do something.
///
/// Separated from the files it is aimed at so it can be tested against input designed to break
/// it — the difference between a scanner known to skip a test module and one that has merely
/// never met one.
struct ProductionText<'a> {
    /// Every line outside a `//` comment and outside a [`CFG_TEST`] item.
    lines: Vec<&'a str>,

    /// The modules this file declares as `#[cfg(test)] mod name;` — whole files of test code
    /// under `src/`, which the caller drops from the scan entirely.
    test_only_modules: Vec<&'a str>,
}

/// Split `source` into the lines that ship and the test-only modules it declares.
///
/// `//` lines go first and unconditionally: `src/` discusses `send_password_changed` in prose
/// constantly — the trait doc, the impl doc, the module docs of both notify halves — and every one
/// of those mentions is a sentence about the method rather than a call to it.
///
/// A [`CFG_TEST`] item is then skipped whole — to the closing brace **at the attribute's own
/// indentation**, or to the first `;` for an item that opens no block (every test-module
/// declaration, since D99).
///
/// **Indentation rather than brace counting, and that is not a shortcut.** Counting braces is the
/// obvious implementation and it was wrong on this tree before D99:
/// `src/services/general/localization.rs`'s test module contains
/// `from_str::<Vec<LanguageSummary>>("{")`, a `{` inside a string literal, and a
/// counter that does not lex string literals runs from there to the end of the file — swallowing
/// whatever production code followed. Indentation leans instead on a property this repository
/// enforces on every commit: `cargo fmt --check` is the first line of `scripts/ci.sh`, so a
/// top-level item's closing brace is at column 0 and a nested one's is at its own indent, always.
/// It panics rather than guessing if the item never ends, because a skip that silently ran to the
/// end of a file would swallow production code and the census would go quietly green.
fn production_text<'a>(path: &Path, source: &'a str) -> ProductionText<'a> {
    let lines: Vec<&str> = source.lines().collect();
    let mut kept = Vec::new();
    let mut test_only_modules = Vec::new();
    let mut index = 0;

    while index < lines.len() {
        let line = lines[index];

        if line.trim_start().starts_with("//") {
            index += 1;
        } else if line.trim_start().starts_with(CFG_TEST) {
            let (end, declared) = end_of_item(path, &lines, index);
            test_only_modules.extend(declared);
            index = end + 1;
        } else {
            kept.push(line);
            index += 1;
        }
    }

    ProductionText {
        lines: kept,
        test_only_modules,
    }
}

/// The index of the last line of the item beginning at `start`, and the module it declares if it
/// is a `mod name;` rather than a block.
fn end_of_item<'a>(path: &Path, lines: &[&'a str], start: usize) -> (usize, Option<&'a str>) {
    let attribute = lines[start];
    let indent = &attribute[..attribute.len() - attribute.trim_start().len()];
    let closing_brace = format!("{indent}}}");
    let mut opened = false;

    for (index, line) in lines.iter().enumerate().skip(start) {
        if line.trim_start().starts_with("//") {
            continue;
        }

        // Before any block opens, a `;` ends the item: `mod name;`, a `use`, a `const`.
        if !opened && line.trim_end().ends_with(';') {
            return (index, module_declared_in(line));
        }

        opened |= line.contains('{');
        if opened && line.trim_end() == closing_brace {
            return (index, None);
        }
    }

    panic!(
        "{}: the `{CFG_TEST}` item at line {} never ends — nothing below it is a `}}` at its own \
         indentation. This scanner reads layout rather than parsing Rust, and it is `cargo fmt \
         --check` that makes layout dependable; a hand-formatted item, or a multi-line string \
         literal holding such a line, is the likely cause",
        path.display(),
        start + 1
    )
}

/// The module `line` declares, if it declares one: the identifier in `mod name;`.
fn module_declared_in(line: &str) -> Option<&str> {
    let (_, rest) = line.split_once("mod ")?;
    let rest = rest.trim_start();
    let end =
        rest.find(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))?;
    let (name, remainder) = rest.split_at(end);

    remainder.trim_start().starts_with(';').then_some(name)
}

/// The fixture the two scanner tests read: every shape the census has to tell apart, in one
/// string, including the three near-misses [`CLASSIFIED_MENTIONS`] names.
const SCANNER_FIXTURE: &str = "//! A module doc naming send_password_changed in prose.\n\
                               /// An intra-doc link to [`ISmsSender::send_password_changed`].\n\
                               #[cfg(test)]\n\
                               mod message_invariants;\n\
                               async fn send_password_changed(&self, to: &PhoneNumber) {\n\
                               mail.send_password_changed(&to).await;\n\
                               #[cfg(test)]\n\
                               mod tests {\n\
                               sms.send_password_changed(&number).await;\n\
                               mock.expect_send_password_changed();\n\
                               }\n";

#[test]
fn the_scanner_keeps_a_definition_and_a_call_and_drops_comments_and_test_blocks() {
    let production = production_text(Path::new("fixture.rs"), SCANNER_FIXTURE);

    let named: Vec<&str> = production
        .lines
        .into_iter()
        .filter(|line| names_the_method(line))
        .collect();

    assert_eq!(
        named,
        vec![
            "async fn send_password_changed(&self, to: &PhoneNumber) {",
            "mail.send_password_changed(&to).await;",
        ],
        "the census reads the two lines that are code and skips the two that are prose, the SMS \
         call inside `#[cfg(test)]`, and `expect_send_password_changed` — which shares the \
         method's name and is a mock's set-up"
    );
}

#[test]
fn the_scanner_reports_a_cfg_test_module_declaration_as_test_only() {
    let production = production_text(Path::new("fixture.rs"), SCANNER_FIXTURE);

    assert_eq!(
        production.test_only_modules,
        vec!["message_invariants"],
        "a module declared under `#[cfg(test)]` is a whole file of test code, and the census has \
         to drop the file rather than the declaration"
    );
}
