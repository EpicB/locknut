//! The router's contract, exercised without binding a port.
//!
//! `oneshot` drives the assembled router directly — same layers, same handlers, no
//! socket. Tests that spawn a real server are slower and flakier for no extra
//! coverage at this level.
//!
//! Every test but one runs over a `MockDatabase` and touches no real database. The
//! exception is [`readiness_reports_503_when_the_pool_cannot_answer`], which needs a real,
//! *severable* connection to prove the degraded path — so this binary requires Postgres
//! for that one test, which belongs to §9's integration box (tasks.md).
//!
//! The binary's one [`common::captured_logs`] buffer is installed from [`test_state`] and from
//! every test that builds its own state, before any request, because `tracing` caches a callsite's
//! interest the first time it is reached (`tests/access_log.rs`). The correlation-ids tests, the
//! panic test and the client-address tests at the bottom read it; the buffer holds every test's
//! lines, so each keys on its own responses' ids.

mod common;

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use rust_backend::core::services::general::rate_limit::{Endpoint, IRateLimiter};
use rust_backend::core::settings::config::RedisSettings;
use rust_backend::core::settings::error::AppError;
use rust_backend::utilities::redis::RedisHandle;
use rust_backend::web::startup::{self, AppState};
use sea_orm::{DatabaseBackend, MockDatabase};
use tower::ServiceExt;

/// State over a mock connection and the real cache. These tests exercise `/health`,
/// readiness, CORS, and 404; only readiness touches a dependency, and it reaches the cache
/// rather than the database — so the mock connection answers `ping()` and is never queried.
async fn test_state() -> AppState {
    let _ = common::captured_logs();

    common::app_state(
        common::mock_settings(),
        MockDatabase::new(DatabaseBackend::Postgres).into_connection(),
        common::test_cache().await,
    )
    .await
}

