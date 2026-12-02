//! The auth rate limit, exercised through the assembled router against a real Redis
//! (D22, technical-spec §13, security §9 [HARD]).
//!
//! What the unit tests of `src/` cannot cover, and this file exists for: the counter itself.
//! `controllers/auth.rs`'s unit tests prove the *handler* refuses when a mocked limiter says
//! so; `services/general/rate_limit.rs`'s prove the fail-closed path against a dead port. Neither
//! touches a real counter, so neither can show that a threshold is actually reached, that the
//! 429 carries `RATE_LIMITED`, or — the [HARD] property — that the per-account and per-source
//! dimensions are genuinely independent. All three need a live store, so they live here.
//!
//! The third dimension, `rl:mail:{email}`, arrives with the password-reset slice and is
//! exercised at the bottom of this file **without a router**, because the two endpoints that
//! will charge it are not mounted yet. Those tests call [`RedisRateLimiter`] directly: the
//! subject under test is the counter, which is exactly what this binary exists for, and
//! routing it through a handler adds nothing once the handler exists to route it through
//! (`tests/password_reset.rs` covers that end). They move here rather than into
//! `src/services/general/rate_limit.rs`'s `#[cfg(test)]` module for the reason stated above — a live
//! store is what they need, and the unit tier deliberately has none.
//!
//! Shape of each test: build the real router over a real [`RedisRateLimiter`] and a real
//! `AuthService` whose database is a [`MockDatabase`] returning "no such user", then drive
//! requests through `oneshot`. Every admitted sign-in therefore ends in 401
//! `INVALID_CREDENTIALS`, and a refused one in 429 `RATE_LIMITED` — two clearly distinct
//! outcomes, so "the limit tripped" is never confused with "something else failed".
//!
//! Two details that are load-bearing rather than incidental:
//!
//! - **`ConnectInfo` is inserted by hand.** The server path installs it with
//!   `into_make_service_with_connect_info` (`main.rs`), which `oneshot` does not run; the
//!   `ClientAddr` extractor reads the value out of the request extensions either way, so putting
//!   it there directly is both faithful and what lets one test present several different source
//!   addresses without opening sockets from several addresses.
//! - **Every key is unique per run.** The counters live in a shared Redis that outlives the
//!   test process, so a fixed email or IP would make a second `cargo test` inside the window
//!   start half-way through its budget. Each test draws a fresh nonce, which also keeps the
//!   binary's own tests from colliding when they run concurrently.
//!
//! **The public reads join this file at the bottom** (D72, public-read technical-spec §10;
//! openapi-document technical-spec §5, §7). They are a fourth dimension with a shape of its own:
//! one flat bucket per source across all five of them — three catalogue reads and two
//! documentation reads, `GET /openapi.json` and the `GET /docs` page that renders it — charged by
//! a layer at the *mounting* rather than inside a handler, and failing **open** where every
//! dimension above it fails closed. They also bring
//! the route census with them — the instrument that makes "which routes are rate-limited" a
//! question with a written answer. Their block says the rest.
//!
//! [`RedisRateLimiter`]: rust_backend::services::general::rate_limit::RedisRateLimiter
//! [`MockDatabase`]: sea_orm::MockDatabase

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use rust_backend::core::entities::user;
use rust_backend::core::services::general::rate_limit::{Endpoint, IRateLimiter};
use rust_backend::core::settings::config::Settings;
use rust_backend::core::settings::error::AppError;
use rust_backend::services::general::rate_limit::RedisRateLimiter;
use rust_backend::utilities::redis::RedisHandle;
use rust_backend::utilities::redis::operations::{BackoffKeys, BackoffPolicy};
use rust_backend::web::startup;
use sea_orm::{DatabaseBackend, MockDatabase};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Error as WsError;
use tower::ServiceExt;

/// The window every test configures. Long enough that no counter can expire mid-test (which
/// would silently reset a budget and make an assertion pass for the wrong reason), short
/// enough that a leftover key from a failed run ages out within the minute.
const WINDOW_SECS: u64 = 60;

/// How many "no such user" reads the mocked database is prepared to answer. Comfortably more
/// than any test admits past the limiter; running out would surface as a 500 rather than the
/// expected 401, which the assertions would catch rather than absorb.
const MOCKED_READS: usize = 32;

/// Distinguishes concurrently-running tests within one process. Combined with the process's
/// start time below, this is what makes every Redis key in this file unique per run.
static NONCE: AtomicU64 = AtomicU64::new(0);

/// A fresh discriminator for one test's keys — unique across tests in this binary and across
/// runs of the binary.
fn nonce() -> u64 {
    let within_run = NONCE.fetch_add(1, Ordering::Relaxed);
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos() as u64);

    since_epoch.wrapping_mul(1_000).wrapping_add(within_run)
}

/// An email nobody else will use, so the `rl:acct:{email}` counter behind it is this test's
/// alone.
fn unique_email(label: &str) -> String {
    format!("rl-{label}-{}@example.com", nonce())
}

/// The same address with its domain shouted — a spelling that differs from `email` in case
/// alone, which D27 makes the *same* address everywhere below the DTO boundary, the
/// `rl:acct:{email}` key included.
fn with_shouted_domain(email: &str) -> String {
    let (local, domain) = email
        .split_once('@')
        .expect("a fixture address has a domain part");

    format!("{local}@{}", domain.to_uppercase())
}

/// An address nobody else will use, so the `rl:src:{endpoint}:{ip}` counter behind it is this
/// test's alone. Drawn from the IPv6 documentation prefix (RFC 3849), which is both
/// unroutable and roomy enough to give every call a distinct address.
///
/// The nonce is in the network half, `2001:db8:{x}:{y}::1`, because a per-source limit counts an
/// IPv6 client by its /64 (D101): with the nonce below the /64 every address this returned would
/// be the one key `2001:db8::`.
fn unique_source() -> SocketAddr {
    let n = nonce();
    let ip: IpAddr = format!("2001:db8:{:x}:{:x}::1", (n >> 16) & 0xffff, n & 0xffff)
        .parse()
        .expect("a valid documentation address");

    SocketAddr::new(ip, 54_321)
}

/// Settings with the two thresholds under test set explicitly, over the inert defaults.
fn test_settings(per_account: u32, per_source: u32) -> Settings {
    let mut settings = common::mock_settings();
    // The Argon2 floor, not the production cost. Every admitted sign-in here spends one
    // dummy-hash verification, and these tests care about counters rather than KDF cost —
    // production parameters would add seconds for no coverage.
    settings.auth.argon2_memory_kib = 8;
    settings.auth.argon2_iterations = 1;
    settings.auth.rate_per_account_max_attempts = per_account;
    settings.auth.rate_per_account_window_secs = WINDOW_SECS;
    settings.auth.rate_per_source_max_attempts = per_source;
    settings.auth.rate_per_source_window_secs = WINDOW_SECS;
    settings
}

/// The real router over a real limiter, a real `AuthService`, and a database that answers
/// every user lookup with "no rows".
///
/// The mocked reads are what make an *admitted* sign-in land on 401 `INVALID_CREDENTIALS`:
/// `AuthService::login` finds no account, spends the timing-parity dummy verification, and
/// returns the opaque credential failure. That gives each request one of exactly two
/// outcomes, 401 or 429, so no assertion has to distinguish "limited" from "broke".
async fn router(per_account: u32, per_source: u32) -> Router {
    router_over(test_settings(per_account, per_source)).await
}

/// The same router over settings a caller has adjusted further — the escalation suite at the
/// bottom of this file needs the backoff fields set, and every test above needs them left
/// exactly where `mock_settings` puts them.
async fn router_over(settings: Settings) -> Router {
    let connection = MockDatabase::new(DatabaseBackend::Postgres)
        .append_query_results(vec![Vec::<user::Model>::new(); MOCKED_READS])
        .into_connection();

    // The real limiter over the real cache — the whole point of this binary. `test_cache`
    // pings, so an unreachable Redis fails the test loudly instead of quietly exercising the
    // fail-closed path and "proving" a limit that never counted anything.
    let state = common::app_state(settings, connection, common::test_cache().await).await;

    startup::build(state).expect("router builds")
}

/// `POST /api/auth/login` as `source`, with `email`, through the whole router.
///
/// The `ConnectInfo` extension stands in for what
/// `into_make_service_with_connect_info::<SocketAddr>()` installs on the server path
/// (`main.rs`) — the `ClientAddr` extractor reads the same extension either way.
async fn login(router: &Router, source: SocketAddr, email: &str) -> (StatusCode, String) {
    let body = format!(r#"{{"email":"{email}","password":"abcdefgh"}}"#);
    post(router, "/api/auth/login", source, body).await
}

/// `POST /api/auth/register` as `source`, with `email`.
async fn register(router: &Router, source: SocketAddr, email: &str) -> (StatusCode, String) {
    let body = format!(r#"{{"email":"{email}","password":"abcdefgh","fullName":"A Person"}}"#);
    post(router, "/api/auth/register", source, body).await
}

/// One JSON POST through the router from a chosen peer address.
async fn post(
    router: &Router,
    path: &str,
    source: SocketAddr,
    body: String,
) -> (StatusCode, String) {
    let mut request = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .expect("a valid request");
    request.extensions_mut().insert(ConnectInfo(source));

    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("the router responds");

    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("the body collects")
        .to_bytes();

    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// One request through the router from `peer`, carrying `X-Forwarded-For: {client}` — [`post`],
/// or [`get`] when `method` is `GET`, plus the one header `server.trusted_proxies` decides
/// whether to believe (edge-hardening technical-spec §4, D101).
///
/// Every caller draws **both** addresses from [`unique_source`], the peer's included: either one
/// can be the key the request is counted on, depending on whether the router's list names the
/// peer, and a fixed address would carry a budget from the last run into this one.
async fn forwarded(
    router: &Router,
    method: &str,
    path: &str,
    peer: SocketAddr,
    client: SocketAddr,
    body: String,
) -> (StatusCode, String) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", client.ip().to_string())
        .body(Body::from(body))
        .expect("a valid request");
    request.extensions_mut().insert(ConnectInfo(peer));

    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("the router responds");

    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("the body collects")
        .to_bytes();

    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn the_per_account_limit_trips_with_429_rate_limited() {
    // Three attempts allowed per account; the per-source budget is set far higher so it
    // cannot be what refuses the fourth request.
    let router = router(3, 1_000).await;
    let email = unique_email("account-trips");
    let source = unique_source();

    for attempt in 1..=3 {
        let (status, body) = login(&router, source, &email).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "attempt {attempt} is within the budget and must reach the service: {body}"
        );
    }

    let (status, body) = login(&router, source, &email).await;

    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    // The stable code the client branches on, not the message (D6).
    assert_eq!(
        body,
        r#"{"error":{"code":"RATE_LIMITED","message":"rate limited"}}"#
    );
    // Nothing about the subject may travel back to the caller — the email is in the key, and
    // the key is not in the response (security §2, §11).
    assert!(
        !body.contains(&email),
        "the refusal must not echo the account it is throttling: {body}"
    );
}

#[tokio::test]
async fn every_casing_of_one_address_charges_the_same_account_budget() {
    // The rate-limit half of D27, and the only test that can catch it. `check_account`
    // deliberately does not normalise: it keys `rl:acct:{email}` off the value it is handed,
    // which is `LoginRequest::email` — already trimmed and lowercased at deserialization.
    // Three spellings therefore charge one counter. Were each casing its own bucket, the
    // budget would be three attempts *per spelling* against an address with unbounded
    // spellings, and the fourth request below would be the first against its own key and
    // come back 401. The per-source budget is far higher, so only the account counter can
    // produce the 429.
    let router = router(3, 1_000).await;
    let email = unique_email("casing-shares-one-bucket");
    let source = unique_source();

    let spellings = [
        email.clone(),
        email.to_uppercase(),
        format!("  {}  ", with_shouted_domain(&email)),
    ];
    for (index, spelling) in spellings.iter().enumerate() {
        let (status, body) = login(&router, source, spelling).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "attempt {} is within the shared budget and must reach the service: {body}",
            index + 1
        );
    }

    let (status, body) = login(&router, source, &email).await;

    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "three attempts spread across three casings must exhaust one budget, not three: {body}"
    );
}

#[tokio::test]
async fn the_per_source_limit_trips_with_429_rate_limited() {
    // The mirror: two attempts allowed per source, an enormous per-account budget, and a
    // *different* email on every request — so nothing but the source counter can refuse.
    let router = router(1_000, 2).await;
    let source = unique_source();

    for attempt in 1..=2 {
        let (status, body) = login(&router, source, &unique_email("source-trips")).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "attempt {attempt} is within the budget and must reach the service: {body}"
        );
    }

    let (status, body) = login(&router, source, &unique_email("source-trips")).await;

    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        body,
        r#"{"error":{"code":"RATE_LIMITED","message":"rate limited"}}"#
    );
}

#[tokio::test]
async fn an_exhausted_account_stays_limited_from_a_fresh_source() {
    // The [HARD] half of security §9 that a per-source limit alone cannot deliver: once an
    // account's budget is spent, moving to a new address does not restore it. This is the
    // distributed-attack case — many sources, one account.
    let router = router(2, 1_000).await;
    let email = unique_email("distributed");

    for attempt in 1..=2 {
        // A different source every time, so the per-source counters are all at one.
        let (status, body) = login(&router, unique_source(), &email).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "attempt {attempt} is within the account budget: {body}"
        );
    }

    let (status, _) = login(&router, unique_source(), &email).await;

    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "the account budget must follow the account, not the source"
    );
}

#[tokio::test]
async fn an_exhausted_source_stays_limited_against_a_fresh_account() {
    // The other half: one source spraying many accounts is refused on the source dimension
    // even though every account it named is untouched. Per-account alone would miss this.
    let router = router(1_000, 2).await;
    let source = unique_source();

    for attempt in 1..=2 {
        let (status, body) = login(&router, source, &unique_email("spray")).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "attempt {attempt} is within the source budget: {body}"
        );
    }

    let fresh = unique_email("spray-fresh");
    let (status, _) = login(&router, source, &fresh).await;

    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "the source budget must follow the source, not the account"
    );
}

