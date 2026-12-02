//! `GET /ws` — the two refusals the upgrade route answers before any socket exists
//! (realtime-websocket-push technical-spec §4).
//!
//! Both behaviours pinned here are refusals, and both are answered as ordinary HTTP rather
//! than on a socket — which is the point of the order §4 fixes: everything that can refuse
//! refuses *before* the handshake, while a status is still available to say it with. First, a
//! real WebSocket client offering **no token in either accepted carrier** never sees a `101`;
//! it is answered `401` with the opaque `UNAUTHENTICATED` envelope every rejected credential
//! on this route shares (criterion 1). Second, a plain `GET /ws` carrying none of the upgrade
//! headers is rejected by axum's `WebSocketUpgrade` extractor with a client error — never a
//! `101`, never a `200` (criterion 6).
//!
//! The authenticated round trip — a token that verifies, the negotiated subprotocol name, the
//! envelope on the wire — belongs to tasks 12 and 16; nothing here mints a token.
//!
//! Neither test needs a running Redis or Postgres: both are refused before the account lookup
//! is reached, so no query is ever issued. The mock database and the tolerant
//! `RedisHandle::connect` (which never pings) exist only because `startup::build` demands a whole
//! `AppState`.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use rust_backend::web::startup::{self, AppState};
use sea_orm::{DatabaseBackend, MockDatabase};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Error as WsError;
use tower::ServiceExt;

/// State over a mock connection and a cache handle that never pings. Neither test below gets
/// past the credential check, so no dependency is ever consulted — which is what lets this
/// binary run with no Postgres and no Redis.
async fn test_state() -> AppState {
    common::app_state(
        common::mock_settings(),
        MockDatabase::new(DatabaseBackend::Postgres).into_connection(),
        common::tolerant_cache().await,
    )
    .await
}

/// An upgrade carrying no token in either carrier is refused with the one opaque 401.
///
/// A `WebSocket` needs a real socket, so this spawns an ephemeral server rather than using
/// `oneshot` — and here that is load-bearing rather than convenient. axum's extractor removes
/// the `hyper::upgrade::OnUpgrade` extension from the request and rejects with
/// `ConnectionNotUpgradable` when it is absent (`axum-0.8.9/src/extract/ws.rs:493-496`), and
/// only a real hyper connection ever puts one there. Driven through `oneshot`, this request
/// would be refused by the extractor before the handler read a single header, and the 401
/// asserted below would not have been the thing under test.
///
/// Two assertions, one behaviour: the handshake does not complete, and the refusal is the
/// **same** body every other rejected credential on this route gets. No status, code or
/// message distinguishes "no token at all" from "a token that did not verify" or "an account
/// that is gone" — telling them apart is an oracle (criteria 1-3, security §4).
#[tokio::test]
async fn upgrade_without_a_token_is_refused_with_the_opaque_401() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind an ephemeral port");
    let addr = listener.local_addr().expect("resolve the bound address");
    let router = startup::build(test_state().await).expect("router builds");
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve");
    });

    let outcome = connect_async(format!("ws://{addr}/ws")).await;

    // `connect_async` sends no `Authorization` and offers no subprotocol, so the request is a
    // well-formed handshake carrying no credential — the one shape criterion 1 names.
    let error = match outcome {
        Err(error) => error,
        Ok((_stream, response)) => panic!(
            "a tokenless upgrade must never complete; the handshake answered {}",
            response.status()
        ),
    };
    let response = match error {
        // The refused handshake, with the status line and the body the server wrote
        // (`tungstenite-0.29.0/src/handshake/client.rs:95-97, :223-224`).
        WsError::Http(response) => response,
        other => panic!("expected an HTTP refusal, got: {other}"),
    };

    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "an upgrade with no token in either carrier is a 401, never a 101"
    );
    assert_eq!(
        String::from_utf8_lossy(response.body().as_deref().unwrap_or_default()),
        r#"{"error":{"code":"UNAUTHENTICATED","message":"unauthenticated"}}"#,
        "the refusal body must be the opaque envelope, naming nothing about the attempt"
    );

    server.abort();
}

/// A plain `GET /ws` with no upgrade headers is rejected by the extractor.
///
/// No real server is needed: `oneshot` drives the router directly. axum's
/// `WebSocketUpgrade` extractor rejects a request missing the
/// `Connection: Upgrade` / `Upgrade: websocket` / websocket-key headers with a client
/// error. Asserting `is_client_error()` (rather than a fixed code) stays robust across
/// axum patch versions; the observed status is `400 Bad Request`.
#[tokio::test]
async fn plain_get_without_upgrade_headers_is_rejected() {
    let router = startup::build(test_state().await).expect("router builds");

    let response = router
        .oneshot(
            Request::builder()
                .uri("/ws")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router responds");

    let status = response.status();
    assert!(
        status.is_client_error(),
        "a non-upgrade GET /ws must be a client error (not 101, not 200); got {status}"
    );
}
