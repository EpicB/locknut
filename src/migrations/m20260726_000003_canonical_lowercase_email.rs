//! `users.email` becomes canonically lowercase, and `ux_users_email_active` becomes a
//! functional index over `lower("email")` — a fix-forward on
//! [`super::m20260724_000001_create_users`], which is immutable now that it has merged.

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_orm::ConnectionTrait;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// `users`, referenced only as the table the index drop names. Both `CREATE`s are raw
/// DDL that spell their own identifiers and no column is touched through the schema
/// builder, so `Table` is the only variant this migration needs — declared locally with
/// exactly what it uses, the way [`super::m20260724_000002_create_refresh_tokens`]
/// declares just the two idents its foreign key needs, rather than reaching into another
/// migration's private enum.
#[derive(DeriveIden)]
enum Users {
    Table,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                r#"UPDATE "users" SET "email" = lower("email") WHERE "email" <> lower("email")"#,
            )
            .await?;

        manager
            .drop_index(
                Index::drop()
                    .name("ux_users_email_active")
                    .table(Users::Table)
                    .to_owned(),
            )
            .await?;

        manager
            .get_connection()
            .execute_unprepared(
                r#"CREATE UNIQUE INDEX "ux_users_email_active" ON "users" (lower("email")) WHERE "is_deleted" = false"#,
            )
            .await?;

        manager
            .get_connection()
            .execute_unprepared(
                r#"CREATE INDEX "ix_users_email_active" ON "users" ("email") WHERE "is_deleted" = false"#,
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_index(
                Index::drop()
                    .name("ix_users_email_active")
                    .table(Users::Table)
                    .to_owned(),
            )
            .await?;

        manager
            .drop_index(
                Index::drop()
                    .name("ux_users_email_active")
                    .table(Users::Table)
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
}
