//! **The body-limit matrix** — every route in the tree, against the cap its surface carries
//! (file-upload spec.md criterion 16; technical-spec §4, §14.3; tasks.md box 15). **Bare `§`
//! references in this file are to
//! `.agent-os/specs/2026-07-28-file-upload-endpoint/technical-spec.md`.**
//!
//! # Why this file exists
//!
//! §4 moved `RequestBodyLimitLayer` off the global `ServiceBuilder` and onto each surface's
//! mounting, because a single outermost limit makes a per-route override impossible to express:
//! a limit only tightens inwards, so an upload route capped at 3 MiB under a global 1 MiB still
//! refuses at 1 MiB and `upload.max_bytes` is decorative.
//!
//! That trade is bought, not free, and `startup::bounded`'s own doc states the price: **the old
//! shape's failure mode was "a forgotten route gets 1 MiB", and the new one's is "a forgotten
//! route gets no limit at all"**. §18 risk 2 names this file as what makes that acceptable, and
//! `bounded`'s doc names it as the thing whose deletion would put the decision up for revisit. So
//! the enumeration is the point: the paths come from `src/web/startup.rs` itself
//! (`common::declared_route_paths`), not from a list somebody maintains, and a route mounted
//! outside one of the `merge(bounded(…))` calls fails here rather than shipping unlimited.
//!
//! **With one route excepted, by name and by decision.** The socket surface is mounted outside
//! every `bounded(…)` call deliberately (realtime-websocket-push technical-spec §12), so the
//! sentence above is true of every path but [`SOCKET_PATH`], which is spelled once and matched by
//! exact equality — a *second* unbounded route still fails here. It is not skipped either:
//! [`assert_the_socket_surface_answered_405`] asserts what its unboundedness looks like from
//! outside, and fails if this surface ever acquires a limit. Read that pair before trusting
//! either claim in this header.
//!
//! # The two numbers, read and never written
//!
//! Every size below is derived from `common::mock_settings()` — `server.max_body_bytes` for the
//! three bounded non-upload surfaces and `upload.max_bytes` for the upload one (§16); the fifth
//! surface carries neither, and its equivalent limit is measured in frames rather than in a
//! `Content-Length` (realtime-websocket-push technical-spec §9). Nothing is a literal, which is the
//! assertion that catches a router wiring the wrong setting: a `bounded(uploads, …)` handed
//! `server.max_body_bytes` would still refuse *something*, and only a size read from the
//! configured value can tell the difference.
//!
//! # What every request here has in common
//!
//! **No credential**, and that is not laziness. The limit ends up **outside** the guards —
//! `bounded` wraps a sub-router the guards have already been applied to — so an over-cap request
//! is `413` with or without a token. `startup::bounded`'s doc calls that deliberate: refusing a body
//! the process will never read is cheaper than authenticating first, and nothing about a route's
//! configured cap is secret. It is also what lets this file assert every surface's cap without
//! minting a token per route.
//!
//! **A declared `Content-Length`.** `tower-http-0.7.0/src/limit/service.rs` reads the *header*
//! and returns `payload_too_large()` without calling the inner service; a body with no declared
//! length is wrapped in `Limited` and fails mid-read instead, several layers further in and as a
//! different status — the 422 §14.3 describes and deliberately leaves alone. The builder sets no
//! such header, so it is set by hand here: a suite that forgot would be testing the other branch
//! while claiming this one.
//!
//! **The undeclared branch is not asserted in this file, and the reason is worth writing down.**
//! It is only observable where no guard and no limiter answers first, which in this tree is the
//! six credential routes and nothing else — and all six enforce their rate limit inside the
//! handler, so against the cache-less state here they answer `429` long before an extractor sees
//! a body. Reaching it would mean a live Redis in a suite whose whole point is that it needs
//! none. Criterion 15's declared-oversize-then-never-finish case is `tests/uploads.rs`'s, on the
//! one route where it is reachable.
//!
//! # What this binary needs
//!
//! **Neither Postgres nor Redis.** Every request is refused at the limit or at a guard, so no
//! handler reaches a store; the state is built over a `MockDatabase` that answers nothing and a
//! cache handle pointed at a port with no listener. A suite that needed a database running to
//! assert a `413` would be a suite asserting the wrong thing.
//!
//! Since the three public reads are charged against `rl:pub:{ip}` at their mounting (public-read
//! technical-spec §3, D72), that sentence needs one qualification, and it is smaller than it
//! looks. The counter sits *inside* the body limit, so the two over-cap loops never reach it — a
//! `413` is answered before anything is charged. The at-the-cap control does reach it: its `POST`
//! to each of the three read paths is charged and then answered `405` by the method router, and
//! over this binary's dead handle the charge is admitted (fail open, D37). Nothing here would
//! notice if it were not: that loop asserts only that the answer is not a `413`, and a `429` is
//! not a `413` either. The suite that notices is `tests/i18n.rs`'s
//! `one_dead_cache_serves_reads_commits_writes_refuses_credentials_and_degrades_readiness`.

