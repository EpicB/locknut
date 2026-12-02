//! `outbox_messages` — the durable queue behind the password-changed notice
//! (technical-spec §3, §5).

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_orm::ConnectionTrait;

/// Creates `outbox_messages` and its partial due index; `down` drops the table, and the
/// index with it.
#[derive(DeriveMigrationName)]
pub struct Migration;

/// `outbox_messages` and its columns. `DeriveIden` renders `Table` as the enum name and every
/// other variant as its `snake_case` spelling, so the identifiers match §3's column table
/// exactly (`OutboxMessageId` → `outbox_message_id`, `NextAttemptAt` → `next_attempt_at`, and
/// so on).
#[derive(DeriveIden)]
enum OutboxMessages {
    Table,
    OutboxMessageId,
    Kind,
    UserId,
    Attempts,
    NextAttemptAt,
    DeliveredAt,
    FailedAt,
    CreatedOn,
    CreatedBy,
}

/// The `users` table, referenced only as the foreign-key target. Declared locally with just
/// the two identifiers the FK needs rather than reaching into the `users` migration's private
/// enum — each migration owns its own idents, as
/// [`super::m20260724_000002_create_refresh_tokens`] does.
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
                    .table(OutboxMessages::Table)
                    .col(
                        ColumnDef::new(OutboxMessages::OutboxMessageId)
                            .big_integer()
                            .not_null()
                            .auto_increment()
                            .primary_key(),
                    )
                    .col(
                        ColumnDef::new(OutboxMessages::Kind)
                            .small_integer()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(OutboxMessages::UserId)
                            .big_integer()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(OutboxMessages::Attempts)
                            .integer()
                            .not_null()
                            .default(0),
                    )
                    .col(
                        ColumnDef::new(OutboxMessages::NextAttemptAt)
                            .timestamp_with_time_zone()
                            .not_null(),
                    )
                    .col(ColumnDef::new(OutboxMessages::DeliveredAt).timestamp_with_time_zone())
                    .col(ColumnDef::new(OutboxMessages::FailedAt).timestamp_with_time_zone())
                    .col(
                        ColumnDef::new(OutboxMessages::CreatedOn)
                            .timestamp_with_time_zone()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(OutboxMessages::CreatedBy)
                            .string_len(64)
                            .not_null(),
                    )
                    .foreign_key(
                        ForeignKey::create()
                            .name("fk_outbox_messages_user_id")
                            .from(OutboxMessages::Table, OutboxMessages::UserId)
                            .to(Users::Table, Users::UserId),
                    )
                    .to_owned(),
            )
            .await?;

        manager
            .get_connection()
            .execute_unprepared(
                r#"CREATE INDEX "ix_outbox_messages_due" ON "outbox_messages" ("next_attempt_at") WHERE "delivered_at" IS NULL AND "failed_at" IS NULL"#,
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(OutboxMessages::Table).to_owned())
            .await
    }
}
