//! On-disk component store: layout, install records and the version pointer.
//!
//! The store is deliberately dumb. It reads and writes a fixed directory
//! shape and never decides whether a version is compatible, never resolves
//! dependencies and never reaches the network. Installation lives in the
//! sibling installer module; resolution lives in the resolver.
//!
//! Layout under the store root:
//!
//! ```text
//! <root>/
//!   .lock
//!   <component-id>/
//!     current.json
//!     <version>/
//!       bin/<executable>
//!       install.json
//! ```
//!
//! Version directories are immutable once written: installing creates a new
//! directory through an atomic rename, switching rewrites the pointer, and a
//! rollback points the pointer back. A failed install therefore never leaves
//! a half-populated version behind.

use std::cmp::Ordering;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::error::ComponentError;

/// Store-wide installation lock.
pub const LOCK_FILE: &str = ".lock";
/// Pointer file naming the version resolution uses.
pub const CURRENT_FILE: &str = "current.json";
/// Per-version install record; the only trust source at run time.
pub const RECORD_FILE: &str = "install.json";
/// Directory below a version root holding the executable.
pub const BIN_DIR: &str = "bin";
/// Prefix of in-flight install directories. Never resolved, always cleaned.
pub const STAGING_PREFIX: &str = ".staging-";
/// A lock older than this is treated as left behind by a dead installer.
const LOCK_STALE_AFTER: Duration = Duration::from_secs(30 * 60);

/// What a version directory contains, written at install time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallRecord {
    /// Component id this record belongs to.
    pub id: String,
    /// Installed version, matching the directory name.
    pub version: String,
    /// Platform the artifact was built for (`linux-x86_64` and friends).
    pub target: String,
    /// Executable path relative to the version directory.
    pub binary: String,
    /// SHA-256 of the executable, lowercase hex.
    pub sha256: String,
    /// Release asset the install came from; absent for local installs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    /// Install time in Unix seconds.
    pub installed_at: u64,
}

/// Version pointer content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrentPointer {
    pub version: String,
}

/// One installed component as seen by an operator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentInventory {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    pub versions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
}

/// Fixed-layout component store rooted at one directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentStore {
    root: PathBuf,
}

impl ComponentStore {
    /// Store rooted at `root`; nothing is created until a write happens.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Root honoring `WF_COMPONENTS_ROOT`, falling back to `default_root`.
    pub fn from_env_or(default_root: impl Into<PathBuf>) -> Self {
        match std::env::var("WF_COMPONENTS_ROOT") {
            Ok(value) if !value.trim().is_empty() => Self::new(value.trim()),
            _ => Self::new(default_root),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Directory holding every version of one component.
    pub fn component_root(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }

    /// Directory of one installed version.
    pub fn version_root(&self, id: &str, version: &str) -> PathBuf {
        self.component_root(id).join(version)
    }

    /// Read the version pointer. `Ok(None)` means nothing is installed.
    pub fn current_version(&self, id: &str) -> Result<Option<String>, ComponentError> {
        validate_id(id)?;
        let path = self.component_root(id).join(CURRENT_FILE);
        let raw = match fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(&path, error)),
        };
        let pointer: CurrentPointer =
            serde_json::from_str(&raw).map_err(|error| ComponentError::Record {
                id: id.to_string(),
                version: "current".to_string(),
                detail: format!("{} is not a version pointer: {error}", path.display()),
            })?;
        validate_version(&pointer.version)?;
        Ok(Some(pointer.version))
    }