mod common;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use sea_orm::{DatabaseBackend, MockDatabase};
use std::net::SocketAddr;
use tower::ServiceExt;

use rust_backend::core::settings::config::{RedisSettings, Settings};
use rust_backend::web::startup;

// === Fixture values ============================================================

/// The one route bounded by `upload.max_bytes` rather than `server.max_body_bytes` (§4).
///
/// Spelled once. Every "which cap applies" decision below goes through [`cap_for`], so the
/// upload route being special is a single fact in a single place rather than a condition
/// repeated at each assertion.
const UPLOAD_PATH: &str = "/api/uploads";

/// The one route mounted **outside** every `bounded(…)` call (realtime-websocket-push
/// technical-spec §12).
///
/// Spelled once, and matched by **exact equality to this one path** everywhere below. That
/// narrowness is the whole of its safety: the guarantee this file exists for is that a route
/// which entered the tree outside a `bounded(…)` merge fails here rather than shipping unlimited,
/// and a path that is not this one still reaches [`assert_enveloped_refusal`] unchanged. A
/// second unbounded route — mounted beside this one, or forgotten out of a `merge` — matches
/// nothing here and fails exactly as it did before this constant existed.
///
/// It is also not an exemption, and [`assert_the_socket_surface_answered_405`] is where that is
/// made good: the socket surface gets a *positive* case rather than a skip, and one that a body
/// limit appearing on this surface would fail. Both directions of the decision are therefore
/// pinned — this route unbounded, every other route bounded — which is what a skip would not do.
const SOCKET_PATH: &str = "/ws";

/// The exact bytes `AppError::PayloadTooLarge` renders (§14.2, `src/core/settings/error.rs`).
///
/// Compared whole rather than searched for a substring: `body.contains("PAYLOAD_TOO_LARGE")`
/// would also pass for an envelope that had grown a field leaking the cap, the surface or the
/// handler that refused.
const PAYLOAD_TOO_LARGE_ENVELOPE: &str =
    r#"{"error":{"code":"PAYLOAD_TOO_LARGE","message":"payload too large"}}"#;

/// What `tower-http`'s own refusal says when it reaches a client unmapped.
///
/// Not an empty body — that is the easy thing to assume and it is wrong, so the assertion is
/// against this exact string. `text/plain; charset=utf-8`, no code, nothing to branch on: the
/// whole reason §14.3 puts `envelope_payload_too_large` outside the limit.
const THE_LAYERS_BARE_REFUSAL: &str = "length limit exceeded";

/// A cache target nothing listens on, so every cache operation fails immediately rather than
/// after a connect timeout (`tests/admin_matrix.rs`). No request in this binary reaches one.
const DEAD_CACHE_URL: &str = "redis://127.0.0.1:1/";

// === Harness ===================================================================

/// The peer address every request in this binary arrives from, from the IPv6 documentation
/// prefix (RFC 3849).
///
/// Nothing here reads it, but the server path installs it for *every* request via
/// `into_make_service_with_connect_info` (`main.rs`), which `oneshot` does not run. A router-tier
/// request without it is not the request the server would see.
fn test_source() -> SocketAddr {
    SocketAddr::new(
        "2001:db8::1"
            .parse()
            .expect("a valid documentation address"),
        54_321,
    )
}

/// The real router over mocks, plus the settings it was built from.
///
/// The settings are returned rather than re-derived so every caller reads the caps off the same
/// value the router was configured with. `MockDatabase` answers no queries at all: an anonymous
/// request is refused by the limit or by `require_authenticated`'s missing-header branch, and
/// neither reaches a statement.
async fn a_router() -> (Router, Settings) {
    let settings = common::mock_settings();
    let connection = MockDatabase::new(DatabaseBackend::Postgres).into_connection();
    let cache = rust_backend::utilities::redis::RedisHandle::connect(&RedisSettings {
        url: DEAD_CACHE_URL.to_owned(),
        connect_timeout_secs: 1,
    })
    .await
    .expect("the tolerant connect returns Ok with nothing listening");

    let state = common::app_state(settings.clone(), connection, cache).await;
    let router = startup::build(state).expect("the router builds");

    (router, settings)
}

