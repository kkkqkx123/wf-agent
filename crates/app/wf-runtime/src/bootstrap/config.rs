use std::sync::Arc;

use tracing::warn;

use wf_config::file_layer::{load_user_file_layer, FileLayerConfig, UserFileLayerLoad};
use wf_config::orchestrator::{ConfigDefaults, ConfigOrchestratorBuilder, ConfigOverrides};
use wf_types::config::file_checkpoint::FileCheckpointConfig;
use wf_types::config::keyword::KeywordIndexConfig;
use wf_types::config::limits::LimitsConfig;
use wf_types::config::metrics::MetricsConfig;
use wf_types::config::presets::PresetsConfig;
use wf_types::config::retention::RetentionConfig;
use wf_types::config::storage::StorageConfig;
use wf_types::config::tool_approval::ToolApprovalConfig;
use wf_types::llm::LlmProfile;
use wf_types::llm::LlmProviderDefinition;
use wf_types::skill::SkillConfig;

use crate::error::{RuntimeError, RuntimeResult};
use crate::logger::{LogConfig, LogFormat, LogLevel};
use crate::mode::{ExecutionMode, ModeInfo};

#[derive(Debug, Clone)]
pub struct CustomResourceSource {
    pub preset: wf_resource::CustomResourcesPresetConfig,
    pub base_dir: std::path::PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct ResourceConfig {
    pub options: wf_resource::registry::RegisterOptions,
    pub custom_source: Option<CustomResourceSource>,
}

impl ResourceConfig {
    pub fn apply_custom_source(&mut self) {
        let Some(source) = self.custom_source.clone() else {
            return;
        };
        let resources = wf_resource::load_custom_resources(&source.preset, &source.base_dir);
        let level = source.preset.validation_level.unwrap_or_default();
        self.options = std::mem::take(&mut self.options).with_custom_resources(resources, level);
    }
}

/// Translate a `resources.toml` domain into the runtime's custom resource
/// source. Returns `None` when the switch is off or no resource file is
/// declared, leaving `ResourceConfig.custom_source` untouched.
pub(crate) fn custom_resource_source_from_config(
    resources: &wf_config::processor::resources::ResourcesConfig,
    project_root: Option<&std::path::Path>,
    settings_dir: Option<&std::path::Path>,
) -> Option<CustomResourceSource> {
    if !resources.is_enabled() || !resources.has_any_source() {
        return None;
    }
    let anchor = project_root
        .or(settings_dir)
        .map(std::path::Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())?;
    let base_dir = match resources
        .base_dir
        .as_deref()
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
    {
        Some(dir) => {
            let dir = std::path::Path::new(dir);
            if dir.is_absolute() {
                dir.to_path_buf()
            } else {
                anchor.join(dir)
            }
        }
        None => anchor,
    };
    let validation_level = resources.validation_level.map(|level| match level {
        wf_config::processor::resources::CustomResourcesValidationLevel::Strict => {
            wf_resource::CustomValidationLevel::Strict
        }
        wf_config::processor::resources::CustomResourcesValidationLevel::Lenient => {
            wf_resource::CustomValidationLevel::Lenient
        }
    });
    Some(CustomResourceSource {
        preset: wf_resource::CustomResourcesPresetConfig {
            enabled: resources.enabled,
            tools_path: resources.tools_path.clone(),
            triggers_path: resources.triggers_path.clone(),
            prompts_path: resources.prompts_path.clone(),
            workflows_path: resources.workflows_path.clone(),
            agent_templates_path: resources.agent_templates_path.clone(),
            node_templates_path: resources.node_templates_path.clone(),
            fragments_path: resources.fragments_path.clone(),
            tool_descriptions_path: resources.tool_descriptions_path.clone(),
            validation_level,
        },
        base_dir,
    })
}

/// MCP settings sources used at bootstrap. When both are provided, settings
/// are merged with the priority chain:
/// `.wf/mcp.json` > global `mcp-settings.json`.
#[derive(Debug, Clone, Default)]
pub struct McpRuntimeConfig {
    /// Global settings directory (contains `mcp-settings.json`).
    pub settings_dir: Option<std::path::PathBuf>,
    /// Project root (contains `.wf/mcp.json`).
    pub project_root: Option<std::path::PathBuf>,
}

/// ACP external-agent settings sources used at bootstrap. When both are
/// provided, settings are merged with the priority chain:
/// `.wf/acp.json` > global `acp-settings.json`.
#[derive(Debug, Clone, Default)]
pub struct AcpRuntimeConfig {
    /// Global settings directory (contains `acp-settings.json`).
    pub settings_dir: Option<std::path::PathBuf>,
    /// Project root (contains `.wf/acp.json`).
    pub project_root: Option<std::path::PathBuf>,
}

/// LSP settings source used at bootstrap. Only the global settings
/// directory is bootstrap-time state; project layers (`.wf/lsp.json`)
/// are merged per session by the LSP manager.
#[derive(Debug, Clone, Default)]
pub struct LspRuntimeConfig {
    /// Global settings directory (contains `lsp-settings.json`).
    pub settings_dir: Option<std::path::PathBuf>,
    /// Idle horizon for the periodic session reaper, in seconds.
    /// `None` uses the default (15 minutes); `Some(0)` disables
    /// reaping entirely. Per-server entries may refine this.
    pub idle_timeout_secs: Option<u64>,
    /// Global cap on live pooled language-server sessions.
    /// `None` uses the default budget; `Some(0)` is unlimited.
    pub max_sessions: Option<usize>,
}

/// Runtime LiteLLM catalog refresh settings (disabled by default, no
/// persistence).
///
/// The catalog snapshot starts empty and stays empty until a refresh
/// succeeds, so with no refresh configured every catalog query simply
/// misses and explicit profile configuration carries the day. Enabling
/// `startup_refresh` fetches once before profiles register, so the
/// registration-time metadata backfill sees the snapshot; a failed fetch
/// warns and keeps bootstrap running in degraded mode.
/// `refresh_interval_secs` additionally re-fetches on a period using the
/// trim set currently announced by the service. The explicit catalog
/// refresh API is available regardless of these switches. The table itself
/// is never persisted: results live in the in-memory snapshot only.
#[derive(Debug, Clone, Default)]
pub struct CatalogRefreshConfig {
    /// Catalog source URL. `None` falls back to the
    /// `WF_LITELLM_CATALOG_URL` environment variable, then to the
    /// upstream LiteLLM default.
    pub source_url: Option<String>,
    /// Fetch once during bootstrap before profiles register.
    pub startup_refresh: bool,
    /// Periodically re-fetch every this many seconds; `None` disables
    /// the periodic task.
    pub refresh_interval_secs: Option<u64>,
    /// Per-fetch timeout in seconds; `None` uses the catalog default.
    pub timeout_secs: Option<u64>,
    /// Maximum accepted catalog response size in bytes; `None` uses the
    /// catalog default.
    pub max_response_bytes: Option<usize>,
    /// Optional proxy route for catalog fetches, in the shared proxy URL
    /// form. `None` keeps the HTTP stack default (environment proxies).
    pub proxy: Option<String>,
}

impl CatalogRefreshConfig {
    /// Whether any automatic refresh should run. `false` keeps the
    /// snapshot empty until the explicit refresh API is called.
    pub fn is_enabled(&self) -> bool {
        self.startup_refresh || self.refresh_interval_secs.is_some_and(|secs| secs > 0)
    }

