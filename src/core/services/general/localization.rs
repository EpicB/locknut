//! The public localization-read contract.

use std::collections::BTreeMap;

use async_trait::async_trait;

use crate::core::dtos::localization::LanguageSummary;
use crate::core::language_code::LanguageCode;
use crate::core::settings::error::AppError;

/// The two public localization reads: the catalogue of languages, and one language's strings
/// (db-driven-i18n technical-spec §8, §9). **Bare `§` references in this doc and in its two
/// methods are to that spec**, not to the auth one that `IAuthService` and `IUserService` cite.
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait ILocalizationService: Send + Sync {
    /// Every live language, ordered by `code`.
    ///
    /// # Errors
    /// [`AppError::Database`] (500) for a persistence fault. Nothing else: there is no input
    /// to reject, no row that has to exist, and no cache failure that can be seen from here
    /// (§6).
    async fn languages(&self) -> Result<Vec<LanguageSummary>, AppError>;

    /// Every live string for `code`, as the flat identifier → text map the endpoint serves.
    ///
    /// # Errors
    /// [`AppError::NotFound`] (404) when no live language has that code — unknown and
    /// soft-deleted, deliberately indistinguishable, and with no list of valid codes in the
    /// body (§10); [`AppError::Database`] (500) for a persistence fault. A cache failure is
    /// neither (§6).
    async fn resources(&self, code: &LanguageCode) -> Result<BTreeMap<String, String>, AppError>;
}

/// Compile-time proof that [`ILocalizationService`] is dyn-compatible (object-safe).
const _ASSERT_DYN: fn(&dyn ILocalizationService) = |_| {};

#[cfg(test)]
#[path = "../../../../tests/core/services/general/localization.rs"]
mod tests;
