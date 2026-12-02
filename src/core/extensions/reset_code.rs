//! Emailed password-reset code generation and hashing.

use std::fmt;

use rand::SeedableRng;
use rand::distr::{Distribution, Uniform};
use rand::rngs::StdRng;
use sea_orm::{DbErr, RuntimeErr};

use crate::core::settings::error::AppError;
use crate::web::extensions::refresh_token;

/// The number of decimal digits an emailed password-reset code carries (password-reset
/// technical-spec §10, §12).
pub(crate) const RESET_CODE_LEN: usize = 6;

/// The largest value a code can take: `10^RESET_CODE_LEN - 1`, i.e. `999_999`.
const RESET_CODE_MAX: u32 = 10u32.pow(RESET_CODE_LEN as u32) - 1;

/// A freshly generated reset code: the plaintext to **mail once**, and the hash to **store**.
pub struct IssuedResetCode {
    /// The six-digit code mailed to the account's address. A **live credential** until the
    /// row it was issued against is consumed or expires: never stored, never logged, never
    /// returned in an HTTP response. Exactly [`RESET_CODE_LEN`] ASCII digits, **leading zeros
    /// included** — `7` is `"000007"`, not `"7"`.
    pub plaintext: String,
    /// The SHA-256 hex of [`plaintext`](Self::plaintext) — exactly 64 lowercase hex chars,
    /// the value the `password_reset_codes.code_hash VARCHAR(64)` column stores and the
    /// verify path compares against in constant time (technical-spec §1, §2). Safe to
    /// persist; not safe to log.
    pub hash: String,
}

/// Prints an opaque placeholder for both fields rather than the code or its hash.
impl fmt::Debug for IssuedResetCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssuedResetCode")
            .field("plaintext", &"[redacted]")
            .field("hash", &"[redacted]")
            .finish()
    }
}

/// Generate a new password-reset code, returning its plaintext and its storage hash.
///
/// # Errors
/// Returns the coarse internal [`AppError::Database`] — a 500-class server fault, never a
/// client-facing auth code — if the OS CSPRNG cannot be read, or (unreachably, since the
/// bounds are the constants above) if the sampling range is rejected as empty. A CSPRNG read
/// should never fail on a supported target; if it does, that is a server fault, not a
/// rejected credential. The description reaches the log through the error's source chain and
/// never the response body; it names the failure *kind*, never any code digits
/// (security.md §2).
pub fn generate() -> Result<IssuedResetCode, AppError> {
    let mut rng = StdRng::try_from_os_rng().map_err(|err| internal_fault("entropy draw", err))?;

    let codes = Uniform::new_inclusive(0, RESET_CODE_MAX)
        .map_err(|err| internal_fault("code range construction", err))?;

    let plaintext = format_code(codes.sample(&mut rng));
    let hash = hash(&plaintext);

    Ok(IssuedResetCode { plaintext, hash })
}

/// Hash a presented reset code to its storage form: the SHA-256 hex of the six digits.
pub fn hash(presented_code: &str) -> String {
    refresh_token::hash(presented_code)
}

/// Render a sampled value as exactly [`RESET_CODE_LEN`] ASCII digits, **left-padded with
/// zeros**.
fn format_code(value: u32) -> String {
    format!("{value:0width$}", width = RESET_CODE_LEN)
}

/// Map an internal generation failure onto the coarse internal 500 path.
fn internal_fault(stage: &str, detail: impl fmt::Display) -> AppError {
    AppError::Database(DbErr::Conn(RuntimeErr::Internal(format!(
        "reset-code {stage} failed as an internal server fault: {detail}"
    ))))
}

#[cfg(test)]
#[path = "../../../tests/core/extensions/reset_code.rs"]
mod tests;