    /// Read the install record of one version.
    pub fn record(&self, id: &str, version: &str) -> Result<InstallRecord, ComponentError> {
        validate_id(id)?;
        validate_version(version)?;
        let path = self.version_root(id, version).join(RECORD_FILE);
        let raw = fs::read_to_string(&path).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                ComponentError::Record {
                    id: id.to_string(),
                    version: version.to_string(),
                    detail: format!("{} is missing", path.display()),
                }
            } else {
                io_error(&path, error)
            }
        })?;
        let record: InstallRecord =
            serde_json::from_str(&raw).map_err(|error| ComponentError::Record {
                id: id.to_string(),
                version: version.to_string(),
                detail: format!("{} is not an install record: {error}", path.display()),
            })?;
        if record.id != id || record.version != version {
            return Err(ComponentError::Record {
                id: id.to_string(),
                version: version.to_string(),
                detail: format!(
                    "record describes '{}' version {} instead",
                    record.id, record.version
                ),
            });
        }
        validate_relative_binary(id, version, &record.binary)?;
        Ok(record)
    }

    /// Executable of one installed version, checked for existence and the
    /// executable bit. This is the only path handed to process spawning.
    pub fn executable(&self, id: &str, version: &str) -> Result<PathBuf, ComponentError> {
        let record = self.record(id, version)?;
        let path = self.version_root(id, version).join(&record.binary);
        ensure_executable(id, version, &path)?;
        Ok(path)
    }

    /// Recompute the executable checksum and compare it with the record.
    pub fn verify(&self, id: &str, version: &str) -> Result<(), ComponentError> {
        let record = self.record(id, version)?;
        let path = self.executable(id, version)?;
        let actual = sha256_file(&path)?;
        if !actual.eq_ignore_ascii_case(&record.sha256) {
            return Err(ComponentError::Integrity {
                id: id.to_string(),
                version: version.to_string(),
                expected: record.sha256,
                actual,
            });
        }
        Ok(())
    }

    /// Point the store at `version`. The version must already be installed
    /// with a usable executable, so a pointer never outlives its files.
    pub fn set_current(&self, id: &str, version: &str) -> Result<(), ComponentError> {
        self.executable(id, version)?;
        let dir = self.component_root(id);
        fs::create_dir_all(&dir).map_err(|error| io_error(&dir, error))?;
        let path = dir.join(CURRENT_FILE);
        let staging = dir.join(format!("{CURRENT_FILE}.{}.tmp", std::process::id()));
        let body = serde_json::to_vec_pretty(&CurrentPointer {
            version: version.to_string(),
        })
        .map_err(|error| ComponentError::Record {
            id: id.to_string(),
            version: version.to_string(),
            detail: format!("pointer not serializable: {error}"),
        })?;
        fs::write(&staging, body).map_err(|error| io_error(&staging, error))?;
        fs::rename(&staging, &path).map_err(|error| {
            let _ = fs::remove_file(&staging);
            io_error(&path, error)
        })
    }

    /// Versions present on disk, oldest first. Staging directories and names
    /// that are not safe path segments are skipped.
    pub fn installed_versions(&self, id: &str) -> Result<Vec<String>, ComponentError> {
        validate_id(id)?;
        let dir = self.component_root(id);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(io_error(&dir, error)),
        };
        let mut versions = Vec::new();
        for entry in entries.flatten() {
            if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if validate_version(&name).is_ok() {
                versions.push(name);
            }
        }
        versions.sort_by(|left, right| compare_versions(left, right));
        Ok(versions)
    }

    /// Every component directory with its pointer and versions.
    pub fn inventory(&self) -> Result<Vec<ComponentInventory>, ComponentError> {
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(io_error(&self.root, error)),
        };
        let mut items = Vec::new();
        for entry in entries.flatten() {
            if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                continue;
            }
            let id = entry.file_name().to_string_lossy().into_owned();
            if validate_id(&id).is_err() {
                continue;
            }
            let current = self.current_version(&id)?;
            let versions = self.installed_versions(&id)?;
            let binary = current
                .as_deref()
                .and_then(|version| self.executable(&id, version).ok())
                .map(|path| path.display().to_string());
            items.push(ComponentInventory {
                id,
                current,
                versions,
                binary,
            });
        }
        items.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(items)
    }

    /// Remove one version. The current version cannot be removed: switch the
    /// pointer first, so a removal never leaves resolution pointing at air.
    pub fn remove(&self, id: &str, version: &str) -> Result<(), ComponentError> {
        validate_version(version)?;
        if self.current_version(id)?.as_deref() == Some(version) {
            return Err(ComponentError::Install {
                id: id.to_string(),
                version: version.to_string(),
                detail: "the version is current; switch the pointer before removing it".to_string(),
            });
        }
        let dir = self.version_root(id, version);
        match fs::remove_dir_all(&dir) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(io_error(&dir, error)),
        }
    }

    /// Keep the current version and the highest older version, remove the
    /// rest. Returns the removed versions.
    pub fn gc(&self, id: &str) -> Result<Vec<String>, ComponentError> {
        let current = self.current_version(id)?;
        let mut versions = self.installed_versions(id)?;
        let keep: Vec<String> = match current {
            Some(current) => {
                let mut keep = vec![current.clone()];
                if let Some(previous) = versions.iter().rfind(|version| {
                    **version != current && compare_versions(version, &current) == Ordering::Less
                }) {
                    keep.push(previous.clone());
                }
                keep
            }
            None => versions.last().cloned().into_iter().collect(),
        };
        versions.retain(|version| !keep.contains(version));
        for version in &versions {
            self.remove(id, version)?;
        }
        Ok(versions)
    }

    /// Take the store-wide install lock. Released when the guard drops.
    pub fn lock(&self) -> Result<StoreLock, ComponentError> {
        fs::create_dir_all(&self.root).map_err(|error| io_error(&self.root, error))?;
        let path = self.root.join(LOCK_FILE);
        for attempt in 0..2 {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    let _ = io::Write::write_all(
                        &mut file,
                        format!("{}\n", std::process::id()).as_bytes(),
                    );
                    return Ok(StoreLock { path });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    if attempt == 0 && lock_is_stale(&path) {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    return Err(ComponentError::Busy {
                        root: self.root.clone(),
                    });
                }
                Err(error) => return Err(io_error(&path, error)),
            }
        }
        Err(ComponentError::Busy {
            root: self.root.clone(),
        })
    }
}

