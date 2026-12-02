//! [`Translation`] — one entry of a translation set, after boundary validation
//! (reference-data-crud technical-spec §10, Amendment 2 §E). **Bare `§` references in this module
//! are to that spec.**

use crate::core::language_code::LanguageCode;

/// A language and one identifier's text in it, both already validated (§10, §12).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Translation {
    /// The locale this text is in — validated and lowercased, and the segment
    /// `i18n:v1:res:{code}` is built from when the write invalidates (§7).
    pub lang: LanguageCode,

    /// The translated text, 1..=4096 characters as the boundary bounded it (§12).
    pub value: String,
}
