use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::Utc;
use sea_orm::{DatabaseBackend, DatabaseConnection, MockDatabase};
use tower::ServiceExt;

use super::*;
use crate::core::entities::user;
use crate::core::notifications::sms::MockISmsSender;
use crate::core::services::general::auth::MockIAuthService;
use crate::core::services::general::localization::MockILocalizationService;
use crate::core::services::general::rate_limit::MockIRateLimiter;
use crate::core::services::general::reference_data::MockIReferenceDataService;
use crate::core::services::general::upload::{MockIUploadService, StoredUpload};
use crate::core::services::general::user::MockIUserService;
use crate::core::settings::config::{
    AuthSettings, CorsSettings, DatabaseSettings, DocsSettings, Environment, LogFormat,
    ObservabilitySettings, RateLimitSettings, RealtimeSettings, RedisSettings, ServerSettings,
    SmsSettings, SmtpSettings, SmtpTls, UploadSettings, WorkerSettings,
};
use crate::core::upload_filename::UploadFilename;
use crate::core::utilities::realtime::MockIRealtimePush;

/// A test-only HS256 key, long enough to clear the 32-byte floor `validate_auth` applies.
/// Named as a bare constant so the pre-commit secret scanner stays quiet.
const TEST_JWT_SECRET: &str = "app-rs-test-only-hs256-key-0123456789abcdef";

/// The multipart boundary the upload requests below are built with.
const BOUNDARY: &str = "----boundarybeef";

/// One complete, inert [`Settings`], with the **two body caps deliberately far apart**.
fn a_settings() -> Settings {
    Settings {
        env: Environment::Development,
        server: ServerSettings {
            host: "127.0.0.1".parse().expect("a valid address"),
            port: 8080,
            request_timeout_secs: 30,
            max_body_bytes: 512,
            trusted_proxies: Vec::new(),
        },
        database: DatabaseSettings {
            url: "unused-by-mock-database".to_owned(),
            max_connections: 1,
            min_connections: 1,
            connect_timeout_secs: 1,
            acquire_timeout_secs: 1,
            statement_timeout_secs: 1,
            idle_timeout_secs: 1,
            max_lifetime_secs: 1,
            statement_logging: false,
        },
        observability: ObservabilitySettings {
            log_level: "info".to_owned(),
            log_format: LogFormat::Pretty,
            otlp_endpoint: String::new(),
        },
        cors: CorsSettings {
            allowed_origins: vec!["http://localhost:4200".to_owned()],
        },
        redis: RedisSettings {
            url: "redis://127.0.0.1:6379".to_owned(),
            connect_timeout_secs: 1,
        },
        smtp: SmtpSettings {
            host: "localhost".to_owned(),
            port: 1025,
            username: String::new(),
            password: String::new(),
            from_address: "no-reply@example.com".to_owned(),
            from_name: "rust-backend".to_owned(),
            tls: SmtpTls::None,
        },
        sms: SmsSettings {
            base_url: "https://sms-provider.invalid".to_owned(),
            account_sid: "placeholder-account-sid".to_owned(),
            auth_token: String::new(),
            from_number: "+15550100".to_owned(),
            timeout_secs: 10,
        },
        upload: UploadSettings {
            enabled: true,
            directory: "./uploads".to_owned(),
            max_bytes: 3 * 1024 * 1024,
        },
        auth: AuthSettings {
            jwt_secret: TEST_JWT_SECRET.to_owned(),
            jwt_issuer: "rust-backend".to_owned(),
            jwt_audience: "rust-backend-spa".to_owned(),
            access_ttl_secs: 900,
            refresh_ttl_secs: 2_592_000,
            argon2_memory_kib: 19_456,
            argon2_iterations: 2,
            argon2_parallelism: 1,
            rate_per_account_max_attempts: 5,
            rate_per_account_window_secs: 900,
            rate_per_source_max_attempts: 20,
            rate_per_source_window_secs: 900,
            otp_ttl_secs: 900,
            otp_max_attempts: 5,
            rate_per_recipient_max_attempts: 3,
            rate_per_recipient_window_secs: 3_600,
            password_reset_min_duration_ms: 250,
            backoff_source_failure_threshold: 10,
            backoff_source_failure_window_secs: 900,
            backoff_account_failure_threshold: 5,
            backoff_account_failure_window_secs: 900,
            backoff_base_secs: 300,
            backoff_max_secs: 3_600,
            backoff_generation_ttl_secs: 86_400,
        },
        realtime: RealtimeSettings {
            heartbeat_interval_secs: 30,
            max_connections_per_user: 8,
            shutdown_grace_secs: 5,
        },
        worker: WorkerSettings {
            poll_interval_secs: 5,
            send_timeout_secs: 30,
            lease_secs: 120,
            max_attempts: 31,
            retry_base_secs: 30,
            retry_max_secs: 3_600,
            sweep_enabled: true,
            sweep_interval_secs: 3_600,
            retention_days: 30,
            shutdown_grace_secs: 5,
        },
        rate_limit: RateLimitSettings {
            public_read_max_requests: 600,
            public_read_window_secs: 60,
        },
        docs: DocsSettings { enabled: true },
    }
}

