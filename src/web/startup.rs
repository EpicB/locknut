//! Router assembly and the middleware stack.

use std::any::Any;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{
    ConnectInfo, DefaultBodyLimit, FromRef, FromRequestParts, MatchedPath, Request, State,
};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::{Next, from_fn, from_fn_with_state, map_response};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use rand::TryRngCore;
use rand::rngs::OsRng;
use tokio::sync::{mpsc, watch};
use tower::ServiceBuilder;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::cors::CorsLayer;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::{DefaultOnResponse, MakeSpan, TraceLayer};
use tracing::{Level, Span};

use crate::core::enums::UserRole;
use crate::core::notifications::sms::ISmsSender;
use crate::core::services::general::auth::IAuthService;
use crate::core::services::general::localization::ILocalizationService;
use crate::core::services::general::rate_limit::IRateLimiter;
use crate::core::services::general::reference_data::IReferenceDataService;
use crate::core::services::general::upload::IUploadService;
use crate::core::services::general::user::IUserService;
use crate::core::settings::config::{ConfigError, CorsSettings, Settings};
use crate::core::settings::error::AppError;
use crate::core::utilities::realtime::IRealtimePush;
use crate::infrastructure::persistence::RepositoryFactory;
use crate::utilities::realtime::ConnectionRegistry;
use crate::utilities::redis::RedisHandle;
use crate::web::controllers;

/// The router's shared state, cloned once per request by axum.
#[derive(Clone)]
pub struct AppState {
    /// The configuration resolved at boot, shared read-only. `Arc` because every
    /// clone of the state — one per request — would otherwise deep-copy it.
    pub settings: Arc<Settings>,
    /// The one pool the process owns, wrapped so services reach it only through
    /// `Repository<E>` and never a raw `DatabaseConnection` (CLAUDE rule 7, D16/D17).
    pub db: RepositoryFactory,
    /// The one cache connection the process owns. `Arc`-backed and cheap to clone; an
    /// unreachable cache degrades readiness rather than aborting boot (technical-spec §3).
    pub cache: RedisHandle,
    /// The auth service (D15), the first `Arc<dyn IService>` handle to join the state. Its
    /// handlers resolve it out of `State` through the [`FromRef`] impl below, so
    /// `controllers::auth::*` takes `State<Arc<dyn IAuthService>>` and a unit test substitutes a
    /// `mockall` mock with no database.
    pub auth: Arc<dyn IAuthService>,
    /// The user-profile service (D15), the second `Arc<dyn IService>` handle. Resolved out of
    /// `State` through the [`FromRef`] impl below, so `controllers::users::*` takes
    /// `State<Arc<dyn IUserService>>` and a unit test substitutes a `mockall` mock with no
    /// database.
    pub users: Arc<dyn IUserService>,
    /// The auth rate limiter (D15, D22), the third `Arc<dyn IService>` handle. Resolved out
    /// of `State` through the [`FromRef`] impl below, so `controllers::auth::*` takes
    /// `State<Arc<dyn IRateLimiter>>` alongside its service handle and a unit test
    /// substitutes a `mockall` mock with no cache. Cache-backed rather than per-instance, so
    /// the per-account dimension still holds across replicas (D22).
    pub limiter: Arc<dyn IRateLimiter>,
    /// The localization service (D15), the fourth `Arc<dyn IService>` handle and the first whose
    /// routes are **public** (db-driven-i18n technical-spec §8, §12). Resolved out of `State`
    /// through the [`FromRef`] impl below, so `controllers::localization::*` takes
    /// `State<Arc<dyn ILocalizationService>>` and a unit test substitutes a `mockall` mock with
    /// neither a database nor a cache. Its impl holds the same [`RepositoryFactory`] and
    /// [`RedisHandle`] this state does — one pool and one connection manager for the process,
    /// shared by cloning the handles at construction rather than opening a second of either.
    pub localization: Arc<dyn ILocalizationService>,
    /// The reference-data service (D15), the fifth `Arc<dyn IService>` handle and the first
    /// whose routes are **split by authorization**: one public read and three administrator
    /// writes over the same contract (reference-data-crud technical-spec §10, §13). Resolved out
    /// of `State` through the [`FromRef`] impl below, so `controllers::lookups::*` takes
    /// `State<Arc<dyn IReferenceDataService>>` and a unit test substitutes a `mockall` mock with
    /// neither a database nor a cache.
    pub reference_data: Arc<dyn IReferenceDataService>,
    /// The upload service (D15), the sixth `Arc<dyn IService>` handle and the first whose impl
    /// holds something that is not a database or cache handle: a `PathBuf` for the upload root
    /// (file-upload technical-spec §12). Resolved out of `State` through the [`FromRef`] impl
    /// below, so `controllers::uploads::*` takes `State<Arc<dyn IUploadService>>` and a unit test
    /// substitutes a `mockall` mock with neither Postgres nor a disk in reach.
    pub uploads: Arc<dyn IUploadService>,
    /// The SMS sender (D15), the seventh `Arc<dyn _>` handle — and **the only one with no
    /// reader**. No handler resolves it, no service holds it, and the [`FromRef`] impl below
    /// has no call site (outbound-notifications technical-spec §8, criterion 27).
    pub sms: Arc<dyn ISmsSender>,