/// Guard owning the store lock file for its lifetime.
#[derive(Debug)]
pub struct StoreLock {
    path: PathBuf,
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn lock_is_stale(path: &Path) -> bool {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age > LOCK_STALE_AFTER)
}

/// Component ids become directory names, so the alphabet is closed.
pub fn validate_id(id: &str) -> Result<(), ComponentError> {
    let valid = !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
        && !id.starts_with('-')
        && !id.ends_with('-');
    if valid {
        Ok(())
    } else {
        Err(ComponentError::InvalidName {
            kind: "id",
            value: id.to_string(),
        })
    }
}

/// Versions become directory names too; dots are allowed, separators are not.
pub fn validate_version(version: &str) -> Result<(), ComponentError> {
    let valid = !version.is_empty()
        && version.len() <= 64
        && !version.starts_with('.')
        && version
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | '+'))
        && !version.contains("..");
    if valid {
        Ok(())
    } else {
        Err(ComponentError::InvalidName {
            kind: "version",
            value: version.to_string(),
        })
    }
}

fn validate_relative_binary(id: &str, version: &str, binary: &str) -> Result<(), ComponentError> {
    let path = Path::new(binary);
    let safe = path.is_relative()
        && !binary.is_empty()
        && !path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir));
    if safe {
        Ok(())
    } else {
        Err(ComponentError::Record {
            id: id.to_string(),
            version: version.to_string(),
            detail: format!("binary path '{binary}' escapes the version directory"),
        })
    }
}

fn ensure_executable(id: &str, version: &str, path: &Path) -> Result<(), ComponentError> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(ComponentError::BrokenBinary {
                id: id.to_string(),
                version: version.to_string(),
                path: path.to_path_buf(),
                detail: "file is missing".to_string(),
            });
        }
        Err(error) => return Err(io_error(path, error)),
    };
    if !meta.is_file() {
        return Err(ComponentError::BrokenBinary {
            id: id.to_string(),
            version: version.to_string(),
            path: path.to_path_buf(),
            detail: "path is not a regular file".to_string(),
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return Err(ComponentError::BrokenBinary {
                id: id.to_string(),
                version: version.to_string(),
                path: path.to_path_buf(),
                detail: "file has no execute permission".to_string(),
            });
        }
    }
    Ok(())
}

/// Streaming SHA-256 of one file, lowercase hex.
pub fn sha256_file(path: &Path) -> Result<String, ComponentError> {
    let mut file = fs::File::open(path).map_err(|error| io_error(path, error))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| io_error(path, error))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Order two versions by numeric core, then pre-release suffix. Enough for
/// keeping "current and the one before it" during collection.
pub fn compare_versions(left: &str, right: &str) -> Ordering {
    fn split(version: &str) -> (Vec<u64>, Option<&str>) {
        let trimmed = version.trim_start_matches('v');
        match trimmed.split_once('-') {
            Some((core, pre)) => (core_parts(core), Some(pre)),
            None => (core_parts(trimmed), None),
        }
    }
    fn core_parts(core: &str) -> Vec<u64> {
        core.split('.')
            .map(|part| {
                part.chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    .parse()
                    .unwrap_or(0)
            })
            .collect()
    }
    let (left_core, left_pre) = split(left);
    let (right_core, right_pre) = split(right);
    match left_core.cmp(&right_core) {
        Ordering::Equal => match (left_pre, right_pre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(left), Some(right)) => left.cmp(right),
        },
        other => other,
    }
}

