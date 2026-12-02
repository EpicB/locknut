//! HTTP handlers, one module per capability.

pub mod auth;
pub mod docs;
pub mod health;
pub mod localization;
pub mod lookups;
pub mod resource_keys;
pub mod uploads;
pub mod users;
pub mod ws;

use axum::Json;
use axum::extract::Query;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use validator::Validate;

use crate::core::settings::error::AppError;

/// Anything that matched no route.
pub async fn not_found() -> AppError {
    AppError::NotFound
}

/// Deserialize and validate a JSON request body at the boundary, before any service runs
/// (security §5 \[HARD\], code-style §12).
pub(crate) fn validated<T: Validate>(body: Result<Json<T>, JsonRejection>) -> Result<T, AppError> {
    validate_extracted(body.map(|Json(value)| value))
}

/// The same, for a **query string** — deserialize and validate before any service runs
/// (security §5 \[HARD\], reference-data-crud technical-spec §12).
pub(crate) fn validated_query<T: Validate>(
    query: Result<Query<T>, QueryRejection>,
) -> Result<T, AppError> {
    validate_extracted(query.map(|Query(value)| value))
}

/// The shared half of the two above: a failed extraction is a field-less 422, a failed
/// `validator` rule is a 422 naming the fields that failed.
fn validate_extracted<T: Validate, E>(extracted: Result<T, E>) -> Result<T, AppError> {
    let value = extracted.map_err(|_| AppError::Validation { fields: Vec::new() })?;
    value.validate().map_err(|errors| AppError::Validation {
        // ponytail: filter_map over the Cow, not a copy — the variant's `&'static str` forces it.
        fields: errors
            .errors()
            .keys()
            .filter_map(|key| match key {
                std::borrow::Cow::Borrowed(name) => Some(*name),
                std::borrow::Cow::Owned(_) => None,
            })
            .collect(),
    })?;
    Ok(value)
}
