//! The document root.

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{Html, IntoResponse, Response as HttpResponse};
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::openapi::{Components, ContentBuilder, Ref, RefOr, Response, ResponseBuilder};
use utoipa::{Modify, OpenApi, ToSchema};

use crate::core::settings::error::{AppError, ErrorBody};
use crate::web::startup::AppState;

const BEARER_SCHEME: &str = "bearerAuth";

/// The preamble a client developer reads before any operation: the wire conventions, the
/// one error envelope and its vocabulary, the three responses that come from the surface
/// rather than from a handler, the token flow, and the WebSocket this document does not
/// describe.
const DESCRIPTION: &str = r#"The HTTP API behind the single-page application: identity, authorization, localization,
reference data, and file upload.

This document is generated from the code that serves the requests, so it cannot describe a
route the server does not have.

## Conventions

Every field on the wire is camelCase. Bodies are `application/json` unless an operation says
otherwise.

Every response carries an `x-request-id` header, 32 lowercase hexadecimal characters generated
by the server for that request, to quote when reporting a failure.

## Errors

Every failure, at every status, is the same envelope and nothing else:

```json
{ "error": { "code": "NOT_FOUND", "message": "No such resource" } }
```

Branch on `code`: it is a stable contract, while `message` is prose for a developer or a log
and may be reworded without notice. The fourteen codes are `VALIDATION`, `NOT_FOUND`,
`CONFLICT`, `EMAIL_EXISTS`, `INVALID_CREDENTIALS`, `UNAUTHENTICATED`, `INVALID_REFRESH_TOKEN`,
`INVALID_OTP`, `FORBIDDEN`, `RATE_LIMITED`, `PAYLOAD_TOO_LARGE`, `UNSUPPORTED_MEDIA_TYPE`,
`INVALID_SORT_KEY`, and `INTERNAL`.

Three responses come from the surface rather than from a handler, so they are described here
once instead of on every operation:

- **405** — a path that exists, with a method it does not serve. Empty body.
- **408** — the request timeout fired. Empty body, and no envelope: nothing handled the
  request, so nothing produced a code.
- **413** — a body over the cap for the route it was sent to. This one does carry the
  envelope, with `PAYLOAD_TOO_LARGE`, and it can come back from any route whatever the
  method, because the limit is applied before the method is matched: an oversized `POST` to
  a `GET`-only path answers 413, not 405.

## Authentication

`POST /api/auth/register` and `POST /api/auth/login` return an access token and a refresh
token. Send the access token on every operation marked as requiring it, as
`Authorization: Bearer <accessToken>`.

`POST /api/auth/refresh` consumes the refresh token presented to it and issues a fresh pair,
so replace both stored tokens with what it returns — a refresh token redeems exactly once.

`POST /api/auth/logout` consumes the refresh token presented to it and answers 204 whether
or not it was live. It does not end the access token, which is accepted until it expires;
discard both.

## Realtime

There is a WebSocket at `/ws`, and it is deliberately not a path in this document: the
contract of a socket is its frames, and OpenAPI has no vocabulary for them. Connect with the
access token offered as a subprotocol value or sent as an `Authorization` header; it is
verified before the upgrade completes. The frame shapes, the reconnect rules, and the
heartbeat are in README §Realtime WebSocket."#;

/// Build one shared error response: a description naming the codes that status can carry,
/// plus a reference to the single envelope schema every failure on this API uses.
fn envelope(description: &str) -> RefOr<Response> {
    ResponseBuilder::new()
        .description(description)
        .content(
            "application/json",
            ContentBuilder::new()
                .schema(Some(Ref::from_schema_name(ErrorBody::name())))
                .build(),
        )
        .build()
        .into()
}

macro_rules! error_responses {
    ($($name:ident => $description:literal,)*) => {
        $(
            #[doc = $description]
            pub struct $name;

            impl<'r> utoipa::ToResponse<'r> for $name {
                fn response() -> (&'r str, RefOr<Response>) {
                    (stringify!($name), envelope($description))
                }
            }
        )*
    };
}

