//! The generic repository — the port of `BaseRepository.cs` (D14, D16).

use std::marker::PhantomData;

use chrono::{DateTime, Utc};
use sea_orm::sea_query::{Expr, ExprTrait, JoinType};
use sea_orm::{
    ActiveModelBehavior, ActiveModelTrait, ColumnTrait, Condition, ConnectionTrait,
    DatabaseConnection, EntityTrait, FromQueryResult, IntoActiveModel, PaginatorTrait, QueryFilter,
    QueryOrder, QuerySelect, Select, TransactionTrait, Value,
};
use subtle::ConstantTimeEq;

use crate::core::entities::{password_reset_code, refresh_token};
use crate::core::settings::error::AppError;
use crate::core::settings::session::SessionContext;
use crate::infrastructure::persistence::repositories::query::{DataTable, QueryOptions};
use crate::infrastructure::persistence::repositories::traits::RepositoryEntity;
use crate::infrastructure::persistence::repositories::unit_of_work::UnitOfWork;

/// The one repository, generic over entity `E` and connection kind `C`.
pub struct Repository<E: RepositoryEntity, C: ConnectionTrait = DatabaseConnection> {
    /// The connection or transaction every statement runs against. Owned when it is a
    /// pool handle (cheap to clone), borrowed when it is a transaction.
    pub(in crate::infrastructure::persistence) connection: C,
    /// Who is acting, for audit stamping. Empty author when unauthenticated.
    pub(in crate::infrastructure::persistence) session: SessionContext,
    /// Pins `E` without holding a value of it.
    entity: PhantomData<E>,
}

impl<E: RepositoryEntity, C: ConnectionTrait> Repository<E, C> {
    /// Builds a repository over `connection`, stamping writes as `session`.
    pub fn new(connection: C, session: SessionContext) -> Self {
        Self {
            connection,
            session,
            entity: PhantomData,
        }
    }
}

/// Owns the pool, lives in `AppState`, and hands out per-request repositories.
#[derive(Clone)]
pub struct RepositoryFactory {
    /// The one pool the process owns. Cloning shares it; it is never handed out raw.
    connection: DatabaseConnection,
}

impl RepositoryFactory {
    /// Wraps the process's pool. Called once, from `AppState` construction at startup.
    pub fn new(connection: DatabaseConnection) -> Self {
        Self { connection }
    }

    /// A pooled repository for `E`, stamping writes as `session`.
    pub fn repository<E: RepositoryEntity>(
        &self,
        session: &SessionContext,
    ) -> Repository<E, DatabaseConnection> {
        Repository::new(self.connection.clone(), session.clone())
    }

    /// Opens a transaction and wraps it in a [`UnitOfWork`] (D17).
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if the transaction cannot be started.
    pub async fn begin_transaction(&self) -> Result<UnitOfWork, AppError> {
        let transaction = self.connection.begin().await?;
        Ok(UnitOfWork::new(transaction, self.connection.clone()))
    }

    /// `SELECT 1` against the pool. Backs the readiness endpoint.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if the pool cannot answer, which is exactly the
    /// signal `/health/ready` reports as a degraded dependency (technical-spec §11).
    pub async fn ping(&self) -> Result<(), AppError> {
        self.connection.ping().await?;
        Ok(())
    }
}

impl<E: RepositoryEntity, C: ConnectionTrait> Repository<E, C> {
    /// The base `SELECT` for a read: the caller's filter, its joins, and — this is the
    /// load-bearing line — the D16 soft-delete predicate.
    fn filtered_select(&self, opts: &QueryOptions<E>) -> Select<E> {
        let mut query = E::find().filter(opts.condition().clone());

        for relation in opts.joins() {
            query = query.join(JoinType::InnerJoin, relation.clone());
        }

        if !opts.includes_deleted()
            && let Some(columns) = E::soft_delete_columns()
        {
            query = query.filter(columns.is_deleted.eq(false));
        }

        query
    }

    /// [`filtered_select`](Self::filtered_select) plus the caller's `ORDER BY`, in the
    /// order the builder recorded them.
    fn ordered_select(&self, opts: &QueryOptions<E>) -> Select<E> {
        let mut query = self.filtered_select(opts);
        for (column, order) in opts.orderings() {
            query = query.order_by(*column, order.clone());
        }
        query
    }

    /// [`ordered_select`](Self::ordered_select) plus `OFFSET` / `LIMIT`.
    fn paged_select(&self, opts: &QueryOptions<E>) -> Select<E> {
        self.ordered_select(opts)
            .offset(opts.offset())
            .limit(opts.limit())
    }

