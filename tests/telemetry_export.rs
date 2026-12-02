//! Trace export, proven against the real binary (spec `2026-09-24-observability-stack`,
//! technical-spec §13 rows 1–8).
//!
//! Rows 1–7 spawn `rust-backend` the way `tests/cold_start.rs` does, under D82's rules for a
//! spawned server:
//! - `env_clear()` and an explicit environment;
//! - a working directory under `CARGO_TARGET_TMPDIR` that holds copies of the two committed
//!   layers and an empty `.env` (cold_start's module doc explains why);
//! - a fresh schema, migrated by a `migrate up` child with export off;
//! - the production layering;
//! - SIGTERM through the host's `kill`.
//!
//! The collector is a `wiremock` receiver that answers 200 to `POST /v1/traces`. wiremock's
//! non-pooled server runs on its own thread with its own runtime, so it keeps answering while
//! this thread blocks on a child. What it received is read only **after the child has exited**,
//! so every assertion here is about order and content. **None is about time** (D69). The
//! 60-second waits are hang guards, as in cold_start.
//!
//! Export bodies are OTLP protobuf, uncompressed. They are searched as bytes, not decoded
//! (§13's rejected alternatives), because a string attribute is its UTF-8 bytes on the wire
//! whichever field it lands in.
//!
//! The spawning code is this file's own copy of cold_start's, not a move into `tests/common`.
//! That leaves cold_start and its pin exactly as they are.
//!
//! Row 6 is two tests, one per database. Row 8, the census, is at the bottom with its
//! scanner's own tests.

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::io::{ErrorKind, Read};
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TryGetable};
use sea_orm_migration::MigratorTrait;
use serde_json::Value;
use tokio::runtime::Runtime;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use rust_backend::migrations::Migrator;

// === Constants ================================================================

/// The binary under test: the one `cargo test` built.
const BINARY: &str = env!("CARGO_BIN_EXE_rust-backend");

/// The two committed layers, copied into each working directory.
const COMMITTED_DEFAULTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/config/default.toml");
const COMMITTED_PRODUCTION: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/config/production.toml");

/// Where each working directory is made. It is under `target/`, so `cargo clean` removes any
/// debris a killed run leaves.
const SCRATCH_ROOT: &str = concat!(env!("CARGO_TARGET_TMPDIR"), "/telemetry_export");

/// The prefix of every schema this file creates, and of its sweep's `LIKE` pattern. It is not
/// another suite's prefix, and no other suite's prefix or sweep matches it.
const SCHEMA_PREFIX: &str = "test_telemetry_export_";

/// How old a leftover schema must be before [`drop_stale_schemas`] drops it. The slowest test
/// here, with every hang guard firing, takes a few minutes, so a live run is never caught.
const STALE_SCHEMA_SECS: u64 = 600;

/// The hang guard on every wait. **Not a budget**: it only stops a run that would otherwise
/// never finish.
const HANG_GUARD: Duration = Duration::from_secs(60);

/// The gap between readiness probes.
const PROBE_INTERVAL: Duration = Duration::from_millis(10);

/// The gap between `try_wait` calls after SIGTERM.
const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(5);

/// How long one request may take before it counts as a failed attempt.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// The server's last line after a clean shutdown (`src/main.rs`).
const CLEAN_SHUTDOWN: &str = "shut down cleanly";

/// The access line's target (`tower_http`'s `on_response`).
const ACCESS_TARGET: &str = "tower_http::trace::on_response";

/// The request every row sends. It is public, answers 200 `[]` for a category with no rows, and
/// its route template differs from its URI, so a body holding the template holds `route`
/// rather than `uri`.
const PROBE_PATH: &str = "/api/lookups/countries";
const PROBE_ROUTE: &str = "/api/lookups/{type}";

/// Where OTLP/HTTP sends traces, relative to the endpoint.
const TRACES_PATH: &str = "/v1/traces";

/// The content type an OTLP/HTTP protobuf export carries.
const PROTOBUF: &str = "application/x-protobuf";

/// The flush's own WARN (`src/main.rs`).
const FLUSH_WARN: &str = "the final trace export failed";

/// A database URL that nothing answers: port 1 on loopback.
const UNREACHABLE_DATABASE: &str = "postgres://app:app@127.0.0.1:1/app";

/// Row 4's sentinels. Distinct, not JWT-shaped, and unlike anything the service writes, so a
/// byte match can only be a leak.
const SENTINEL_PASSWORD: &str = "SentinelPasswordQx7Vm2Lr9";
const SENTINEL_BEARER: &str = "SentinelBearerKp4Nw8Zt3";
const SENTINEL_COOKIE: &str = "SentinelCookieHd6Jy1Fs5";

// === Row 1: export off sends nothing (criterion 1) ============================

/// Endpoint empty, while every standard `OTEL_*` exporter variable names a live receiver at the
/// same time. The receiver must see nothing, of any method, on any path.
#[test]
fn with_the_endpoint_empty_nothing_is_sent_even_when_every_otel_variable_names_a_live_receiver() {
    // arrange
    let harness = Harness::new();
    let receiver = harness.receiver();
    let base = receiver.uri();
    let every_otel_variable = [
        ("OTEL_EXPORTER_OTLP_ENDPOINT", base.clone()),
        (
            "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
            format!("{base}{TRACES_PATH}"),
        ),
        ("OTEL_TRACES_EXPORTER", "otlp".to_owned()),
        ("OTEL_EXPORTER_OTLP_PROTOCOL", "http/protobuf".to_owned()),
        (
            "OTEL_EXPORTER_OTLP_TRACES_PROTOCOL",
            "http/protobuf".to_owned(),
        ),
        ("OTEL_SDK_DISABLED", "false".to_owned()),
    ];
    let scratch = harness.scratch();
    let server = harness.boot(&scratch, None, &every_otel_variable);

    // act
    let answers: Vec<Answer> = (0..3).map(|_| harness.get(&server, PROBE_PATH)).collect();
    let stopped = server.stop();

    // assert
    for answer in &answers {
        assert_eq!(answer.status, 200, "GET {PROBE_PATH} was not served");
    }
    stopped.assert_clean_shutdown("export off");
    let received = harness.received(&receiver);
    assert!(
        received.is_empty(),
        "observability.otlp_endpoint is empty, so export is off and nothing may be sent, whatever \
         OTEL_* says (criterion 1). The receiver those variables named got: {}\n{}",
        describe(&received),
        stopped.output
    );
}