#[tokio::test]
async fn a_limited_account_does_not_limit_a_different_account_from_the_same_source() {
    // Independence in the direction that matters for availability: exhausting one account's
    // budget must not lock every other user behind the same NAT out of signing in. The
    // per-source budget is generous, so only the per-account counter can refuse here.
    let router = router(2, 1_000).await;
    let victim = unique_email("victim");
    let bystander = unique_email("bystander");
    let source = unique_source();

    for _ in 1..=2 {
        let (status, _) = login(&router, source, &victim).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    let (limited, _) = login(&router, source, &victim).await;
    let (unaffected, _) = login(&router, source, &bystander).await;

    assert_eq!(limited, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        unaffected,
        StatusCode::UNAUTHORIZED,
        "a second account from the same source must keep its own budget"
    );
}

#[tokio::test]
async fn each_endpoint_carries_its_own_source_budget() {
    // The endpoint is part of the source key (`rl:src:{endpoint}:{ip}`), so spending the
    // sign-in budget must leave registration's intact — otherwise one noisy endpoint would
    // take the others down with it.
    let router = router(1_000, 2).await;
    let source = unique_source();

    for _ in 1..=2 {
        let (status, _) = login(&router, source, &unique_email("per-endpoint")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    let (login_limited, _) = login(&router, source, &unique_email("per-endpoint")).await;
    let (register_status, register_body) =
        register(&router, source, &unique_email("per-endpoint-reg")).await;

    assert_eq!(login_limited, StatusCode::TOO_MANY_REQUESTS);
    assert_ne!(
        register_status,
        StatusCode::TOO_MANY_REQUESTS,
        "registration must not be refused on sign-in's exhausted counter: {register_body}"
    );
}

#[tokio::test]
async fn a_malformed_body_is_still_counted_against_the_source() {
    // The source check runs before the body is validated (`controllers/auth.rs`), so junk traffic
    // is throttled. If validation ran first, an attacker could keep a source's counter at
    // zero by sending unparseable bodies and never be limited for the load.
    let router = router(1_000, 2).await;
    let source = unique_source();

    for _ in 1..=2 {
        let (status, _) = post(
            &router,
            "/api/auth/login",
            source,
            "not json at all".to_owned(),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "a malformed body is 422 at the boundary"
        );
    }

    let (status, _) = login(&router, source, &unique_email("junk")).await;

    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "the malformed attempts must have been counted against the source"
    );
}

// ---------------------------------------------------------------------------------------
// The recipient dimension (`rl:mail:{email}`) — password-reset technical-spec §12, D33.
//
// No router: `forgot-password` and `reset-password` are not mounted yet, so these drive the
// limiter directly. Everything above this line goes through `startup::build`; everything below
// asserts on the counter itself.
// ---------------------------------------------------------------------------------------

/// A threshold high enough that the dimension carrying it cannot be what refuses anything —
/// so a test asserting on one counter is never satisfied by another tripping first.
const UNREACHABLE_THRESHOLD: u32 = 1_000;

/// The real limiter over the real cache, with all three thresholds set explicitly.
///
/// All three, not just the two a given test exercises: a dimension left at a default is a
/// dimension that could refuse a request the test believes was admitted on the merits, and
/// every assertion below distinguishes "this counter tripped" from "some counter tripped".
///
/// `test_cache` pings, so an unreachable Redis fails loudly here rather than quietly
/// exercising the fail-closed path and "proving" a limit that never counted anything — the
/// same guard `router` relies on.
async fn limiter(per_recipient: u32, per_source: u32, per_account: u32) -> RedisRateLimiter {
    let mut settings = common::mock_settings();
    settings.auth.rate_per_recipient_max_attempts = per_recipient;
    settings.auth.rate_per_recipient_window_secs = WINDOW_SECS;
    settings.auth.rate_per_source_max_attempts = per_source;
    settings.auth.rate_per_source_window_secs = WINDOW_SECS;
    settings.auth.rate_per_account_max_attempts = per_account;
    settings.auth.rate_per_account_window_secs = WINDOW_SECS;

    RedisRateLimiter::new(common::test_cache().await, Arc::new(settings))
}

/// Whether a limiter answer was the 429 refusal, so an assertion reads as a claim about the
/// limit rather than about `Result`.
fn refused(outcome: &Result<(), AppError>) -> bool {
    matches!(outcome, Err(AppError::RateLimited))
}

#[tokio::test]
async fn the_per_recipient_limit_trips_at_its_own_threshold() {
    // The mailbomb bound, and the counter the six-digit code's security margin rests on
    // (password-reset technical-spec §12): three messages an hour is what caps code
    // *generation*, and therefore what caps how many five-guess budgets an attacker can buy.
    //
    // The other two thresholds are out of reach, so this also pins that `check_recipient`
    // reads `rate_per_recipient_max_attempts` and not a neighbour's: were it wired to either,
    // the fourth message below would be admitted.
    let limiter = limiter(3, UNREACHABLE_THRESHOLD, UNREACHABLE_THRESHOLD).await;
    let email = unique_email("recipient-trips");

    for message in 1..=3 {
        let outcome = limiter.check_recipient(&email).await;
        assert!(
            outcome.is_ok(),
            "message {message} is within the recipient budget: {outcome:?}"
        );
    }

    let outcome = limiter.check_recipient(&email).await;

    assert!(
        refused(&outcome),
        "the fourth message must be refused: {outcome:?}"
    );
}

#[tokio::test]
async fn the_recipient_counter_is_independent_of_the_source_counter() {
    // The [HARD] property, in both directions. `forgot-password` charges source *and*
    // recipient (§12), so the two counters have to be genuinely separate key spaces: were
    // they one, a single mailbox's three-an-hour budget would silently become the whole
    // endpoint's budget for that IP, and a shared NAT would take every user behind it down
    // with the first person to request a reset.
    let limiter = limiter(2, 2, UNREACHABLE_THRESHOLD).await;
    let email = unique_email("recipient-vs-source");
    let ip = unique_source().ip();

    // Spend the recipient budget without touching this source's counter.
    for _ in 1..=2 {
        assert!(limiter.check_recipient(&email).await.is_ok());
    }
    let recipient_spent = limiter.check_recipient(&email).await;

    // The source is untouched and must still admit, twice.
    let source_first = limiter.check_source(Endpoint::ForgotPassword, ip).await;
    let source_second = limiter.check_source(Endpoint::ForgotPassword, ip).await;
    // Now the source is spent; a *fresh* mailbox must still be admitted by its own counter.
    let source_spent = limiter.check_source(Endpoint::ForgotPassword, ip).await;
    let fresh_recipient = limiter.check_recipient(&unique_email("fresh")).await;

    assert!(
        refused(&recipient_spent),
        "the recipient budget must trip on its own: {recipient_spent:?}"
    );
    assert!(
        source_first.is_ok() && source_second.is_ok(),
        "an exhausted recipient must not spend the source budget: {source_first:?} / {source_second:?}"
    );
    assert!(
        refused(&source_spent),
        "the source budget must still trip on its own: {source_spent:?}"
    );
    assert!(
        fresh_recipient.is_ok(),
        "an exhausted source must not spend another mailbox's budget: {fresh_recipient:?}"
    );
}

#[tokio::test]
async fn a_flooded_recipient_does_not_limit_a_different_recipient() {
    // Availability in the direction that matters: one address being sprayed must not stop
    // anybody else from asking for a reset. `rl:mail:` is keyed per mailbox, so this is the
    // assertion that the key really carries the address and is not a per-endpoint global.
    let limiter = limiter(2, UNREACHABLE_THRESHOLD, UNREACHABLE_THRESHOLD).await;
    let flooded = unique_email("flooded");
    let bystander = unique_email("bystander-mailbox");

    for _ in 1..=2 {
        assert!(limiter.check_recipient(&flooded).await.is_ok());
    }

    let flooded_outcome = limiter.check_recipient(&flooded).await;
    let bystander_outcome = limiter.check_recipient(&bystander).await;

    assert!(refused(&flooded_outcome), "{flooded_outcome:?}");
    assert!(
        bystander_outcome.is_ok(),
        "a second mailbox keeps its own budget: {bystander_outcome:?}"
    );
}

#[tokio::test]
async fn flooding_a_recipient_does_not_spend_that_accounts_sign_in_allowance() {
    // **D33, and the reason neither reset endpoint charges `rl:acct:`.** This is the test to
    // read before "fixing" that omission. `rl:mail:` and `rl:acct:` are distinct key spaces,
    // so a stranger who knows an address can spend its reset-request budget to exhaustion —
    // which is the point of the mailbomb limit — and the owner's ability to *sign in* is
    // untouched. Were the two one bucket, or were `forgot-password` to charge the account
    // dimension, an unauthenticated request with no credential of any kind would lock a known
    // account out of the front door: a denial of service handed out for free.
    //
    // The integration suite proves the same property through the router with a real sign-in
    // landing mid-spray; this proves it at the counter, where the key spaces actually live.
    //
    // **The account budget is deliberately one attempt.** That is what makes this test bite
    // rather than merely read well: if `check_recipient` were pointed at `rl:acct:` — the
    // single-character edit a well-meaning reader might make — the flood below would leave
    // that key at three, and the one sign-in attempt the victim is allowed would come back
    // refused. With a generous account budget the same mistake sails straight through, since
    // the shared key would still be far under the threshold. One is the only value that
    // catches it.
    let limiter = limiter(2, UNREACHABLE_THRESHOLD, 1).await;
    let victim = unique_email("acct-untouched");

    for _ in 1..=2 {
        assert!(limiter.check_recipient(&victim).await.is_ok());
    }
    let reset_refused = limiter.check_recipient(&victim).await;

    // The victim's single sign-in attempt, arriving after the flood. Refused here means the
    // flood spent it, which is precisely the free denial of service D33 rules out.
    let sign_in = limiter.check_account(&victim).await;

    assert!(
        refused(&reset_refused),
        "the recipient budget is spent, as the flood intends: {reset_refused:?}"
    );
    assert!(
        sign_in.is_ok(),
        "spending a mailbox's reset budget must not touch its sign-in allowance: {sign_in:?}"
    );
}

// ---------------------------------------------------------------------------------------
// The escalating-backoff store primitives — escalating-backoff technical-spec §4, §5.
//
// No router and no limiter: these drive [`RedisHandle`]'s two new scripts directly, for the
// same two reasons the recipient block above drives the limiter directly. The subject under
// test is the script — what it sets, what it refuses to increment, what its arithmetic
// produces — and nothing above it is wired to it yet. The limiter-tier and end-to-end
// escalation suites are later boxes of the same spec and belong to `test-agent`.
//
// Why they are here rather than in `src/utilities/redis/operations.rs`'s `#[cfg(test)]` module: every
// property below needs a live store, and that tier deliberately has none. It keeps exactly
// the case a dead port can prove — that an unreachable cache surfaces an error and never a
// silent admit — and that split is stated in a comment at both ends.
//
// Every key carries the per-run nonce the rest of this file uses, and here it is not merely
// hygiene: the escalation step lives for `generation_ttl` and the penalty for the delay it
// earned, so a fixed subject would inherit a previous run's step and be asserted against the
// wrong rung of the curve.
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn the_guarded_increment_counts_like_the_flat_counter_when_no_penalty_exists() {
    // The path every ordinary request takes, and the one that must not regress: with no
    // penalty key in force the guarded script is the flat fixed-window counter plus a TTL read
    // that answers zero. A `TTL` on a missing key is Redis's -2, so this also pins the
    // normalisation — were -2 passed through, the caller would see a "positive" delay of…
    // whatever a negative number becomes on the way into a `u64`, and refuse every first
    // request it ever saw.
    let cache = common::test_cache().await;
    let counter = format!("rl:test:guarded-{}", nonce());
    let penalty = format!("rlp:test:guarded-{}", nonce());

    let first = increment(&cache, &penalty, &counter).await;
    let second = increment(&cache, &penalty, &counter).await;

    assert_eq!(
        first,
        (0, 1),
        "the first request of a window with no penalty is (no delay, count 1)"
    );
    assert_eq!(
        second,
        (0, 2),
        "the second must count, not restart: the window is anchored to the first increment"
    );
}

/// One guarded increment over a 60-second flat window, as `(penalty_ttl_secs, count)`.
///
/// The window is long enough that no counter under test can expire mid-test — an expiry
/// would silently restart a budget and make an assertion pass for the wrong reason.
async fn increment(cache: &RedisHandle, penalty: &str, counter: &str) -> (u64, u64) {
    cache
        .incr_in_window_unless_penalised(penalty, counter, Duration::from_secs(WINDOW_SECS))
        .await
        .expect("the guarded increment reaches the test cache")
}

/// The first delay of the curve these tests are written against, in seconds.
///
/// Deliberately not the one-second base the spec's *escalation suite* uses. That suite proves
/// a delay ends by itself and has to sleep through one to do it; nothing in this block sleeps
/// at all — the whole curve is read off what the script returns and off the TTL it set — so a
/// short base buys nothing here and costs the one thing that would make these flaky: a
/// one-second penalty can expire between the line that earns it and the line that reads it
/// back, on a CI box under load. Sixty cannot.
const BACKOFF_BASE_SECS: u64 = 60;

/// The ceiling, two doublings above the base: the curve is 60, 120, 240, 240.
const BACKOFF_CEILING_SECS: u64 = 240;

/// One subject's four keys, unique to this run.
///
/// The escalation step outlives the process by `generation_ttl` and the penalty by the delay
/// it earned, so a fixed subject would start a second `cargo test` part-way up the curve and
/// every assertion about which rung it is on would be asserting about the previous run.
struct BackoffSubject {
    failures: String,
    step: String,
    penalty: String,
    counter: String,
}

impl BackoffSubject {
    fn new(label: &str) -> Self {
        let n = nonce();

        Self {
            failures: format!("rlf:test:{label}-{n}"),
            step: format!("rlg:test:{label}-{n}"),
            penalty: format!("rlp:test:{label}-{n}"),
            counter: format!("rl:test:{label}-{n}"),
        }
    }

    /// The three escalation keys, as the handle takes them. The flat counter is deliberately
    /// not among them — the clear must not touch it (technical-spec §3).
    fn keys(&self) -> BackoffKeys<'_> {
        BackoffKeys {
            failures: &self.failures,
            step: &self.step,
            penalty: &self.penalty,
        }
    }
}

/// A policy on the 60 / 120 / 240 curve, with the failure threshold under test.
///
/// The two TTLs are long enough to outlive any test in this file: a tally or a step expiring
/// mid-test would reset a subject and make an assertion pass for a reason that has nothing to
/// do with the script.
fn backoff_policy(failure_threshold: u32) -> BackoffPolicy {
    BackoffPolicy {
        failure_window: Duration::from_secs(WINDOW_SECS),
        failure_threshold,
        generation_ttl: Duration::from_secs(WINDOW_SECS * 5),
        base: Duration::from_secs(BACKOFF_BASE_SECS),
        ceiling: Duration::from_secs(BACKOFF_CEILING_SECS),
    }
}

/// One failure report, as the delay in seconds it set (`0` when nothing escalated).
async fn report_failure(
    cache: &RedisHandle,
    subject: &BackoffSubject,
    policy: BackoffPolicy,
) -> u64 {
    cache
        .record_failure(subject.keys(), policy)
        .await
        .expect("the failure report reaches the test cache")
}

/// Fill one whole failure window — `policy.failure_threshold` failures — and hand back the
/// delay the last of them earned.
async fn fill_the_failure_window(
    cache: &RedisHandle,
    subject: &BackoffSubject,
    policy: BackoffPolicy,
) -> u64 {
    let mut delay = 0;
    for _ in 0..policy.failure_threshold {
        delay = report_failure(cache, subject, policy).await;
    }

    delay
}

#[tokio::test]
async fn failures_below_the_threshold_earn_no_penalty() {
    // The property that keeps this mechanism off the person who mistypes their password: a
    // subject that fails, but not a whole window's worth, is not delayed at all and its flat
    // budget is spent exactly as it was before this slice existed.
    let cache = common::test_cache().await;
    let subject = BackoffSubject::new("below-threshold");
    let policy = backoff_policy(3);

    let first = report_failure(&cache, &subject, policy).await;
    let second = report_failure(&cache, &subject, policy).await;

    let (penalty_ttl, count) = increment(&cache, &subject.penalty, &subject.counter).await;

    assert_eq!(first, 0, "one failure short of a window earns no delay");
    assert_eq!(second, 0, "nor does the one below the threshold");
    assert_eq!(
        penalty_ttl, 0,
        "no penalty may exist below the threshold: {penalty_ttl}s were set"
    );
    assert_eq!(
        count, 1,
        "and the admission path must still count the attempt"
    );
}

#[tokio::test]
async fn the_threshold_earns_the_base_delay_and_stops_the_counting() {
    // Two properties of one moment, which is why they are asserted together: reaching the
    // threshold sets the *first* delay of the curve, and the request that meets that penalty
    // is refused **without** spending the subject's next flat window (§15 decision 12). The
    // second is the one worth reading twice — a penalised subject's traffic is the traffic an
    // attacker controls, so it costs a read and not a write.
    let cache = common::test_cache().await;
    let subject = BackoffSubject::new("at-threshold");
    let policy = backoff_policy(3);

    // One admitted request before the penalty, so "the counter did not move" is a claim about
    // a counter that had somewhere to move from.
    let (_, before) = increment(&cache, &subject.penalty, &subject.counter).await;
    let delay = fill_the_failure_window(&cache, &subject, policy).await;

    let (penalty_ttl, after) = increment(&cache, &subject.penalty, &subject.counter).await;

    assert_eq!(
        delay, BACKOFF_BASE_SECS,
        "the first filled window earns the base delay, not a multiple of it"
    );
    assert!(
        penalty_ttl > 0 && penalty_ttl <= BACKOFF_BASE_SECS,
        "the penalty key must carry the delay as its TTL, and a TTL of 0 would mean it was \
         set without an expiry — a refusal that never ends: {penalty_ttl}s"
    );
    assert_eq!(
        after, before,
        "a penalised request must not increment the flat counter"
    );
}

#[tokio::test]
async fn a_second_filled_window_earns_a_strictly_longer_delay() {
    // The whole point of the slice, at the level the arithmetic lives: the second delay is
    // strictly longer than the first, so an attacker's tenth hour is not as easy as their
    // first. Asserted on the returned value *and* on the TTL the key actually carries, because
    // a script that computed the doubling and then set the old delay would satisfy the first
    // assertion alone.
    let cache = common::test_cache().await;
    let subject = BackoffSubject::new("second-window");
    let policy = backoff_policy(2);

    let first = fill_the_failure_window(&cache, &subject, policy).await;
    let second = fill_the_failure_window(&cache, &subject, policy).await;

    let (penalty_ttl, _) = increment(&cache, &subject.penalty, &subject.counter).await;

    assert!(
        second > first,
        "the second delay must strictly outlast the first: {second}s after {first}s"
    );
    assert_eq!(
        second,
        BACKOFF_BASE_SECS * 2,
        "and it doubles rather than growing by some other rule"
    );
    assert!(
        penalty_ttl > first,
        "the penalty key must carry the longer delay, not the one it replaced: {penalty_ttl}s"
    );
}

#[tokio::test]
async fn the_delay_stops_growing_at_the_ceiling() {
    // The bound on what this costs an innocent person. The ceiling is simultaneously the
    // attacker's sustained rate and the worst case for somebody being targeted from an address
    // a stranger knows (technical-spec §19), so a subject that earns more steps than there are
    // doublings must be refused for the ceiling and never for longer.
    let cache = common::test_cache().await;
    let subject = BackoffSubject::new("ceiling");
    let policy = backoff_policy(2);

    // 60, 120, 240, then a fourth window that has nowhere left to double into.
    let first = fill_the_failure_window(&cache, &subject, policy).await;
    let second = fill_the_failure_window(&cache, &subject, policy).await;
    let third = fill_the_failure_window(&cache, &subject, policy).await;
    let fourth = fill_the_failure_window(&cache, &subject, policy).await;

    assert_eq!(
        (first, second, third),
        (
            BACKOFF_BASE_SECS,
            BACKOFF_BASE_SECS * 2,
            BACKOFF_CEILING_SECS
        ),
        "the curve doubles up to the ceiling"
    );
    assert_eq!(
        fourth, third,
        "and stops there: a fourth filled window must earn the ceiling again, not more"
    );
}

#[tokio::test]
async fn the_clear_removes_the_tally_the_step_and_the_penalty() {
    // What a successful sign-in does to an account: the slate is wiped, not softened. All
    // three keys, proven one at a time — a clear that removed the penalty and left the step
    // would look right on the next request and hand the subject the *second* delay the moment
    // it failed a window again, which is a person who has just proved they know their password
    // being escalated on yesterday's mistakes.
    let cache = common::test_cache().await;
    let subject = BackoffSubject::new("clear");
    let policy = backoff_policy(2);

    // Earn a penalty (step 1), then leave one failure in the tally behind it, so all three
    // keys exist when the clear runs.
    let earned = fill_the_failure_window(&cache, &subject, policy).await;
    let partial = report_failure(&cache, &subject, policy).await;

    cache
        .clear_backoff(subject.keys())
        .await
        .expect("the clear reaches the test cache");

    // The penalty: gone, so the next request is admitted and counted.
    let (penalty_ttl, count) = increment(&cache, &subject.penalty, &subject.counter).await;
    // The tally: gone, so this failure is the window's first and earns nothing. Were the
    // partial failure above still standing, this one would reach the threshold of two.
    let after_clear = report_failure(&cache, &subject, policy).await;
    // The step: gone, so the next filled window earns the *base* delay again rather than the
    // next rung up. `report_failure` above is that window's first failure, so one more fills
    // it.
    let next_earned = report_failure(&cache, &subject, policy).await;

    assert_eq!(earned, BACKOFF_BASE_SECS, "the penalty was in force");
    assert_eq!(partial, 0, "and a failure was left in the tally behind it");
    assert_eq!(penalty_ttl, 0, "the clear must remove the penalty");
    assert_eq!(count, 1, "and the admission path counts again");
    assert_eq!(after_clear, 0, "the clear must remove the failure tally");
    assert_eq!(
        next_earned, BACKOFF_BASE_SECS,
        "the clear must remove the escalation step, so the curve starts from the base again"
    );
}

// ---------------------------------------------------------------------------------------
// The source dimension escalating, end to end — escalating-backoff technical-spec §5, §6,
// §18; spec.md's "the delay exists and grows".
//
// The tier above the script block: everything there reads the arithmetic off what the script
// returns, and nothing there waits. These drive the assembled router and let the delays
// actually elapse, which is the only way to show the two properties a returned number cannot
// — that a subject under penalty is refused a request its flat budget would have admitted,
// and that the refusal **ends on its own**, with nothing restarted and nobody paged.
//
// **No `tokio::time::pause()` and no clock seam, deliberately** (technical-spec §18). Pausing
// time is the first thing anybody reaches for on seeing a test that sleeps, and here it would
// make every assertion below vacuous: the timer is Redis's own key expiry, running in another
// process against the real clock, and a paused test clock does not move it. A subject would
// stay penalised forever while the test's `sleep` returned instantly. The delays are one
// second precisely so that real sleeping is affordable.
//
// Nothing below asserts against a wall-clock constant. Each test measures how long a subject
// was actually refused and compares it with another measurement from the same run, which is
// what survives a CI box that pauses for three seconds in the middle of a test.
// ---------------------------------------------------------------------------------------

/// The base delay these tests configure. One second is the shortest delay Redis can express —
/// `EX` takes whole seconds — and the whole curve is built on it so a test that sleeps through
/// several rungs still costs single-digit seconds.
const ESCALATION_BASE_SECS: u64 = 1;

/// The ceiling for the tests that want the curve to *grow*: 1, 2, 4, and no further.
const ESCALATION_CEILING_SECS: u64 = 4;

/// How many failures fill one window here. Two, because every escalation these tests earn
/// costs that many admitted round trips through a real Argon2 dummy verification.
const ESCALATION_FAILURES: u32 = 2;

/// How often a waiting test asks whether the delay has ended. Short enough that the measured
/// duration is close to the real one, long enough not to hammer Redis for a second straight.
const ADMISSION_POLL: Duration = Duration::from_millis(25);

/// Guards on the two loops below, so a mechanism that never refuses — or never stops refusing
/// — fails with a sentence instead of hanging the suite until CI kills it.
const ATTEMPT_GUARD: usize = 8;
const POLL_GUARD: usize = 400;

/// The least a served delay may measure before these tests call it "not served at all".
///
/// Well under the one-second base, and deliberately so: **a penalty is released up to half a
/// second early**, because the guarded increment reads `TTL` — whole seconds, rounded to
/// nearest — and refuses only while that is above zero, so a key with 400 ms left reports 0
/// and admits. Measured against the real store: a one-second penalty is served for about
/// 525 ms. At the production base of 300 seconds the same rounding is 0.17% and beneath
/// notice; at a one-second base it is half the delay, which is why nothing here asserts that a
/// delay lasted as long as it was configured to. Every assertion that matters compares two
/// measurements from the same run, and both carry this bias equally.
const A_SERVED_DELAY: Duration = Duration::from_millis(250);

/// The shared backoff numbers, with **both** failure thresholds out of reach — a caller lowers
/// exactly the dimension it is testing and leaves the other one unable to answer for it.
///
/// That matters more here than it looks: sign-in reports *both* dimensions on a wrong password
/// (`controllers/auth.rs`), so a test about the source with a live account threshold would be
/// satisfied by the account escalating instead, and vice versa. The flat caps are out of reach
/// for the same reason one rung down — nothing below may be refused by a counter.
fn escalating_settings(base_secs: u64, ceiling_secs: u64) -> Settings {
    let mut settings = test_settings(UNREACHABLE_THRESHOLD, UNREACHABLE_THRESHOLD);
    settings.auth.backoff_base_secs = base_secs;
    settings.auth.backoff_max_secs = ceiling_secs;
    settings.auth.backoff_source_failure_threshold = UNREACHABLE_THRESHOLD;
    settings.auth.backoff_source_failure_window_secs = WINDOW_SECS;
    settings.auth.backoff_account_failure_threshold = UNREACHABLE_THRESHOLD;
    settings.auth.backoff_account_failure_window_secs = WINDOW_SECS;
    // Longer than any test here, so an escalation step never expires mid-curve and hands a
    // subject the base delay again where the next rung was expected. The decay test, which
    // wants exactly that, sets its own.
    settings.auth.backoff_generation_ttl_secs = WINDOW_SECS * 5;
    settings
}

/// A router whose **source** dimension escalates after [`ESCALATION_FAILURES`] failures.
async fn source_escalating_router(base_secs: u64, ceiling_secs: u64) -> Router {
    let mut settings = escalating_settings(base_secs, ceiling_secs);
    settings.auth.backoff_source_failure_threshold = ESCALATION_FAILURES;

    router_over(settings).await
}

/// A router whose **account** dimension escalates after [`ESCALATION_FAILURES`] failures.
async fn account_escalating_router(base_secs: u64, ceiling_secs: u64) -> Router {
    let mut settings = escalating_settings(base_secs, ceiling_secs);
    settings.auth.backoff_account_failure_threshold = ESCALATION_FAILURES;

    router_over(settings).await
}

/// Fail sign-in from `source` until the limiter refuses it, and hand back the moment that
/// refusal was first observed.
///
/// Loops until it sees a 429 rather than counting to the threshold, because a caller that has
/// just been readmitted has already spent one failure on the request that readmitted it —
/// counting here would have to track that, and the observable condition is the same one every
/// assertion below is about.
///
/// A fresh address on every attempt: the account dimension is charged by sign-in too, and a
/// reused address would eventually make *it* the thing that refuses, which is exactly the
/// confusion these tests exist to rule out.
async fn fail_until_refused(router: &Router, source: SocketAddr) -> Instant {
    for attempt in 1..=ATTEMPT_GUARD {
        let (status, body) = login(router, source, &unique_email("escalating")).await;

        if status == StatusCode::TOO_MANY_REQUESTS {
            return Instant::now();
        }

        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "attempt {attempt} must be an ordinary credential failure: {body}"
        );
    }

    panic!("{ATTEMPT_GUARD} failures earned no refusal; the source dimension is not escalating");
}