    /// The first row matching `opts`, or `None`.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if the query fails.
    pub async fn get_single(
        &self,
        opts: impl Into<QueryOptions<E>>,
    ) -> Result<Option<E::Model>, AppError> {
        let opts = opts.into();
        Ok(self.ordered_select(&opts).one(&self.connection).await?)
    }

    /// Every row matching `opts`, filtered, ordered, and paged.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if the query fails.
    pub async fn get_list(
        &self,
        opts: impl Into<QueryOptions<E>>,
    ) -> Result<Vec<E::Model>, AppError> {
        let opts = opts.into();
        Ok(self.paged_select(&opts).all(&self.connection).await?)
    }
}

impl<E: RepositoryEntity, C: ConnectionTrait> Repository<E, C> {
    /// The first matching row deserialized into `T`, or `None`.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if the query fails or a column cannot be mapped
    /// onto `T`.
    pub async fn get_single_as<T>(
        &self,
        opts: impl Into<QueryOptions<E>>,
    ) -> Result<Option<T>, AppError>
    where
        T: FromQueryResult,
    {
        let opts = opts.into();
        Ok(self
            .ordered_select(&opts)
            .into_model::<T>()
            .one(&self.connection)
            .await?)
    }

    /// Every matching row deserialized into `T`.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if the query fails or a column cannot be mapped
    /// onto `T`.
    pub async fn get_list_as<T>(&self, opts: impl Into<QueryOptions<E>>) -> Result<Vec<T>, AppError>
    where
        T: FromQueryResult,
    {
        let opts = opts.into();
        Ok(self
            .paged_select(&opts)
            .into_model::<T>()
            .all(&self.connection)
            .await?)
    }
}

impl<E: RepositoryEntity, C: ConnectionTrait> Repository<E, C> {
    /// A page of `T` plus the total number of matching rows *before* pagination.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if either statement fails.
    pub async fn get_data_table<T>(
        &self,
        opts: impl Into<QueryOptions<E>>,
    ) -> Result<DataTable<T>, AppError>
    where
        T: FromQueryResult,
        E::Model: Send + Sync,
    {
        let opts = opts.into();

        let total_count = self.filtered_select(&opts).count(&self.connection).await?;

        let data = self
            .paged_select(&opts)
            .into_model::<T>()
            .all(&self.connection)
            .await?;

        Ok(DataTable { data, total_count })
    }

    /// Whether any row matches `opts`.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if the query fails.
    pub async fn any(&self, opts: impl Into<QueryOptions<E>>) -> Result<bool, AppError> {
        let opts = opts.into();
        Ok(self
            .filtered_select(&opts)
            .one(&self.connection)
            .await?
            .is_some())
    }

    /// How many rows match `opts`, ignoring paging.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if the query fails.
    pub async fn count(&self, opts: impl Into<QueryOptions<E>>) -> Result<u64, AppError>
    where
        E::Model: Send + Sync,
    {
        let opts = opts.into();
        Ok(self.filtered_select(&opts).count(&self.connection).await?)
    }
}

impl<E: RepositoryEntity, C: ConnectionTrait> Repository<E, C> {
    /// Stamps `created_on = now` and `created_by = session author` when the entity
    /// declares [`RepositoryEntity::creation_columns`]; a no-op otherwise.
    fn stamp_creation(&self, model: &mut E::ActiveModel) -> Result<(), AppError>
    where
        E::ActiveModel: ActiveModelTrait<Entity = E>,
    {
        if let Some(columns) = E::creation_columns() {
            model.try_set(columns.timestamp, Value::from(Utc::now()))?;
            model.try_set(
                columns.author,
                Value::from(self.session.actor_id().to_owned()),
            )?;
        }
        Ok(())
    }

    /// Stamps `updated_on = now` and `updated_by = session author` when the entity
    /// declares [`RepositoryEntity::updation_columns`]; a no-op otherwise. As
    /// [`stamp_creation`](Self::stamp_creation), fallibly.
    fn stamp_updation(&self, model: &mut E::ActiveModel) -> Result<(), AppError>
    where
        E::ActiveModel: ActiveModelTrait<Entity = E>,
    {
        if let Some(columns) = E::updation_columns() {
            model.try_set(columns.timestamp, Value::from(Utc::now()))?;
            model.try_set(
                columns.author,
                Value::from(self.session.actor_id().to_owned()),
            )?;
        }
        Ok(())
    }

