//! Long-term memory backend: the store the `memory_*` tools read and write.
//!
//! Memory used to be a process-local map, so every restart forgot the whole
//! long-term store. The trait below is the replacement contract: the tools
//! call it, the host decides where the bytes live, and a deployment that has a
//! writable data directory gets durability without installing anything.
//!
//! Two built-in implementations:
//!
//! * [`InMemoryBackend`] — the default when no location is configured, and the
//!   fallback when a file cannot be used.
//! * [`FileMemoryBackend`] — one JSON snapshot per deployment, written
//!   atomically (temp file + rename) so a crash cannot leave a half file.
//!
//! Installation is process-wide, mirroring the other host-installed ports: the
//! registry builds its tools with whatever backend is installed, and a test can
//! install a deterministic one without touching the tools.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Environment variable naming the memory snapshot file. When set, the tools
/// persist to it; when absent they stay in memory.
pub const MEMORY_FILE_ENV: &str = "WF_MEMORY_FILE";

/// Long-term memory storage contract.
///
/// Every method is fallible only in the sense of "the backend could not do
/// it": the tools degrade to an empty or unpersisted result instead of failing
/// a tool call, because memory is an aid, not a guarantee.
/// Namespace for executions without a filesystem scope.
pub const LOCAL_NAMESPACE: &str = "local";

/// Provenance of a long-term memory entry. `UserConfirmed` entries were
/// written from a conversation with no sensitive-source taint;
/// `ToolTainted` entries were written while the execution had read a
/// sensitive source, so the content may derive from that material.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemorySource {
    UserConfirmed,
    ToolTainted,
}

impl MemorySource {
    pub fn as_str(&self) -> &'static str {
        match self {
            MemorySource::UserConfirmed => "user_confirmed",
            MemorySource::ToolTainted => "tool_tainted",
        }
    }
}

/// One partitioned long-term memory record.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryEntry {
    pub key: String,
    pub value: Value,
    pub source: MemorySource,
    pub updated_at_ms: i64,
}

/// Partition key for one execution scope: the project fingerprint of the
/// execution workdir's project root, or [`LOCAL_NAMESPACE`] when the
/// execution has no scope. Same project, different executions share;
/// different projects never see each other's entries.
pub fn namespace_for_workdir(workdir: Option<&str>) -> String {
    match workdir {
        Some(workdir) if !workdir.trim().is_empty() => {
            let root = wf_common::workspace::discover_project_root(Path::new(workdir));
            wf_common::workspace::project_id_for(&root)
        }
        _ => LOCAL_NAMESPACE.to_string(),
    }
}

pub trait MemoryBackend: Send + Sync {
    /// Every stored entry in one namespace, ordered by key.
    fn load_all(&self, namespace: &str) -> Vec<MemoryEntry>;
    /// Store one entry in a namespace. Returns whether the write reached
    /// durable storage.
    fn put(&self, namespace: &str, key: &str, value: Value, source: MemorySource) -> bool;
    /// Remove one entry from a namespace. Returns whether the key existed.
    fn remove(&self, namespace: &str, key: &str) -> bool;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredEntry {
    value: Value,
    source: MemorySource,
    updated_at_ms: i64,
}

type NamespaceMap = BTreeMap<String, BTreeMap<String, StoredEntry>>;

fn to_entries(namespace: &str, map: &NamespaceMap) -> Vec<MemoryEntry> {
    match map.get(namespace) {
        Some(entries) => entries
            .iter()
            .map(|(key, stored)| MemoryEntry {
                key: key.clone(),
                value: stored.value.clone(),
                source: stored.source,
                updated_at_ms: stored.updated_at_ms,
            })
            .collect(),
        None => Vec::new(),
    }
}

/// Process-local backend: fast, no IO, forgotten on restart.
#[derive(Debug, Default)]
pub struct InMemoryBackend {
    entries: RwLock<NamespaceMap>,
}

impl InMemoryBackend {
    pub fn new() -> Self {
        Self::default()
    }
}

impl MemoryBackend for InMemoryBackend {
    fn load_all(&self, namespace: &str) -> Vec<MemoryEntry> {
        match self.entries.read() {
            Ok(entries) => to_entries(namespace, &entries),
            Err(error) => {
                tracing::warn!(error = %error, "memory backend lock poisoned; reporting no memories");
                Vec::new()
            }
        }
    }

