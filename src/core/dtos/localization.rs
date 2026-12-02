//! Localization DTOs — the wire shape of `GET /api/languages`, the two administrator language
//! write bodies, and the deliberate **absence** of a type for `GET /api/resources/{lang}`
//! (technical-spec §9; reference-data-crud technical-spec §12).

use sea_orm::FromQueryResult;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use validator::{Validate, ValidationError};

/// A locale: the tag to ask for a catalogue with, and the two flags a client needs before it
/// has asked.
///
/// The body the language list returns an array of, and the body each administrator language
/// write answers with. No language request body carries `isDefault` — the default moves only
/// through its own endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, FromQueryResult, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LanguageSummary {
    /// The locale tag, always lower case: `en`, `pt-br`, `zh-hant`. This is the value to hand
    /// back as `{lang}` when asking for a catalogue.
    pub code: String,

    /// The display name for a picker: the endonym — "Deutsch", not "German" — because the
    /// picker is read by someone who does not yet have a language they can read the list in.
    pub name: String,

    /// Whether the locale is right-to-left, so a client can set `dir` without keeping a table
    /// of its own in step with this one.
    pub is_rtl: bool,

    /// Whether this is the default locale — which one to show a visitor who has expressed no
    /// preference. At most one language is ever the default.
    pub is_default: bool,
}

/// The `languages.name` column width, `VARCHAR(64)` (`m20260727_000005_create_languages`), and the
/// upper bound reference-data-crud technical-spec §12 states for a language name.
const NAME_MAX_LEN: u64 = 64;

/// Rejects a `name` that is empty once trimmed — reference-data-crud technical-spec §12's
/// "non-blank after trim".
fn validate_not_blank(name: &str) -> Result<(), ValidationError> {
    if name.trim().is_empty() {
        return Err(ValidationError::new("blank"));
    }

    Ok(())
}

/// A new locale: its tag, its endonym, and its writing direction.
///
/// `isDefault` is not accepted here — a new language is never the default, and a body that
/// carries the field, or any other unknown field, is rejected rather than ignored. Move the
/// default with `PUT /api/admin/languages/{code}/default`.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateLanguageRequest {
    /// The locale tag: lower case, 2 to 35 characters, letters and digits in hyphen-separated
    /// subtags — `en`, `pt-br`, `zh-hant`.
    ///
    /// A malformed tag is rejected under the field name `lang`, the same name the catalogue
    /// path segment uses. Set once: a language's tag is never edited, so a wrong tag is a
    /// retire plus a create.
    pub code: String,

    /// The endonym: 1 to 64 characters, and not blank once trimmed.
    ///
    /// "Deutsch", not "German" — the language picker is read by somebody who does not yet have
    /// a language they can read the list in. Stored exactly as sent; it is display text.
    #[validate(length(min = 1, max = NAME_MAX_LEN), custom(function = validate_not_blank))]
    pub name: String,

    /// The writing direction. Required: an omitted `isRtl` is a 422, not a left-to-right
    /// default.
    pub is_rtl: bool,
}

/// An edit to an existing locale: the two fields that can change.
///
/// Neither `code` nor `isDefault` is accepted — a tag is immutable and the default moves only
/// through its own endpoint. A body carrying either, or any other unknown field, is rejected
/// rather than ignored. The language to edit is named by the path, never by the body.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateLanguageRequest {
    /// The endonym: 1 to 64 characters, and not blank once trimmed — the same bounds a create
    /// applies.
    #[validate(length(min = 1, max = NAME_MAX_LEN), custom(function = validate_not_blank))]
    pub name: String,

    /// The writing direction. Required: this replaces the editable fields rather than patching
    /// them, so an omitted `isRtl` is a 422 and not "leave it alone".
    pub is_rtl: bool,
}

#[cfg(test)]
#[path = "../../../tests/core/dtos/localization.rs"]
mod tests;
