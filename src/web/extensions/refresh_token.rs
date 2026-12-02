//! Opaque refresh-token generation and hashing.

use std::fmt;

use rand::TryRngCore;
use rand::rngs::OsRng;
use sea_orm::{DbErr, RuntimeErr};
use sha2::{Digest, Sha256};

use crate::core::settings::error::AppError;

/// Bytes of entropy drawn per token: 256 bits, the unguessability target (technical-spec
/// §8). Below this a token becomes brute-forceable; there is no reason to go lower.
const TOKEN_ENTROPY_BYTES: usize = 32;

/// A freshly generated refresh token: the plaintext to return **once**, and the hash to
/// **store**.
pub struct IssuedRefreshToken {
    /// The opaque token handed to the client in the response that issues it. A **live
    /// credential** until that response is sent: never stored, never logged. 64 lowercase
    /// hex chars encoding [`TOKEN_ENTROPY_BYTES`] of CSPRNG entropy.
    pub plaintext: String,
    /// The SHA-256 hex of [`plaintext`](Self::plaintext) — exactly 64 lowercase hex chars,
    /// the value the `refresh_tokens.token_hash VARCHAR(64)` column stores and the refresh
    /// path looks up by (technical-spec §8). Safe to persist; not safe to log.
    pub hash: String,
}

/// Prints an opaque placeholder for both fields rather than the token or its hash.
impl fmt::Debug for IssuedRefreshToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssuedRefreshToken")
            .field("plaintext", &"[redacted]")
            .field("hash", &"[redacted]")
            .finish()
    }
}

/// Generate a new opaque refresh token, returning its plaintext and its storage hash.
///
/// # Errors
/// Returns the coarse internal [`AppError::Database`] — a 500-class server fault, never a
/// client-facing auth code — if `OsRng` cannot fill the buffer. An OS CSPRNG read should
/// never fail on a supported target; if it does, that is a server fault, not a rejected
/// credential, so it is **not** mapped to an auth code. `getrandom`'s description of the
/// fault reaches the log through the error's source chain and never the response body; it
/// names the failure *kind*, never any token bytes (security.md §2).
pub fn generate() -> Result<IssuedRefreshToken, AppError> {
    let mut bytes = [0u8; TOKEN_ENTROPY_BYTES];
    OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|err| internal_fault("entropy draw", err))?;

    let plaintext = to_lower_hex(&bytes);
    let hash = hash(&plaintext);

    Ok(IssuedRefreshToken { plaintext, hash })
}

/// Hash a presented refresh token to its storage form: the SHA-256 hex of the plaintext.
pub fn hash(presented_token: &str) -> String {
    let digest = Sha256::digest(presented_token.as_bytes());
    to_lower_hex(&digest)
}

/// Lowercase hex of `bytes`, sized up front.
fn to_lower_hex(bytes: &[u8]) -> String {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX_DIGITS[(byte >> 4) as usize] as char);
        out.push(HEX_DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Map an internal generation failure onto the coarse internal 500 path.
fn internal_fault(stage: &str, detail: impl fmt::Display) -> AppError {
    AppError::Database(DbErr::Conn(RuntimeErr::Internal(format!(
        "refresh-token {stage} failed as an internal server fault: {detail}"
    ))))
}

#[cfg(test)]
#[path = "../../../tests/web/extensions/refresh_token.rs"]
mod tests;