// === Row 2: export on sends the request span (criteria 2, 8) ==================

/// One request, then SIGTERM as soon as its response is read. That is well inside
/// `SCHEDULE_DELAY`, so the span normally leaves in the shutdown flush. That timing is how the
/// test is arranged, not something it asserts.
#[test]
fn with_the_endpoint_set_the_request_span_is_exported_as_protobuf_to_v1_traces() {
    // arrange
    let harness = Harness::new();
    let receiver = harness.receiver();
    let scratch = harness.scratch();
    let server = harness.boot(&scratch, Some(&receiver.uri()), &[]);

    // act
    let answer = harness.get(&server, PROBE_PATH);
    let stopped = server.stop();

    // assert
    assert_eq!(answer.status, 200, "GET {PROBE_PATH} was not served");
    stopped.assert_clean_shutdown("export on");
    let received = harness.received(&receiver);
    assert!(
        !received.is_empty(),
        "nothing reached the receiver: the request span was not exported, or the flush before \
         the verdict did not run (criteria 2, 8):\n{}",
        stopped.output
    );
    for export in &received {
        assert!(
            export.method.as_str() == "POST"
                && export.url.path() == TRACES_PATH
                && content_type(export) == Some(PROTOBUF),
            "every export is a POST to {TRACES_PATH} carrying {PROTOBUF}, and the endpoint's path \
             is appended once (technical-spec §18 #4). The receiver got: {}",
            describe(&received)
        );
    }
    assert!(
        received
            .iter()
            .any(|export| contains(&export.body, &answer.request_id)
                && contains(&export.body, PROBE_ROUTE)),
        "no export body carries both the response's x-request-id {} and the route template \
         {PROBE_ROUTE}, so the request span was not exported with its fields (criterion 2). The \
         receiver got: {}",
        answer.request_id,
        describe(&received)
    );
}

// === Row 3: the access line does not change (criterion 3) =====================

/// The same request's access line with export off and on. Values differ from run to run, and
/// key sets must not. No line either run writes may carry a trace or span id: row 3 names the
/// access line, and criterion 3 says "any line", so every stdout line is searched.
#[test]
fn the_access_line_has_the_same_keys_with_export_on_and_off_and_no_line_has_a_trace_or_span_id() {
    // arrange
    let harness = Harness::new();
    let receiver = harness.receiver();
    let scratch = harness.scratch();

    // act
    let off = one_request(&harness, &scratch, None);
    let on = one_request(&harness, &scratch, Some(&receiver.uri()));

    // assert
    assert_eq!(
        key_paths(&on.access_line),
        key_paths(&off.access_line),
        "turning export on changed the access line's keys, so every query written against it \
         changed too (criterion 3).\n  on:  {}\n  off: {}",
        on.access_line,
        off.access_line
    );
    for (export, run) in [("on", &on), ("off", &off)] {
        let carrying: Vec<&String> = run
            .stdout
            .iter()
            .filter(|line| carries_a_trace_or_span_id(line))
            .collect();
        assert!(
            carrying.is_empty(),
            "with export {export}, {} stdout line(s) carry a trace or span id. Criterion 3 keeps \
             them off every line, so the join stays by request_id (D86):\n  {}",
            carrying.len(),
            carrying
                .iter()
                .map(|line| line.as_str())
                .collect::<Vec<_>>()
                .join("\n  ")
        );
    }
}

/// One boot serving one probe request: that request's access line, and every stdout line.
struct OneRequest {
    access_line: Value,
    stdout: Vec<String>,
}

/// Boots, serves one probe request, stops, and returns what [`OneRequest`] holds.
fn one_request(harness: &Harness, scratch: &Scratch<'_>, endpoint: Option<&str>) -> OneRequest {
    let export = if endpoint.is_some() { "on" } else { "off" };
    let server = harness.boot(scratch, endpoint, &[]);
    let answer = harness.get(&server, PROBE_PATH);
    let stopped = server.stop();

    assert_eq!(answer.status, 200, "GET {PROBE_PATH} was not served");
    stopped.assert_clean_shutdown(&format!("export {export}"));
    let access_line = stopped.access_line(&answer.request_id).unwrap_or_else(|| {
        panic!(
            "with export {export}, no {ACCESS_TARGET} line carries span.request_id {}:\n{}",
            answer.request_id, stopped.output
        )
    });

    OneRequest {
        access_line,
        stdout: stopped.stdout,
    }
}

/// Whether `line` carries a trace or span id: a key of either name at any depth when the line is
/// JSON, or either name anywhere in it when it is not. The second half fails closed, since
/// production's layering writes only JSON.
fn carries_a_trace_or_span_id(line: &str) -> bool {
    match serde_json::from_str::<Value>(line) {
        Ok(json) => key_paths(&json)
            .iter()
            .any(|path| matches!(path.rsplit('.').next(), Some("trace_id" | "span_id"))),
        Err(_) => line.contains("trace_id") || line.contains("span_id"),
    }
}

/// Every key path in `value`: `.a`, `.a.b`, and `.a[].b` for a key inside an array element.
fn key_paths(value: &Value) -> BTreeSet<String> {
    fn walk(value: &Value, prefix: &str, into: &mut BTreeSet<String>) {
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    let path = format!("{prefix}.{key}");
                    walk(child, &path, into);
                    into.insert(path);
                }
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, &format!("{prefix}[]"), into);
                }
            }
            _ => {}
        }
    }

    let mut paths = BTreeSet::new();
    walk(value, "", &mut paths);
    paths
}