    /// Inserts `model`, stamping creation audit columns first, and returns the inserted
    /// row.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if stamping or the insert fails.
    pub async fn add(&self, mut model: E::ActiveModel) -> Result<E::Model, AppError>
    where
        E::ActiveModel: ActiveModelTrait<Entity = E> + ActiveModelBehavior + Send,
        E::Model: IntoActiveModel<E::ActiveModel>,
    {
        self.stamp_creation(&mut model)?;
        Ok(model.insert(&self.connection).await?)
    }

    /// Inserts each of `models` in order on the same connection, returning every
    /// inserted row.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] on the first insert that fails.
    pub async fn add_range(&self, models: Vec<E::ActiveModel>) -> Result<Vec<E::Model>, AppError>
    where
        E::ActiveModel: ActiveModelTrait<Entity = E> + ActiveModelBehavior + Send,
        E::Model: IntoActiveModel<E::ActiveModel>,
    {
        let mut inserted = Vec::with_capacity(models.len());
        for model in models {
            inserted.push(self.add(model).await?);
        }
        Ok(inserted)
    }

    /// Updates `model`, stamping update audit columns first, and returns the updated
    /// row.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if stamping or the update fails, including when no
    /// row matches the model's primary key.
    pub async fn update(&self, mut model: E::ActiveModel) -> Result<E::Model, AppError>
    where
        E::ActiveModel: ActiveModelTrait<Entity = E> + ActiveModelBehavior + Send,
        E::Model: IntoActiveModel<E::ActiveModel>,
    {
        self.stamp_updation(&mut model)?;
        Ok(model.update(&self.connection).await?)
    }
}

impl<E: RepositoryEntity, C: ConnectionTrait> Repository<E, C> {
    /// Deletes `model`, soft or hard.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if the underlying update or delete fails.
    pub async fn delete(&self, model: E::ActiveModel, hard: bool) -> Result<bool, AppError>
    where
        E::ActiveModel: ActiveModelTrait<Entity = E> + ActiveModelBehavior + Send,
        E::Model: IntoActiveModel<E::ActiveModel>,
    {
        if !hard && let Some(columns) = E::soft_delete_columns() {
            let mut model = model;
            model.try_set(columns.is_deleted, Value::from(true))?;
            model.try_set(columns.deleted_on, Value::from(Utc::now()))?;
            self.update(model).await?;
            return Ok(true);
        }

        let result = model.delete(&self.connection).await?;
        Ok(result.rows_affected > 0)
    }

    /// Deletes each of `models`, soft or hard, returning how many were affected.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] on the first delete that fails.
    pub async fn delete_range(
        &self,
        models: Vec<E::ActiveModel>,
        hard: bool,
    ) -> Result<u64, AppError>
    where
        E::ActiveModel: ActiveModelTrait<Entity = E> + ActiveModelBehavior + Send,
        E::Model: IntoActiveModel<E::ActiveModel>,
    {
        let mut affected = 0;
        for model in models {
            if self.delete(model, hard).await? {
                affected += 1;
            }
        }
        Ok(affected)
    }
}

impl<E: RepositoryEntity, C: ConnectionTrait> Repository<E, C> {
    /// Stamps every element's creation audit, then inserts them in **one** multi-row
    /// `INSERT`. Returns the number of rows inserted.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if stamping or the insert fails.
    pub async fn bulk_insert(&self, mut models: Vec<E::ActiveModel>) -> Result<u64, AppError>
    where
        E::ActiveModel: ActiveModelTrait<Entity = E>,
    {
        if models.is_empty() {
            return Ok(0);
        }
        for model in &mut models {
            self.stamp_creation(model)?;
        }
        Ok(E::insert_many(models)
            .exec_without_returning(&self.connection)
            .await?)
    }

    /// Stamps every element's update audit, then issues `n` `UPDATE` statements on the
    /// connection. Returns the number updated.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] on the first update that fails. Earlier updates in
    /// the batch are already applied unless a unit of work rolls them back.
    pub async fn bulk_update(&self, models: Vec<E::ActiveModel>) -> Result<u64, AppError>
    where
        E::ActiveModel: ActiveModelTrait<Entity = E> + ActiveModelBehavior + Send,
        E::Model: IntoActiveModel<E::ActiveModel>,
    {
        let mut updated = 0;
        for model in models {
            self.update(model).await?;
            updated += 1;
        }
        Ok(updated)
    }
}

impl<C: ConnectionTrait> Repository<refresh_token::Entity, C> {
    /// Atomically consumes the *live* `refresh_tokens` row addressed by `token_hash`.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if the guarded update fails.
    pub async fn consume_if_live(
        &self,
        token_hash: &str,
    ) -> Result<Option<refresh_token::Model>, AppError> {
        let now = Utc::now();

        let consumed = refresh_token::Entity::update_many()
            .col_expr(refresh_token::Column::ConsumedAt, Expr::val(now))
            .filter(refresh_token::Column::TokenHash.eq(token_hash))
            .filter(refresh_token::Column::ConsumedAt.is_null())
            .filter(refresh_token::Column::ExpiresAt.gt(now))
            .exec_with_returning(&self.connection)
            .await?;

        Ok(consumed.into_iter().next())
    }

