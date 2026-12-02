//! `users` — the account table (technical-spec §1).

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_orm::ConnectionTrait;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// `users` and its columns. `DeriveIden` renders `Table` as the enum name and every
/// other variant as its `snake_case` spelling, so the identifiers match §1 exactly
/// (`UserId` → `user_id`, `PasswordHash` → `password_hash`, and so on).
#[derive(DeriveIden)]
enum Users {
    Table,
    UserId,
    Email,
    PasswordHash,
    FullName,
    UserType,
    LastLogin,
    CreatedOn,
    CreatedBy,
    UpdatedOn,
    UpdatedBy,
    IsDeleted,
    DeletedOn,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(Users::Table)
                    .col(
                        ColumnDef::new(Users::UserId)
                            .big_integer()
                            .not_null()
                            .auto_increment()
                            .primary_key(),
                    )
                    .col(ColumnDef::new(Users::Email).string_len(320).not_null())
                    .col(ColumnDef::new(Users::PasswordHash).text().not_null())
                    .col(ColumnDef::new(Users::FullName).string_len(200).not_null())
                    .col(ColumnDef::new(Users::UserType).small_integer().not_null())
                    .col(ColumnDef::new(Users::LastLogin).timestamp_with_time_zone())
                    .col(
                        ColumnDef::new(Users::CreatedOn)
                            .timestamp_with_time_zone()
                            .not_null(),
                    )
                    .col(ColumnDef::new(Users::CreatedBy).string_len(64).not_null())
                    .col(ColumnDef::new(Users::UpdatedOn).timestamp_with_time_zone())
                    .col(ColumnDef::new(Users::UpdatedBy).string_len(64))
                    .col(
                        ColumnDef::new(Users::IsDeleted)
                            .boolean()
                            .not_null()
                            .default(false),
                    )
                    .col(ColumnDef::new(Users::DeletedOn).timestamp_with_time_zone())
                    .to_owned(),
            )
            .await?;

        manager
            .get_connection()
            .execute_unprepared(
                r#"CREATE UNIQUE INDEX "ux_users_email_active" ON "users" ("email") WHERE "is_deleted" = false"#,
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Users::Table).to_owned())
            .await
    }
}