    /// The realtime push seam (D15), the eighth `Arc<dyn _>` handle and the first that is not a
    /// *service* in the request/response sense at all: nothing calls it to answer a request, and
    /// the value it delivers arrives on a connection some other request opened
    /// (realtime-websocket-push technical-spec §7). Resolved out of `State` through the
    /// [`FromRef`] impl below.
    pub realtime: Arc<dyn IRealtimePush>,

    /// This instance's connection map, held **concretely** rather than behind a trait — the
    /// same [`ConnectionRegistry`] the `realtime` field's fanout wraps, shared by `Arc`.
    pub registry: Arc<ConnectionRegistry>,

    /// The process-wide shutdown flag: `false` while serving, `true` once shutdown has begun
    /// (realtime-websocket-push technical-spec §14).
    pub shutdown: Arc<watch::Sender<bool>>,

    /// One clone of the shutdown drain's completion channel, held for as long as this state is
    /// (realtime-websocket-push technical-spec §14).
    pub socket_drain: mpsc::Sender<()>,
}

/// Hand a handler the auth service alone out of the shared state, so `controllers::auth::*` can
/// take `State<Arc<dyn IAuthService>>` instead of the whole [`AppState`] — which is what
/// lets those handlers be unit-tested against a mock (D15).
impl FromRef<AppState> for Arc<dyn IAuthService> {
    fn from_ref(state: &AppState) -> Self {
        Arc::clone(&state.auth)
    }
}

/// The same seam for the user service, so `controllers::users::*` can take
/// `State<Arc<dyn IUserService>>` instead of the whole [`AppState`] and be unit-tested
/// against a mock (D15).
impl FromRef<AppState> for Arc<dyn IUserService> {
    fn from_ref(state: &AppState) -> Self {
        Arc::clone(&state.users)
    }
}

/// The same seam for the rate limiter, so `controllers::auth::*` can take
/// `State<Arc<dyn IRateLimiter>>` beside its `State<Arc<dyn IAuthService>>` — two `State`
/// extractors on one handler, each resolved from the shared state by its own `FromRef` — and
/// be unit-tested against a `MockIRateLimiter` with no cache (D15, D22).
impl FromRef<AppState> for Arc<dyn IRateLimiter> {
    fn from_ref(state: &AppState) -> Self {
        Arc::clone(&state.limiter)
    }
}

/// The same seam for the localization service, so `controllers::localization::*` can take
/// `State<Arc<dyn ILocalizationService>>` instead of the whole [`AppState`] and be unit-tested
/// against a `MockILocalizationService` with neither Postgres nor Redis in reach (D15,
/// db-driven-i18n technical-spec §8).
impl FromRef<AppState> for Arc<dyn ILocalizationService> {
    fn from_ref(state: &AppState) -> Self {
        Arc::clone(&state.localization)
    }
}

/// The same seam for the reference-data service, so `controllers::lookups::*` can take
/// `State<Arc<dyn IReferenceDataService>>` instead of the whole [`AppState`] and be unit-tested
/// against a `MockIReferenceDataService` with neither Postgres nor Redis in reach (D15,
/// reference-data-crud technical-spec §10).
impl FromRef<AppState> for Arc<dyn IReferenceDataService> {
    fn from_ref(state: &AppState) -> Self {
        Arc::clone(&state.reference_data)
    }
}

