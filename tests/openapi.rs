//! The OpenAPI document, asked whether it describes the router that serves it.
//!
//! Five things live here, and they are five because they fail for five different reasons.
//!
//! **The census** (criteria 2, 3, 13) reads `src/web/startup.rs` as *text* and compares what the router
//! mounts to what the document declares, in both directions. This is the fourth census in the
//! suite — the rate limiter's (D72), the body limit's (D46) and the administrator matrix's (D49)
//! read the same file the same way — and it is the one instrument that can catch a typo in a
//! `#[utoipa::path(path = "…")]` attribute, because a mistyped path is a *documented* path that
//! nothing mounts and a forgotten attribute is a *mounted* path that nothing documents. Neither
//! is visible to a test that only reads the document, and neither is visible to a test that only
//! drives the router.
//!
//! **The snapshot** (criterion 10) pins the whole document, all 51 KB of it, as a file under
//! `tests/snapshots/`. Every change to a path, a method, a parameter, a field, a status, a
//! description or a scheme fails this binary until somebody reads the diff and accepts it. The
//! churn is the point: this is a published contract, and a contract that changes without anyone
//! reading the change is a contract nobody is keeping.
//!
//! **The document's properties** (criteria 4, 5, 7, 8, 9, 11, 14) are the claims a snapshot
//! cannot make, because a snapshot agrees with whatever it was shown. "Every property is
//! camelCase" and "no operation on a public path requires the bearer" are rules about documents
//! that do not exist yet as much as about this one, so they are written as rules.
//!
//! **The wire** (criteria 18, 19, 20) drives the assembled router: the document is charged on the
//! same public-read bucket the three catalogue reads share, it is served when the counter store
//! is unreachable (D72 fails open), and it costs nothing but the request — no row, no key, no
//! round trip to anywhere.
//!
//! **The page** (criteria 23–30) is `GET /docs`, and it is the one response in this tree a
//! browser *executes*. What that costs is a policy and a pinned third-party script, so the tests
//! here read the response and the markup together: every directive of the content security policy
//! parsed and its sources checked, every external reference version-pinned with a hash and an
//! anonymous fetch, the document named by a relative path and by no absolute one, and the same
//! wire properties the document has — charged on the same bucket, fails open, bounded, gone when
//! the setting is off.
//!
//! What they **cannot** prove is stated in technical-spec §7.5 and is worth repeating because the
//! gap is where a reader would otherwise assume coverage: no test in this binary executes the
//! renderer. That the script honours the policy, sends its credential in a header, or renders
//! nothing back is the manual check recorded in task 7's handoff. These tests pin the *page* —
//! the bytes, the headers, and the identity and version of what the browser is told to fetch.
//!
//! # What this binary needs running
//!
//! The wire tests want the **live** cache, for the reason `tests/rate_limit.rs` does: a budget
//! test over a dead store exercises the fail-open path and proves nothing about counting. The
//! document-property tests want no cache at all and take [`common::tolerant_cache`], so the bulk
//! of this file runs with Redis stopped — and the one test that compares a dead-cache document to
//! a live-cache one (criterion 20) is honest about needing both.
//!
//! The database is a [`MockDatabase`] with **nothing queued** throughout. That is not a
//! convenience: criterion 20 is the claim that the document is built from the code rather than
//! fetched from anywhere, and an empty mock is what makes a 200 mean it.
//!
//! [`MockDatabase`]: sea_orm::MockDatabase

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use sea_orm::{DatabaseBackend, MockDatabase};
use serde_json::Value;
use tower::ServiceExt;

use rust_backend::core::settings::config::Settings;
use rust_backend::utilities::redis::RedisHandle;
use rust_backend::web::startup;

// The two class lists this file asks the document about. They live in `tests/common/mod.rs`
// because three binaries now read them — this one, `tests/rate_limit.rs` and
// `tests/admin_matrix.rs` — and a third hand-kept copy is what the rate-limit spec refused.
// `PUBLIC_READ_LIMITED` comes from the same place and is used below through [`every_public_read`].
use common::{ADMINISTRATOR_PATHS, AUTHENTICATED_PATHS, PUBLIC_READ_LIMITED};

/// The route this file is about.
const DOCUMENT: &str = "/openapi.json";

/// The other one: the page that renders the document above for a person.
const PAGE: &str = "/docs";

/// The one origin the page is allowed to fetch anything from.
///
/// Written out here as well as in `src/web/controllers/docs.html` and `src/web/controllers/docs.rs` because neither
/// of those can interpolate a constant into the other — a file and a header value. The in-crate
/// test `the_page_and_its_policy_name_the_same_one_origin` pins the two against each other; this
/// copy is what pins them against the *wire*, which is the only place a client sees either.
const RENDERER_ORIGIN: &str = "https://cdn.jsdelivr.net";

/// Substrings that would mean a published artefact is describing this repository rather than this
/// API (criterion 11, and criterion 29 which is the same list against the page).
///
/// One list for both, because they are one rule: a file path, a module extension, the reference
/// solution's name, or a connection string is internal wherever it leaks. The *values* half of
/// the rule — the settings' actual credentials — cannot be a literal and is [`harness_secrets`].
const FORBIDDEN: &[&str] = &[
    "postgres://",
    "redis://",
    "src/",
    "tests/",
    ".rs",
    "HappyCompany",
];

/// The one mounted literal the document is allowed not to describe (criterion 3).
const THE_SOCKET: &str = "/ws";

/// The keys of a path item that are operations rather than metadata.
///
/// `trace` is in the list for completeness; nothing mounts one. `head` is here so the census can
/// *remove* it from both sides rather than trip over it — axum answers `HEAD` on every `get`
/// route without being told to, so a document that declared it would be describing something the
/// author never wrote, and one that omits it is not wrong.
const OPERATION_KEYS: &[&str] = &[
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

/// A counter store that refuses a connection immediately rather than hanging — the address
/// `tests/rate_limit.rs` and `services/general/rate_limit.rs`'s own tests both use for a dead cache.
const DEAD_CACHE_URL: &str = "redis://127.0.0.1:1/";

/// The budget every wire test sets on its own `Settings`: one read, then refusals.
const ONE_READ: u32 = 1;

/// How many of the harness's credentials must be non-empty for the forbidden-list test to mean
/// anything. Three of `mock_settings`'s six candidate values are deliberately empty strings (an
/// absent SMTP password, an absent SMS token), and `contains("")` is true of every string, so the
/// test filters them out — and then has to prove it did not filter out *everything*.
const CREDENTIALS_WORTH_CHECKING: usize = 3;

/// Distinguishes concurrently-running tests within one process, as `tests/rate_limit.rs`'s
/// identical counter does: combined with the process clock it makes every `rl:pub:{ip}` key below
/// this test's own.
static NONCE: AtomicU64 = AtomicU64::new(0);

fn nonce() -> u64 {
    let within_run = NONCE.fetch_add(1, Ordering::Relaxed);
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos() as u64);

    since_epoch.wrapping_mul(1_000).wrapping_add(within_run)
}

/// An address nobody else will use, so the one bucket behind it belongs to one test.
///
/// Drawn from the IPv6 documentation prefix (RFC 3849) — unroutable, and roomy enough to give
/// every call a distinct address. Written out here rather than imported because an integration
/// test is its own crate root: `tests/rate_limit.rs` cannot export to `tests/openapi.rs`, and
/// eight lines of address arithmetic are not worth promoting into the shared harness for the
/// sake of it.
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

// ===========================================================================================
// The document under test
// ===========================================================================================

/// The router the document-property tests read, over a cache nothing has to be running for.
///
/// The limiter is still mounted and still consulted; over an unreachable store it fails open
/// (D72), which is exactly what the wire tests below assert on purpose and what this helper
/// relies on in passing. Using the live cache here would make fourteen tests that care only about
/// JSON fail when Redis is stopped.
async fn documenting_router() -> Router {
    router_over(common::mock_settings(), common::tolerant_cache().await).await
}

/// The assembled router over a caller's settings and cache, and a database with nothing queued.
async fn router_over(settings: Settings, cache: RedisHandle) -> Router {
    let connection = MockDatabase::new(DatabaseBackend::Postgres).into_connection();
    let state = common::app_state(settings, connection, cache).await;

    startup::build(state).expect("router builds")
}

/// A router whose counter store is unreachable.
async fn router_over_a_dead_cache(mut settings: Settings) -> Router {
    settings.redis.url = DEAD_CACHE_URL.to_owned();
    let cache = RedisHandle::connect(&settings.redis)
        .await
        .expect("the tolerant connect hands back a handle for a dead port");

    router_over(settings, cache).await
}

/// Settings whose public-read budget is one request per minute.
///
/// Set on *this* `Settings`, which no other binary sees. Lowering it in `common::mock_settings`
/// would start refusing reads that three other suites take for granted.
fn one_read_settings() -> Settings {
    settings_with_a_budget_of(ONE_READ)
}

/// Settings whose public-read budget is `reads` requests per minute.
///
/// Only one test wants a budget other than one — the page load, which is two requests and has to
/// be able to make both before it can show that the *third* is refused (criterion 28).
fn settings_with_a_budget_of(reads: u32) -> Settings {
    let mut settings = common::mock_settings();
    settings.rate_limit.public_read_max_requests = reads;
    settings.rate_limit.public_read_window_secs = 60;
    settings
}

