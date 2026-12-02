//! [`Page<T>`] — the wire shape of a paged response (reference-data-crud technical-spec §12 and
//! Amendment 1 part A). **Bare `§` references in this module are to that spec.**

use serde::Serialize;
use utoipa::ToSchema;

use crate::infrastructure::persistence::DataTable;

/// One page of results, and the number of rows the filter matched.
///
/// The body of every paged endpoint. Page count and "is there a next page" are not sent: they
/// are `totalCount` and the page size that was asked for.
#[derive(Clone, Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    /// The rows of the page that was asked for, in the order the read returned them.
    ///
    /// An empty page is `[]`, never `null`.
    pub data: Vec<T>,

    /// How many rows match the filter in total, before paging — not the length of `data`.
    ///
    /// This and the page size that was asked for are everything a pager needs.
    pub total_count: u64,
}

impl<T> From<DataTable<T>> for Page<T> {
    /// Moves both fields across and invents neither.
    fn from(table: DataTable<T>) -> Self {
        Self {
            data: table.data,
            total_count: table.total_count,
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/core/dtos/page.rs"]
mod tests;