/// The same seam for the upload service, so `controllers::uploads::upload` can take
/// `State<Arc<dyn IUploadService>>` instead of the whole [`AppState`] and be unit-tested
/// against a `MockIUploadService` with neither Postgres nor a filesystem in reach (D15,
/// file-upload technical-spec §12).
impl FromRef<AppState> for Arc<dyn IUploadService> {
    fn from_ref(state: &AppState) -> Self {
        Arc::clone(&state.uploads)
    }
}

/// The same seam for the SMS sender — written before it has a resolver, unlike the six above.
impl FromRef<AppState> for Arc<dyn ISmsSender> {
    fn from_ref(state: &AppState) -> Self {
        Arc::clone(&state.sms)
    }
}

/// The same seam for the realtime push, so a handler or a service that pushes can take
/// `State<Arc<dyn IRealtimePush>>` instead of the whole [`AppState`] and be unit-tested against
/// a `MockIRealtimePush` with no socket in reach (D15, realtime-websocket-push technical-spec
/// §7).
impl FromRef<AppState> for Arc<dyn IRealtimePush> {
    fn from_ref(state: &AppState) -> Self {
        Arc::clone(&state.realtime)
    }
}

/// The minimum time a password-reset endpoint takes to answer, resolved out of
/// `settings.auth.password_reset_min_duration_ms` (password-reset technical-spec §9).
#[derive(Debug, Clone, Copy)]
pub struct PasswordResetFloor(pub Duration);

/// The same seam for the response-time floor, so `controllers::auth::{forgot_password,
/// reset_password}` can take `State<PasswordResetFloor>` beside their two service handles.
impl FromRef<AppState> for PasswordResetFloor {
    fn from_ref(state: &AppState) -> Self {
        Self(Duration::from_millis(u64::from(
            state.settings.auth.password_reset_min_duration_ms,
        )))
    }
}

/// Whether `POST /api/uploads` accepts files, resolved out of `settings.upload.enabled` (D104).
#[derive(Debug, Clone, Copy)]
pub struct UploadsEnabled(pub bool);

/// The same seam for the upload switch, so `controllers::uploads::upload` can take
/// `State<UploadsEnabled>` beside its service handle.
impl FromRef<AppState> for UploadsEnabled {
    fn from_ref(state: &AppState) -> Self {
        Self(state.settings.upload.enabled)
    }
}

impl CorsSettings {
    /// Parse the configured origins, failing rather than silently dropping a
    /// malformed one — a dropped origin is a CORS bug found by the frontend team.
    pub fn origins(&self) -> Result<Vec<HeaderValue>, ConfigError> {
        self.allowed_origins
            .iter()
            .map(|origin| {
                HeaderValue::from_str(origin)
                    .map_err(|_| ConfigError::Invalid(format!("invalid CORS origin: {origin}")))
            })
            .collect()
    }
}

