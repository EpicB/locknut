//! The caller's own-profile contract.

use async_trait::async_trait;

use crate::core::entities::user;
use crate::core::settings::error::AppError;
use crate::core::settings::session::SessionContext;

/// The caller's own profile — read and display-name update (technical-spec §6, §10, §11).
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait IUserService: Send + Sync {
    /// Load the profile for `user_id`.
    ///
    /// # Errors
    /// [`AppError::NotFound`] (404) when no live account has that id; [`AppError::Database`]
    /// (500) for a persistence fault.
    async fn get_by_id(
        &self,
        session: &SessionContext,
        user_id: i64,
    ) -> Result<user::Model, AppError>;

    /// Update the display name of `user_id`, returning the updated row.
    ///
    /// # Errors
    /// [`AppError::Forbidden`] (403) when the caller does not own the row;
    /// [`AppError::NotFound`] (404) when the account does not exist; [`AppError::Database`]
    /// (500) for a persistence fault.
    async fn update_profile(
        &self,
        session: &SessionContext,
        user_id: i64,
        full_name: &str,
    ) -> Result<user::Model, AppError>;
}

/// Compile-time proof that [`IUserService`] is dyn-compatible (object-safe).
const _ASSERT_DYN: fn(&dyn IUserService) = |_| {};

#[cfg(test)]
#[path = "../../../../tests/core/services/general/user.rs"]
mod tests;