/// Row 3's detector, shown to fire, so its silence above means something.
#[test]
fn the_trace_id_detector_finds_either_key_at_any_depth_and_passes_an_access_line_without_one() {
    // arrange
    let carrying = [
        r#"{"trace_id":"a"}"#,
        r#"{"span":{"span_id":"b"}}"#,
        r#"{"spans":[{"name":"request","trace_id":"c"}]}"#,
        "not json, trace_id=d",
    ];
    let clean = r#"{"level":"INFO","message":"finished processing request","target":"tower_http::trace::on_response","span":{"request_id":"e","route":"/x"},"spans":[{"request_id":"e"}]}"#;

    // act
    let found: Vec<bool> = carrying
        .iter()
        .map(|line| carries_a_trace_or_span_id(line))
        .collect();

    // assert
    assert_eq!(
        found,
        vec![true; carrying.len()],
        "the detector misses a trace or span id at the top level, inside `span`, inside `spans`, \
         or on a line that is not JSON"
    );
    assert!(
        !carries_a_trace_or_span_id(clean),
        "the detector flags an access line that carries neither id"
    );
}

// === Row 4: no secret leaves (criterion 4) ====================================

/// A login with a sentinel password, and a request carrying a sentinel bearer token and a
/// sentinel cookie. Both spans must be exported, which shows the search has something to search,
/// and no export body may hold any sentinel.
///
/// The client sends from its own address in `127.0.0.0/8`. Login is rate limited per source
/// address (`rl:src:login:`, with a failure backoff), and every run of this suite fails a login,
/// so a fixed `127.0.0.1` would turn later runs into 429s that never reach the service. Linux
/// routes all of `127.0.0.0/8` to loopback. CI is `ubuntu-latest`.
#[test]
fn no_password_bearer_token_or_cookie_reaches_an_export_body() {
    // arrange
    let harness = Harness::new();
    let receiver = harness.receiver();
    let scratch = harness.scratch();
    let server = harness.boot(&scratch, Some(&receiver.uri()), &[]);
    let client = http_client(Some(unique_loopback_source()));
    let email = format!(
        "telemetry-export-{}-{}@example.com",
        std::process::id(),
        epoch_secs()
    );
    let login_body = serde_json::json!({ "email": email, "password": SENTINEL_PASSWORD });

    // act
    let login = harness.send(
        client
            .post(server.url("/api/auth/login"))
            .header(CONTENT_TYPE, "application/json")
            .body(login_body.to_string()),
    );
    let me = harness.send(
        client
            .get(server.url("/api/users/me"))
            .header(AUTHORIZATION, format!("Bearer {SENTINEL_BEARER}"))
            .header(COOKIE, format!("session={SENTINEL_COOKIE}")),
    );
    let stopped = server.stop();

    // assert: both requests reached their handlers, not a limiter or the body parser
    assert_eq!(
        login.status, 401,
        "the login answered {} rather than 401, so the sentinel password may never have reached \
         the service",
        login.status
    );
    assert_eq!(me.status, 401, "GET /api/users/me with a bad bearer");
    stopped.assert_clean_shutdown("export on");
    let bodies: Vec<Vec<u8>> = harness
        .received(&receiver)
        .into_iter()
        .map(|export| export.body)
        .collect();
    for (what, answer) in [("the login", &login), ("GET /api/users/me", &me)] {
        assert!(
            bodies.iter().any(|body| contains(body, &answer.request_id)),
            "{what}'s span (x-request-id {}) is in no export body, so a search for its sentinel \
             would pass without having looked:\n{}",
            answer.request_id,
            stopped.output
        );
    }
    for (name, sentinel) in [
        ("the password", SENTINEL_PASSWORD),
        ("the bearer token", SENTINEL_BEARER),
        ("the cookie", SENTINEL_COOKIE),
    ] {
        let leaked = bodies
            .iter()
            .filter(|body| contains(body, sentinel))
            .count();
        assert_eq!(
            leaked, 0,
            "{name} ({sentinel}) is in {leaked} export body or bodies. A credential left the \
             process for the collector (criterion 4)"
        );
    }
}

/// An address in `127.0.0.0/8` that no earlier run in the rate limiter's window is likely to
/// have used.
fn unique_loopback_source() -> IpAddr {
    let pid = std::process::id();
    let seconds = epoch_secs();

    IpAddr::V4(Ipv4Addr::new(
        127,
        100 + (seconds % 100) as u8,
        (pid >> 8) as u8,
        2 + (pid % 250) as u8,
    ))
}

// === Row 5: a collector that is down (criterion 7) ============================

/// The endpoint is a port where nothing listens. Serving is unaffected. The SDK says so in one
/// line before the verdict, and the verdict is still the last line.
#[test]
fn a_collector_that_is_down_costs_a_diagnostic_line_before_the_verdict_and_nothing_else() {
    // arrange: a port nobody listens on (bound, read, released)
    let harness = Harness::new();
    let dead = format!("http://127.0.0.1:{}", free_port());
    let scratch = harness.scratch();
    // Both probes have answered 200 by the time `boot` returns.
    let server = harness.boot(&scratch, Some(&dead), &[]);

    // act
    let answer = harness.get(&server, PROBE_PATH);
    let stopped = server.stop();

    // assert
    assert_eq!(answer.status, 200, "GET {PROBE_PATH} was not served");
    assert!(
        stopped.status.success(),
        "with the collector down, the server exited with {} on SIGTERM rather than 0 \
         (criterion 7):\n{}",
        stopped.status,
        stopped.output
    );
    assert!(
        stopped.access_line(&answer.request_id).is_some(),
        "the served request has no access line on stdout:\n{}",
        stopped.output
    );
    // The last line first: a flush moved after the verdict breaks this before anything else.
    let verdict = stopped
        .stdout
        .iter()
        .position(|line| line.contains(CLEAN_SHUTDOWN))
        .unwrap_or_else(|| panic!("no `{CLEAN_SHUTDOWN}` line:\n{}", stopped.output));
    assert_eq!(
        verdict + 1,
        stopped.stdout.len(),
        "`{CLEAN_SHUTDOWN}` is not the last line; something was written after the verdict, which \
         is what a flush after the verdict does (technical-spec §4.2, criterion 7):\n{}",
        stopped.output
    );
    let diagnostic = stopped
        .stdout
        .iter()
        .position(|line| is_export_diagnostic(line));
    assert!(
        diagnostic.is_some_and(|at| at < verdict),
        "no WARN or ERROR line from an `opentelemetry*` target, and no flush WARN, comes before \
         the verdict (stdout line {}). A collector that is down must show on stdout before the \
         process says it shut down (criterion 7, technical-spec §18 #7). The first such line is \
         stdout line {:?}:\n{}",
        verdict + 1,
        diagnostic.map(|at| at + 1),
        stopped.output
    );
}

