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

/// Deep-merge two JSON values: objects merge key by key
/// recursively, every other overlay value replaces the base.
pub(crate) fn deep_merge_value(
    base: serde_json::Value,
    overlay: serde_json::Value,
) -> serde_json::Value {
    match (base, overlay) {
        (serde_json::Value::Object(mut base_map), serde_json::Value::Object(overlay_map)) => {
            for (key, overlay_value) in overlay_map {
                let merged = match base_map.remove(&key) {
                    Some(base_value) => deep_merge_value(base_value, overlay_value),
                    None => overlay_value,
                };
                base_map.insert(key, merged);
            }
            serde_json::Value::Object(base_map)
        }
        (_, overlay) => overlay,
    }
}

/// Field-level merge of two entries for the same server id. A
/// field the overlay left at its serde default inherits the base
/// value; a field the overlay set (differing from the default)
/// wins. Settings objects merge recursively instead. This is the
/// struct-level equivalent of the raw-JSON deep merge: absence in
/// a settings file surfaces here as the field default.
pub(crate) fn merge_server_entry(base: &ServerConfig, overlay: &ServerConfig) -> ServerConfig {
    use crate::servers::RootPick;
    let mut merged = overlay.clone();
    if merged.language_ids.is_empty() {
        merged.language_ids = base.language_ids.clone();
    }
    if merged.command.is_empty() {
        merged.command = base.command.clone();
    }
    if merged.args.is_empty() {
        merged.args = base.args.clone();
    }
    if merged.env.is_empty() {
        merged.env = base.env.clone();
    }
    if merged.root_markers.is_empty() {
        merged.root_markers = base.root_markers.clone();
    }
    if merged.connect_timeout_secs == crate::servers::default_connect_timeout_secs() {
        merged.connect_timeout_secs = base.connect_timeout_secs;
    }
    if merged.position_encodings.is_empty() {
        merged.position_encodings = base.position_encodings.clone();
    }
    if merged.sandbox_profile.is_none() {
        merged.sandbox_profile = base.sandbox_profile.clone();
    }
    if merged.idle_timeout_secs.is_none() {
        merged.idle_timeout_secs = base.idle_timeout_secs;
    }
    if merged.max_diagnostics_per_uri == crate::servers::default_max_diagnostics_per_uri() {
        merged.max_diagnostics_per_uri = base.max_diagnostics_per_uri;
    }
    merged.settings = match (&base.settings, &overlay.settings) {
        (Some(base_settings), Some(overlay_settings)) => Some(deep_merge_value(
            base_settings.clone(),
            overlay_settings.clone(),
        )),
        (Some(base_settings), None) => Some(base_settings.clone()),
        (_, overlay_settings) => overlay_settings.clone(),
    };
    if merged.initialization_options.is_none() {
        merged.initialization_options = base.initialization_options.clone();
    }
    if merged.root_pick == RootPick::Nearest {
        merged.root_pick = base.root_pick;
    }
    if merged.install.is_empty() {
        merged.install = base.install.clone();
    }
    if merged.loads.is_none() {
        merged.loads = base.loads.clone();
    }
    // Companion declarations replace wholesale: a field-level mix
    // of two pairings would produce a declaration nobody wrote.
    if merged.companion.is_none() {
        merged.companion = base.companion.clone();
    }
    merged
}

/// Merge overlay entries into a base list by server id: matching
/// ids deep-merge in place, new overlay ids append in order.
pub(crate) fn merge_server_lists(
    base: Vec<ServerConfig>,
    overlay: Vec<ServerConfig>,
) -> Vec<ServerConfig> {
    let mut merged = base;
    for server in overlay {
        match merged.iter_mut().find(|existing| existing.id == server.id) {
            Some(existing) => *existing = merge_server_entry(existing, &server),
            None => merged.push(server),
        }
    }
    merged
}

/// Merge global and project settings by server id. Entries merge
/// field by field (project wins per present field) so a project
/// layer can override one knob without restating the whole entry;
/// new project ids append in order.
pub fn merge_settings(global: LspSettings, project: LspSettings) -> LspSettings {
    LspSettings {
        servers: merge_server_lists(global.servers, project.servers),
    }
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
            settings: None,
            initialization_options: None,
            root_pick: crate::servers::RootPick::Nearest,
            install: Vec::new(),
            loads: None,
            companion: None,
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
    fn project_layer_merges_fields_without_restating_the_entry() {
        let global = LspSettings {
            servers: vec![server("rust", "global-ra")],
        };
        let mut project_entry = server("rust", "global-ra");
        project_entry.args = vec!["--stdio".to_string()];
        // A project entry that only sets args (all other fields at
        // their serde defaults) inherits the global command.
        let mut sparse = server("rust", "");
        sparse.command = String::new();
        sparse.args = vec!["--stdio".to_string()];
        sparse.language_ids = Vec::new();
        sparse.root_markers = Vec::new();
        sparse.connect_timeout_secs = 30;
        sparse.position_encodings = Vec::new();
        sparse.max_diagnostics_per_uri = 500;
        let merged = merge_settings(
            global,
            LspSettings {
                servers: vec![sparse],
            },
        );
        assert_eq!(merged.servers.len(), 1);
        assert_eq!(merged.servers[0].command, "global-ra");
        assert_eq!(merged.servers[0].args, vec!["--stdio".to_string()]);
        let _ = project_entry;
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