/// Build the application router over its assembled [`AppState`].
pub fn build(state: AppState) -> Result<Router, ConfigError> {
    let settings = &state.settings;

    let cors = CorsLayer::new()
        .allow_origin(settings.cors.origins()?)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
        ])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE])
        .expose_headers([REQUEST_ID]);

    let trace = TraceLayer::new_for_http()
        .make_span_with(RequestSpan)
        .on_response(DefaultOnResponse::new().level(Level::INFO));

    let prefix = ServiceBuilder::new()
        .layer(from_fn(correlate))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::X_CONTENT_TYPE_OPTIONS,
            NOSNIFF,
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::REFERRER_POLICY,
            NO_REFERRER,
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::STRICT_TRANSPORT_SECURITY,
            HSTS_ONE_YEAR,
        ))
        .layer(trace)
        .layer(cors)
        .layer(CatchPanicLayer::custom(panicked));

    let middleware = prefix.clone().layer(TimeoutLayer::with_status_code(
        StatusCode::REQUEST_TIMEOUT,
        Duration::from_secs(settings.server.request_timeout_secs),
    ));
    let socket_middleware = prefix;

    let protected = Router::new().route(
        "/api/users/me",
        get(controllers::users::me).put(controllers::users::update_me),
    );

    let admin = Router::new()
        .route(
            "/api/admin/lookups",
            post(controllers::lookups::create_lookup),
        )
        .route(
            "/api/admin/lookups/{id}",
            put(controllers::lookups::update_lookup).delete(controllers::lookups::delete_lookup),
        )
        .route(
            "/api/admin/languages",
            post(controllers::localization::create_language),
        )
        .route(
            "/api/admin/languages/{code}",
            put(controllers::localization::update_language)
                .delete(controllers::localization::delete_language),
        )
        .route(
            "/api/admin/languages/{code}/default",
            put(controllers::localization::set_default_language),
        )
        .route(
            "/api/admin/resource-keys",
            get(controllers::resource_keys::list_resource_keys)
                .post(controllers::resource_keys::create_resource_key),
        )
        .route(
            "/api/admin/resource-keys/{id}/values",
            put(controllers::resource_keys::replace_resource_values),
        )
        .route(
            "/api/admin/resource-keys/{id}",
            delete(controllers::resource_keys::delete_resource_key),
        );

    let uploads = Router::new().route("/api/uploads", post(controllers::uploads::upload));

    let public = Router::new()
        .route("/health", get(controllers::health::health))
        .route("/health/ready", get(controllers::health::ready))
        .route("/api/auth/register", post(controllers::auth::register))
        .route("/api/auth/login", post(controllers::auth::login))
        .route("/api/auth/refresh", post(controllers::auth::refresh))
        .route("/api/auth/logout", post(controllers::auth::logout))
        .route(
            "/api/auth/forgot-password",
            post(controllers::auth::forgot_password),
        )
        .route(
            "/api/auth/reset-password",
            post(controllers::auth::reset_password),
        );

    let public_reads = Router::new()
        .route("/api/languages", get(controllers::localization::languages))
        .route(
            "/api/resources/{lang}",
            get(controllers::localization::resources),
        )
        .route("/api/lookups/{type}", get(controllers::lookups::lookups))
        .route("/openapi.json", get(controllers::docs::openapi_json))
        .route("/docs", get(controllers::docs::page));

    let socket = Router::new().route("/ws", get(controllers::ws::ws));

    Ok(Router::new()
        .merge(bounded(
            public.merge(public_read_limited(public_reads, state.clone())),
            settings.server.max_body_bytes,
        ))
        .merge(bounded(
            guarded(protected, state.clone()),
            settings.server.max_body_bytes,
        ))
        .merge(bounded(
            admin_guarded(admin, state.clone()),
            settings.server.max_body_bytes,
        ))
        .merge(bounded(
            guarded(uploads, state.clone())
                .route_layer(DefaultBodyLimit::max(settings.upload.max_bytes)),
            settings.upload.max_bytes,
        ))
        .fallback(controllers::not_found)
        .layer(middleware)
        .merge(socket.route_layer(socket_middleware))
        .with_state(state))
}

/// The header every response carries and a client quotes when it reports a failure
/// (correlation-ids technical-spec §2, §3).
const REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

/// What the header carries when the OS random source fails (correlation-ids technical-spec §2,
/// §13.2) — a label, so that a request without entropy is still answered rather than refused.
const REQUEST_ID_UNAVAILABLE: &str = "unavailable";

/// Bytes of entropy per id: 128 bits, rendered as 32 lowercase hex characters.
const REQUEST_ID_BYTES: usize = 16;

/// The id [`correlate`] generated for one request, in that request's extensions for every layer
/// and handler inside it, and stamped on its response as [`REQUEST_ID`].
#[derive(Clone, Debug)]
pub(crate) struct RequestId(HeaderValue);

impl RequestId {
    /// The id as text: 32 lowercase hex characters, or `unavailable` if the OS random source
    /// failed for this request.
    pub(crate) fn as_str(&self) -> &str {
        self.0.to_str().unwrap_or(REQUEST_ID_UNAVAILABLE)
    }

    /// Draw a fresh id from the OS random source, or fall back to [`REQUEST_ID_UNAVAILABLE`].
    fn generate() -> Self {
        let mut bytes = [0u8; REQUEST_ID_BYTES];
        if let Err(error) = OsRng.try_fill_bytes(&mut bytes) {
            tracing::warn!(
                %error,
                "the OS random source failed, so this request's id is \"unavailable\""
            );
            return Self::unavailable();
        }

        let rendered = format!("{:032x}", u128::from_be_bytes(bytes));
        match HeaderValue::try_from(rendered) {
            Ok(value) => Self(value),
            Err(_) => {
                tracing::warn!(
                    "a generated request id was refused as a header value, so this request's \
                     id is \"unavailable\""
                );
                Self::unavailable()
            }
        }
    }