/// Whether `line` is the SDK reporting a failed export, or the flush's own WARN.
fn is_export_diagnostic(line: &str) -> bool {
    let Ok(line) = serde_json::from_str::<Value>(line) else {
        return false;
    };
    let level = line["level"].as_str().unwrap_or_default();
    let target = line["target"].as_str().unwrap_or_default();
    let message = line["message"].as_str().unwrap_or_default();

    (matches!(level, "WARN" | "ERROR") && target.starts_with("opentelemetry"))
        || message.contains(FLUSH_WARN)
}

// === Row 6: the subcommands with export on (criterion 9) ======================

#[test]
fn with_export_on_migrate_status_against_the_test_database_exits_zero_without_a_panic() {
    // arrange
    let harness = Harness::new();
    let receiver = harness.receiver();
    let scratch = harness.scratch();
    let mut status = harness.command(&scratch, Some(&receiver.uri()));
    status.args(["migrate", "status"]);

    // act
    let output = run_to_completion(status);

    // assert
    assert!(
        output.status.success(),
        "`migrate status` with export on exited with {} (criterion 9):\n{}",
        output.status,
        printed(&output)
    );
    assert_no_panic(&output);
}

#[test]
fn with_export_on_migrate_status_against_an_unreachable_database_exits_non_zero_without_a_panic() {
    // arrange
    let harness = Harness::new();
    let receiver = harness.receiver();
    let scratch = harness.scratch();
    let mut status = harness.command(&scratch, Some(&receiver.uri()));
    status
        .env("APP__DATABASE__URL", UNREACHABLE_DATABASE)
        .args(["migrate", "status"]);

    // act
    let output = run_to_completion(status);

    // assert
    assert!(
        !output.status.success(),
        "`migrate status` against an unreachable database exited 0 (criterion 9):\n{}",
        printed(&output)
    );
    assert_no_panic(&output);
}

fn assert_no_panic(output: &Output) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("panicked at"),
        "the subcommand panicked with export on. Building or dropping the blocking client on a \
         runtime thread is technical-spec §18 #3's panic:\n{}",
        printed(output)
    );
}

// === Row 7: the endpoint precedence (§3.5, §18 #5) ============================

/// `observability.otlp_endpoint` names receiver A and `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` names
/// receiver B. A receives and B receives nothing. The README states this precedence, and this
/// test pins it.
#[test]
fn the_configured_endpoint_wins_over_otel_exporter_otlp_traces_endpoint() {
    // arrange
    let harness = Harness::new();
    let configured = harness.receiver();
    let from_variable = harness.receiver();
    let variable = [(
        "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
        format!("{}{TRACES_PATH}", from_variable.uri()),
    )];
    let scratch = harness.scratch();
    let server = harness.boot(&scratch, Some(&configured.uri()), &variable);

    // act
    let answer = harness.get(&server, PROBE_PATH);
    let stopped = server.stop();

    // assert
    assert_eq!(answer.status, 200, "GET {PROBE_PATH} was not served");
    stopped.assert_clean_shutdown("export on");
    let to_variable = harness.received(&from_variable);
    assert!(
        to_variable.is_empty(),
        "THE ENDPOINT PRECEDENCE HAS CHANGED. OTEL_EXPORTER_OTLP_TRACES_ENDPOINT now overrides \
         observability.otlp_endpoint: the receiver the variable named got {}. README.md's \
         `## Observability` section says the configured endpoint wins over every \
         OTEL_EXPORTER_OTLP_*ENDPOINT variable, and that statement is now false. Update it to \
         the observed precedence in the same change that caused this, most likely an \
         opentelemetry-otlp upgrade (technical-spec §3.5, §18 #5). Then update this test to pin \
         the new precedence",
        describe(&to_variable)
    );
    let to_configured = harness.received(&configured);
    assert!(
        to_configured
            .iter()
            .any(|export| contains(&export.body, &answer.request_id)),
        "the configured endpoint received no export carrying x-request-id {}, and the variable's \
         receiver received nothing either, so export did not happen at all. It got: {}\n{}",
        answer.request_id,
        describe(&to_configured),
        stopped.output
    );
}

// === Shared by rows 1–7 =======================================================

/// What every spawned-server test shares: a runtime for the receivers, the requests and the
/// admin connection; the connection that creates and drops schemas; and the request client.
struct Harness {
    runtime: Runtime,
    admin: DatabaseConnection,
    client: reqwest::Client,
}

impl Harness {
    fn new() -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a current-thread runtime builds with the features this crate enables");
        let admin = runtime.block_on(common::test_connection());
        runtime.block_on(drop_stale_schemas(&admin));