    fn put(&self, namespace: &str, key: &str, value: Value, source: MemorySource) -> bool {
        match self.entries.write() {
            Ok(mut entries) => {
                entries.entry(namespace.to_string()).or_default().insert(
                    key.to_string(),
                    StoredEntry {
                        value,
                        source,
                        updated_at_ms: wf_common::now(),
                    },
                );
                true
            }
            Err(error) => {
                tracing::warn!(key, error = %error, "memory backend lock poisoned; entry not stored");
                false
            }
        }
    }

    fn remove(&self, namespace: &str, key: &str) -> bool {
        match self.entries.write() {
            Ok(mut entries) => entries
                .get_mut(namespace)
                .map(|ns| ns.remove(key).is_some())
                .unwrap_or(false),
            Err(error) => {
                tracing::warn!(key, error = %error, "memory backend lock poisoned; entry not removed");
                false
            }
        }
    }
}

/// JSON-snapshot backend: durable across restarts, one file per deployment.
///
/// The file is loaded once, on construction. A missing file is an empty store;
/// an unreadable or malformed one logs a warning and starts empty rather than
/// failing the tool, so a corrupt snapshot degrades the feature instead of
/// breaking every memory call.
pub struct FileMemoryBackend {
    path: PathBuf,
    entries: RwLock<NamespaceMap>,
}

impl FileMemoryBackend {
    /// Open the backend at `path`, loading what is already there.
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let entries = load_snapshot(&path);
        Self {
            path,
            entries: RwLock::new(entries),
        }
    }

    /// Location of the snapshot file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Flush the current entries to disk. Called after every mutation; a
    /// failure keeps the in-process change and logs, because refusing the write
    /// after accepting it in memory would be the worse inconsistency.
    fn persist(&self, entries: &NamespaceMap) {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(error) = std::fs::create_dir_all(parent) {
                    tracing::warn!(
                        path = %self.path.display(),
                        error = %error,
                        "memory snapshot directory could not be created; entry stays in memory"
                    );
                    return;
                }
            }
        }
        let serialized = match serde_json::to_vec_pretty(entries) {
            Ok(bytes) => bytes,
            Err(error) => {
                tracing::warn!(error = %error, "memory snapshot could not be serialized");
                return;
            }
        };
        let temporary = self.path.with_extension("json.tmp");
        if let Err(error) = std::fs::write(&temporary, serialized) {
            tracing::warn!(
                path = %temporary.display(),
                error = %error,
                "memory snapshot could not be written"
            );
            return;
        }
        if let Err(error) = std::fs::rename(&temporary, &self.path) {
            tracing::warn!(
                path = %self.path.display(),
                error = %error,
                "memory snapshot could not replace the previous file"
            );
        }
    }
}

fn load_snapshot(path: &Path) -> NamespaceMap {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return BTreeMap::new();
        }
        Err(error) => {
            tracing::warn!(
                path = %path.display(),
                error = %error,
                "memory snapshot could not be read; starting empty"
            );
            return BTreeMap::new();
        }
    };
    match serde_json::from_slice::<NamespaceMap>(&bytes) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(
                path = %path.display(),
                error = %error,
                "memory snapshot is not a key-value map; starting empty"
            );
            BTreeMap::new()
        }
    }
}

impl MemoryBackend for FileMemoryBackend {
    fn load_all(&self, namespace: &str) -> Vec<MemoryEntry> {
        match self.entries.read() {
            Ok(entries) => to_entries(namespace, &entries),
            Err(error) => {
                tracing::warn!(error = %error, "memory backend lock poisoned; reporting no memories");
                Vec::new()
            }
        }
    }

    fn put(&self, namespace: &str, key: &str, value: Value, source: MemorySource) -> bool {
        let Ok(mut entries) = self.entries.write() else {
            tracing::warn!(key, "memory backend lock poisoned; entry not stored");
            return false;
        };
        entries.entry(namespace.to_string()).or_default().insert(
            key.to_string(),
            StoredEntry {
                value,
                source,
                updated_at_ms: wf_common::now(),
            },
        );
        self.persist(&entries);
        true
    }

    fn remove(&self, namespace: &str, key: &str) -> bool {
        let Ok(mut entries) = self.entries.write() else {
            tracing::warn!(key, "memory backend lock poisoned; entry not removed");
            return false;
        };
        let removed = entries
            .get_mut(namespace)
            .map(|ns| ns.remove(key).is_some())
            .unwrap_or(false);
        if removed {
            self.persist(&entries);
        }
        removed
    }
}