/// The harness's credentials that are worth searching a published artefact for.
///
/// Read off the settings the artefact was built from rather than typed here, so a document or a
/// page that interpolated a configured URL or a signing key fails whatever those values happen to
/// be. Three of the seven candidates are empty strings by design — an absent SMTP password, an
/// absent SMS token — and `"anything".contains("")` is true, so those are filtered out; the
/// callers assert on [`CREDENTIALS_WORTH_CHECKING`] to prove the filter did not empty the list.
fn harness_secrets() -> Vec<(&'static str, String)> {
    let settings = common::mock_settings();

    [
        ("auth.jwt_secret", settings.auth.jwt_secret),
        ("database.url", settings.database.url),
        ("redis.url", settings.redis.url),
        ("smtp.username", settings.smtp.username),
        ("smtp.password", settings.smtp.password),
        ("sms.account_sid", settings.sms.account_sid),
        ("sms.auth_token", settings.sms.auth_token),
    ]
    .into_iter()
    .filter(|(_, value)| !value.is_empty())
    .collect()
}

/// Everything on [`FORBIDDEN`] and every non-empty harness credential that `text` contains, named.
fn internal_things_in(text: &str, secrets: &[(&'static str, String)]) -> Vec<String> {
    let mut leaked: Vec<String> = FORBIDDEN
        .iter()
        .filter(|needle| text.contains(**needle))
        .map(|needle| (*needle).to_owned())
        .collect();

    leaked.extend(
        secrets
            .iter()
            .filter(|(_, value)| text.contains(value.as_str()))
            .map(|(name, _)| format!("the configured value of {name}")),
    );

    leaked
}

/// The served document, parsed.
///
/// Fetched through the whole router rather than by calling `controllers::docs::document()`, because
/// the bytes a client gets are the artifact every criterion here is about. A test that asserted
/// on the builder's return value would keep passing through a handler that serialized it wrongly,
/// served it at another path, or never served it at all.
async fn served_document() -> Value {
    let router = documenting_router().await;
    let (status, headers, body) = send(&router, Method::GET, DOCUMENT, unique_source()).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "arrangement: the document must be served before anything can be asserted about it: \
         {body}"
    );
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/json"),
        "arrangement: the document is JSON and must say so"
    );

    serde_json::from_str(&body).expect("the served document parses as JSON")
}

/// One request through the whole router from a chosen peer address.
///
/// The `ConnectInfo` extension stands in for what `into_make_service_with_connect_info` installs
/// on the server path; the `ClientAddr` extractor reads the same extension either way.
async fn send(
    router: &Router,
    method: Method,
    path: &str,
    source: SocketAddr,
) -> (StatusCode, HeaderMap, String) {
    send_bytes(router, method, path, source, 0).await
}

/// The same request with `size` bytes of body and the length **declared**.
///
/// `Request::builder().body(…)` sets no `Content-Length`, and the body limit reads that header
/// and nothing else, so a request without this line takes the other branch of the layer and the
/// size is not what is under test (`tests/body_limits.rs` module docs).
async fn send_bytes(
    router: &Router,
    method: Method,
    path: &str,
    source: SocketAddr,
    size: usize,
) -> (StatusCode, HeaderMap, String) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_LENGTH, size)
        .body(Body::from(vec![b'x'; size]))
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

/// A response rendered as the caller sees it: status line, every header sorted but the
/// per-request `x-request-id` — asserted present first, then left out — and the body verbatim.
///
/// The same shape `tests/rate_limit.rs` compares its four refusals with, so "byte-identical to
/// every other refusal" below is a comparison of the same thing that file compares.
fn wire(status: StatusCode, headers: &HeaderMap, body: &str) -> String {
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
        .filter(|(name, _)| {
            *name != header::CONTENT_LENGTH
                && *name != header::DATE
                && name.as_str() != "x-request-id"
        })
        .map(|(name, value)| format!("{name}: {}", value.to_str().unwrap_or("<not valid UTF-8>")))
        .collect();
    rendered.sort();
    lines.extend(rendered);

    lines.push(format!("body: {body}"));
    lines.join("\n")
}

/// Every operation in the document as `(path, method, operation)`, in a stable order.
fn operations(document: &Value) -> Vec<(String, String, &Value)> {
    let paths = document["paths"]
        .as_object()
        .expect("the document has a `paths` object");

    let mut found = Vec::new();
    for (path, item) in paths {
        let item = item
            .as_object()
            .unwrap_or_else(|| panic!("the path item at `{path}` is an object"));
        for (method, operation) in item {
            if OPERATION_KEYS.contains(&method.as_str()) {
                found.push((path.clone(), method.clone(), operation));
            }
        }
    }

    found
}

/// Every operation at one path, failing by name if the document has no path item there.
fn operations_at<'a>(document: &'a Value, path: &str) -> Vec<(String, &'a Value)> {
    let item = document["paths"].get(path).unwrap_or_else(|| {
        panic!(
            "`{path}` is in a class list this file drives but has no path item in the document — \
             either the route lost its `#[utoipa::path]` attribute or the list is stale"
        )
    });

    item.as_object()
        .unwrap_or_else(|| panic!("the path item at `{path}` is an object"))
        .iter()
        .filter(|(method, _)| OPERATION_KEYS.contains(&method.as_str()))
        .map(|(method, operation)| (method.clone(), operation))
        .collect()
}

/// The statuses one operation documents.
fn statuses(operation: &Value) -> BTreeSet<String> {
    operation["responses"]
        .as_object()
        .expect("an operation has a `responses` object")
        .keys()
        .cloned()
        .collect()
}

/// Every operation on `paths` that fails to document every status in `required`, named.
fn missing_statuses(document: &Value, paths: &[&str], required: &[&str]) -> Vec<String> {
    let mut gaps = Vec::new();
    for path in paths {
        for (method, operation) in operations_at(document, path) {
            let declared = statuses(operation);
            for status in required {
                if !declared.contains(*status) {
                    gaps.push(format!(
                        "{} {path} documents no {status} (it documents {declared:?})",
                        method.to_uppercase()
                    ));
                }
            }
        }
    }

    gaps
}

// ===========================================================================================
// The census (criteria 2, 3, 13)
// ===========================================================================================

#[tokio::test]
async fn every_route_literal_in_app_rs_is_documented_or_excused() {
    // Criterion 2, both directions, and criterion 13 falls out of it: the two documentation
    // routes are mounted routes and this test makes no exception for them.
    //
    // The scan reads `src/web/startup.rs` as text (technical-spec §9). The rejected alternative was to
    // drive the assembled router with every method and an administrator token and compare
    // statuses: it needs a database and a credential per request, the guards run before the 405
    // so an unauthenticated probe cannot tell a mounted method from an unmounted one on a guarded
    // path, and it proves less than reading the source does.
    //
    // `HEAD` is removed from both sides. axum answers `HEAD` on every `get` route without being
    // asked, so it is a method the router accepts that no author wrote and no document should
    // have to declare.
    let document = served_document().await;

    let mut mounted: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (path, methods) in common::declared_routes() {
        if path == THE_SOCKET {
            continue;
        }
        let entry = mounted.entry(path).or_default();
        for method in methods {
            if method != Method::HEAD {
                entry.insert(method.as_str().to_lowercase());
            }
        }
    }

    let mut documented: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (path, method, _) in operations(&document) {
        if method == "head" {
            continue;
        }
        documented.entry(path).or_default().insert(method);
    }

    let mut complaints = Vec::new();
    for (path, methods) in &mounted {
        match documented.get(path) {
            None => complaints.push(format!(
                "`{path}` is mounted ({}) and the document has no path item for it — a route \
                 whose `#[utoipa::path]` attribute is missing, or whose `path = ` is a typo",
                rendered(methods)
            )),
            Some(declared) if declared != methods => complaints.push(format!(
                "`{path}` is mounted for {} and documented for {}",
                rendered(methods),
                rendered(declared)
            )),
            Some(_) => {}
        }
    }
    for (path, methods) in &documented {
        if !mounted.contains_key(path) {
            complaints.push(format!(
                "`{path}` is documented ({}) and the router mounts no such literal — a typo in \
                 an attribute's `path = `, or a route that was removed and not undocumented",
                rendered(methods)
            ));
        }
    }

    assert!(
        complaints.is_empty(),
        "the document and the router disagree about {} path(s):\n  {}",
        complaints.len(),
        complaints.join("\n  ")
    );
}

/// `{GET, PUT}` as a caller would read it.
fn rendered(methods: &BTreeSet<String>) -> String {
    let mut names: Vec<String> = methods.iter().map(|m| m.to_uppercase()).collect();
    names.sort();

    format!("{{{}}}", names.join(", "))
}

#[tokio::test]
async fn the_websocket_is_excused_by_name_and_not_by_silence() {
    // Criterion 3. The census above skips `/ws`, and a skip is the one thing that can rot without
    // anybody noticing: the day the socket is unmounted, or the day its excuse is deleted from the
    // description, nothing else in this file would say a word.
    //
    // So the excuse is asserted positively, in three parts: the socket is still mounted (or the
    // census is skipping a route that does not exist), it is still absent from `paths` (or the
    // skip is hiding a real entry), and the description still tells a client where the contract
    // actually is. OpenAPI has no vocabulary for frames; a pointer is the honest answer, and an
    // honest answer that silently disappears is worse than none.
    let document = served_document().await;

    let mounted: Vec<String> = common::declared_routes()
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    let description = document["info"]["description"]
        .as_str()
        .expect("the document has a top-level description");

    assert!(
        mounted.iter().any(|path| path == THE_SOCKET),
        "the census excuses `{THE_SOCKET}` from the document, and the router no longer mounts \
         it — the excuse is now covering nothing. Mounted: {mounted:?}"
    );
    assert!(
        document["paths"].get(THE_SOCKET).is_none(),
        "`{THE_SOCKET}` has a path item: the socket's contract is its frames, which OpenAPI \
         cannot describe, so describing it here would be a promise the document cannot keep"
    );
    assert!(
        description.contains(THE_SOCKET),
        "the document's description does not name `{THE_SOCKET}`, so a client reading it has no \
         way to learn the socket exists at all"
    );
    assert!(
        description.contains("README") && description.contains("Realtime WebSocket"),
        "the description names `{THE_SOCKET}` but no longer points at README §Realtime \
         WebSocket, which is where the frame shapes, the reconnect rules and the heartbeat are"
    );
}

