//! Two fixture entities exercise the two layers this module keeps in step, with no
//! database — every assertion is a pure associated-function call. `audited` declares
//! every clause through the macro, so the generated marker getters have something to
//! return; `defaulted` implements [`RepositoryEntity`] by hand with an empty body, the
//! only way to reach the trait's fail-closed defaults (every production and fixture
//! entity goes through the macro, which overrides all four hooks).

use super::{Creatable, RepositoryEntity, SoftDeletable, Updatable};

mod audited {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "traits_test_audited")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i32,
        pub name: String,
        pub is_deleted: bool,
        pub deleted_on: Option<DateTimeUtc>,
        pub created_on: DateTimeUtc,
        pub created_by: String,
        pub updated_on: Option<DateTimeUtc>,
        pub updated_by: Option<String>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}

    crate::impl_repository_entity! {
        Entity,
        soft_delete: (Column::IsDeleted, Column::DeletedOn),
        created:     (Column::CreatedOn, Column::CreatedBy),
        updated:     (Column::UpdatedOn, Column::UpdatedBy),
        sortable:    { "name" => Column::Name },
    }
}

mod defaulted {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "traits_test_defaulted")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i32,
        pub name: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}

    impl crate::infrastructure::persistence::RepositoryEntity for Entity {}
}

#[test]
fn the_trait_defaults_fail_closed() {
    assert!(defaulted::Entity::soft_delete_columns().is_none());
    assert!(defaulted::Entity::creation_columns().is_none());
    assert!(defaulted::Entity::updation_columns().is_none());
    assert!(defaulted::Entity::sort_column("name").is_none());
    assert!(defaulted::Entity::sort_column("anything").is_none());
}

#[test]
fn the_macro_marker_getters_name_the_declared_columns() {
    assert!(matches!(
        audited::Entity::is_deleted_column(),
        audited::Column::IsDeleted
    ));
    assert!(matches!(
        audited::Entity::deleted_on_column(),
        audited::Column::DeletedOn
    ));
    assert!(matches!(
        audited::Entity::created_on_column(),
        audited::Column::CreatedOn
    ));
    assert!(matches!(
        audited::Entity::created_by_column(),
        audited::Column::CreatedBy
    ));
    assert!(matches!(
        audited::Entity::updated_on_column(),
        audited::Column::UpdatedOn
    ));
    assert!(matches!(
        audited::Entity::updated_by_column(),
        audited::Column::UpdatedBy
    ));
}