/// The live account `require_authenticated` reads back before letting a request through.
fn a_live_account() -> user::Model {
    user::Model {
        user_id: 7,
        email: "someone@example.com".to_owned(),
        password_hash: "not-a-hash".to_owned(),
        full_name: "Someone".to_owned(),
        user_type: UserRole::User,
        last_login: None,
        created_on: Utc::now(),
        created_by: "7".to_owned(),
        updated_on: None,
        updated_by: None,
        is_deleted: false,
        deleted_on: None,
        session_version: 0,
    }
}

/// A whole [`AppState`] over mocks: no Postgres, no Redis, and eight mocked handles.
async fn a_state(
    settings: Settings,
    connection: DatabaseConnection,
    uploads: MockIUploadService,
) -> AppState {
    let settings = Arc::new(settings);
    let cache = RedisHandle::connect(&settings.redis)
        .await
        .expect("the tolerant connect returns Ok with no server listening");
    let registry = Arc::new(ConnectionRegistry::new(&settings.realtime));

    AppState {
        settings,
        db: RepositoryFactory::new(connection),
        cache,
        auth: Arc::new(MockIAuthService::new()),
        users: Arc::new(MockIUserService::new()),
        limiter: Arc::new(MockIRateLimiter::new()),
        localization: Arc::new(MockILocalizationService::new()),
        reference_data: Arc::new(MockIReferenceDataService::new()),
        uploads: Arc::new(uploads),
        sms: Arc::new(MockISmsSender::new()),
        realtime: Arc::new(MockIRealtimePush::new()),
        registry,
        shutdown: Arc::new(watch::channel(false).0),
        socket_drain: mpsc::channel(1).0,
    }
}

/// A connection that never answers a query, for the requests that are refused before one.
fn no_queries() -> DatabaseConnection {
    MockDatabase::new(DatabaseBackend::Postgres).into_connection()
}

/// The peer address the public-read assertions below arrive from.
fn a_peer() -> SocketAddr {
    SocketAddr::from(([203, 0, 113, 7], 54_321))
}

/// Install [`a_peer`] in a request's extensions, the way every router-tier suite that drives
/// these routes does by hand.
fn from_a_peer(mut request: Request<Body>) -> Request<Body> {
    request.extensions_mut().insert(ConnectInfo(a_peer()));
    request
}

/// [`a_state`] with a prepared rate limiter in place of the bare mock.
async fn a_state_limited_by(limiter: MockIRateLimiter, connection: DatabaseConnection) -> AppState {
    let base = a_state(a_settings(), connection, MockIUploadService::new()).await;

    AppState {
        limiter: Arc::new(limiter),
        ..base
    }
}

/// A limiter that answers every public-read charge the same way, and expects nothing else.
fn a_limiter_that_admits(admits: bool) -> MockIRateLimiter {
    let mut limiter = MockIRateLimiter::new();
    limiter
        .expect_admits_public_read()
        .times(1)
        .returning(move |_ip| admits);
    limiter
}

/// A connection that answers `require_authenticated`'s liveness read with one live account.
fn one_live_account() -> DatabaseConnection {
    MockDatabase::new(DatabaseBackend::Postgres)
        .append_query_results([vec![a_live_account()]])
        .into_connection()
}

/// A bearer for account 7, signed with the same key the router verifies against.
fn a_bearer(settings: &Settings) -> String {
    let token = crate::web::extensions::jwt::sign(
        7,
        UserRole::User,
        0,
        settings.auth.jwt_secret.as_bytes(),
        &settings.auth.jwt_issuer,
        &settings.auth.jwt_audience,
        chrono::Duration::seconds(
            i64::try_from(settings.auth.access_ttl_secs).expect("the fixture TTL fits an i64"),
        ),
    )
    .expect("the fixture token signs");

    format!("Bearer {token}")
}

/// One `multipart/form-data` body carrying a single `file` part of `size` bytes.
fn a_multipart_body(size: usize) -> Vec<u8> {
    let mut file = b"%PDF".to_vec();
    file.resize(size, b'0');

    let mut body = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; \
         filename=\"report.pdf\"\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(&file);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    body
}

