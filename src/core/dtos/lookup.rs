//! Lookup DTOs — the wire shape of `GET /api/lookups/{type}` and of the three administrator
//! lookup writes (reference-data-crud technical-spec §12). **Bare `§` references in this module
//! are to that spec.**

use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;
use validator::{Validate, ValidationError};

use crate::core::entities::lookup;

/// One entry of a reference-data category: what to show, and the id to edit it by.
///
/// The category is not echoed back — the request already named it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LookupSummary {
    /// The entry's identifier, and the address to edit or delete it by. Present because `code`
    /// is editable and so cannot be that address.
    pub id: i64,

    /// The machine value to branch on: lower case, and unique within its category. Editable,
    /// so do not use it as an address.
    pub code: String,

    /// The display text. Not localized — a label that needs translating is a resource key, not
    /// a lookup.
    pub name: String,
}

impl From<lookup::Model> for LookupSummary {
    /// Keep the three wire fields and drop the other six columns.
    fn from(model: lookup::Model) -> Self {
        Self {
            id: model.lookup_id,
            code: model.code,
            name: model.name,
        }
    }
}

/// The `lookups.code` column width, `VARCHAR(64)`, and §12's upper bound.
const CODE_MAX_LEN: usize = 64;

/// The `lookups.name` column width, `VARCHAR(128)`, and §12's upper bound — wider than the code
/// because a display name is prose-adjacent ("Bosnia and Herzegovina") but still bounded.
const NAME_MAX_LEN: u64 = 128;

/// Lower-cases the field **as it deserializes**, ahead of every `validator` rule on it.
fn deserialize_lower_case<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let submitted = String::deserialize(deserializer)?;
    Ok(submitted.to_ascii_lowercase())
}

/// Rejects any `code` that is not one to [`CODE_MAX_LEN`] characters of `[a-z0-9_-]` (§12).
fn validate_lookup_code(code: &str) -> Result<(), ValidationError> {
    if matches!(code.len(), 1..=CODE_MAX_LEN)
        && code.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
        })
    {
        return Ok(());
    }

    Err(ValidationError::new("lookup_code"))
}

/// Rejects a `name` that is empty once trimmed — §12's "non-blank after trim".
fn validate_not_blank(name: &str) -> Result<(), ValidationError> {
    if name.trim().is_empty() {
        return Err(ValidationError::new("blank"));
    }

    Ok(())
}

/// A new reference-data entry: the category it joins, its machine value, and its label.
///
/// The `id` is assigned by the server. Any field this type does not name — `id`, `createdBy`,
/// `isDeleted` — is rejected rather than ignored.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateLookupRequest {
    /// The category the entry joins: 1 to 64 characters of lower-case letters, digits, and
    /// underscores — the same spelling the category read takes in its path.
    ///
    /// A malformed category is rejected under the field name `type`. Set once: an entry never
    /// moves between categories, so an update body has no `lookupType`.
    pub lookup_type: String,

    /// The machine value: 1 to 64 characters matching `^[a-z0-9_-]+$`, lower-cased before it is
    /// stored, and unique within its category. A duplicate is a 409.
    #[serde(deserialize_with = "deserialize_lower_case")]
    #[validate(custom(function = validate_lookup_code))]
    pub code: String,

    /// The display text: 1 to 128 characters, and not blank once trimmed.
    #[validate(length(min = 1, max = NAME_MAX_LEN), custom(function = validate_not_blank))]
    pub name: String,
}

/// An edit to an existing reference-data entry: the two fields that can change.
///
/// Neither `lookupType` nor `id` is accepted — an entry never changes category, and the entry
/// to edit is named by the path. A body carrying either, or any other unknown field, is
/// rejected rather than ignored.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateLookupRequest {
    /// The machine value: 1 to 64 characters matching `^[a-z0-9_-]+$`, lower-cased before it is
    /// stored, and unique within its category — the same rule a create applies.
    #[serde(deserialize_with = "deserialize_lower_case")]
    #[validate(custom(function = validate_lookup_code))]
    pub code: String,

    /// The display text: 1 to 128 characters, and not blank once trimmed — the same bounds a
    /// create applies.
    #[validate(length(min = 1, max = NAME_MAX_LEN), custom(function = validate_not_blank))]
    pub name: String,
}

#[cfg(test)]
#[path = "../../../tests/core/dtos/lookup.rs"]
mod tests;
