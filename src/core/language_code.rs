//! [`LanguageCode`] — the validated locale tag `GET /api/resources/{lang}` addresses a
//! catalogue by (technical-spec §11).

use std::fmt;

use crate::core::settings::error::AppError;

/// The `languages.code` column width, `VARCHAR(16)`, and the bound technical-spec §11
/// states. Checked first, so nothing longer is scanned character by character.
const MAX_LEN: usize = 16;

/// The name of the path parameter this type is parsed from, and the only field name a
/// rejection reports.
pub(crate) const FIELD: &str = "lang";

/// A locale tag that has passed boundary validation and been lowercased.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageCode(String);

impl LanguageCode {
    /// Validates `raw` against technical-spec §11 and returns the lowercased code.
    ///
    /// # Errors
    /// Returns [`AppError::Validation`] naming the `lang` field for anything else — 422
    /// with wire code `VALIDATION`. (§10's table says 400; Amendment 1 to that document
    /// settles 422, because `AppError::Validation` is the project's only
    /// boundary-validation variant and this slice adds none.) The rejected value goes
    /// nowhere: the variant carries static field names only, so neither the response body
    /// nor the log line can echo what the caller sent (security §2) — which is also why a
    /// rejected newline has no log record to forge.
    pub fn parse(raw: &str) -> Result<Self, AppError> {
        if !is_well_formed(raw) {
            return Err(AppError::Validation {
                fields: vec![FIELD],
            });
        }

        Ok(Self(raw.to_ascii_lowercase()))
    }

    /// The validated, lowercased code — the string the cache key (§5) and the
    /// `languages.code` equality filter (§4) are built from.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for LanguageCode {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for LanguageCode {
    /// Writes the lowercased code, so a key builder can interpolate the code directly
    /// (`format!("i18n:v1:res:{code}")`) instead of reaching for the accessor.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Whether `raw` matches §11's grammar: `[A-Za-z]{2,3}` optionally followed by
/// `-[A-Za-z0-9]{2,8}`, case-insensitively, within [`MAX_LEN`].
fn is_well_formed(raw: &str) -> bool {
    if raw.len() > MAX_LEN {
        return false;
    }

    match raw.split_once('-') {
        Some((primary, subtag)) => is_primary(primary) && is_subtag(subtag),
        None => is_primary(raw),
    }
}

/// Two or three ASCII letters.
fn is_primary(candidate: &str) -> bool {
    matches!(candidate.len(), 2..=3) && candidate.chars().all(|c| c.is_ascii_alphabetic())
}

/// Two to eight ASCII alphanumerics — a script (`hant`) or a region (`br`, `419`).
fn is_subtag(candidate: &str) -> bool {
    matches!(candidate.len(), 2..=8) && candidate.chars().all(|c| c.is_ascii_alphanumeric())
}

#[cfg(test)]
#[path = "../../tests/core/language_code.rs"]
mod tests;