        Self {
            runtime,
            admin,
            client: http_client(None),
        }
    }

    /// A collector stand-in: 200 to every `POST /v1/traces`, with every request recorded.
    fn receiver(&self) -> MockServer {
        self.runtime.block_on(async {
            let receiver = MockServer::builder().start().await;
            Mock::given(method("POST"))
                .and(path(TRACES_PATH))
                .respond_with(ResponseTemplate::new(200))
                .mount(&receiver)
                .await;
            receiver
        })
    }

    /// Everything `receiver` has been sent, in arrival order.
    fn received(&self, receiver: &MockServer) -> Vec<Request> {
        self.runtime
            .block_on(receiver.received_requests())
            .expect("MockServer::builder() records requests by default")
    }

    /// A fresh schema, migrated by a `migrate up` child with export off, and its working
    /// directory.
    fn scratch(&self) -> Scratch<'_> {
        let scratch = Scratch::create(self);
        let mut migrate = self.command(&scratch, None);
        migrate.args(["migrate", "up"]);

        let output = run_to_completion(migrate);

        assert!(
            output.status.success(),
            "`migrate up` exited with {} against a fresh schema:\n{}",
            output.status,
            printed(&output)
        );
        let applied = scratch.applied_migrations();
        assert_eq!(
            applied,
            Migrator::migrations().len(),
            "`migrate up` exited 0, but {} records {applied} applied migrations. The child's \
             connection string did not land in its schema (common::url_into_schema):\n{}",
            scratch.schema,
            printed(&output)
        );
        scratch
    }

    /// The binary with `env_clear()`, run from the scratch directory, with cold_start's
    /// variables. `endpoint` sets `APP__OBSERVABILITY__OTLP_ENDPOINT`. `None` leaves the committed
    /// empty value, which is export off as production ships it.
    fn command(&self, scratch: &Scratch<'_>, endpoint: Option<&str>) -> Command {
        let mut command = Command::new(BINARY);
        command
            .current_dir(&scratch.dir)
            .env_clear()
            .env("RUN_ENV", "production")
            .env(
                "APP__DATABASE__URL",
                common::url_into_schema(&scratch.schema),
            )
            .env("APP__REDIS__URL", common::test_redis_url())
            .env("APP__AUTH__JWT_SECRET", common::TEST_JWT_SECRET)
            .env("APP__UPLOAD__DIRECTORY", scratch.dir.join("uploads"))
            .env("APP__SMTP__HOST", "localhost")
            .env("APP__SMTP__FROM_ADDRESS", "no-reply@example.com");
        if let Some(endpoint) = endpoint {
            command.env("APP__OBSERVABILITY__OTLP_ENDPOINT", endpoint);
        }

        command
    }

    /// Spawns the server on a free port with `extra` added to its environment. Returns once
    /// `/health` and then `/health/ready` have each answered 200.
    fn boot(
        &self,
        scratch: &Scratch<'_>,
        endpoint: Option<&str>,
        extra: &[(&str, String)],
    ) -> ServerChild {
        let port = free_port();
        let mut command = self.command(scratch, endpoint);
        command
            .env("APP__SERVER__HOST", "127.0.0.1")
            .env("APP__SERVER__PORT", port.to_string())
            .envs(extra.iter().map(|(name, value)| (name, value)));

        let mut server = ServerChild::spawn(command, port);
        self.wait_for_200(&mut server, "/health");
        self.wait_for_200(&mut server, "/health/ready");
        server
    }

    /// Polls `path` until it answers 200.
    ///
    /// # Panics
    /// Panics if the child exits first, or when [`HANG_GUARD`] passes. That is a guard against a
    /// hung run, not a start-up budget.
    fn wait_for_200(&self, server: &mut ServerChild, path: &str) {
        let url = server.url(path);
        let polling = Instant::now();

        loop {
            let answered = self
                .runtime
                .block_on(async { self.client.get(&url).send().await.map(|r| r.status()) });
            if matches!(answered, Ok(status) if status == reqwest::StatusCode::OK) {
                return;
            }
            if let Some(status) = server.exited() {
                panic!(
                    "the server exited with {status} before GET {path} answered 200. If it says \
                     the address is in use, another process took the port first, and rerunning \
                     is the fix:\n{}",
                    server.output()
                );
            }
            if polling.elapsed() >= HANG_GUARD {
                panic!(
                    "GET {url} has not answered 200 after {} s. This is a hang guard, not a \
                     budget (D69). Last answer: {answered:?}\n{}",
                    HANG_GUARD.as_secs(),
                    server.output()
                );
            }

            std::thread::sleep(PROBE_INTERVAL);
        }
    }

    fn get(&self, server: &ServerChild, path: &str) -> Answer {
        self.send(self.client.get(server.url(path)))
    }

    /// Sends one request and keeps what the tests read from its response. `send()` is called
    /// inside the runtime, because reqwest starts the timeout's timer when the future is built.
    fn send(&self, request: reqwest::RequestBuilder) -> Answer {
        let response = self
            .runtime
            .block_on(async move { request.send().await })
            .unwrap_or_else(|error| panic!("the request was not answered: {error}"));
        let request_id = response
            .headers()
            .get("x-request-id")
            .and_then(|id| id.to_str().ok())
            .unwrap_or_else(|| panic!("the response carries no x-request-id: {response:?}"))
            .to_owned();

        Answer {
            status: response.status(),
            request_id,
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        // Closed inside the runtime that opened it, not dropped after it.
        let _ = self.runtime.block_on(self.admin.close_by_ref());
    }
}

/// The request client: no proxy and no pooling, as in cold_start, with an optional source
/// address.
fn http_client(source: Option<IpAddr>) -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .pool_max_idle_per_host(0)
        .timeout(REQUEST_TIMEOUT)
        .local_address(source)
        .build()
        .expect("reqwest builds a client in a synchronous test")
}

/// One response, reduced to what the tests read.
struct Answer {
    status: reqwest::StatusCode,
    request_id: String,
}

/// A child run to completion: `migrate up`, or row 6's `migrate status`.
fn run_to_completion(mut command: Command) -> Output {
    command
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|error| panic!("could not start {BINARY}: {error}"))
}

