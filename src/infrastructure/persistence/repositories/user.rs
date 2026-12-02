//! The session-version bump — `Repository<user::Entity, C>::bump_session_version`
//! (spec 2026-11-23-session-revocation §2, Amendment 1; D66, D108).

use chrono::Utc;
use sea_orm::sea_query::{Expr, ExprTrait};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter};

use crate::core::entities::user;
use crate::core::settings::error::AppError;
use crate::infrastructure::persistence::repositories::repository::Repository;
use crate::infrastructure::persistence::repositories::traits::RepositoryEntity;

impl<C: ConnectionTrait> Repository<user::Entity, C> {
    /// Moves `user_id`'s session version on by one, in one `UPDATE` that adds 1 in the database
    /// and stamps `updated_on` and `updated_by` as [`update`](Self::update) does, and returns the
    /// rows affected. It is the one way the version moves: a write that sets the version from a
    /// value read earlier loses any increment committed in between.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if the update fails.
    pub async fn bump_session_version(&self, user_id: i64) -> Result<u64, AppError> {
        let mut bump = user::Entity::update_many().col_expr(
            user::Column::SessionVersion,
            Expr::col(user::Column::SessionVersion).add(1),
        );
        if let Some(columns) = user::Entity::updation_columns() {
            bump = bump
                .col_expr(columns.timestamp, Expr::val(Utc::now()))
                .col_expr(
                    columns.author,
                    Expr::val(self.session.actor_id().to_owned()),
                );
        }

        let bumped = bump
            .filter(user::Column::UserId.eq(user_id))
            .exec(&self.connection)
            .await?;

        Ok(bumped.rows_affected)
    }
}
