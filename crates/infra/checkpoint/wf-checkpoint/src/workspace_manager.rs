use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use checkpoint_file::file::FileCheckpointManager;

fn managers() -> &'static Mutex<HashMap<PathBuf, FileCheckpointManager>> {
    static MANAGERS: OnceLock<Mutex<HashMap<PathBuf, FileCheckpointManager>>> = OnceLock::new();
    MANAGERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Register the checkpoint manager that owns an effective workspace root.
/// The primary workspace and any independently opened worktree managers are
/// registered so engine crates without an application context can resolve
/// the manager for a file scope workdir.
pub fn register_workspace_checkpoint_manager(root: &Path, manager: FileCheckpointManager) {
    let normalized = crate::normalize_workspace_root(root);
    let mut guard = managers().lock().unwrap_or_else(|p| p.into_inner());
    guard.insert(normalized, manager);
}

/// Resolve the registered checkpoint manager whose root is `path` or the
/// longest registered ancestor of `path`.
pub fn lookup_workspace_checkpoint_manager(path: &Path) -> Option<FileCheckpointManager> {
    let normalized = crate::normalize_workspace_root(path);
    let guard = managers().lock().unwrap_or_else(|p| p.into_inner());
    if let Some(exact) = guard.get(&normalized) {
        return Some(exact.clone());
    }
    guard
        .iter()
        .filter(|(root, _)| normalized.starts_with(root))
        .max_by_key(|(root, _)| root.as_os_str().len())
        .map(|(_, manager)| manager.clone())
}