/// The response to one request against a freshly built router.
async fn answer(state: AppState, request: Request<Body>) -> (StatusCode, String, String) {
    let router = build(state).expect("the fixture router builds");
    let response = router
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
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the response body is finite");

    (
        status,
        content_type,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

/// One request against an **already built** router, with the response left whole.
async fn raw_answer(router: &Router, request: Request<Body>) -> Response {
    router
        .clone()
        .oneshot(request)
        .await
        .expect("the router answers every request")
}

/// A `GET` at `path`, carrying [`a_peer`] so the public-read layer has a source to charge.
fn a_get(path: &str) -> Request<Body> {
    from_a_peer(
        Request::builder()
            .method("GET")
            .uri(path)
            .body(Body::empty())
            .expect("the fixture request is well formed"),
    )
}

/// The status, the content type, whether a cookie was set, and the exact bytes.
async fn parts(response: Response) -> (StatusCode, String, bool, Vec<u8>) {
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let sets_a_cookie = response.headers().contains_key(header::SET_COOKIE);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the response body is finite");

    (status, content_type, sets_a_cookie, bytes.to_vec())
}

#[tokio::test]
async fn an_oversized_body_on_a_public_route_is_the_error_envelope_and_not_a_bare_413() {
    let settings = a_settings();
    let over_the_cap = settings.server.max_body_bytes + 1;
    let state = a_state(settings, no_queries(), MockIUploadService::new()).await;

    let request = Request::builder()
        .method("POST")
        .uri("/api/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CONTENT_LENGTH, over_the_cap)
        .body(Body::from(vec![b'x'; over_the_cap]))
        .expect("the fixture request is well formed");

    let (status, content_type, body) = answer(state, request).await;

    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(
        content_type.starts_with("application/json"),
        "the refusal was not enveloped: {content_type} / {body}"
    );
    assert!(body.contains("PAYLOAD_TOO_LARGE"), "{body}");
    assert!(
        !body.contains("length limit exceeded"),
        "the layer's own body reached the client: {body}"
    );
}

#[tokio::test]
async fn the_upload_route_is_bounded_by_the_configured_upload_cap_and_not_the_global_one() {
    let settings = a_settings();
    let over_the_global_cap = settings.server.max_body_bytes + 1;
    let over_the_upload_cap = settings.upload.max_bytes + 1;
    assert!(
        over_the_global_cap < settings.upload.max_bytes,
        "the fixture's two caps have to be far enough apart for this to mean anything"
    );

    let request = Request::builder()
        .method("POST")
        .uri("/api/uploads")
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, over_the_global_cap)
        .body(Body::from(vec![b'x'; over_the_global_cap]))
        .expect("the fixture request is well formed");
    let state = a_state(a_settings(), no_queries(), MockIUploadService::new()).await;

    let (status, _, body) = answer(state, request).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a body over the *global* cap was refused on the upload route: {body}"
    );

    let request = Request::builder()
        .method("POST")
        .uri("/api/uploads")
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, over_the_upload_cap)
        .body(Body::from(vec![b'x'; over_the_upload_cap]))
        .expect("the fixture request is well formed");
    let state = a_state(a_settings(), no_queries(), MockIUploadService::new()).await;

    let (status, content_type, body) = answer(state, request).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(
        content_type.starts_with("application/json") && body.contains("PAYLOAD_TOO_LARGE"),
        "the upload cap's refusal was not enveloped: {content_type} / {body}"
    );
}

#[tokio::test]
async fn the_multipart_extractor_uses_the_configured_cap_and_not_axums_two_mib_default() {
    let settings = a_settings();
    let over_axums_default = 2 * 1024 * 1024 + 1;
    assert!(
        over_axums_default < settings.upload.max_bytes,
        "the fixture cap has to sit above axum's default for this to mean anything"
    );
    let authorization = a_bearer(&settings);

    let mut uploads = MockIUploadService::new();
    uploads
        .expect_store()
        .times(1)
        .returning(|_actor, _filename, _bytes| {
            Ok(StoredUpload {
                id: 1,
                filename: UploadFilename::parse("report.pdf").expect("the label parses"),
                content_type: "application/pdf".to_owned(),
                byte_size: 4,
                created_on: Utc::now(),
            })
        });

    let request = Request::builder()
        .method("POST")
        .uri("/api/uploads")
        .header(header::AUTHORIZATION, authorization)
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(a_multipart_body(over_axums_default)))
        .expect("the fixture request is well formed");

    let (status, _, body) = answer(
        a_state(settings, one_live_account(), uploads).await,
        request,
    )
    .await;

    assert_eq!(
        status,
        StatusCode::CREATED,
        "a body under the configured upload cap was refused: {body}"
    );
}

#[tokio::test]
async fn the_socket_surface_merges_without_displacing_the_shared_fallback() {
    let state = a_state(a_settings(), no_queries(), MockIUploadService::new()).await;
    let request = Request::builder()
        .method("GET")
        .uri("/no/such/path")
        .body(Body::empty())
        .expect("the fixture request is well formed");

    let (status, content_type, body) = answer(state, request).await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(
        content_type.starts_with("application/json"),
        "the shared fallback was displaced by the socket surface's default one: \
         {content_type} / {body}"
    );
    assert!(body.contains("NOT_FOUND"), "{body}");

    let state = a_state(a_settings(), no_queries(), MockIUploadService::new()).await;
    let request = Request::builder()
        .method("GET")
        .uri("/ws")
        .body(Body::empty())
        .expect("the fixture request is well formed");

    let (status, _, body) = answer(state, request).await;

    assert_ne!(
        status,
        StatusCode::NOT_FOUND,
        "/ws is not mounted: it left the public sub-router and never arrived: {body}"
    );
    assert!(status.is_client_error(), "{status}: {body}");
}

