//! [`UploadKind`] — what an uploaded file *is*, decided from its leading bytes and from
//! nothing else (file-upload technical-spec §7). **Bare `§` references in this module are
//! to that spec.**

use crate::core::settings::error::AppError;

/// One row of the allowlist: the bytes that identify a type and the two constants stored
/// for it.
struct AllowlistEntry {
    /// The exact leading bytes, compared at offset 0 and nowhere else.
    magic: &'static [u8],
    /// The value stored in `uploads.content_type` and returned in the response.
    content_type: &'static str,
    /// The extension appended to the server-generated storage name (§8).
    extension: &'static str,
}

/// A file type this API accepts — the closed allowlist of §7.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadKind {
    /// A PNG image. `image/png`, stored as `.png`.
    Png,
    /// A JPEG image. `image/jpeg`, stored as `.jpg`.
    Jpeg,
    /// A PDF document. `application/pdf`, stored as `.pdf`.
    Pdf,
}

impl UploadKind {
    /// Every kind, in the order [`sniff`](Self::sniff) tries them.
    const ALL: [Self; 3] = [Self::Png, Self::Jpeg, Self::Pdf];

    /// Decides the type of `bytes` from its leading bytes, or refuses it.
    ///
    /// # Errors
    /// Returns [`AppError::UnsupportedMediaType`] — 415, wire code
    /// `UNSUPPORTED_MEDIA_TYPE` — when the leading bytes match no row of the allowlist,
    /// **including when there are no bytes at all**. §14.4 puts an empty body here rather
    /// than in `Validation`, so a zero-byte upload is a 415 and never reaches
    /// `ck_uploads_byte_size_positive`.
    ///
    /// The error names neither the bytes seen nor the types accepted: the sender sent the
    /// bytes one request ago, and the allowlist is this API's documentation rather than an
    /// error body's job (`AppError::UnsupportedMediaType` carries the full argument).
    pub fn sniff(bytes: &[u8]) -> Result<Self, AppError> {
        for kind in Self::ALL {
            if bytes.starts_with(kind.entry().magic) {
                return Ok(kind);
            }
        }

        Err(AppError::UnsupportedMediaType)
    }

    /// The content type stored in `uploads.content_type` and returned in the response.
    pub const fn content_type(self) -> &'static str {
        self.entry().content_type
    }

    /// The extension the server-generated storage name ends in (§8).
    pub const fn extension(self) -> &'static str {
        self.entry().extension
    }

    /// This kind's row of the allowlist — **the table** (§7.1).
    const fn entry(self) -> AllowlistEntry {
        match self {
            Self::Png => AllowlistEntry {
                magic: &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A],
                content_type: "image/png",
                extension: "png",
            },
            Self::Jpeg => AllowlistEntry {
                magic: &[0xFF, 0xD8, 0xFF],
                content_type: "image/jpeg",
                extension: "jpg",
            },
            Self::Pdf => AllowlistEntry {
                magic: b"%PDF-",
                content_type: "application/pdf",
                extension: "pdf",
            },
        }
    }
}

#[cfg(test)]
#[path = "../../tests/core/upload_kind.rs"]
mod tests;
