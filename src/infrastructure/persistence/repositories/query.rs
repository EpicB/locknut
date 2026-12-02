//! The one builder that replaces the reference repository's optional-parameter lists.

use sea_orm::sea_query::IntoCondition;
use sea_orm::{Condition, Order, RelationDef};

use crate::core::settings::error::AppError;
use crate::infrastructure::persistence::repositories::traits::RepositoryEntity;

/// The largest page a single query may return.
pub const MAX_PAGE_SIZE: u64 = 200;

/// The direction a [`QueryOptions::order_by_key`] sort runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    /// Smallest first — `ASC`.
    Ascending,
    /// Largest first — `DESC`.
    Descending,
}

impl SortDirection {
    /// The SeaORM order this direction maps to.
    fn order(self) -> Order {
        match self {
            SortDirection::Ascending => Order::Asc,
            SortDirection::Descending => Order::Desc,
        }
    }
}

/// The accumulated shape of one read: its filter, ordering, paging, joins, and whether
/// soft-deleted rows are included.
pub struct QueryOptions<E: RepositoryEntity> {
    /// Accumulated `WHERE`, ANDed across every `filter` call. Does **not** include the
    /// soft-delete predicate — that is the repository's to add, so it cannot be
    /// forgotten (D16).
    condition: Condition,
    /// `ORDER BY` columns and directions, applied in call order.
    orderings: Vec<(E::Column, Order)>,
    /// `OFFSET`, when set.
    offset: Option<u64>,
    /// `LIMIT`, when set. Already clamped to [`MAX_PAGE_SIZE`] at the point it was set.
    limit: Option<u64>,
    /// Relations to join so a related table can be filtered on or projected through.
    joins: Vec<RelationDef>,
    /// When `true`, the repository omits the soft-delete filter (D16). Defaults to
    /// `false`; only [`include_deleted`](Self::include_deleted) sets it.
    include_deleted: bool,
}

impl<E: RepositoryEntity> QueryOptions<E> {
    /// An empty query: no filter, no ordering, no paging, soft-deleted rows excluded.
    pub fn new() -> Self {
        Self {
            condition: Condition::all(),
            orderings: Vec::new(),
            offset: None,
            limit: None,
            joins: Vec::new(),
            include_deleted: false,
        }
    }

    /// ANDs `condition` into the query's filter.
    pub fn filter(mut self, condition: impl IntoCondition) -> Self {
        self.condition = self.condition.add(condition.into_condition());
        self
    }

    /// Appends an ascending `ORDER BY` on `column`.
    pub fn order_asc(mut self, column: E::Column) -> Self {
        self.orderings.push((column, Order::Asc));
        self
    }

    /// Appends a descending `ORDER BY` on `column`.
    pub fn order_desc(mut self, column: E::Column) -> Self {
        self.orderings.push((column, Order::Desc));
        self
    }

    /// Appends an `ORDER BY` resolved from a client-supplied sort `key`.
    ///
    /// # Errors
    /// Returns [`AppError::InvalidSortKey`] when `key` is not allowlisted. Rejecting
    /// rather than ignoring an unknown key is deliberate: a silently dropped `ORDER BY`
    /// hands the client an unordered page and no way to discover why (technical-spec §5).
    pub fn order_by_key(mut self, key: &str, direction: SortDirection) -> Result<Self, AppError> {
        match E::sort_column(key) {
            Some(column) => {
                self.orderings.push((column, direction.order()));
                Ok(self)
            }
            None => Err(AppError::InvalidSortKey {
                key: key.to_owned(),
            }),
        }
    }

    /// Sets the `OFFSET` — the number of leading rows to skip.
    pub fn skip(mut self, rows: u64) -> Self {
        self.offset = Some(rows);
        self
    }

    /// Sets the `LIMIT`, clamped to [`MAX_PAGE_SIZE`].
    pub fn take(mut self, rows: u64) -> Self {
        self.limit = Some(clamp_page_size(rows));
        self
    }

    /// Sets `OFFSET` and `LIMIT` from a zero-based page `index` and a page `size`.
    pub fn page(mut self, index: u64, size: u64) -> Self {
        let size = clamp_page_size(size);
        self.offset = Some(index.saturating_mul(size));
        self.limit = Some(size);
        self
    }

    /// Joins `relation` so its table can be filtered on or projected through a
    /// `get_list_as` query.
    pub fn join(mut self, relation: RelationDef) -> Self {
        self.joins.push(relation);
        self
    }

    /// Includes soft-deleted rows in this query, opting out of the D16 filter.
    pub fn include_deleted(mut self) -> Self {
        self.include_deleted = true;
        self
    }
}

impl<E: RepositoryEntity> Default for QueryOptions<E> {
    /// The same empty query as [`QueryOptions::new`].
    fn default() -> Self {
        Self::new()
    }
}

impl<E: RepositoryEntity> From<Condition> for QueryOptions<E> {
    /// A query whose only filter is `condition`, everything else at its default.
    fn from(condition: Condition) -> Self {
        Self::new().filter(condition)
    }
}

impl<E: RepositoryEntity> QueryOptions<E> {
    /// The accumulated filter, excluding the soft-delete predicate (which the repository
    /// adds itself).
    pub(crate) fn condition(&self) -> &Condition {
        &self.condition
    }

    /// The `ORDER BY` columns and directions, in the order they were requested.
    pub(crate) fn orderings(&self) -> &[(E::Column, Order)] {
        &self.orderings
    }

    /// The `OFFSET`, if set.
    pub(crate) fn offset(&self) -> Option<u64> {
        self.offset
    }

    /// The `LIMIT`, if set — already clamped to [`MAX_PAGE_SIZE`].
    pub(crate) fn limit(&self) -> Option<u64> {
        self.limit
    }

    /// The relations to join.
    pub(crate) fn joins(&self) -> &[RelationDef] {
        &self.joins
    }

    /// Whether soft-deleted rows are included (i.e. the D16 filter is suppressed).
    pub(crate) fn includes_deleted(&self) -> bool {
        self.include_deleted
    }
}

/// Terse alias for [`QueryOptions`], so call sites read `Q::new()` (D14).
pub type Q<E> = QueryOptions<E>;

/// A page of query results plus the total number of matching rows before pagination.
#[derive(Debug, Clone, PartialEq)]
pub struct DataTable<T> {
    /// The rows for the requested page.
    pub data: Vec<T>,
    /// Total rows matching the filter before `skip` / `take` were applied.
    pub total_count: u64,
}

/// Clamps a requested page size to [`MAX_PAGE_SIZE`], logging at `debug` when it does.
fn clamp_page_size(requested: u64) -> u64 {
    if requested > MAX_PAGE_SIZE {
        tracing::debug!(
            requested,
            max = MAX_PAGE_SIZE,
            "requested page size exceeds the maximum; clamping"
        );
        MAX_PAGE_SIZE
    } else {
        requested
    }
}

#[cfg(test)]
#[path = "../../../../tests/infrastructure/persistence/repositories/query.rs"]
mod tests;
