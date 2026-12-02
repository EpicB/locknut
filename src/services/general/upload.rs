//! `UploadService` — the [`IUploadService`] impl behind `POST /api/uploads` (file-upload
//! technical-spec §11, §12). **Bare `§` references in this module are to that spec.**

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use rand::TryRngCore;
use rand::rngs::OsRng;
use sea_orm::ActiveValue::Set;

use crate::core::entities::upload;
use crate::core::services::general::upload::{IUploadService, StoredUpload};
use crate::core::settings::error::AppError;
use crate::core::settings::session::SessionContext;
use crate::core::upload_filename::UploadFilename;
use crate::core::upload_kind::UploadKind;
use crate::infrastructure::persistence::{RepositoryFactory, UnitOfWork};
use crate::web::middlewares::current_user::CurrentUser;

/// The number of random bytes behind a storage name: 16, i.e. 128 bits (§8).
const STORAGE_NAME_ENTROPY_BYTES: usize = 16;

/// The upload service: the pool factory, and the directory the bytes land in.
pub struct UploadService {
    db: RepositoryFactory,
    directory: PathBuf,
}

impl UploadService {
    /// Build the service over the pool factory and the upload root.
    pub fn new(db: RepositoryFactory, directory: PathBuf) -> Self {
        Self { db, directory }
    }

    /// Insert the row, then write the file — the two halves §11 orders, inside one
    /// transaction and before any commit.
    ///
    /// # Errors
    /// [`AppError::Database`] from the insert (including a unique-index refusal, deliberately
    /// not [`AppError::Conflict`] — §11) and [`AppError::Storage`] from the write. Either
    /// leaves the caller to roll back; nothing here commits.
    async fn insert_then_write(
        uow: &UnitOfWork,
        session: &SessionContext,
        record: upload::ActiveModel,
        path: &Path,
        bytes: &[u8],
    ) -> Result<upload::Model, AppError> {
        let model = uow
            .repository::<upload::Entity>(session)
            .add(record)
            .await?;

        write_new_file(path, bytes).await?;

        Ok(model)
    }
}

#[async_trait]
impl IUploadService for UploadService {
    async fn store(
        &self,
        actor: &CurrentUser,
        filename: &UploadFilename,
        bytes: &[u8],
    ) -> Result<StoredUpload, AppError> {
        let kind = UploadKind::sniff(bytes)?;

        let storage_name = generate_storage_name(kind)?;
        let path = self.directory.join(&storage_name);

        let byte_size = i64::try_from(bytes.len()).map_err(|_| AppError::PayloadTooLarge)?;

        let record = upload::ActiveModel {
            storage_name: Set(storage_name.clone()),
            original_filename: Set(filename.as_str().to_owned()),
            content_type: Set(kind.content_type().to_owned()),
            byte_size: Set(byte_size),
            ..Default::default()
        };

        let session = actor.session();

        let uow = self.db.begin_transaction().await?;
        let model = match Self::insert_then_write(&uow, &session, record, &path, bytes).await {
            Ok(model) => model,
            Err(err) => {
                uow.rollback().await?;
                return Err(err);
            }
        };

        uow.save_changes().await?;

        tracing::info!(
            upload_id = model.upload_id,
            storage_name = %model.storage_name,
            content_type = %model.content_type,
            byte_size = model.byte_size,
            actor_id = actor.user_id,
            "stored an upload"
        );

        Ok(StoredUpload {
            id: model.upload_id,
            filename: filename.clone(),
            content_type: model.content_type,
            byte_size: model.byte_size,
            created_on: model.created_on,
        })
    }
}

/// The name the bytes are written under: 32 lower-case hex characters, a `.`, and `kind`'s
/// allowlisted extension (§8).
///
/// # Errors
/// Returns [`AppError::Storage`] when the OS CSPRNG cannot fill the buffer — a 500 with the
/// coarse `INTERNAL` code, whose cause reaches the log through the error's `source()` chain
/// and never a response body. [`AppError::Storage`] rather than [`AppError::Database`]
/// because the value being drawn is the *file's* name; the two are wire-indistinguishable by
/// design (both are `INTERNAL`, both are 500), so the choice is about which log line reads
/// honestly. The message names the failure kind and nothing else — no path, and no filename,
/// which this function has never seen.
fn generate_storage_name(kind: UploadKind) -> Result<String, AppError> {
    let mut seed = [0u8; STORAGE_NAME_ENTROPY_BYTES];
    OsRng.try_fill_bytes(&mut seed).map_err(|err| {
        AppError::Storage(io::Error::other(format!(
            "the entropy draw for an upload storage name failed: {err}"
        )))
    })?;

    let value = u128::from_be_bytes(seed);

    Ok(format!("{value:032x}.{}", kind.extension()))
}

/// Write `bytes` to `path`, refusing to touch anything already there.
///
/// # Errors
/// [`AppError::Storage`] wrapping the [`std::io::Error`] the filesystem produced — a full
/// disk, a permissions failure, a name already taken — or one describing a blocking task that
/// panicked or was cancelled. **No message here names the sender's filename**, which this
/// function never receives (§15): `path` carries the *generated* name, and `std::fs`'s errors
/// do not embed the path they were given regardless.
async fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), AppError> {
    let path = path.to_path_buf();
    let bytes = bytes.to_vec();

    let written = tokio::task::spawn_blocking(move || {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;

        file.write_all(&bytes)
    })
    .await
    .map_err(|err| write_task_fault(&err))?;

    written?;

    Ok(())
}

/// The error for an upload write task that could not be joined. Its text is one of two fixed
/// ones, by whether the task panicked, and carries nothing of the join error's own (D107).
fn write_task_fault(err: &tokio::task::JoinError) -> io::Error {
    let text = if err.is_panic() {
        "the upload write task panicked; its message is not recorded"
    } else {
        "the upload write task was cancelled"
    };

    io::Error::other(text)
}

#[cfg(test)]
#[path = "../../../tests/services/general/upload.rs"]
mod tests;
