//! Filesystem abstraction for the self-updater.
//!
//! All binary-replacement side effects go through [`UpdateFs`] so the state
//! machine can be exercised against an in-memory implementation in tests.

use std::path::{Path, PathBuf};

use crate::update::UpdateError;

/// Minimal filesystem surface needed by the update state machine.
pub trait UpdateFs {
    /// Path of the running executable.
    fn current_exe(&self) -> Result<PathBuf, UpdateError>;
    /// Read a UTF-8 text file.
    fn read_to_string(&self, path: &Path) -> Result<String, UpdateError>;
    /// Read raw file bytes.
    fn read_bytes(&self, path: &Path) -> Result<Vec<u8>, UpdateError>;
    /// Write raw bytes, creating or overwriting the file.
    fn write_bytes(&self, path: &Path, bytes: &[u8]) -> Result<(), UpdateError>;
    /// Create a directory and its parents.
    fn create_dir_all(&self, path: &Path) -> Result<(), UpdateError>;
    /// Rename `from` to `to`, replacing `to` when it exists.
    fn rename(&self, from: &Path, to: &Path) -> Result<(), UpdateError>;
    /// Copy a file, creating or overwriting `to`.
    fn copy(&self, from: &Path, to: &Path) -> Result<(), UpdateError>;
    /// Remove a file if it exists.
    fn remove_file(&self, path: &Path) -> Result<(), UpdateError>;
    /// Remove a directory tree if it exists.
    fn remove_dir_all(&self, path: &Path) -> Result<(), UpdateError>;
    /// Whether `path` exists (file or directory).
    fn exists(&self, path: &Path) -> Result<bool, UpdateError>;
    /// Mark a file executable (no-op on non-Unix platforms).
    fn set_executable(&self, path: &Path) -> Result<(), UpdateError>;
    /// Directory for staging downloads and extracted archives.
    fn temp_dir(&self) -> Result<PathBuf, UpdateError>;
}

/// Real filesystem implementation backed by `std::fs`.
#[derive(Debug, Default, Clone, Copy)]
pub struct StdUpdateFs;

impl UpdateFs for StdUpdateFs {
    fn current_exe(&self) -> Result<PathBuf, UpdateError> {
        std::env::current_exe().map_err(UpdateError::Io)
    }

    fn read_to_string(&self, path: &Path) -> Result<String, UpdateError> {
        std::fs::read_to_string(path).map_err(UpdateError::Io)
    }

    fn read_bytes(&self, path: &Path) -> Result<Vec<u8>, UpdateError> {
        std::fs::read(path).map_err(UpdateError::Io)
    }

    fn write_bytes(&self, path: &Path, bytes: &[u8]) -> Result<(), UpdateError> {
        std::fs::write(path, bytes).map_err(UpdateError::Io)
    }

    fn create_dir_all(&self, path: &Path) -> Result<(), UpdateError> {
        std::fs::create_dir_all(path).map_err(UpdateError::Io)
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<(), UpdateError> {
        std::fs::rename(from, to).map_err(UpdateError::Io)
    }

    fn copy(&self, from: &Path, to: &Path) -> Result<(), UpdateError> {
        std::fs::copy(from, to).map(|_| ()).map_err(UpdateError::Io)
    }

    fn remove_file(&self, path: &Path) -> Result<(), UpdateError> {
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(UpdateError::Io(err)),
        }
    }

    fn remove_dir_all(&self, path: &Path) -> Result<(), UpdateError> {
        match std::fs::remove_dir_all(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(UpdateError::Io(err)),
        }
    }

    fn exists(&self, path: &Path) -> Result<bool, UpdateError> {
        Ok(path.exists())
    }

    fn set_executable(&self, path: &Path) -> Result<(), UpdateError> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let permissions = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(path, permissions).map_err(UpdateError::Io)
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            Ok(())
        }
    }

    fn temp_dir(&self) -> Result<PathBuf, UpdateError> {
        Ok(std::env::temp_dir())
    }
}
