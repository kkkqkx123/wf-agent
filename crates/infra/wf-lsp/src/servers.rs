//! Language-server table and workspace-root resolution.
//!
//! Each entry declares the editor language ids it serves, the command
//! to spawn, extra environment, and the marker files that identify a
//! workspace root. Root resolution walks from the opened file upward
//! (bounded by the caller's fallback root) and takes the nearest
//! ancestor carrying a marker, which gives nested projects their own
//! server instance instead of collapsing onto the outermost root.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::settings::LspSettings;

pub(crate) fn default_connect_timeout_secs() -> u64 {
    30
}

fn default_position_encodings() -> Vec<String> {
    vec!["utf-16".to_string()]
}

fn is_default_position_encodings(value: &Vec<String>) -> bool {
    value.len() == 1 && value[0] == "utf-16"
}

pub(crate) fn default_max_diagnostics_per_uri() -> usize {
    500
}

fn is_default_max_diagnostics(value: &usize) -> bool {
    *value == default_max_diagnostics_per_uri()
}

/// One configured language server. All fields beyond `id`/`command` are
/// optional so settings files stay terse; the defaults match the
/// built-in table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerConfig {
    /// Stable server id, unique within a settings merge.
    pub id: String,
    /// Editor language ids this server serves (e.g. `rust`).
    #[serde(default)]
    pub language_ids: Vec<String>,
    /// Executable to spawn, resolved through `PATH` when relative.
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Extra environment layered over the filtered child environment.
    #[serde(default)]
    pub env: HashMap<String, String>,
    /// Files/directories whose presence marks a workspace root.
    #[serde(default)]
    pub root_markers: Vec<String>,
    #[serde(
        default = "default_connect_timeout_secs",
        skip_serializing_if = "is_default_connect_timeout"
    )]
    pub connect_timeout_secs: u64,
    /// `false` keeps the server out of automatic resolution (the entry
    /// stays as documentation or for manual selection).
    #[serde(default = "default_enabled", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// Position encodings offered during initialize, in preference
    /// order. The bridge appends `utf-16` when missing so a server
    /// that only speaks UTF-16 still negotiates; translation activates
    /// only when the server actually selects `utf-8`.
    #[serde(
        default = "default_position_encodings",
        skip_serializing_if = "is_default_position_encodings"
    )]
    pub position_encodings: Vec<String>,
    /// Named sandbox profile to apply to the process (`"lsp"` is the
    /// built-in language-server profile). `None` spawns unsandboxed
    /// under the environment allowlist only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_profile: Option<String>,
    /// Per-server idle horizon for session reaping. `None` inherits the
    /// reaper's configured horizon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_timeout_secs: Option<u64>,
    /// Settings answered to the server's `workspace/configuration`
    /// queries, as a JSON object keyed by section. `None` answers
    /// every section with null, matching a server configured only
    /// by files on disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Value>,
    /// `initializationOptions` handed to the server inside the
    /// initialize parameters, verbatim.
    #[serde(
        default,
        rename = "initializationOptions",
        skip_serializing_if = "Option::is_none"
    )]
    pub initialization_options: Option<Value>,
    /// How the workspace root is picked among ancestors carrying a
    /// root marker.
    #[serde(
        default,
        rename = "rootPick",
        skip_serializing_if = "is_default_root_pick"
    )]
    pub root_pick: RootPick,
    /// Per-document diagnostics retained from this server's publishes.
    #[serde(
        default = "default_max_diagnostics_per_uri",
        skip_serializing_if = "is_default_max_diagnostics"
    )]
    pub max_diagnostics_per_uri: usize,
}

/// Which marked ancestor a workspace root resolves to when
/// several ancestors carry root markers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RootPick {
    /// The marked ancestor nearest the file (nested projects win).
    #[default]
    Nearest,
    /// The outermost marked ancestor (monorepo-wide servers).
    Outermost,
    /// The Cargo workspace root owning the nearest package,
    /// honoring `[workspace].exclude`; without a workspace above,
    /// the nearest package root.
    CargoWorkspace,
}

fn is_default_root_pick(value: &RootPick) -> bool {
    *value == RootPick::Nearest
}

fn is_default_connect_timeout(value: &u64) -> bool {
    *value == default_connect_timeout_secs()
}

