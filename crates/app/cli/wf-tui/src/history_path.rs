//! Composer history backing-file resolution for the TUI frontend.
//!
//! Reads the `[input_history]` scope knob from the dotfile layer (global
//! `config.toml` then the project `.wf/config.toml`, project wins) and
//! resolves the backing file accordingly. Unset resolves to workspace
//! scope, so project-specific prompts stay inside their own project by
//! default.

use std::path::PathBuf;

use wf_config::input_history::{history_file, InputHistoryScope};

/// Resolve the composer history file for the current process: the scope
/// comes from the dotfile layer and the workspace root is the process
/// cwd. `None` when no home is discoverable or the cwd is unavailable;
/// the caller then runs without a cross-process history file.
pub fn resolve_composer_history_path() -> Option<PathBuf> {
    let project_root = std::env::current_dir().ok()?;
    let settings_dir = wf_config::file_layer::user_config_dir();
    let scope = wf_config::file_layer::load_user_file_layer(settings_dir, Some(&project_root))
        .config
        .input_history
        .and_then(|cfg| cfg.scope)
        .unwrap_or(InputHistoryScope::Workspace);
    history_file(scope, &project_root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_or_skips_without_panic() {
        // The function must tolerate any host: with a home dir it yields
        // a path under the state root; without one it yields None.
        let path = resolve_composer_history_path();
        if let Some(path) = path {
            let displayed = path.display().to_string();
            assert!(
                displayed.starts_with("/"),
                "history path must be absolute, got {displayed}"
            );
        }
    }
}