    /// The fallback id. Evaluated at compile time, so the literal's validity is checked by the
    /// compiler rather than on a request.
    fn unavailable() -> Self {
        Self(const { HeaderValue::from_static(REQUEST_ID_UNAVAILABLE) })
    }
}

/// Give the request an id, run it, and stamp the id on whatever comes back
/// (correlation-ids technical-spec §2, §3).
async fn correlate(mut request: Request, next: Next) -> Response {
    let id = RequestId::generate();
    request.extensions_mut().insert(id.clone());

    let mut response = next.run(request).await;
    response.headers_mut().insert(REQUEST_ID, id.0);
    response
}

/// `X-Content-Type-Options` on every response that sets none: a browser takes the declared
/// content type and does not sniff for another (edge-hardening technical-spec §7, D102).
const NOSNIFF: HeaderValue = HeaderValue::from_static("nosniff");

/// `Referrer-Policy` on every response that sets none: a browser sends no `Referer` on a request
/// made from one of this service's responses (edge-hardening technical-spec §7, D102).
const NO_REFERRER: HeaderValue = HeaderValue::from_static("no-referrer");

/// `Strict-Transport-Security` on every response that sets none: a browser that has seen it over
/// HTTPS refuses plain HTTP to this host for a year (edge-hardening technical-spec §7, D102).
const HSTS_ONE_YEAR: HeaderValue = HeaderValue::from_static("max-age=31536000");

/// The `route` value on a request no route matched — the fallback's 404 — where there is no
/// template to record (correlation-ids technical-spec §5.2). A constant rather than the raw
/// path, because the path on the most-probed branch is exactly the cardinality `route` exists to
/// remove (§7).
const UNMATCHED_ROUTE: &str = "unmatched";

/// The access-log span: `DefaultMakeSpan`'s three fields, plus the request's id and its matched
/// route template (correlation-ids technical-spec §5).
#[derive(Clone, Copy, Debug, Default)]
struct RequestSpan;

impl<B> MakeSpan<B> for RequestSpan {
    fn make_span(&mut self, request: &Request<B>) -> Span {
        let request_id = request
            .extensions()
            .get::<RequestId>()
            .map_or(REQUEST_ID_UNAVAILABLE, RequestId::as_str);
        let route = request
            .extensions()
            .get::<MatchedPath>()
            .map_or(UNMATCHED_ROUTE, MatchedPath::as_str);

        tracing::info_span!(
            "request",
            method = %request.method(),
            uri = %request.uri(),
            version = ?request.version(),
            request_id = %request_id,
            route = %route,
        )
    }
}

/// Answer a request whose handling panicked with the one internal-fault 500, never reading the
/// payload: a panic's message is unreviewed text, so this one reaches no log line the service
/// writes and no response (edge-hardening technical-spec §8, D80).
fn panicked(_payload: Box<dyn Any + Send + 'static>) -> Response {
    AppError::Internal {
        cause: "a handler panicked",
    }
    .into_response()
}

/// Wrap one routing surface in its body limit, and the limit's refusal in this API's error
/// envelope (file-upload technical-spec §4, §14.3).
fn bounded(routes: Router<AppState>, max_body_bytes: usize) -> Router<AppState> {
    routes
        .route_layer(RequestBodyLimitLayer::new(max_body_bytes))
        .route_layer(map_response(envelope_payload_too_large))
}

/// Replace a bare `413` from the body-limit layer with this API's error envelope
/// (file-upload technical-spec §14.3).
async fn envelope_payload_too_large(response: Response) -> Response {
    if response.status() != StatusCode::PAYLOAD_TOO_LARGE {
        return response;
    }

    let already_enveloped = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"));

    if already_enveloped {
        return response;
    }

    AppError::PayloadTooLarge.into_response()
}

/// The address a request's rate limits are keyed on (D101).
#[derive(Debug, Clone, Copy)]
pub struct ClientAddr(pub IpAddr);

impl FromRequestParts<AppState> for ClientAddr {
    type Rejection = AppError;