fn default_enabled() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

impl ServerConfig {
    pub fn serves(&self, language_id: &str) -> bool {
        self.enabled && self.language_ids.iter().any(|id| id == language_id)
    }

    /// Encodings to offer in initialize: configured utf-8/utf-16
    /// entries in order (unknown names dropped with a warning), with
    /// utf-16 always present as the editor-native fallback.
    pub fn offered_position_encodings(&self) -> Vec<String> {
        let mut offered: Vec<String> = Vec::new();
        for name in &self.position_encodings {
            let normalized = name.trim().to_ascii_lowercase();
            if normalized == "utf-8" || normalized == "utf-16" {
                if !offered.contains(&normalized) {
                    offered.push(normalized);
                }
            } else {
                tracing::warn!(
                    server = %self.id,
                    encoding = %name,
                    "ignoring unsupported LSP position encoding in server settings"
                );
            }
        }
        if !offered.iter().any(|e| e == "utf-16") {
            offered.push("utf-16".to_string());
        }
        if offered.is_empty() {
            offered.push("utf-16".to_string());
        }
        offered
    }
}

fn markers(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

/// Built-in server table. rust-analyzer is the reference target for the
/// first end-to-end slice: it needs no project-local toolchain shim and
/// its workspace root (the Cargo workspace) is unambiguous.
pub fn builtin_servers() -> Vec<ServerConfig> {
    vec![
        ServerConfig {
            id: "rust".to_string(),
            language_ids: markers(&["rust"]),
            command: "rust-analyzer".to_string(),
            args: Vec::new(),
            env: HashMap::new(),
            root_markers: markers(&["Cargo.toml"]),
            connect_timeout_secs: default_connect_timeout_secs(),
            enabled: true,
            position_encodings: default_position_encodings(),
            sandbox_profile: None,
            idle_timeout_secs: None,
            max_diagnostics_per_uri: default_max_diagnostics_per_uri(),
            settings: None,
            initialization_options: None,
            root_pick: RootPick::CargoWorkspace,
        },
        ServerConfig {
            id: "go".to_string(),
            language_ids: markers(&["go"]),
            command: "gopls".to_string(),
            args: Vec::new(),
            env: HashMap::new(),
            root_markers: markers(&["go.mod"]),
            connect_timeout_secs: default_connect_timeout_secs(),
            enabled: true,
            position_encodings: default_position_encodings(),
            sandbox_profile: None,
            idle_timeout_secs: None,
            max_diagnostics_per_uri: default_max_diagnostics_per_uri(),
            settings: None,
            initialization_options: None,
            root_pick: RootPick::Nearest,
        },
        ServerConfig {
            id: "python".to_string(),
            language_ids: markers(&["python"]),
            command: "pyright-langserver".to_string(),
            args: markers(&["--stdio"]),
            env: HashMap::new(),
            root_markers: markers(&["pyproject.toml", "setup.py", "requirements.txt"]),
            connect_timeout_secs: default_connect_timeout_secs(),
            enabled: true,
            position_encodings: default_position_encodings(),
            sandbox_profile: None,
            idle_timeout_secs: None,
            max_diagnostics_per_uri: default_max_diagnostics_per_uri(),
            settings: None,
            initialization_options: None,
            root_pick: RootPick::Nearest,
        },
        ServerConfig {
            id: "typescript".to_string(),
            language_ids: markers(&[
                "typescript",
                "typescriptreact",
                "javascript",
                "javascriptreact",
            ]),
            command: "typescript-language-server".to_string(),
            args: markers(&["--stdio"]),
            env: HashMap::new(),
            root_markers: markers(&["package.json", "tsconfig.json"]),
            connect_timeout_secs: default_connect_timeout_secs(),
            enabled: true,
            position_encodings: default_position_encodings(),
            sandbox_profile: None,
            idle_timeout_secs: None,
            max_diagnostics_per_uri: default_max_diagnostics_per_uri(),
            settings: None,
            initialization_options: None,
            root_pick: RootPick::Nearest,
        },
    ]
}

/// Effective server list: user entries keep their declaration
/// order (it is the priority order for language matching) and
/// merge field by field over the built-in with the same id;
/// built-ins the user did not mention append afterwards.
pub fn effective_servers(settings: &LspSettings) -> Vec<ServerConfig> {
    let builtins = builtin_servers();
    let mut merged: Vec<ServerConfig> = settings
        .servers
        .iter()
        .map(|entry| match builtins.iter().find(|b| b.id == entry.id) {
            Some(builtin) => crate::settings::merge_server_entry(builtin, entry),
            None => entry.clone(),
        })
        .collect();
    for builtin in builtins {
        if !merged.iter().any(|s| s.id == builtin.id) {
            merged.push(builtin);
        }
    }
    merged
}

/// Editor language id for a path, from its extension. Returns `None`
/// for languages without a built-in server entry.
pub fn language_id_for_path(path: &Path) -> Option<&'static str> {
    match path.extension().and_then(|e| e.to_str()) {
        Some("rs") => Some("rust"),
        Some("go") => Some("go"),
        Some("py") | Some("pyi") => Some("python"),
        Some("ts") => Some("typescript"),
        Some("tsx") => Some("typescriptreact"),
        Some("js") | Some("mjs") | Some("cjs") => Some("javascript"),
        Some("jsx") => Some("javascriptreact"),
        _ => None,
    }
}