    /// Resolve the effective catalog configuration: explicit values win,
    /// the environment supplies the source URL next, and catalog defaults
    /// fill the rest.
    pub fn to_catalog_config(&self) -> wf_llm_catalog::CatalogConfig {
        let mut config = wf_llm_catalog::CatalogConfig::default();
        let env_url = std::env::var("WF_LITELLM_CATALOG_URL")
            .ok()
            .filter(|value| !value.trim().is_empty());
        if let Some(url) = self
            .source_url
            .clone()
            .filter(|v| !v.trim().is_empty())
            .or(env_url)
        {
            config.source_url = url;
        }
        if let Some(secs) = self.timeout_secs.filter(|secs| *secs > 0) {
            config.timeout = std::time::Duration::from_secs(secs);
        }
        if let Some(bytes) = self.max_response_bytes.filter(|bytes| *bytes > 0) {
            config.max_response_bytes = bytes;
        }
        if let Some(proxy) = self.proxy.clone().filter(|v| !v.trim().is_empty()) {
            config.proxy = Some(proxy);
        }
        config
    }
}

#[derive(Debug, Clone, Default)]
pub struct LlmConfig {
    pub profiles: Vec<LlmProfile>,
    pub provider_definitions: Vec<LlmProviderDefinition>,
    /// Declarative authentication: credential store location plus the
    /// provider auth surfaces. Empty keeps the static-key behavior.
    pub auth: wf_types::config::llm_auth::AuthConfig,
    /// Opt-in online catalog refresh. `None` (default) disables it.
    pub catalog_refresh: Option<CatalogRefreshConfig>,
    /// Explicit default profile id for empty/sentinel model selections.
    /// `None` derives the default at registration: a literal `default`
    /// profile when present, otherwise the first configured profile.
    pub default_profile_id: Option<String>,
}

/// File-layer infrastructure config sources resolved through the
/// `ConfigOrchestrator` at bootstrap. Passed separately from `RuntimeConfig`
/// (see `Runtime::bootstrap_with_source`): the file layer fills the runtime
/// only where programmatic values are absent; `SdkOptions`-style overrides
/// stay the highest priority.
#[derive(Debug, Clone, Default)]
pub struct InfraSourceConfig {
    /// Project root carrying the `.wf/` project layer. Shared deployment
    /// defaults are not read from here; production values arrive through
    /// the settings layer, the project layer, or an explicit managed
    /// directory (see `deploy/README.md`).
    pub project_root: Option<std::path::PathBuf>,
    /// Global settings directory (contains `mcp-settings.json`,
    /// `skill-settings.json`).
    pub settings_dir: Option<std::path::PathBuf>,
    /// Opt into ambient workstation state (XDG config home, `~/.wf`, the
    /// in-repository demo directory). Workstation CLIs enable this;
    /// services keep the default (`false`) so process environment can
    /// never inject configuration and tenants stay isolated.
    pub allow_ambient: bool,
    /// Runtime environment used to select environment-optimized defaults when
    /// an infrastructure config file is missing/unparseable. `None` keeps the
    /// orchestrator default (`Development`).
    pub runtime_env: Option<wf_config::processor::infrastructure::RuntimeEnvironment>,
    /// Strict environment placeholders: when true, an unresolved `${VAR}`
    /// in LLM file families fails bootstrap instead of staying verbatim.
    /// Defaults to false to keep existing lenient behavior.
    pub strict_env: bool,
    /// Programmatic overrides applied on top of the file layer.
    pub overrides: ConfigOverrides,
}

#[derive(Debug, Clone, Default)]
pub struct RuntimeConfig {
    pub storage: StorageConfig,
    pub log_config: LogConfig,
    pub mode_override: Option<ExecutionMode>,
    pub resource: ResourceConfig,
    pub skills: SkillConfig,
    pub mcp: McpRuntimeConfig,
    pub acp: AcpRuntimeConfig,
    pub lsp: LspRuntimeConfig,
    pub metrics: Option<MetricsConfig>,
    pub llm: LlmConfig,
    /// Shell tool configuration; when `output_event_enabled` is set, shell
    /// session/output events are bridged to the runtime `EventBus`.
    pub shell: wf_shell::config::ShellToolConfig,
    /// Global sandbox configuration (profiles + routing rules). Compiled and
    /// validated at bootstrap (fail-fast); the resulting shared runtime is
    /// exposed via [`crate::Runtime::sandbox_runtime`] and injected into every
    /// script handler. `None` uses the sandbox defaults.
    pub sandbox: Option<wf_types::script::sandbox::SandboxGlobalConfig>,
    /// Runtime presets (context compression / predefined tools / prompts).
    pub presets: PresetsConfig,
    /// Tool-specific configuration sections (read_file / glob / list_files
    /// and raw pass-through sections).
    pub tools: wf_config::orchestrator::ToolConfigs,
    /// File checkpoint configuration resolved by the orchestrator. Explicit
    /// programmatic values enter through `ConfigOverrides`.
    pub file_checkpoint: Option<FileCheckpointConfig>,
    /// User repository Git configuration. This domain has no file source yet,
    /// so `None` leaves it unset and bootstrap installs a disabled default.
    pub user_git: Option<wf_types::config::user_git::UserGitConfig>,
    /// Host default tool approval configuration. The type-level default is
    /// disabled (library contract: auto-approve); hosts enable it in their
    /// infrastructure config as a product decision.
    pub tool_approval: ToolApprovalConfig,
    /// System prompt adoption at task boundaries. The default keeps
    /// the historical auto-apply behavior; hosts opt into snapshot or
    /// ask semantics as a product decision.
    pub prompt_update: wf_types::config::prompt_update::PromptUpdateConfig,
    /// Resource limits (agent/workflow) resolved from the infrastructure
    /// file layer via `bootstrap_with_source`; defaults otherwise.
    pub limits: LimitsConfig,
    /// Host upper bounds for persistent directory policies declared by plugins.
    pub workspace_directories:
        wf_types::config::workspace_directories::WorkspaceDirectoryHostConfig,
    /// Server-owned retention policy resolved by the orchestrator. Explicit
    /// programmatic values enter through `ConfigOverrides`.
    pub retention: Option<RetentionConfig>,
    /// Keyword index configuration. Enabled by default; the database path
    /// derives from the storage configuration unless set explicitly.
    /// Environment overrides apply at open time (see `wf_api::rag`).
    pub keyword: KeywordIndexConfig,
    /// Vector backend placement. Memory by default; simvec and Qdrant are
    /// explicit opt-ins resolved in `wf_api::rag`.
    pub vector: wf_types::config::vector::VectorIndexConfig,
    /// Embedding provider used by every RAG surface. Disabled unless a host
    /// supplies an endpoint and model.
    pub embedding: wf_types::config::vector::RagEmbeddingConfig,
    /// Optional RAG enhancements. Master switch and every sub-capability
    /// default to disabled; the runtime does not construct a service until
    /// a host supplies concrete retrieval and fetch handles.
    pub rag: wf_types::config::rag::RagCapabilitiesConfig,
    /// Fixed Tokio worker count. `None` keeps the runtime's core-derived
    /// default; embedded hosts pin a small value.
    pub worker_threads: Option<usize>,
    /// Capacity of the shared execution event bus.
    pub event_bus_capacity: Option<usize>,
    /// Per-store entity cache capacity for durable storage backends.
    pub entity_cache_capacity: Option<u64>,
    /// Per-store entity cache TTL in seconds.
    pub entity_cache_ttl_secs: Option<u64>,
    #[cfg(feature = "plugins")]
    pub plugins: PluginConfig,
}

#[cfg(feature = "plugins")]
#[derive(Debug, Clone)]
pub struct PluginConfig {
    /// Product default stays enabled for out-of-box use; the engine
    /// library default stays closed so embedding hosts opt in explicitly.
    pub enabled: bool,
    pub paths: Vec<std::path::PathBuf>,
    pub auto_activate: bool,
    pub guard_timeout_ms: u64,
    pub lua_enabled: bool,
    pub native_enabled: bool,
    pub wasm_enabled: bool,
    pub allow_list: Vec<String>,
    pub block_list: Vec<String>,
    pub override_policy: wf_plugin::OverridePolicy,
    pub required_permissions_blocklist: Vec<wf_plugin::PluginPermission>,
    pub config: std::collections::HashMap<String, serde_json::Value>,
    pub lua_defaults: Option<wf_plugin::LuaConfig>,
    pub wasm_defaults: Option<wf_plugin::WasmConfig>,
    pub signing: wf_plugin::signing::TrustedKeys,
    /// Master switch for plugin integration backends. Refusing here fails
    /// activation loudly; the per-plugin `integration` permission still
    /// applies on top.
    pub integration_enabled: bool,
    /// Backend allowlist matched against the backend name. Empty admits
    /// all; a non-empty list refuses every backend outside it.
    pub integration_allowlist: Vec<String>,
}

#[cfg(feature = "plugins")]
impl Default for PluginConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            paths: wf_plugin::engine::config::default_plugin_scan_paths(),
            auto_activate: true,
            guard_timeout_ms: 10000,
            lua_enabled: true,
            native_enabled: false,
            wasm_enabled: true,
            allow_list: Vec::new(),
            block_list: Vec::new(),
            override_policy: wf_plugin::OverridePolicy::default(),
            required_permissions_blocklist: Vec::new(),
            config: std::collections::HashMap::new(),
            lua_defaults: None,
            wasm_defaults: None,
            signing: wf_plugin::signing::TrustedKeys::default(),
            integration_enabled: true,
            integration_allowlist: Vec::new(),
        }
    }
}