/// The cap that applies to `path`, read from `settings` (§4, §16).
///
/// The three shared surfaces carry `server.max_body_bytes` and the upload surface carries
/// `upload.max_bytes`. A new route defaults to the shared cap here, which is the honest default:
/// if it were in fact mounted outside every `bounded(…)` call, the assertions below fail rather
/// than quietly agreeing with it.
fn cap_for(path: &str, settings: &Settings) -> usize {
    if path == UPLOAD_PATH {
        settings.upload.max_bytes
    } else {
        settings.server.max_body_bytes
    }
}

/// One `POST` of `size` bytes at `path`, with the length **declared**.
///
/// `POST` for every path, including the ones that register only `GET`. That is not a mistake and
/// it is what makes the matrix method-complete without a hand-written method list: axum applies a
/// `route_layer` over the method router's own 405 branch as well as its handlers, so an
/// unregistered method on a bounded path is still refused by the limit rather than answered 405
/// — the same property `tests/admin_matrix.rs` turns on for the guards.
///
/// The `Content-Length` header is set explicitly. `Request::builder().body(Body::from(vec))` sets
/// none, and the limit layer reads the header and nothing else, so without this line every
/// request here would take the *other* branch (module docs).
async fn post(
    router: &Router,
    path: &str,
    size: usize,
) -> (StatusCode, String, String, Vec<String>) {
    let mut request = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CONTENT_LENGTH, size)
        .body(Body::from(vec![b'x'; size]))
        .expect("the fixture request is well formed");
    request.extensions_mut().insert(ConnectInfo(test_source()));

    answer(router, request).await
}

/// The status, content type and body text of one response, and every `x-request-id` it carries.
async fn answer(
    router: &Router,
    request: Request<Body>,
) -> (StatusCode, String, String, Vec<String>) {
    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("the router answers every request");

    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let request_ids = response
        .headers()
        .get_all("x-request-id")
        .iter()
        .map(|value| value.to_str().unwrap_or("<not valid UTF-8>").to_owned())
        .collect();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the response body is finite");

    (
        status,
        content_type,
        String::from_utf8_lossy(&bytes).into_owned(),
        request_ids,
    )
}

/// Asserts one refusal is this API's envelope and not the layer's own answer (§14.3).
///
/// `#[track_caller]` so a failure points at the assertion in the test rather than at this line,
/// which matters when the caller is a loop over every route in the tree.
#[track_caller]
fn assert_enveloped_refusal(path: &str, status: StatusCode, content_type: &str, body: &str) {
    assert_eq!(
        status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "{path} did not refuse a body over its cap — a route mounted outside `bounded(…)` carries \
         no limit at all, which is the failure §4 buys with this test: {body}"
    );
    assert!(
        content_type.starts_with("application/json"),
        "{path} refused with `{content_type}` rather than the error envelope: {body}"
    );
    assert_eq!(
        body, PAYLOAD_TOO_LARGE_ENVELOPE,
        "{path}'s refusal is not the envelope byte for byte"
    );
    assert!(
        !body.contains(THE_LAYERS_BARE_REFUSAL),
        "{path} returned tower-http's own `{THE_LAYERS_BARE_REFUSAL}` body, so the mapping layer \
         is not outside the limit on this surface"
    );
}