fn printed(output: &Output) -> String {
    format!(
        "--- stdout ---\n{}--- stderr ---\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Whether `haystack` contains `needle`'s bytes.
fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

fn content_type(request: &Request) -> Option<&str> {
    request
        .headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
}

/// A receiver's requests, one per line, for a failure message.
fn describe(requests: &[Request]) -> String {
    if requests.is_empty() {
        return "nothing".to_owned();
    }

    requests
        .iter()
        .map(|request| {
            format!(
                "\n  {} {} ({:?}, {} bytes)",
                request.method,
                request.url.path(),
                content_type(request),
                request.body.len()
            )
        })
        .collect()
}

/// Sends SIGTERM with the host's `kill` utility (cold_start's reason: D82).
fn send_sigterm(pid: u32) {
    let pid = pid.to_string();
    match Command::new("kill").args(["-TERM", &pid]).status() {
        Ok(status) if status.success() => {}
        Ok(status) => panic!("`kill -TERM {pid}` exited with {status}"),
        Err(error) => panic!("the `kill` utility could not be run ({error}); see cold_start's Q6"),
    }
}

/// A port nobody was listening on a moment ago.
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .unwrap_or_else(|error| panic!("could not bind 127.0.0.1:0: {error}"))
        .port()
}

// === The server child =========================================================

/// Bytes a drain thread has read from one of the child's pipes.
type Captured = Arc<Mutex<Vec<u8>>>;

/// The spawned server with both pipes drained on threads. Its `Drop` kills and reaps the child
/// if it is still running, so a panic leaves no server behind.
struct ServerChild {
    child: Child,
    port: u16,
    stdout: Captured,
    stderr: Captured,
    drains: Vec<JoinHandle<()>>,
}

impl ServerChild {
    fn spawn(mut command: Command, port: u16) -> Self {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = command
            .spawn()
            .unwrap_or_else(|error| panic!("could not start {BINARY}: {error}"));

        // Guarded from here on: nothing below can leave an orphan.
        let mut server = Self {
            child,
            port,
            stdout: Captured::default(),
            stderr: Captured::default(),
            drains: Vec::with_capacity(2),
        };
        let stdout = server.child.stdout.take().expect("stdout was piped");
        let stderr = server.child.stderr.take().expect("stderr was piped");
        server
            .drains
            .push(drain(stdout, Arc::clone(&server.stdout)));
        server
            .drains
            .push(drain(stderr, Arc::clone(&server.stderr)));

        server
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn exited(&mut self) -> Option<ExitStatus> {
        self.child
            .try_wait()
            .unwrap_or_else(|error| panic!("could not ask whether the server exited: {error}"))
    }

    /// SIGTERM, then wait for the exit and for both pipes to reach EOF.
    ///
    /// # Panics
    /// Panics with "did not exit" when [`HANG_GUARD`] passes after the signal. That is a hang
    /// guard, not a termination budget. `Drop` then kills the child.
    fn stop(mut self) -> Stopped {
        send_sigterm(self.child.id());
        let signalled = Instant::now();
        let status = loop {
            if let Some(status) = self.exited() {
                break status;
            }
            if signalled.elapsed() >= HANG_GUARD {
                panic!(
                    "did not exit: the server was still running {} s after SIGTERM. This is a \
                     hang guard, not a budget (D69):\n{}",
                    HANG_GUARD.as_secs(),
                    self.output()
                );
            }
            std::thread::sleep(EXIT_POLL_INTERVAL);
        };
        // Each drain ends at EOF, which arrives once the child's pipes close.
        for drain in self.drains.drain(..) {
            let _ = drain.join();
        }

        Stopped {
            status,
            stdout: lossy(&self.stdout)
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(str::to_owned)
                .collect(),
            output: self.output(),
        }
    }

    fn output(&self) -> String {
        format!(
            "--- stdout ---\n{}--- stderr ---\n{}",
            lossy(&self.stdout),
            lossy(&self.stderr)
        )
    }
}

impl Drop for ServerChild {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// A server that has exited, with everything it wrote.
struct Stopped {
    status: ExitStatus,
    /// Every non-empty stdout line, in order.
    stdout: Vec<String>,
    /// stdout and stderr, for a failure message.
    output: String,
}

impl Stopped {
    /// Exit 0, and the verdict as the last line.
    fn assert_clean_shutdown(&self, run: &str) {
        assert!(
            self.status.success(),
            "with {run}, the server exited with {} on SIGTERM rather than 0:\n{}",
            self.status,
            self.output
        );
        let last = self.stdout.last().map_or("", String::as_str);
        assert!(
            last.contains(CLEAN_SHUTDOWN),
            "with {run}, the last stdout line is not `{CLEAN_SHUTDOWN}`: {last:?}\n{}",
            self.output
        );
    }

    /// The access line of the request with this id, parsed.
    fn access_line(&self, request_id: &str) -> Option<Value> {
        self.stdout
            .iter()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|line| {
                line["target"] == ACCESS_TARGET && line["span"]["request_id"] == request_id
            })
    }
}

/// Reads `pipe` to EOF on its own thread, appending every chunk to `into`.
fn drain(mut pipe: impl Read + Send + 'static, into: Captured) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut chunk = [0_u8; 8192];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => into
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .extend_from_slice(&chunk[..read]),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    })
}

fn lossy(captured: &Captured) -> String {
    String::from_utf8_lossy(&captured.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
}

// === One test's schema and working directory ==================================

/// Tells apart the scratches of tests running at once in this process.
static NEXT_SCRATCH: AtomicUsize = AtomicUsize::new(0);

/// One schema and its working directory. `Drop` removes both, best effort. Every test declares
/// its [`ServerChild`] after this, so the server is dropped before its schema.
struct Scratch<'a> {
    harness: &'a Harness,
    schema: String,
    dir: PathBuf,
}

impl<'a> Scratch<'a> {
    /// Creates the schema, then the directory holding copies of the two committed layers and an
    /// empty `.env`, which stops dotenvy before it reaches the developer's.
    fn create(harness: &'a Harness) -> Self {
        let pid = std::process::id();
        let run = NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed);
        // Digits, underscores and the prefix only, so interpolating it below is safe.
        let schema = format!("{SCHEMA_PREFIX}{}_{pid}_{run}", epoch_secs());
        let dir = Path::new(SCRATCH_ROOT).join(format!("{pid}-{run}"));
        // Guarded from here on, so a failure below is still cleaned up.
        let scratch = Self {
            harness,
            schema,
            dir,
        };

        harness
            .runtime
            .block_on(
                harness
                    .admin
                    .execute_unprepared(&format!("CREATE SCHEMA \"{}\"", scratch.schema)),
            )
            .unwrap_or_else(|error| panic!("could not create {}: {error}", scratch.schema));

        // A leftover from a killed run with the same pid would carry its uploads into this one.
        if scratch.dir.exists() {
            fs::remove_dir_all(&scratch.dir).unwrap_or_else(|error| {
                panic!("could not clear {}: {error}", scratch.dir.display())
            });
        }
        let config = scratch.dir.join("config");
        fs::create_dir_all(&config)
            .unwrap_or_else(|error| panic!("could not create {}: {error}", config.display()));
        for (committed, name) in [
            (COMMITTED_DEFAULTS, "default.toml"),
            (COMMITTED_PRODUCTION, "production.toml"),
        ] {
            fs::copy(committed, config.join(name))
                .unwrap_or_else(|error| panic!("could not copy {committed}: {error}"));
        }
        fs::write(scratch.dir.join(".env"), "").unwrap_or_else(|error| {
            panic!("could not write {}/.env: {error}", scratch.dir.display())
        });