async fn get(path: &str) -> (StatusCode, String) {
    let router = startup::build(test_state().await).expect("router builds");

    let response = router
        .oneshot(
            Request::builder()
                .uri(path)
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router responds");

    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body collects")
        .to_bytes();

    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn health_returns_ok() {
    let (status, body) = get("/health").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, r#"{"status":"ok"}"#);
}

#[tokio::test]
async fn readiness_reports_ok_when_the_pool_answers() {
    // Drives the full router — including `State<AppState>` extraction — over a mock
    // whose `ping()` succeeds and a reachable cache (`common::test_cache`), so this covers
    // the 200 / healthy path end to end with both dependencies answering. The 503 path (a
    // pool that cannot answer, and the timeout) needs a real, severable connection and
    // belongs to §9's integration box.
    let (status, body) = get("/health/ready").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        r#"{"status":"ok","checks":{"postgres":"ok","redis":"ok"}}"#
    );
}

#[tokio::test]
async fn readiness_reports_503_when_the_pool_cannot_answer() {
    // A real connection, cloned into the factory, then severed: `DatabaseConnection::close`
    // closes the shared sqlx pool, and the clone the factory holds shares that pool — so
    // its `ping()` now fails. This is the severable-connection path the 200 test over the
    // mock cannot reach (see `readiness_reports_ok_when_the_pool_answers`).
    let _ = common::captured_logs();
    let conn = common::test_connection().await;
    // A reachable cache isolates postgres as the sole cause of the degraded verdict — redis
    // reports "ok" while postgres reports "unreachable", proving the two are reported
    // independently. Every service handle is built over the (about to be severed)
    // connection, which is safe because this test drives readiness and never a service.
    let state = common::app_state(
        common::mock_settings(),
        conn.clone(),
        common::test_cache().await,
    )
    .await;
    conn.close()
        .await
        .expect("closing the shared pool severs every clone of it");

    let router = startup::build(state).expect("router builds");
    let response = router
        .oneshot(
            Request::builder()
                .uri("/health/ready")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router responds");

    let status = response.status();
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body collects")
        .to_bytes();
    let body = String::from_utf8_lossy(&body).into_owned();

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    // The exact degraded shape the handler emits — postgres named as unreachable while the
    // reachable cache stays "ok" (the verdicts are independent), and no connection string
    // anywhere in it (technical-spec §11, security.md §1).
    assert_eq!(
        body,
        r#"{"status":"degraded","checks":{"postgres":"unreachable","redis":"ok"}}"#
    );
    assert!(
        !body.contains("://") && !body.contains("5432") && !body.contains("5433"),
        "the degraded body must not carry a connection string or host: {body}"
    );
}

#[tokio::test]
async fn readiness_reports_503_when_the_cache_cannot_answer() {
    // The mirror of `readiness_reports_503_when_the_pool_cannot_answer`, in the other
    // direction: the cache is severed while the database stays up, so redis reads
    // "unreachable" while postgres reads "ok". Together the two tests prove the verdicts are
    // genuinely independent — either dependency can fail without masking the other's result.
    let mut state = test_state().await;
    // Repoint the cache at a refused local port. `connect` is tolerant (returns `Ok` even
    // for a dead server, so an unreachable cache degrades readiness rather than aborting
    // boot), and `retries = 0` makes the readiness `ping` fail *fast*: nothing listens on
    // port 1, so the connect is refused immediately rather than hanging to the 2s ceiling.
    // 127.0.0.1:1 is a refused port, deliberately not a black-hole address that would stall.
    state.cache = rust_backend::utilities::redis::RedisHandle::connect(&RedisSettings {
        url: "redis://127.0.0.1:1".to_owned(),
        connect_timeout_secs: 1,
    })
    .await
    .expect("tolerant connect returns Ok even for a dead port");

    let router = startup::build(state).expect("router builds");
    let response = router
        .oneshot(
            Request::builder()
                .uri("/health/ready")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router responds");

    let status = response.status();
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body collects")
        .to_bytes();
    let body = String::from_utf8_lossy(&body).into_owned();

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    // The degraded shape's mirror: redis named "unreachable" while the reachable mock
    // database stays "ok" (the verdicts are independent), and no connection string anywhere
    // — the failed-ping cause is logged, never rendered (technical-spec §11, security.md §1).
    assert_eq!(
        body,
        r#"{"status":"degraded","checks":{"postgres":"ok","redis":"unreachable"}}"#
    );
    assert!(
        !body.contains("://") && !body.contains("6379") && !body.contains("127.0.0.1"),
        "the degraded body must not carry a connection string or host: {body}"
    );
}

#[tokio::test]
async fn readiness_checks_expose_only_postgres_and_redis() {
    // The regression guard for the shape of `checks`. `AppState` already holds a `mail`
    // transport, and Phase 3 will hold an SMS client; neither may ever join readiness
    // (technical-spec §5, §7). This pins the whole healthy readiness body inline: a leaked
    // `smtp`/`sms`/`mail` field under `checks` would change the snapshot and fail this test.
    // Taken over `test_state()` with both dependencies up, so `status` is "ok" and both
    // verdicts are "ok". Parsed to `serde_json::Value` first so the snapshot is over the
    // decoded structure, not a byte string.
    let (status, body) = get("/health/ready").await;

    assert_eq!(status, StatusCode::OK);
    let parsed: serde_json::Value =
        serde_json::from_str(&body).expect("the readiness body is JSON");

    insta::assert_json_snapshot!(parsed, @r###"
    {
      "checks": {
        "postgres": "ok",
        "redis": "ok"
      },
      "status": "ok"
    }
    "###);
}

#[tokio::test]
async fn unknown_path_returns_the_error_envelope() {
    let (status, body) = get("/nope").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        r#"{"error":{"code":"NOT_FOUND","message":"resource not found"}}"#
    );
}

#[tokio::test]
async fn cors_allows_the_configured_origin() {
    let router = startup::build(test_state().await).expect("router builds");

    let response = router
        .oneshot(
            Request::builder()
                .uri("/health")
                .header(header::ORIGIN, "http://localhost:4200")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router responds");

    assert_eq!(
        response
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .map(|v| v.to_str().unwrap_or_default()),
        Some("http://localhost:4200")
    );
    // Correlation-ids criterion 4: without this a browser on the allowed origin cannot read the
    // id it would quote in a report.
    assert_eq!(
        response
            .headers()
            .get(header::ACCESS_CONTROL_EXPOSE_HEADERS)
            .map(|v| v.to_str().unwrap_or_default()),
        Some("x-request-id")
    );
}

#[tokio::test]
async fn cors_rejects_an_unconfigured_origin() {
    let router = startup::build(test_state().await).expect("router builds");

    let response = router
        .oneshot(
            Request::builder()
                .uri("/health")
                .header(header::ORIGIN, "https://evil.example.com")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router responds");

    // The request still succeeds — CORS is enforced by the browser. What matters is
    // that the header granting access is absent.
    assert!(
        response
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none()
    );
}

// === Correlation ids: what the log holds ==========================================
//
// Spec 2026-09-23-correlation-ids-and-error-metrics, criteria 3, 7 and 8.

/// A cache on a refused port — for the one test whose route reads the cache, where a live Redis
/// could answer from a body another binary left there instead of reaching the database.
async fn dead_cache() -> RedisHandle {
    RedisHandle::connect(&RedisSettings {
        url: "redis://127.0.0.1:1".to_owned(),
        connect_timeout_secs: 1,
    })
    .await
    .expect("tolerant connect returns Ok even for a dead port")
}

/// The response's one `x-request-id`, asserted to have the drawn shape.
fn request_id(response: &Response) -> String {
    let id = response
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .expect("every response carries a textual x-request-id");
    assert!(common::is_request_id(id), "not 32 lowercase hex: {id}");

    id.to_owned()
}

/// The value of `name=` in one fmt-rendered line, whether it is a span field (ended by a space or
/// `}`) or an event field (ended by a space).
fn field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let prefix = format!("{name}=");
    line.split(|c: char| c.is_whitespace() || c == '{' || c == '}')
        .find_map(|token| token.strip_prefix(prefix.as_str()))
}

#[tokio::test]
async fn an_inbound_request_id_reaches_no_captured_line() {
    // Criterion 3's second half: the in-crate tests show the header is not reflected; this shows
    // the value is not *logged* either, at any level, short or 8 KiB. Each sentinel's unit is a
    // string nothing else in the binary writes, so one hit anywhere in the buffer is the failure.
    let logs = common::captured_logs();
    let router = startup::build(test_state().await).expect("router builds");
    let long_unit = "k7w-inbound-id-sentinel-";
    let long = long_unit.repeat(8192 / long_unit.len() + 1)[..8192].to_owned();

    for (unit, sentinel) in [
        ("zqx-inbound-id-sentinel", "zqx-inbound-id-sentinel"),
        (long_unit, long.as_str()),
    ] {
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .header("x-request-id", sentinel)
                    .body(Body::empty())
                    .expect("valid request"),
            )
            .await
            .expect("router responds");

        let id = request_id(&response);
        let logged = logs.contents();
        let carried = format!("request_id={id}");
        let access_line = logged
            .lines()
            .find(|line| line.contains("finished processing request") && line.contains(&carried));
        assert!(
            access_line.is_some(),
            "the request's own access line was not captured, so the sweep below proves nothing"
        );
        let leaked: Vec<&str> = logged.lines().filter(|line| line.contains(unit)).collect();
        assert!(
            leaked.is_empty(),
            "the inbound {}-byte x-request-id reached the log: {leaked:?}",
            sentinel.len()
        );
    }
}

#[tokio::test]
async fn a_500_is_joined_to_its_id_and_counted_by_route() {
    // Criteria 7 and 8 over one router: a database that answers nothing makes `GET /api/languages`
    // a 500 (the cache is dead, so it is a miss, and the public-read limit fails open over it), and
    // one `GET /health` beside it is the healthy route. Only these two requests' lines are counted
    // — picked out by their ids — because the buffer holds every test's.
    let logs = common::captured_logs();
    let cache = dead_cache().await;
    assert!(
        cache.ping().await.is_err(),
        "the dead cache answered, so the route could be served from it"
    );
    let state = common::app_state(
        common::mock_settings(),
        MockDatabase::new(DatabaseBackend::Postgres).into_connection(),
        cache,
    )
    .await;
    let router = startup::build(state).expect("router builds");

    let failed = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/languages")
                .extension(ConnectInfo(SocketAddr::from(([203, 0, 113, 9], 54_321))))
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router responds");
    let healthy = router
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router responds");

    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(healthy.status(), StatusCode::OK);
    let (failed_id, healthy_id) = (request_id(&failed), request_id(&healthy));
    let body = failed
        .into_body()
        .collect()
        .await
        .expect("body collects")
        .to_bytes();
    assert_eq!(
        body, r#"{"error":{"code":"INTERNAL","message":"database error"}}"#,
        "the 500 is the database's, not an extractor's"
    );
    let logged = logs.contents();
    let ours: Vec<&str> = logged
        .lines()
        .filter(|line| {
            [&failed_id, &healthy_id]
                .iter()
                .any(|id| field(line, "request_id") == Some(id.as_str()))
        })
        .collect();

    let cause: Vec<&&str> = ours
        .iter()
        .filter(|line| line.contains("request failed"))
        .collect();
    assert!(
        matches!(cause.as_slice(), [line] if line.trim_start().starts_with("ERROR")
            && field(line, "request_id") == Some(failed_id.as_str())
            && field(line, "code") == Some("Internal")),
        "criterion 7: one ERROR `request failed` line under the 500's id, code=Internal: {ours:#?}"
    );
    let finished: Vec<&str> = ours
        .iter()
        .copied()
        .filter(|line| line.contains("finished processing request"))
        .collect();
    assert!(
        finished
            .iter()
            .any(|line| field(line, "request_id") == Some(failed_id.as_str())
                && field(line, "status") == Some("500")
                && field(line, "route") == Some("/api/languages")),
        "criterion 7: the 500's access line carries status=500 and its route: {finished:#?}"
    );

    // Criterion 8: errors over total, per route, from the two fields and nothing else.
    let mut rates: BTreeMap<&str, (u32, u32)> = BTreeMap::new();
    for line in &finished {
        let route = field(line, "route").expect("every access line carries route=");
        let status: u16 = field(line, "status")
            .and_then(|status| status.parse().ok())
            .expect("every access line carries a numeric status=");
        let (errors, total) = rates.entry(route).or_default();
        *errors += u32::from(status >= 500);
        *total += 1;
    }
    assert_eq!(
        rates,
        BTreeMap::from([("/api/languages", (1, 1)), ("/health", (0, 1))]),
        "criterion 8's arithmetic over: {finished:#?}"
    );
}

// === Edge hardening: a handler that panics ========================================
//
// Spec 2026-11-22-edge-hardening, criteria 11 to 13 (and 14 on the same response).

/// The message [`PanickingLimiter`] panics with, and the string criterion 13 hunts for. Nonsense
/// on purpose: nothing else in this repository writes it, so one `contains` over the captured
/// buffer answers "did the payload reach a log line?".
const PANIC_SENTINEL: &str = "handler-panic-sentinel-must-not-be-logged";

/// An [`IRateLimiter`] whose public-read check panics: what makes a real route's handling panic,
/// since the routes are fixed and the tier reaches only `startup::build` (technical-spec §11).
/// The request reaches that one method of the seven.
struct PanickingLimiter;

#[async_trait]
impl IRateLimiter for PanickingLimiter {
    async fn check_source(&self, _endpoint: Endpoint, _ip: IpAddr) -> Result<(), AppError> {
        Ok(())
    }

    async fn check_account(&self, _email: &str) -> Result<(), AppError> {
        Ok(())
    }

    async fn check_recipient(&self, _email: &str) -> Result<(), AppError> {
        Ok(())
    }

    async fn admits_public_read(&self, _ip: IpAddr) -> bool {
        panic!("{PANIC_SENTINEL}");
    }

    async fn record_source_failure(&self, _endpoint: Endpoint, _ip: IpAddr) {}

    async fn record_account_failure(&self, _email: &str) {}

    async fn clear_account(&self, _email: &str) {}
}

#[tokio::test]
async fn a_panicking_request_is_a_counted_500_that_carries_its_id_and_not_its_message() {
    // `GET /api/languages` reaches the public-read check, and the double panics there. The catch
    // layer is inside CORS, the access log, the header layers and the id, so the 500 it makes
    // leaves through all of them. Rust's default hook still prints the message to standard error
    // while this runs; that is not the service's logger, and the captured buffer is.
    let logs = common::captured_logs();
    let state = AppState {
        limiter: Arc::new(PanickingLimiter),
        ..test_state().await
    };
    let router = startup::build(state).expect("router builds");

    let response = router
        .oneshot(
            Request::builder()
                .uri("/api/languages")
                .header(header::ORIGIN, "http://localhost:4200")
                .extension(ConnectInfo(SocketAddr::from(([203, 0, 113, 9], 54_321))))
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router responds");

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let id = request_id(&response);
    for (name, value) in [
        ("x-request-id", id.as_str()),
        ("access-control-allow-origin", "http://localhost:4200"),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("strict-transport-security", "max-age=31536000"),
    ] {
        let values: Vec<_> = response.headers().get_all(name).iter().collect();
        assert_eq!(values, [value], "criteria 11 and 14: exactly one {name}");
    }
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body collects")
        .to_bytes();
    assert_eq!(
        body, r#"{"error":{"code":"INTERNAL","message":"internal error"}}"#,
        "criterion 11: the internal-fault envelope, whole"
    );
    assert!(
        !String::from_utf8_lossy(&body).contains(PANIC_SENTINEL),
        "criterion 13: the panic's message is in the body"
    );

    let logged = logs.contents();
    let ours: Vec<&str> = logged
        .lines()
        .filter(|line| field(line, "request_id") == Some(id.as_str()))
        .collect();
    let cause: Vec<&&str> = ours
        .iter()
        .filter(|line| line.contains("request failed"))
        .collect();
    // `detail` is pinned between its neighbours rather than through `field`, which ends a value at
    // the first space and would return `a`.
    assert!(
        matches!(cause.as_slice(), [line] if line.trim_start().starts_with("ERROR")
            && field(line, "code") == Some("Internal")
            && line.contains(" detail=a handler panicked code=")),
        "criterion 12: one ERROR `request failed` line under the id, code=Internal, \
         detail=a handler panicked: {ours:#?}"
    );
    assert!(
        ours.iter()
            .any(|line| line.contains("finished processing request")
                && field(line, "status") == Some("500")
                && field(line, "route") == Some("/api/languages")),
        "criterion 12: the access line carries status=500 and the route: {ours:#?}"
    );
    let leaked: Vec<&str> = logged
        .lines()
        .filter(|line| line.contains(PANIC_SENTINEL))
        .collect();
    assert!(
        leaked.is_empty(),
        "criterion 13: the panic's message reached the log: {leaked:#?}"
    );
}

// === Edge hardening: the client address ===========================================
//
// Spec 2026-11-22-edge-hardening, criteria 5 and 9 (technical-spec §4, D101).

/// A value no address parser accepts and nothing else in this binary writes, sent as the whole
/// `X-Forwarded-For` header: one `contains` over the captured buffer answers "did the header's
/// text reach a log line?".
const FORWARDED_SENTINEL: &str = "forwarded-for-sentinel-must-not-be-logged";

/// The peer the two tests below list in `server.trusted_proxies` and send from. Fixed, because
/// [`RecordingLimiter`] counts nothing in a store that a later run could meet.
fn a_trusted_proxy() -> SocketAddr {
    SocketAddr::from(([192, 0, 2, 44], 54_321))
}

/// An [`IRateLimiter`] that admits everything and keeps the address each public read was charged
/// to: the key a request was counted on, read without a store.
#[derive(Default)]
struct RecordingLimiter(Mutex<Vec<IpAddr>>);

impl RecordingLimiter {
    fn charged(&self) -> Vec<IpAddr> {
        self.0.lock().expect("no test panics holding it").clone()
    }
}

#[async_trait]
impl IRateLimiter for RecordingLimiter {
    async fn check_source(&self, _endpoint: Endpoint, _ip: IpAddr) -> Result<(), AppError> {
        Ok(())
    }

    async fn check_account(&self, _email: &str) -> Result<(), AppError> {
        Ok(())
    }

    async fn check_recipient(&self, _email: &str) -> Result<(), AppError> {
        Ok(())
    }

    async fn admits_public_read(&self, ip: IpAddr) -> bool {
        self.0.lock().expect("no test panics holding it").push(ip);
        true
    }

    async fn record_source_failure(&self, _endpoint: Endpoint, _ip: IpAddr) {}

    async fn record_account_failure(&self, _email: &str) {}

    async fn clear_account(&self, _email: &str) {}
}

/// A router that lists [`a_trusted_proxy`], over a [`RecordingLimiter`] the caller keeps.
async fn a_router_behind_a_proxy() -> (Router, Arc<RecordingLimiter>) {
    let limiter = Arc::new(RecordingLimiter::default());
    let mut settings = common::mock_settings();
    settings.server.trusted_proxies = vec![a_trusted_proxy().ip()];
    let state = AppState {
        settings: Arc::new(settings),
        limiter: limiter.clone(),
        ..test_state().await
    };

    (startup::build(state).expect("router builds"), limiter)
}

/// `GET /openapi.json` from [`a_trusted_proxy`] with `headers`. The one public read that needs
/// neither the store nor the database, so a request the limit admits is a 200.
async fn read_through_the_proxy(router: &Router, headers: &[(&str, &str)]) -> Response {
    let mut request = Request::builder()
        .uri("/openapi.json")
        .extension(ConnectInfo(a_trusted_proxy()));
    for (name, value) in headers {
        request = request.header(*name, *value);
    }

    router
        .clone()
        .oneshot(request.body(Body::empty()).expect("valid request"))
        .await
        .expect("router responds")
}

#[tokio::test]
async fn a_trusted_proxy_with_no_usable_header_is_keyed_on_itself_and_says_so_once() {
    // Criterion 5, for both shapes of "no usable header". The proxy is listed, so its header is
    // the only thing that could name a client; without one the request is still served, it is
    // counted against the proxy, and one WARN line under the request's id says which shape it was.
    // The unparseable value is the sentinel, and the sweep at the end is over every line this
    // binary captured: the line gives the shape and the peer, and never the header's text.
    let logs = common::captured_logs();
    let (router, limiter) = a_router_behind_a_proxy().await;
    let proxy = a_trusted_proxy().ip();
    let peer = proxy.to_string();

    for (shape, headers) in [
        ("missing", &[][..]),
        (
            "unparseable",
            &[("x-forwarded-for", FORWARDED_SENTINEL)][..],
        ),
    ] {
        let response = read_through_the_proxy(&router, headers).await;

        assert_eq!(response.status(), StatusCode::OK, "{shape}: served");
        let id = request_id(&response);
        let logged = logs.contents();
        let ours: Vec<&str> = logged
            .lines()
            .filter(|line| field(line, "request_id") == Some(id.as_str()))
            .collect();
        let warned: Vec<&&str> = ours
            .iter()
            .filter(|line| line.contains("a trusted proxy sent no usable x-forwarded-for"))
            .collect();
        // `field` keeps a string field's quotes; `peer` is a `Display` field and has none.
        let quoted = format!("\"{shape}\"");
        assert!(
            matches!(warned.as_slice(), [line] if line.trim_start().starts_with("WARN")
                && field(line, "shape") == Some(quoted.as_str())
                && field(line, "peer") == Some(peer.as_str())),
            "one WARN line under the request's id, with shape={quoted} and peer={peer}: {ours:#?}"
        );
    }

    assert_eq!(
        limiter.charged(),
        [proxy, proxy],
        "each request is counted against the proxy's own address"
    );
    let logged = logs.contents();
    let leaked: Vec<&str> = logged
        .lines()
        .filter(|line| line.contains(FORWARDED_SENTINEL))
        .collect();
    assert!(
        leaked.is_empty(),
        "the text of an X-Forwarded-For header reached the log: {leaked:#?}"
    );
}

#[tokio::test]
async fn a_trusted_peers_inbound_request_id_is_neither_reflected_nor_logged() {
    // Criterion 9: a peer is listed for the client's address and for nothing else, so
    // [`an_inbound_request_id_reaches_no_captured_line`] has to hold from it too. The limiter's
    // record is the arrangement: the read was counted against the forwarded address, so this peer
    // was believed about that, and its id was still dropped.
    let logs = common::captured_logs();
    let (router, limiter) = a_router_behind_a_proxy().await;
    let sentinel = "p3v-trusted-inbound-id-sentinel";
    let client: IpAddr = "198.51.100.23".parse().expect("a valid address");

    let response = read_through_the_proxy(
        &router,
        &[
            ("x-forwarded-for", "198.51.100.23"),
            ("x-request-id", sentinel),
        ],
    )
    .await;

    assert_eq!(
        limiter.charged(),
        [client],
        "arrangement: the peer is trusted, so the read is counted against the address it forwarded"
    );
    let id = request_id(&response);
    assert!(
        !format!("{:?}", response.headers()).contains(sentinel),
        "the inbound x-request-id was reflected: {:?}",
        response.headers()
    );
    let logged = logs.contents();
    let carried = format!("request_id={id}");
    assert!(
        logged
            .lines()
            .any(|line| line.contains("finished processing request") && line.contains(&carried)),
        "the request's own access line was not captured, so the sweep below proves nothing"
    );
    let leaked: Vec<&str> = logged
        .lines()
        .filter(|line| line.contains(sentinel))
        .collect();
    assert!(
        leaked.is_empty(),
        "a trusted peer's inbound x-request-id reached the log: {leaked:#?}"
    );
}
