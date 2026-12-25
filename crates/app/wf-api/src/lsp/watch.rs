//! Recursive file watching per LSP session root.
//!
//! Language servers only see editor-driven document sync by default;
//! files changed on disk by agent edits or VCS operations leave
//! diagnostics for unopened files stale. This watcher bridges that
//! gap: native filesystem events are coalesced over a short debounce
//! window, mapped to LSP `FileChangeType` values (created 1, changed
//! 2, deleted 3), and handed to the caller as browser-facing `wf://`
//! changes. Version-control and build-output directories are ignored,
//! and each batch is capped so a checkout storm cannot flood the
//! server with one notification per file beyond the cap.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::{EventKind, RecursiveMode, Watcher as _};
use tokio::sync::mpsc;

use super::uri;

/// Debounce window coalescing one burst of filesystem events.
pub const DEBOUNCE: Duration = Duration::from_millis(300);
/// Maximum changes in one `didChangeWatchedFiles` batch.
pub const MAX_BATCH: usize = 256;
/// Directory names never reported (noise and churn, not source).
const IGNORED_DIRS: &[&str] = &[".git", ".hg", "target", "node_modules", ".wf"];

/// Map a notify event kind to an LSP file-change type, if reportable.
pub fn file_change_type(kind: &EventKind) -> Option<u32> {
    match kind {
        EventKind::Create(_) => Some(1),
        EventKind::Modify(_) => Some(2),
        EventKind::Remove(_) => Some(3),
        _ => None,
    }
}

/// Whether a root-relative path belongs to an ignored directory tree.
pub fn is_ignored(rel: &Path) -> bool {
    rel.components().any(|c| {
        c.as_os_str()
            .to_str()
            .map(|s| IGNORED_DIRS.contains(&s))
            .unwrap_or(false)
    })
}

/// Convert absolute changed paths into `(wf:// URI, LSP change type)`
/// pairs relative to `root`, dropping ignored trees and duplicates
/// (last type per path wins inside one batch).
pub fn to_browser_changes(root: &Path, events: &[(PathBuf, u32)]) -> Vec<(String, u32)> {
    let mut by_uri: HashMap<String, u32> = HashMap::new();
    for (path, kind) in events {
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        // Directories are not document changes. Deletions pass without
        // the on-disk check: the file is already gone by definition.
        if *kind != 3 && path.is_dir() {
            continue;
        }
        if is_ignored(rel) {
            continue;
        }
        let rel_text = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        by_uri.insert(uri::wf_uri_for_rel(&rel_text), *kind);
        if by_uri.len() >= MAX_BATCH {
            break;
        }
    }
    by_uri.into_iter().collect()
}

/// Owned watcher plus its debounce task handle.
pub struct RootWatcher {
    /// Held only to keep the underlying watcher registered: dropping it
    /// unregisters the watch and events stop flowing.
    #[allow(dead_code)]
    watcher: notify::RecommendedWatcher,
    task: tokio::task::JoinHandle<()>,
}

impl RootWatcher {
    /// Start watching `root` recursively. The returned watcher feeds
    /// coalesced browser-facing changes into `sink` (the session's
    /// watched-files entry point). Errors are returned so the caller
    /// can log and continue without watching.
    pub fn start<F>(root: &Path, sink: F) -> Result<Self, String>
    where
        F: Fn(Vec<(String, u32)>) + Send + Sync + 'static,
    {
        let (tx, mut rx) = mpsc::channel::<(PathBuf, u32)>(1024);
        let mut watcher =
            notify::recommended_watcher(move |res: Result<notify::Event, notify::Error>| {
                let Ok(event) = res else { return };
                let Some(kind) = file_change_type(&event.kind) else {
                    return;
                };
                for path in event.paths {
                    // Bounded channel: a full queue drops the hint; the
                    // next event on the same path re-reports the change.
                    let _ = tx.try_send((path, kind));
                }
            })
            .map_err(|e| format!("failed to create file watcher: {e}"))?;
        watcher
            .watch(root, RecursiveMode::Recursive)
            .map_err(|e| format!("failed to watch LSP root '{}': {e}", root.display()))?;

        let root_owned = root.to_path_buf();
        let task = tokio::spawn(async move {
            let sink = std::sync::Arc::new(sink);
            loop {
                let Some(first) = rx.recv().await else {
                    break;
                };
                let mut batch = vec![first];
                // Coalesce the burst: drain everything that arrives
                // within the debounce window, under the batch cap.
                let deadline = tokio::time::Instant::now() + DEBOUNCE;
                loop {
                    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                    if remaining.is_zero() || batch.len() >= MAX_BATCH {
                        break;
                    }
                    match tokio::time::timeout(remaining, rx.recv()).await {
                        Ok(Some(item)) => batch.push(item),
                        _ => break,
                    }
                }
                let changes = to_browser_changes(&root_owned, &batch);
                if !changes.is_empty() {
                    sink(changes);
                }
            }
        });
        Ok(Self { watcher, task })
    }
}

impl Drop for RootWatcher {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_kinds_map_to_lsp_change_types() {
        assert_eq!(
            file_change_type(&EventKind::Create(notify::event::CreateKind::File)),
            Some(1)
        );
        assert_eq!(
            file_change_type(&EventKind::Modify(notify::event::ModifyKind::Data(
                notify::event::DataChange::Any
            ))),
            Some(2)
        );
        assert_eq!(
            file_change_type(&EventKind::Remove(notify::event::RemoveKind::File)),
            Some(3)
        );
        assert_eq!(
            file_change_type(&EventKind::Access(notify::event::AccessKind::Read)),
            None
        );
    }

    #[test]
    fn ignored_trees_are_filtered() {
        assert!(is_ignored(Path::new(".git/config")));
        assert!(is_ignored(Path::new("target/debug/build.rs")));
        assert!(is_ignored(Path::new("node_modules/pkg/index.js")));
        assert!(!is_ignored(Path::new("src/target.rs")));
        assert!(!is_ignored(Path::new("src/main.rs")));
    }

    #[test]
    fn browser_changes_dedupe_and_map_under_root() {
        let root = PathBuf::from("/repo");
        let events = vec![
            (PathBuf::from("/repo/src/main.rs"), 2),
            (PathBuf::from("/repo/src/main.rs"), 1),
            (PathBuf::from("/repo/.git/index"), 2),
            (PathBuf::from("/outside/x.rs"), 2),
        ];
        let changes = to_browser_changes(&root, &events);
        assert_eq!(changes.len(), 1);
        let (uri, kind) = &changes[0];
        assert_eq!(uri, "wf://work/src/main.rs");
        assert_eq!(*kind, 1);
    }
}