/// Wait until `source` is admitted again, and hand back how long that took from
/// `penalised_at`.
///
/// The returned duration is the measurement every assertion below compares against another
/// measurement — never against a constant. It runs slightly short of the true delay, because
/// `penalised_at` is stamped when the *first* refusal was observed rather than when the
/// penalty was set, and slightly long by up to one poll interval. Both biases are the same in
/// every call, which is what makes the comparisons sound.
async fn wait_until_admitted(
    router: &Router,
    source: SocketAddr,
    penalised_at: Instant,
) -> Duration {
    for _ in 0..POLL_GUARD {
        let (status, _) = login(router, source, &unique_email("waiting")).await;

        if status != StatusCode::TOO_MANY_REQUESTS {
            return penalised_at.elapsed();
        }

        tokio::time::sleep(ADMISSION_POLL).await;
    }

    panic!("the delay never ended; a penalty was set without an expiry or with far too long a one");
}

#[tokio::test]
async fn a_source_is_refused_with_its_flat_attempt_budget_still_in_hand() {
    // The headline property, and the one that distinguishes this slice from "lower the
    // threshold": the refusal below is earned by *failing*, not by exhausting an allowance.
    // The flat source cap is a thousand attempts and three requests are made, so nothing here
    // can be the fixed-window counter tripping — and the address that meets the 429 has never
    // been seen by the account dimension at all.
    //
    // A minute-long delay, not the one-second one the tests that *wait* configure: nothing here
    // sleeps, and a one-second penalty could in principle expire between the request that earns
    // it and the request that meets it on a loaded box.
    let router = source_escalating_router(WINDOW_SECS, WINDOW_SECS).await;
    let source = unique_source();

    for attempt in 1..=ESCALATION_FAILURES {
        let (status, body) = login(&router, source, &unique_email("in-hand")).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "failure {attempt} is admitted and answered on the merits: {body}"
        );
    }

    let (status, _) = login(&router, source, &unique_email("in-hand-fresh")).await;

    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "a source that filled its failure window must be refused, on {ESCALATION_FAILURES} \
         attempts against a flat budget of {UNREACHABLE_THRESHOLD}"
    );
}