pub(crate) fn io_error(path: &Path, error: io::Error) -> ComponentError {
    ComponentError::Io {
        path: path.to_path_buf(),
        detail: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, ComponentStore) {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = ComponentStore::new(dir.path().join("components"));
        (dir, store)
    }

    fn write_version(store: &ComponentStore, id: &str, version: &str, body: &str) {
        let root = store.version_root(id, version);
        fs::create_dir_all(root.join(BIN_DIR)).expect("bin dir");
        let binary = root.join(BIN_DIR).join("tool");
        fs::write(&binary, body).expect("binary");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        let record = InstallRecord {
            id: id.to_string(),
            version: version.to_string(),
            target: "linux-x86_64".to_string(),
            binary: format!("{BIN_DIR}/tool"),
            sha256: sha256_file(&binary).expect("hash"),
            source_url: None,
            installed_at: 0,
        };
        fs::write(
            root.join(RECORD_FILE),
            serde_json::to_vec_pretty(&record).expect("record"),
        )
        .expect("write record");
    }

    #[test]
    fn pointer_switches_between_installed_versions() {
        let (_dir, store) = store();
        assert_eq!(store.current_version("code-context").expect("read"), None);
        write_version(&store, "code-context", "0.1.0", "one");
        write_version(&store, "code-context", "0.2.0", "two");
        store.set_current("code-context", "0.1.0").expect("point");
        assert_eq!(
            store.current_version("code-context").expect("read"),
            Some("0.1.0".to_string())
        );
        store.set_current("code-context", "0.2.0").expect("point");
        assert_eq!(
            store.current_version("code-context").expect("read"),
            Some("0.2.0".to_string())
        );
        assert_eq!(
            store.installed_versions("code-context").expect("list"),
            vec!["0.1.0".to_string(), "0.2.0".to_string()]
        );
    }

    #[test]
    fn verification_rejects_a_modified_binary() {
        let (_dir, store) = store();
        write_version(&store, "code-context", "0.1.0", "one");
        store.verify("code-context", "0.1.0").expect("verified");
        let binary = store
            .version_root("code-context", "0.1.0")
            .join(BIN_DIR)
            .join("tool");
        fs::write(&binary, "tampered").expect("overwrite");
        let error = store.verify("code-context", "0.1.0").expect_err("mismatch");
        assert!(matches!(error, ComponentError::Integrity { .. }));
    }

    #[test]
    fn missing_execute_permission_is_not_a_usable_binary() {
        let (_dir, store) = store();
        write_version(&store, "code-context", "0.1.0", "one");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let binary = store
                .version_root("code-context", "0.1.0")
                .join(BIN_DIR)
                .join("tool");
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o644)).expect("chmod");
            let error = store
                .executable("code-context", "0.1.0")
                .expect_err("not executable");
            assert!(matches!(error, ComponentError::BrokenBinary { .. }));
        }
    }

    #[test]
    fn gc_keeps_the_current_and_previous_version() {
        let (_dir, store) = store();
        for version in ["0.1.0", "0.2.0", "0.3.0", "0.4.0"] {
            write_version(&store, "code-context", version, version);
        }
        store.set_current("code-context", "0.3.0").expect("point");
        let removed = store.gc("code-context").expect("gc");
        assert_eq!(removed, vec!["0.1.0".to_string(), "0.4.0".to_string()]);
        assert_eq!(
            store.installed_versions("code-context").expect("list"),
            vec!["0.2.0".to_string(), "0.3.0".to_string()]
        );
    }

    #[test]
    fn current_version_cannot_be_removed() {
        let (_dir, store) = store();
        write_version(&store, "code-context", "0.1.0", "one");
        store.set_current("code-context", "0.1.0").expect("point");
        let error = store.remove("code-context", "0.1.0").expect_err("refused");
        assert!(matches!(error, ComponentError::Install { .. }));
    }

    #[test]
    fn ids_and_versions_cannot_escape_the_store() {
        assert!(validate_id("../etc").is_err());
        assert!(validate_id("Code-Context").is_err());
        assert!(validate_version("0.1.0/../../x").is_err());
        assert!(validate_version("0.1.0-rc1").is_ok());
    }

    #[test]
    fn versions_order_numerically() {
        assert_eq!(compare_versions("0.9.0", "0.10.0"), Ordering::Less);
        assert_eq!(compare_versions("1.0.0", "1.0.0-rc1"), Ordering::Greater);
        assert_eq!(compare_versions("v1.0.0", "1.0.0"), Ordering::Equal);
    }

    #[test]
    fn the_lock_is_exclusive_and_released_on_drop() {
        let (_dir, store) = store();
        let guard = store.lock().expect("first lock");
        assert!(matches!(store.lock(), Err(ComponentError::Busy { .. })));
        drop(guard);
        store.lock().expect("second lock");
    }
}
