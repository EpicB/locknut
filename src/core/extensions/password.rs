//! Password hashing and verification, at most one per core at once, and the dummy-hash
//! timing primitive.

use std::fmt;
use std::sync::LazyLock;

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{
    Error as Argon2HashError, PasswordHash, PasswordHasher, PasswordVerifier, SaltString,
};
use argon2::{Algorithm, Argon2, Params, Version};
use sea_orm::{DbErr, RuntimeErr};
use tokio::sync::{Semaphore, SemaphorePermit};

use crate::core::settings::error::AppError;

/// One permit per password-hash computation that may run at once (D105).
// ponytail: no setting. The bound follows the cores this process may use, so the most hashing
// can hold is that many times the cost one hash is computed at: 152 MiB for 8 cores at 19456
// KiB. Add a setting, for example `auth.max_concurrent_hashes`, when a deploy's core count and
// its memory disagree.
static HASH_PERMITS: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(hash_permits()));

/// How many may run at once: the cores this process may use, or one when that cannot be read.
fn hash_permits() -> usize {
    std::thread::available_parallelism().map_or(1, |cores| cores.get())
}

/// One place in the hashing queue, taken ahead of the work that will need it (D105).
#[derive(Debug)]
pub struct HashPermit(SemaphorePermit<'static>);

impl HashPermit {
    /// Waits for a place in the hashing queue.
    ///
    /// # Errors
    /// Returns the coarse internal [`AppError::Database`] if the semaphore is closed, which
    /// nothing does.
    pub async fn acquire() -> Result<Self, AppError> {
        HASH_PERMITS
            .acquire()
            .await
            .map(Self)
            .map_err(|_| internal_fault("hashing permit", "the semaphore is closed"))
    }

    /// As [`hash_password`], on the place this permit holds. The blocking task keeps the permit
    /// until it returns.
    ///
    /// # Errors
    /// As [`hash_password`].
    pub async fn hash_password(
        self,
        password: String,
        memory_kib: u32,
        iterations: u32,
        parallelism: u32,
    ) -> Result<String, AppError> {
        run_under(self, move || -> Result<String, AppError> {
            let params = Params::new(memory_kib, iterations, parallelism, None)
                .map_err(|err| internal_fault("parameter setup", err))?;
            let hasher = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
            let salt = SaltString::generate(&mut OsRng);
            let phc = hasher
                .hash_password(password.as_bytes(), &salt)
                .map_err(|err| internal_fault("hashing", err))?
                .to_string();
            Ok(phc)
        })
        .await?
    }
}

/// Runs `work` on the blocking pool under `permit`, which the task holds until it returns.
///
/// # Errors
/// Returns the coarse internal [`AppError::Database`] if the task cannot be joined.
async fn run_under<T, F>(permit: HashPermit, work: F) -> Result<T, AppError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(move || {
        let HashPermit(_held) = permit;
        work()
    })
    .await
    .map_err(join_fault)
}

/// Hash `password` with Argon2id at the given cost, returning its PHC string. Waits for a
/// [`HashPermit`] first.
///
/// # Errors
/// Returns the coarse internal [`AppError::Database`] — a 500-class server fault, never a
/// client-facing auth code — if the cost parameters are rejected or the hashing itself
/// fails. The argon2 message reaches the log through the error's source chain and never
/// the response body.
pub async fn hash_password(
    password: String,
    memory_kib: u32,
    iterations: u32,
    parallelism: u32,
) -> Result<String, AppError> {
    HashPermit::acquire()
        .await?
        .hash_password(password, memory_kib, iterations, parallelism)
        .await
}

/// Verify `password` against a stored PHC string in constant time. Waits for a [`HashPermit`]
/// first.
///
/// # Errors
/// Returns the coarse internal [`AppError::Database`] if the stored `phc` cannot be parsed
/// (a corrupt hash column is a server fault, **not** a wrong password — technical-spec §7)
/// or the verification machinery faults for any reason other than a mismatch.
pub async fn verify_password(password: String, phc: String) -> Result<bool, AppError> {
    let permit = HashPermit::acquire().await?;
    run_under(permit, move || -> Result<bool, AppError> {
        let parsed =
            PasswordHash::new(&phc).map_err(|err| internal_fault("stored-hash parse", err))?;
        match Argon2::default().verify_password(password.as_bytes(), &parsed) {
            Ok(()) => Ok(true),
            Err(Argon2HashError::Password) => Ok(false),
            Err(err) => Err(internal_fault("verification", err)),
        }
    })
    .await?
}

/// A pre-computed Argon2id hash of a fixed non-secret, used to keep unknown-email sign-ins
/// indistinguishable in timing from wrong-password ones.
pub struct DummyHash {
    /// The pre-computed PHC string. Private: nothing outside needs the hash itself, only
    /// the timing-parity work [`verify`](Self::verify) performs against it.
    phc: String,
}

/// The throwaway input the dummy hash is built from.
const DUMMY_INPUT: &str = "dummy-input-for-constant-time-login-not-a-secret";

impl DummyHash {
    /// Build the dummy hash once, from the same Argon2id cost real hashes use.
    ///
    /// # Errors
    /// Returns the coarse internal [`AppError::Database`] if the underlying
    /// [`hash_password`] fails.
    pub async fn new(memory_kib: u32, iterations: u32, parallelism: u32) -> Result<Self, AppError> {
        let phc =
            hash_password(DUMMY_INPUT.to_owned(), memory_kib, iterations, parallelism).await?;
        Ok(Self { phc })
    }

    /// Spend one real Argon2id verification against the dummy hash.
    ///
    /// # Errors
    /// Returns the coarse internal [`AppError::Database`] only if the verification
    /// machinery itself faults; a non-matching password is the expected outcome and is not
    /// an error.
    pub async fn verify(&self, attempted_password: String) -> Result<(), AppError> {
        verify_password(attempted_password, self.phc.clone()).await?;
        Ok(())
    }
}

/// Prints an opaque placeholder rather than the held PHC.
impl fmt::Debug for DummyHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DummyHash")
            .field("phc", &"[redacted]")
            .finish()
    }
}

/// Map an internal hashing failure onto the coarse internal 500 path.
fn internal_fault(stage: &str, err: impl fmt::Display) -> AppError {
    AppError::Database(DbErr::Conn(RuntimeErr::Internal(format!(
        "argon2 password {stage} failed as an internal server fault: {err}"
    ))))
}

/// The internal error for a hashing task that could not be joined. Its text is one of two fixed
/// ones, by whether the task panicked, and carries nothing of the join error's own (D107).
fn join_fault(err: tokio::task::JoinError) -> AppError {
    let cause = if err.is_panic() {
        "the task panicked; its message is not recorded"
    } else {
        "the task was cancelled"
    };
    internal_fault("hashing task", cause)
}

#[cfg(test)]
#[path = "../../../tests/core/extensions/password.rs"]
mod tests;
