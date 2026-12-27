//! Plugin-backed external integration backends.
//!
//! A plugin declares one shared subprocess or endpoint per backend plus the
//! tool prefix exposed for it; execution keeps traveling through the paired
//! `tool` / `tool-type` contributions (or host-issued REST tools). The
//! bridge validates the backend, gates the capability, intersects the
//! allowlist with the plugin's own tool set, maps the default risk, and
//! demand-starts host-supervised subprocess backends. Misconfiguration fails activation
//! loudly; a backend without matching tools only warns, because a catalogue
//! can be discovered after the process starts.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wf_integration::{
    pick_loopback_port, start_sidecar, RunningSidecar, SidecarPhase, SidecarSpec,
};
pub use wf_integration::{PluginBackendStatus, SharedPluginBackendStatuses};
use wf_plugin::{
    ContributionManager, PluginError, PluginIntegrationBackend, PluginPermission, PluginRegistry,
    PluginResult, PluginType,
};

/// Host-side admission policy for plugin integration backends. The plugin's
/// own `integration` permission gates the capability per plugin; this
/// policy gates it per deployment. Both default open so-day one behavior is
/// unchanged: the permission blocklist remains the primary control.
#[derive(Debug, Clone)]
pub struct IntegrationPolicy {
    /// Master switch. Refusing here fails activation loudly.
    pub enabled: bool,
    /// Backend allowlist, matched against the backend name. Empty admits all.
    pub allow: Vec<String>,
}

impl Default for IntegrationPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            allow: Vec::new(),
        }
    }
}

impl IntegrationPolicy {
    /// Fail-closed admission shared by every sync path.
    pub fn admits(&self, backend: &str) -> Result<(), String> {
        if !self.enabled {
            return Err(format!(
                "integration backend '{backend}' is not admitted: integration backends are disabled by host configuration"
            ));
        }
        if !self.allow.is_empty() && !self.allow.iter().any(|name| name == backend) {
            return Err(format!(
                "integration backend '{backend}' is not admitted: it is outside the host allowlist"
            ));
        }
        Ok(())
    }
}

struct SupervisedBackend {
    backend: PluginIntegrationBackend,
    endpoint: Option<String>,
    sidecar: Option<RunningSidecar>,
}

/// Host-side supervisor for plugin integration backends. It owns at most
/// one live record per `(plugin, backend)`: managed subprocesses stay in
/// the map with their supervised handle, endpoint backends stay as bare
/// records. Demand-driven only: activation ensures, deactivation shuts
/// down, declaration reload re-syncs through the bridge. No background
/// polling; supervised processes report through the shared sidecar status.
/// Every mutation wholesale-replaces the shared status snapshot handed in
/// at construction, so diagnostics readers never hold a stale or
/// half-written list.
pub struct IntegrationSupervisor {
    inner: Mutex<HashMap<(String, String), SupervisedBackend>>,
    statuses: SharedPluginBackendStatuses,
}

impl Default for IntegrationSupervisor {
    fn default() -> Self {
        Self::new(SharedPluginBackendStatuses::default())
    }
}