#[tokio::test]
async fn a_delay_ends_by_itself() {
    // No operator, no restart, no administrative unlock — spec.md is explicit that there is
    // nothing here that stays locked, and this is the test that says so. It is also the
    // precondition for every relative assertion below: a delay that never ended would make
    // `wait_until_admitted` a stopwatch on a hang.
    let router = source_escalating_router(ESCALATION_BASE_SECS, ESCALATION_CEILING_SECS).await;
    let source = unique_source();

    let penalised_at = fail_until_refused(&router, source).await;
    let held = wait_until_admitted(&router, source, penalised_at).await;

    assert!(
        held >= A_SERVED_DELAY,
        "the delay must actually have been served rather than waved through: {held:?}"
    );
}

#[tokio::test]
async fn the_second_delay_strictly_outlasts_the_first() {
    // What "escalating" means, at the only tier that can show it: not that the script returns
    // a bigger number, but that a subject is genuinely held out for longer the second time.
    //
    // Both delays are measured, and the assertion is between the two measurements. Comparing
    // either against a wall-clock value would fail on a CI box that stalls for a second in the
    // wrong place, and would pass on one where the penalty was never set at all if the stall
    // landed the other way.
    let router = source_escalating_router(ESCALATION_BASE_SECS, ESCALATION_CEILING_SECS).await;
    let source = unique_source();

    let first_at = fail_until_refused(&router, source).await;
    let first = wait_until_admitted(&router, source, first_at).await;

    let second_at = fail_until_refused(&router, source).await;
    let second = wait_until_admitted(&router, source, second_at).await;

    assert!(
        second > first,
        "the second delay must strictly outlast the first: {second:?} after {first:?}"
    );
}

#[tokio::test]
async fn a_served_delay_stops_growing_at_the_ceiling() {
    // The bound on what this costs an innocent person (technical-spec §19). Configured with
    // the ceiling *equal* to the base, so every rung of the curve is clamped and an unclamped
    // implementation diverges immediately: by the fourth filled window it would be holding the
    // subject for eight times the base rather than one.
    //
    // The comparison is against this run's own first delay, so the margin is a factor of four
    // between "clamped" and "not clamped" without naming a second.
    let router = source_escalating_router(ESCALATION_BASE_SECS, ESCALATION_BASE_SECS).await;
    let source = unique_source();

    let first_at = fail_until_refused(&router, source).await;
    let first = wait_until_admitted(&router, source, first_at).await;

    let mut fourth = first;
    for _ in 2..=4 {
        let at = fail_until_refused(&router, source).await;
        fourth = wait_until_admitted(&router, source, at).await;
    }

    assert!(
        first >= A_SERVED_DELAY,
        "the first delay must have been served, or the comparison below means nothing: {first:?}"
    );
    assert!(
        fourth < first * 4,
        "a fourth filled window must be refused for the ceiling and not for eight times the \
         base: {fourth:?} against a first delay of {first:?}"
    );
}

#[tokio::test]
async fn one_endpoints_escalation_does_not_delay_another_endpoint_from_the_same_address() {
    // The penalty key is per endpoint, matching the flat counter it guards
    // (`rlp:src:{endpoint}:{ip}`, §15 decision 11). One step per address across every endpoint
    // was considered and rejected: it would mean a burst of failed *registrations* delaying
    // sign-in for everyone behind a shared office address, and it would contradict the flat
    // counter's own per-endpoint shape, which the test above this block already pins.
    //
    // A minute-long delay, for the reason the first test in this block gives: nothing here
    // waits, so a one-second penalty would only be a chance to race the assertion.
    let router = source_escalating_router(WINDOW_SECS, WINDOW_SECS).await;
    let source = unique_source();

    fail_until_refused(&router, source).await;
    let (sign_in, _) = login(&router, source, &unique_email("penalised")).await;
    let (registration, body) = register(&router, source, &unique_email("other-endpoint")).await;

    assert_eq!(
        sign_in,
        StatusCode::TOO_MANY_REQUESTS,
        "sign-in is serving its delay, which is the precondition for the claim below"
    );
    assert_ne!(
        registration,
        StatusCode::TOO_MANY_REQUESTS,
        "registration must not be refused on sign-in's penalty: {body}"
    );
}

// D34's pair — a success clears the account's escalation and deliberately does not clear the
// source's — is in `tests/auth.rs` rather than here, because it needs a sign-in that succeeds
// and this file's `MockDatabase` reads every user as absent. Everything else about the
// account dimension is below.

/// The quiet the decay test waits out — the escalation step's whole lifetime.
const QUIET_PERIOD_SECS: u64 = 1;

/// Fail sign-in for **one** address from `source` until the limiter refuses it.
///
/// The mirror of [`fail_until_refused`], and the single difference is the one that matters:
/// reusing an address is what charges the account dimension, drawing a fresh one every time is
/// what leaves it untouched.
async fn fail_account_until_refused(router: &Router, source: SocketAddr, email: &str) {
    for attempt in 1..=ATTEMPT_GUARD {
        let (status, body) = login(router, source, email).await;

        if status == StatusCode::TOO_MANY_REQUESTS {
            return;
        }

        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "attempt {attempt} must be an ordinary credential failure: {body}"
        );
    }

    panic!("{ATTEMPT_GUARD} failures earned no refusal; the account dimension is not escalating");
}

#[tokio::test]
async fn an_account_is_escalated_by_repeated_wrong_passwords() {
    // The dimension D29's distributed pacer needs and that no amount of source escalation
    // reaches: an attacker spread across a botnet presents a fresh address every time and a
    // per-source penalty never fires, but the account they are guessing at is one subject
    // however many addresses attack it.
    //
    // The second assertion is what makes this a claim about the *account*: a source that has
    // never been seen before meets the same refusal, so the penalty cannot be following the
    // address.
    let router = account_escalating_router(WINDOW_SECS, WINDOW_SECS).await;
    let victim = unique_email("guessed-at");

    fail_account_until_refused(&router, unique_source(), &victim).await;

    let (same_source, _) = login(&router, unique_source(), &victim).await;
    let (fresh_source, _) = login(&router, unique_source(), &victim).await;

    assert_eq!(
        same_source,
        StatusCode::TOO_MANY_REQUESTS,
        "an account that filled its failure window must be refused"
    );
    assert_eq!(
        fresh_source,
        StatusCode::TOO_MANY_REQUESTS,
        "and refused from an address the limiter has never seen, or the penalty is following \
         the source rather than the account"
    );
}

#[tokio::test]
async fn one_accounts_escalation_does_not_delay_a_different_account_from_the_same_source() {
    // Independence in the direction that costs availability: escalating one account must not
    // lock every other person behind the same office address out of signing in. The flat
    // counter's version of this property is pinned above; this is the escalating one, and it is
    // the reason the account penalty is keyed on the address rather than on the source that
    // presented it.
    let router = account_escalating_router(WINDOW_SECS, WINDOW_SECS).await;
    let source = unique_source();
    let victim = unique_email("escalated-account");
    let bystander = unique_email("bystander-account");

    fail_account_until_refused(&router, source, &victim).await;

    let (escalated, _) = login(&router, source, &victim).await;
    let (unaffected, body) = login(&router, source, &bystander).await;

    assert_eq!(
        escalated,
        StatusCode::TOO_MANY_REQUESTS,
        "the guessed-at account is serving its delay, which is the precondition below"
    );
    assert_eq!(
        unaffected,
        StatusCode::UNAUTHORIZED,
        "a second account from the same source must keep its own slate: {body}"
    );
}

#[tokio::test]
async fn one_sources_escalation_does_not_delay_the_same_account_from_a_different_source() {
    // The other direction, and the one that decides whether a person can get back in at all: a
    // source that has been escalated must not carry the delay to the account it was failing
    // against. Otherwise an attacker who escalates their own address would take the account
    // they were guessing at down with them from every address on earth — a denial of service
    // bought for the price of ten wrong passwords.
    //
    // The account dimension's threshold is out of reach here, so the address below accumulates
    // failures that never escalate it and only the *source* is penalised.
    let router = source_escalating_router(WINDOW_SECS, WINDOW_SECS).await;
    let attacked_from = unique_source();
    let account = unique_email("attacked-account");

    fail_account_until_refused(&router, attacked_from, &account).await;

    let (from_the_penalised_source, _) = login(&router, attacked_from, &account).await;
    let (from_elsewhere, body) = login(&router, unique_source(), &account).await;

    assert_eq!(
        from_the_penalised_source,
        StatusCode::TOO_MANY_REQUESTS,
        "the source is serving its delay, which is the precondition below"
    );
    assert_eq!(
        from_elsewhere,
        StatusCode::UNAUTHORIZED,
        "the same account from a different address must be admitted on the merits: {body}"
    );
}

#[tokio::test]
async fn a_quiet_period_returns_a_subject_to_its_first_delay() {
    // Decay, which is what keeps this mechanism from being a lockout with extra steps: a
    // subject that stops failing is not merely released, it is returned to the *first* rung of
    // the curve. Without it every escalation a person ever earned would still be against them a
    // month later, and the third time they forgot their password in a year would cost them the
    // ceiling.
    //
    // The step key's TTL is the whole implementation — it is refreshed on every escalation and
    // never decremented, so quiet expires it wholesale — and one `backoff_generation_ttl_secs`
    // serves both escalating dimensions from one place (`RedisRateLimiter::backoff_policy`).
    // Exercised on the source dimension because that is where the waiting helpers already are;
    // there is no per-dimension decay to test separately.
    let mut settings = escalating_settings(ESCALATION_BASE_SECS, ESCALATION_CEILING_SECS);
    settings.auth.backoff_source_failure_threshold = ESCALATION_FAILURES;
    settings.auth.backoff_generation_ttl_secs = QUIET_PERIOD_SECS;
    let router = router_over(settings).await;
    let source = unique_source();

    let first_at = fail_until_refused(&router, source).await;
    let first = wait_until_admitted(&router, source, first_at).await;

    // Sending nothing at all for longer than the step's whole lifetime — the quiet the decay
    // rule is written about. A request in here would not reset the step (nothing does but
    // expiry), but it would be a failure counted towards the next window and the test would
    // stop being about the thing it says it is.
    tokio::time::sleep(Duration::from_secs(QUIET_PERIOD_SECS) + ADMISSION_POLL * 8).await;

    let second_at = fail_until_refused(&router, source).await;
    let second = wait_until_admitted(&router, source, second_at).await;

    assert!(
        first >= A_SERVED_DELAY,
        "the first delay must have been served, or the comparison below means nothing: {first:?}"
    );
    assert!(
        second < first * 2,
        "after a quiet period the subject must earn the first delay again rather than the next \
         rung up, which would be twice as long: {second:?} after {first:?}"
    );
}

// The exclusions, the wire contract, and non-leakage — escalating-backoff technical-spec §7,
// §13; spec.md's "being refused is not failing" and "an internal fault is our failure".
//
// Each of the three excluded error variants gets a test, and each is written the same way:
// produce a run of the excluded outcome that would be several times over the threshold if it
// counted, then probe the same subject through a *working* path and require an ordinary answer
// rather than a 429. The escalation state lives in a Redis both routers share, so the probe
// can come from a second router built over a different database — which is what lets the
// internal-fault test have a broken database and a working observation at once.