/// Asserts one answer from [`SOCKET_PATH`] is the method router's own `405` — which is what it
/// being unbounded *looks like* from outside (realtime-websocket-push technical-spec §12).
///
/// The socket surface's positive case, and it is a positive one. `/ws` is `GET`-only, and on
/// every **bounded** surface a `POST` of an over-cap body at a `GET`-only route is still a `413`:
/// `RequestBodyLimitLayer` reads the declared `Content-Length` and refuses **without calling the
/// inner service** (`tower-http-0.7.0/src/limit/service.rs:48-55`), so it answers ahead of the
/// method router's 405 branch — which is why the `GET`-only `/health` is a `413` in the matrix
/// above and not a `405`. That makes the difference between the two statuses a direct reading of
/// whether a body limit precedes this route, at exactly the size that would trip one.
///
/// So this is falsifiable in both directions, which is the reason it is written as an assertion
/// rather than as a `continue`:
///
/// - Wrap `/ws` in `bounded(…)` — restore the fifth limit §12 removed — and the over-cap sizes
///   below become `413` and this fails.
/// - Take the route out of the tree, or move it back under a surface that does not serve `GET`
///   here, and the shared fallback answers `404` and this fails.
///
/// What it deliberately does **not** assert is anything about the handshake itself: no timeout,
/// no upgrade, no credential. Criteria 33 and 34's fuller oracle is tasks box 15's.
///
/// `#[track_caller]` for [`assert_enveloped_refusal`]'s reason — the callers are loops over every
/// route in the tree.
#[track_caller]
fn assert_the_socket_surface_answered_405(
    size: usize,
    status: StatusCode,
    content_type: &str,
    body: &str,
) {
    assert_eq!(
        status,
        StatusCode::METHOD_NOT_ALLOWED,
        "{SOCKET_PATH} answered {status} to a {size}-byte POST rather than the method router's \
         405. A 413 means the socket surface acquired a body limit that §12 deliberately left \
         off; a 404 means it left the tree: {body}"
    );
    assert!(
        body.is_empty(),
        "{SOCKET_PATH}'s 405 carries a body, so something other than axum's `MethodRouter` \
         default answered it: {body}"
    );
    assert!(
        content_type.is_empty(),
        "{SOCKET_PATH}'s 405 declares `{content_type}`, so something other than axum's \
         `MethodRouter` default answered it"
    );
}

/// Every route `src/web/startup.rs` mounts, as a URI a request can be sent to.
fn every_route() -> Vec<String> {
    let paths: Vec<String> = common::declared_route_paths()
        .iter()
        .map(|template| common::concrete_path(template))
        .collect();

    assert!(
        !paths.is_empty(),
        "the scan found no route at all, which would make every assertion in this file vacuous"
    );

    paths
}

// === Criterion 16 ==============================================================

#[tokio::test]
async fn every_declared_route_refuses_a_body_over_its_own_cap() {
    // The matrix. One request per mounted route, one byte over whichever cap that route's surface
    // carries, and the refusal has to be this API's envelope rather than tower-http's text.
    //
    // The enumeration is the whole value: a route added tomorrow outside every `bounded(…)` call
    // is unlimited, and this loop is what notices. A hand-written list would not — whoever
    // mounts the route outside the wrapper is exactly whoever does not add it to the list.
    //
    // One path answers something else, and it is named rather than skipped: the socket surface is
    // mounted outside every `bounded(…)` call by decision (realtime-websocket-push technical-spec
    // §12), so the same over-cap POST that every other route refuses with a 413 reaches its
    // method router and is a 405. `cap_for` is left to hand it the shared cap: that is the size
    // this request would be refused at *if* the surface were bounded, which is what makes the 405
    // an assertion about the absence of a limit rather than about an arbitrary body.
    let (router, settings) = a_router().await;

    for path in every_route() {
        let over = cap_for(&path, &settings) + 1;

        let (status, content_type, body, request_ids) = post(&router, &path, over).await;

        if path == SOCKET_PATH {
            assert_the_socket_surface_answered_405(over, status, &content_type, &body);
            continue;
        }

        assert_enveloped_refusal(&path, status, &content_type, &body);
        // Correlation-ids criterion 1: the re-enveloped 413 is rebuilt by the mapping layer, and
        // the id is stamped outside it, so every bounded surface's refusal still carries one.
        assert!(
            matches!(request_ids.as_slice(), [id] if common::is_request_id(id)),
            "{path}'s 413 does not carry exactly one 32-hex x-request-id: {request_ids:?}"
        );
    }
}

#[tokio::test]
async fn a_body_between_the_two_caps_is_refused_everywhere_except_the_upload_route() {
    // What §4 was *for*, stated as a difference rather than as two separate facts: one body, one
    // size, sent at every route, refused by three surfaces and admitted by the fourth. Under a
    // single global limit no size could do that — which is why a router that regressed to one
    // fails here even though `every_declared_route_refuses_a_body_over_its_own_cap` above would
    // still pass.
    let (router, settings) = a_router().await;
    let between = settings.server.max_body_bytes + 1;
    assert!(
        between < settings.upload.max_bytes,
        "the fixture's two caps must be far enough apart for a size to exist between them"
    );

    for path in every_route() {
        let (status, content_type, body, _) = post(&router, &path, between).await;

        if path == UPLOAD_PATH {
            assert_ne!(
                status,
                StatusCode::PAYLOAD_TOO_LARGE,
                "{path} refused a body under `upload.max_bytes`, so it is bounded by the shared \
                 cap and `upload.max_bytes` is decorative: {body}"
            );
            // Anonymous, so the guard is what answers once the limit lets it through. That it is
            // 401 rather than 413 is the whole distinction, and it also pins the ordering §14.4
            // implies: an *under*-cap request without a credential is unauthenticated.
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED,
                "{path} admitted the body but did not reach the guard: {body}"
            );
        } else if path == SOCKET_PATH {
            // The fifth surface, on the same one body: over the shared cap, so every bounded
            // surface refuses it, and the socket surface does not because it carries no such
            // limit (realtime-websocket-push technical-spec §12). The difference this loop is
            // written to state — one size, different answers — now has a third answer in it, and
            // this is the one that is a 405 rather than a 413 or a 401.
            assert_the_socket_surface_answered_405(between, status, &content_type, &body);
        } else {
            assert_enveloped_refusal(&path, status, &content_type, &body);
        }
    }
}

