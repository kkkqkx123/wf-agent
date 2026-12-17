//! Composer input-history scope and backing-file resolution.
//!
//! The TUI composer persists submitted prompts across processes. The
//! backing file is either host-global (one file shared by every
//! workspace) or workspace-scoped (one file per project root). The scope
//! is a user knob read from the dotfile layer (`config.toml` under
//! `[input_history]`); unset resolves to workspace scope so prompts with
//! project-specific paths and commands stay inside their own project.

use std::path::PathBuf;

use serde::Deserialize;

/// Where submitted prompts are recalled from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputHistoryScope {
    /// One file per workspace root; prompts never cross projects.
    #[default]
    Workspace,
    /// One host-global file shared by every workspace.
    Global,
}

/// Dotfile-layer knob: `[input_history] scope = "workspace" | "global"`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct InputHistoryConfig {
    pub scope: Option<InputHistoryScope>,
}

/// Host-global backing file, the pre-scope default location. Kept as a
/// named constant so the global scope and legacy readers stay in sync.
pub fn global_history_file() -> Option<PathBuf> {
    state_dir().map(|dir| dir.join("tui_history"))
}

/// Machine-local state root (`$XDG_STATE_HOME/wf` or
/// `$HOME/.local/state/wf`); `None` when no home is discoverable, in
/// which case no backing file is used.
fn state_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| !p.as_os_str().is_empty())
                .map(|home| home.join(".local").join("state"))
        })?;
    Some(base.join("wf"))
}

/// Workspace-scoped backing file: a sibling of the global file whose name
/// carries a short hash of the canonical workspace root, so two checkouts
/// never share one history and the directory stays machine-local.
/// `None` when no home is discoverable.
pub fn workspace_history_file(workspace_root: &std::path::Path) -> Option<PathBuf> {
    let canonical =
        std::fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in canonical.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    let name = format!("tui_history-{:016x}.txt", hash);
    global_history_file().map(|file| {
        file.parent()
            .map(|dir| dir.join(&name))
            .unwrap_or_else(|| PathBuf::from(&name))
    })
}

/// Resolve the backing file for a scope. `workspace_root` is the project
/// directory (usually the process cwd); it is ignored for the global
/// scope. `None` when no home is discoverable.
pub fn history_file(
    scope: InputHistoryScope,
    workspace_root: &std::path::Path,
) -> Option<PathBuf> {
    match scope {
        InputHistoryScope::Global => global_history_file(),
        InputHistoryScope::Workspace => workspace_history_file(workspace_root),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_files_differ_per_root_and_match_global_shape() {
        let a = workspace_history_file(std::path::Path::new("/tmp/proj-a"));
        let b = workspace_history_file(std::path::Path::new("/tmp/proj-b"));
        // Both are Some unless the test host has no home at all; then the
        // caller keeps no backing file and there is nothing to compare.
        if let (Some(a), Some(b)) = (a, b) {
            assert_ne!(a, b);
            assert!(a.file_name().unwrap().to_str().unwrap().ends_with(".txt"));
        }
    }

    #[test]
    fn global_scope_ignores_root() {
        let root = std::path::Path::new("/tmp/anywhere");
        assert_eq!(
            history_file(InputHistoryScope::Global, root),
            global_history_file()
        );
    }

    #[test]
    fn scope_deserializes_from_toml_strings() {
        #[derive(Deserialize)]
        struct Wrapper {
            #[allow(dead_code)]
            scope: InputHistoryScope,
        }
        let workspace: Wrapper = toml::from_str("scope = \"workspace\"").unwrap();
        let _ = workspace;
        let global: Wrapper = toml::from_str("scope = \"global\"").unwrap();
        let _ = global;
    }
}
