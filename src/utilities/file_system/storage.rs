//! Boot-time verification of the upload directory.

use std::io;
use std::path::Path;

use crate::core::settings::config::UploadSettings;

/// Create the upload directory and prove it is writable, before the listener binds.
///
/// # Errors
/// Returns an [`std::io::Error`] when the directory cannot be created, or when it exists but
/// is not writable. The error's message names the directory — the value an operator needs to
/// fix a missing mount — because a filesystem path is not a secret (technical-spec §2).
pub fn ensure_upload_dir(settings: &UploadSettings) -> io::Result<()> {
    let dir = Path::new(&settings.directory);

    std::fs::create_dir_all(dir).map_err(|error| named(&settings.directory, error))?;

    let probe = dir.join(format!(".write-probe-{}", std::process::id()));
    std::fs::write(&probe, b"ok").map_err(|error| named(&settings.directory, error))?;
    std::fs::remove_file(&probe).map_err(|error| named(&settings.directory, error))?;

    Ok(())
}

/// Wraps an I/O error in one whose message names the upload directory.
fn named(directory: &str, source: io::Error) -> io::Error {
    io::Error::new(
        source.kind(),
        format!("upload directory {directory:?}: {source}"),
    )
}

#[cfg(test)]
#[path = "../../../tests/utilities/file_system/storage.rs"]
mod tests;
