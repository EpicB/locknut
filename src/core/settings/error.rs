//! The single place an error becomes an HTTP response.

use std::borrow::Cow;
use std::error::Error as _;

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use utoipa::ToSchema;

/// Every failure a handler can return.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("resource not found")]
    NotFound,

    /// A sort key the client asked for that the entity's allowlist does not resolve.
    #[error("invalid sort key")]
    InvalidSortKey {
        /// The rejected key, exactly as the client spelled it. Logged, never
        /// rendered into a response.
        key: String,
    },

    /// Anything the database or the connection pool refused.
    #[error("database error")]
    Database(#[from] sea_orm::DbErr),

    /// A registration whose email already belongs to a live account.
    #[error("email already registered")]
    EmailExists,

    /// A write a unique constraint refused, because a live row already holds the value
    /// (reference-data-crud technical-spec §11).
    #[error("conflict")]
    Conflict,

    /// A sign-in that did not authenticate — unknown email **or** wrong password, the
    /// two made deliberately indistinguishable.
    #[error("invalid credentials")]
    InvalidCredentials,

    /// An authenticated route reached without a usable access token — absent,
    /// malformed, or expired, all collapsed to one answer at the extractor
    /// (technical-spec §9).
    #[error("unauthenticated")]
    Unauthenticated,

    /// A refresh that did not redeem — the presented token is unknown, expired, or
    /// already consumed (technical-spec §8).
    #[error("invalid refresh token")]
    InvalidRefreshToken,

    /// A password reset that did not authenticate the emailed one-time code — the
    /// account is unknown, it has no live code, the code is wrong, expired, already
    /// consumed, or its attempt budget is spent (password-reset technical-spec §6, §11).
    #[error("invalid one-time code")]
    InvalidOtp,

    /// A verified caller who is not entitled to the resource — insufficient role, or
    /// not the owning account (technical-spec §10).
    #[error("forbidden")]
    Forbidden,

    /// Input rejected at the HTTP boundary, before any service ran (technical-spec §11,
    /// security §5).
    #[error("validation failed")]
    Validation {
        /// The failing fields, by their static DTO names. Logged, never rendered into
        /// a response body.
        fields: Vec<&'static str>,
    },

    /// A caller past a rate-limit threshold (technical-spec §13, security §9).
    #[error("rate limited")]
    RateLimited,

    /// A request body over the cap the surface it was sent to enforces
    /// (file-upload technical-spec §4, §14.2).
    #[error("payload too large")]
    PayloadTooLarge,

    /// An upload whose leading bytes match no entry in the content-type allowlist
    /// (file-upload technical-spec §7.1, §14.2).
    #[error("unsupported media type")]
    UnsupportedMediaType,

    /// Anything the filesystem refused on the upload write path (file-upload
    /// technical-spec §14.2).
    #[error("storage error")]
    Storage(#[from] std::io::Error),

    /// A notification a channel would not take — a message this process could not assemble,
    /// or a provider that refused one (outbound-notifications technical-spec §14).
    #[error("{channel} notification failed")]
    Notify {
        /// The channel that refused: `"email"`, `"sms"`. `&'static str` so it cannot become
        /// anything else — see the variant's doc.
        channel: &'static str,
    },

    /// A fault inside the service that is not the database's, the disk's or a notification
    /// provider's (edge-hardening technical-spec §5).
    #[error("internal error")]
    Internal {
        /// What failed, in fixed text this codebase wrote. Logged, never rendered into a
        /// response.
        cause: &'static str,
    },
}

/// The stable string a client branches on.
///
/// Distinct from the HTTP status: several errors can share a status while remaining
/// separately actionable. Clients match on this, never on the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    NotFound,
    /// The sort key the request asked to order by is not one this endpoint allows.
    /// Retryable by the client, with a different key.
    InvalidSortKey,
    /// A registration collided with a live account's email. Retryable with a different
    /// address, or by signing in.
    EmailExists,
    /// A write collided with a live row on a unique constraint. Retryable with a
    /// different value; the code names neither the constraint nor the colliding value
    /// (see [`AppError::Conflict`]). Distinct from [`ErrorCode::EmailExists`], which
    /// shares its status and is deliberately kept separate.
    Conflict,
    /// A sign-in did not authenticate. Deliberately coarse — an unknown email and a
    /// wrong password share it (see [`AppError::InvalidCredentials`]).
    InvalidCredentials,
    /// No usable access token accompanied a request to an authenticated route.
    Unauthenticated,
    /// A presented refresh token would not redeem — unknown, expired, or spent.
    InvalidRefreshToken,
    /// A presented password-reset code did not authenticate. Deliberately coarse — six
    /// causes share it (see [`AppError::InvalidOtp`]). Distinct from
    /// [`ErrorCode::InvalidCredentials`] only so the client can word it for a screen
    /// where no password was typed.
    InvalidOtp,
    /// A verified caller lacks entitlement to the resource. Not retryable by retrying.
    Forbidden,
    /// Input failed validation at the HTTP boundary. Retryable once corrected.
    Validation,
    /// A rate-limit threshold was exceeded. Retryable after a back-off.
    RateLimited,
    /// The request body exceeded the cap for the surface it was sent to. Retryable with a
    /// smaller body; the code names no number (see [`AppError::PayloadTooLarge`]).
    PayloadTooLarge,
    /// An upload's leading bytes matched no allowlisted type. Not retryable with the same
    /// file; the code names neither the type detected nor the types accepted (see
    /// [`AppError::UnsupportedMediaType`]).
    UnsupportedMediaType,
    /// Coarse on purpose. Everything a client cannot act on differently shares it —
    /// [`AppError::Database`], [`AppError::Storage`], [`AppError::Notify`] and
    /// [`AppError::Internal`] all render it, so the body does not say whether the failure was
    /// in the database, on the disk, on the way to a notification provider, or elsewhere in
    /// the service.
    Internal,
}