// ===========================================================================================
// The scanner itself
// ===========================================================================================
//
// `common::declared_routes` is the instrument the census above is built on, and an instrument
// that reads wrongly fails green. These four drive `route_declarations` over source written here
// rather than over `src/web/startup.rs`, so they state what the scanner does rather than what this tree
// happens to contain. They live in this binary because `tests/common/mod.rs`'s own `mod tests`
// runs once per integration binary — forty-odd times — and these belong to one.

#[tokio::test]
async fn the_scanner_reads_every_method_in_a_builder_chain() {
    let source = r#"
        let r = Router::new()
            .route("/one", get(handler))
            .route(
                "/two",
                put(handler).delete(handler),
            )
            .route("/three", get(handler).post(handler).patch(handler));
    "#;

    let scanned = common::route_declarations(source);

    assert_eq!(
        scanned,
        vec![
            ("/one".to_owned(), vec![Method::GET]),
            ("/two".to_owned(), vec![Method::PUT, Method::DELETE]),
            (
                "/three".to_owned(),
                vec![Method::GET, Method::POST, Method::PATCH]
            ),
        ],
        "a chained method router is one route with several methods, and the scan must stop at \
         the closing parenthesis of its own `.route(` call"
    );
}

#[tokio::test]
async fn the_scanner_does_not_read_a_route_written_in_a_comment() {
    // `src/web/startup.rs` really does contain `.route("/api/admin/resource-keys/{id}", put(…).delete(…))`
    // inside a comment explaining where that `PUT` lives, and the methods there are not the
    // methods mounted. `tokenize` drops comments before the scan ever sees them, which is why
    // that comment is prose rather than a phantom route with a phantom method.
    let source = r#"
        // .route("/commented", post(handler))
        /* .route("/blocked", put(handler)) */
        let r = Router::new().route("/real", get(handler));
    "#;

    let scanned = common::route_declarations(source);

    assert_eq!(
        scanned,
        vec![("/real".to_owned(), vec![Method::GET])],
        "a `.route(` inside a comment is documentation, not a mounting"
    );
}

#[tokio::test]
#[should_panic(expected = "which names no method")]
async fn the_scanner_refuses_a_route_mounted_with_any() {
    common::route_declarations(r#"Router::new().route("/anything", any(handler));"#);
}

#[tokio::test]
#[should_panic(expected = "does not recognise as a method builder")]
async fn the_scanner_refuses_a_builder_it_cannot_classify() {
    common::route_declarations(r#"Router::new().route("/wrapped", on(MethodFilter::GET, h));"#);
}

// ===========================================================================================
// The snapshot (criterion 10)
// ===========================================================================================

#[tokio::test]
async fn the_whole_document_is_pinned() {
    // Criterion 10. Every change to a path, method, parameter, field, status, description or
    // scheme lands here as a diff, and the diff is read before it is accepted. That is the whole
    // instrument: the property tests below state rules, and a rule cannot notice a summary
    // rewritten into nonsense, a response quietly dropped from one operation, or a field renamed
    // on the wire while staying camelCase.
    //
    // `info.version` is overwritten first. It is the crate's version, which rises on releases that
    // change nothing this snapshot is about, and a snapshot that fails for that reason teaches the
    // reader to accept diffs without reading them — the one failure mode that would make the whole
    // file worthless. It is asserted against the compile-time value in its own test below, so
    // blanking it here loses no coverage. (Written by hand rather than with insta's `redactions`,
    // which is a feature this tree does not enable — rule 6, no new dependency, features included.)
    let mut document = served_document().await;
    document["info"]["version"] = Value::String("<crate version>".to_owned());

    insta::assert_json_snapshot!("the_whole_document", document);
}

// ===========================================================================================
// The document's properties (criteria 4, 5, 7, 8, 9, 11, 14)
// ===========================================================================================

#[tokio::test]
async fn every_property_name_in_every_schema_is_camel_case() {
    // Criterion 7, and the mechanical half of CLAUDE rule 12: snake in Rust, camel on the wire.
    // A DTO that forgot `#[serde(rename_all = "camelCase")]` serializes `full_name` and documents
    // `full_name`, so the document is the one place where the omission is visible without sending
    // a request. Enumeration *values* are exempt: the fourteen error codes are SCREAMING_SNAKE on
    // the wire and the document is right to say so.
    //
    // Schema *names* are exempt too, and `Page_ResourceKeyDetail` is why — utoipa builds that name
    // for a generic, it appears only in `$ref` targets, and no client ever reads it as a field.
    let document = served_document().await;

    let mut snake = Vec::new();
    collect_property_names(&document, "", &mut |path, name| {
        if name.contains('_') {
            snake.push(format!("`{name}` at {path}"));
        }
    });

    assert!(
        snake.is_empty(),
        "every property on the wire is camelCase, and {} is not:\n  {}",
        if snake.len() == 1 {
            "one property"
        } else {
            "several"
        },
        snake.join("\n  ")
    );
}

/// Walk every `properties` object anywhere in the document, wherever it is nested.
///
/// Recursive rather than a fixed list of the places a schema can appear, because a schema can
/// appear in a component, in an inline response, in a request body, inside an array's `items`,
/// inside another object's `additionalProperties`, and inside any of those again. A fixed list is
/// the kind of thing that stays green because it stopped looking.
fn collect_property_names(node: &Value, path: &str, found: &mut impl FnMut(&str, &str)) {
    match node {
        Value::Object(fields) => {
            for (key, value) in fields {
                let here = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}/{key}")
                };
                if key == "properties"
                    && let Value::Object(properties) = value
                {
                    for name in properties.keys() {
                        found(&here, name);
                    }
                }
                collect_property_names(value, &here, found);
            }
        }
        Value::Array(items) => {
            for (index, value) in items.iter().enumerate() {
                collect_property_names(value, &format!("{path}/{index}"), found);
            }
        }
        _ => {}
    }
}

#[tokio::test]
async fn every_failure_is_the_one_envelope_and_never_an_inline_copy() {
    // Criterion 4's second half. The enumeration itself is compared to `ErrorCode`'s serialized
    // forms in `src/core/settings/error.rs`'s unit tests, where the variants are; what a document can be asked
    // is whether every operation *reuses* the envelope or whether somebody described one inline.
    //
    // An inline copy is not a cosmetic problem. It is how an envelope acquires a `retryAfter` on
    // one operation and a `details` array on another until a client cannot branch on `code`
    // without knowing which route answered.
    //
    // Two assertions, because the failure has two shapes. Every response at 400 or above is a
    // `$ref` into `components/responses` — except the readiness 503, which is excused by name and
    // positively, since it carries `ReadyChecks` rather than an envelope and is not an error
    // response at all in the sense this rule means. And `ErrorBody` itself is referenced from
    // nowhere but `components/responses`, so nobody can reach the shared schema and then decorate
    // the response around it.
    let document = served_document().await;

    let mut inline = Vec::new();
    for (path, method, operation) in operations(&document) {
        for (status, response) in operation["responses"]
            .as_object()
            .expect("an operation has a `responses` object")
        {
            let numeric: u16 = status.parse().unwrap_or(0);
            if numeric < 400 || response.get("$ref").is_some() {
                continue;
            }
            if path == "/health/ready" && status == "503" {
                assert_eq!(
                    response["content"]["application/json"]["schema"]["$ref"],
                    Value::String("#/components/schemas/ReadyResponse".to_owned()),
                    "the readiness 503 is excused from the shared envelope because it answers \
                     with the same body as its 200 — `checks` says which dependency failed. If \
                     it ever stops doing that, it is an error response like any other and this \
                     exception has to go."
                );
                continue;
            }
            inline.push(format!(
                "{} {path} describes its {status} inline instead of referencing the shared \
                 response",
                method.to_uppercase()
            ));
        }
    }

    let mut envelopes_outside_components = Vec::new();
    collect_refs(&document, "", &mut |at, target| {
        if target == "#/components/schemas/ErrorBody" && !at.starts_with("components/responses/") {
            envelopes_outside_components.push(at.to_owned());
        }
    });

    assert!(
        inline.is_empty(),
        "one envelope, referenced, not copied:\n  {}",
        inline.join("\n  ")
    );
    assert!(
        envelopes_outside_components.is_empty(),
        "the error envelope is referenced from outside the shared responses, which is how an \
         operation acquires a decorated copy of it:\n  {}",
        envelopes_outside_components.join("\n  ")
    );
}

/// Walk every `$ref` in the document, reporting where it sits and what it points at.
fn collect_refs(node: &Value, path: &str, found: &mut impl FnMut(&str, &str)) {
    match node {
        Value::Object(fields) => {
            for (key, value) in fields {
                if key == "$ref"
                    && let Some(target) = value.as_str()
                {
                    found(path, target);
                    continue;
                }
                let here = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}/{key}")
                };
                collect_refs(value, &here, found);
            }
        }
        Value::Array(items) => {
            for (index, value) in items.iter().enumerate() {
                collect_refs(value, &format!("{path}/{index}"), found);
            }
        }
        _ => {}
    }
}

#[tokio::test]
async fn every_authenticated_operation_documents_the_refusal_without_a_token() {
    // Criterion 5, first class. The 401 comes from a middleware the handler never sees, so it is
    // exactly the kind of response an author documenting their own operation forgets — and a
    // client that has not been told about it treats it as an outage rather than as "sign in
    // again".
    let document = served_document().await;

    let gaps = missing_statuses(&document, AUTHENTICATED_PATHS, &["401"]);

    assert!(
        gaps.is_empty(),
        "every operation behind the authentication guard answers 401 without a token, and these \
         do not say so:\n  {}",
        gaps.join("\n  ")
    );
}

