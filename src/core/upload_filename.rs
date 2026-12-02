//! [`UploadFilename`] — the label a sender called the file they sent, after boundary
//! validation (file-upload technical-spec §9). **Bare `§` references in this module are to
//! that spec.**

use std::fmt;

use crate::core::settings::error::AppError;

/// A filename that has passed §9's validation, exactly as the sender spelled it.
#[derive(Clone, PartialEq, Eq)]
pub struct UploadFilename(String);

impl UploadFilename {
    /// The name of the multipart field this is parsed from, and the only field name a
    /// rejection reports.
    pub const FIELD: &'static str = "filename";

    /// The upper bound on a filename, in **bytes**: 255.
    pub const MAX_LEN: usize = 255;

    /// Validates `raw` against §9's table and returns the filename unchanged.
    ///
    /// # Errors
    /// Returns [`AppError::Validation`] naming the [`FIELD`](Self::FIELD) field for
    /// anything in that table — 422 with wire code `VALIDATION`. The rejected value goes
    /// nowhere: the variant carries static field names only, so neither the response body
    /// nor the log line can echo what the sender sent (security §2) — which matters more
    /// here than for the sibling newtypes, because §15 marks *accepted* filenames
    /// never-loggable too.
    pub fn parse(raw: &str) -> Result<Self, AppError> {
        if !is_well_formed(raw) {
            return Err(AppError::Validation {
                fields: vec![Self::FIELD],
            });
        }

        Ok(Self(raw.to_owned()))
    }

    /// The validated filename, exactly as the sender spelled it — the value
    /// `uploads.original_filename` stores and the response DTO carries.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Prints an opaque placeholder rather than the held filename.
impl fmt::Debug for UploadFilename {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("UploadFilename")
            .field(&"[redacted]")
            .finish()
    }
}

/// Whether `raw` survives every row of §9's table.
fn is_well_formed(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > UploadFilename::MAX_LEN {
        return false;
    }

    if raw.chars().all(char::is_whitespace) {
        return false;
    }

    if raw == "." || raw == ".." {
        return false;
    }

    let first = raw.chars().next();
    let last = raw.chars().next_back();
    if matches!(first, Some(' ' | '.')) || matches!(last, Some(' ' | '.')) {
        return false;
    }

    raw.chars().all(is_permitted)
}

/// Whether one character is outside §9's rejected set.
fn is_permitted(ch: char) -> bool {
    !matches!(
        ch,
        '/' | '\\'
        | '\u{0000}'..='\u{001F}'
        | '\u{007F}'
        | '\u{202A}'..='\u{202E}'
        | '\u{2066}'..='\u{2069}'
    )
}

#[cfg(test)]
#[path = "../../tests/core/upload_filename.rs"]
mod tests;
