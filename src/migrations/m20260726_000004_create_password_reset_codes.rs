//! `password_reset_codes` — the emailed, hashed, single-use reset credential
//! (technical-spec §1, §2).

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// `password_reset_codes` and its columns. `DeriveIden` renders `Table` as the enum name
/// and every other variant as its `snake_case` spelling, so the identifiers match §1
/// exactly (`PasswordResetCodeId` → `password_reset_code_id`, `CodeHash` → `code_hash`,
/// and so on).
#[derive(DeriveIden)]
enum PasswordResetCodes {
    Table,
    PasswordResetCodeId,
    UserId,
    CodeHash,
    Attempts,
    ExpiresAt,
    ConsumedAt,
    CreatedOn,
    CreatedBy,
}

/// The `users` table, referenced only as the foreign-key target. Declared locally with
/// just the two identifiers the FK needs rather than reaching into the `users`
/// migration's private enum — each migration owns its own idents, and this keeps the
/// reference self-contained, the way
/// [`super::m20260724_000002_create_refresh_tokens`] declares it.
#[derive(DeriveIden)]
enum Users {
    Table,
    UserId,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(PasswordResetCodes::Table)
                    .col(
                        ColumnDef::new(PasswordResetCodes::PasswordResetCodeId)
                            .big_integer()
                            .not_null()
                            .auto_increment()
                            .primary_key(),
                    )
                    .col(
                        ColumnDef::new(PasswordResetCodes::UserId)
                            .big_integer()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(PasswordResetCodes::CodeHash)
                            .string_len(64)
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(PasswordResetCodes::Attempts)
                            .small_integer()
                            .not_null()
                            .default(0i16),
                    )
                    .col(
                        ColumnDef::new(PasswordResetCodes::ExpiresAt)
                            .timestamp_with_time_zone()
                            .not_null(),
                    )
                    .col(ColumnDef::new(PasswordResetCodes::ConsumedAt).timestamp_with_time_zone())
                    .col(
                        ColumnDef::new(PasswordResetCodes::CreatedOn)
                            .timestamp_with_time_zone()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(PasswordResetCodes::CreatedBy)
                            .string_len(64)
                            .not_null(),
                    )
                    .foreign_key(
                        ForeignKey::create()
                            .name("fk_password_reset_codes_user_id")
                            .from(PasswordResetCodes::Table, PasswordResetCodes::UserId)
                            .to(Users::Table, Users::UserId),
                    )
                    .to_owned(),
            )
            .await?;

        manager
            .create_index(
                Index::create()
                    .name("ix_password_reset_codes_user_id")
                    .table(PasswordResetCodes::Table)
                    .col(PasswordResetCodes::UserId)
                    .to_owned(),
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(PasswordResetCodes::Table).to_owned())
            .await
    }
}
