//! Self-updater state machine: release check, verified apply, rollback, status.
//!
//! The updater replaces only the running CLI binary from the published
//! `wf-agent-cli-<version>-<platform>.tar.gz` package and its sibling
//! `.sha256` checksum. All filesystem effects go through [`fs::UpdateFs`] and
//! all network access through [`transport::ReleaseTransport`] so the state
//! machine is covered by in-memory tests.

pub mod fs;
pub mod model;
pub mod transport;

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use fs::{StdUpdateFs, UpdateFs};
pub use model::{
    checksum_filename, current_platform, package_filename, release_url, UpdateDecision, Version,
    CURRENT_VERSION, DEFAULT_PACKAGE_BASE_URL, PACKAGE_BASE_URL_ENV,
};
pub use transport::{HttpReleaseTransport, ReleaseTransport};

/// Executable name installed from the CLI package.
pub const BINARY_NAME: &str = "wf";

/// Suffix of the backup copy of the replaced binary.
pub const BACKUP_SUFFIX: &str = ".backup";
/// Suffix of the sibling staging copy used for the atomic swap.
pub const NEW_SUFFIX: &str = ".new";
/// Suffix of the JSON record describing the last applied update.
pub const STATE_SUFFIX: &str = ".update-state.json";

/// Errors produced by the self-updater.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("invalid version: {0}")]
    InvalidVersion(String),
    #[error("unsupported platform: {0}")]
    UnsupportedPlatform(String),
    #[error("update io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("download failed: {0}")]
    Transport(String),
    #[error("release not found: {0}")]
    NotFound(String),
    #[error("missing checksum for {0} (pass --allow-missing-checksum to override)")]
    ChecksumMissing(String),
    #[error("checksum mismatch for {asset}: expected {expected}, got {actual}")]
    ChecksumMismatch {
        asset: String,
        expected: String,
        actual: String,
    },
    #[error("checksum file is malformed: {0}")]
    InvalidChecksum(String),
    #[error("unsafe release archive: {0}")]
    UnsafeArchive(String),
    #[error("release archive does not contain a '{0}' executable")]
    MissingExecutable(String),
    #[error("no backup binary found at {0}")]
    NoBackup(String),
    #[error("invalid update state: {0}")]
    InvalidState(String),
}

/// Options for [`apply`].
#[derive(Debug, Clone)]
pub struct ApplyOptions {
    /// Package host (without trailing slash or with one).
    pub base_url: String,
    /// Requested release version.
    pub target_version: String,
    /// Platform tag used in the asset name.
    pub platform: String,
    /// Proceed when the `.sha256` sibling is absent.
    pub allow_missing_checksum: bool,
}

/// Record persisted next to the binary after a successful apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateState {
    pub version: String,
    pub previous_version: String,
    pub applied_at_ms: i64,
    pub backup_path: String,
    pub checksum_verified: bool,
}

/// Result of a successful [`apply`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyOutcome {
    pub version: Version,
    pub previous_version: Version,
    pub exe: PathBuf,
    pub backup_path: PathBuf,
    pub checksum_verified: bool,
}

/// Result of a successful [`rollback`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollbackOutcome {
    pub exe: PathBuf,
    pub restored_from: PathBuf,
    pub previous_version: Option<String>,
}

/// Result of [`status`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateStatus {
    pub current_version: Version,
    pub exe: PathBuf,
    pub backup_path: PathBuf,
    pub backup_exists: bool,
    pub last_update: Option<UpdateState>,
}

/// Path of the backup sibling for `exe`.
pub fn backup_path(exe: &Path) -> PathBuf {
    append_suffix(exe, BACKUP_SUFFIX)
}

/// Path of the sibling staging file for the atomic swap.
pub fn new_path(exe: &Path) -> PathBuf {
    append_suffix(exe, NEW_SUFFIX)
}

/// Path of the persisted update state record.
pub fn state_path(exe: &Path) -> PathBuf {
    append_suffix(exe, STATE_SUFFIX)
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// Parse the expected SHA-256 hex digest from a `.sha256` file (`<hex>  <file>`).
pub fn parse_checksum_file(content: &str) -> Result<String, UpdateError> {
    let line = content
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| UpdateError::InvalidChecksum("checksum file is empty".to_string()))?;
    let digest = line
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(UpdateError::InvalidChecksum(format!(
            "expected a 64-character SHA-256 hex digest, got '{digest}'"
        )));
    }
    Ok(digest)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex::encode(digest)
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// Load the persisted state record, if any.
pub fn load_state<S: UpdateFs + ?Sized>(
    fs: &S,
    exe: &Path,
) -> Result<Option<UpdateState>, UpdateError> {
    let path = state_path(exe);
    if !fs.exists(&path)? {
        return Ok(None);
    }
    let text = fs.read_to_string(&path)?;
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|err| UpdateError::InvalidState(format!("cannot parse state file: {err}")))
}

