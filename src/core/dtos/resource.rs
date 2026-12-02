//! Resource-key DTOs — the wire shape of the four administrator routes under
//! `/api/admin/resource-keys` (reference-data-crud technical-spec §12, §14). **Bare `§` references
//! in this module are to that spec.**

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use validator::{Validate, ValidationError, ValidationErrors};

use crate::infrastructure::persistence::MAX_PAGE_SIZE;

/// One string identifier and every live translation of it.
///
/// The element of the administrator resource-key listing, and the body the two resource-key
/// writes answer with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResourceKeyDetail {
    /// The key's identifier, and the address to replace its values or delete it by. The key
    /// itself is not the address: it is arbitrary text, including characters a path segment
    /// cannot carry.
    pub id: i64,

    /// The identifier client code looks up — `GENERAL_SAVE` — matched by exact equality, case
    /// and all. Never normalised, and never edited: a mis-spelled key is a delete plus a create.
    pub key: String,

    /// The live translations, language tag to text, ordered by tag.
    ///
    /// `{}` rather than `null` when the key has no translations yet, so a client never has to
    /// tell an absent map from an empty one. A deleted translation is absent, and so is one in
    /// a deleted language.
    pub values: BTreeMap<String, String>,
}

/// The `resource_values.value` bound, 4096 characters — an **application** decision, and the only
/// one there is.
const VALUE_MAX_LEN: u64 = 4096;

/// One entry of a translation set: a language, and this identifier's text in it.
///
/// The element both resource-key write bodies carry. A language is named by its tag, never by
/// an id, and any field this type does not name is rejected rather than ignored.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TranslationInput {
    /// The locale this text is in: a language tag, lower case, 2 to 35 characters.
    ///
    /// A tag that names no live language is also a 422, and every tag in the body is resolved
    /// before the first write — so one unknown tag writes nothing at all.
    pub lang: String,

    /// The translated text: 1 to 4096 characters, stored exactly as sent.
    ///
    /// Whitespace-only is accepted — a single space is a legitimate translation. An empty
    /// string is not: to remove a language's translation, omit it from a replace body.
    #[validate(length(min = 1, max = VALUE_MAX_LEN))]
    pub value: String,
}

/// The `resource_keys.key` column width, `VARCHAR(128)`, and §12's upper bound.
const KEY_MAX_LEN: u64 = 128;

/// §12's cap on the number of translation entries in one request body: **100**.
const MAX_TRANSLATION_ENTRIES: usize = 100;

/// A translation set: a JSON array of at most 100 entries, each a language and its text.
///
/// One entry per language; two entries naming the same language are rejected.
#[derive(Debug, Deserialize, ToSchema)]
pub struct TranslationSet(pub Vec<TranslationInput>);

impl Validate for TranslationSet {
    /// The cap first, and **only** the cap when it fails.
    fn validate(&self) -> Result<(), ValidationErrors> {
        if self.0.len() > MAX_TRANSLATION_ENTRIES {
            let mut errors = ValidationErrors::new();
            errors.add("count", ValidationError::new("too_many_entries"));
            return Err(errors);
        }

        self.0.validate()
    }
}

/// §12's bound on the listing's `search` term: ≤128 characters, the same width as the column it is
/// matched against.
const SEARCH_MAX_LEN: u64 = 128;

/// Rejects a `key` that is empty once trimmed — §12's "non-blank".
fn validate_not_blank(key: &str) -> Result<(), ValidationError> {
    if key.trim().is_empty() {
        return Err(ValidationError::new("blank"));
    }

    Ok(())
}

/// The default `pageSize` when the client sends none: [`MAX_PAGE_SIZE`], 200.
fn default_page_size() -> u64 {
    MAX_PAGE_SIZE
}

/// The resource-key listing's query string: an optional search term and a page.
///
/// Every parameter has a default, so the bare path is a valid request: the first page of
/// everything. Results are always ordered by key, ascending — there is no sort parameter, and
/// any parameter this type does not name is rejected rather than ignored.
#[derive(Debug, Deserialize, Validate, IntoParams, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct ResourceKeyQuery {
    /// A substring to match against the key, at most 128 characters. Omit it to list every
    /// key. `%` and `_` are matched literally, not as wildcards.
    #[validate(length(max = SEARCH_MAX_LEN))]
    pub search: Option<String>,

    /// The zero-based page number. Negative values are a 422; a page past the end is an empty
    /// `data` with a truthful `totalCount`, not a 404.
    #[serde(default)]
    pub page_index: u64,

    /// How many keys the page holds. Clamped to 200 rather than rejected, so asking for more
    /// is a 200 with 200 rows. `pageSize=0` is a truthful `totalCount` with no rows.
    #[serde(default = "default_page_size")]
    pub page_size: u64,
}

/// A new resource key and every translation of it, in one request.
///
/// The key and its translations are written together or not at all, so a key never appears in
/// a catalogue with no text behind it. The `id` is assigned by the server, and any field this
/// type does not name is rejected rather than ignored.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateResourceKeyRequest {
    /// The identifier client code looks up: 1 to 128 characters, not blank, any text, and
    /// stored exactly as sent — case is never folded.
    ///
    /// Must be unique among live keys; a duplicate is a 409. Reusing a deleted key's spelling
    /// succeeds.
    #[validate(length(min = 1, max = KEY_MAX_LEN), custom(function = validate_not_blank))]
    pub key: String,

    /// The translations: at most 100 entries. May be empty — that is a key with no text yet,
    /// which the listing renders as `"values": {}`.
    ///
    /// A rejection anywhere in the list names the field `values`, not the offending entry.
    #[validate(nested)]
    pub values: TranslationSet,
}

/// A resource key's whole translation set.
///
/// A replace, not a merge: the submitted set becomes the key's set exactly, so a language
/// present before and omitted here loses its translation. An empty `values` removes them all.
/// Neither `key` nor `id` is accepted — the key to replace is named by the path, and a key's
/// spelling never changes.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplaceTranslationsRequest {
    /// The key's new translation set: at most 100 entries, under the same rules a create
    /// applies. May be empty, which removes every translation.
    #[validate(nested)]
    pub values: TranslationSet,
}

#[cfg(test)]
#[path = "../../../tests/core/dtos/resource.rs"]
mod tests;
