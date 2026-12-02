//! [`LookupType`] — the validated category name reference data is grouped by and
//! `GET /api/lookups/{type}` addresses a list with (reference-data-crud technical-spec §4).

use std::fmt;

use crate::core::settings::error::AppError;

/// The `lookups.lookup_type` column width, `VARCHAR(64)`, and the bound technical-spec §4
/// states. Checked first, so nothing longer is scanned character by character.
const MAX_LEN: usize = 64;

/// The name of the parameter this type is parsed from, and the only field name a rejection
/// reports.
const FIELD: &str = "type";

/// A reference-data category name that has passed boundary validation and been lowercased.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupType(String);

impl LookupType {
    /// Validates `raw` against technical-spec §4 and returns the lowercased category.
    ///
    /// # Errors
    /// Returns [`AppError::Validation`] naming the `type` field for anything else — 422 with wire
    /// code `VALIDATION`. The rejected value goes nowhere: the variant carries static field names
    /// only, so neither the response body nor the log line can echo what the caller sent
    /// (security §2) — which is also why a rejected newline has no log record to forge.
    pub fn parse(raw: &str) -> Result<Self, AppError> {
        if !is_well_formed(raw) {
            return Err(AppError::Validation {
                fields: vec![FIELD],
            });
        }

        Ok(Self(raw.to_ascii_lowercase()))
    }

    /// The validated, lowercased category — the string the cache key (§7) and the
    /// `lookups.lookup_type` equality filter (§5) are built from.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for LookupType {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for LookupType {
    /// Writes the lowercased category, so a key builder can interpolate it directly
    /// (`format!("lookup:v1:{lookup_type}")`) instead of reaching for the accessor.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Whether `raw` matches §4's grammar: one to [`MAX_LEN`] characters of `[A-Za-z0-9_]`, which is
/// `^[a-z0-9_]{1,64}$` once lowercased.
fn is_well_formed(raw: &str) -> bool {
    matches!(raw.len(), 1..=MAX_LEN)
        && raw
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

#[cfg(test)]
#[path = "../../tests/core/lookup_type.rs"]
mod tests;