#[tokio::test]
async fn every_administrator_operation_documents_both_refusals() {
    // Criterion 5, second class. Two statuses, and the 403 is the one that matters: it is the
    // difference a client must be able to explain to a signed-in user between "your session
    // expired" and "this is not yours to do". Both come from guards, neither is visible in the
    // handler.
    let document = served_document().await;

    let gaps = missing_statuses(&document, ADMINISTRATOR_PATHS, &["401", "403"]);

    assert!(
        gaps.is_empty(),
        "every operation behind the administrator guard answers 401 without a token and 403 \
         with an ordinary one, and these do not say so:\n  {}",
        gaps.join("\n  ")
    );
}

#[tokio::test]
async fn every_public_read_documents_the_rate_limit() {
    // Criterion 5, third class, driven by the same list `tests/rate_limit.rs` partitions the
    // router with — so the day a fifth public read is mounted, the limiter census makes somebody
    // add it to the list and this test makes them document the 429.
    let document = served_document().await;

    let gaps = missing_statuses(&document, PUBLIC_READ_LIMITED, &["429"]);

    assert!(
        gaps.is_empty(),
        "every read on the shared public bucket can be refused, and these do not say so:\n  {}",
        gaps.join("\n  ")
    );
}

#[tokio::test]
async fn every_operation_that_takes_a_body_documents_the_cap() {
    // Criterion 5, fourth class, and the only one not driven by a path list: the question is about
    // the operation, not about where it is mounted. The cap is applied before the method is
    // matched and before any guard runs (D46), so it is the least visible of the four from inside
    // a handler — and the most confusing to receive undocumented, because nothing in the request
    // was wrong except its size.
    let document = served_document().await;

    let mut with_bodies = 0_usize;
    let mut gaps = Vec::new();
    for (path, method, operation) in operations(&document) {
        if operation.get("requestBody").is_none() {
            continue;
        }
        with_bodies += 1;
        if !statuses(operation).contains("413") {
            gaps.push(format!("{} {path}", method.to_uppercase()));
        }
    }

    assert!(
        with_bodies > 0,
        "arrangement: no operation in the document declares a request body, so this test asserted \
         nothing — either the document lost every body or `requestBody` is not where it is read \
         from"
    );
    assert!(
        gaps.is_empty(),
        "every operation that accepts a body can refuse one over the cap, and these do not say \
         so:\n  {}",
        gaps.join("\n  ")
    );
}

#[tokio::test]
async fn the_only_credential_the_document_describes_is_a_bearer_token() {
    // Criterion 8, first and fourth parts. The fourth is the one worth having: a scheme carrying a
    // credential in a query parameter puts it in access logs and `Referer` headers, and a cookie
    // scheme would contradict D23 — this API authenticates with a header and never sets a cookie.
    // Neither exists today; this is what notices the day one is added.
    let document = served_document().await;
    let schemes = document["components"]["securitySchemes"]
        .as_object()
        .expect("the document declares security schemes");

    let described: Vec<String> = schemes
        .iter()
        .map(|(name, scheme)| format!("`{name}` of type {}", scheme["type"]))
        .collect();

    assert_eq!(
        schemes.len(),
        1,
        "the API has one way in and the document must describe one: {described:?}"
    );
    let (name, scheme) = schemes
        .iter()
        .next()
        .expect("the length assertion above proves there is one");
    assert_eq!(
        (scheme["type"].as_str(), scheme["scheme"].as_str()),
        (Some("http"), Some("bearer")),
        "the one scheme (`{name}`) must be HTTP bearer — not apiKey, not oauth2, and above all \
         not a credential in a query parameter or a cookie"
    );
    assert!(
        !schemes
            .values()
            .any(|scheme| scheme["in"] == "query" || scheme["in"] == "cookie"),
        "no scheme may carry a credential in a query parameter or a cookie: {described:?}"
    );
}

#[tokio::test]
async fn the_bearer_is_required_on_every_guarded_operation_and_no_public_one() {
    // Criterion 8, second and third parts, and the third is not symmetry for its own sake. A
    // public operation marked as requiring the bearer teaches a generated client to withhold the
    // request until it has a token, which is how a sign-in page ends up unable to fetch the
    // language list it needs to render itself.
    let document = served_document().await;
    let guarded: BTreeSet<&str> = AUTHENTICATED_PATHS
        .iter()
        .chain(ADMINISTRATOR_PATHS)
        .copied()
        .collect();

    let mut wrong = Vec::new();
    for (path, method, operation) in operations(&document) {
        let requires = operation
            .get("security")
            .and_then(Value::as_array)
            .is_some_and(|requirements| {
                requirements
                    .iter()
                    .any(|requirement| requirement.get("bearerAuth").is_some())
            });
        match (guarded.contains(path.as_str()), requires) {
            (true, false) => wrong.push(format!(
                "{} {path} is behind a guard and does not require the bearer — a client would \
                 send it without a token and be refused",
                method.to_uppercase()
            )),
            (false, true) => wrong.push(format!(
                "{} {path} is public and requires the bearer — a client would withhold a request \
                 the server would have answered",
                method.to_uppercase()
            )),
            _ => {}
        }
    }

    assert!(
        wrong.is_empty(),
        "the document and the guards disagree about who needs a token:\n  {}",
        wrong.join("\n  ")
    );
}

#[tokio::test]
async fn the_document_carries_nothing_internal() {
    // Criterion 11. Two lists, and the second is the one that could not be written as a literal:
    // the *actual* values of the settings this document was built from, read off those settings
    // rather than typed here, so that a document which interpolated a configured URL or a signing
    // key would fail whatever those values happened to be.
    //
    // Three of the seven candidates are empty strings by design — an absent SMTP password, an
    // absent SMS token — and `"anything".contains("")` is true, so those are filtered out. The
    // count assertion is what stops that filter from quietly emptying the list and turning this
    // test into a formality.
    let secrets = harness_secrets();
    let document = served_document().await;
    let serialized = serde_json::to_string(&document).expect("the document serializes");

    let leaked = internal_things_in(&serialized, &secrets);

    assert!(
        secrets.len() >= CREDENTIALS_WORTH_CHECKING,
        "arrangement: only {} of the harness's credentials are non-empty, so this test is \
         checking almost nothing — an empty needle is found in every string",
        secrets.len()
    );
    assert!(
        leaked.is_empty(),
        "the document is published to anyone who can reach the process and must describe the \
         wire, not the implementation: it contains {leaked:?}"
    );
}

#[tokio::test]
async fn the_document_names_this_crate_and_declares_no_server() {
    // Criterion 9. Compared against the compile-time values rather than literals, so a renamed
    // crate or a bumped version is a passing test rather than a puzzle — and so the two can never
    // agree by coincidence.
    //
    // No `servers`: the document is served by the process it describes, so the origin it was
    // fetched from is the server. A hard-coded list would be a second source of truth about where
    // this API lives, wrong in every environment but the one whose URL somebody typed.
    let document = served_document().await;

    assert_eq!(
        document["info"]["title"],
        Value::String(env!("CARGO_PKG_NAME").to_owned()),
        "the document's title is the crate's name"
    );
    assert_eq!(
        document["info"]["version"],
        Value::String(env!("CARGO_PKG_VERSION").to_owned()),
        "the document's version is the crate's version"
    );
    assert!(
        document.get("servers").is_none(),
        "the document declares a `servers` list: the origin it was fetched from is the server, \
         and a committed URL is wrong everywhere it was not written for"
    );
}

#[tokio::test]
async fn the_upload_body_is_one_required_binary_part_named_file() {
    // Criterion 14, first shape, and the first of the three because it is the one a generator is
    // most likely to get wrong: `multipart/form-data` with a binary part has no Rust type behind
    // it — the handler takes a `Multipart` extractor — so this description is hand-written and
    // nothing but a test compares it to what the handler actually accepts.
    let document = served_document().await;
    let body = &document["paths"]["/api/uploads"]["post"]["requestBody"];
    let schema = &body["content"]["multipart/form-data"]["schema"];

    assert_eq!(
        body["required"],
        Value::Bool(true),
        "the upload has no meaning without a body"
    );
    assert_eq!(
        schema["required"],
        serde_json::json!(["file"]),
        "the one part is named `file` and is required — a differently named part is a 422"
    );
    assert_eq!(
        schema["properties"]
            .as_object()
            .map(|parts| parts.keys().cloned().collect::<Vec<_>>()),
        Some(vec!["file".to_owned()]),
        "exactly one part: a second part is a 422, and a document describing two would be \
         describing a request the handler refuses"
    );
    assert_eq!(
        (
            schema["properties"]["file"]["type"].as_str(),
            schema["properties"]["file"]["format"].as_str()
        ),
        (Some("string"), Some("binary")),
        "the part carries bytes, not a string — `format: binary` is what tells a generated \
         client to send a file rather than text"
    );
}

#[tokio::test]
async fn the_translation_catalogue_is_an_open_object_of_strings() {
    // Criterion 14, second shape. The handler answers a flat map of whatever keys the catalogue
    // holds, so the document must say "object, string values, keys not enumerated". The failure
    // this guards against is a generator emitting an empty `object` with no `additionalProperties`
    // — which a strict client reads as "no properties permitted" and refuses the body it was
    // sent.
    let document = served_document().await;
    let schema = &document["paths"]["/api/resources/{lang}"]["get"]["responses"]["200"]["content"]
        ["application/json"]["schema"];

    assert_eq!(
        schema["type"],
        Value::String("object".to_owned()),
        "the catalogue is one flat object"
    );
    assert_eq!(
        schema["additionalProperties"]["type"],
        Value::String("string".to_owned()),
        "every value is a translated string, and saying so is what makes the open object typed \
         rather than `any`"
    );
    assert!(
        schema.get("properties").is_none() && schema.get("enum").is_none(),
        "the keys are whatever the catalogue holds and must not be enumerated — an enumeration \
         here would be a list of translation keys frozen at the moment somebody generated it"
    );
}