        scratch
    }

    /// How many migrations this schema records as applied.
    fn applied_migrations(&self) -> usize {
        let statement = Statement::from_string(
            DatabaseBackend::Postgres,
            format!(
                "SELECT count(*) AS applied FROM \"{}\".\"seaql_migrations\"",
                self.schema
            ),
        );
        let row = self
            .harness
            .runtime
            .block_on(self.harness.admin.query_one_raw(statement))
            .unwrap_or_else(|error| {
                panic!(
                    "{} has no readable seaql_migrations after `migrate up` exited 0: {error}",
                    self.schema
                )
            })
            .expect("count(*) always returns a row");
        let applied = i64::try_get(&row, "", "applied").expect("count(*) is a bigint");

        usize::try_from(applied).expect("a count is never negative")
    }
}

impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        let _ = self
            .harness
            .runtime
            .block_on(self.harness.admin.execute_unprepared(&format!(
                "DROP SCHEMA IF EXISTS \"{}\" CASCADE",
                self.schema
            )));
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Drops leftover `test_telemetry_export_…` schemas older than [`STALE_SCHEMA_SECS`], left by a
/// test process killed before any `Drop` ran. `\_` because an unescaped `_` in `LIKE` matches
/// any character.
async fn drop_stale_schemas(conn: &DatabaseConnection) {
    let listing = Statement::from_string(
        DatabaseBackend::Postgres,
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_telemetry\_export\_%'",
    );
    let Ok(rows) = conn.query_all_raw(listing).await else {
        return;
    };

    let now = epoch_secs();
    for row in rows {
        let Ok(name) = row.try_get::<String>("", "nspname") else {
            continue;
        };
        // This name came back from the database, so check it before interpolating it.
        if name.contains('"') {
            continue;
        }
        let created = name
            .strip_prefix(SCHEMA_PREFIX)
            .and_then(|rest| rest.split('_').next())
            .and_then(|secs| secs.parse::<u64>().ok())
            .unwrap_or(0);
        if now.saturating_sub(created) < STALE_SCHEMA_SECS {
            continue;
        }

        let _ = conn
            .execute_unprepared(&format!("DROP SCHEMA \"{name}\" CASCADE"))
            .await;
    }
}

fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

// === Row 8: the census (criterion 10) =========================================

/// The tree the census reads: every `*.rs` under `src/`, resolved at compile time and read at
/// run time, as `tests/sms.rs`'s census is. It needs the source tree beside the test binary,
/// which `cargo test` and CI both have.
const PRODUCTION_SRC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src");

/// The attribute that marks the item below it as test code. It is matched literally, as
/// `tests/sms.rs` matches it. Any other spelling is scanned as production, which fails closed.
const CFG_TEST: &str = "#[cfg(test)]";

/// **No production line under `src/` names `reqwest`'s blocking client.**
///
/// Feature unification enables `reqwest/blocking` for this whole crate, because the OTLP
/// exporter's client needs it. The type system therefore no longer keeps it out of handlers,
/// where a blocking call would stall a runtime worker. This census does (technical-spec §18,
/// criterion 10).
///
/// A line names the client when it contains:
/// - a path segment `blocking` joined to `::` on either side, as in `reqwest::blocking`,
///   `blocking::Client` or `r::blocking as b`;
/// - or the identifier `blocking` inside a `use reqwest::{ … }` group, over as many lines as the
///   group takes.
///
/// `tokio::task::spawn_blocking` is neither. Comments, `#[cfg(test)]` items, and modules declared
/// `#[cfg(test)] mod name;` are skipped, as in `tests/sms.rs`. A second check makes sure the
/// census sees at least one production `reqwest::` line, so a scan of the wrong tree cannot pass.
///
/// # If you are reading this because it failed
///
/// Use `reqwest::Client`, the async one, on the runtime. If the code runs outside the runtime by
/// design, as the SDK's export thread does, that code belongs to a dependency and not to `src/`.
/// A different crate's module that happens to be called `blocking` also fails here. That is a
/// false positive, and the fix is an exception in this test with the reason written beside it.
///
/// # What it cannot see
///
/// - **A caller outside `src/`**: a build script, another crate, a binary elsewhere. `src/` is
///   all the production code today. That is a fact about the layout, and nothing enforces it.
/// - **A name that is assembled rather than written.** A macro that pastes the path together, or
///   a group through an alias (`use reqwest as r;` then `use r::{blocking};`), passes. The alias
///   followed by `r::blocking::Client` is caught.
/// - **A glob.** After `use reqwest::*;`, `blocking::get(url)` is caught by its `blocking::`,
///   but a `use` of the glob alone is not.
/// - **Production code that the `#[cfg(test)]` skip swallows.** The skip reads layout, not Rust,
///   exactly as `tests/sms.rs` explains. `cargo fmt --check` is what makes the layout reliable,
///   and the skip panics rather than guesses when an item never ends.
/// - **Noise, which fails closed**: a string literal or a trailing `//` comment that spells the
///   path is flagged, and so is a block comment `/* … */`.
#[test]
fn no_production_source_names_the_blocking_reqwest_client() {
    // act
    let census = blocking_client_census();

    // assert
    assert!(
        census.reqwest_lines > 0,
        "the census found no production line naming `reqwest::` under {PRODUCTION_SRC}, but \
         src/core/settings/config.rs and src/utilities/logging/telemetry.rs both use reqwest::Url. The scan is reading the wrong \
         tree or skipping what it should read, so its silence below would prove nothing"
    );
    assert!(
        census.hits.is_empty(),
        "production code names reqwest's blocking client (criterion 10). A blocking call on a \
         runtime worker stalls every request that worker holds. Use the async reqwest::Client, \
         and read this test's doc before changing it:\n  {}",
        census.hits.join("\n  ")
    );
}

/// What the census found.
struct Census {
    /// `file:line: text`, one for each line that names the blocking client.
    hits: Vec<String>,
    /// How many production lines name `reqwest::` at all. This is the self-check.
    reqwest_lines: usize,
}