error_responses! {
    Unauthorized => "No usable credential. `code` is `UNAUTHENTICATED` when no valid access \
        token accompanied the request, `INVALID_CREDENTIALS` when a sign-in did not \
        authenticate, `INVALID_REFRESH_TOKEN` when a presented refresh token would not \
        redeem, or `INVALID_OTP` when a password-reset code was rejected.",
    Forbidden => "Authenticated, but not entitled to this resource. `code` is `FORBIDDEN`. \
        Retrying with the same credential will not help.",
    NotFound => "No live resource matches. `code` is `NOT_FOUND`. A soft-deleted row reads \
        the same as one that never existed.",
    Conflict => "The write collided with a live row. `code` is `EMAIL_EXISTS` when a \
        registration hit an address already in use, or `CONFLICT` for any other uniqueness \
        collision. Retryable with a different value.",
    PayloadTooLarge => "The request body exceeded the cap for this route. `code` is \
        `PAYLOAD_TOO_LARGE`. The limit is applied before the method is matched, so any route \
        can answer this.",
    UnsupportedMediaType => "The uploaded file's leading bytes matched no accepted type. \
        `code` is `UNSUPPORTED_MEDIA_TYPE`. The declared content type is not consulted; \
        renaming the file will not change the answer.",
    UnprocessableEntity => "The request did not survive validation at the boundary. `code` \
        is `VALIDATION`, and `message` names the fields that failed and nothing else. A \
        malformed or wrong-typed JSON body arrives here too, not as a 415.",
    TooManyRequests => "A rate limit was exceeded. `code` is `RATE_LIMITED`. Back off and \
        retry; repeated failures on the credential endpoints lengthen the wait.",
    InternalServerError => "The request failed for a reason the caller cannot act on. `code` \
        is `INTERNAL`. The cause is logged; the body never says whether it was the database, \
        the disk, or an outbound provider.",
}

/// The `multipart/form-data` body of `POST /api/uploads`: exactly one part, named `file`.
///
/// Inlined into the operation rather than registered as a schema of its own — it describes a
/// form, not a resource, and nothing else refers to it.
#[derive(ToSchema)]
pub struct UploadForm {
    /// The file's bytes. Exactly one part with this name; a second part, a differently named
    /// part, or no part at all is a 422.
    #[schema(format = Binary)]
    pub file: String,
}

struct BearerScheme;

impl Modify for BearerScheme {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        openapi
            .components
            .get_or_insert_with(Components::default)
            .add_security_scheme(
                BEARER_SCHEME,
                SecurityScheme::Http(
                    HttpBuilder::new()
                        .scheme(HttpAuthScheme::Bearer)
                        .bearer_format("JWT")
                        .description(Some(
                            "The access token from `POST /api/auth/login` or \
                             `POST /api/auth/register`, sent as \
                             `Authorization: Bearer <accessToken>`. It expires; \
                             `POST /api/auth/refresh` issues a fresh pair.",
                        ))
                        .build(),
                ),
            );
    }
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = env!("CARGO_PKG_NAME"),
        version = env!("CARGO_PKG_VERSION"),
        description = DESCRIPTION,
    ),
    modifiers(&BearerScheme),
    tags(
        (name = "auth", description = "Registration, sign-in, token rotation, sign-out, and password reset."),
        (name = "users", description = "The signed-in account's own profile."),
        (name = "localization", description = "Public language and translation reads, and the administrator writes behind them."),
        (name = "lookups", description = "Named reference lists, one category at a time."),
        (name = "resource-keys", description = "The translation catalogue, keyed and paged, for administrators."),
        (name = "uploads", description = "File upload."),
        (name = "health", description = "Liveness and readiness probes."),
        (name = "docs", description = "This API's own description, served by the process it describes."),
    ),
    paths(
        openapi_json,
        page,
        crate::web::controllers::health::health,
        crate::web::controllers::health::ready,
        crate::web::controllers::auth::register,
        crate::web::controllers::auth::login,
        crate::web::controllers::auth::refresh,
        crate::web::controllers::auth::logout,
        crate::web::controllers::auth::forgot_password,
        crate::web::controllers::auth::reset_password,
        crate::web::controllers::users::me,
        crate::web::controllers::users::update_me,
        crate::web::controllers::localization::languages,
        crate::web::controllers::localization::resources,
        crate::web::controllers::localization::create_language,
        crate::web::controllers::localization::update_language,
        crate::web::controllers::localization::delete_language,
        crate::web::controllers::localization::set_default_language,
        crate::web::controllers::lookups::lookups,
        crate::web::controllers::lookups::create_lookup,
        crate::web::controllers::lookups::update_lookup,
        crate::web::controllers::lookups::delete_lookup,
        crate::web::controllers::resource_keys::list_resource_keys,
        crate::web::controllers::resource_keys::create_resource_key,
        crate::web::controllers::resource_keys::replace_resource_values,
        crate::web::controllers::resource_keys::delete_resource_key,
        crate::web::controllers::uploads::upload,
    ),
    components(
        schemas(
            crate::core::dtos::auth::RegisterRequest,
            crate::core::dtos::auth::LoginRequest,
            crate::core::dtos::auth::RefreshRequest,
            crate::core::dtos::auth::ForgotPasswordRequest,
            crate::core::dtos::auth::ResetPasswordRequest,
            crate::core::dtos::auth::TokenPairResponse,
            crate::core::dtos::user::UpdateProfileRequest,
            crate::core::dtos::user::UserProfileResponse,
            crate::core::dtos::localization::LanguageSummary,
            crate::core::dtos::localization::CreateLanguageRequest,
            crate::core::dtos::localization::UpdateLanguageRequest,
            crate::core::dtos::lookup::LookupSummary,
            crate::core::dtos::lookup::CreateLookupRequest,
            crate::core::dtos::lookup::UpdateLookupRequest,
            crate::core::dtos::resource::ResourceKeyDetail,
            crate::core::dtos::resource::TranslationInput,
            crate::core::dtos::resource::TranslationSet,
            crate::core::dtos::resource::CreateResourceKeyRequest,
            crate::core::dtos::resource::ReplaceTranslationsRequest,
            crate::core::dtos::page::Page<crate::core::dtos::resource::ResourceKeyDetail>,
            crate::core::dtos::upload::UploadResponse,
            crate::web::controllers::health::HealthResponse,
            crate::web::controllers::health::ReadyResponse,
            crate::web::controllers::health::ReadyChecks,
            crate::core::settings::error::ErrorCode,
            crate::core::settings::error::ErrorBody,
            crate::core::settings::error::ErrorDetail,
        ),
        responses(
            Unauthorized,
            Forbidden,
            NotFound,
            Conflict,
            PayloadTooLarge,
            UnsupportedMediaType,
            UnprocessableEntity,
            TooManyRequests,
            InternalServerError,
        ),
    ),
)]
struct ApiDoc;

