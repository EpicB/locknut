//! The access log in production's JSON shape — its own binary for `tests/access_log.rs`'s reason.
//!
//! `tracing` caches per-callsite interest against the global dispatcher, so the subscriber has to
//! be installed before the first request in the process, and a second test in this binary would
//! reintroduce the ordering problem. One test lives here.
//!
//! The subscriber is `src/utilities/logging/telemetry.rs`'s JSON arm with export off, layer for layer —
//! `registry()`, a filter, and `fmt::layer().json().flatten_event(true)` — with only the writer
//! swapped for the capture and the filter fixed at `info`, production's level
//! (`config/production.toml`). Spec
//! 2026-09-23-correlation-ids-and-error-metrics criterion 5 (JSON) and §17 item 3.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use rust_backend::web::startup;
use sea_orm::{DatabaseBackend, MockDatabase};
use serde_json::Value;
use tower::ServiceExt;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;

/// Under `flatten_event(true)` the event's own fields sit at the top level and the span's fields
/// do not: the request span renders as the `span` object (the innermost span) and again as the one
/// entry of `spans` (the whole stack, outermost first). So `request_id` and `route` are at
/// `span.request_id` and `spans[0].request_id`, and a query for a top-level `request_id` finds
/// nothing — which is what the last assertion pins, so a formatter change that moved them fails
/// here rather than in an operator's dashboard.
#[tokio::test]
async fn the_json_access_log_line_carries_the_request_id_in_its_span_objects() {
    let capture = common::LogCapture::default();
    let subscriber = tracing_subscriber::registry()
        .with(EnvFilter::new("info"))
        .with(
            tracing_subscriber::fmt::layer()
                .json()
                .flatten_event(true)
                .with_writer(capture.clone()),
        );
    tracing::subscriber::set_global_default(subscriber).expect("no subscriber installed yet");
    let state = common::app_state(
        common::mock_settings(),
        MockDatabase::new(DatabaseBackend::Postgres).into_connection(),
        common::tolerant_cache().await,
    )
    .await;
    let router = startup::build(state).expect("router builds");

    let response = router
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router responds");

    assert_eq!(response.status(), StatusCode::OK);
    let id = response
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .expect("the response carries a textual x-request-id");
    let logged = capture.contents();
    let line = logged
        .lines()
        .find(|line| line.contains("finished processing request"))
        .unwrap_or_else(|| panic!("no access log line at info:\n{logged}"));
    let json: Value = serde_json::from_str(line).expect("the access log line is one JSON object");
    assert_eq!(json["message"], "finished processing request", "{json}");
    assert_eq!(json["status"], 200, "event fields are flattened: {json}");
    for (at, span) in [("span", &json["span"]), ("spans[0]", &json["spans"][0])] {
        assert_eq!(span["name"], "request", "{at}: {json}");
        assert_eq!(span["request_id"], id, "{at} carries the id: {json}");
        assert_eq!(span["route"], "/health", "{at} carries the route: {json}");
    }
    assert!(
        json.get("request_id").is_none() && json.get("route").is_none(),
        "span fields are not flattened to the top level: {json}"
    );
}
