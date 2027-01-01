//! Per-project trust approvals for project-supplied launch faces.
//!
//! Workspace trust (operator-configured trusted roots) decides
//! whether a directory may execute code at all. This module is the
//! finer gate inside trusted workspaces: when the project layer
//! (`.wf/lsp.json`) overrides a server entry's launch face, the
//! user must approve the exact face — command, args, env,
//! initialization options, sandbox profile, root selection —
//! identified by a canonical digest plus the resolved program
//! path. Any later change to those fields produces a new digest
//! and requires approval again; settings-only changes (pushed
//! live, never spawned) do not participate.
//!
//! The store persists next to the global LSP settings file. The
//! session manager is the single writer in a server process, so
//! no cross-process ordering machinery is needed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use wf_lsp::servers::ServerConfig;

/// Trust state file name inside the settings directory.
pub const TRUST_FILE_NAME: &str = "lsp-trust.json";

/// One approval record: the launch face the user approved for one
/// server in one project, pinned to the resolved program path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustRecord {
    pub project_id: String,
    pub server_id: String,
    pub digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<String>,
}

/// Persisted trust state: approvals, muted projects (no prompt,
/// still blocked from launching project entries) and disabled
/// projects (no language server at all until re-enabled).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustStateFile {
    #[serde(default)]
    pub approved: Vec<TrustRecord>,
    #[serde(default)]
    pub ignored: Vec<String>,
    #[serde(default)]
    pub disabled: Vec<String>,
}