/// Ancestor of `file_path` (itself when it is a directory)
/// carrying any root marker, chosen by `pick`. The search stops
/// after `fallback_root`, so a repository can never adopt a root
/// outside the caller's workspace. Returns the fallback when no
/// marker matches.
pub fn find_root(
    file_path: &Path,
    markers: &[String],
    fallback_root: &Path,
    pick: RootPick,
) -> PathBuf {
    let start = if file_path.is_dir() {
        file_path.to_path_buf()
    } else {
        file_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| fallback_root.to_path_buf())
    };
    let mut marked: Vec<PathBuf> = Vec::new();
    let mut current: Option<&Path> = Some(start.as_path());
    while let Some(dir) = current {
        if markers.iter().any(|m| dir.join(m).exists()) {
            marked.push(dir.to_path_buf());
        }
        if dir == fallback_root {
            break;
        }
        current = dir.parent();
    }
    let Some(nearest) = marked.first() else {
        return fallback_root.to_path_buf();
    };
    match pick {
        RootPick::Nearest => nearest.clone(),
        RootPick::Outermost => marked.last().cloned().unwrap_or_else(|| nearest.clone()),
        RootPick::CargoWorkspace => cargo_workspace_root(&marked),
    }
}

/// The Cargo workspace root owning the nearest marked package:
/// the first marked ancestor (nearest first) that declares a
/// `[workspace]` table not excluding the package. Falls back to
/// the nearest package when no workspace ancestor qualifies, so
/// a standalone crate still roots at itself.
fn cargo_workspace_root(marked: &[PathBuf]) -> PathBuf {
    let package = marked[0].clone();
    for dir in marked {
        if let Some(excluded) = cargo_workspace_excludes(dir) {
            let inside = package.strip_prefix(dir).unwrap_or(Path::new(""));
            if inside.as_os_str().is_empty()
                || !excluded.iter().any(|path| inside.starts_with(path))
            {
                return dir.clone();
            }
        }
    }
    package
}

/// Read `dir/Cargo.toml` (bounded to the first MiB): when it
/// declares a workspace, return the relative paths its `[workspace]`
/// table excludes; `None` when the manifest declares no workspace.
/// Line-oriented on purpose — manifests are small and the exclude
/// list is the only datum needed.
fn cargo_workspace_excludes(dir: &Path) -> Option<Vec<PathBuf>> {
    use std::io::Read as _;
    let mut text = String::new();
    let file = std::fs::File::open(dir.join("Cargo.toml")).ok()?;
    file.take(1 << 20).read_to_string(&mut text).ok()?;
    let mut workspace = false;
    let mut in_table = false;
    let mut exclude: Option<String> = None;
    let mut lines = text.lines().map(str::trim);
    while let Some(line) = lines.next() {
        if line.starts_with('[') {
            in_table = line.starts_with("[workspace]");
            workspace |= in_table || line.starts_with("[workspace.");
        } else if in_table && exclude.is_none() {
            if let Some(rest) = line.strip_prefix("exclude") {
                if let Some(list) = rest.trim_start().strip_prefix('=') {
                    let mut joined = list.to_owned();
                    while !joined.contains(']') {
                        match lines.next() {
                            Some(next) => joined.push_str(next),
                            None => break,
                        }
                    }
                    exclude = Some(joined);
                }
            }
        }
    }
    if !workspace {
        return None;
    }
    let list = exclude.unwrap_or_default();
    let paths = list
        .split(['"', '\''])
        .skip(1)
        .step_by(2)
        .map(|path| PathBuf::from(path.strip_prefix("./").unwrap_or(path)))
        .collect();
    Some(paths)
}