/// Map `tools.toml [shell]` onto `ShellToolConfig`: file values only fill
/// programmatic defaults (programmatic wins). Precedence downstream stays
/// `ShellToolConfig > sandbox profile > built-in` via `CommandPolicy`.
fn apply_shell_tool_config(
    shell: &mut wf_shell::config::ShellToolConfig,
    file: Option<&wf_config::processor::tools::ShellToolConfig>,
) {
    let Some(file) = file else { return };
    if let Some(dir) = file.workspace_dir.as_deref() {
        if shell.workspace_dir.is_none() {
            shell.workspace_dir = Some(std::path::PathBuf::from(dir));
        }
    }
    if let Some(timeout) = file.max_timeout_ms {
        if shell.max_timeout_ms == wf_shell::config::DEFAULT_MAX_TIMEOUT_MS {
            shell.max_timeout_ms = timeout;
        }
    }
    if let Some(allowed) = file.allowed_commands.clone() {
        if shell.allowed_commands
            == wf_shell::config::DEFAULT_ALLOWED_COMMANDS
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
        {
            shell.allowed_commands = allowed;
        }
    }
    if shell.denied_commands.is_none() {
        shell.denied_commands = file.denied_commands.clone();
    }
    if shell.read_commands.is_none() {
        shell.read_commands = file.read_commands.clone();
    }
    if shell.write_commands.is_none() {
        shell.write_commands = file.write_commands.clone();
    }
    if !shell.manual_gate_enabled {
        shell.manual_gate_enabled = file.manual_gate_enabled.unwrap_or(false);
    }
}