impl IntegrationSupervisor {
    /// Build a supervisor that publishes its status into the given shared
    /// snapshot, typically one the bootstrap also hands to the API context.
    pub fn new(statuses: SharedPluginBackendStatuses) -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
            statuses,
        }
    }

    /// A clone of the shared snapshot handle this supervisor writes to, so
    /// the bootstrap can wire diagnostics to the same instance without
    /// threading the supervisor itself across the API boundary.
    pub fn statuses(&self) -> SharedPluginBackendStatuses {
        self.statuses.clone()
    }

    /// Ensure one backend is live and return the endpoint to reach it.
    /// Re-ensuring an already supervised backend returns the stored
    /// endpoint without restarting the process. Managed subprocesses must
    /// name an absolute binary: the host never resolves plugin backend
    /// commands through `PATH` and never consults the component store, so
    /// a deployment typo fails here instead of launching the wrong build.
    pub async fn ensure_backend(
        &self,
        plugin_id: &str,
        backend: &PluginIntegrationBackend,
    ) -> Result<Option<String>, String> {
        let key = (plugin_id.to_string(), backend.name.clone());
        {
            let inner = lock(&self.inner)?;
            if let Some(supervised) = inner.get(&key) {
                return Ok(supervised.endpoint.clone());
            }
        }
        let (endpoint, sidecar) = match &backend.transport {
            wf_plugin::PluginIntegrationTransport::Endpoint { url } => {
                (Some(url.trim().to_string()), None)
            }
            wf_plugin::PluginIntegrationTransport::Subprocess { command, args } => {
                if !std::path::Path::new(command.as_str()).is_absolute() {
                    return Err(format!(
                        "integration backend '{}' must name an absolute binary, got '{command}'; the host never resolves plugin backend commands through PATH",
                        backend.name
                    ));
                }
                let port = pick_loopback_port().map_err(|e| {
                    format!(
                        "integration backend '{}' could not reserve a loopback port: {e}",
                        backend.name
                    )
                })?;
                let base_url = format!("http://127.0.0.1:{port}");
                let spec = SidecarSpec {
                    program: command.clone(),
                    args: args.clone(),
                    env: Vec::new(),
                    base_url: base_url.clone(),
                    startup_timeout_ms: backend.timeout_ms.max(1),
                    max_restarts: 0,
                    shutdown_grace_ms: 5_000,
                    temp_files: Vec::new(),
                    exclusive_lock: None,
                    log_tail_lines: 20,
                };
                let sidecar = start_sidecar(spec).await.map_err(|e| {
                    format!(
                        "integration backend '{}' failed to start '{command}': {e}",
                        backend.name
                    )
                })?;
                sidecar
                    .wait_ready(backend.timeout_ms.max(1))
                    .await
                    .map_err(|e| {
                        format!(
                            "integration backend '{}' did not become ready: {e}",
                            backend.name
                        )
                    })?;
                (Some(base_url), Some(sidecar))
            }
        };
        {
            let mut inner = lock(&self.inner)?;
            // A concurrent activation may have won the race while this
            // call started its process; keep the first record and drop the
            // duplicate process instead of leaking it.
            if let Some(supervised) = inner.get(&key) {
                drop(sidecar);
                return Ok(supervised.endpoint.clone());
            }
            inner.insert(
                key,
                SupervisedBackend {
                    backend: backend.clone(),
                    endpoint: endpoint.clone(),
                    sidecar,
                },
            );
            // Publish the new record set while still under the map guard so
            // the snapshot always matches the map it was computed from.
            self.statuses.replace(statuses_from(&inner));
        }
        Ok(endpoint)
    }

    /// Shut down every backend owned by one plugin. Records leave the map
    /// before their processes stop, so a concurrent ensure starts fresh
    /// instead of observing a half-torn-down entry.
    pub async fn shutdown_plugin(&self, plugin_id: &str) {
        let owned: Vec<SupervisedBackend> = {
            let mut inner = match self.inner.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            let keys: Vec<(String, String)> = inner
                .keys()
                .filter(|(owner, _)| owner == plugin_id)
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|key| inner.remove(&key))
                .collect()
        };
        for supervised in owned {
            if let Some(sidecar) = supervised.sidecar {
                sidecar.shutdown().await;
            }
        }
        // Mirror the removals into the shared snapshot; re-lock briefly to
        // publish the map as it stands after teardown, never across an await.
        if let Ok(inner) = self.inner.lock() {
            self.statuses.replace(statuses_from(&inner));
        }
    }

    /// Point-in-time status for diagnostics. Endpoint backends report
    /// configured; managed backends report the supervisor phase.
    pub fn snapshot(&self) -> Vec<PluginBackendStatus> {
        let inner = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        statuses_from(&inner)
    }
}

/// Status list computed from the current map. Endpoint backends report
/// configured; managed backends report the supervisor phase.
fn statuses_from(inner: &HashMap<(String, String), SupervisedBackend>) -> Vec<PluginBackendStatus> {
    inner
        .iter()
        .map(|((plugin_id, _), supervised)| {
            let transport = match &supervised.backend.transport {
                wf_plugin::PluginIntegrationTransport::Endpoint { .. } => "endpoint",
                wf_plugin::PluginIntegrationTransport::Subprocess { .. } => "subprocess",
            };
            let (running, detail) = match supervised.sidecar.as_ref() {
                Some(sidecar) => {
                    let status = sidecar.status();
                    (
                        status.phase == SidecarPhase::Ready,
                        status.last_error.clone(),
                    )
                }
                None => (supervised.endpoint.is_some(), None),
            };
            PluginBackendStatus {
                plugin_id: plugin_id.clone(),
                backend: supervised.backend.name.clone(),
                transport: transport.to_string(),
                endpoint: supervised.endpoint.clone(),
                managed: supervised.sidecar.is_some(),
                running,
                detail,
                tool_prefix: supervised.backend.effective_prefix(),
                timeout_ms: supervised.backend.timeout_ms,
                risk_level: supervised.backend.risk_level.clone(),
            }
        })
        .collect()
}