/// Report the running version, backup presence, and last update record.
pub fn status<S: UpdateFs + ?Sized>(fs: &S) -> Result<UpdateStatus, UpdateError> {
    let current_version = Version::parse(CURRENT_VERSION)?;
    let exe = fs.current_exe()?;
    let backup = backup_path(&exe);
    let backup_exists = fs.exists(&backup)?;
    let last_update = load_state(fs, &exe)?;
    Ok(UpdateStatus {
        current_version,
        exe,
        backup_path: backup,
        backup_exists,
        last_update,
    })
}

/// Extract the archive into `staging` and return the staged `wf` binary path.
fn extract_cli_binary<S: UpdateFs + ?Sized>(
    fs: &S,
    archive_bytes: &[u8],
    staging: &Path,
) -> Result<PathBuf, UpdateError> {
    let decoder = GzDecoder::new(archive_bytes);
    let mut archive = tar::Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|err| UpdateError::UnsafeArchive(format!("cannot read archive: {err}")))?;
    let mut candidate: Option<PathBuf> = None;
    for entry in entries {
        let mut entry =
            entry.map_err(|err| UpdateError::UnsafeArchive(format!("cannot read entry: {err}")))?;
        let entry_type = entry.header().entry_type();
        if entry_type.is_dir() {
            continue;
        }
        if !entry_type.is_file() {
            return Err(UpdateError::UnsafeArchive(
                "archive contains a non-regular file entry".to_string(),
            ));
        }
        let raw_path = entry
            .path()
            .map_err(|err| UpdateError::UnsafeArchive(format!("invalid entry path: {err}")))?
            .into_owned();
        let mut relative = PathBuf::new();
        for component in raw_path.components() {
            match component {
                Component::Normal(part) => relative.push(part),
                Component::CurDir => {}
                _ => {
                    return Err(UpdateError::UnsafeArchive(format!(
                        "entry '{}' escapes the staging directory",
                        raw_path.display()
                    )))
                }
            }
        }
        if relative.as_os_str().is_empty() {
            continue;
        }
        let destination = staging.join(&relative);
        if let Some(parent) = destination.parent() {
            fs.create_dir_all(parent)?;
        }
        let mut buffer = Vec::new();
        entry
            .read_to_end(&mut buffer)
            .map_err(|err| UpdateError::UnsafeArchive(format!("cannot read entry data: {err}")))?;
        fs.write_bytes(&destination, &buffer)?;
        if relative.file_name().and_then(|name| name.to_str()) == Some(BINARY_NAME) {
            let replace = match &candidate {
                None => true,
                Some(previous) => relative.components().count() < previous.components().count(),
            };
            if replace {
                candidate = Some(destination);
            }
        }
    }
    candidate.ok_or_else(|| UpdateError::MissingExecutable(BINARY_NAME.to_string()))
}

fn restore_backup<S: UpdateFs + ?Sized>(
    fs: &S,
    exe: &Path,
    backup: &Path,
) -> Result<(), UpdateError> {
    let temp = append_suffix(exe, ".restore");
    if fs.exists(&temp)? {
        fs.remove_file(&temp)?;
    }
    fs.copy(backup, &temp)?;
    fs.set_executable(&temp)?;
    fs.rename(&temp, exe)?;
    Ok(())
}

