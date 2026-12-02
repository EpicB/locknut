//! `resource_keys` — the stable identifier client code looks up (technical-spec §1).

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_orm::ConnectionTrait;

/// Creates `resource_keys`; `down` drops it.
#[derive(DeriveMigrationName)]
pub struct Migration;

/// `resource_keys` and its columns. `DeriveIden` renders `Table` as the enum name and every
/// other variant as its `snake_case` spelling, so the identifiers match §1 exactly
/// (`ResourceKeyId` → `resource_key_id`, `IsDeleted` → `is_deleted`, and so on). There are
/// no `UpdatedOn` / `UpdatedBy` variants because there are no such columns (module docs).
#[derive(DeriveIden)]
enum ResourceKeys {
    Table,
    ResourceKeyId,
    Key,
    CreatedOn,
    CreatedBy,
    IsDeleted,
    DeletedOn,
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(ResourceKeys::Table)
                    .col(
                        ColumnDef::new(ResourceKeys::ResourceKeyId)
                            .big_integer()
                            .not_null()
                            .auto_increment()
                            .primary_key(),
                    )
                    .col(ColumnDef::new(ResourceKeys::Key).string_len(128).not_null())
                    .col(
                        ColumnDef::new(ResourceKeys::CreatedOn)
                            .timestamp_with_time_zone()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(ResourceKeys::CreatedBy)
                            .string_len(64)
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(ResourceKeys::IsDeleted)
                            .boolean()
                            .not_null()
                            .default(false),
                    )
                    .col(ColumnDef::new(ResourceKeys::DeletedOn).timestamp_with_time_zone())
                    .to_owned(),
            )
            .await?;

        manager
            .get_connection()
            .execute_unprepared(
                r#"CREATE UNIQUE INDEX "ux_resource_keys_key" ON "resource_keys" ("key") WHERE "is_deleted" = false"#,
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(ResourceKeys::Table).to_owned())
            .await
    }
}