#[tokio::test]
async fn a_body_within_every_cap_is_not_touched_by_the_mapping_layer() {
    let state = a_state(a_settings(), no_queries(), MockIUploadService::new()).await;

    let request = Request::builder()
        .method("GET")
        .uri("/api/users/me")
        .body(Body::empty())
        .expect("the fixture request is well formed");

    let (status, content_type, body) = answer(state, request).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(content_type.starts_with("application/json"), "{body}");
    assert!(body.contains("UNAUTHENTICATED"), "{body}");
}

#[tokio::test]
async fn an_over_budget_source_is_refused_on_all_three_reads_before_the_handler_runs() {
    for path in [
        "/api/languages",
        "/api/resources/en",
        "/api/lookups/country",
    ] {
        let state = a_state_limited_by(a_limiter_that_admits(false), no_queries()).await;
        let request = from_a_peer(
            Request::builder()
                .method("GET")
                .uri(path)
                .body(Body::empty())
                .expect("the fixture request is well formed"),
        );

        let (status, content_type, body) = answer(state, request).await;

        assert_eq!(
            status,
            StatusCode::TOO_MANY_REQUESTS,
            "{path} was not refused: {body}"
        );
        assert!(
            content_type.starts_with("application/json"),
            "{path}: the refusal was not enveloped: {content_type} / {body}"
        );
        assert!(body.contains("RATE_LIMITED"), "{path}: {body}");
    }
}

#[tokio::test]
async fn an_admitted_read_reaches_its_handler() {
    let mut localization = MockILocalizationService::new();
    localization
        .expect_languages()
        .times(1)
        .returning(|| Ok(Vec::new()));

    let base = a_state_limited_by(a_limiter_that_admits(true), no_queries()).await;
    let state = AppState {
        localization: Arc::new(localization),
        ..base
    };

    let request = from_a_peer(
        Request::builder()
            .method("GET")
            .uri("/api/languages")
            .body(Body::empty())
            .expect("the fixture request is well formed"),
    );

    let (status, content_type, body) = answer(state, request).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(content_type.starts_with("application/json"), "{body}");
    assert_eq!(body, "[]");
}

#[tokio::test]
async fn a_malformed_segment_is_charged_and_then_refused_by_the_handler_not_the_layer() {
    let state = a_state_limited_by(a_limiter_that_admits(true), no_queries()).await;
    let request = from_a_peer(
        Request::builder()
            .method("GET")
            .uri("/api/resources/en_US")
            .body(Body::empty())
            .expect("the fixture request is well formed"),
    );

    let (status, content_type, body) = answer(state, request).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(content_type.starts_with("application/json"), "{body}");
    assert!(body.contains("VALIDATION"), "{body}");
}

#[tokio::test]
async fn a_method_the_read_does_not_accept_is_charged_and_then_405() {
    let state = a_state_limited_by(a_limiter_that_admits(true), no_queries()).await;
    let request = from_a_peer(
        Request::builder()
            .method("POST")
            .uri("/api/languages")
            .body(Body::empty())
            .expect("the fixture request is well formed"),
    );

    let (status, _, body) = answer(state, request).await;

    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{body}");
}

