//! Wire DTOs — the request and response types the JSON API speaks (technical-spec §11).

pub mod auth;
pub mod localization;
pub mod lookup;
pub mod page;
pub mod resource;
pub mod upload;
pub mod user;

pub use auth::{LoginRequest, RefreshRequest, RegisterRequest, TokenPairResponse};
pub use localization::LanguageSummary;
pub use lookup::LookupSummary;
pub use page::Page;
pub use resource::{
    CreateResourceKeyRequest, ReplaceTranslationsRequest, ResourceKeyDetail, ResourceKeyQuery,
    TranslationInput, TranslationSet,
};
pub use upload::UploadResponse;
pub use user::{UpdateProfileRequest, UserProfileResponse};
