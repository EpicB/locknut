//! Access-token signing and verification (HS256).

use std::fmt;

use chrono::{Duration, Utc};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use sea_orm::{ActiveEnum, DbErr, RuntimeErr};
use serde::{Deserialize, Serialize};

use crate::core::enums::UserRole;
use crate::core::settings::error::AppError;

/// The algorithm every token in this codebase is signed and verified with.
const ALGORITHM: Algorithm = Algorithm::HS256;

/// The validated claim set carried by an access token (technical-spec §8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Claims {
    /// `sub` — the authenticated user's id, as its decimal string. JWT models `sub` as a
    /// string (RFC 7519 §4.1.2), and it matches the decimal-string audit author the
    /// persistence layer stamps (technical-spec §1); the extractor parses it back to the
    /// `i64` user id.
    pub sub: String,

    /// `role` — the [`UserRole`] discriminant (the `user_type` `SMALLINT`, technical-spec
    /// §3) **as it stood when this token was signed**, and nothing more.
    pub role: i16,

    /// `sessionVersion` — the account's session version when this token was signed. Required: a
    /// token without it does not decode. The guard refuses a token whose version is not the
    /// account's (D108).
    pub session_version: i32,

    /// `iat` — issued-at, seconds since the Unix epoch. Set by [`sign`] from the current
    /// time.
    iat: i64,

    /// `exp` — expiry, seconds since the Unix epoch. Set by [`sign`] as `iat + ttl` and
    /// enforced by [`verify`]; a token past it is refused. Readable through
    /// [`expires_at`](Self::expires_at), which is where the reason it is readable at all is
    /// written down.
    exp: i64,

    /// `iss` — the issuer, verified by [`verify`] against the expected value
    /// (security.md §4).
    iss: String,

    /// `aud` — the audience, verified by [`verify`] against the expected value
    /// (security.md §4).
    aud: String,
}

impl Claims {
    /// When this token stops being accepted, as seconds since the Unix epoch.
    #[must_use]
    pub fn expires_at(&self) -> TokenExpiry {
        TokenExpiry(self.exp)
    }
}

/// A verified token's `exp`: seconds since the Unix epoch, in a type of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenExpiry(i64);

impl TokenExpiry {
    /// The expiry as a bare Unix timestamp, for the one API that takes one.
    #[must_use]
    pub fn as_unix_seconds(self) -> i64 {
        self.0
    }
}

/// Sign an access token for `user_id` holding `role` at `session_version`, valid for `ttl` from
/// now.
///
/// # Errors
/// Returns the coarse internal [`AppError::Database`] — a 500-class server fault, never a
/// client-facing auth code — if the expiry computation overflows the representable time
/// range or the encoder itself fails. Both are server defects that should not occur with
/// a sane `ttl`; the library's description of the fault reaches the log through the
/// error's source chain and never the response body or the token (security.md §2, §11).
pub fn sign(
    user_id: i64,
    role: UserRole,
    session_version: i32,
    secret: &[u8],
    issuer: &str,
    audience: &str,
    ttl: Duration,
) -> Result<String, AppError> {
    let now = Utc::now();
    let expires_at = now
        .checked_add_signed(ttl)
        .ok_or_else(|| {
            internal_fault(
                "expiry computation",
                "the token lifetime is outside the representable time range",
            )
        })?
        .timestamp();

    let claims = Claims {
        sub: user_id.to_string(),
        role: role.to_value(),
        session_version,
        iat: now.timestamp(),
        exp: expires_at,
        iss: issuer.to_owned(),
        aud: audience.to_owned(),
    };

    encode(
        &Header::new(ALGORITHM),
        &claims,
        &EncodingKey::from_secret(secret),
    )
    .map_err(|err| internal_fault("token encoding", err))
}

/// Verify a client-presented access token, returning its [`Claims`] only if every check
/// passes.
///
/// # Errors
/// Returns [`AppError::Unauthenticated`] (401 `UNAUTHENTICATED`) for **every** failure —
/// bad signature, wrong algorithm, expired, wrong `iss`, wrong `aud`, a missing required
/// claim, or a malformed token — deliberately indistinguishable to the client
/// (technical-spec §9). The reason is a diagnostic distinction only; naming it on the
/// wire narrows an attacker's guesses, so the library's error is dropped rather than
/// surfaced, and neither it nor the token ever reaches the body or a log (security.md §2).
pub fn verify(
    token: &str,
    secret: &[u8],
    expected_issuer: &str,
    expected_audience: &str,
) -> Result<Claims, AppError> {
    let mut validation = Validation::new(ALGORITHM);
    validation.leeway = 0;
    validation.validate_exp = true;
    validation.validate_aud = true;
    validation.set_issuer(&[expected_issuer]);
    validation.set_audience(&[expected_audience]);
    validation.set_required_spec_claims(&["exp", "iss", "aud"]);

    decode::<Claims>(token, &DecodingKey::from_secret(secret), &validation)
        .map(|data| data.claims)
        .map_err(|_| AppError::Unauthenticated)
}

/// Map an internal signing failure onto the coarse internal 500 path.
fn internal_fault(stage: &str, detail: impl fmt::Display) -> AppError {
    AppError::Database(DbErr::Conn(RuntimeErr::Internal(format!(
        "jwt {stage} failed as an internal server fault: {detail}"
    ))))
}

#[cfg(test)]
#[path = "../../../tests/web/extensions/jwt.rs"]
mod tests;