/// Load the host dotfile layer once, before logging is installed. The caller
/// emits the returned warnings after installation so configuration diagnostics
/// are not dropped.
pub fn load_infra_file_layer(infra: &InfraSourceConfig) -> UserFileLayerLoad {
    let global = infra.settings_dir.clone().or_else(|| {
        if infra.allow_ambient {
            wf_config::file_layer::user_config_dir()
        } else {
            None
        }
    });
    load_user_file_layer(global, infra.project_root.as_deref())
}

/// Select the higher-priority log override. An empty environment value means
/// unset so EnvironmentFile templates can leave the key blank.
pub(super) fn select_log_override(
    env_value: Option<String>,
    file_value: Option<String>,
) -> Option<String> {
    env_value.filter(|value| !value.is_empty()).or(file_value)
}

/// Resolve the final log configuration. Dotfile values fill only fields that
/// the caller left unset; the environment outranks the file layer, and mode
/// constraints apply last.
pub fn resolve_log_config(
    mut config: RuntimeConfig,
    file_layer: Option<&FileLayerConfig>,
    mode_info: &ModeInfo,
) -> RuntimeResult<RuntimeConfig> {
    if config.log_config.level.is_none() {
        let raw = select_log_override(
            std::env::var("WF_LOG_LEVEL").ok(),
            file_layer.and_then(|layer| layer.log_level.clone()),
        );
        if let Some(raw) = raw {
            config.log_config.level = Some(LogLevel::parse(&raw)?);
        }
    }
    if config.log_config.format.is_none() {
        let raw = select_log_override(
            std::env::var("WF_LOG_FORMAT").ok(),
            file_layer.and_then(|layer| layer.log_format.clone()),
        );
        if let Some(raw) = raw {
            config.log_config.format = Some(LogFormat::parse(&raw)?);
        }
    }
    config.log_config = adjust_log_config(config.log_config, mode_info);
    Ok(config)
}

