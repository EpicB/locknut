//! The access log is a regression guard, and it needs a process to itself.
//!
//! `tracing` caches per-callsite interest globally, computed against the *global*
//! dispatcher. Any test that drives a request before a subscriber exists caches
//! "never enabled" for tower-http's callsites, and a thread-local subscriber
//! installed afterwards never sees them — `rebuild_interest_cache` does not help,
//! because the rebuild consults the same absent global.
//!
//! Each integration test file is its own binary, so this one gets a clean process
//! and installs a global subscriber before the first request. One test lives here
//! for that reason; adding a second would reintroduce the ordering problem.

mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use rust_backend::web::startup::{self, AppState};
use sea_orm::{DatabaseBackend, MockDatabase};
use tower::ServiceExt;
use tracing::Level;

/// State over a mock connection and a cache handle that never pings. This test drives
/// `/health` through the trace layer, so neither dependency is consulted.
async fn test_state() -> AppState {
    common::app_state(
        common::mock_settings(),
        MockDatabase::new(DatabaseBackend::Postgres).into_connection(),
        common::tolerant_cache().await,
    )
    .await
}

/// `TraceLayer`'s span and response events default to DEBUG, so the layer can sit
/// in the middleware stack producing nothing at any production log level — which is
/// exactly what it did until both were raised to INFO. Asserts the access log
/// survives at INFO and that the request path travels with it.
///
/// It also carries the correlation-ids criteria 5 (full format) and 6, here rather than in a
/// second test for the module doc's reason: the `finished processing request` line of each
/// request carries that response's `x-request-id` as `request_id=`, and `route=` is the matched
/// template — `/health` for `/health`, the `{id}` template for a concrete id, and `unmatched`
/// for the fallback — beside the `method=`, `uri=` and `version=` that were there before.
#[tokio::test]
async fn requests_are_logged_at_info() {
    let capture = common::LogCapture::default();

    let subscriber = tracing_subscriber::fmt()
        .with_writer(capture.clone())
        .with_max_level(Level::INFO)
        .with_ansi(false)
        .finish();

    tracing::subscriber::set_global_default(subscriber).expect("no subscriber installed yet");

    let router = startup::build(test_state().await).expect("router builds");

    let health = answer(&router, "GET", "/health").await;
    assert_eq!(health.status(), StatusCode::OK);
    // Anonymous, so the guard refuses it before anything reads the mock store — the route
    // matched, and its template is not its path, which `/health` cannot show.
    let templated = answer(&router, "DELETE", "/api/admin/lookups/7").await;
    assert_eq!(templated.status(), StatusCode::UNAUTHORIZED);
    let unmatched = answer(&router, "GET", "/nope").await;
    assert_eq!(unmatched.status(), StatusCode::NOT_FOUND);

    let logged = capture.contents();
    assert!(
        logged.contains("finished processing request"),
        "no access log line was emitted at INFO:\n{logged}"
    );
    assert!(
        logged.contains("/health"),
        "the access log carries no request path:\n{logged}"
    );

    for (response, method, uri, route) in [
        (&health, "GET", "/health", "/health"),
        (
            &templated,
            "DELETE",
            "/api/admin/lookups/7",
            "/api/admin/lookups/{id}",
        ),
        (&unmatched, "GET", "/nope", "unmatched"),
    ] {
        let id = request_id(response);
        let line = finished_line(&logged, uri);
        for field in [
            format!("method={method} "),
            format!("uri={uri} "),
            "version=HTTP/1.1 ".to_owned(),
            format!("request_id={id} "),
            format!("route={route}}}"),
        ] {
            assert!(
                line.contains(&field),
                "the access log line for {method} {uri} lacks `{field}`:\n{line}"
            );
        }
    }
}

/// One request through a clone of the router, so all three share the one built in the test.
async fn answer(router: &Router, method: &str, uri: &str) -> Response {
    router
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router responds")
}

/// The response's `x-request-id`, which the line has to carry verbatim.
fn request_id(response: &Response) -> &str {
    response
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .expect("every response carries a textual x-request-id")
}

/// The `finished processing request` line whose span names exactly this `uri`.
fn finished_line<'a>(logged: &'a str, uri: &str) -> &'a str {
    let uri_field = format!("uri={uri} ");
    logged
        .lines()
        .find(|line| line.contains("finished processing request") && line.contains(&uri_field))
        .unwrap_or_else(|| panic!("no finished processing request line for {uri}:\n{logged}"))
}
