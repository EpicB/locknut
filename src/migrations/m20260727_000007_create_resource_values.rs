//! `resource_values` — one translated string, for one key, in one language
//! (technical-spec §1).

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_orm::ConnectionTrait;

/// Creates `resource_values` and its two foreign keys; `down` drops the table.
#[derive(DeriveMigrationName)]
pub struct Migration;

/// `resource_values` and its columns. `DeriveIden` renders `Table` as the enum name and every
/// other variant as its `snake_case` spelling, so the identifiers match §1 exactly
/// (`ResourceValueId` → `resource_value_id`, `LanguageId` → `language_id`, `IsDeleted` →
/// `is_deleted`, and so on).
#[derive(DeriveIden)]
enum ResourceValues {
    Table,
    ResourceValueId,
    LanguageId,
    ResourceKeyId,
    Value,
    CreatedOn,
    CreatedBy,
    UpdatedOn,
    UpdatedBy,
    IsDeleted,
    DeletedOn,
}

/// The `languages` table, referenced only as a foreign-key target. Declared locally with just
/// the two identifiers the FK needs rather than reaching into the `languages` migration's
/// private enum — each migration owns its own idents, and this keeps the reference
/// self-contained, the way [`super::m20260726_000004_create_password_reset_codes`] declares
/// `users`.
#[derive(DeriveIden)]
enum Languages {
    Table,
    LanguageId,
}

/// The `resource_keys` table, referenced only as a foreign-key target. Declared locally for
/// the same reason as [`Languages`] above.
#[derive(DeriveIden)]
enum ResourceKeys {
    Table,
    ResourceKeyId,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(ResourceValues::Table)
                    .col(
                        ColumnDef::new(ResourceValues::ResourceValueId)
                            .big_integer()
                            .not_null()
                            .auto_increment()
                            .primary_key(),
                    )
                    .col(
                        ColumnDef::new(ResourceValues::LanguageId)
                            .big_integer()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(ResourceValues::ResourceKeyId)
                            .big_integer()
                            .not_null(),
                    )
                    .col(ColumnDef::new(ResourceValues::Value).text().not_null())
                    .col(
                        ColumnDef::new(ResourceValues::CreatedOn)
                            .timestamp_with_time_zone()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(ResourceValues::CreatedBy)
                            .string_len(64)
                            .not_null(),
                    )
                    .col(ColumnDef::new(ResourceValues::UpdatedOn).timestamp_with_time_zone())
                    .col(ColumnDef::new(ResourceValues::UpdatedBy).string_len(64))
                    .col(
                        ColumnDef::new(ResourceValues::IsDeleted)
                            .boolean()
                            .not_null()
                            .default(false),
                    )
                    .col(ColumnDef::new(ResourceValues::DeletedOn).timestamp_with_time_zone())
                    .foreign_key(
                        ForeignKey::create()
                            .name("fk_resource_values_language_id")
                            .from(ResourceValues::Table, ResourceValues::LanguageId)
                            .to(Languages::Table, Languages::LanguageId)
                            .on_delete(ForeignKeyAction::Restrict),
                    )
                    .foreign_key(
                        ForeignKey::create()
                            .name("fk_resource_values_resource_key_id")
                            .from(ResourceValues::Table, ResourceValues::ResourceKeyId)
                            .to(ResourceKeys::Table, ResourceKeys::ResourceKeyId)
                            .on_delete(ForeignKeyAction::Restrict),
                    )
                    .to_owned(),
            )
            .await?;

        manager
            .get_connection()
            .execute_unprepared(
                r#"CREATE UNIQUE INDEX "ux_resource_values_language_key" ON "resource_values" ("language_id", "resource_key_id") WHERE "is_deleted" = false"#,
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(ResourceValues::Table).to_owned())
            .await
    }
}
