//! The transaction-backed unit of work — the port of `UnitOfWork.cs` (D17).

use sea_orm::{DatabaseConnection, DatabaseExecutor, DatabaseTransaction};

use crate::core::settings::error::AppError;
use crate::core::settings::session::SessionContext;
use crate::infrastructure::persistence::repositories::repository::Repository;
use crate::infrastructure::persistence::repositories::traits::RepositoryEntity;

/// One database transaction, and the repositories enlisted in it (D17).
pub struct UnitOfWork {
    /// The open transaction. `Some` for a live unit of work; `None` once committed or
    /// rolled back, which is how [`Drop`] tells a finished one from an abandoned one.
    transaction: Option<DatabaseTransaction>,
    /// A clone of the pool handle, used only by [`repository`](Self::repository)'s
    /// unreachable `None` branch so that method can stay infallible without a panic.
    /// See the module docs.
    connection: DatabaseConnection,
}

impl UnitOfWork {
    /// Wraps an open transaction and a pool-handle fallback.
    pub(crate) fn new(transaction: DatabaseTransaction, connection: DatabaseConnection) -> Self {
        Self {
            transaction: Some(transaction),
            connection,
        }
    }

    /// A repository for `E` enlisted in this transaction, stamping writes as `session`.
    pub fn repository<E: RepositoryEntity>(
        &self,
        session: &SessionContext,
    ) -> Repository<E, DatabaseExecutor<'_>> {
        let executor = match self.transaction.as_ref() {
            Some(transaction) => DatabaseExecutor::from(transaction),
            None => {
                tracing::error!(
                    "UnitOfWork::repository was called after the transaction closed; this is \
                     unreachable while the borrow checker holds, and the returned repository \
                     runs against the pool outside any transaction"
                );
                DatabaseExecutor::from(&self.connection)
            }
        };
        Repository::new(executor, session.clone())
    }

    /// Commits the transaction. The unit of work is consumed.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if the commit fails; the transaction's work is then
    /// discarded.
    pub async fn save_changes(mut self) -> Result<(), AppError> {
        if let Some(transaction) = self.transaction.take() {
            transaction.commit().await?;
        }
        Ok(())
    }

    /// Rolls the transaction back. The unit of work is consumed.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if issuing the rollback fails. Either way the
    /// uncommitted work does not persist.
    pub async fn rollback(mut self) -> Result<(), AppError> {
        if let Some(transaction) = self.transaction.take() {
            transaction.rollback().await?;
        }
        Ok(())
    }
}

impl Drop for UnitOfWork {
    /// The abandonment backstop, and honestly only that (technical-spec §9).
    fn drop(&mut self) {
        if self.transaction.is_some() {
            tracing::error!(
                "a UnitOfWork was dropped without save_changes() or rollback(); the \
                 transaction is rolled back and its work discarded. A code path returned \
                 without deciding the transaction's fate"
            );
        }
    }
}