/// Download, verify, extract, and atomically install the target release.
pub async fn apply<S, T>(
    fs: &S,
    transport: &T,
    options: &ApplyOptions,
) -> Result<ApplyOutcome, UpdateError>
where
    S: UpdateFs + ?Sized,
    T: ReleaseTransport + ?Sized,
{
    let decision = UpdateDecision::evaluate(&options.target_version, &options.platform)?;
    let (target, asset) = match decision {
        UpdateDecision::Available { target, asset, .. } => (target, asset),
        UpdateDecision::UpToDate { current, target } => {
            return Err(UpdateError::InvalidState(format!(
                "target version {target} is not newer than current version {current}"
            )))
        }
        UpdateDecision::DowngradeRefused { current, target } => {
            return Err(UpdateError::InvalidState(format!(
                "refusing to downgrade from {current} to {target}"
            )))
        }
    };

    let exe = fs.current_exe()?;
    if !fs.exists(&exe)? {
        return Err(UpdateError::MissingExecutable(exe.display().to_string()));
    }

    let archive_url = release_url(&options.base_url, &asset);
    let archive_bytes = transport.fetch_bytes(&archive_url).await?;

    let checksum_url = release_url(&options.base_url, &checksum_filename(&asset));
    let checksum_text = match transport.fetch_text(&checksum_url).await {
        Ok(text) => Some(text),
        Err(UpdateError::NotFound(_)) if options.allow_missing_checksum => None,
        Err(UpdateError::NotFound(_)) => return Err(UpdateError::ChecksumMissing(asset.clone())),
        Err(err) => return Err(err),
    };
    let checksum_verified = match checksum_text {
        Some(text) => {
            let expected = parse_checksum_file(&text)?;
            let actual = sha256_hex(&archive_bytes);
            if !constant_time_eq(expected.as_bytes(), actual.as_bytes()) {
                return Err(UpdateError::ChecksumMismatch {
                    asset,
                    expected,
                    actual,
                });
            }
            true
        }
        None => false,
    };

    let staging = fs
        .temp_dir()?
        .join(format!("wf-update-{}", wf_common::generate_id()));
    fs.create_dir_all(&staging)?;
    let result = install_from_archive(
        fs,
        &exe,
        &archive_bytes,
        &staging,
        &target,
        checksum_verified,
    );
    let _ = fs.remove_dir_all(&staging);
    result
}

fn install_from_archive<S: UpdateFs + ?Sized>(
    fs: &S,
    exe: &Path,
    archive_bytes: &[u8],
    staging: &Path,
    target: &Version,
    checksum_verified: bool,
) -> Result<ApplyOutcome, UpdateError> {
    let staged_binary = extract_cli_binary(fs, archive_bytes, staging)?;
    fs.set_executable(&staged_binary)?;

    let backup = backup_path(exe);
    if fs.exists(&backup)? {
        fs.remove_file(&backup)?;
    }
    fs.copy(exe, &backup)?;

    let new_file = new_path(exe);
    if fs.exists(&new_file)? {
        fs.remove_file(&new_file)?;
    }
    if let Err(err) = fs
        .copy(&staged_binary, &new_file)
        .and_then(|_| fs.set_executable(&new_file))
    {
        let _ = fs.remove_file(&new_file);
        let _ = fs.remove_file(&backup);
        return Err(err);
    }
    if let Err(err) = fs.rename(&new_file, exe) {
        let _ = fs.remove_file(&new_file);
        let _ = fs.remove_file(&backup);
        return Err(err);
    }

    let previous_version = Version::parse(CURRENT_VERSION)?;
    let state = UpdateState {
        version: target.to_string(),
        previous_version: previous_version.to_string(),
        applied_at_ms: wf_common::now(),
        backup_path: backup.to_string_lossy().to_string(),
        checksum_verified,
    };
    let state_bytes = serde_json::to_vec_pretty(&state)
        .map_err(|err| UpdateError::InvalidState(format!("cannot serialize state: {err}")))?;
    if let Err(err) = fs.write_bytes(&state_path(exe), &state_bytes) {
        let _ = restore_backup(fs, exe, &backup);
        let _ = fs.remove_file(&backup);
        return Err(err);
    }

    Ok(ApplyOutcome {
        version: target.clone(),
        previous_version,
        exe: exe.to_path_buf(),
        backup_path: backup,
        checksum_verified,
    })
}

/// Restore the binary from `<exe>.backup` and clear the update record.
pub fn rollback<S: UpdateFs + ?Sized>(fs: &S) -> Result<RollbackOutcome, UpdateError> {
    let exe = fs.current_exe()?;
    let backup = backup_path(&exe);
    if !fs.exists(&backup)? {
        return Err(UpdateError::NoBackup(backup.display().to_string()));
    }
    let state = load_state(fs, &exe)?;
    restore_backup(fs, &exe, &backup)?;
    let _ = fs.remove_file(&backup);
    let record = state_path(&exe);
    if fs.exists(&record)? {
        fs.remove_file(&record)?;
    }
    Ok(RollbackOutcome {
        exe,
        restored_from: backup,
        previous_version: state.map(|value| value.previous_version),
    })
}

#[cfg(test)]
mod tests;