#[tokio::test]
async fn the_resource_key_list_takes_a_search_and_a_page_and_nothing_else() {
    // Criterion 14, third shape, and the "nothing else" is the assertion. A query parameter in the
    // document that the handler does not read is an invitation a client accepts and is silently
    // ignored — `sort=`, `includeDeleted=`, `lang=` are each one line away from plausible, and
    // each would be a promise this route does not keep.
    let document = served_document().await;
    let parameters = document["paths"]["/api/admin/resource-keys"]["get"]["parameters"]
        .as_array()
        .expect("the list operation declares query parameters");

    let declared: Vec<(&str, &str)> = parameters
        .iter()
        .map(|parameter| {
            (
                parameter["name"].as_str().unwrap_or("<unnamed>"),
                parameter["in"].as_str().unwrap_or("<nowhere>"),
            )
        })
        .collect();

    assert_eq!(
        declared,
        vec![
            ("search", "query"),
            ("pageIndex", "query"),
            ("pageSize", "query")
        ],
        "the paged list reads exactly these three, in the query string, and nothing else"
    );
}

// ===========================================================================================
// The wire (criteria 18, 19, 20)
// ===========================================================================================

#[tokio::test]
async fn the_second_document_from_one_source_is_the_same_refusal_every_other_read_gets() {
    // Criterion 18, first part. The document is a public read on a shared bucket, so it is
    // charged — and the refusal is the refusal, not a special one: status, headers and body
    // compared against what `/api/languages` answers an exhausted source, because equality between
    // them is the property. A bespoke 429 here would tell a prober which surface it had reached.
    let router = router_over(one_read_settings(), common::test_cache().await).await;
    let source = unique_source();
    let other = unique_source();

    let (first, _, first_body) = send(&router, Method::GET, DOCUMENT, source).await;
    let (second, second_headers, second_body) = send(&router, Method::GET, DOCUMENT, source).await;

    send(&router, Method::GET, "/api/languages", other).await;
    let (catalogue, catalogue_headers, catalogue_body) =
        send(&router, Method::GET, "/api/languages", other).await;

    assert_eq!(
        first,
        StatusCode::OK,
        "the first read from a fresh source is within a budget of {ONE_READ}: {first_body}"
    );
    assert_eq!(
        second,
        StatusCode::TOO_MANY_REQUESTS,
        "the second must be refused, or the document is not charged at all: {second_body}"
    );
    assert_eq!(
        wire(second, &second_headers, &second_body),
        wire(catalogue, &catalogue_headers, &catalogue_body),
        "the document's refusal must be byte-identical to the catalogue's, or which surface a \
         caller reached is readable from the refusal"
    );
}

#[tokio::test]
async fn the_document_and_the_catalogue_spend_the_same_budget() {
    // Criterion 18, second part, in both directions — and the direction matters. One source
    // spending its unit on the catalogue is refused the document; another spending its unit on the
    // document is refused the catalogue. Were the key per route (`rl:pub:{endpoint}:{ip}`, the
    // shape the credential limiter uses) both second requests would be admitted and the test above
    // would pass exactly as it does now.
    let router = router_over(one_read_settings(), common::test_cache().await).await;
    let catalogue_first = unique_source();
    let document_first = unique_source();

    let (spent_on_catalogue, _, _) =
        send(&router, Method::GET, "/api/languages", catalogue_first).await;
    let (then_the_document, _, document_body) =
        send(&router, Method::GET, DOCUMENT, catalogue_first).await;

    let (spent_on_document, _, _) = send(&router, Method::GET, DOCUMENT, document_first).await;
    let (then_the_catalogue, _, catalogue_body) =
        send(&router, Method::GET, "/api/languages", document_first).await;

    assert_ne!(
        spent_on_catalogue,
        StatusCode::TOO_MANY_REQUESTS,
        "arrangement: a fresh source's first read must be admitted"
    );
    assert_eq!(
        then_the_document,
        StatusCode::TOO_MANY_REQUESTS,
        "a source that spent its unit on the catalogue must be refused the document — one \
         bucket, not one per route: {document_body}"
    );
    assert_ne!(
        spent_on_document,
        StatusCode::TOO_MANY_REQUESTS,
        "arrangement: a fresh source's first read must be admitted"
    );
    assert_eq!(
        then_the_catalogue,
        StatusCode::TOO_MANY_REQUESTS,
        "and the reverse, or the document is a second bucket a caller can spend separately: \
         {catalogue_body}"
    );
}

#[tokio::test]
async fn a_method_the_document_does_not_serve_is_charged_and_then_refused() {
    // Criterion 18, third part. The limiter is a `route_layer`, so it wraps the method router's
    // 405 branch as well as its handler: a `POST` here is counted and *then* told the method is
    // wrong. That is deliberate and it is the same arrangement `/api/languages` already has — the
    // budget is about what a source can make this process do, and making it route a request is
    // part of that. Without it, a caller cycling through methods at a public path is bounded by
    // nothing.
    let router = router_over(one_read_settings(), common::test_cache().await).await;
    let source = unique_source();

    let (not_allowed, _, not_allowed_body) = send(&router, Method::POST, DOCUMENT, source).await;
    let (refused, _, refused_body) = send(&router, Method::GET, DOCUMENT, source).await;

    assert_eq!(
        not_allowed,
        StatusCode::METHOD_NOT_ALLOWED,
        "the document is a `GET`, so this is the method router's refusal: {not_allowed_body}"
    );
    assert_eq!(
        refused,
        StatusCode::TOO_MANY_REQUESTS,
        "the 405 must have spent the budget, or the wrong method is a free way to make the \
         process route a request: {refused_body}"
    );
}

#[tokio::test]
async fn the_document_is_served_when_the_counter_store_is_unreachable() {
    // Criterion 19, and D72 stated where it is visible. The public-read limiter fails *open*: it
    // bounds a cost the process would otherwise pay to strangers, and when it cannot count, the
    // lesser harm is serving the read. (The credential limiter is the other way round and fails
    // closed — D22 — which is why the two are separate decisions and why this test names the one
    // it is about.)
    //
    // The budget is one, so over a *working* store the second request below would be refused. Both
    // being 200 is what makes this a statement about the outage rather than about the budget.
    let router = router_over_a_dead_cache(one_read_settings()).await;
    let source = unique_source();

    let (first, _, first_body) = send(&router, Method::GET, DOCUMENT, source).await;
    let (second, _, second_body) = send(&router, Method::GET, DOCUMENT, source).await;

    assert_eq!(
        first,
        StatusCode::OK,
        "an unreachable counter store must not take the document down with it: {first_body}"
    );
    assert_eq!(
        second,
        StatusCode::OK,
        "and a budget of {ONE_READ} that nothing could count must not refuse the second read \
         either — a limiter that fails open counts nothing and refuses nobody: {second_body}"
    );
}

#[tokio::test]
async fn the_document_costs_nothing_but_the_request() {
    // Criterion 20. The database has nothing queued — a request that reached data access would get
    // `query_results buffer is empty` back and answer 500 — and the cache is unreachable, so a
    // request that needed a key would have nowhere to get one. A 200 here means the document was
    // built from the code and fetched from nowhere.
    //
    // Then the stronger half: the bytes are identical to what a router with a live cache serves.
    // "Built from the code" is not just "does not fail without a store", it is "does not *differ*
    // without one" — a document that quietly lost a section when a dependency was down would pass
    // the status assertion and be a worse lie than a 500.
    let starved = router_over_a_dead_cache(common::mock_settings()).await;
    let healthy = router_over(common::mock_settings(), common::test_cache().await).await;

    let (status, headers, body) = send(&starved, Method::GET, DOCUMENT, unique_source()).await;
    let (_, _, with_a_cache) = send(&healthy, Method::GET, DOCUMENT, unique_source()).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "no row and no key are needed to describe the code that is running: {body}"
    );
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/json"),
        "and it is still JSON with both dependencies down"
    );
    assert_eq!(
        body, with_a_cache,
        "the document served with no store behind it must be byte-identical to the document \
         served with one — it is generated from the code, not assembled from anything fetched"
    );
}

// ===========================================================================================
// The page (criteria 23-30)
//
// `GET /docs` is the one response in this tree a browser executes, and the only one that names a
// third party. Everything below reads the response and the markup together, because the two
// halves of the guarantee are in different places: what the page is allowed to do is in a header,
// and what it asks for is in the file.
//
// **The renderer is Redoc, not Swagger UI, and that changes the shape of two of these tests.**
// Technical-spec §7.2 made Swagger UI the conditioned default and §15 item 14 the condition;
// task 7 read the shipped bundle and found the condition false — with `requestSnippetsEnabled`
// off, the response pane falls back to a legacy component that prints the `curl` for the request
// just sent, `-H "Authorization: Bearer …"` and all, and there is no option that removes it while
// try-it exists. That is criterion 26's disqualification. Redoc is a reading view: no console, no
// field to type a token into, nothing persisted, no snippet to echo one back.
//
// So criterion 26 holds here because the renderer has no such surface, not because an option is
// switched off, and there is no `persistAuthorization: false` in this page to assert the absence
// of. A test that looked for one would pass by finding nothing in a page that never had it and
// would keep passing if the page were replaced by one that did. The assertions below are written
// against what is true of *this* page and say so in each doc comment.
//
// The same reasoning moved criterion 25's hash clause: Redoc configures itself from attributes on
// its own element, so the page has no inline script and there is nothing to hash. That is
// asserted as a count of zero rather than as a loop over an empty set — see
// [`the_page_carries_no_inline_script_and_so_the_policy_needs_no_hash`].
// ===========================================================================================