/// The assembled OpenAPI 3.1 document.
pub fn document() -> utoipa::openapi::OpenApi {
    let mut document = ApiDoc::openapi();

    if document
        .info
        .license
        .as_ref()
        .is_some_and(|license| license.name.is_empty())
    {
        document.info.license = None;
    }

    document
}

/// `GET /openapi.json` — the document above, or the 404 of a path this server does not serve
/// (openapi-document technical-spec §5, §6).
///
/// 200 with the whole document on success, and nothing else: it is built from
/// [`document()`] on every call, so the response reaches neither Postgres, nor Redis, nor the
/// filesystem, and a request costs the process what the serialization costs and no more (spec
/// criterion 20).
///
/// # `docs.enabled` is read here, per request, and the route is mounted either way
///
/// The setting is read out of [`AppState`] on each call rather than closed over at assembly
/// or derived from `env`, because the alternative — mounting the route only when the setting
/// is on — would make the router's *shape* depend on configuration, and four censuses read
/// `src/web/startup.rs` for the literals it mounts (technical-spec §6). So the route is always there,
/// always charged, and answers 404 when the document is off. That is deliberately
/// indistinguishable from an unknown path: the value returned here is
/// [`AppError::NotFound`] — the same value [`not_found`](super::not_found) returns — so the
/// two envelopes are one implementation rather than two that have to be kept matching (spec
/// criterion 16).
///
/// Turning it off does not make the path cheap: the public-read limiter is a
/// `route_layer` and charges the source's budget before this handler runs, so a disabled
/// document still spends a unit before its 404. That is D72's behaviour for every public
/// read, not a rule of this route's.
///
/// # Errors
/// [`AppError::NotFound`] when `docs.enabled` is `false`. There is no other failure: nothing
/// here can fail that is not the response serializer, and that is `Json`'s to answer for — it
/// maps a serialization fault onto a 500 rather than panicking, which is the whole reason the
/// document is handed to the responder as a value instead of a pre-rendered string.
#[utoipa::path(
    get,
    path = "/openapi.json",
    tag = "docs",
    summary = "This API's own OpenAPI description",
    description = "The document you are reading, served by the process it describes. It is \
        generated from the code that answers the requests, so it cannot describe a route \
        this server does not have, and it changes only when the API does. Public, and \
        charged against the same per-source budget as the other public reads. A deployment \
        may switch it off — production does — and it then answers 404 with the same body any \
        unknown path answers, which is the only difference a client can observe.",
    responses(
        (
            status = 200,
            description = "The OpenAPI 3.1 document describing this API.",
            content_type = "application/json",
        ),
        (status = 404, response = NotFound),
        (status = 429, response = TooManyRequests),
    ),
)]
pub async fn openapi_json(
    State(state): State<AppState>,
) -> Result<Json<utoipa::openapi::OpenApi>, AppError> {
    if !state.settings.docs.enabled {
        return Err(AppError::NotFound);
    }

    Ok(Json(document()))
}