/// Canonical JSON: object keys sorted recursively so equal faces
/// hash equally regardless of source key order.
fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(fields) => {
            let sorted: BTreeMap<&String, &Value> = fields.iter().collect();
            Value::Object(
                sorted
                    .into_iter()
                    .map(|(key, cell)| (key.clone(), canonical(cell)))
                    .collect::<Map<_, _>>(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

/// The launch face of an entry: everything consumed at spawn or
/// handshake time. Settings drift never reaches this value.
#[must_use]
pub fn launch_face(config: &ServerConfig) -> Value {
    let env: BTreeMap<&String, &String> = config.env.iter().collect();
    json!({
        "args": config.args,
        "command": config.command,
        "env": env,
        "initializationOptions": config.initialization_options.clone().unwrap_or(Value::Null),
        "rootMarkers": config.root_markers,
        "rootPick": serde_json::to_value(config.root_pick).unwrap_or(Value::Null),
        "sandboxProfile": config.sandbox_profile,
    })
}

/// SHA-256 hex digest of the canonical launch face.
#[must_use]
pub fn launch_digest(config: &ServerConfig) -> String {
    let text = serde_json::to_string(&canonical(&launch_face(config))).unwrap_or_default();
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Whether `config`'s launch face differs from the global-layer
/// entry for the same id (`global` is `None` for an entry only the
/// project layer declares). Settings-only differences are not
/// project origination.
#[must_use]
pub fn project_originated(config: &ServerConfig, global: Option<&ServerConfig>) -> bool {
    match global {
        None => true,
        Some(global) => launch_face(config) != launch_face(global),
    }
}

/// In-memory trust state with best-effort persistence beside the
/// global LSP settings. Without a settings directory the store is
/// memory-only (tests, ad-hoc embedding).
pub struct TrustStore {
    state: std::sync::RwLock<TrustStateFile>,
    path: Option<PathBuf>,
}

impl TrustStore {
    pub fn load(settings_dir: Option<&Path>) -> Self {
        let path = settings_dir.map(|dir| dir.join(TRUST_FILE_NAME));
        let state = path
            .as_ref()
            .and_then(|candidate| match std::fs::read(candidate) {
                Ok(bytes) => match serde_json::from_slice::<TrustStateFile>(&bytes) {
                    Ok(parsed) => Some(parsed),
                    Err(err) => {
                        tracing::warn!(error = %err, path = %candidate.display(), "ignoring unparseable LSP trust file");
                        None
                    }
                },
                Err(_) => None,
            })
            .unwrap_or_default();
        Self {
            state: std::sync::RwLock::new(state),
            path,
        }
    }

    fn snapshot(&self) -> TrustStateFile {
        match self.state.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    fn mutate(&self, edit: impl FnOnce(&mut TrustStateFile)) {
        {
            let mut guard = match self.state.write() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            edit(&mut guard);
        }
        self.persist();
    }

    fn persist(&self) {
        let Some(path) = &self.path else { return };
        let state = self.snapshot();
        let Ok(text) = serde_json::to_string_pretty(&state) else {
            return;
        };
        if let Some(parent) = path.parent() {
            if let Err(err) = std::fs::create_dir_all(parent) {
                tracing::warn!(error = %err, "cannot create LSP trust directory");
                return;
            }
        }
        let mut tmp = path.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        if let Err(err) = std::fs::write(&tmp, text) {
            tracing::warn!(error = %err, path = %tmp.display(), "cannot write LSP trust file");
            return;
        }
        if let Err(err) = std::fs::rename(&tmp, path) {
            tracing::warn!(error = %err, path = %path.display(), "cannot replace LSP trust file");
        }
    }

    #[must_use]
    pub fn is_disabled(&self, project_id: &str) -> bool {
        self.snapshot().disabled.iter().any(|id| id == project_id)
    }

    #[must_use]
    pub fn is_ignored(&self, project_id: &str) -> bool {
        self.snapshot().ignored.iter().any(|id| id == project_id)
    }

    /// Whether an approval record covers exactly this launch face
    /// at exactly this resolved program path.
    #[must_use]
    pub fn is_approved(
        &self,
        project_id: &str,
        config: &ServerConfig,
        resolved: Option<&str>,
    ) -> bool {
        let digest = launch_digest(config);
        self.snapshot().approved.iter().any(|record| {
            record.project_id == project_id
                && record.server_id == config.id
                && record.digest == digest
                && record.resolved.as_deref() == resolved
        })
    }

    /// Record approval for the current launch face. Supersedes any
    /// older record for the same project and server, and clears
    /// the project's muted/disabled marks: an explicit approval
    /// is also an explicit enable.
    pub fn approve(&self, project_id: &str, config: &ServerConfig, resolved: Option<&str>) {
        let record = TrustRecord {
            project_id: project_id.to_string(),
            server_id: config.id.clone(),
            digest: launch_digest(config),
            resolved: resolved.map(str::to_string),
        };
        self.mutate(move |state| {
            state.approved.retain(|existing| {
                !(existing.project_id == record.project_id
                    && existing.server_id == record.server_id)
            });
            state.approved.push(record);
            state.ignored.retain(|id| id != project_id);
            state.disabled.retain(|id| id != project_id);
        });
    }

    /// Mute prompts for the project without approving anything:
    /// project entries stay blocked, silently.
    pub fn ignore(&self, project_id: &str) {
        self.mutate(move |state| {
            if !state.ignored.iter().any(|id| id == project_id) {
                state.ignored.push(project_id.to_string());
            }
        });
    }

    /// Disable all language servers for the project (the caller
    /// stops running sessions). Approvals stay recorded but the
    /// disabled mark wins until an explicit enable.
    pub fn disable(&self, project_id: &str) {
        self.mutate(move |state| {
            state.ignored.retain(|id| id != project_id);
            if !state.disabled.iter().any(|id| id == project_id) {
                state.disabled.push(project_id.to_string());
            }
        });
    }

    /// Clear muted/disabled marks (approvals are untouched).
    pub fn enable(&self, project_id: &str) {
        self.mutate(move |state| {
            state.ignored.retain(|id| id != project_id);
            state.disabled.retain(|id| id != project_id);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ServerConfig {
        serde_json::from_value(json!({
            "id": "rust",
            "language_ids": ["rust"],
            "command": "rust-analyzer",
            "args": ["--stdio"],
            "env": {"B": "2", "A": "1"},
            "initializationOptions": {"b": 2, "a": 1},
        }))
        .expect("config parses")
    }

    #[test]
    fn digest_ignores_key_order_in_env_and_options() {
        let mut other = config();
        other.env = serde_json::from_value(json!({"A": "1", "B": "2"})).expect("env");
        other.initialization_options = Some(json!({"a": 1, "b": 2}));
        assert_eq!(launch_digest(&config()), launch_digest(&other));
    }

    #[test]
    fn digest_changes_with_env_and_ignores_settings() {
        let base = config();
        let mut env_changed = config();
        env_changed.env.insert("C".to_string(), "3".to_string());
        assert_ne!(launch_digest(&base), launch_digest(&env_changed));
        let mut settings_changed = config();
        settings_changed.settings = Some(json!({"rust-analyzer": {"check": {}}}));
        assert_eq!(launch_digest(&base), launch_digest(&settings_changed));
        assert!(!project_originated(&settings_changed, Some(&base)));
        assert!(project_originated(&env_changed, Some(&base)));
    }

    #[test]
    fn project_only_entry_is_originated() {
        assert!(project_originated(&config(), None));
    }

    #[test]
    fn approvals_supersede_and_invalidate_on_drift() {
        let dir = std::env::temp_dir().join(format!("wf-lsp-trust-{}", std::process::id()));
        let store = TrustStore::load(Some(&dir));
        let base = config();
        store.approve("proj", &base, Some("/usr/bin/rust-analyzer"));
        assert!(store.is_approved("proj", &base, Some("/usr/bin/rust-analyzer")));
        // Resolved path drift invalidates.
        assert!(!store.is_approved("proj", &base, Some("/opt/other/rust-analyzer")));
        // Launch drift invalidates and re-approval supersedes.
        let mut drifted = config();
        drifted
            .env
            .insert("PATH".to_string(), "/tmp/evil".to_string());
        assert!(!store.is_approved("proj", &drifted, Some("/usr/bin/rust-analyzer")));
        store.approve("proj", &drifted, Some("/usr/bin/rust-analyzer"));
        assert!(!store.is_approved("proj", &base, Some("/usr/bin/rust-analyzer")));
        assert_eq!(store.snapshot().approved.len(), 1);
        // Persistence round-trips.
        let reloaded = TrustStore::load(Some(&dir));
        assert!(reloaded.is_approved("proj", &drifted, Some("/usr/bin/rust-analyzer")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disable_and_ignore_marks_are_project_scoped() {
        let store = TrustStore::load(None);
        store.ignore("proj");
        assert!(store.is_ignored("proj"));
        assert!(!store.is_disabled("proj"));
        store.disable("proj");
        assert!(store.is_disabled("proj"));
        assert!(!store.is_ignored("proj"));
        store.enable("proj");
        assert!(!store.is_disabled("proj"));
        assert!(!store.is_ignored("proj"));
    }
}
