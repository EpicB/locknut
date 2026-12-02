//! Persistence.

mod context;
mod repositories;

pub use crate::impl_repository_entity;
pub use context::pool::connect;
pub use repositories::query::{DataTable, MAX_PAGE_SIZE, Q, QueryOptions, SortDirection};
pub use repositories::repository::{Repository, RepositoryFactory};
pub use repositories::traits::{
    AuditColumns, Creatable, RepositoryEntity, SoftDeletable, SoftDeleteColumns, Updatable,
};
pub use repositories::unit_of_work::UnitOfWork;
