//! `languages` — the catalogue of locales the API can serve (technical-spec §1).

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_orm::ConnectionTrait;

#[derive(DeriveMigrationName)]
pub struct Migration;

/// `languages` and its columns. `DeriveIden` renders `Table` as the enum name and every
/// other variant as its `snake_case` spelling, so the identifiers match §1 exactly
/// (`LanguageId` → `language_id`, `IsRtl` → `is_rtl`, `IsDefault` → `is_default`, and so
/// on).
#[derive(DeriveIden)]
enum Languages {
    Table,
    LanguageId,
    Code,
    Name,
    IsRtl,
    IsDefault,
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
                    .table(Languages::Table)
                    .col(
                        ColumnDef::new(Languages::LanguageId)
                            .big_integer()
                            .not_null()
                            .auto_increment()
                            .primary_key(),
                    )
                    .col(ColumnDef::new(Languages::Code).string_len(16).not_null())
                    .col(ColumnDef::new(Languages::Name).string_len(64).not_null())
                    .col(
                        ColumnDef::new(Languages::IsRtl)
                            .boolean()
                            .not_null()
                            .default(false),
                    )
                    .col(
                        ColumnDef::new(Languages::IsDefault)
                            .boolean()
                            .not_null()
                            .default(false),
                    )
                    .col(
                        ColumnDef::new(Languages::CreatedOn)
                            .timestamp_with_time_zone()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(Languages::CreatedBy)
                            .string_len(64)
                            .not_null(),
                    )
                    .col(ColumnDef::new(Languages::UpdatedOn).timestamp_with_time_zone())
                    .col(ColumnDef::new(Languages::UpdatedBy).string_len(64))
                    .col(
                        ColumnDef::new(Languages::IsDeleted)
                            .boolean()
                            .not_null()
                            .default(false),
                    )
                    .col(ColumnDef::new(Languages::DeletedOn).timestamp_with_time_zone())
                    .check(Check::named(
                        "ck_languages_code_lowercase",
                        Expr::col(Languages::Code).eq(Func::lower(Expr::col(Languages::Code))),
                    ))
                    .to_owned(),
            )
            .await?;

        manager
            .get_connection()
            .execute_unprepared(
                r#"CREATE UNIQUE INDEX "ux_languages_code" ON "languages" ("code") WHERE "is_deleted" = false"#,
            )
            .await?;

        manager
            .get_connection()
            .execute_unprepared(
                r#"CREATE UNIQUE INDEX "ux_languages_single_default" ON "languages" ("is_default") WHERE "is_default" = true AND "is_deleted" = false"#,
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Languages::Table).to_owned())
            .await
    }
}