impl AppError {
    fn code(&self) -> ErrorCode {
        match self {
            Self::NotFound => ErrorCode::NotFound,
            Self::InvalidSortKey { .. } => ErrorCode::InvalidSortKey,
            Self::Database(_) => ErrorCode::Internal,
            Self::EmailExists => ErrorCode::EmailExists,
            Self::Conflict => ErrorCode::Conflict,
            Self::InvalidCredentials => ErrorCode::InvalidCredentials,
            Self::Unauthenticated => ErrorCode::Unauthenticated,
            Self::InvalidRefreshToken => ErrorCode::InvalidRefreshToken,
            Self::InvalidOtp => ErrorCode::InvalidOtp,
            Self::Forbidden => ErrorCode::Forbidden,
            Self::Validation { .. } => ErrorCode::Validation,
            Self::RateLimited => ErrorCode::RateLimited,
            Self::PayloadTooLarge => ErrorCode::PayloadTooLarge,
            Self::UnsupportedMediaType => ErrorCode::UnsupportedMediaType,
            Self::Storage(_) => ErrorCode::Internal,
            Self::Notify { .. } => ErrorCode::Internal,
            Self::Internal { .. } => ErrorCode::Internal,
        }
    }

    fn status(&self) -> StatusCode {
        match self {
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::InvalidSortKey { .. } => StatusCode::BAD_REQUEST,
            Self::Database(_) | Self::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Self::EmailExists | Self::Conflict => StatusCode::CONFLICT,
            Self::InvalidCredentials
            | Self::Unauthenticated
            | Self::InvalidRefreshToken
            | Self::InvalidOtp => StatusCode::UNAUTHORIZED,
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::Validation { .. } => StatusCode::UNPROCESSABLE_ENTITY,
            Self::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            Self::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::UnsupportedMediaType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::Notify { .. } => StatusCode::INTERNAL_SERVER_ERROR,
            Self::Internal { .. } => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Every error beneath this one, rendered into a single log field.
    pub(crate) fn source_chain(&self) -> Option<String> {
        let mut current = self.source()?;
        let mut rendered = current.to_string();

        while let Some(next) = current.source() {
            rendered.push_str(": ");
            rendered.push_str(&next.to_string());
            current = next;
        }

        Some(rendered)
    }

    /// The diagnostic detail for this error's log line — the value it rejected, or the
    /// fields that failed — when there is one.
    fn log_detail(&self) -> Option<Cow<'_, str>> {
        match self {
            Self::NotFound
            | Self::Database(_)
            | Self::EmailExists
            | Self::Conflict
            | Self::InvalidCredentials
            | Self::Unauthenticated
            | Self::InvalidRefreshToken
            | Self::InvalidOtp
            | Self::Forbidden
            | Self::RateLimited
            | Self::PayloadTooLarge
            | Self::UnsupportedMediaType
            | Self::Storage(_) => None,
            Self::InvalidSortKey { key } => Some(Cow::Borrowed(key)),
            Self::Validation { fields } => Some(Cow::Owned(fields.join(", "))),
            Self::Notify { channel } => Some(Cow::Borrowed(*channel)),
            Self::Internal { cause } => Some(Cow::Borrowed(*cause)),
        }
    }
}

/// The error envelope. Stable across every endpoint.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ErrorBody {
    /// The failure. Present on every error response, at every status, and the only member.
    error: ErrorDetail,
}

/// The envelope's single member: the code a client branches on and a message it may show.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ErrorDetail {
    /// What went wrong, as a stable identifier to branch on.
    code: ErrorCode,

    /// A short human-readable explanation, for a developer or a log. Prose, not a contract:
    /// it may be reworded at any time, and it never carries a submitted value.
    message: String,
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = self.status();
        let code = self.code();

        let source = self.source_chain().unwrap_or_default();
        let detail = self.log_detail().unwrap_or_default();

        if status.is_server_error() {
            tracing::error!(error = %self, source = %source, detail = %detail, code = ?code, "request failed");
        } else {
            tracing::debug!(error = %self, source = %source, detail = %detail, code = ?code, "request rejected");
        }

        let body = ErrorBody {
            error: ErrorDetail {
                code,
                message: self.to_string(),
            },
        };

        (status, Json(body)).into_response()
    }
}

#[cfg(test)]
#[path = "../../../tests/core/settings/error.rs"]
mod tests;