/// A router whose every database read fails, so every admitted sign-in ends in a 500.
///
/// The cache is real and shared with [`router_over`]'s, which is the whole point: this router
/// produces the internal faults and a healthy one reads back what they did or did not record.
async fn router_over_a_broken_db(settings: Settings) -> Router {
    let connection = MockDatabase::new(DatabaseBackend::Postgres)
        .append_query_errors(vec![
            sea_orm::DbErr::Custom(
                "the database is down".to_owned()
            );
            MOCKED_READS
        ])
        .into_connection();
    let state = common::app_state(settings, connection, common::test_cache().await).await;

    startup::build(state).expect("router builds")
}

/// Settings whose every flat budget is out of reach and whose escalation thresholds a caller
/// sets, so a 429 under them can only have come from the escalating path.
fn exclusion_settings(source_threshold: u32, account_threshold: u32) -> Settings {
    let mut settings = escalating_settings(WINDOW_SECS, WINDOW_SECS);
    settings.auth.rate_per_recipient_max_attempts = UNREACHABLE_THRESHOLD;
    settings.auth.rate_per_recipient_window_secs = WINDOW_SECS;
    settings.auth.backoff_source_failure_threshold = source_threshold;
    settings.auth.backoff_account_failure_threshold = account_threshold;
    settings
}

/// Comfortably past any threshold these tests set — "would have escalated several times over".
const WELL_PAST_THE_THRESHOLD: usize = 5;

#[tokio::test]
async fn a_malformed_body_escalates_nothing() {
    // `AppError::Validation`: the boundary rejected the body before any credential was tested,
    // so there is nothing to have failed. It still spends flat attempt budget — pinned above by
    // `a_malformed_body_is_still_counted_against_the_source`, and the right charge, since a
    // flood of garbage is still a flood — but spending budget and being escalated are different
    // debts and only one of them is owed here.
    let router = router_over(exclusion_settings(2, 2)).await;
    let source = unique_source();
    let email = unique_email("malformed");

    for _ in 0..WELL_PAST_THE_THRESHOLD {
        let (status, body) = post(&router, "/api/auth/login", source, "{}".to_owned()).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "the body must be rejected at the boundary: {body}"
        );
    }

    let (status, body) = login(&router, source, &email).await;

    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a well-formed sign-in after a run of malformed ones must be admitted and answered on \
         the merits: {body}"
    );
}

#[tokio::test]
async fn a_refused_request_escalates_nothing() {
    // `AppError::RateLimited`: the request never reached a service, so counting it would let a
    // subject escalate itself by retrying — press the button enough times while refused and the
    // delay climbs to the ceiling without a single credential ever being tested. That is a
    // self-inflicted lockout, and it is available to anyone who can reach the endpoint.
    //
    // The refusals here come from the *flat* source budget, and the observation is on the
    // *account* dimension from a fresh address, so the flat counter that produced them cannot
    // also be what answers the probe.
    let mut settings = exclusion_settings(UNREACHABLE_THRESHOLD, 3);
    settings.auth.rate_per_source_max_attempts = 2;
    let router = router_over(settings).await;
    let flooding = unique_source();
    let email = unique_email("refused-does-not-count");

    for attempt in 1..=2 {
        let (status, body) = login(&router, flooding, &email).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "attempt {attempt} is within the flat budget: {body}"
        );
    }
    for _ in 0..WELL_PAST_THE_THRESHOLD {
        let (status, body) = login(&router, flooding, &email).await;
        assert_eq!(
            status,
            StatusCode::TOO_MANY_REQUESTS,
            "the flat source budget is spent, so these must be refusals: {body}"
        );
    }

    // Two real failures are on the account, five refusals are not, and the threshold is three.
    let (after_the_refusals, body) = login(&router, unique_source(), &email).await;
    // ... and that third real failure does escalate it, so the threshold was reachable all
    // along and the assertion above is not passing because the mechanism is inert.
    let (after_a_third_failure, _) = login(&router, unique_source(), &email).await;

    assert_eq!(
        after_the_refusals,
        StatusCode::UNAUTHORIZED,
        "refusals must not count towards the account's tally — a 429 here means a subject can \
         escalate itself by retrying: {body}"
    );
    assert_eq!(
        after_a_third_failure,
        StatusCode::TOO_MANY_REQUESTS,
        "three real failures must escalate the account, or nothing above was being counted"
    );
}

#[tokio::test]
async fn an_internal_fault_escalates_nothing_on_either_dimension() {
    // `AppError::Database` and every other internal fault — the dangerous exclusion. A
    // catch-all `Err(_)` would turn a database outage into a mass lockout: every sign-in 500s,
    // every source and every account escalates, and the incident outlives the outage by the
    // whole generation TTL. Recovery would mean waiting out a penalty nobody earned.
    //
    // Both dimensions are probed because a catch-all would have been written once per handler
    // and would have caught both arms at the same time.
    let settings = exclusion_settings(2, 2);
    let broken = router_over_a_broken_db(settings.clone()).await;
    let healthy = router_over(settings).await;
    let source = unique_source();
    let email = unique_email("internal-fault");

    for _ in 0..WELL_PAST_THE_THRESHOLD {
        let (status, body) = login(&broken, source, &email).await;
        assert_eq!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "the broken router must fault rather than answer: {body}"
        );
    }

    let (same_source, source_body) = login(&healthy, source, &unique_email("fresh")).await;
    let (same_account, account_body) = login(&healthy, unique_source(), &email).await;

    assert_eq!(
        same_source,
        StatusCode::UNAUTHORIZED,
        "an outage must not escalate the address that met it: {source_body}"
    );
    assert_eq!(
        same_account,
        StatusCode::UNAUTHORIZED,
        "nor the account that met it: {account_body}"
    );
}