fn slot() -> &'static RwLock<Option<Arc<dyn MemoryBackend>>> {
    static SLOT: OnceLock<RwLock<Option<Arc<dyn MemoryBackend>>>> = OnceLock::new();
    SLOT.get_or_init(|| RwLock::new(None))
}

fn default_backend() -> &'static Arc<dyn MemoryBackend> {
    static DEFAULT: OnceLock<Arc<dyn MemoryBackend>> = OnceLock::new();
    DEFAULT.get_or_init(default_from_environment)
}

/// Build the backend the environment asks for: a file when
/// [`MEMORY_FILE_ENV`] names one, memory otherwise.
fn default_from_environment() -> Arc<dyn MemoryBackend> {
    match std::env::var(MEMORY_FILE_ENV) {
        Ok(path) if !path.trim().is_empty() => {
            Arc::new(FileMemoryBackend::open(path.trim().to_string()))
        }
        _ => Arc::new(InMemoryBackend::new()),
    }
}

/// Install the backend every memory tool uses from now on.
pub fn install_memory_backend(backend: Arc<dyn MemoryBackend>) {
    match slot().write() {
        Ok(mut installed) => *installed = Some(backend),
        Err(error) => {
            tracing::warn!(error = %error, "memory backend slot is poisoned; install ignored")
        }
    }
}

/// The installed backend, or the environment default when none was installed.
pub fn memory_backend() -> Arc<dyn MemoryBackend> {
    match slot().read() {
        Ok(installed) => installed
            .clone()
            .unwrap_or_else(|| default_backend().clone()),
        Err(error) => {
            tracing::warn!(error = %error, "memory backend slot is poisoned; using the default");
            default_backend().clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "wf-memory-{name}-{}-{}.json",
            std::process::id(),
            wf_common::now()
        ));
        path
    }

    #[test]
    fn file_backend_survives_a_reopen() {
        let path = temp_path("reopen");
        {
            let backend = FileMemoryBackend::open(&path);
            assert!(backend.put(
                "local",
                "user_name",
                Value::String("Alice".into()),
                MemorySource::UserConfirmed
            ));
        }
        let reopened = FileMemoryBackend::open(&path);
        let entries = reopened.load_all("local");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].key, "user_name");
        assert_eq!(entries[0].value, Value::String("Alice".into()));
        assert_eq!(entries[0].source, MemorySource::UserConfirmed);
        assert!(entries[0].updated_at_ms > 0);
        assert!(reopened.load_all("other-ns").is_empty());
        assert!(reopened.remove("local", "user_name"));
        assert!(reopened.load_all("local").is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn corrupt_snapshot_starts_empty_instead_of_failing() {
        let path = temp_path("corrupt");
        std::fs::write(&path, b"not json").unwrap();
        let backend = FileMemoryBackend::open(&path);
        assert!(backend.load_all("local").is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_snapshot_is_an_empty_store() {
        let path = temp_path("missing");
        let backend = FileMemoryBackend::open(&path);
        assert!(backend.load_all("local").is_empty());
    }

    #[test]
    fn in_memory_backend_partitions_by_namespace() {
        let backend = InMemoryBackend::new();
        assert!(backend.put("ns-a", "k", Value::from(1), MemorySource::UserConfirmed));
        assert!(backend.put("ns-b", "k", Value::from(2), MemorySource::ToolTainted));
        let a = backend.load_all("ns-a");
        let b = backend.load_all("ns-b");
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].value, Value::from(1));
        assert_eq!(a[0].source, MemorySource::UserConfirmed);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].value, Value::from(2));
        assert_eq!(b[0].source, MemorySource::ToolTainted);
        assert!(backend.remove("ns-a", "k"));
        assert!(!backend.remove("ns-a", "k"));
        assert!(backend.load_all("ns-a").is_empty());
        assert_eq!(
            backend.load_all("ns-b").len(),
            1,
            "other namespace untouched"
        );
    }

    #[test]
    fn namespace_derivation() {
        assert_eq!(namespace_for_workdir(None), LOCAL_NAMESPACE);
        assert_eq!(namespace_for_workdir(Some("")), LOCAL_NAMESPACE);
        let root = std::env::temp_dir();
        let ns = namespace_for_workdir(Some(root.to_str().unwrap()));
        assert_ne!(ns, LOCAL_NAMESPACE);
        assert_eq!(ns.len(), 16, "project fingerprint: {ns}");
    }
}
