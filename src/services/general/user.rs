//! `UserService` — the [`IUserService`] impl behind the profile read and the display-name
//! update (technical-spec §6, §10).

use async_trait::async_trait;
use sea_orm::ActiveValue::Set;
use sea_orm::ColumnTrait;

use crate::core::entities::user;
use crate::core::services::general::user::IUserService;
use crate::core::settings::error::AppError;
use crate::core::settings::session::SessionContext;
use crate::infrastructure::persistence::{Q, RepositoryFactory};

/// The profile service: the pool factory, and nothing else. Every operation builds a fresh
/// per-request repository from it, so a write is stamped by the acting session rather than a
/// boot session (CLAUDE rule 7).
pub struct UserService {
    db: RepositoryFactory,
}

impl UserService {
    /// Build the service over the pool factory.
    pub fn new(db: RepositoryFactory) -> Self {
        Self { db }
    }
}

#[async_trait]
impl IUserService for UserService {
    async fn get_by_id(
        &self,
        session: &SessionContext,
        user_id: i64,
    ) -> Result<user::Model, AppError> {
        self.db
            .repository::<user::Entity>(session)
            .get_single(Q::<user::Entity>::new().filter(user::Column::UserId.eq(user_id)))
            .await?
            .ok_or(AppError::NotFound)
    }

    async fn update_profile(
        &self,
        session: &SessionContext,
        user_id: i64,
        full_name: &str,
    ) -> Result<user::Model, AppError> {
        if session.actor_id() != user_id.to_string() {
            return Err(AppError::Forbidden);
        }

        let repo = self.db.repository::<user::Entity>(session);

        repo.get_single(Q::<user::Entity>::new().filter(user::Column::UserId.eq(user_id)))
            .await?
            .ok_or(AppError::NotFound)?;

        let model = user::ActiveModel {
            user_id: Set(user_id),
            full_name: Set(full_name.to_owned()),
            ..Default::default()
        };
        repo.update(model).await
    }
}

#[cfg(test)]
#[path = "../../../tests/services/general/user.rs"]
mod tests;
