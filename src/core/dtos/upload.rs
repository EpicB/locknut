//! The upload DTO — the wire shape of `POST /api/uploads`'s `201` body (file-upload
//! technical-spec §13). **Bare `§` references in this module are to that spec.**

use chrono::{DateTime, Utc};
use serde::{Serialize, Serializer};
use utoipa::ToSchema;

use crate::core::services::general::upload::StoredUpload;
use crate::core::upload_filename::UploadFilename;

/// Writes the validated filename out as a plain JSON string.
fn serialize_filename<S>(filename: &UploadFilename, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    serializer.serialize_str(filename.as_str())
}

/// A stored file: what was kept, as a client should describe it.
///
/// No storage name and no path — where the file lives on the server is not on the wire.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UploadResponse {
    /// The upload's identifier — the only handle a client gets.
    pub id: i64,

    /// The name the file was sent under, echoed back exactly as sent, so a client can show the
    /// person the name they chose. Display text only: it selects nothing on the server.
    #[serde(serialize_with = "serialize_filename")]
    #[schema(value_type = String)]
    pub filename: UploadFilename,

    /// The media type the server determined from the file's leading bytes — one of
    /// `image/jpeg`, `image/png`, or `application/pdf`. The declared `Content-Type` of the part
    /// is not consulted.
    pub content_type: String,

    /// The size of the file as written, in bytes.
    pub byte_size: i64,

    /// When the file was stored, as an RFC 3339 timestamp in UTC.
    pub created_on: DateTime<Utc>,
}

impl From<StoredUpload> for UploadResponse {
    /// Rename one field and drop nothing.
    fn from(stored: StoredUpload) -> Self {
        Self {
            id: stored.id,
            filename: stored.filename,
            content_type: stored.content_type,
            byte_size: stored.byte_size,
            created_on: stored.created_on,
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/core/dtos/upload.rs"]
mod tests;