#[tokio::test]
async fn forgot_password_escalates_nothing_for_an_unknown_address() {
    // `forgot-password` reports no failure at all, by construction — it has no failing branch
    // to report, since an unregistered address is answered exactly as a registered one is
    // (password-reset technical-spec §9). This test is the standing guard on that: the day
    // somebody adds a "no such account" arm to the handler, it fails, because that arm is a
    // disclosure oracle whether or not it also escalates.
    //
    // Every address is unregistered in this binary's world. The registered branch is pinned in
    // `tests/password_reset.rs`, where accounts exist.
    let router = router_over(exclusion_settings(2, 2)).await;
    let source = unique_source();
    let email = unique_email("forgot-unknown");

    for _ in 0..WELL_PAST_THE_THRESHOLD {
        let body = format!(r#"{{"email":"{email}"}}"#);
        let (status, answered) = post(&router, "/api/auth/forgot-password", source, body).await;
        assert_eq!(
            status,
            StatusCode::ACCEPTED,
            "an unknown address is accepted like any other: {answered}"
        );
    }

    let (again, again_body) = post(
        &router,
        "/api/auth/forgot-password",
        source,
        format!(r#"{{"email":"{email}"}}"#),
    )
    .await;
    let (signing_in, signing_in_body) = login(&router, unique_source(), &email).await;

    assert_eq!(
        again,
        StatusCode::ACCEPTED,
        "asking for a code must never escalate the address asking: {again_body}"
    );
    assert_eq!(
        signing_in,
        StatusCode::UNAUTHORIZED,
        "nor the account asked about, which would let anyone lock out anyone: {signing_in_body}"
    );
}

/// The same limiter as [`limiter`], over a recipient window short enough to wait out.
async fn limiter_with_recipient_window(per_recipient: u32, window_secs: u64) -> RedisRateLimiter {
    let mut settings = common::mock_settings();
    settings.auth.rate_per_recipient_max_attempts = per_recipient;
    settings.auth.rate_per_recipient_window_secs = window_secs;
    settings.auth.rate_per_source_max_attempts = UNREACHABLE_THRESHOLD;
    settings.auth.rate_per_source_window_secs = WINDOW_SECS;
    settings.auth.rate_per_account_max_attempts = UNREACHABLE_THRESHOLD;
    settings.auth.rate_per_account_window_secs = WINDOW_SECS;

    RedisRateLimiter::new(common::test_cache().await, Arc::new(settings))
}

#[tokio::test]
async fn the_recipient_dimension_is_readmitted_when_its_flat_window_rolls_over() {
    // The recipient counter is the one dimension this slice deliberately left flat: mail volume
    // to one address is a cost ceiling, not a credential guess, and there is nothing to
    // escalate against. So its refusal must still end the way it always did — when the window
    // rolls over, not when a penalty expires. If the guarded increment ever started writing a
    // penalty on this key space, this test is what notices, because a penalised key outlives
    // its window.
    let window = Duration::from_secs(1);
    let limiter = limiter_with_recipient_window(1, window.as_secs()).await;
    let recipient = unique_email("window-rolls-over");

    let admitted = limiter.check_recipient(&recipient).await;
    let refused_now = limiter.check_recipient(&recipient).await;

    tokio::time::sleep(window + ADMISSION_POLL * 8).await;
    let readmitted = limiter.check_recipient(&recipient).await;

    assert!(admitted.is_ok(), "the first message is within the budget");
    assert!(refused(&refused_now), "the second is over it");
    assert!(
        readmitted.is_ok(),
        "the window rolled over, so the recipient is admitted again — a refusal here means \
         something outlived the window that should not have: {readmitted:?}"
    );
}

// ---------------------------------------------------------------------------------------
// The public catalogue reads — public-read technical-spec §10, D72; spec.md criteria 1-6,
// 11-15.
//
// `rl:pub:{ip}`: one flat bucket per source across all five reads — the three catalogue reads
// this block was written for and the two documentation reads that joined them, `GET
// /openapi.json` and the `GET /docs` page that renders it (D75, openapi-document technical-spec
// §5, §7; one page load spends two of the five) — charged at the *mounting* by
// `startup::public_read_limited` rather than inside a handler, and **fail open** where every
// dimension above fails closed. The open posture is not asserted here — it needs a dead cache,
// and `tests/i18n.rs:1666` is where all three postures are shown in one process; this block is
// about a limiter whose store answers.
//
// Two instruments, as §10 frames them. The **census** is the first: every route literal in
// `src/web/startup.rs` is limited here, limited in its handler, or excused by name, so a sixth public
// route cannot be left unlimited by omission (criterion 15). The **behaviour** tests are the
// second: the classes behave as the census classifies them (criteria 1-6, 11-14).
//
// Every test below sets a budget of [`ONE_READ`] on its own `Settings` and draws a fresh
// [`unique_source`], and neither is optional (§14 risk 1). `common::mock_settings` carries the
// production budget of 600 deliberately: three suites send their public reads from one fixed
// address over the same developer Redis, where `rl:pub:{ip}` outlives any one binary, so a
// budget lowered harness-wide would start refusing reads in suites that never heard of this
// limit. A suite that wants to watch this limit refuse takes a source of its own instead.
//
// **A `POST` to a read path spends the budget** (§14 risk 5). A `route_layer` wraps the method
// router's 405 branch as well as its handlers, so no test below sends a request at a read path
// unless it means to be charged for it —
// [`a_method_a_read_route_does_not_accept_still_spends_the_budget`] is where that is the claim
// rather than a hazard.
// ---------------------------------------------------------------------------------------

// === The census (criterion 15, D49's matrix for D72) =====================================
//
// **The five lists this census partitions live in `tests/common/mod.rs` now, not here.** They
// were declared in this file, with `tests/admin_matrix.rs` keeping its own copies of two of
// them and a comment saying so deliberately: an integration test is its own crate root, so
// neither file can import from the other, and the two censuses ask different questions
// (rate-limit class here, authorization surface there). The first half of that argument is why
// they are in `common` rather than in either suite; the second was the argument for tolerating
// two copies, and `tests/openapi.rs` asking the same lists a third question — which statuses an
// operation must document (openapi-document technical-spec §9) — is what tipped it. Three
// copies is what this slice's own spec refused.
//
// What the three files still share is the *scanner*, `common::declared_route_paths`, which is
// why they cannot drift in what they read. Each binary's census guards the shared lists against
// the router from its own angle: a route added to `src/web/startup.rs` and left unclassified fails here
// and in `tests/admin_matrix.rs`, and now in `tests/openapi.rs` too.

// Two of the five imported by name: the partition is asserted through [`EVERY_CLASSIFICATION`],
// which holds all five with the name each failure reports it by, and the behaviour tests below
// drive [`PUBLIC_READ_LIMITED`] directly. A third, `common::HANDLER_LIMITED`, is driven by the
// client-address block at the bottom of this file. The other two are named here only in the
// failure message, where they are prose rather than items.
use common::{EVERY_CLASSIFICATION, PUBLIC_READ_LIMITED};

#[test]
fn every_route_literal_in_app_rs_is_limited_or_excused() {
    // Criterion 15, and the instrument D62 asks a capability to ship with. The claim is a
    // partition: every path the router mounts is in exactly one of the five lists, so "which
    // routes are rate-limited" has a written answer that cannot quietly stop being true.
    //
    // It fires in three directions. A **sixth public read** mounted and not classified is
    // unlimited by accident — the failure this exists for. A path in **two** lists is a claim
    // that contradicts itself, and would let a reader take either answer. A path classified and
    // **not mounted** is a list describing a router that no longer exists, which is how a census
    // rots into a comment.
    //
    // No runtime and no store: this reads `src/web/startup.rs`'s text through the scanner
    // `tests/admin_matrix.rs` and `tests/body_limits.rs` also read, embedded at compile time. It
    // requires every route to stay a string literal in `startup.rs` (§14 risk 2) — factored into a
    // helper elsewhere they would vanish from the scan and from the body-limit matrix together.
    let declared: BTreeSet<String> = common::declared_route_paths().into_iter().collect();

    let mut lists_naming: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (list, paths) in EVERY_CLASSIFICATION {
        for path in *paths {
            lists_naming.entry(path).or_default().push(list);
        }
    }
    let twice: Vec<String> = lists_naming
        .iter()
        .filter(|(_, lists)| lists.len() > 1)
        .map(|(path, lists)| format!("{path} in {}", lists.join(" and ")))
        .collect();
    let classified: BTreeSet<String> = lists_naming.keys().map(|path| (*path).to_owned()).collect();

    assert!(
        twice.is_empty(),
        "a route may be in exactly one rate-limit class, and these are in two: {twice:?}"
    );
    assert_eq!(
        declared,
        classified,
        "src/web/startup.rs and this file's five rate-limit classes disagree.\n\
         Mounted but unclassified: {:?}\n\
         Classified but not mounted: {:?}\n\
         Every mounted path belongs in PUBLIC_READ_LIMITED (charged by the layer at its \
         mounting), HANDLER_LIMITED (charged inside the handler), UNLIMITED_BY_DECISION (with \
         its reason written beside it), AUTHENTICATED_PATHS or ADMINISTRATOR_PATHS. A public \
         route in none of them is a public route nothing rate-limits.",
        declared.difference(&classified).collect::<Vec<_>>(),
        classified.difference(&declared).collect::<Vec<_>>(),
    );
}

// === The behaviour (criteria 1-6, 11-14) =================================================

/// The budget every test below configures: one read per window, so the *second* request is the
/// refusal and nothing has to send six hundred to watch a limit work.
const ONE_READ: u32 = 1;

/// Settings whose public-read budget is `budget` over `window_secs`, and whose every credential
/// threshold is out of reach.
///
/// Out of reach for the reason [`escalating_settings`] puts them there: a 429 anywhere in this
/// block has to be the read limiter's, and a test that spent a credential counter by accident
/// would be asserting about the wrong dimension. Note where the two read fields are set — on
/// *this* `Settings`, which no other binary sees. Lowering them in `common::mock_settings` would
/// be §14 risk 1 happening.
fn public_read_settings(budget: u32, window_secs: u64) -> Settings {
    let mut settings = test_settings(UNREACHABLE_THRESHOLD, UNREACHABLE_THRESHOLD);
    settings.rate_limit.public_read_max_requests = budget;
    settings.rate_limit.public_read_window_secs = window_secs;
    settings
}

/// The real router over the real limiter and a database with **nothing queued**.
///
/// Two reasons, and the first is criterion 2's whole mechanism. A request that reaches data
/// access gets `` `query_results` buffer is empty `` back from the mock and answers 500
/// (`sea-orm-2.0.0/src/database/mock.rs:172`), so 429 is a refusal that happened *before* the
/// handler and 500 is the proof it did not. `MockDatabase::ping` answers `Ok` regardless
/// (`:222`), which is what lets `/health/ready` still report on its dependencies below.
///
/// The second is hygiene the rest of the suite depends on. `GET /api/languages` reads through the
/// live cache and **writes what the database gave it back into `i18n:v1:langs`** — a key with no
/// variable segment, whose live writers `tests/languages.rs`'s module doc enumerates and
/// serializes with a process `Mutex` that cannot reach across a binary boundary. A database that
/// answers nothing can produce no body to cache, so this binary stays off that list. Where a test
/// below needs an admitted read to be answered on the merits it uses a per-test segment, so the
/// key it writes is its own (see [`a_category`]).
async fn router_over_a_db_that_answers_nothing(settings: Settings) -> Router {
    let connection = MockDatabase::new(DatabaseBackend::Postgres).into_connection();
    let state = common::app_state(settings, connection, common::test_cache().await).await;

    startup::build(state).expect("router builds")
}

/// `GET path` as `source`, through the whole router — [`post`]'s counterpart.
async fn get(router: &Router, path: &str, source: SocketAddr) -> (StatusCode, String) {
    let (status, _, body) = get_full(router, path, source).await;

    (status, body)
}

/// `GET path` as `source`, with the response headers kept — [`post_full`]'s counterpart, read by
/// the wire test's fourth cause.
async fn get_full(
    router: &Router,
    path: &str,
    source: SocketAddr,
) -> (StatusCode, axum::http::HeaderMap, String) {
    let mut request = Request::builder()
        .method("GET")
        .uri(path)
        .body(Body::empty())
        .expect("a valid request");
    request.extensions_mut().insert(ConnectInfo(source));

    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("the router responds");

    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("the body collects")
        .to_bytes();

    (
        status,
        headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

/// One concrete request path for each entry of [`PUBLIC_READ_LIMITED`], in that list's order.
///
/// Derived from the census list rather than written out a second time, so a sixth read added
/// there is a sixth read every test below sends at — but with segments of this suite's own
/// rather than `common::concrete_path`'s `1`, for two reasons. `{lang}` has to be a well-formed
/// language tag to get past the handler's first statement, and both segments are interpolated
/// into cache keys in a store this binary shares with every other suite.
fn every_public_read() -> Vec<String> {
    PUBLIC_READ_LIMITED
        .iter()
        .map(|template| match *template {
            "/api/resources/{lang}" => format!("/api/resources/{}", a_language_code()),
            "/api/lookups/{type}" => format!("/api/lookups/{}", a_category()),
            other => common::concrete_path(other),
        })
        .collect()
}

/// A well-formed language code nothing else uses: `[A-Za-z]{2,3}` and one alphanumeric subtag of
/// two to eight characters is the whole grammar (`LanguageCode::parse`), so the nonce goes in the
/// subtag, zero-padded so it can never be one character short of one.
///
/// Unique because the code is a cache-key segment (`i18n:v1:res:{code}`) in a store shared with
/// every other suite and with the last run of this one: a fixed code could be answered out of
/// another suite's catalogue, which would not change what these tests assert but would make
/// "what the route answered" mean different things on two consecutive runs.
fn a_language_code() -> String {
    format!("en-{:06x}", nonce() & 0xff_ffff)
}

/// A well-formed lookup category nothing else uses — `[a-z0-9_]{1,64}`, and [`a_language_code`]'s
/// argument about `lookup:v1:{category}`.
///
/// It is also what makes a cache **miss** certain, which two tests below depend on: a key nothing
/// has ever written cannot be served warm, so an admitted read reaches the database or fails
/// trying.
fn a_category() -> String {
    format!("rl_pub_{:06x}", nonce() & 0xff_ffff)
}

/// A segment `LanguageCode::parse` refuses, and the reason it refuses it: a `:` is not in the
/// grammar, and it is one character away from being a cache-key separator (`tests/i18n.rs`).
const A_REFUSED_SEGMENT: &str = "en:rl";

/// Spend `source`'s public-read budget, and leave it provably over.
///
/// Loops to the first refusal rather than sending exactly `budget + 1` requests, because one
/// caller below charges a **fixed** address whose bucket a previous run inside the same window
/// may already have filled — there the precondition is "over budget", and how many requests that
/// took is not the claim. The other half, that a fresh source's *first* request is admitted, is
/// criterion 1's own claim and is pinned by
/// [`each_public_read_refuses_the_second_request_from_one_source`] rather than smuggled in here.
///
/// A category of its own per request, so the reads it spends the budget on cannot be answered out
/// of another test's cache entry.
async fn exhaust(router: &Router, source: SocketAddr) {
    for attempt in 1..=ATTEMPT_GUARD {
        let path = format!("/api/lookups/{}", a_category());
        let (status, body) = get(router, &path, source).await;

        if status == StatusCode::TOO_MANY_REQUESTS {
            return;
        }

        assert!(
            attempt < ATTEMPT_GUARD,
            "read {attempt} from {source} answered {status} and the budget of {ONE_READ} has \
             still not refused anything: {body}"
        );
    }
}

#[tokio::test]
async fn each_public_read_refuses_the_second_request_from_one_source() {
    // Criteria 1 and 3, one route at a time: every limited read is limited, and the *first*
    // request from a fresh source is admitted — which is what stops every assertion in this block
    // from being satisfiable by a limiter that refuses everything.
    //
    // "Admitted" is asserted as "not 429" rather than as a status, deliberately. What these five
    // routes answer when they are allowed to run is `tests/languages.rs`, `tests/i18n.rs`,
    // `tests/reference_data.rs` and `tests/openapi.rs`'s subject; here the database answers
    // nothing on purpose, and the claim is about which requests reach it at all.
    //
    // A loop rather than `rstest` — it is not a dev-dependency of this crate and adding one is not
    // this box's to do — so the path is interpolated into every message and a failure names the
    // route that failed.
    let router =
        router_over_a_db_that_answers_nothing(public_read_settings(ONE_READ, WINDOW_SECS)).await;

    for path in every_public_read() {
        // A fresh address per route, so each is measured against a budget nothing has spent.
        let source = unique_source();

        let (first, first_body) = get(&router, &path, source).await;
        let (second, second_body) = get(&router, &path, source).await;

        assert_ne!(
            first,
            StatusCode::TOO_MANY_REQUESTS,
            "the first `GET {path}` from a fresh source is within the budget of {ONE_READ}, \
             whatever the route then makes of it: {first_body}"
        );
        assert_eq!(
            second,
            StatusCode::TOO_MANY_REQUESTS,
            "the second `GET {path}` from the same source must be refused, and answered \
             {second}: {second_body}"
        );
    }
}

#[tokio::test]
async fn the_five_public_reads_share_one_bucket_per_source() {
    // Criterion 1's "one bucket, not one per route", and the only test that can tell the two
    // apart. Were the key per route — `rl:pub:{endpoint}:{ip}`, the shape `rl:src:` uses — every
    // request below would be the first against its own counter and all five would be admitted,
    // while the test above this one passed exactly as it does now.
    //
    // It drives [`every_public_read`], so the count in this test's name is the list's: the day a
    // sixth public read is mounted, this reads six and the name is what needs the edit. It read
    // "four" until `GET /docs` joined the list (openapi-document technical-spec §7).
    let router =
        router_over_a_db_that_answers_nothing(public_read_settings(ONE_READ, WINDOW_SECS)).await;
    let source = unique_source();
    let paths = every_public_read();

    let mut answers = Vec::new();
    let mut admitted = Vec::new();
    for path in &paths {
        let (status, body) = get(&router, path, source).await;
        answers.push(format!("{path} -> {status} {body}"));
        if status != StatusCode::TOO_MANY_REQUESTS {
            admitted.push(path.clone());
        }
    }

    assert_eq!(
        admitted.as_slice(),
        &paths[..1],
        "one bucket, not one per route: on a budget of {ONE_READ} only the first read a source \
         sends may be admitted, and every later one must be refused on the budget it spent. The \
         {} answers were: {answers:?}",
        paths.len()
    );
}

#[tokio::test]
async fn an_over_budget_read_is_refused_before_any_data_access() {
    // Criterion 2: the refusal precedes the handler. The mock has nothing queued, so the admitted
    // request below reaches data access and answers 500 — and the over-budget one, which would
    // answer the same 500 if it got that far, is 429 instead.
    //
    // **This signal is contingent, and the next test's is not** (§14 risk 4). The three catalogue
    // reads consult the live cache before the database, so an admitted request that found a warm
    // key would answer 200 without a query and the empty mock would have proved nothing. What
    // keeps it honest here is [`a_category`]: a category nothing has ever written cannot be
    // served warm, which is why the arrangement below can assert the 500 rather than hope for it.
    // The malformed-segment case in the next test needs none of that care and cannot weaken.
    let router =
        router_over_a_db_that_answers_nothing(public_read_settings(ONE_READ, WINDOW_SECS)).await;
    let source = unique_source();
    let path = format!("/api/lookups/{}", a_category());

    let (admitted, admitted_body) = get(&router, &path, source).await;
    let (refused, refused_body) = get(&router, &path, source).await;

    assert_eq!(
        admitted,
        StatusCode::INTERNAL_SERVER_ERROR,
        "arrangement: the admitted read must reach the handler's data access and meet the empty \
         mock there, or a 429 below proves nothing about ordering: {admitted_body}"
    );
    assert_eq!(
        refused,
        StatusCode::TOO_MANY_REQUESTS,
        "the over-budget read must be refused at the mounting: a 500 here is the same empty \
         mock answering, which would mean the request reached data access first: {refused_body}"
    );
}

#[tokio::test]
async fn a_segment_the_handler_refuses_is_charged_all_the_same() {
    // Criterion 3, and the half of criterion 2 that cannot weaken (§14 risk 4). `LanguageCode::parse`
    // is the first statement of the handler's body, so 422 is itself the proof that neither the
    // cache nor the database saw the segment — no mock buffer, no cache state and no future change
    // to either can make that assertion mean something else.
    //
    // Charging it is the point: a caller cycling through codes that do not exist is exactly the
    // traffic §9 describes as missing the cache every time, and it is bounded by the same window as
    // a caller fetching real catalogues.
    let router =
        router_over_a_db_that_answers_nothing(public_read_settings(ONE_READ, WINDOW_SECS)).await;
    let source = unique_source();
    let path = format!("/api/resources/{A_REFUSED_SEGMENT}");

    let (rejected, rejected_body) = get(&router, &path, source).await;
    let (refused, refused_body) = get(&router, &path, source).await;

    assert_eq!(
        rejected,
        StatusCode::UNPROCESSABLE_ENTITY,
        "arrangement: the segment must be refused by the handler, before any data access: \
         {rejected_body}"
    );
    assert_eq!(
        refused,
        StatusCode::TOO_MANY_REQUESTS,
        "the rejected request must have been charged, or a caller cycling through segments the \
         handler refuses is bounded by nothing: {refused_body}"
    );
}

#[tokio::test]
async fn a_method_a_read_route_does_not_accept_still_spends_the_budget() {
    // Criterion 3's second half, and §14 risk 5 stated as a claim rather than left as a hazard: a
    // `route_layer` wraps the method router's 405 branch as well as its handlers, so a `POST` at a
    // read path is charged and *then* answered 405. That is the same visible arrangement the body
    // limit already has on the `GET`-only `/health`, and it is deliberate — the budget is about
    // what a source can make this process do, and making it route a request is part of that.
    let router =
        router_over_a_db_that_answers_nothing(public_read_settings(ONE_READ, WINDOW_SECS)).await;
    let source = unique_source();

    let (not_allowed, not_allowed_body) =
        post(&router, "/api/languages", source, String::new()).await;
    let (refused, refused_body) = get(&router, "/api/languages", source).await;

    assert_eq!(
        not_allowed,
        StatusCode::METHOD_NOT_ALLOWED,
        "arrangement: the read routes are `GET`-only, so this must be the method router's \
         refusal: {not_allowed_body}"
    );
    assert_eq!(
        refused,
        StatusCode::TOO_MANY_REQUESTS,
        "the 405 must have spent the budget, or a test that sends one and then expects a read to \
         be admitted is testing something it has already paid for: {refused_body}"
    );
}

#[tokio::test]
async fn an_exhausted_source_still_gets_the_health_probes_own_answers() {
    // Criterion 11, and with it criterion 10: neither probe is charged, and readiness reports on
    // Postgres and Redis exactly as it did before this limit existed. A counter able to refuse
    // `/health` would take an instance out of rotation for being polled, and a counter able to
    // refuse `/health/ready` would make the instrument depend on the store whose outage it exists
    // to report.
    let router =
        router_over_a_db_that_answers_nothing(public_read_settings(ONE_READ, WINDOW_SECS)).await;
    let source = unique_source();
    exhaust(&router, source).await;

    let (health, health_body) = get(&router, "/health", source).await;
    let (ready, ready_body) = get(&router, "/health/ready", source).await;

    assert_eq!(
        health,
        StatusCode::OK,
        "an exhausted source must still be told this instance is alive: {health_body}"
    );
    assert_ne!(
        ready,
        StatusCode::TOO_MANY_REQUESTS,
        "readiness must answer on its dependencies and never on a budget: {ready_body}"
    );
    assert!(
        ready_body.contains("\"postgres\"") && ready_body.contains("\"redis\""),
        "and the answer must be the probe's own shape, reporting both dependencies, rather than \
         an error envelope: {ready_body}"
    );
}

#[tokio::test]
async fn an_exhausted_source_still_reaches_the_socket_routes_own_checks() {
    // Criterion 12. `/ws` is on a surface of its own, outside the middleware stack and outside
    // this layer, so an upgrade attempt from a source with nothing left in its read budget is
    // answered by the route's own credential check — the opaque 401 every rejected credential on
    // that route shares — and never by the counter.
    //
    // **A real server and a real client, not `oneshot`.** axum's `WebSocketUpgrade` rejects a
    // request that carries no `hyper::upgrade::OnUpgrade` extension, and only a real connection
    // ever puts one there (`tests/ws.rs` argues this at length), so through `oneshot` the
    // extractor would answer before the credential check ran and the 401 below would not be the
    // thing under test.
    //
    // **The exhausted source is the loopback address, and it has to be.** A served connection's
    // peer is whatever the kernel says it is, so the only way this handshake can arrive from a
    // source that is over budget is for the spent budget to be `127.0.0.1`'s — which the requests
    // [`exhaust`] sends through the same router, against the same Redis key, are what spend. The
    // residue is two counts on `rl:pub:127.0.0.1` for one window in a shared store: at the
    // production budget of 600 it is noise, and no other suite drives a read from the loopback
    // address (they use `2001:db8::1`, or [`unique_source`]). It is also why [`exhaust`] loops to
    // the first refusal instead of asserting that its first request was admitted — a second run
    // inside the same window finds that bucket already full.
    let router =
        router_over_a_db_that_answers_nothing(public_read_settings(ONE_READ, WINDOW_SECS)).await;
    let loopback = SocketAddr::from(([127, 0, 0, 1], 54_321));
    exhaust(&router, loopback).await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind an ephemeral port");
    let addr = listener.local_addr().expect("resolve the bound address");
    let served = router.clone();
    let server = tokio::spawn(async move {
        // `into_make_service_with_connect_info` is what `main.rs` serves with, and what puts the
        // peer address in the extensions this file installs by hand everywhere else.
        axum::serve(
            listener,
            served.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .expect("serve");
    });

    let outcome = connect_async(format!("ws://{addr}/ws")).await;

    server.abort();
    let error = match outcome {
        Err(error) => error,
        Ok((_stream, response)) => panic!(
            "a tokenless upgrade must never complete; the handshake answered {}",
            response.status()
        ),
    };
    let response = match error {
        WsError::Http(response) => response,
        other => panic!("expected an HTTP refusal, got: {other}"),
    };

    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "an upgrade from a source whose read budget is spent must be answered by the socket \
         route's own credential check, not by the counter: {}",
        String::from_utf8_lossy(response.body().as_deref().unwrap_or_default())
    );
}

#[tokio::test]
async fn an_exhausted_source_is_refused_by_the_guard_and_not_by_the_counter() {
    // Criterion 14. The two guarded routes are charged by nothing, so an over-budget source that
    // asks for one is told it has no credential — 401 from the guard, which is the answer it would
    // have got before this slice and the answer it gets after. A 429 here would mean the layer had
    // been applied to the assembled tree rather than to the five public reads.
    let router =
        router_over_a_db_that_answers_nothing(public_read_settings(ONE_READ, WINDOW_SECS)).await;
    let source = unique_source();
    exhaust(&router, source).await;

    let (profile, profile_body) = get(&router, "/api/users/me", source).await;
    let (upload, upload_body) = post(&router, "/api/uploads", source, String::new()).await;

    assert_eq!(
        profile,
        StatusCode::UNAUTHORIZED,
        "`/api/users/me` must be answered by the guard: {profile_body}"
    );
    assert_eq!(
        upload,
        StatusCode::UNAUTHORIZED,
        "`/api/uploads` must be answered by the guard: {upload_body}"
    );
}

#[tokio::test]
async fn the_public_read_budget_and_the_sign_in_budget_are_separate_counters() {
    // Criterion 13 and D33, in both directions, because a shared counter would be wrong in both.
    // Reads and sign-ins keyed together would mean a visitor who loaded the login screen could not
    // then sign in from it — and, the other way, that an attacker spraying passwords from an
    // address could take the login screen's own words away from everyone behind it.
    //
    // `router_over`'s database rather than the empty one, because this test needs an *admitted*
    // sign-in to be distinguishable from a refused one: every account lookup answers "no rows", so
    // an admitted sign-in is 401 `INVALID_CREDENTIALS` and a refused one is 429.
    let mut settings = public_read_settings(ONE_READ, WINDOW_SECS);
    // The one credential threshold this block lowers, and only for this test: the source dimension
    // has to be reachable for the second direction to have a precondition.
    settings.auth.rate_per_source_max_attempts = 1;
    let router = router_over(settings).await;
    let reader = unique_source();
    let signer = unique_source();

    // One direction: a source that has spent its read budget signs in and is answered on the
    // merits.
    exhaust(&router, reader).await;
    let (sign_in, sign_in_body) =
        login(&router, reader, &unique_email("reads-then-signs-in")).await;

    // The other: a source that has spent its sign-in budget reads and is answered on the merits.
    let (first_attempt, first_body) = login(&router, signer, &unique_email("signs-in")).await;
    let (spent, spent_body) = login(&router, signer, &unique_email("signs-in-again")).await;
    let (read, read_body) = get(&router, &format!("/api/lookups/{}", a_category()), signer).await;

    assert_eq!(
        sign_in,
        StatusCode::UNAUTHORIZED,
        "an exhausted read budget must not refuse a sign-in — the two dimensions share no \
         counter: {sign_in_body}"
    );
    assert_eq!(
        first_attempt,
        StatusCode::UNAUTHORIZED,
        "arrangement: the first sign-in is within the source budget: {first_body}"
    );
    assert_eq!(
        spent,
        StatusCode::TOO_MANY_REQUESTS,
        "arrangement: the second must spend it, or the read below is not a claim about an \
         exhausted credential budget: {spent_body}"
    );
    assert_ne!(
        read,
        StatusCode::TOO_MANY_REQUESTS,
        "an exhausted sign-in budget must not refuse a catalogue read: {read_body}"
    );
}

#[tokio::test]
async fn a_second_source_keeps_its_own_budget() {
    // Criterion 5, and the property that decides whether this limit is a limit or an outage: the
    // key carries the address, so one source spending its budget must leave every other source's
    // untouched. A global counter would pass every test above this one and fail this.
    let router =
        router_over_a_db_that_answers_nothing(public_read_settings(ONE_READ, WINDOW_SECS)).await;
    let exhausted = unique_source();
    let bystander = unique_source();
    exhaust(&router, exhausted).await;

    let (unaffected, unaffected_body) = get(
        &router,
        &format!("/api/lookups/{}", a_category()),
        bystander,
    )
    .await;

    assert_ne!(
        unaffected,
        StatusCode::TOO_MANY_REQUESTS,
        "a second address must keep its own budget: {unaffected_body}"
    );
}

#[tokio::test]
async fn a_refused_source_is_admitted_again_in_the_next_window() {
    // Criterion 6: the refusal ends by itself, with no operator and nothing to clear. The window is
    // one second — the shortest Redis can express, `EX` taking whole seconds — for the reason the
    // recipient-window test gives: this one genuinely has to wait, so it waits for as little as the
    // store can be asked to wait for.
    //
    // No `tokio::time::pause()`, deliberately: the timer is Redis's own key expiry, running in
    // another process against the real clock, and a paused test clock does not move it.
    let window = Duration::from_secs(1);
    let router =
        router_over_a_db_that_answers_nothing(public_read_settings(ONE_READ, window.as_secs()))
            .await;
    let source = unique_source();
    let path = format!("/api/lookups/{}", a_category());

    let (admitted, admitted_body) = get(&router, &path, source).await;
    let (refused, refused_body) = get(&router, &path, source).await;

    tokio::time::sleep(window + ADMISSION_POLL * 8).await;
    let (readmitted, readmitted_body) = get(&router, &path, source).await;

    assert_ne!(
        admitted,
        StatusCode::TOO_MANY_REQUESTS,
        "arrangement: the first read is within the budget: {admitted_body}"
    );
    assert_eq!(
        refused,
        StatusCode::TOO_MANY_REQUESTS,
        "arrangement: the second is over it: {refused_body}"
    );
    assert_ne!(
        readmitted,
        StatusCode::TOO_MANY_REQUESTS,
        "the window rolled over, so the source must be admitted again — a refusal here means \
         something outlived the window that should not have: {readmitted_body}"
    );
}

// The wire contract — technical-spec §13; security §11; D22.
//
// Three different things can produce a 429 on a credential endpoint: a flat budget spent, an
// escalating penalty being served, and a counter store that cannot be reached. The caller must
// not be able to tell which. A distinguishable escalation refusal is an oracle that answers
// "has this address been guessing?" and, worse, an outage refusal that looks different
// announces the outage to everyone who probes for it.
//
// Since D72 a fourth cause exists, on a different surface and from a different layer: a public
// catalogue read over its per-source budget. It joins the comparison below rather than getting a
// test of its own, because the property is equality between *all* the ways this API says no, and
// a second test asserting a second literal is how two spellings of a refusal drift apart. The new
// refusal is raised by a `route_layer` and the other three by handlers, which is precisely the
// difference worth pinning: same `AppError::RateLimited`, same `IntoResponse`, same bytes.

/// One JSON POST, with the response headers kept — the flat [`post`] discards them, and this
/// is a test about headers as much as bodies.
async fn post_full(
    router: &Router,
    path: &str,
    source: SocketAddr,
    body: String,
) -> (StatusCode, axum::http::HeaderMap, String) {
    let mut request = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .expect("a valid request");
    request.extensions_mut().insert(ConnectInfo(source));

    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("the router responds");

    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("the body collects")
        .to_bytes();

    (
        status,
        headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

/// A refusal rendered as the caller sees it: status line, every header sorted but the
/// per-request `x-request-id` — asserted present first, then left out — and the body verbatim.
///
/// Verbatim rather than a byte count, unlike `tests/password_reset_disclosure.rs`'s `wire` —
/// there the body is empty by contract and its *length* is the claim; here the body is the
/// error envelope and its exact text is.
fn wire(status: StatusCode, headers: &axum::http::HeaderMap, body: &str) -> String {
    let mut lines = vec![format!(
        "{} {}",
        status.as_u16(),
        status.canonical_reason().unwrap_or("")
    )];

    // The one header that differs on every response by design (correlation-ids spec §5
    // criterion 10): asserted here, on every response any caller renders, to be present exactly
    // once, and then left out of the rendering so an identity between two responses still holds.
    assert_eq!(
        headers.get_all("x-request-id").iter().count(),
        1,
        "the response does not carry exactly one x-request-id"
    );

    let mut rendered: Vec<String> = headers
        .iter()
        .filter(|(name, _)| name.as_str() != "x-request-id")
        .map(|(name, value)| format!("{name}: {}", value.to_str().unwrap_or("<not valid UTF-8>")))
        .collect();
    rendered.sort();
    lines.extend(rendered);

    lines.push(format!("body: {body}"));
    lines.join("\n")
}

/// A router whose counter store is unreachable, so every limited request fails closed.
///
/// `127.0.0.1:1` is refused immediately rather than hanging — the same choice
/// `services/general/rate_limit.rs`'s own tests make — and `connect` is tolerant of it by design, so a
/// dead cache degrades readiness rather than aborting boot (D19, technical-spec §3).
async fn router_over_a_dead_cache(mut settings: Settings) -> Router {
    settings.redis.url = "redis://127.0.0.1:1".to_owned();
    let cache = RedisHandle::connect(&settings.redis)
        .await
        .expect("the tolerant connect hands back a handle for a dead port");
    let connection = MockDatabase::new(DatabaseBackend::Postgres)
        .append_query_results(vec![Vec::<user::Model>::new(); MOCKED_READS])
        .into_connection();
    let state = common::app_state(settings, connection, cache).await;

    startup::build(state).expect("router builds")
}

#[tokio::test]
async fn every_cause_of_a_429_is_byte_identical_on_the_wire() {
    // Status, headers, body — the three refusals compared to each other rather than each to a
    // literal, because equality between them is the actual property and a literal would let all
    // three drift together into something that leaks.
    //
    // The snapshot then pins what they agree on. It is not a second way of writing the same
    // assertion: a snapshot fails on an *added* header or field too, and an added field is
    // exactly how this contract would break — a `retryAfter`, a `reason`, an
    // `X-RateLimit-Remaining`, each of them individually reasonable and each of them the
    // difference between an opaque refusal and an oracle.

    // Flat: one attempt allowed, escalation out of reach, so the second request is refused by
    // the budget and nothing else.
    let mut flat = exclusion_settings(UNREACHABLE_THRESHOLD, UNREACHABLE_THRESHOLD);
    flat.auth.rate_per_source_max_attempts = 1;
    let flat_router = router_over(flat).await;
    let flat_source = unique_source();
    let (_, _) = login(&flat_router, flat_source, &unique_email("flat")).await;
    let (flat_status, flat_headers, flat_body) = post_full(
        &flat_router,
        "/api/auth/login",
        flat_source,
        format!(
            r#"{{"email":"{}","password":"abcdefgh"}}"#,
            unique_email("flat")
        ),
    )
    .await;

    // Escalating: the flat budget is out of reach, so the refusal can only be the penalty.
    let escalating_router = source_escalating_router(WINDOW_SECS, WINDOW_SECS).await;
    let escalating_source = unique_source();
    fail_until_refused(&escalating_router, escalating_source).await;
    let (escalating_status, escalating_headers, escalating_body) = post_full(
        &escalating_router,
        "/api/auth/login",
        escalating_source,
        format!(
            r#"{{"email":"{}","password":"abcdefgh"}}"#,
            unique_email("escalating")
        ),
    )
    .await;

    // Outage: nothing was counted at all, and D22 says the answer is still a refusal.
    let outage_router =
        router_over_a_dead_cache(test_settings(UNREACHABLE_THRESHOLD, UNREACHABLE_THRESHOLD)).await;
    let (outage_status, outage_headers, outage_body) = post_full(
        &outage_router,
        "/api/auth/login",
        unique_source(),
        format!(
            r#"{{"email":"{}","password":"abcdefgh"}}"#,
            unique_email("outage")
        ),
    )
    .await;

    // A public read over its budget: a different surface, a different layer, and the refusal
    // reaches `IntoResponse` from a middleware rather than from a handler's `Err`.
    let reads =
        router_over_a_db_that_answers_nothing(public_read_settings(ONE_READ, WINDOW_SECS)).await;
    let read_source = unique_source();
    exhaust(&reads, read_source).await;
    let (read_status, read_headers, read_body) = get_full(
        &reads,
        &format!("/api/lookups/{}", a_category()),
        read_source,
    )
    .await;

    let flat_wire = wire(flat_status, &flat_headers, &flat_body);
    let escalating_wire = wire(escalating_status, &escalating_headers, &escalating_body);
    let outage_wire = wire(outage_status, &outage_headers, &outage_body);
    let read_wire = wire(read_status, &read_headers, &read_body);

    assert_eq!(
        flat_status,
        StatusCode::TOO_MANY_REQUESTS,
        "the flat budget must be what refused this: {flat_body}"
    );
    assert_eq!(
        escalating_wire, flat_wire,
        "an escalated refusal must be indistinguishable from a flat one, or the response \
         answers \"has this address been guessing?\""
    );
    assert_eq!(
        outage_wire, flat_wire,
        "and an outage refusal from both, or a probe can tell the world the store is down"
    );
    assert_eq!(
        read_wire, flat_wire,
        "and a public read refused at its mounting from all three — the layer and the handlers \
         must answer with the same bytes, or which limit a caller tripped is readable from the \
         response"
    );

    insta::assert_snapshot!(flat_wire, @r###"
    429 Too Many Requests
    access-control-expose-headers: x-request-id
    content-length: 58
    content-type: application/json
    referrer-policy: no-referrer
    strict-transport-security: max-age=31536000
    vary: origin
    x-content-type-options: nosniff
    body: {"error":{"code":"RATE_LIMITED","message":"rate limited"}}
    "###);
}

#[tokio::test]
async fn each_fail_closed_429_over_a_dead_store_carries_its_own_request_id() {
    // Correlation-ids criteria 1 and 2 on the one refusal no counter produced: the outage 429 is
    // the answer an operator most needs to join to a log line, because nothing was counted and
    // the store's WARN is the only record of why.
    let router =
        router_over_a_dead_cache(test_settings(UNREACHABLE_THRESHOLD, UNREACHABLE_THRESHOLD)).await;
    let mut ids = Vec::new();

    for label in ["outage-id-a", "outage-id-b"] {
        let (status, headers, body) = post_full(
            &router,
            "/api/auth/login",
            unique_source(),
            format!(
                r#"{{"email":"{}","password":"abcdefgh"}}"#,
                unique_email(label)
            ),
        )
        .await;

        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
        let values: Vec<_> = headers.get_all("x-request-id").iter().collect();
        assert_eq!(values.len(), 1, "exactly one x-request-id: {headers:?}");
        let id = values[0].to_str().expect("a textual x-request-id");
        assert!(common::is_request_id(id), "not 32 lowercase hex: {id}");
        ids.push(id.to_owned());
    }

    assert_ne!(ids[0], ids[1], "two refusals, two ids");
}

// ---------------------------------------------------------------------------------------
// The client address — edge-hardening technical-spec §4, §11, D101; spec.md criteria 1-3, 6
// and 10.
//
// Every test above sends from a peer nothing trusts, so the address its limit is keyed on is the
// peer's own. These put a listed proxy in front: the peer is the proxy, and the key is the last
// address its `X-Forwarded-For` carries. What is asserted is always the limiter's own answer,
// whose budget a request spent, and never a key read back out of the store.
//
// Every address that can become a key comes from [`unique_source`], **the proxy's included**. A
// listed proxy that sends no usable header is keyed on itself (§4), and so is every forwarded
// request the day a handler stops consulting the list, which is the regression these exist to
// catch; a fixed proxy address would carry that failure's budget into the next run.
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn one_forwarded_clients_escalation_does_not_delay_another_behind_the_same_proxy() {
    // Criterion 1, and the reason the slice exists: behind a proxy every request has one peer, so
    // a limit keyed on the peer lets one client's failures refuse everybody else's sign-in.
    //
    // The failures are an inline loop and not [`fail_until_refused`], which sends from a bare peer
    // and so cannot fail *as a forwarded client*. A minute-long delay for the reason
    // [`a_source_is_refused_with_its_flat_attempt_budget_still_in_hand`] gives: nothing here
    // waits, so nothing here may expire.
    let proxy = unique_source();
    let mut settings = escalating_settings(WINDOW_SECS, WINDOW_SECS);
    settings.auth.backoff_source_failure_threshold = ESCALATION_FAILURES;
    settings.server.trusted_proxies = vec![proxy.ip()];
    let router = router_over(settings).await;

    let escalated = unique_source();
    let bystander = unique_source();
    let sign_in = async |client: SocketAddr, label: &str| {
        let body = format!(
            r#"{{"email":"{}","password":"abcdefgh"}}"#,
            unique_email(label)
        );
        forwarded(&router, "POST", "/api/auth/login", proxy, client, body).await
    };

    for failure in 1..=ESCALATION_FAILURES {
        let (status, body) = sign_in(escalated, "forwarded-failing").await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "arrangement: failure {failure} is admitted and answered on the merits: {body}"
        );
    }

    let (refused, refused_body) = sign_in(escalated, "forwarded-escalated").await;
    let (unaffected, unaffected_body) = sign_in(bystander, "forwarded-bystander").await;

    assert_eq!(
        refused,
        StatusCode::TOO_MANY_REQUESTS,
        "arrangement: the client that filled its failure window is refused: {refused_body}"
    );
    assert_eq!(
        unaffected,
        StatusCode::UNAUTHORIZED,
        "a second client behind the same proxy must be answered on its merits, and met the \
         first one's penalty instead: {unaffected_body}"
    );
}

#[tokio::test]
async fn a_forwarded_address_buys_no_fresh_budget_unless_a_listed_proxy_sent_it() {
    // Criteria 2 and 3: the header is the client's to write, so it is believed only from a peer
    // the operator listed. Two arrangements that must behave as one, nobody listed and somebody
    // listed who is not this peer, and in both a forged value must do nothing in either direction:
    // buy its sender no second budget, and spend nothing of the address it names.
    //
    // A loop with the arrangement in every message, as the tests above do without `rstest`.
    for (arrangement, trusted) in [
        ("no trusted proxy", Vec::new()),
        ("an untrusted peer", vec![unique_source().ip()]),
    ] {
        // Two sign-ins per source and the account budget out of reach. Three failures are far
        // under the ten `mock_settings` escalates at, so the only thing that can refuse below is
        // one address's flat budget.
        let mut settings = test_settings(UNREACHABLE_THRESHOLD, 2);
        settings.server.trusted_proxies = trusted;
        let router = router_over(settings).await;

        let peer = unique_source();
        let named = unique_source();
        let sign_in_claiming = async |claimed: SocketAddr| {
            let body = format!(
                r#"{{"email":"{}","password":"abcdefgh"}}"#,
                unique_email("forged")
            );
            forwarded(&router, "POST", "/api/auth/login", peer, claimed, body).await
        };

        for attempt in 1..=2 {
            let (status, body) = sign_in_claiming(named).await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED,
                "{arrangement}: arrangement: attempt {attempt} is within the peer's budget: {body}"
            );
        }

        let (rotated, rotated_body) = sign_in_claiming(unique_source()).await;
        let (spared, spared_body) = login(&router, named, &unique_email("forged-named")).await;

        assert_eq!(
            rotated,
            StatusCode::TOO_MANY_REQUESTS,
            "{arrangement}: a new `X-Forwarded-For` value must not buy the peer a fresh budget: \
             {rotated_body}"
        );
        assert_eq!(
            spared,
            StatusCode::UNAUTHORIZED,
            "{arrangement}: the address a forged header named must still have its whole budget: \
             {spared_body}"
        );
    }
}

#[tokio::test]
async fn two_forwarded_clients_have_separate_public_read_budgets_and_one_64_shares_one() {
    // Criterion 6 on the one limit a layer charges rather than a handler, in two halves that share
    // a router and nothing else. "Admitted" is "not 429" for the reason
    // [`each_public_read_refuses_the_second_request_from_one_source`] gives.
    let proxy = unique_source();
    let mut settings = public_read_settings(ONE_READ, WINDOW_SECS);
    settings.server.trusted_proxies = vec![proxy.ip()];
    let router = router_over_a_db_that_answers_nothing(settings).await;
    let a_read = || format!("/api/lookups/{}", a_category());

    // Behind the proxy: the budget is each forwarded client's, not the proxy's.
    let reader = unique_source();
    let read_as = async |client: SocketAddr| {
        forwarded(&router, "GET", &a_read(), proxy, client, String::new()).await
    };

    let (first, first_body) = read_as(reader).await;
    let (second, second_body) = read_as(reader).await;
    let (other, other_body) = read_as(unique_source()).await;

    assert_ne!(
        first,
        StatusCode::TOO_MANY_REQUESTS,
        "arrangement: a forwarded client's first read is within the budget of {ONE_READ}: \
         {first_body}"
    );
    assert_eq!(
        second,
        StatusCode::TOO_MANY_REQUESTS,
        "arrangement: and its second is over it: {second_body}"
    );
    assert_ne!(
        other,
        StatusCode::TOO_MANY_REQUESTS,
        "a second client behind the same proxy must keep its own budget: {other_body}"
    );

    // With nothing forwarding: an IPv6 client is its /64, so the next host along has no budget of
    // its own. That two different /64s do not share one is every other test in this file, since
    // [`unique_source`] puts its nonce above the /64.
    let resident = unique_source();
    let IpAddr::V6(host) = resident.ip() else {
        panic!("`unique_source` draws from an IPv6 prefix");
    };
    let neighbour = SocketAddr::new(
        Ipv6Addr::from_bits(host.to_bits() + 1).into(),
        resident.port(),
    );
    exhaust(&router, resident).await;

    let (same_network, same_network_body) = get(&router, &a_read(), neighbour).await;

    assert_eq!(
        same_network,
        StatusCode::TOO_MANY_REQUESTS,
        "{} is in the /64 of {}, whose budget is spent, and must share it: {same_network_body}",
        neighbour.ip(),
        resident.ip()
    );
}

#[tokio::test]
async fn each_of_the_six_credential_endpoints_keys_on_the_forwarded_client() {
    // Criterion 10 from the outside. The six handlers each name their own extractor, so "all of
    // them use the rule" is six claims, and one left reading the peer would keep every other
    // test in this block green. Driven off the census list, so a seventh is a seventh here.
    //
    // One attempt per source, and three requests per endpoint: a forwarded one, a direct one from
    // the address it was forwarded for, and a forwarded one for somebody else. The second is
    // refused only if the first was counted against the client, and the third is admitted only if
    // it was not counted against the proxy. `{}` is a 422 on all six and still spends the source
    // budget ([`a_malformed_body_is_still_counted_against_the_source`]), which keeps the service
    // and the account and recipient dimensions out of it.
    let proxy = unique_source();
    let mut settings = test_settings(UNREACHABLE_THRESHOLD, 1);
    settings.server.trusted_proxies = vec![proxy.ip()];
    let router = router_over(settings).await;
    let empty = || "{}".to_owned();

    let expected = [
        StatusCode::UNPROCESSABLE_ENTITY,
        StatusCode::TOO_MANY_REQUESTS,
        StatusCode::UNPROCESSABLE_ENTITY,
    ];
    let mut wrong = Vec::new();
    for path in common::HANDLER_LIMITED {
        let client = unique_source();

        let (via_proxy, _) = forwarded(&router, "POST", path, proxy, client, empty()).await;
        let (direct, _) = post(&router, path, client, empty()).await;
        let (for_another, _) =
            forwarded(&router, "POST", path, proxy, unique_source(), empty()).await;

        let answered = [via_proxy, direct, for_another];
        if answered != expected {
            wrong.push(format!("{path}: {answered:?}"));
        }
    }

    assert!(
        wrong.is_empty(),
        "forwarded for a client, direct from that client, forwarded for another must answer \
         {expected:?}; these endpoints key on something other than the forwarded client: \
         {wrong:#?}"
    );
}