#[tokio::test]
async fn no_route_outside_the_three_reads_is_charged_against_the_public_read_budget() {
    let charged_nothing = MockIRateLimiter::new;

    let state = a_state_limited_by(charged_nothing(), no_queries()).await;
    let request = from_a_peer(
        Request::builder()
            .method("GET")
            .uri("/health")
            .body(Body::empty())
            .expect("the fixture request is well formed"),
    );
    let (status, _, body) = answer(state, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let state = a_state_limited_by(charged_nothing(), no_queries()).await;
    let request = from_a_peer(
        Request::builder()
            .method("GET")
            .uri("/health/ready")
            .body(Body::empty())
            .expect("the fixture request is well formed"),
    );
    let (status, _, body) = answer(state, request).await;
    assert_ne!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");

    let state = a_state_limited_by(charged_nothing(), no_queries()).await;
    let request = from_a_peer(
        Request::builder()
            .method("GET")
            .uri("/ws")
            .body(Body::empty())
            .expect("the fixture request is well formed"),
    );
    let (status, _, body) = answer(state, request).await;
    assert_ne!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(status.is_client_error(), "{status}: {body}");

    let state = a_state_limited_by(charged_nothing(), no_queries()).await;
    let request = from_a_peer(
        Request::builder()
            .method("GET")
            .uri("/api/users/me")
            .body(Body::empty())
            .expect("the fixture request is well formed"),
    );
    let (status, _, body) = answer(state, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");

    let mut limiter = MockIRateLimiter::new();
    limiter
        .expect_check_source()
        .times(1)
        .returning(|_endpoint, _ip| Ok(()));
    let state = a_state_limited_by(limiter, no_queries()).await;
    let request = from_a_peer(
        Request::builder()
            .method("POST")
            .uri("/api/auth/login")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .expect("the fixture request is well formed"),
    );
    let (status, _, body) = answer(state, request).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

#[tokio::test]
async fn the_document_is_served_as_json_when_docs_are_enabled() {
    let state = a_state_limited_by(a_limiter_that_admits(true), no_queries()).await;
    let router = build(state).expect("the fixture router builds");

    let (status, content_type, sets_a_cookie, bytes) =
        parts(raw_answer(&router, a_get("/openapi.json")).await).await;
    let body = String::from_utf8_lossy(&bytes).into_owned();

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        content_type.starts_with("application/json"),
        "{content_type} / {body}"
    );
    assert!(!sets_a_cookie, "the document response set a cookie");

    let document: serde_json::Value =
        serde_json::from_slice(&bytes).expect("the body parses as JSON");
    assert_eq!(document["openapi"], "3.1.0", "{body}");
    assert!(
        document["paths"]["/openapi.json"]["get"].is_object(),
        "the served document does not describe the route that served it"
    );
}

#[tokio::test]
async fn a_disabled_document_answers_the_same_404_an_unknown_path_answers() {
    let settings = Settings {
        docs: DocsSettings { enabled: false },
        ..a_settings()
    };
    let base = a_state(settings, no_queries(), MockIUploadService::new()).await;
    let state = AppState {
        limiter: Arc::new(a_limiter_that_admits(true)),
        ..base
    };
    let router = build(state).expect("the fixture router builds");

    let (status, content_type, sets_a_cookie, document) =
        parts(raw_answer(&router, a_get("/openapi.json")).await).await;
    let (unknown_status, unknown_content_type, _, unknown) =
        parts(raw_answer(&router, a_get("/nope")).await).await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(status, unknown_status);
    assert_eq!(content_type, unknown_content_type);
    assert_eq!(
        document,
        unknown,
        "the disabled document's 404 is distinguishable from an unknown path's: {} vs {}",
        String::from_utf8_lossy(&document),
        String::from_utf8_lossy(&unknown)
    );
    assert!(
        String::from_utf8_lossy(&document).contains("NOT_FOUND"),
        "{}",
        String::from_utf8_lossy(&document)
    );
    assert!(!sets_a_cookie, "the disabled document's 404 set a cookie");
}

#[tokio::test]
async fn the_page_is_served_as_html_when_docs_are_enabled() {
    let state = a_state_limited_by(a_limiter_that_admits(true), no_queries()).await;
    let router = build(state).expect("the fixture router builds");

    let (status, content_type, sets_a_cookie, bytes) =
        parts(raw_answer(&router, a_get("/docs")).await).await;
    let body = String::from_utf8_lossy(&bytes).into_owned();

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(content_type, "text/html; charset=utf-8", "{body}");
    assert!(!sets_a_cookie, "the page set a cookie");
    assert!(
        body.contains("/openapi.json"),
        "the page does not point at the document it renders: {body}"
    );
}

#[tokio::test]
async fn a_disabled_page_answers_the_same_404_an_unknown_path_answers() {
    let settings = Settings {
        docs: DocsSettings { enabled: false },
        ..a_settings()
    };
    let base = a_state(settings, no_queries(), MockIUploadService::new()).await;
    let state = AppState {
        limiter: Arc::new(a_limiter_that_admits(true)),
        ..base
    };
    let router = build(state).expect("the fixture router builds");

    let (status, content_type, sets_a_cookie, page) =
        parts(raw_answer(&router, a_get("/docs")).await).await;
    let (unknown_status, unknown_content_type, _, unknown) =
        parts(raw_answer(&router, a_get("/nope")).await).await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(status, unknown_status);
    assert_eq!(content_type, unknown_content_type);
    assert_eq!(
        page,
        unknown,
        "the disabled page's 404 is distinguishable from an unknown path's: {} vs {}",
        String::from_utf8_lossy(&page),
        String::from_utf8_lossy(&unknown)
    );
    assert!(!sets_a_cookie, "the disabled page's 404 set a cookie");
}

/// The one `x-request-id` a response carries, asserted to be exactly one and to be 32
/// lowercase hex (correlation-ids spec §5 criterion 1). `what` names the request in a
/// failure.
fn the_request_id(response: &Response, what: &str) -> String {
    let ids: Vec<_> = response.headers().get_all(REQUEST_ID).iter().collect();
    assert_eq!(
        ids.len(),
        1,
        "{what}: expected exactly one x-request-id, got {ids:?}"
    );

    let id = ids[0]
        .to_str()
        .expect("a request id is visible ASCII")
        .to_owned();
    assert!(
        id.len() == 32
            && id
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')),
        "{what}: the request id is not 32 lowercase hex: {id:?}"
    );
    id
}

/// The one origin [`a_settings`] allows, read back rather than restated.
fn the_allowed_origin() -> String {
    a_settings()
        .cors
        .allowed_origins
        .into_iter()
        .next()
        .expect("the fixture allows one origin")
}

/// A request the fixture builds infallibly, for the cases [`a_get`] does not shape.
fn a_request(method: &str, path: &str, headers: &[(&str, &str)], body: Body) -> Request<Body> {
    let mut request = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    request
        .body(body)
        .expect("the fixture request is well formed")
}

#[tokio::test]
async fn every_kind_of_response_carries_exactly_one_request_id_of_thirty_two_lowercase_hex() {
    let settings = Settings {
        docs: DocsSettings { enabled: false },
        ..a_settings()
    };
    let over_the_cap = settings.server.max_body_bytes + 1;
    let base = a_state(settings, no_queries(), MockIUploadService::new()).await;
    let state = AppState {
        limiter: Arc::new(a_limiter_that_admits(true)),
        ..base
    };
    let router = build(state).expect("the fixture router builds");
    let origin = the_allowed_origin();
    let length = over_the_cap.to_string();

    let cases = [
        ("GET /health", a_get("/health"), StatusCode::OK),
        ("GET /nope", a_get("/nope"), StatusCode::NOT_FOUND),
        (
            "GET /openapi.json, docs off",
            a_get("/openapi.json"),
            StatusCode::NOT_FOUND,
        ),
        (
            "GET /api/users/me, no credential",
            a_get("/api/users/me"),
            StatusCode::UNAUTHORIZED,
        ),
        (
            "an oversized POST /api/auth/login",
            a_request(
                "POST",
                "/api/auth/login",
                &[
                    ("content-type", "application/json"),
                    ("content-length", &length),
                ],
                Body::from(vec![b'x'; over_the_cap]),
            ),
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
    ];

    for (what, request, expected) in cases {
        let response = raw_answer(&router, request).await;
        assert_eq!(response.status(), expected, "{what}");
        the_request_id(&response, what);
    }

    let preflight = raw_answer(
        &router,
        a_request(
            "OPTIONS",
            "/health",
            &[
                ("origin", &origin),
                ("access-control-request-method", "GET"),
            ],
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(
        preflight
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|value| value.to_str().ok()),
        Some(origin.as_str()),
        "the preflight was not answered by CORS"
    );
    the_request_id(&preflight, "a preflight OPTIONS /health");

    let socket = raw_answer(&router, a_get("/ws")).await;
    assert!(
        socket.status().is_client_error() && socket.status() != StatusCode::NOT_FOUND,
        "GET /ws without an upgrade: {}",
        socket.status()
    );
    the_request_id(&socket, "GET /ws without an upgrade");
}

#[tokio::test]
async fn every_kind_of_response_carries_each_of_the_three_security_headers_exactly_once() {
    let settings = Settings {
        docs: DocsSettings { enabled: false },
        ..a_settings()
    };
    let over_the_cap = settings.server.max_body_bytes + 1;
    let base = a_state(settings, no_queries(), MockIUploadService::new()).await;
    let state = AppState {
        limiter: Arc::new(a_limiter_that_admits(true)),
        ..base
    };
    let router = build(state).expect("the fixture router builds");
    let origin = the_allowed_origin();
    let length = over_the_cap.to_string();

    let cases = [
        ("GET /health", a_get("/health"), Some(StatusCode::OK)),
        ("GET /nope", a_get("/nope"), Some(StatusCode::NOT_FOUND)),
        (
            "GET /openapi.json, docs off",
            a_get("/openapi.json"),
            Some(StatusCode::NOT_FOUND),
        ),
        (
            "GET /api/users/me, no credential",
            a_get("/api/users/me"),
            Some(StatusCode::UNAUTHORIZED),
        ),
        (
            "an oversized POST /api/auth/login",
            a_request(
                "POST",
                "/api/auth/login",
                &[
                    ("content-type", "application/json"),
                    ("content-length", &length),
                ],
                Body::from(vec![b'x'; over_the_cap]),
            ),
            Some(StatusCode::PAYLOAD_TOO_LARGE),
        ),
        (
            "a preflight OPTIONS /health",
            a_request(
                "OPTIONS",
                "/health",
                &[
                    ("origin", &origin),
                    ("access-control-request-method", "GET"),
                ],
                Body::empty(),
            ),
            None,
        ),
        ("GET /ws without an upgrade", a_get("/ws"), None),
        (
            "POST /ws",
            a_request("POST", "/ws", &[], Body::empty()),
            Some(StatusCode::METHOD_NOT_ALLOWED),
        ),
    ];

    for (what, request, status) in cases {
        let response = raw_answer(&router, request).await;
        if let Some(status) = status {
            assert_eq!(response.status(), status, "{what}");
        }

        for (name, value) in [
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::STRICT_TRANSPORT_SECURITY, "max-age=31536000"),
        ] {
            let values: Vec<_> = response.headers().get_all(&name).iter().collect();
            assert_eq!(values, [value], "{what}: {name}");
        }
    }
}

#[tokio::test]
async fn no_request_id_repeats_across_a_hundred_requests() {
    let state = a_state(a_settings(), no_queries(), MockIUploadService::new()).await;
    let router = build(state).expect("the fixture router builds");
    let mut seen = std::collections::HashSet::new();

    for n in 0..100 {
        let response = raw_answer(&router, a_get("/health")).await;
        let id = the_request_id(&response, &format!("request {n}"));
        assert!(seen.insert(id.clone()), "request {n} repeated the id {id}");
    }
}

#[tokio::test]
async fn an_inbound_request_id_is_neither_honoured_nor_reflected() {
    let state = a_state(a_settings(), no_queries(), MockIUploadService::new()).await;
    let router = build(state).expect("the fixture router builds");
    let short = "5e4714e1".repeat(4);
    let long = "5e4714e1".repeat(1024);

    for sentinel in [short, long] {
        let what = format!("an inbound id of {} bytes", sentinel.len());
        let response = raw_answer(
            &router,
            from_a_peer(a_request(
                "GET",
                "/health",
                &[("x-request-id", &sentinel)],
                Body::empty(),
            )),
        )
        .await;

        assert_eq!(response.status(), StatusCode::OK, "{what}");
        let id = the_request_id(&response, &what);
        assert_ne!(id, sentinel, "{what}: the inbound id was honoured");
        for (name, value) in response.headers() {
            assert!(
                !String::from_utf8_lossy(value.as_bytes()).contains(sentinel.as_str()),
                "{what}: reflected in {name}"
            );
        }
        let (_, _, _, body) = parts(response).await;
        assert!(
            !String::from_utf8_lossy(&body).contains(sentinel.as_str()),
            "{what}: reflected in the body"
        );
    }
}

#[tokio::test]
async fn a_cross_origin_caller_is_allowed_to_read_the_request_id() {
    let state = a_state(a_settings(), no_queries(), MockIUploadService::new()).await;
    let router = build(state).expect("the fixture router builds");
    let origin = the_allowed_origin();

    let response = raw_answer(
        &router,
        a_request("GET", "/health", &[("origin", &origin)], Body::empty()),
    )
    .await;

    assert_eq!(response.status(), StatusCode::OK);
    let exposed = response
        .headers()
        .get(header::ACCESS_CONTROL_EXPOSE_HEADERS)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    assert!(
        exposed
            .split(',')
            .any(|name| name.trim().eq_ignore_ascii_case(REQUEST_ID.as_str())),
        "x-request-id is not exposed to a cross-origin caller: {exposed:?}"
    );
    the_request_id(&response, "a cross-origin GET /health");
}

#[tokio::test]
async fn the_id_the_inner_service_sees_is_the_id_the_response_carries() {
    async fn echo(axum::Extension(id): axum::Extension<RequestId>) -> String {
        id.as_str().to_owned()
    }
    let router = Router::new().fallback(echo).layer(from_fn(correlate));

    let response = raw_answer(
        &router,
        a_request(
            "GET",
            "/anywhere",
            &[("x-request-id", "5e4714e1")],
            Body::empty(),
        ),
    )
    .await;

    assert_eq!(response.status(), StatusCode::OK);
    let id = the_request_id(&response, "GET /anywhere");
    let (_, _, _, body) = parts(response).await;
    assert_eq!(String::from_utf8_lossy(&body), id);
}

#[tokio::test]
async fn a_bearer_valid_or_garbage_changes_nothing_about_the_document() {
    let settings = a_settings();
    let credentials = [a_bearer(&settings), "Bearer not-a-token".to_owned()];
    let mut bodies = Vec::new();

    for credential in credentials {
        let state = a_state_limited_by(a_limiter_that_admits(true), no_queries()).await;
        let router = build(state).expect("the fixture router builds");

        let mut request = a_get("/openapi.json");
        request.headers_mut().insert(
            header::AUTHORIZATION,
            credential
                .parse()
                .expect("the fixture header value is valid"),
        );

        let (status, content_type, sets_a_cookie, bytes) =
            parts(raw_answer(&router, request).await).await;

        assert_eq!(
            status,
            StatusCode::OK,
            "{credential}: {}",
            String::from_utf8_lossy(&bytes)
        );
        assert!(content_type.starts_with("application/json"), "{credential}");
        assert!(!sets_a_cookie, "{credential}: the response set a cookie");
        bodies.push(bytes);
    }

    assert_eq!(
        bodies[0], bodies[1],
        "the document differed depending on the credential presented"
    );
}

#[test]
fn the_client_address_is_the_peer_or_the_last_address_a_listed_proxy_forwards() {
    /// What the row is, then its peer, its list, its `X-Forwarded-For` lines and its result.
    type Row<'a> = (&'a str, &'a str, &'a [&'a str], &'a [&'a [u8]], &'a str);
    const P: &str = "192.0.2.1";

    let rows: &[Row<'_>] = &[
        (
            "row 1: no list, no header",
            "198.51.100.7",
            &[],
            &[],
            "198.51.100.7",
        ),
        (
            "row 2: no list, a header",
            "198.51.100.7",
            &[],
            &[b"203.0.113.9"],
            "198.51.100.7",
        ),
        (
            "row 3: an unlisted peer, a header",
            "198.51.100.7",
            &[P],
            &[b"203.0.113.9"],
            "198.51.100.7",
        ),
        (
            "row 4: a listed peer, one address",
            P,
            &[P],
            &[b"203.0.113.9"],
            "203.0.113.9",
        ),
        (
            "row 5: a forged element before the real one",
            P,
            &[P],
            &[b"10.9.9.9, 203.0.113.9"],
            "203.0.113.9",
        ),
        (
            "row 6: a forged line before the real one",
            P,
            &[P],
            &[b"10.9.9.9", b"203.0.113.9"],
            "203.0.113.9",
        ),
        (
            "row 7: spaces around the address",
            P,
            &[P],
            &[b" 203.0.113.9 "],
            "203.0.113.9",
        ),
        (
            "row 7: tabs around the address",
            P,
            &[P],
            &[b"\t203.0.113.9\t"],
            "203.0.113.9",
        ),
        ("row 8: a listed peer, no header", P, &[P], &[], P),
        ("row 9: garbage", P, &[P], &[b"garbage"], P),
        ("row 9: a hostname", P, &[P], &[b"client.example"], P),
        ("row 9: a port", P, &[P], &[b"203.0.113.9:4711"], P),
        ("row 9: brackets", P, &[P], &[b"[2001:db8::1]"], P),
        ("row 9: a zone", P, &[P], &[b"fe80::1%eth0"], P),
        ("row 9: a trailing comma", P, &[P], &[b"203.0.113.9,"], P),
        ("row 9: an empty value", P, &[P], &[b""], P),
        (
            "row 9: bytes that are not ASCII",
            P,
            &[P],
            &[b"\xff\xfe"],
            P,
        ),
        (
            "row 10: an IPv4-mapped peer, no list",
            "::ffff:198.51.100.7",
            &[],
            &[],
            "198.51.100.7",
        ),
        (
            "row 11: an IPv4-mapped peer, listed as IPv4",
            "::ffff:192.0.2.1",
            &[P],
            &[b"203.0.113.9"],
            "203.0.113.9",
        ),
        (
            "row 12: an IPv4 peer, listed as IPv4-mapped",
            P,
            &["::ffff:192.0.2.1"],
            &[b"203.0.113.9"],
            "203.0.113.9",
        ),
        (
            "row 13: an IPv4-mapped forwarded address",
            P,
            &[P],
            &[b"::ffff:203.0.113.9"],
            "203.0.113.9",
        ),
        (
            "row 14: an IPv6 forwarded address",
            P,
            &[P],
            &[b"2001:db8:1f:3a:1:2:3:4"],
            "2001:db8:1f:3a::",
        ),
        (
            "row 15: an IPv6 peer, no list",
            "2001:db8:1f:3a::5",
            &[],
            &[],
            "2001:db8:1f:3a::",
        ),
        (
            "row 16: an IPv6 peer in the /64 of a listed address",
            "2001:db8:1f:3a::5",
            &["2001:db8:1f:3a::1"],
            &[b"203.0.113.9"],
            "2001:db8:1f:3a::",
        ),
        (
            "beyond the table: an IPv6 peer that is the listed address",
            "2001:db8:1f:3a::1",
            &["2001:db8:1f:3a::1"],
            &[b"203.0.113.9"],
            "203.0.113.9",
        ),
        (
            "beyond the table: a forged element that is not ASCII before the real one",
            P,
            &[P],
            &[b"\xff\xfe, 203.0.113.9"],
            "203.0.113.9",
        ),
        (
            "beyond the table: a forged line that is not ASCII before the real one",
            P,
            &[P],
            &[b"\xff\xfe", b"203.0.113.9"],
            "203.0.113.9",
        ),
    ];

    let mut wrong = Vec::new();
    for &(row, peer, trusted, lines, expected) in rows {
        let peer: IpAddr = peer.parse().expect("the row's peer is an address");
        let trusted: Vec<IpAddr> = trusted
            .iter()
            .map(|entry| entry.parse().expect("the row's list holds addresses"))
            .collect();
        let mut headers = HeaderMap::new();
        for line in lines {
            let value = HeaderValue::from_bytes(line).expect("the row's line is a header value");
            headers.append("x-forwarded-for", value);
        }

        let result = client_addr(peer, &headers, &trusted).to_string();
        if result != expected {
            wrong.push(format!("{row}: expected {expected}, got {result}"));
        }
    }

    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[tokio::test]
async fn a_limited_request_with_no_peer_address_is_the_enveloped_500() {
    let mut limiter = MockIRateLimiter::new();
    limiter.expect_admits_public_read().returning(|_ip| true);
    limiter
        .expect_check_source()
        .returning(|_endpoint, _ip| Ok(()));
    let state = a_state_limited_by(limiter, no_queries()).await;
    let router = build(state).expect("the fixture router builds");

    let limited = [
        ("GET", "/openapi.json"),
        ("POST", "/api/auth/register"),
        ("POST", "/api/auth/login"),
        ("POST", "/api/auth/refresh"),
        ("POST", "/api/auth/logout"),
        ("POST", "/api/auth/forgot-password"),
        ("POST", "/api/auth/reset-password"),
    ];

    let mut wrong = Vec::new();
    for (method, path) in limited {
        let request = a_request(method, path, &[], Body::empty());
        let (status, content_type, _, bytes) = parts(raw_answer(&router, request).await).await;
        let body = String::from_utf8_lossy(&bytes);

        if status != StatusCode::INTERNAL_SERVER_ERROR
            || !content_type.starts_with("application/json")
            || body != r#"{"error":{"code":"INTERNAL","message":"internal error"}}"#
        {
            wrong.push(format!("{method} {path}: {status} {content_type}: {body}"));
        }
    }

    assert!(wrong.is_empty(), "{wrong:#?}");
}
