//! ACP external-agent settings loading and merging.
//!
//! Settings are merged from the global settings directory and the project-level
//! `.wf/acp.json` file, with the project file taking precedence over the
//! global file. The merge semantics mirror `mcp` exactly.

use std::path::{Path, PathBuf};

use crate::error::{ConfigError, ConfigResult};
use crate::layout;
use crate::loader;
use wf_types::tool::acp_connection::{AcpAgentConfig, AcpSettings};

pub const DEFAULT_ACP_SETTINGS_FILE: &str = layout::settings_file::ACP;

/// Global settings file: `{settings_dir}/acp-settings.json`.
pub fn get_global_acp_settings_path(settings_dir: &Path) -> PathBuf {
    settings_dir.join(DEFAULT_ACP_SETTINGS_FILE)
}

/// Project-specific file: `{project_root}/.wf/acp.json` (highest precedence).
pub fn get_project_acp_path(project_root: &Path) -> PathBuf {
    project_root
        .join(layout::PROJECT_WF_DIR)
        .join(layout::PROJECT_ACP_FILE)
}

/// Load a single ACP settings file.
pub fn load_acp_settings(file_path: &Path) -> ConfigResult<AcpSettings> {
    if !file_path.exists() {
        return Err(ConfigError::NotFound(format!(
            "ACP settings file not found: {}",
            file_path.display()
        )));
    }
    loader::load_config_file_sync::<AcpSettings>(file_path)
}

/// Load a single ACP settings file, logging a warning when the file exists
/// but cannot be parsed (missing files are expected and stay silent).
fn load_acp_settings_warn(file_path: &Path) -> Option<AcpSettings> {
    match load_acp_settings(file_path) {
        Ok(settings) => Some(settings),
        Err(e) => {
            if file_path.exists() {
                tracing::warn!(error = %e, "ignoring unparseable ACP settings file");
            }
            None
        }
    }
}

/// Load and merge ACP settings from the explicit global directory and the
/// project file. Precedence chain (highest first): `.wf/acp.json` >
/// global `acp-settings.json`. A `None` global dir runs project-only so a
/// service without shared settings still honors its project file. Missing
/// files are skipped; files that exist but fail to parse produce a warning
/// and are skipped.
pub fn load_and_merge_acp_settings(
    settings_dir: Option<&Path>,
    project_root: Option<&Path>,
) -> ConfigResult<AcpSettings> {
    let mut merged: std::collections::HashMap<String, AcpAgentConfig> = settings_dir
        .and_then(|dir| load_acp_settings_warn(&get_global_acp_settings_path(dir)))
        .map(|settings| settings.agents)
        .unwrap_or_default();

    // The project layer overrides the global layer for the same key.
    if let Some(root) = project_root {
        let project_path = get_project_acp_path(root);
        if let Some(settings) = load_acp_settings_warn(&project_path) {
            for (name, config) in settings.agents {
                merged.insert(name, config);
            }
        }
    }

    Ok(AcpSettings { agents: merged })
}

/// Load merged settings, returning an empty settings object when no source
/// file exists (used at bootstrap when ACP is not configured).
pub fn try_load_and_merge_acp_settings(
    settings_dir: Option<&Path>,
    project_root: Option<&Path>,
) -> AcpSettings {
    load_and_merge_acp_settings(settings_dir, project_root).unwrap_or_default()
}

/// File the management surface writes edited entries to: the global
/// settings file when a settings directory is configured, else the
/// project file. `None` when neither source exists.
pub fn acp_write_path(settings_dir: Option<&Path>, project_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = settings_dir {
        return Some(get_global_acp_settings_path(dir));
    }
    project_root.map(get_project_acp_path)
}

/// Write ACP settings to a JSON file atomically (temporary sibling plus
/// rename), so a full disk leaves the previous file intact instead of a
/// truncated one.
pub fn write_acp_settings(file_path: &Path, settings: &AcpSettings) -> ConfigResult<()> {
    let content = serde_json::to_string_pretty(settings)?;
    wf_common::fs::write_atomic_sync(file_path, content.as_bytes())?;
    Ok(())
}

/// Ensure an ACP settings file exists, creating a default one if absent.
/// Returns `true` if the file was created, `false` if it already existed.
pub fn ensure_acp_settings_file(file_path: &Path) -> ConfigResult<bool> {
    if file_path.exists() {
        return Ok(false);
    }
    if let Some(parent) = file_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    write_acp_settings(file_path, &AcpSettings::default())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_json(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent dirs");
        }
        std::fs::write(path, content).expect("write fixture");
    }

    #[test]
    fn global_and_project_merge_precedence() {
        let root = std::env::temp_dir().join(format!("wf-acp-loader-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("proj");

        write_json(
            &root.join("acp-settings.json"),
            r#"{"agents": {"a": {"type": "stdio", "command": "global-a"}, "b": {"type": "stdio", "command": "global-b"}}}"#,
        );
        write_json(
            &project.join(".wf/acp.json"),
            r#"{"agents": {"b": {"type": "stdio", "command": "wf-b"}, "c": {"type": "remote", "url": "http://127.0.0.1:9000"}}}"#,
        );

        let merged = load_and_merge_acp_settings(Some(root.as_path()), Some(project.as_path()))
            .expect("merged settings load");
        assert_eq!(merged.agents.len(), 3);
        match &merged.agents["b"] {
            AcpAgentConfig::Stdio(c) => assert_eq!(c.command, "wf-b"),
            AcpAgentConfig::Remote(_) => panic!("project layer must win with stdio shape"),
        }
        assert!(matches!(
            merged.agents["c"],
            AcpAgentConfig::Remote(ref c) if c.url == "http://127.0.0.1:9000"
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_sources_yield_empty_settings() {
        let root = std::env::temp_dir().join(format!("wf-acp-empty-{}", std::process::id()));
        let loaded = try_load_and_merge_acp_settings(Some(root.as_path()), Some(root.as_path()));
        assert!(loaded.agents.is_empty());
    }
}