/// Reads every production source under [`PRODUCTION_SRC`], with the three exclusions
/// `tests/sms.rs` makes: `//` lines, `#[cfg(test)]` items, and files that belong to a module
/// declared `#[cfg(test)] mod name;`.
fn blocking_client_census() -> Census {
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
    let mut production: Vec<(&PathBuf, Vec<(usize, &str)>)> = Vec::new();
    for (path, source) in &sources {
        let text = production_text(path, source);
        let directory = path.parent().unwrap_or(root);
        test_only.extend(
            text.test_only_modules
                .iter()
                .map(|name| directory.join(name)),
        );
        production.push((path, text.lines));
    }

    let mut census = Census {
        hits: Vec::new(),
        reqwest_lines: 0,
    };
    for (path, lines) in production {
        if is_test_only(path, &test_only) {
            continue;
        }

        let file = relative_to_manifest(path);
        census.reqwest_lines += lines
            .iter()
            .filter(|(_, line)| line.contains("reqwest::"))
            .count();
        census.hits.extend(
            blocking_client_lines(&lines)
                .into_iter()
                .map(|(number, line)| format!("{file}:{number}: {}", line.trim())),
        );
    }

    census
}

/// The lines among `lines` that name the blocking client, by the two rules in
/// [`no_production_source_names_the_blocking_reqwest_client`]'s doc.
fn blocking_client_lines<'a>(lines: &[(usize, &'a str)]) -> Vec<(usize, &'a str)> {
    let mut hits = Vec::new();
    // Above zero while inside a `reqwest::{ … }` group that has not closed yet.
    let mut group_depth = 0_i64;

    for &(number, line) in lines {
        let in_group = if group_depth > 0 {
            Some(line)
        } else {
            line.find("reqwest::{")
                .map(|at| &line[at + "reqwest::".len()..])
        };
        if let Some(part) = in_group {
            group_depth += brace_balance(part);
        }

        let grouped = in_group.is_some_and(|part| names_identifier(part, "blocking"));
        if grouped || names_a_blocking_path_segment(line) {
            hits.push((number, line));
        }
    }

    hits
}

/// Whether `line` has a path segment `blocking` joined to `::` on either side.
fn names_a_blocking_path_segment(line: &str) -> bool {
    let bytes = line.as_bytes();

    line.match_indices("blocking").any(|(at, word)| {
        let before = at.checked_sub(1).map(|previous| bytes[previous]);
        let after = bytes.get(at + word.len()).copied();
        let whole =
            !before.is_some_and(is_identifier_byte) && !after.is_some_and(is_identifier_byte);

        whole && (line[..at].ends_with("::") || line[at + word.len()..].starts_with("::"))
    })
}

/// Whether `text` contains `word` as a whole identifier.
fn names_identifier(text: &str, word: &str) -> bool {
    let bytes = text.as_bytes();

    text.match_indices(word).any(|(at, _)| {
        let before = at.checked_sub(1).map(|previous| bytes[previous]);
        let after = bytes.get(at + word.len()).copied();

        !before.is_some_and(is_identifier_byte) && !after.is_some_and(is_identifier_byte)
    })
}

/// `{` minus `}` in `text`.
fn brace_balance(text: &str) -> i64 {
    text.bytes().fold(0, |balance, byte| match byte {
        b'{' => balance + 1,
        b'}' => balance - 1,
        _ => balance,
    })
}

fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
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

/// A path relative to the manifest directory, as a failure prints it.
fn relative_to_manifest(path: &Path) -> String {
    path.strip_prefix(env!("CARGO_MANIFEST_DIR"))
        .unwrap_or(path)
        .display()
        .to_string()
}

/// One source file, reduced to the lines that ship.
struct ProductionText<'a> {
    /// Every line outside a `//` comment and outside a [`CFG_TEST`] item, with its 1-based
    /// line number.
    lines: Vec<(usize, &'a str)>,

    /// The modules this file declares as `#[cfg(test)] mod name;`.
    test_only_modules: Vec<&'a str>,
}

/// `tests/sms.rs`'s `production_text`, with line numbers kept. That file's doc explains why the
/// skip goes by indentation rather than by counting braces.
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
            kept.push((index + 1, line));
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
        "{}: the `{CFG_TEST}` item at line {} never ends, because nothing below it is a `}}` at \
         its own indentation. This scanner reads layout, and `cargo fmt --check` is what makes \
         layout reliable",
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

/// Every shape the census has to tell apart, one per line. The line numbers in the test below
/// are this string's.
const SCANNER_FIXTURE: &str = "//! A module doc naming reqwest::blocking in prose.\n\
                               use reqwest::{Client, Url};\n\
                               use reqwest::blocking;\n\
                               let client = blocking::Client::new();\n\
                               tokio::task::spawn_blocking(move || work());\n\
                               let pool = my_blocking::Pool::new();\n\
                               use reqwest::{\n\
                               Client,\n\
                               blocking,\n\
                               };\n\
                               let url = reqwest::Url::parse(raw);\n\
                               use reqwest as r; let aliased = r::blocking::Client::new();\n\
                               #[cfg(test)]\n\
                               mod slow_tests;\n\
                               #[cfg(test)]\n\
                               mod tests {\n\
                               use reqwest::blocking::Client;\n\
                               }\n";

#[test]
fn the_census_scanner_flags_each_spelling_of_the_blocking_client_and_nothing_else() {
    // arrange
    let production = production_text(Path::new("fixture.rs"), SCANNER_FIXTURE);

    // act
    let hits = blocking_client_lines(&production.lines);

    // assert
    assert_eq!(
        hits,
        vec![
            (3, "use reqwest::blocking;"),
            (4, "let client = blocking::Client::new();"),
            (9, "blocking,"),
            (
                12,
                "use reqwest as r; let aliased = r::blocking::Client::new();"
            ),
        ],
        "the census flags the qualified path, a bare `blocking::` use-site, `blocking` inside a \
         multi-line `use reqwest::{{…}}` group and a path through an alias. It passes the doc \
         comment, a group without `blocking`, `spawn_blocking`, `my_blocking::`, and the test \
         module"
    );
}

#[test]
fn the_census_scanner_reports_a_cfg_test_module_declaration_as_test_only() {
    // act
    let production = production_text(Path::new("fixture.rs"), SCANNER_FIXTURE);

    // assert
    assert_eq!(
        production.test_only_modules,
        vec!["slow_tests"],
        "a module declared under `#[cfg(test)]` is a whole file of test code, and the census has \
         to drop the file as well as the declaration"
    );
}
