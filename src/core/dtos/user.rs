//! Profile DTOs — the bodies the `GET`/`PUT /api/users/me` handlers exchange
//! (technical-spec §11).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use validator::Validate;

use crate::core::entities::user;
use crate::core::enums::UserRole;

/// A profile update: the new display name, and nothing else.
///
/// Any other field is rejected rather than ignored, so a client that tries to set its own
/// `role` or `email` here is told no.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateProfileRequest {
    /// The new display name: 1 to 200 characters, and not blank.
    #[validate(length(min = 1, max = 200))]
    pub full_name: String,
}

/// An account's profile: the five fields safe to show, and never a password hash.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserProfileResponse {
    /// The account's numeric identifier.
    pub id: i64,

    /// The account email.
    pub email: String,

    /// The display name.
    pub full_name: String,

    /// The account role, lower case: `"user"` or `"admin"`.
    pub role: String,

    /// When the account was created, as an RFC 3339 timestamp in UTC.
    pub created_on: DateTime<Utc>,
}

/// Maps a `user::Model` onto the safe wire profile, picking only the five non-secret fields.
impl From<user::Model> for UserProfileResponse {
    fn from(model: user::Model) -> Self {
        let role = match model.user_type {
            UserRole::User => "user",
            UserRole::Admin => "admin",
        };

        Self {
            id: model.user_id,
            email: model.email,
            full_name: model.full_name,
            role: role.to_owned(),
            created_on: model.created_on,
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/core/dtos/user.rs"]
mod tests;