type SupervisedBackendMap = HashMap<(String, String), SupervisedBackend>;
type SupervisedBackendGuard<'a> = std::sync::MutexGuard<'a, SupervisedBackendMap>;

fn lock(cell: &Mutex<SupervisedBackendMap>) -> Result<SupervisedBackendGuard<'_>, String> {
    cell.lock().map_err(|_| {
        "integration supervisor lock is poisoned; refusing to proceed with a half-written map"
            .to_string()
    })
}

/// Host-owned handle threading policy plus supervision through the bridge.
#[derive(Clone)]
pub struct IntegrationHost {
    pub policy: IntegrationPolicy,
    pub supervisor: Arc<IntegrationSupervisor>,
}

impl Default for IntegrationHost {
    fn default() -> Self {
        Self {
            policy: IntegrationPolicy::default(),
            supervisor: Arc::new(IntegrationSupervisor::default()),
        }
    }
}

fn backends_of(manager: &ContributionManager, plugin_id: &str) -> Vec<PluginIntegrationBackend> {
    manager
        .all_integration_backends()
        .into_iter()
        .filter(|(_, owner)| owner == plugin_id)
        .filter_map(|(name, _)| manager.get_integration_backend(&name))
        .map(|backend| (*backend).clone())
        .collect()
}

fn validate_plugin_network(
    plugin_id: &str,
    plugin_registry: &PluginRegistry,
    manager: &ContributionManager,
) -> PluginResult<()> {
    let Some(info) = plugin_registry.get(plugin_id) else {
        return Ok(());
    };
    if info.manifest.plugin_type != Some(PluginType::Native) {
        let executors = manager
            .all_tool_types()
            .into_iter()
            .filter(|(_, owner)| owner == plugin_id)
            .count();
        if executors > 0 {
            return Err(PluginError::PermissionDenied {
                plugin_id: plugin_id.into(),
                reason:
                    "integration backend with guest executors requires the native plugin backend"
                        .into(),
            });
        }
    }
    if !info.permissions.contains(&PluginPermission::Integration) {
        return Err(PluginError::PermissionDenied {
            plugin_id: plugin_id.into(),
            reason: "integration backend requires the integration permission".into(),
        });
    }
    Ok(())
}

/// Default risk declared by one backend, mapped onto the known levels.
/// Unknown levels fail closed to the most restrictive execute level,
/// mirroring the host remote-tool path. `None` means the backend names
/// no default and paired tools keep their own risk.
fn default_risk_label(backend: &PluginIntegrationBackend) -> Option<&'static str> {
    let declared = backend.risk_level.as_deref()?;
    match declared.to_ascii_lowercase().as_str() {
        "read_only" | "readonly" => Some("read_only"),
        "write" => Some("write"),
        _ => Some("execute"),
    }
}

