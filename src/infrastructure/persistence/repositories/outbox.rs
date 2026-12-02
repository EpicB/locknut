//! The outbox claim — `Repository<outbox_message::Entity, C>::claim_next`
//! (spec 2026-09-21-background-task-runner §5, §6; D66).

use chrono::{DateTime, Utc};
use sea_orm::sea_query::{Expr, ExprTrait};
use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, DbErr, EntityTrait, QueryFilter, RuntimeErr,
};

use crate::core::entities::outbox_message;
use crate::core::settings::error::AppError;
use crate::infrastructure::persistence::repositories::query::QueryOptions;
use crate::infrastructure::persistence::repositories::repository::Repository;

impl<C: ConnectionTrait> Repository<outbox_message::Entity, C> {
    /// Claims the oldest message due at `now`, leasing it until `lease_until`.
    ///
    /// # Errors
    /// Returns the coarse internal [`AppError::Database`] — a 500-class server fault with a
    /// fixed message, after `web/extensions/jwt.rs::sign`'s precedent for an unrepresentable expiry —
    /// when `lease_until` is not **strictly** later than `now`. A claim whose new
    /// `next_attempt_at` still satisfies the due predicate excludes nobody: every other
    /// worker would claim the same row on its next tick, so the one guarantee this method
    /// sells would be silently absent. It is refused before any statement is issued, because
    /// the caller computing it has a defect (an arithmetic overflow on `now + lease`, or a
    /// zero lease that `validate_worker` should have rejected) and the row is better left
    /// alone. No new [`AppError`] variant: this is not a condition a client can cause or a
    /// handler can render.
    ///
    /// Also returns [`AppError::Database`] if the candidate read or the guarded update fails.
    pub async fn claim_next(
        &self,
        now: DateTime<Utc>,
        lease_until: DateTime<Utc>,
    ) -> Result<Option<outbox_message::Model>, AppError> {
        if lease_until <= now {
            return Err(lease_does_not_exclude());
        }

        let Some(candidate) = self
            .get_single(
                QueryOptions::<outbox_message::Entity>::new()
                    .filter(due_at(now))
                    .order_asc(outbox_message::Column::NextAttemptAt),
            )
            .await?
        else {
            return Ok(None);
        };

        let claimed = outbox_message::Entity::update_many()
            .col_expr(
                outbox_message::Column::Attempts,
                Expr::col(outbox_message::Column::Attempts).add(1),
            )
            .col_expr(
                outbox_message::Column::NextAttemptAt,
                Expr::val(lease_until),
            )
            .filter(outbox_message::Column::OutboxMessageId.eq(candidate.outbox_message_id))
            .filter(due_at(now))
            .exec_with_returning(&self.connection)
            .await?;

        Ok(claimed.into_iter().next())
    }
}

/// The due predicate: `delivered_at IS NULL AND failed_at IS NULL AND next_attempt_at <= now`.
fn due_at(now: DateTime<Utc>) -> Condition {
    Condition::all()
        .add(outbox_message::Column::DeliveredAt.is_null())
        .add(outbox_message::Column::FailedAt.is_null())
        .add(outbox_message::Column::NextAttemptAt.lte(now))
}

/// The refusal for a lease that would not exclude another claimer.
fn lease_does_not_exclude() -> AppError {
    AppError::Database(DbErr::Conn(RuntimeErr::Internal(
        "outbox claim refused as an internal server fault: the lease must end strictly \
         after the instant the claim is judged against, or the claimed row stays due and \
         the claim excludes no other worker"
            .to_owned(),
    )))
}

#[cfg(test)]
#[path = "../../../../tests/infrastructure/persistence/repositories/outbox.rs"]
mod tests;
