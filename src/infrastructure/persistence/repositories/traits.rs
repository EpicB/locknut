//! What `Repository<E>` needs to know about an entity, and how an entity declares it.

use sea_orm::EntityTrait;

/// The `is_deleted` / `deleted_on` column pair of a soft-deletable entity.
pub struct SoftDeleteColumns<E: EntityTrait> {
    /// The boolean column set to `true` when a row is soft-deleted.
    pub is_deleted: E::Column,
    /// The timestamp column stamped with the deletion time.
    pub deleted_on: E::Column,
}

/// A timestamp / author column pair — either `created_on` / `created_by` or
/// `updated_on` / `updated_by`.
pub struct AuditColumns<E: EntityTrait> {
    /// The timestamp column stamped with the operation time.
    pub timestamp: E::Column,
    /// The author column stamped with the acting session's actor id.
    pub author: E::Column,
}

/// Everything `Repository<E>` needs to know about an entity beyond [`EntityTrait`].
pub trait RepositoryEntity: EntityTrait {
    /// The soft-delete column pair, or `None` for an entity that is deleted for real.
    fn soft_delete_columns() -> Option<SoftDeleteColumns<Self>> {
        None
    }

    /// The `created_on` / `created_by` column pair, or `None` for an unaudited entity.
    fn creation_columns() -> Option<AuditColumns<Self>> {
        None
    }

    /// The `updated_on` / `updated_by` column pair, or `None` for an unaudited entity.
    fn updation_columns() -> Option<AuditColumns<Self>> {
        None
    }

    /// Resolves a client-supplied sort key to the column it names.
    fn sort_column(_key: &str) -> Option<Self::Column> {
        None
    }
}

/// Marker: this entity carries `is_deleted` and `deleted_on`, so its rows are
/// soft-deleted rather than removed.
pub trait SoftDeletable: RepositoryEntity {
    /// The boolean column set to `true` on soft delete.
    fn is_deleted_column() -> Self::Column;
    /// The timestamp column stamped with the deletion time.
    fn deleted_on_column() -> Self::Column;
}

/// Marker: this entity carries `created_on` and `created_by`, stamped by `add`.
pub trait Creatable: RepositoryEntity {
    /// The timestamp column stamped with the creation time.
    fn created_on_column() -> Self::Column;
    /// The author column stamped with the creating session's actor id.
    fn created_by_column() -> Self::Column;
}

/// Marker: this entity carries `updated_on` and `updated_by`, stamped by `update`.
pub trait Updatable: RepositoryEntity {
    /// The timestamp column stamped with the update time.
    fn updated_on_column() -> Self::Column;
    /// The author column stamped with the updating session's actor id.
    fn updated_by_column() -> Self::Column;
}

/// Implements [`RepositoryEntity`] for an entity and, for each clause given, the
/// matching marker trait — from one invocation, so the two cannot disagree.
#[macro_export]
macro_rules! impl_repository_entity {
    ($entity:ty) => {
        $crate::impl_repository_entity!($entity,);
    };

    (
        $entity:ty,
        $( soft_delete: ($sd_is:expr, $sd_on:expr), )?
        $( created: ($cr_on:expr, $cr_by:expr), )?
        $( updated: ($up_on:expr, $up_by:expr), )?
        $( sortable: { $( $sort_key:literal => $sort_col:expr ),* $(,)? }, )?
    ) => {
        impl $crate::infrastructure::persistence::RepositoryEntity for $entity {
            fn soft_delete_columns() -> ::core::option::Option<$crate::infrastructure::persistence::SoftDeleteColumns<Self>> {
                ::core::option::Option::None
                $( .or(::core::option::Option::Some($crate::infrastructure::persistence::SoftDeleteColumns {
                    is_deleted: $sd_is,
                    deleted_on: $sd_on,
                })) )?
            }

            fn creation_columns() -> ::core::option::Option<$crate::infrastructure::persistence::AuditColumns<Self>> {
                ::core::option::Option::None
                $( .or(::core::option::Option::Some($crate::infrastructure::persistence::AuditColumns {
                    timestamp: $cr_on,
                    author: $cr_by,
                })) )?
            }

            fn updation_columns() -> ::core::option::Option<$crate::infrastructure::persistence::AuditColumns<Self>> {
                ::core::option::Option::None
                $( .or(::core::option::Option::Some($crate::infrastructure::persistence::AuditColumns {
                    timestamp: $up_on,
                    author: $up_by,
                })) )?
            }

            fn sort_column(key: &str) -> ::core::option::Option<Self::Column> {
                match key {
                    $( $( $sort_key => ::core::option::Option::Some($sort_col), )* )?
                    _ => ::core::option::Option::None,
                }
            }
        }

        $(
            impl $crate::infrastructure::persistence::SoftDeletable for $entity {
                fn is_deleted_column() -> Self::Column { $sd_is }
                fn deleted_on_column() -> Self::Column { $sd_on }
            }
        )?

        $(
            impl $crate::infrastructure::persistence::Creatable for $entity {
                fn created_on_column() -> Self::Column { $cr_on }
                fn created_by_column() -> Self::Column { $cr_by }
            }
        )?

        $(
            impl $crate::infrastructure::persistence::Updatable for $entity {
                fn updated_on_column() -> Self::Column { $up_on }
                fn updated_by_column() -> Self::Column { $up_by }
            }
        )?
    };
}

#[cfg(test)]
#[path = "../../../../tests/infrastructure/persistence/repositories/traits.rs"]
mod tests;
