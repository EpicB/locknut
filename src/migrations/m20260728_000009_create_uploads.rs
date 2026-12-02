//! `uploads` — one row per accepted file (technical-spec §10, §10.1).

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_orm::ConnectionTrait;

/// Creates `uploads`; `down` drops it.
#[derive(DeriveMigrationName)]
pub struct Migration;

/// `uploads` and its columns. `DeriveIden` renders `Table` as the enum name and every other
/// variant as its `snake_case` spelling, so the identifiers match §10.1 exactly
/// (`UploadId` → `upload_id`, `StorageName` → `storage_name`, `OriginalFilename` →
/// `original_filename`, and so on).
#[derive(DeriveIden)]
enum Uploads {
    Table,
    UploadId,
    StorageName,
    OriginalFilename,
    ContentType,
    ByteSize,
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
                    .table(Uploads::Table)
                    .col(
                        ColumnDef::new(Uploads::UploadId)
                            .big_integer()
                            .not_null()
                            .auto_increment()
                            .primary_key(),
                    )
                    .col(
                        ColumnDef::new(Uploads::StorageName)
                            .string_len(64)
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(Uploads::OriginalFilename)
                            .string_len(255)
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(Uploads::ContentType)
                            .string_len(64)
                            .not_null(),
                    )
                    .col(ColumnDef::new(Uploads::ByteSize).big_integer().not_null())
                    .col(
                        ColumnDef::new(Uploads::CreatedOn)
                            .timestamp_with_time_zone()
                            .not_null(),
                    )
                    .col(ColumnDef::new(Uploads::CreatedBy).string_len(64).not_null())
                    .col(
                        ColumnDef::new(Uploads::IsDeleted)
                            .boolean()
                            .not_null()
                            .default(false),
                    )
                    .col(ColumnDef::new(Uploads::DeletedOn).timestamp_with_time_zone())
                    .to_owned(),
            )
            .await?;

        manager
            .create_index(
                Index::create()
                    .name("ux_uploads_storage_name")
                    .table(Uploads::Table)
                    .col(Uploads::StorageName)
                    .unique()
                    .to_owned(),
            )
            .await?;

        manager
            .get_connection()
            .execute_unprepared(
                r#"ALTER TABLE "uploads" ADD CONSTRAINT "ck_uploads_storage_name_format" CHECK ("storage_name" ~ '^[0-9a-f]{32}\.[a-z0-9]{2,4}$')"#,
            )
            .await?;

        manager
            .get_connection()
            .execute_unprepared(
                r#"ALTER TABLE "uploads" ADD CONSTRAINT "ck_uploads_byte_size_positive" CHECK ("byte_size" > 0)"#,
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Uploads::Table).to_owned())
            .await
    }
}