/// Whether `path` is an executable file (any execute bit on Unix). On
/// Windows any existing regular file counts, since extension-based
/// launch (`.exe`/`.cmd`) is handled by the OS loader.
fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Resolve a server command the way spawn would: absolute or relative
/// paths (containing a separator) are checked directly, bare names are
/// searched through `path_env` (the `PATH` variable value). No process
/// is started.
pub fn resolve_command(command: &str, path_env: Option<&str>) -> Option<PathBuf> {
    if command.contains('/') || command.contains('\\') {
        let candidate = PathBuf::from(command);
        return is_executable_file(&candidate).then_some(candidate);
    }
    let owned_path;
    let path_var = match path_env {
        Some(value) => value,
        None => {
            owned_path = std::env::var("PATH").ok()?;
            &owned_path
        }
    };
    for dir in std::env::split_paths(path_var) {
        let candidate = dir.join(command);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat"] {
                let with_ext = dir.join(format!("{command}.{ext}"));
                if is_executable_file(&with_ext) {
                    return Some(with_ext);
                }
            }
        }
    }
    None
}

/// Availability probe for one configured server, for status surfaces.
/// `found` distinguishes "binary ready on this host" from "the server
/// will fail to spawn", without starting anything.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ServerProbe {
    pub server_id: String,
    pub command: String,
    pub language_ids: Vec<String>,
    pub found: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<String>,
    pub enabled: bool,
}

pub fn probe_server(config: &ServerConfig) -> ServerProbe {
    let resolved = resolve_command(&config.command, None);
    ServerProbe {
        server_id: config.id.clone(),
        command: config.command.clone(),
        language_ids: config.language_ids.clone(),
        found: resolved.is_some(),
        resolved: resolved.map(|p| p.to_string_lossy().into_owned()),
        enabled: config.enabled,
    }
}

/// Probe a whole effective server table (built-ins plus settings).
pub fn probe_servers(settings: &LspSettings) -> Vec<ServerProbe> {
    effective_servers(settings)
        .iter()
        .map(probe_server)
        .collect()
}

/// Resolve every server serving `language_id` with its workspace
/// root for one opened file, in effective-table order (earlier
/// entries are preferred; consumers that drive one server take
/// the first). Companion servers for the same file appear as
/// later entries.
pub fn resolve_servers(
    language_id: &str,
    file_path: &Path,
    fallback_root: &Path,
    settings: &LspSettings,
) -> Vec<(ServerConfig, PathBuf)> {
    effective_servers(settings)
        .into_iter()
        .filter(|s| s.serves(language_id))
        .map(|server| {
            let root = find_root(
                file_path,
                &server.root_markers,
                fallback_root,
                server.root_pick,
            );
            (server, root)
        })
        .collect()
}