/// The page as a client receives it: status, every response header, and the markup.
async fn served_page() -> (StatusCode, HeaderMap, String) {
    let router = documenting_router().await;

    send(&router, Method::GET, PAGE, unique_source()).await
}

/// The markup alone, with the response asserted first so nothing below tests an error body.
async fn page_markup() -> String {
    let (status, _, markup) = served_page().await;

    assert_eq!(
        status,
        StatusCode::OK,
        "arrangement: the page must be served before anything can be asserted about it: {markup}"
    );

    markup
}

/// The response's content security policy, split into directives and their source lists.
///
/// Parsed rather than compared whole. Criterion 24 is a set of claims about what each directive
/// *permits*, and a single `assert_eq!` against a 200-character string would answer "the policy
/// changed" when the question is "which rule stopped holding" — the failure a reader has to act
/// on names a directive and a source, so the test has to know about both.
fn policy(headers: &HeaderMap) -> BTreeMap<String, Vec<String>> {
    let header = headers
        .get(header::CONTENT_SECURITY_POLICY)
        .expect("the page carries a content security policy")
        .to_str()
        .expect("the policy is valid UTF-8");

    header
        .split(';')
        .filter_map(|directive| {
            let mut tokens = directive.split_whitespace();
            let name = tokens.next()?;

            Some((name.to_owned(), tokens.map(str::to_owned).collect()))
        })
        .collect()
}

/// One directive's source list, failing by name if the policy does not set that directive at all.
///
/// An absent directive falls back to `default-src`, which here is `'none'`, so a missing one is
/// not a hole — but it is a policy that no longer says what this test was written to check, and
/// silently passing on it would be the test agreeing with a rewrite it never read.
fn sources<'a>(policy: &'a BTreeMap<String, Vec<String>>, directive: &str) -> &'a [String] {
    policy
        .get(directive)
        .unwrap_or_else(|| {
            panic!(
                "the policy sets no `{directive}`, so criterion 24's claim about it cannot be \
                 checked: the policy is {policy:?}"
            )
        })
        .as_slice()
}

/// The markup with its HTML comments removed.
///
/// The comments are part of the page and ship to the browser — the forbidden-list test reads the
/// page whole, including them — but they are prose about the markup, and a scan for elements has
/// to not find an element somebody described in a sentence.
fn without_comments(markup: &str) -> String {
    let mut kept = String::with_capacity(markup.len());
    let mut rest = markup;

    while let Some(start) = rest.find("<!--") {
        kept.push_str(&rest[..start]);
        match rest[start..].find("-->") {
            Some(end) => rest = &rest[start + end + "-->".len()..],
            // An unterminated comment swallows the remainder of the file, which is what a browser
            // does with it too.
            None => return kept,
        }
    }
    kept.push_str(rest);

    kept
}

/// Every `<name …>` start tag in `markup`, as raw text.
///
/// A twenty-line scanner rather than an HTML parser, because adding a crate to parse one file
/// that this repository writes by hand is rung 5 of the ladder — and because the scanner failing
/// on markup it cannot read is a better outcome than a parser quietly normalising it. The name
/// has to end at the tag's boundary, so `<script` does not match `<scripts` (and `<noscript` is
/// not matched at all: the `<` sits before the `n`).
fn elements(markup: &str, name: &str) -> Vec<String> {
    let open = format!("<{name}");
    let mut found = Vec::new();
    let mut rest = markup;

    while let Some(start) = rest.find(&open) {
        let after = &rest[start + open.len()..];
        let ends_the_name = after
            .chars()
            .next()
            .is_none_or(|next| next.is_whitespace() || next == '>' || next == '/');
        let end = after.find('>').map_or(after.len(), |at| at + 1);

        if ends_the_name {
            found.push(format!("{open}{}", &after[..end]));
        }
        rest = &after[end..];
    }

    found
}

/// One double-quoted attribute of a start tag, or `None` if the tag does not carry it.
///
/// The match has to begin at an attribute boundary or `src="…"` would be found inside
/// `data-src="…"`, which is how a test convinces itself a reference is pinned when it is reading
/// a different attribute entirely.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{name}=\"");
    let mut from = 0;

    while let Some(offset) = tag[from..].find(&needle) {
        let at = from + offset;
        let after_a_boundary = tag[..at]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace);

        if after_a_boundary {
            let start = at + needle.len();
            let end = tag[start..].find('"')? + start;

            return Some(&tag[start..end]);
        }
        from = at + needle.len();
    }

    None
}

/// The version a URL pins, or `None` if it pins none.
///
/// A version is three numeric components between the `@` and the next `/`: `redoc@2.5.4/…`.
/// `@latest` is not numeric, `@2` is not three components, and a path with no `@` at all names no
/// version — all three are the failure this exists to catch, which is a page that fetches
/// whatever the CDN is serving today under a hash that pins what it served yesterday.
fn pinned_version(url: &str) -> Option<&str> {
    let version = url.rsplit_once('@')?.1.split('/').next()?;
    let components: Vec<&str> = version.split('.').collect();
    let three_numbers = components.len() == 3
        && components
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));

    three_numbers.then_some(version)
}

/// Every absolute URL the markup contains, wherever it appears.
///
/// Scanned over the whole page rather than over the attributes a parser would find, because
/// criterion 23's claim is about the page's *text*: an absolute URL for the document in a comment,
/// in the `noscript` prose or in an attribute this scanner does not know about is still an
/// absolute URL somebody will copy.
fn absolute_urls(markup: &str) -> BTreeSet<String> {
    const SCHEMES: [&str; 2] = ["https://", "http://"];

    let mut found = BTreeSet::new();
    for scheme in SCHEMES {
        let mut rest = markup;
        while let Some(start) = rest.find(scheme) {
            let tail = &rest[start..];
            let end = tail
                .find(|character: char| character.is_whitespace() || "\"'<>()".contains(character))
                .unwrap_or(tail.len());

            found.insert(tail[..end].to_owned());
            rest = &tail[end..];
        }
    }

    found
}

#[tokio::test]
async fn the_page_is_html_and_says_so_in_a_way_a_browser_may_not_second_guess() {
    // Criterion 23's first half and criterion 24's last sentence, together because they are one
    // response's claim about its own type: this is HTML, in this encoding, and the browser is not
    // to sniff its way to another answer. `nosniff` is not decoration on a page that loads a
    // third-party script — it is what stops a response whose type were ever mis-set from being
    // executed as something else.
    let (status, headers, markup) = served_page().await;

    assert_eq!(status, StatusCode::OK, "{markup}");
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/html; charset=utf-8"),
        "the page must declare its type and its encoding, or a browser picks both"
    );
    assert_eq!(
        headers
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|value| value.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        headers
            .get_all(header::X_CONTENT_TYPE_OPTIONS)
            .iter()
            .count(),
        1,
        "the page sets its own, and the router's layer adds one only where there is none \
         (edge-hardening criterion 15)"
    );
}

#[tokio::test]
async fn the_policy_permits_one_origin_and_nothing_else_anywhere() {
    // Criterion 24, parsed directive by directive, and criterion 30 with it: `connect-src 'self'`
    // is the whole of "the page works against the origin it was served from and no other". No
    // CORS change was made for this page, and none is needed — the policy holds it to one origin
    // from the page's side, which is the side that cannot be reconfigured per deployment.
    //
    // The last assertion is the one that matters most and the one a string comparison would not
    // make: across *every* directive, the only origin that appears is the pinned renderer's. A
    // second origin added to `font-src` by somebody fixing a missing glyph is a second party this
    // page fetches from, and it would be invisible to a test that only checked `script-src`.
    let (_, headers, _) = served_page().await;

    let policy = policy(&headers);

    assert_eq!(
        sources(&policy, "default-src"),
        ["'none'"],
        "everything the policy does not name must be refused, so that a directive added to the \
         page by accident fails closed"
    );
    assert_eq!(
        sources(&policy, "connect-src"),
        ["'self'"],
        "criterion 30: the page may fetch the description from the origin it was served from and \
         from nowhere else"
    );
    assert_eq!(
        sources(&policy, "frame-ancestors"),
        ["'none'"],
        "nobody frames this page"
    );

    for unsafe_source in ["'unsafe-inline'", "'unsafe-eval'"] {
        assert!(
            !sources(&policy, "script-src").contains(&unsafe_source.to_owned()),
            "`script-src` admits {unsafe_source}, which gives up the whole of the policy's \
             protection against injected script: {policy:?}"
        );
    }

    let origins: BTreeSet<&str> = policy
        .values()
        .flatten()
        .map(String::as_str)
        .filter(|source| source.contains("//"))
        .collect();

    assert_eq!(
        origins,
        BTreeSet::from([RENDERER_ORIGIN]),
        "the page is allowed to fetch from exactly one third party, and this policy names \
         another: {policy:?}"
    );
}

#[tokio::test]
async fn unsafe_inline_is_in_style_src_and_in_no_other_directive() {
    // Criterion 24 forbids `'unsafe-inline'` in `script-src`. It is in `style-src` on purpose:
    // the renderer builds its stylesheet in the browser and injects two `<style>` elements at
    // runtime, and task 7 verified the consequence rather than reading about it — the same page
    // served without that source produced policy violations in the console and the renderer's
    // "Something went wrong" card instead of the reference.
    //
    // This is the test that stops it drifting. A source granted for styles is one edit away from
    // being copied into `script-src` by somebody debugging a blocked script, and "it was already
    // in the policy" is how that edit gets reviewed. Naming the one directive it may appear in
    // makes any other one a failure that says which.
    let (_, headers, _) = served_page().await;

    let policy = policy(&headers);

    let permitted: Vec<&String> = policy
        .iter()
        .filter(|(_, sources)| sources.iter().any(|source| source == "'unsafe-inline'"))
        .map(|(directive, _)| directive)
        .collect();

    assert_eq!(
        permitted,
        ["style-src"],
        "`'unsafe-inline'` belongs to `style-src` alone on this response — the renderer writes \
         its rules at runtime — and to no other directive: {policy:?}"
    );
}