/// The page itself: one file, read into the binary at compile time and answered byte for byte.
const PAGE: &str = include_str!("docs.html");

/// The policy the page is governed by, sent on the page's own response and on nothing else
/// (technical-spec §7.4).
const CONTENT_SECURITY_POLICY: &str = concat!(
    "default-src 'none'; ",
    "script-src 'self' https://cdn.jsdelivr.net; ",
    "style-src 'self' https://cdn.jsdelivr.net 'unsafe-inline'; ",
    "img-src 'self' data:; ",
    "font-src https://cdn.jsdelivr.net; ",
    "connect-src 'self'; ",
    "frame-ancestors 'none'; ",
    "base-uri 'none'; ",
    "form-action 'none'",
);

/// `GET /docs` — the document above, rendered for a person, or the 404 of a path this server
/// does not serve (openapi-document technical-spec §7).
///
/// The only response in this tree that is not JSON, and the whole of the exception: one page,
/// one handler, no asset directory, no fallback and no second HTML route.
///
/// # What the page can and cannot do
///
/// It carries no credential and offers nowhere to put one. The renderer is a reading view —
/// it has no console that issues requests — so nothing is persisted across loads and no token
/// can be echoed back into a sample request, which are the two ways a documentation page
/// usually handles a credential badly. The one thing it fetches is `/openapi.json`, by a
/// relative path, from the origin it was served from; [`CONTENT_SECURITY_POLICY`]'s
/// `connect-src 'self'` is what holds that to one origin rather than a promise that it will.
///
/// # `docs.enabled` is read here, per request, exactly as [`openapi_json`] reads it
///
/// Same setting, same read, same value returned when it is off — [`AppError::NotFound`], which
/// is what [`not_found`](super::not_found) returns, so a disabled page and an unknown path are
/// one implementation rather than two kept in step by hand (spec criteria 16, 27). The route is
/// mounted under every value of the setting, so it is charged against the source's budget on
/// the way to its 404 like every other public read, and the censuses that read the router still
/// find it.
///
/// One page load costs **two** units of that budget: this response and the `/openapi.json` the
/// renderer fetches to have anything to show (spec criterion 28).
///
/// # Errors
/// [`AppError::NotFound`] when `docs.enabled` is `false`. Nothing else here can fail: the body
/// is a compile-time constant and both header values are checked at compile time.
#[utoipa::path(
    get,
    path = "/docs",
    tag = "docs",
    summary = "A browsable rendering of this API's description",
    description = "The reference you are reading, rendered in a browser: every operation with \
        its parameters, its request and response shapes, and the errors it can answer. The \
        page fetches the description from `/openapi.json` on this same origin and loads its \
        renderer from a public content delivery network at a pinned version, checked against \
        a hash, so a network that blocks that host will show an empty page and the raw \
        document is still available at `/openapi.json`. It is a reading view: there is no \
        console to send a request from and nowhere to enter a token, so nothing you could \
        type here is stored, sent or displayed back. Public, and charged against the same \
        per-source budget as the other public reads — a page load spends two units of it, one \
        here and one on the description. A deployment may switch the documentation off, and \
        this path then answers 404 with the body any unknown path answers.",
    responses(
        (
            status = 200,
            description = "The rendered reference.",
            content_type = "text/html",
        ),
        (status = 404, response = NotFound),
        (status = 429, response = TooManyRequests),
    ),
)]
pub async fn page(State(state): State<AppState>) -> Result<HttpResponse, AppError> {
    if !state.settings.docs.enabled {
        return Err(AppError::NotFound);
    }

    Ok((
        [
            (
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(CONTENT_SECURITY_POLICY),
            ),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ],
        Html(PAGE),
    )
        .into_response())
}

#[cfg(test)]
#[path = "../../../tests/web/controllers/docs.rs"]
mod tests;