    /// Revokes every un-redeemed `refresh_tokens` row for `user_id`, returning how many
    /// rows died.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if the update fails.
    pub async fn revoke_all_for_user(&self, user_id: i64) -> Result<u64, AppError> {
        let revoked = refresh_token::Entity::update_many()
            .col_expr(refresh_token::Column::ConsumedAt, Expr::val(Utc::now()))
            .filter(refresh_token::Column::UserId.eq(user_id))
            .filter(refresh_token::Column::ConsumedAt.is_null())
            .exec(&self.connection)
            .await?;

        Ok(revoked.rows_affected)
    }
}

impl<C: ConnectionTrait> Repository<password_reset_code::Entity, C> {
    /// Kills every un-consumed reset code for `user_id`, returning how many rows died.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if the update fails.
    pub async fn supersede_live_for_user(&self, user_id: i64) -> Result<u64, AppError> {
        let superseded = password_reset_code::Entity::update_many()
            .col_expr(
                password_reset_code::Column::ConsumedAt,
                Expr::val(Utc::now()),
            )
            .filter(password_reset_code::Column::UserId.eq(user_id))
            .filter(password_reset_code::Column::ConsumedAt.is_null())
            .exec(&self.connection)
            .await?;

        Ok(superseded.rows_affected)
    }

    /// Presents `code_hash` against `user_id`'s live codes: consumes and returns the row it
    /// matches, or charges the failed attempt against every live row and returns `None`.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if the read, the guarded redeem, or the charge fails.
    pub async fn charge_attempt_and_consume_match(
        &self,
        user_id: i64,
        code_hash: &str,
        max_attempts: u32,
    ) -> Result<Option<password_reset_code::Model>, AppError> {
        let now = Utc::now();

        let live = self
            .get_list(
                QueryOptions::<password_reset_code::Entity>::new()
                    .filter(live_codes_for(user_id, now))
                    .order_asc(password_reset_code::Column::PasswordResetCodeId),
            )
            .await?;

        let mut matched: Option<&password_reset_code::Model> = None;
        for row in &live {
            let hit = code_hash_matches(&row.code_hash, code_hash);
            if hit && matched.is_none() {
                matched = Some(row);
            }
        }

        if let Some(row) = matched {
            let consumed = password_reset_code::Entity::update_many()
                .col_expr(password_reset_code::Column::ConsumedAt, Expr::val(now))
                .filter(
                    password_reset_code::Column::PasswordResetCodeId.eq(row.password_reset_code_id),
                )
                .filter(live_codes_for(user_id, now))
                .exec_with_returning(&self.connection)
                .await?;

            return Ok(consumed.into_iter().next());
        }

        if live.is_empty() {
            return Ok(None);
        }

        let cap = i16::try_from(max_attempts).unwrap_or(i16::MAX);

        let charged = Expr::col(password_reset_code::Column::Attempts).add(1);

        password_reset_code::Entity::update_many()
            .col_expr(password_reset_code::Column::Attempts, charged.clone())
            .col_expr(
                password_reset_code::Column::ConsumedAt,
                Expr::case(charged.clone().gte(cap), Expr::val(now))
                    .finally(Expr::col(password_reset_code::Column::ConsumedAt))
                    .into(),
            )
            .filter(live_codes_for(user_id, now))
            .exec(&self.connection)
            .await?;

        Ok(None)
    }
}

/// The liveness predicate for one owner's reset codes: `user_id = ? AND consumed_at IS NULL
/// AND expires_at > now`.
fn live_codes_for(user_id: i64, now: DateTime<Utc>) -> Condition {
    Condition::all()
        .add(password_reset_code::Column::UserId.eq(user_id))
        .add(password_reset_code::Column::ConsumedAt.is_null())
        .add(password_reset_code::Column::ExpiresAt.gt(now))
}

/// Whether two stored-hash strings are equal, in time independent of *where* they differ.
fn code_hash_matches(stored: &str, presented: &str) -> bool {
    let stored = stored.as_bytes();
    let presented = presented.as_bytes();

    stored.len() == presented.len() && stored.ct_eq(presented).into()
}

#[cfg(test)]
#[path = "../../../../tests/infrastructure/persistence/repositories/repository.rs"]
mod tests;