pub async fn resolve_infra_config(
    mut config: RuntimeConfig,
    infra: &InfraSourceConfig,
    file_layer: FileLayerConfig,
    config_metrics: Option<&Arc<wf_metrics::ConfigMetricsCollector>>,
) -> RuntimeResult<RuntimeConfig> {
    let project_root = infra.project_root.as_deref();

    // Volatile `.wf` subdirectories (meta/tmp with internal ignores) are
    // ensured before any layer reads the project: only files inside
    // `.wf/{meta,tmp}` are created, the outer workspace `.gitignore` is
    // never touched. Best effort: a failure warns and bootstrap continues.
    if let Some(root) = project_root {
        if let Err(e) = wf_config::layout::ensure_project_wf_volatile_dirs(root) {
            warn!(error = %e, "failed to ensure volatile .wf directories; continuing");
        }
    }

    // The user/project dotfile layer was loaded before logging was installed.
    // Its infrastructure knobs enter the orchestrator as domain defaults so
    // fixed files, environment overrides and programmatic overrides keep
    // their higher priority inside one resolution chain.
    let defaults = ConfigDefaults {
        storage: file_layer.storage.clone(),
        tool_approval: file_layer.tool_approval.clone(),
        prompt_update: file_layer.prompt_update.clone(),
        ..Default::default()
    };

    let mut builder = ConfigOrchestratorBuilder::new(project_root).runtime_env(
        infra
            .runtime_env
            .unwrap_or(wf_config::processor::infrastructure::RuntimeEnvironment::Development),
    );
    if let Some(settings_dir) = &infra.settings_dir {
        builder = builder.settings_dir(settings_dir.clone());
    }
    if let Some(metrics) = config_metrics {
        builder = builder.with_config_metrics(metrics.clone());
    }
    let assembled = builder
        .defaults(defaults)
        .build()
        .assemble(Some(infra.overrides.clone()))
        .map_err(|e| {
            crate::error::RuntimeError::Config(format!(
                "Infrastructure config resolution failed: {e}"
            ))
        })?;

    // The orchestrator is the single resolution point for infrastructure
    // domains. Caller-provided explicit values arrive as `ConfigOverrides`;
    // RuntimeConfig only receives the final assembled result.
    config.storage = assembled.storage;
    config.metrics = Some(assembled.metrics);
    config.file_checkpoint = Some(assembled.file_checkpoint);
    config.sandbox = assembled.sandbox;
    config.presets = assembled.presets;
    config.tools = assembled.tools;
    apply_shell_tool_config(&mut config.shell, config.tools.shell.as_ref());
    config.tool_approval = assembled.tool_approval;
    // Prompt update differs from tool approval here: a programmatic
    // RuntimeConfig value (any field set) wins over the file layer,
    // while an untouched default is filled from the assembled domain
    // (which already carries dotfile defaults, the fixed
    // prompt-update.toml, and SdkOptions overrides).
    if config.prompt_update == wf_types::config::prompt_update::PromptUpdateConfig::default() {
        config.prompt_update = assembled.prompt_update;
    }
    // User git has no dedicated infrastructure domain file yet; the
    // programmatic value wins when present, otherwise a disabled default
    // keeps the domain off until the host configures a repo root.
    if config.user_git.is_none() {
        config.user_git = Some(wf_types::config::user_git::UserGitConfig::default());
    }
    config.limits = assembled.limits;
    config.retention = Some(assembled.retention);

    // Custom resource source declared by resources.toml. Programmatic
    // `ResourceConfig.custom_source` wins when the host already supplied one.
    if config.resource.custom_source.is_none() {
        if let Some(resources) = assembled.resources.as_ref() {
            config.resource.custom_source = custom_resource_source_from_config(
                resources,
                project_root,
                infra.settings_dir.as_deref(),
            );
        }
    }

    // Skill settings chain (global -> project). Lenient:
    // a missing/invalid skill config falls back to the defaults. Without a
    // global settings dir the chain runs project-only.
    if config.skills == wf_types::skill::SkillConfig::default() {
        match wf_config::skill::load_and_merge_skill_config(
            infra.settings_dir.as_deref(),
            project_root,
        ) {
            Ok(skills) => config.skills = skills,
            Err(e) => warn!(error = %e, "failed to load skill settings chain; keeping defaults"),
        }
    }

    // MCP settings chain sources are inherited when not set explicitly.
    if config.mcp.settings_dir.is_none() {
        config.mcp.settings_dir = infra.settings_dir.clone();
    }
    if config.mcp.project_root.is_none() {
        config.mcp.project_root = infra.project_root.clone();
    }

    // ACP settings chain sources are inherited when not set explicitly.
    if config.acp.settings_dir.is_none() {
        config.acp.settings_dir = infra.settings_dir.clone();
    }
    if config.acp.project_root.is_none() {
        config.acp.project_root = infra.project_root.clone();
    }

    // LSP settings dir is inherited when not set explicitly.
    if config.lsp.settings_dir.is_none() {
        config.lsp.settings_dir = infra.settings_dir.clone();
    }

    // LLM file families merge with programmatic values by id. Explicit host
    // records win on duplicate ids; file records fill the rest. Ambient
    // home-directory sources join only when the caller opts in.
    let has_llm_sources = project_root.is_some() || infra.settings_dir.is_some();
    if has_llm_sources {
        let file_auth = wf_config::llm_auth::load_llm_auth_config(
            project_root,
            infra.settings_dir.as_deref(),
            infra.allow_ambient,
        )
        .map_err(|e| RuntimeError::Config(format!("Invalid llm-auth config: {e}")))?;
        config.llm.auth = wf_config::llm_auth::merge_auth_configs(
            file_auth,
            std::mem::take(&mut config.llm.auth),
        );

        let file_profiles = wf_config::llm::load_llm_profiles_config(
            project_root,
            infra.settings_dir.as_deref(),
            infra.allow_ambient,
            infra.strict_env,
        )
        .map_err(|e| RuntimeError::Config(format!("Invalid llm-profiles config: {e}")))?;
        config.llm.profiles = wf_config::llm::merge_llm_profiles(
            std::mem::take(&mut config.llm.profiles),
            file_profiles,
        );

        let file_definitions = wf_config::llm::load_llm_provider_definitions_config(
            project_root,
            infra.settings_dir.as_deref(),
            infra.allow_ambient,
            infra.strict_env,
        )
        .map_err(|e| RuntimeError::Config(format!("Invalid llm-providers config: {e}")))?;
        config.llm.provider_definitions = wf_config::llm::merge_llm_provider_definitions(
            std::mem::take(&mut config.llm.provider_definitions),
            file_definitions,
        );
    }
    // Credential store placement: with ambient disabled the store resolves
    // under the project root, or under the settings directory when no project
    // root is declared, so tenants never share the daemon home directory.
    // Workstation CLIs keep the home-directory default by leaving ambient
    // enabled. An explicitly configured store path always wins.
    if !infra.allow_ambient && config.llm.auth.store_path.is_none() {
        let store_dir = project_root
            .map(|root| root.join(wf_config::layout::PROJECT_WF_DIR))
            .or_else(|| infra.settings_dir.clone());
        if let Some(dir) = store_dir {
            config.llm.auth.store_path = Some(dir.join("auth.json").to_string_lossy().into_owned());
        }
    }

    Ok(config)
}

