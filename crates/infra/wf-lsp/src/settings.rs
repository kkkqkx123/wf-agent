//! LSP settings loading: `{settings_dir}/lsp-settings.json` underneath,
//! `{project_root}/.wf/lsp.json` on top, mirroring the ACP/MCP settings
//! merge in `wf-config`. Missing files are skipped silently; files that
//! exist but fail to parse produce a warning and are skipped, so a
//! broken settings file degrades to the built-in table instead of
//! breaking editor startup.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::servers::ServerConfig;

/// Global settings file name inside the settings directory.
pub const SETTINGS_FILE_NAME: &str = "lsp-settings.json";
/// Project settings location relative to the project root.
pub fn project_settings_path(project_root: &Path) -> PathBuf {
    project_root.join(".wf").join("lsp.json")
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LspSettings {
    #[serde(default)]
    pub servers: Vec<ServerConfig>,
}

fn load_settings_warn(path: &Path) -> Option<LspSettings> {
    if !path.exists() {
        return None;
    }
    match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice::<LspSettings>(&bytes) {
            Ok(settings) => Some(settings),
            Err(err) => {
                tracing::warn!(error = %err, path = %path.display(), "ignoring unparseable LSP settings file");
                None
            }
        },
        Err(err) => {
            tracing::warn!(error = %err, path = %path.display(), "ignoring unreadable LSP settings file");
            None
        }
    }
}

/// Merge global and project settings by server id; the project layer
/// wins for ids it declares, new project ids append in order.
pub fn merge_settings(global: LspSettings, project: LspSettings) -> LspSettings {
    let mut merged = global;
    for server in project.servers {
        match merged.servers.iter_mut().find(|s| s.id == server.id) {
            Some(existing) => *existing = server,
            None => merged.servers.push(server),
        }
    }
    merged
}

/// Load and merge both layers. A `None` global dir runs project-only.
pub fn load_and_merge(settings_dir: Option<&Path>, project_root: Option<&Path>) -> LspSettings {
    let global = settings_dir
        .and_then(|dir| load_settings_warn(&dir.join(SETTINGS_FILE_NAME)))
        .unwrap_or_default();
    let project = project_root
        .and_then(|root| load_settings_warn(&project_settings_path(root)))
        .unwrap_or_default();
    merge_settings(global, project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn server(id: &str, command: &str) -> ServerConfig {
        ServerConfig {
            id: id.to_string(),
            language_ids: vec!["rust".to_string()],
            command: command.to_string(),
            args: Vec::new(),
            env: HashMap::new(),
            root_markers: vec!["Cargo.toml".to_string()],
            connect_timeout_secs: 30,
            enabled: true,
            position_encodings: vec!["utf-16".to_string()],
            sandbox_profile: None,
            idle_timeout_secs: None,
            max_diagnostics_per_uri: 500,
        }
    }

    #[test]
    fn project_layer_overrides_global_by_id() {
        let global = LspSettings {
            servers: vec![server("rust", "global-ra"), server("go", "gopls")],
        };
        let project = LspSettings {
            servers: vec![server("rust", "project-ra")],
        };
        let merged = merge_settings(global, project);
        assert_eq!(merged.servers.len(), 2);
        assert_eq!(merged.servers[0].command, "project-ra");
        assert_eq!(merged.servers[1].command, "gopls");
    }

    #[test]
    fn missing_files_yield_empty_settings() {
        let merged = load_and_merge(
            Some(Path::new("/nonexistent-wf-lsp-dir")),
            Some(Path::new("/nonexistent-wf-lsp-project")),
        );
        assert!(merged.servers.is_empty());
    }

    #[test]
    fn unparseable_project_file_falls_back_to_global() {
        let base = std::env::temp_dir().join(format!("wf-lsp-settings-{}", std::process::id()));
        let settings_dir = base.join("settings");
        let project = base.join("project");
        std::fs::create_dir_all(&settings_dir).expect("settings dir");
        std::fs::create_dir_all(project.join(".wf")).expect("project dir");
        std::fs::write(
            settings_dir.join(SETTINGS_FILE_NAME),
            r#"{"servers":[{"id":"rust","language_ids":["rust"],"command":"global-ra"}]}"#,
        )
        .expect("write global settings");
        std::fs::write(project.join(".wf").join("lsp.json"), "{not json").expect("write broken");
        let merged = load_and_merge(Some(&settings_dir), Some(&project));
        assert_eq!(merged.servers.len(), 1);
        assert_eq!(merged.servers[0].command, "global-ra");
        let _ = std::fs::remove_dir_all(&base);
    }
}
