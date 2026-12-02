//! `lookups` — administered reference data, one row per entry (technical-spec §1).

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_orm::ConnectionTrait;

/// Creates `lookups`; `down` drops it.
#[derive(DeriveMigrationName)]
pub struct Migration;

/// `lookups` and its columns. `DeriveIden` renders `Table` as the enum name and every
/// other variant as its `snake_case` spelling, so the identifiers match §1 exactly
/// (`LookupId` → `lookup_id`, `LookupType` → `lookup_type`, `IsDeleted` → `is_deleted`,
/// and so on).
#[derive(DeriveIden)]
enum Lookups {
    Table,
    LookupId,
    LookupType,
    Code,
    Name,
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
                    .table(Lookups::Table)
                    .col(
                        ColumnDef::new(Lookups::LookupId)
                            .big_integer()
                            .not_null()
                            .auto_increment()
                            .primary_key(),
                    )
                    .col(
                        ColumnDef::new(Lookups::LookupType)
                            .string_len(64)
                            .not_null(),
                    )
                    .col(ColumnDef::new(Lookups::Code).string_len(64).not_null())
                    .col(ColumnDef::new(Lookups::Name).string_len(128).not_null())
                    .col(
                        ColumnDef::new(Lookups::CreatedOn)
                            .timestamp_with_time_zone()
                            .not_null(),
                    )
                    .col(ColumnDef::new(Lookups::CreatedBy).string_len(64).not_null())
                    .col(ColumnDef::new(Lookups::UpdatedOn).timestamp_with_time_zone())
                    .col(ColumnDef::new(Lookups::UpdatedBy).string_len(64))
                    .col(
                        ColumnDef::new(Lookups::IsDeleted)
                            .boolean()
                            .not_null()
                            .default(false),
                    )
                    .col(ColumnDef::new(Lookups::DeletedOn).timestamp_with_time_zone())
                    .check(Check::named(
                        "ck_lookups_type_lowercase",
                        Expr::col(Lookups::LookupType)
                            .eq(Func::lower(Expr::col(Lookups::LookupType))),
                    ))
                    .check(Check::named(
                        "ck_lookups_code_lowercase",
                        Expr::col(Lookups::Code).eq(Func::lower(Expr::col(Lookups::Code))),
                    ))
                    .to_owned(),
            )
            .await?;

        manager
            .get_connection()
            .execute_unprepared(
                r#"CREATE UNIQUE INDEX "ux_lookups_type_code" ON "lookups" ("lookup_type", "code") WHERE "is_deleted" = false"#,
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Lookups::Table).to_owned())
            .await
    }
}