#[tokio::test]
async fn the_page_states_its_framing_rule_once_and_not_twice() {
    // `frame-ancestors 'none'` covers what `X-Frame-Options: DENY` would say, and task 7 sent one
    // rather than both deliberately. Two headers saying the same thing is two places to edit and
    // one of them will be missed; where they *disagree* the behaviour differs by browser, which
    // is the worst of the outcomes. Asserted so that a later "hardening" commit adding the second
    // header has to argue with a test instead of with nobody.
    let (_, headers, _) = served_page().await;

    assert!(
        !headers.contains_key("x-frame-options"),
        "the page sends `X-Frame-Options` as well as `frame-ancestors`: {:?}",
        headers.get("x-frame-options")
    );
}

#[tokio::test]
async fn every_external_reference_is_version_pinned_hash_checked_and_fetched_anonymously() {
    // Criterion 25. Three properties of one URL, and dropping any one of them gives up a
    // different thing: without the version the CDN may serve anything under that name tomorrow,
    // without `integrity` the bytes are whatever arrives, and without `crossorigin="anonymous"`
    // the fetch may carry ambient credentials to a third party — and the integrity check is not
    // even performed on an opaque response.
    //
    // The arrangement assertion is not ceremony: this page happens to reference one script and no
    // stylesheet, so a loop over both kinds is one iteration away from being a loop over none. A
    // page rewritten to inline everything would pass every assertion in the body of this test
    // while making it meaningless, and the count is what fails instead.
    let markup = without_comments(&page_markup().await);

    let references: Vec<String> = elements(&markup, "script")
        .into_iter()
        .filter(|tag| attribute(tag, "src").is_some())
        .chain(
            elements(&markup, "link")
                .into_iter()
                .filter(|tag| attribute(tag, "rel") == Some("stylesheet")),
        )
        .collect();

    assert!(
        !references.is_empty(),
        "arrangement: the page references no external script or stylesheet at all, so every \
         assertion below it is vacuous — if the renderer is now inlined, this test is the one \
         that has to change: {markup}"
    );

    for tag in &references {
        let url = attribute(tag, "src")
            .or_else(|| attribute(tag, "href"))
            .unwrap_or_else(|| panic!("an external reference with no URL: {tag}"));

        assert!(
            url.starts_with(&format!("{RENDERER_ORIGIN}/")),
            "`{url}` is fetched from an origin the policy does not admit, so it would be blocked \
             — and if the policy were widened to admit it, this page would have two third parties"
        );
        assert!(
            pinned_version(url).is_some(),
            "`{url}` names no explicit version, so the bytes it fetches are whatever the CDN is \
             serving under that name today"
        );
        assert!(
            attribute(tag, "integrity").is_some_and(|hash| hash.starts_with("sha256-")
                || hash.starts_with("sha384-")
                || hash.starts_with("sha512-")),
            "`{url}` carries no `integrity` hash, so a compromised or mistaken CDN response \
             executes: {tag}"
        );
        assert_eq!(
            attribute(tag, "crossorigin"),
            Some("anonymous"),
            "`{url}` is not fetched anonymously — an opaque cross-origin response is not \
             integrity-checked at all, so the hash above would be decoration: {tag}"
        );
    }
}

#[tokio::test]
async fn the_page_carries_no_inline_script_and_so_the_policy_needs_no_hash() {
    // Criterion 25's second sentence — "if the page contains an inline script, that script's hash
    // appears in the policy's script source" — asserted as the count that makes the clause moot.
    //
    // Technical-spec §7.5 planned a test that hashes each inline script and looks for the digest
    // in `script-src`. This page has none: the renderer configures itself from attributes on its
    // own element, which is why `script-src` carries neither `'unsafe-inline'` nor a hash. Written
    // as a loop over the inline scripts, that test would iterate zero times and pass while proving
    // nothing, and it would go on passing the day somebody adds a bootstrap.
    //
    // **So the count is the assertion, and this is the upgrade path:** when this fails, the page
    // has gained an inline script. Whoever added it must compute its SHA-256, base64-encode it,
    // put `'sha256-…'` in `script-src`, and replace this test with one that recomputes that digest
    // from the page text — never a hand-typed constant, which would be the handler's constant
    // typed twice and would agree with itself while disagreeing with the script.
    let markup = without_comments(&page_markup().await);

    let inline: Vec<String> = elements(&markup, "script")
        .into_iter()
        .filter(|tag| attribute(tag, "src").is_none())
        .collect();

    assert_eq!(
        inline.len(),
        0,
        "the page has gained an inline script, and the policy has no hash for it — see this \
         test's comment for what has to happen next: {inline:?}"
    );
}

#[tokio::test]
async fn the_page_offers_nowhere_to_put_a_credential_and_stores_nothing() {
    // Criterion 26, and the shape of it is the point.
    //
    // Swagger UI would have needed this test to check two options: persistence off, request
    // snippets off. Task 7 disqualified it on the second (§15 item 14 is false — the snippet
    // cannot be turned off while try-it exists, and it prints the `Authorization` header) and
    // chose Redoc, which is a reading view. So the assertion is not "an option is set to false":
    // it is that the page has no surface a credential could enter, be kept in, or be rendered
    // back out of. There is no field, no form, no script of our own, and no storage call.
    //
    // Do not weaken this into a search for a configuration string. `assert!(!markup
    // .contains("persistAuthorization"))` passes trivially on a page that never had the option
    // and would keep passing if this page were replaced by one that did — it asserts the absence
    // of a *name*, and the thing to assert the absence of is the *surface*.
    //
    // What this cannot prove is what the script does once it runs (§7.5). That the renderer sends
    // no credential anywhere is task 7's manual verification against a running server, recorded in
    // its handoff; what is pinned here is that the page hands the browser one script, at one
    // version, under one hash — so "the renderer is the one that was verified" is a fact this
    // suite keeps true.
    let (_, headers, raw) = served_page().await;
    let markup = without_comments(&raw);

    for surface in ["<form", "<input", "<textarea", "<button"] {
        assert!(
            !markup.contains(surface),
            "the page contains `{surface}`, so it has an input surface of its own — whatever it \
             collects, criterion 26's claim that a credential cannot be entered here no longer \
             holds by the renderer's shape and has to be argued another way"
        );
    }
    for storage in [
        "localStorage",
        "sessionStorage",
        "document.cookie",
        "indexedDB",
    ] {
        assert!(
            !markup.contains(storage),
            "the page names `{storage}`, so something on it keeps state across loads"
        );
    }
    assert!(
        !headers.contains_key(header::SET_COOKIE),
        "the one HTML response in this tree starts a session by being looked at"
    );
}

#[tokio::test]
async fn the_page_names_the_document_by_a_relative_path_and_by_no_absolute_one() {
    // Criterion 23's second half. The relative path is what makes the page work in every
    // deployment without being configured for any of them, and it is the page-side half of the
    // document having no `servers` list (technical-spec §8): neither artefact names a host, so
    // neither has to be edited per environment and neither can point a reader at the wrong one.
    //
    // The second assertion is the whole set of absolute URLs in the page, compared against the
    // external references the pinning test already checked. That is stronger than looking for
    // `http://host/openapi.json` specifically: any absolute URL that appears here and is not the
    // pinned bundle is either a second third party or a hard-coded deployment, and both are
    // failures this page is supposed to make impossible.
    let markup = page_markup().await;

    assert!(
        markup.contains("=\"/openapi.json\""),
        "the page does not name the document it renders as a relative path: {markup}"
    );

    let absolute = absolute_urls(&markup);
    let pinned: BTreeSet<String> = elements(&without_comments(&markup), "script")
        .into_iter()
        .filter_map(|tag| attribute(&tag, "src").map(str::to_owned))
        .collect();

    assert_eq!(
        absolute, pinned,
        "the only absolute URL on this page may be the pinned renderer bundle; these are not the \
         same set, so the page names a host it should not"
    );
    assert!(
        absolute.iter().all(|url| !url.contains("openapi.json")),
        "the page names the document by an absolute URL, which is a deployment hard-coded into a \
         page every deployment serves: {absolute:?}"
    );
}

#[tokio::test]
async fn the_page_carries_nothing_internal() {
    // Criterion 29: criterion 11's list again, against the other published artefact. The page is
    // served to anyone who can reach the process, its comments ship with it, and nothing in it is
    // generated — which is exactly why it is worth checking, because a hand-written file is where
    // somebody writes "see `src/web/controllers/docs.rs`" to be helpful.
    //
    // Read whole, comments included, and driven by the same [`FORBIDDEN`] and [`harness_secrets`]
    // the document's test uses rather than a second copy: one rule, asserted in two places,
    // maintained in one.
    let secrets = harness_secrets();
    let markup = page_markup().await;

    let leaked = internal_things_in(&markup, &secrets);

    assert!(
        secrets.len() >= CREDENTIALS_WORTH_CHECKING,
        "arrangement: only {} of the harness's credentials are non-empty, so this test is \
         checking almost nothing",
        secrets.len()
    );
    assert!(
        leaked.is_empty(),
        "the page is published to anyone who can reach the process and must describe the wire, \
         not the implementation: it contains {leaked:?}"
    );
}

