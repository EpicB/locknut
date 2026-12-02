//! `session_version` on `users` and on `refresh_tokens`: the account's session version, and
//! the version a refresh token was issued under (D108, D109).

use sea_orm_migration::prelude::*;

/// Adds `session_version INTEGER NOT NULL DEFAULT 0` to `refresh_tokens` and to `users`; `down`
/// drops both. `up` and `down` each alter `refresh_tokens` first, then `users`.
#[derive(DeriveMigrationName)]
pub struct Migration;

/// `users`, and the one column this migration adds to it.
#[derive(DeriveIden)]
enum Users {
    Table,
    SessionVersion,
}

/// `refresh_tokens`, and the one column this migration adds to it.
#[derive(DeriveIden)]
enum RefreshTokens {
    Table,
    SessionVersion,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(RefreshTokens::Table)
                    .add_column(
                        ColumnDef::new(RefreshTokens::SessionVersion)
                            .integer()
                            .not_null()
                            .default(0),
                    )
                    .to_owned(),
            )
            .await?;

        manager
            .alter_table(
                Table::alter()
                    .table(Users::Table)
                    .add_column(
                        ColumnDef::new(Users::SessionVersion)
                            .integer()
                            .not_null()
                            .default(0),
                    )
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(RefreshTokens::Table)
                    .drop_column(RefreshTokens::SessionVersion)
                    .to_owned(),
            )
            .await?;

        manager
            .alter_table(
                Table::alter()
                    .table(Users::Table)
                    .drop_column(Users::SessionVersion)
                    .to_owned(),
            )
            .await
    }
}
