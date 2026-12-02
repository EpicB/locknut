//! [`PhoneNumber`] — a recipient number in E.164 form, after boundary validation
//! (outbound-notifications technical-spec §9). **Bare `§` references in this module are to
//! that spec.**

use std::fmt;

use crate::core::settings::error::AppError;

/// The most digits E.164 allows after the `+`: 15, including the country code.
const MAX_DIGITS: usize = 15;

/// The longest accepted input in bytes: the `+` plus [`MAX_DIGITS`].
const MAX_LEN: usize = MAX_DIGITS + 1;

/// A phone number that has passed §9's validation, in E.164 form and exactly as given.
#[derive(Clone, PartialEq, Eq)]
pub struct PhoneNumber(String);

impl PhoneNumber {
    /// The name of the field a rejection reports, and the only thing a rejection carries.
    pub const FIELD: &'static str = "phone";

    /// Validates `raw` against §9 and returns the number unchanged.
    ///
    /// # Errors
    /// Returns [`AppError::Validation`] naming the [`FIELD`](Self::FIELD) field for anything
    /// else — 422 with wire code `VALIDATION`. The rejected value goes nowhere: the variant
    /// carries static field names only, so neither the response body nor the log line can
    /// echo what the caller sent (security §2) — which matters as much for an *accepted*
    /// number here, since §13 keeps those out of the log too.
    pub fn parse(raw: &str) -> Result<Self, AppError> {
        if !is_well_formed(raw) {
            return Err(AppError::Validation {
                fields: vec![Self::FIELD],
            });
        }

        Ok(Self(raw.to_owned()))
    }

    /// The validated number, exactly as it was parsed — the value the outbound request's
    /// `To` field carries (§10) and the one criterion 23 requires to survive unchanged.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Prints an opaque placeholder rather than the held number.
impl fmt::Debug for PhoneNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("PhoneNumber").field(&"[redacted]").finish()
    }
}

/// Whether `raw` is E.164 and only E.164: `+`, then 1–[`MAX_DIGITS`] ASCII digits, the first
/// non-zero.
fn is_well_formed(raw: &str) -> bool {
    if raw.len() > MAX_LEN {
        return false;
    }

    let mut bytes = raw.bytes();

    if bytes.next() != Some(b'+') {
        return false;
    }

    if !matches!(bytes.next(), Some(b'1'..=b'9')) {
        return false;
    }

    bytes.all(|byte| byte.is_ascii_digit())
}

#[cfg(test)]
#[path = "../../tests/core/phone_number.rs"]
mod tests;
