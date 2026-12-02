//! The upload contract and the stored record it reports.

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use crate::core::settings::error::AppError;
use crate::core::upload_filename::UploadFilename;
use crate::web::middlewares::current_user::CurrentUser;

/// One stored upload, as [`IUploadService::store`] reports it (file-upload technical-spec §12).
/// **Bare `§` references in this type and in [`IUploadService`] are to that spec.**
#[derive(Clone, Debug)]
pub struct StoredUpload {
    /// The record's `upload_id` — the wire identifier, and the only handle a client gets
    /// (§13). Sequential and therefore enumerable; §13 states the condition that makes that
    /// acceptable and open question 6 is where it is revisited.
    pub id: i64,
    /// The label the sender used, exactly as sent — display only, never a path (§9).
    pub filename: UploadFilename,
    /// The content type **the server decided** from the leading bytes (§7): one of
    /// `UploadKind`'s `&'static str` constants, never the declared value, which is not
    /// consulted at all.
    pub content_type: String,
    /// The size of the file as written, in bytes. `i64` to match the column.
    pub byte_size: i64,
    /// When the row was created — stamped by `Repository::add` from the acting session, never
    /// hand-set (CLAUDE rule 6), and rendered RFC 3339 by the DTO.
    pub created_on: DateTime<Utc>,
}

/// Accept one file: sniff it, name it, write it, and record it (§2, §11, §12).
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait IUploadService: Send + Sync {
    /// Store `bytes` as a file and a row on `actor`'s behalf, and report the row.
    ///
    /// # Errors
    /// [`AppError::UnsupportedMediaType`] (415) when the leading bytes match no allowlist
    /// entry, which includes an empty body; [`AppError::Storage`] (500) when the filesystem
    /// refuses the write; [`AppError::Database`] (500) when the insert or the commit is
    /// refused — including a `storage_name` collision, which is a 128-bit accident or an
    /// entropy failure rather than a client condition and so is deliberately **not**
    /// [`AppError::Conflict`] (§11).
    async fn store(
        &self,
        actor: &CurrentUser,
        filename: &UploadFilename,
        bytes: &[u8],
    ) -> Result<StoredUpload, AppError>;
}

/// Compile-time proof that [`IUploadService`] is dyn-compatible (object-safe).
const _ASSERT_DYN: fn(&dyn IUploadService) = |_| {};

#[cfg(test)]
#[path = "../../../../tests/core/services/general/upload.rs"]
mod tests;