/// Validate one plugin's integration backends, admit them under host
/// policy, demand-start managed subprocesses, and check prefix consistency
/// with the plugin's own tool set.
pub(crate) async fn sync_integration(
    plugin_id: &str,
    manager: &ContributionManager,
    plugin_registry: &PluginRegistry,
    host: &IntegrationHost,
) -> PluginResult<()> {
    let backends = backends_of(manager, plugin_id);
    if backends.is_empty() {
        return Ok(());
    }
    validate_plugin_network(plugin_id, plugin_registry, manager)?;
    for backend in &backends {
        host.policy
            .admits(&backend.name)
            .map_err(|reason| PluginError::PermissionDenied {
                plugin_id: plugin_id.into(),
                reason,
            })?;
        host.supervisor
            .ensure_backend(plugin_id, backend)
            .await
            .map_err(PluginError::LoadFailed)?;
        let prefix = backend.effective_prefix();
        let owned: Vec<String> = manager
            .all_tools()
            .into_iter()
            .filter_map(|(id, owner)| (owner == plugin_id).then_some(id))
            .collect();
        let scoped = backend.scoped_tools(&owned);
        if scoped.is_empty() {
            tracing::warn!(
                plugin_id,
                backend = %backend.name,
                prefix = %prefix,
                "integration backend has no paired tools under its prefix; the catalogue may be discovered later"
            );
        } else {
            tracing::debug!(
                plugin_id,
                backend = %backend.name,
                tools = scoped.len(),
                "integration backend live and paired"
            );
        }
        for miss in backend.allowlist_misses(&owned) {
            tracing::warn!(
                plugin_id,
                backend = %backend.name,
                entry = %miss,
                "integration backend allowlist entry names no owned tool; the catalogue may be discovered later"
            );
        }
        for excluded in backend.out_of_scope_prefixed(&owned) {
            tracing::warn!(
                plugin_id,
                backend = %backend.name,
                tool = %excluded,
                "integration backend tool carries the prefix but is outside the allowlist"
            );
        }
        if let Some(declared) = backend.risk_level.as_deref() {
            match declared.to_ascii_lowercase().as_str() {
                "read_only" | "readonly" | "write" | "execute" => {
                    tracing::debug!(
                        plugin_id,
                        backend = %backend.name,
                        risk = %default_risk_label(backend).unwrap_or("execute"),
                        "integration backend default risk applies to paired tools without their own risk"
                    );
                }
                _ => {
                    tracing::warn!(
                        plugin_id,
                        backend = %backend.name,
                        risk = %declared,
                        "integration backend names an unknown risk level; failing closed to execute"
                    );
                }
            }
        }
    }
    Ok(())
}