/// Resolve the preferred server and workspace root for one file.
pub fn resolve_server(
    language_id: &str,
    file_path: &Path,
    fallback_root: &Path,
    settings: &LspSettings,
) -> Option<(ServerConfig, PathBuf)> {
    resolve_servers(language_id, file_path, fallback_root, settings)
        .into_iter()
        .next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_ids_come_from_extensions() {
        assert_eq!(language_id_for_path(Path::new("a/b.rs")), Some("rust"));
        assert_eq!(language_id_for_path(Path::new("main.go")), Some("go"));
        assert_eq!(
            language_id_for_path(Path::new("x.tsx")),
            Some("typescriptreact")
        );
        assert_eq!(language_id_for_path(Path::new("notes.md")), None);
    }

    #[test]
    fn root_resolution_prefers_nearest_marker_ancestor() {
        let base = std::env::temp_dir().join(format!("wf-lsp-test-{}", std::process::id()));
        let nested = base.join("crates").join("inner");
        std::fs::create_dir_all(&nested).expect("create dirs");
        std::fs::write(base.join("Cargo.toml"), "[workspace]\n").expect("write marker");
        std::fs::write(nested.join("Cargo.toml"), "[package]\n").expect("write marker");
        let file = nested.join("src").join("lib.rs");
        let root = find_root(&file, &markers(&["Cargo.toml"]), &base, RootPick::Nearest);
        assert_eq!(root, nested);
        let outermost = find_root(&file, &markers(&["Cargo.toml"]), &base, RootPick::Outermost);
        assert_eq!(outermost, base);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cargo_workspace_pick_roots_at_workspace_and_honors_exclude() {
        let base = std::env::temp_dir().join(format!(
            "wf-lsp-cargo-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let member = base.join("crates").join("member");
        let excluded = base.join("crates").join("standalone");
        std::fs::create_dir_all(&member).expect("create member");
        std::fs::create_dir_all(&excluded).expect("create excluded");
        std::fs::write(
            base.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/member\"]\nexclude = [\"crates/standalone\"]\n",
        )
        .expect("write workspace manifest");
        std::fs::write(member.join("Cargo.toml"), "[package]\nname = \"member\"\n")
            .expect("write member manifest");
        std::fs::write(excluded.join("Cargo.toml"), "[package]\nname = \"solo\"\n")
            .expect("write excluded manifest");
        let member_file = member.join("src").join("lib.rs");
        assert_eq!(
            find_root(
                &member_file,
                &markers(&["Cargo.toml"]),
                &base,
                RootPick::CargoWorkspace
            ),
            base
        );
        let excluded_file = excluded.join("src").join("lib.rs");
        assert_eq!(
            find_root(
                &excluded_file,
                &markers(&["Cargo.toml"]),
                &base,
                RootPick::CargoWorkspace
            ),
            excluded
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn offered_encodings_keep_utf16_fallback_and_drop_unknown() {
        let mut config = builtin_servers()[0].clone();
        config.position_encodings = vec!["utf-8".to_string(), "bogus".to_string()];
        assert_eq!(
            config.offered_position_encodings(),
            vec!["utf-8".to_string(), "utf-16".to_string()]
        );
        config.position_encodings = Vec::new();
        assert_eq!(config.offered_position_encodings(), vec!["utf-16"]);
    }

    #[test]
    fn command_probe_uses_path_search_and_absolute_paths() {
        let base = std::env::temp_dir().join(format!("wf-lsp-probe-{}", std::process::id()));
        let bin = base.join("bin");
        std::fs::create_dir_all(&bin).expect("create bin dir");
        let tool = bin.join("fake-lsp-tool");
        std::fs::write(&tool, "#!/bin/sh\n").expect("write tool");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755))
                .expect("chmod tool");
        }
        let path_var = bin.to_string_lossy().into_owned();
        assert_eq!(
            resolve_command("fake-lsp-tool", Some(&path_var)),
            Some(tool.clone())
        );
        assert_eq!(resolve_command(&tool.to_string_lossy(), None), Some(tool));
        assert_eq!(
            resolve_command("definitely-missing-lsp-tool", Some(&path_var)),
            None
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn settings_entry_replaces_builtin_with_same_id() {
        let mut settings = LspSettings::default();
        settings.servers.push(ServerConfig {
            id: "rust".to_string(),
            language_ids: markers(&["rust"]),
            command: "/opt/custom/rust-analyzer".to_string(),
            args: Vec::new(),
            env: HashMap::new(),
            root_markers: markers(&["Cargo.toml"]),
            connect_timeout_secs: 30,
            enabled: true,
            position_encodings: vec!["utf-16".to_string()],
            sandbox_profile: None,
            idle_timeout_secs: None,
            max_diagnostics_per_uri: 500,
            settings: None,
            initialization_options: None,
            root_pick: RootPick::Nearest,
        });
        let effective = effective_servers(&settings);
        let rust = effective
            .iter()
            .find(|s| s.id == "rust")
            .expect("rust entry");
        assert_eq!(rust.command, "/opt/custom/rust-analyzer");
    }
}