#[tokio::test]
async fn a_disabled_page_is_the_unknown_path_404_and_carries_no_policy() {
    // Criterion 27, which is criterion 16 on the other route. Two things, and the second is the
    // one only a wire test can see.
    //
    // Byte-identity is asserted against the *same* router instance, over the whole response —
    // status, every header, body — because that is what a prober compares. A 404 that carried the
    // page's content security policy while an unknown path's did not would be a reliable way to
    // learn that `/docs` is a route this build has and this deployment switched off, which is a
    // fact about the deployment that the 404 exists to withhold.
    //
    // `docs.enabled` is lowered on a `Settings` of this test's own. The harness carries `true`
    // (tasks.md rule 9) and three other suites read the documentation routes expecting them up.
    let mut settings = common::mock_settings();
    settings.docs.enabled = false;
    let router = router_over(settings, common::tolerant_cache().await).await;

    let (status, headers, body) = send(&router, Method::GET, PAGE, unique_source()).await;
    let (unknown_status, unknown_headers, unknown_body) =
        send(&router, Method::GET, "/nope", unique_source()).await;

    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(
        wire(status, &headers, &body),
        wire(unknown_status, &unknown_headers, &unknown_body),
        "a switched-off page must be indistinguishable from a path this server does not have"
    );
    assert!(
        !headers.contains_key(header::CONTENT_SECURITY_POLICY),
        "the 404 carries the page's policy, which tells a prober the route exists: {:?}",
        headers.get(header::CONTENT_SECURITY_POLICY)
    );
}

#[tokio::test]
async fn the_second_page_from_one_source_is_the_same_refusal_every_other_read_gets() {
    // Criterion 28's first clause, the document's own test one route along. The page is a public
    // read like the other four, so it is charged, and the refusal it gets is the refusal — status,
    // headers and body compared against what `/api/languages` answers an exhausted source.
    //
    // Equality is the property, not the 429. A page that answered its own styled refusal would be
    // friendlier and would also tell a prober which surface it had reached.
    let router = router_over(one_read_settings(), common::test_cache().await).await;
    let source = unique_source();
    let other = unique_source();

    let (first, _, first_body) = send(&router, Method::GET, PAGE, source).await;
    let (second, second_headers, second_body) = send(&router, Method::GET, PAGE, source).await;

    send(&router, Method::GET, "/api/languages", other).await;
    let (catalogue, catalogue_headers, catalogue_body) =
        send(&router, Method::GET, "/api/languages", other).await;

    assert_eq!(
        first,
        StatusCode::OK,
        "the first read from a fresh source is within a budget of {ONE_READ}: {first_body}"
    );
    assert_eq!(
        second,
        StatusCode::TOO_MANY_REQUESTS,
        "the second must be refused, or the page is not charged at all: {second_body}"
    );
    assert_eq!(
        wire(second, &second_headers, &second_body),
        wire(catalogue, &catalogue_headers, &catalogue_body),
        "the page's refusal must be byte-identical to the catalogue's, or which surface a caller \
         reached is readable from the refusal"
    );
}

#[tokio::test]
async fn the_page_the_document_and_the_catalogue_all_spend_one_budget() {
    // Criterion 28's "one bucket", in both directions and across all three kinds of public read.
    // Were the key per route — `rl:pub:{endpoint}:{ip}`, the shape the credential limiter uses —
    // every second request below would be the first against a counter of its own and all four
    // would be admitted, while the test above this one passed exactly as it does now.
    //
    // The page's direction is the one worth spelling out: a source that has spent its budget
    // reading the description cannot then load the page, and a source that has loaded the page
    // cannot then read the description — which is also why a page load costs two units rather
    // than one, and is the next test.
    let router = router_over(one_read_settings(), common::test_cache().await).await;
    let spent_on_the_page = unique_source();
    let spent_on_the_document = unique_source();

    let (page_first, _, _) = send(&router, Method::GET, PAGE, spent_on_the_page).await;
    let (then_the_document, _, document_body) =
        send(&router, Method::GET, DOCUMENT, spent_on_the_page).await;
    let (then_the_catalogue, _, catalogue_body) =
        send(&router, Method::GET, "/api/languages", spent_on_the_page).await;

    let (document_first, _, _) = send(&router, Method::GET, DOCUMENT, spent_on_the_document).await;
    let (then_the_page, _, page_body) =
        send(&router, Method::GET, PAGE, spent_on_the_document).await;

    assert_ne!(
        page_first,
        StatusCode::TOO_MANY_REQUESTS,
        "arrangement: a fresh source's first read must be admitted"
    );
    assert_eq!(
        then_the_document,
        StatusCode::TOO_MANY_REQUESTS,
        "a source that spent its unit on the page must be refused the description — one bucket, \
         not one per route: {document_body}"
    );
    assert_eq!(
        then_the_catalogue,
        StatusCode::TOO_MANY_REQUESTS,
        "and the catalogue too, or the documentation routes are a bucket of their own: \
         {catalogue_body}"
    );
    assert_ne!(
        document_first,
        StatusCode::TOO_MANY_REQUESTS,
        "arrangement: a fresh source's first read must be admitted"
    );
    assert_eq!(
        then_the_page,
        StatusCode::TOO_MANY_REQUESTS,
        "and the reverse: the page is refused to a source that spent its unit on the \
         description: {page_body}"
    );
}

#[tokio::test]
async fn one_page_load_spends_two_units_of_the_budget() {
    // Criterion 28's last clause, stated as arithmetic this binary can do. A budget of two admits
    // the page and the description it fetches and refuses the next read, which is the difference
    // between "a page load costs one" and "a page load costs two" written as a failing assertion
    // either side of the boundary.
    //
    // **What this does not do is drive a browser.** That the renderer actually fetches
    // `/openapi.json` after the page loads is the runtime behaviour §7.5 puts out of reach of a
    // test binary; task 7 observed it against a live limiter, `rl:pub:127.0.0.1` going unset, then
    // 1, then 2. What is asserted here is the cost of the two requests a page load makes, which is
    // the half that belongs in the suite: an operator reading "600 reads per minute" needs to know
    // it is 300 page loads, and this is where that stops being a claim in a comment.
    const A_PAGE_LOAD: u32 = 2;

    let router = router_over(
        settings_with_a_budget_of(A_PAGE_LOAD),
        common::test_cache().await,
    )
    .await;
    let source = unique_source();

    let (page, _, page_body) = send(&router, Method::GET, PAGE, source).await;
    let (document, _, document_body) = send(&router, Method::GET, DOCUMENT, source).await;
    let (third, _, third_body) = send(&router, Method::GET, "/api/languages", source).await;

    assert_eq!(
        page,
        StatusCode::OK,
        "the page is the first of the two reads a load makes: {page_body}"
    );
    assert_eq!(
        document,
        StatusCode::OK,
        "and the description is the second — a budget of {A_PAGE_LOAD} must admit a whole page \
         load, or the documentation is unusable at any budget an operator would choose: \
         {document_body}"
    );
    assert_eq!(
        third,
        StatusCode::TOO_MANY_REQUESTS,
        "and it must admit no more than that, or the two reads are not both being charged: \
         {third_body}"
    );
}

#[tokio::test]
async fn the_page_is_served_when_the_counter_store_is_unreachable() {
    // Criterion 28's fail-open clause, which is criterion 19 on this route (D72). The budget is
    // one, so over a working store the second request below would be refused; both being 200 is
    // what makes this a statement about the outage rather than about the budget.
    //
    // The posture is the public-read limiter's and not this route's: it bounds a cost the process
    // would otherwise pay to strangers, and when it cannot count, the lesser harm is serving the
    // read. The credential limiter is the other way round (D22), which is why the two are separate
    // decisions and why this test names the one it is about.
    let router = router_over_a_dead_cache(one_read_settings()).await;
    let source = unique_source();

    let (first, _, first_body) = send(&router, Method::GET, PAGE, source).await;
    let (second, _, second_body) = send(&router, Method::GET, PAGE, source).await;

    assert_eq!(
        first,
        StatusCode::OK,
        "an unreachable counter store must not take the documentation down with it: {first_body}"
    );
    assert_eq!(
        second,
        StatusCode::OK,
        "and a budget of {ONE_READ} that nothing could count must not refuse the second load \
         either: {second_body}"
    );
}

#[tokio::test]
async fn an_over_cap_body_at_the_page_is_the_413_the_document_does_not_declare() {
    // Criterion 28's bounded clause, and the reason it is worth a test of its own when
    // `tests/body_limits.rs` already sends an over-cap body at every mounted literal: the two
    // halves below are only interesting together.
    //
    // On the wire, the page is inside `bounded` like everything else, so a body over the cap is
    // the same enveloped 413 every other route answers — asserted by comparison rather than
    // against a typed literal, so "the same refusal" is a comparison of the thing itself.
    //
    // In the document, `GET /docs` declares 200, 404 and 429 and **no 413**, and that is correct.
    // §4 puts 413 on operations that declare a request body; this one declares none, and the cap
    // fires before the method is matched, so it is a fact about the whole surface and is stated
    // once in `info.description`. The two assertions read as a contradiction and are not one —
    // which is exactly why they are in the same test, with this comment between them.
    let settings = common::mock_settings();
    let over_the_cap = settings.server.max_body_bytes + 1;
    let router = router_over(settings, common::tolerant_cache().await).await;

    let (status, _, body) =
        send_bytes(&router, Method::POST, PAGE, unique_source(), over_the_cap).await;
    let (catalogue, _, catalogue_body) = send_bytes(
        &router,
        Method::POST,
        "/api/languages",
        unique_source(),
        over_the_cap,
    )
    .await;

    let document = served_document().await;
    let declared = statuses(
        document["paths"][PAGE]
            .get("get")
            .expect("the document describes the page"),
    );

    assert_eq!(
        status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "the page is mounted inside `bounded`, so a body over the cap never reaches it: {body}"
    );
    assert_eq!(
        (status, body),
        (catalogue, catalogue_body),
        "the page's refusal must be the envelope every other bounded route answers"
    );
    assert!(
        !declared.contains("413"),
        "the operation declares 413. It must not: the cap fires before the method is matched, so \
         413 is a surface fact stated once in the preamble, and an operation lists it only when \
         it declares a request body. This one declares none: {declared:?}"
    );
}