/// Symmetric teardown: stop the plugin's supervised processes, then drop
/// the tool-facing records through the manager.
pub(crate) async fn unsync_integration(
    plugin_id: &str,
    manager: &ContributionManager,
    host: &IntegrationHost,
) {
    host.supervisor.shutdown_plugin(plugin_id).await;
    let count = manager
        .all_integration_backends()
        .into_iter()
        .filter(|(_, owner)| owner == plugin_id)
        .count();
    if count > 0 {
        tracing::debug!(
            plugin_id,
            backends = count,
            "plugin integration backends removed"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_plugin::{ContributionRegistrar, PluginIntegrationTransport};

    struct NoopPlugin {
        manifest: wf_plugin::PluginManifest,
    }

    #[async_trait::async_trait]
    impl wf_plugin::Plugin for NoopPlugin {
        fn manifest(&self) -> &wf_plugin::PluginManifest {
            &self.manifest
        }
    }

    fn backend(name: &str) -> PluginIntegrationBackend {
        PluginIntegrationBackend {
            name: name.into(),
            description: None,
            transport: PluginIntegrationTransport::Endpoint {
                url: "https://tools.example.com".into(),
            },
            tool_prefix: String::new(),
            allowed_tools: Vec::new(),
            timeout_ms: 5_000,
            risk_level: None,
        }
    }

    fn manager_with_backend(plugin_id: &str, tool_id: &str) -> ContributionManager {
        let manager = ContributionManager::new();
        manager.start_registration_with_permissions(plugin_id, vec![PluginPermission::Integration]);
        manager
            .as_registrar()
            .register_integration_backend(backend("jira"))
            .expect("register backend");
        manager
            .as_registrar()
            .register_tool(
                tool_id,
                wf_types::tool::Tool {
                    id: tool_id.into(),
                    name: tool_id.into(),
                    description: "paired tool".into(),
                    tool_type: wf_types::tool::ToolType::Stateless,
                    parameters: None,
                    metadata: None,
                    config: None,
                    enabled: None,
                    strict: None,
                    default_timeout_ms: None,
                },
            )
            .expect("register tool");
        manager
    }

    fn native_manifest() -> wf_plugin::PluginManifest {
        wf_plugin::PluginManifest {
            workspace_directories: Vec::new(),
            id: "p1".into(),
            version: "1.0.0".into(),
            name: None,
            description: None,
            plugin_type: Some(PluginType::Native),
            entry_point: "libp1.so".into(),
            versioned_entry_points: Default::default(),
            dependencies: Default::default(),
            optional_dependencies: Default::default(),
            contributions: Vec::new(),
            permissions: vec![PluginPermission::Integration],
            config_schema: None,
            config: None,
            hooks: None,
            llm_providers: Vec::new(),
            tools: Vec::new(),
            tool_descriptions: Vec::new(),
            cli_commands: Vec::new(),
            completion_sources: Vec::new(),
            setting_fields: Vec::new(),
            tool_summaries: Vec::new(),
            markdown_rules: Vec::new(),
            ui_slots: Vec::new(),
            integration_backends: Vec::new(),
            wasm: None,
            lua: None,
        }
    }

    fn registered(host_registry: &PluginRegistry) {
        host_registry
            .register(
                native_manifest(),
                std::sync::Arc::new(NoopPlugin {
                    manifest: native_manifest(),
                }),
            )
            .expect("register plugin");
    }

    #[tokio::test]
    async fn unknown_plugin_passes_through() {
        let manager = manager_with_backend("p1", "jira_issue");
        let plugins = PluginRegistry::new();
        sync_integration("p1", &manager, &plugins, &IntegrationHost::default())
            .await
            .expect("unknown plugin passes");
    }

    #[tokio::test]
    async fn native_plugin_with_prefixed_tools_syncs() {
        let manager = manager_with_backend("p1", "jira_issue");
        let plugins = PluginRegistry::new();
        registered(&plugins);
        sync_integration("p1", &manager, &plugins, &IntegrationHost::default())
            .await
            .expect("sync succeeds");
        unsync_integration("p1", &manager, &IntegrationHost::default()).await;
    }

    #[tokio::test]
    async fn backend_without_tools_only_warns() {
        let manager = manager_with_backend("p1", "unrelated_tool");
        let plugins = PluginRegistry::new();
        registered(&plugins);
        sync_integration("p1", &manager, &plugins, &IntegrationHost::default())
            .await
            .expect("missing tools warn only");
    }

    #[tokio::test]
    async fn missing_permission_fails_sync() {
        let manager = manager_with_backend("p1", "jira_issue");
        let plugins = PluginRegistry::new();
        let mut manifest = native_manifest();
        manifest.permissions = Vec::new();
        plugins
            .register(
                manifest.clone(),
                std::sync::Arc::new(NoopPlugin { manifest }),
            )
            .expect("register plugin");
        assert!(
            sync_integration("p1", &manager, &plugins, &IntegrationHost::default())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn guest_executors_require_the_native_backend() {
        let manager = ContributionManager::new();
        manager.start_registration_with_permissions("p1", vec![PluginPermission::Integration]);
        manager
            .as_registrar()
            .register_integration_backend(backend("jira"))
            .expect("register backend");
        struct NoopExecutor;
        #[async_trait::async_trait]
        impl wf_plugin::PluginToolExecutor for NoopExecutor {
            async fn execute(
                &self,
                _ctx: wf_plugin::PluginToolContext,
            ) -> wf_plugin::PluginResult<wf_plugin::PluginToolResult> {
                Ok(wf_plugin::PluginToolResult {
                    result: serde_json::Value::Null,
                })
            }
        }
        manager
            .as_registrar()
            .register_tool_type("jira_type", std::sync::Arc::new(NoopExecutor))
            .expect("register executor");
        let plugins = PluginRegistry::new();
        let mut manifest = native_manifest();
        manifest.plugin_type = Some(wf_plugin::PluginType::Lua);
        plugins
            .register(
                manifest.clone(),
                std::sync::Arc::new(NoopPlugin { manifest }),
            )
            .expect("register plugin");
        let error = sync_integration("p1", &manager, &plugins, &IntegrationHost::default())
            .await
            .expect_err("lua executor rejected");
        assert!(error.to_string().contains("native"));
    }

    #[tokio::test]
    async fn disabled_policy_refuses_sync() {
        let manager = manager_with_backend("p1", "jira_issue");
        let plugins = PluginRegistry::new();
        registered(&plugins);
        let host = IntegrationHost {
            policy: IntegrationPolicy {
                enabled: false,
                allow: Vec::new(),
            },
            supervisor: Arc::new(IntegrationSupervisor::default()),
        };
        assert!(sync_integration("p1", &manager, &plugins, &host)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn allowlist_outsider_is_refused() {
        let manager = manager_with_backend("p1", "jira_issue");
        let plugins = PluginRegistry::new();
        registered(&plugins);
        let host = IntegrationHost {
            policy: IntegrationPolicy {
                enabled: true,
                allow: vec!["other".to_string()],
            },
            supervisor: Arc::new(IntegrationSupervisor::default()),
        };
        let error = sync_integration("p1", &manager, &plugins, &host)
            .await
            .expect_err("outsider refused");
        assert!(error.to_string().contains("allowlist"));
    }

    #[tokio::test]
    async fn relative_subprocess_commands_fail_closed() {
        let supervisor = IntegrationSupervisor::default();
        let mut backend = backend("jira");
        backend.transport = PluginIntegrationTransport::Subprocess {
            command: "relative-bridge".to_string(),
            args: Vec::new(),
        };
        let error = supervisor
            .ensure_backend("p1", &backend)
            .await
            .expect_err("relative command refused");
        assert!(error.contains("absolute"));
        assert!(supervisor.snapshot().is_empty());
    }

    #[tokio::test]
    async fn missing_absolute_binary_leaves_no_record() {
        let supervisor = IntegrationSupervisor::default();
        let mut backend = backend("jira");
        backend.transport = PluginIntegrationTransport::Subprocess {
            command: "/nonexistent/wf-integration-backend-for-test".to_string(),
            args: Vec::new(),
        };
        assert!(supervisor.ensure_backend("p1", &backend).await.is_err());
        assert!(supervisor.snapshot().is_empty());
        supervisor.shutdown_plugin("p1").await;
    }

    #[tokio::test]
    async fn endpoint_backends_record_without_probing() {
        let supervisor = IntegrationSupervisor::default();
        let endpoint = supervisor
            .ensure_backend("p1", &backend("jira"))
            .await
            .expect("endpoint records");
        assert_eq!(endpoint.as_deref(), Some("https://tools.example.com"));
        // Re-ensuring returns the stored endpoint without extra work.
        let again = supervisor
            .ensure_backend("p1", &backend("jira"))
            .await
            .expect("re-ensure returns stored endpoint");
        assert_eq!(again, endpoint);
        let snapshot = supervisor.snapshot();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].backend, "jira");
        assert!(!snapshot[0].managed);
        assert!(snapshot[0].running);
        supervisor.shutdown_plugin("p1").await;
        assert!(supervisor.snapshot().is_empty());
    }

    #[test]
    fn policy_admits_open_by_default() {
        let policy = IntegrationPolicy::default();
        assert!(policy.admits("anything").is_ok());
        let closed = IntegrationPolicy {
            enabled: false,
            allow: Vec::new(),
        };
        assert!(closed.admits("anything").is_err());
        let scoped = IntegrationPolicy {
            enabled: true,
            allow: vec!["jira".to_string()],
        };
        assert!(scoped.admits("jira").is_ok());
        assert!(scoped.admits("confluence").is_err());
    }

    #[test]
    fn default_risk_maps_known_levels_and_fails_closed() {
        let mut known = backend("jira");
        known.risk_level = Some("read_only".into());
        assert_eq!(super::default_risk_label(&known), Some("read_only"));
        known.risk_level = Some("write".into());
        assert_eq!(super::default_risk_label(&known), Some("write"));
        let mut unknown = backend("jira");
        unknown.risk_level = Some("mcp".into());
        assert_eq!(super::default_risk_label(&unknown), Some("execute"));
        assert_eq!(super::default_risk_label(&backend("jira")), None);
    }

    #[tokio::test]
    async fn snapshot_carries_backend_facts() {
        let supervisor = IntegrationSupervisor::default();
        let mut declared = backend("jira");
        declared.tool_prefix = "tickets_".into();
        declared.timeout_ms = 7_000;
        declared.risk_level = Some("read_only".into());
        supervisor
            .ensure_backend("p1", &declared)
            .await
            .expect("endpoint records");
        let snapshot = supervisor.snapshot();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].tool_prefix, "tickets_");
        assert_eq!(snapshot[0].timeout_ms, 7_000);
        assert_eq!(snapshot[0].risk_level.as_deref(), Some("read_only"));
        supervisor.shutdown_plugin("p1").await;
    }

    #[tokio::test]
    async fn shared_statuses_mirror_activation_and_teardown() {
        let shared = SharedPluginBackendStatuses::default();
        let supervisor = IntegrationSupervisor::new(shared.clone());
        assert!(shared.read().is_empty());
        supervisor
            .ensure_backend("p1", &backend("jira"))
            .await
            .expect("endpoint records");
        let statuses = shared.read();
        assert_eq!(statuses.len(), 1);
        assert_eq!(statuses[0].backend, "jira");
        assert!(statuses[0].running);
        supervisor.shutdown_plugin("p1").await;
        assert!(shared.read().is_empty(), "teardown must clear the snapshot");
    }
}