pub fn adjust_log_config(mut config: LogConfig, mode_info: &ModeInfo) -> LogConfig {
    if mode_info.is_json_mode() && config.format.is_none() {
        config.format = Some(crate::logger::LogFormat::Json);
    }

    if mode_info.is_silent_mode() {
        config.level = Some(crate::logger::LogLevel::Off);
    }

    config
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_refresh_is_disabled_by_default() {
        assert!(LlmConfig::default().catalog_refresh.is_none());
        assert!(!CatalogRefreshConfig::default().is_enabled());
        assert!(!CatalogRefreshConfig {
            startup_refresh: false,
            refresh_interval_secs: Some(0),
            timeout_secs: Some(5),
            ..Default::default()
        }
        .is_enabled());
        assert!(CatalogRefreshConfig {
            startup_refresh: true,
            ..Default::default()
        }
        .is_enabled());
        assert!(CatalogRefreshConfig {
            refresh_interval_secs: Some(3600),
            ..Default::default()
        }
        .is_enabled());
    }

    #[test]
    fn catalog_config_resolution_prefers_explicit_values() {
        let base = CatalogRefreshConfig::default().to_catalog_config();
        assert_eq!(base.source_url, wf_llm_catalog::DEFAULT_LITELLM_CATALOG_URL);
        let explicit = CatalogRefreshConfig {
            source_url: Some("https://mirror.example.test/catalog.json".to_string()),
            timeout_secs: Some(9),
            max_response_bytes: Some(1024),
            proxy: Some("http://proxy.example.test:8080".to_string()),
            ..Default::default()
        }
        .to_catalog_config();
        assert_eq!(
            explicit.source_url,
            "https://mirror.example.test/catalog.json"
        );
        assert_eq!(explicit.timeout, std::time::Duration::from_secs(9));
        assert_eq!(explicit.max_response_bytes, 1024);
        assert_eq!(
            explicit.proxy.as_deref(),
            Some("http://proxy.example.test:8080")
        );
    }
}