    /// Resolve the address with [`client_addr`], from the connection's peer, the request's headers
    /// and `server.trusted_proxies` (edge-hardening technical-spec §4).
    ///
    /// # Errors
    /// [`AppError::Internal`] (500 `INTERNAL`) when the request carries no peer address, which is
    /// a wiring fault and never a client's doing (§5).
    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let Some(ConnectInfo(peer)) = parts.extensions.get::<ConnectInfo<SocketAddr>>() else {
            return Err(AppError::Internal {
                cause: "no peer address on the request",
            });
        };

        Ok(Self(client_addr(
            peer.ip(),
            &parts.headers,
            &state.settings.server.trusted_proxies,
        )))
    }
}

/// The address a request is rate-limited on: its peer, or, when the peer is one of `trusted`, the
/// last address its `X-Forwarded-For` carries, with an IPv4-mapped address as IPv4 and an IPv6 one
/// as its /64 (edge-hardening technical-spec §4, D101). A listed peer whose header is absent or
/// does not parse is keyed on itself, and one `warn` line gives the shape of what was wrong and
/// never the header's value.
fn client_addr(peer: IpAddr, headers: &HeaderMap, trusted: &[IpAddr]) -> IpAddr {
    let peer = peer.to_canonical();

    let client = if trusted.iter().any(|proxy| proxy.to_canonical() == peer) {
        let line = headers.get_all("x-forwarded-for").iter().next_back();
        let forwarded = line.and_then(|line| {
            let last = line.as_bytes().rsplit(|byte| *byte == b',').next()?;
            let text = std::str::from_utf8(last.trim_ascii()).ok()?;
            text.parse::<IpAddr>().ok()
        });

        forwarded.unwrap_or_else(|| {
            let shape = line.map_or("missing", |_| "unparseable");
            tracing::warn!(
                shape,
                %peer,
                "a trusted proxy sent no usable x-forwarded-for; the request is keyed on the \
                 proxy's own address"
            );
            peer
        })
    } else {
        peer
    };

    match client.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() & (u128::MAX << 64))),
        v4 @ IpAddr::V4(_) => v4,
    }
}

/// Charge one public catalogue read against its source's budget, and refuse the request if the
/// budget is spent (public-read technical-spec §2, §3, D72).
///
/// # Errors
/// [`AppError::RateLimited`] (429 `RATE_LIMITED`) when the source is over its budget — the same
/// byte-identical envelope every other cause of a 429 produces, deliberately carrying no
/// `Retry-After` and nothing that says which limit refused (technical-spec §8).
async fn limit_public_read(
    State(limiter): State<Arc<dyn IRateLimiter>>,
    ClientAddr(ip): ClientAddr,
    request: Request,
    next: Next,
) -> Result<Response, AppError> {
    if !limiter.admits_public_read(ip).await {
        return Err(AppError::RateLimited);
    }

    Ok(next.run(request).await)
}

/// Wrap `routes` so every one of them runs behind
/// [`require_authenticated`](crate::web::middlewares::current_user::require_authenticated) — the
/// deny-by-default seam (technical-spec §10, security §9, the answered OQ 3).
pub fn guarded(routes: Router<AppState>, state: AppState) -> Router<AppState> {
    routes.route_layer(from_fn_with_state(
        state,
        crate::web::middlewares::current_user::require_authenticated,
    ))
}

/// Wrap `routes` so every one of them is charged against its source's public-read budget before
/// it runs — the seam that makes an unauthenticated read limited by construction (public-read
/// technical-spec §3, §4, D72).
fn public_read_limited(routes: Router<AppState>, state: AppState) -> Router<AppState> {
    routes.route_layer(from_fn_with_state(state, limit_public_read))
}

/// Wrap `routes` so every one of them runs behind **both** guards — authentication, then the
/// [`UserRole::Admin`] check — which is how an administrator-only group enters the tree
/// (reference-data technical-spec §9, security §4 `\[HARD\]`).
pub fn admin_guarded(routes: Router<AppState>, state: AppState) -> Router<AppState> {
    let role_gated = routes.route_layer(from_fn_with_state(
        UserRole::Admin,
        crate::web::middlewares::current_user::require_role,
    ));

    guarded(role_gated, state)
}

#[cfg(test)]
#[path = "../../tests/web/startup.rs"]
mod tests;