#[tokio::test]
async fn a_body_exactly_at_the_cap_is_admitted_by_every_surface() {
    // The control, and without it the two tests above are equally green against a router that
    // refuses everything. `RequestBodyLimitLayer::new(n)` refuses a declared length *greater
    // than* `n`, so `n` itself must pass — which also pins the off-by-one in the direction that
    // would otherwise go unnoticed, since a cap one byte too strict looks exactly like a cap that
    // works.
    let (router, settings) = a_router().await;

    for path in every_route() {
        let at_the_cap = cap_for(&path, &settings);

        let (status, _, body, _) = post(&router, &path, at_the_cap).await;

        assert_ne!(
            status,
            StatusCode::PAYLOAD_TOO_LARGE,
            "{path} refused a body of exactly its cap, so the limit is one byte too strict: {body}"
        );
    }
}

// === The cost §4 accepted, made visible ========================================

#[tokio::test]
async fn a_path_the_router_does_not_serve_carries_no_limit_and_reads_no_body() {
    // The one place §4's cost is directly visible, named here rather than left to be discovered.
    //
    // `bounded` uses `route_layer`, so its limit applies to *matched* routes only and the shared
    // fallback has none. An oversized body at a path that does not exist is therefore a 404 and
    // not a 413. That is not a hole: `controllers::not_found` answers without reading the body, so
    // nothing is buffered, and the alternative — wrapping the fallback four times over, once per
    // surface — is worse for no gain.
    //
    // This is also what stops `every_declared_route_refuses_a_body_over_its_own_cap` from being
    // misread as "everything oversized is 413 everywhere".
    let (router, settings) = a_router().await;
    let over = settings.upload.max_bytes + 1;

    let (status, _, body, _) = post(&router, "/no-such-route", over).await;

    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "the fallback answered something other than 404: {body}"
    );
    assert_eq!(
        body, r#"{"error":{"code":"NOT_FOUND","message":"resource not found"}}"#,
        "the fallback's answer changed shape"
    );
}

// === The fifth surface, unbounded by decision ==================================
// (realtime-websocket-push spec.md criterion 34, technical-spec §12)

#[tokio::test]
async fn the_socket_surface_carries_no_body_limit_at_any_size() {
    // §12's decision, stated where somebody counting surfaces against D49 will look for the fifth
    // limit and not find one. `/ws` is merged **after** `.layer(middleware)` and outside every
    // `bounded(…)` call: a 101 handshake carries no body, and this surface's equivalent limit is
    // the inbound frame cap in §9, measured in frames rather than in a `Content-Length`.
    //
    // The two matrix tests above meet this route once each, at one size. This meets it at four,
    // spanning both caps in the tree, because "unbounded" is a claim about *every* size and a
    // single sample cannot tell an absent limit from a generous one. The largest is over
    // `upload.max_bytes`, so no limit configured anywhere in this application would let it
    // through.
    //
    // The guard first: this whole file's value is that its paths come from `src/web/startup.rs` rather
    // than from a list, and a special case keyed on a path the router no longer mounts would be a
    // special case that outlived its route — quietly excusing nothing while looking like it
    // excused something.
    let (router, settings) = a_router().await;
    assert!(
        every_route().iter().any(|path| path == SOCKET_PATH),
        "{SOCKET_PATH} is not among the routes `src/web/startup.rs` declares, so the socket surface's \
         case below is asserted against a path the router does not serve"
    );

    for size in [
        0,
        settings.server.max_body_bytes + 1,
        settings.upload.max_bytes,
        settings.upload.max_bytes + 1,
    ] {
        let (status, content_type, body, _) = post(&router, SOCKET_PATH, size).await;

        assert_the_socket_surface_answered_405(size, status, &content_type, &body);
    }
}
