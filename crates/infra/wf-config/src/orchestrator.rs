//! Configuration assembly orchestrator.
//!
//! Provides a single entry point for loading infrastructure configs from
//! the fixed domain filenames, applying env var
//! overrides, and producing a fully assembled configuration. Missing files
//! fall back to code defaults; overrides and environment win over files.

use std::path::{Path, PathBuf};

use crate::env::{apply_env_overrides, EnvValue};
use crate::error::{ConfigError, ConfigResult};
use crate::layered;
use crate::orchestrator_loader::{display_paths, load_merged_domain_config_with_metrics};
use crate::processor::file_checkpoint::{
    merge_file_checkpoint_with_defaults, validate_file_checkpoint_config,
};
use crate::processor::infrastructure::{
    get_metrics_environment_defaults, get_storage_environment_defaults,
    merge_metrics_with_defaults, merge_storage_with_defaults, RuntimeEnvironment,
};
use crate::processor::limits::{merge_limits_with_defaults, validate_limits_config};
use crate::processor::network::{transform_network_config, NetworkConfig};
use crate::processor::presets::{get_presets_environment_defaults, transform_presets_config};
use crate::processor::resources::{validate_resources_config, ResourcesConfig};
use crate::processor::retention::{merge_retention_with_defaults, validate_retention_config};
use crate::processor::sandbox_global::{merge_sandbox_global_config, validate_sandbox_global};
use crate::processor::tools::{
    transform_browser_config, transform_code_context_config, transform_computer_config,
    transform_glob_config, transform_list_files_config, transform_read_file_config,
    transform_remote_tool_config, transform_shell_tool_config, BrowserConfigInput,
    CodeContextConfigInput, ComputerConfigInput, GlobConfig, GlobConfigInput, ListFilesConfig,
    ListFilesConfigInput, ReadFileConfig, ReadFileConfigInput, RemoteToolConfigInput,
};
pub use crate::processor::tools::{ShellToolConfig, ShellToolConfigInput};
use wf_integration::{CodeContextConfig, RemoteToolConfig};
use wf_types::config::file_checkpoint::FileCheckpointConfig;
use wf_types::config::limits::LimitsConfig;
use wf_types::config::metrics::MetricsConfig;
use wf_types::config::presets::PresetsConfig;
use wf_types::config::prompt_update::{validate_prompt_update_config, PromptUpdateConfig};
use wf_types::config::retention::RetentionConfig;
use wf_types::config::storage::{StorageConfig, StorageType};
use wf_types::config::tool_approval::{validate_tool_approval_config, ToolApprovalConfig};
use wf_types::script::sandbox::{SandboxGlobalConfig, SandboxMode};

/// Fixed file names backing each infrastructure config domain.
#[derive(Debug, Clone, Default)]
pub struct InfrastructurePresetFiles {
    pub storage: String,
    pub metrics: String,
    pub sandbox: String,
    pub file_checkpoint: String,
    pub tool_approval: String,
    pub prompt_update: String,
    pub presets: String,
    pub retention: String,
    pub tools: String,
    pub limits: String,
    pub resources: String,
}

impl InfrastructurePresetFiles {
    /// Fixed domain filenames, resolved per domain from the explicit
    /// override, the settings layer and the project layer.
    pub fn default_filenames() -> Self {
        Self {
            storage: "storage.toml".to_string(),
            metrics: "metrics.toml".to_string(),
            sandbox: "sandbox.toml".to_string(),
            file_checkpoint: "file-checkpoint.toml".to_string(),
            tool_approval: "tool-approval.toml".to_string(),
            prompt_update: "prompt-update.toml".to_string(),
            presets: "presets.toml".to_string(),
            retention: "retention.toml".to_string(),
            tools: "tools.toml".to_string(),
            limits: "limits.toml".to_string(),
            resources: "resources.toml".to_string(),
        }
    }
}

/// Default infrastructure file mapping (legacy filenames).
pub fn default_infra_file_mapping() -> InfrastructurePresetFiles {
    InfrastructurePresetFiles::default_filenames()
}

/// Tool-specific configuration sections (read_file / glob / list_files /
/// shell / code_context / network).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolConfigs {
    pub glob: Option<GlobConfig>,
    pub list_files: Option<ListFilesConfig>,
    pub read_file: Option<ReadFileConfig>,
    /// Host-level shell defaults (`tools.toml [shell]`). `None` inherits;
    /// explicit lists override profile and built-in read/write lists.
    pub shell: Option<ShellToolConfig>,
    /// Code-context service config backing file folding and the retrieval
    /// tools. `None` (the default) disables the service.
    pub code_context: Option<CodeContextConfig>,
    /// Remote tool backend over the ssh-wrapper CLI. `None` disables both
    /// explicit remote tools and the same-name proxy.
    pub remote_tool: Option<RemoteToolConfig>,
    /// Desktop computer-use backend. `None` registers no computer tools.
    pub computer: Option<wf_integration::ComputerConfig>,
    /// Browser-use backend over ego-browser. `None` registers no browser tools.
    pub browser: Option<wf_integration::BrowserConfig>,
    /// Network search backends. `None` uses the built-in DuckDuckGo default.
    pub network: Option<NetworkConfig>,
}

/// Fully assembled configuration produced by the orchestrator.
#[derive(Debug, Clone, Default)]
pub struct AssembledConfig {
    pub storage: StorageConfig,
    pub metrics: MetricsConfig,
    pub sandbox: Option<SandboxGlobalConfig>,
    pub file_checkpoint: FileCheckpointConfig,
    pub tool_approval: wf_types::config::tool_approval::ToolApprovalConfig,
    pub prompt_update: PromptUpdateConfig,
    pub presets: PresetsConfig,
    pub tools: ToolConfigs,
    pub limits: LimitsConfig,
    pub retention: RetentionConfig,
    /// External resource source declared by `resources.toml`. `None` when no
    /// layer supplied the file (distinct from a file whose paths are all
    /// unset), so the runtime can leave `custom_source` untouched.
    pub resources: Option<ResourcesConfig>,
}

/// Values supplied by the host dotfile layer. They replace code defaults
/// only when no domain file exists; environment and programmatic overrides
/// still win.
#[derive(Debug, Clone, Default)]
pub struct ConfigDefaults {
    pub storage: Option<StorageConfig>,
    pub metrics: Option<MetricsConfig>,
    pub sandbox: Option<SandboxGlobalConfig>,
    pub file_checkpoint: Option<FileCheckpointConfig>,
    pub tool_approval: Option<ToolApprovalConfig>,
    pub prompt_update: Option<PromptUpdateConfig>,
    pub presets: Option<PresetsConfig>,
    pub tools: Option<ToolConfigs>,
    pub limits: Option<LimitsConfig>,
    pub retention: Option<RetentionConfig>,
    pub resources: Option<ResourcesConfig>,
}

/// Programmatic overrides applied after file-based config loading.
#[derive(Debug, Clone, Default)]
pub struct ConfigOverrides {
    pub storage: Option<StorageConfig>,
    pub metrics: Option<MetricsConfig>,
    pub sandbox: Option<SandboxGlobalConfig>,
    pub file_checkpoint: Option<FileCheckpointConfig>,
    pub tool_approval: Option<wf_types::config::tool_approval::ToolApprovalConfig>,
    pub prompt_update: Option<PromptUpdateConfig>,
    pub presets: Option<PresetsConfig>,
    pub tools: Option<ToolConfigs>,
    pub limits: Option<LimitsConfig>,
    pub retention: Option<RetentionConfig>,
    pub resources: Option<ResourcesConfig>,
}

pub struct ConfigOrchestrator;

impl ConfigOrchestrator {
    /// Assemble configuration using default paths.
    pub fn assemble(
        project_dir: Option<&Path>,
        overrides: Option<ConfigOverrides>,
    ) -> ConfigResult<AssembledConfig> {
        ConfigOrchestratorBuilder::new(project_dir)
            .build()
            .assemble(overrides)
    }
}

/// Builder for [`ConfigOrchestrator`] with non-default paths.
pub struct ConfigOrchestratorBuilder {
    project_dir: Option<PathBuf>,
    settings_dir: Option<PathBuf>,
    explicit_infra_dir: Option<PathBuf>,
    runtime_env: RuntimeEnvironment,
    defaults: ConfigDefaults,
    config_metrics: Option<std::sync::Arc<wf_metrics::ConfigMetricsCollector>>,
}

impl ConfigOrchestratorBuilder {
    pub fn new(project_dir: Option<&Path>) -> Self {
        Self {
            project_dir: project_dir.map(Path::to_path_buf),
            settings_dir: None,
            explicit_infra_dir: None,
            runtime_env: RuntimeEnvironment::Development,
            defaults: ConfigDefaults::default(),
            config_metrics: None,
        }
    }

    /// Attach the config collector; assembly accesses, load durations and
    /// validation failures are recorded into it.
    pub fn with_config_metrics(
        mut self,
        metrics: std::sync::Arc<wf_metrics::ConfigMetricsCollector>,
    ) -> Self {
        self.config_metrics = Some(metrics);
        self
    }

    /// Override the settings layer directory (`{settings_dir}/infrastructure`).
    pub fn settings_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.settings_dir = Some(dir.into());
        self
    }

    /// Override the infrastructure config directory outright. An explicit
    /// directory replaces the settings and project layers for every domain.
    pub fn infra_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.explicit_infra_dir = Some(dir.into());
        self
    }

    /// Set the runtime environment used to select environment-optimized
    /// defaults when a config file is missing or unparseable.
    pub fn runtime_env(mut self, env: RuntimeEnvironment) -> Self {
        self.runtime_env = env;
        self
    }

    /// Supply host dotfile values as domain defaults, below fixed files.
    pub fn defaults(mut self, defaults: ConfigDefaults) -> Self {
        self.defaults = defaults;
        self
    }

    pub fn build(self) -> ConfigOrchestratorLoaded {
        ConfigOrchestratorLoaded {
            project_dir: self.project_dir,
            settings_dir: self.settings_dir,
            explicit_infra_dir: self.explicit_infra_dir,
            runtime_env: self.runtime_env,
            defaults: self.defaults,
            config_metrics: self.config_metrics,
        }
    }
}

/// Orchestrator with resolved paths, ready to assemble.
pub struct ConfigOrchestratorLoaded {
    project_dir: Option<PathBuf>,
    settings_dir: Option<PathBuf>,
    explicit_infra_dir: Option<PathBuf>,
    runtime_env: RuntimeEnvironment,
    defaults: ConfigDefaults,
    config_metrics: Option<std::sync::Arc<wf_metrics::ConfigMetricsCollector>>,
}

impl ConfigOrchestratorLoaded {
    pub fn assemble(self, overrides: Option<ConfigOverrides>) -> ConfigResult<AssembledConfig> {
        let metrics = self.config_metrics.clone();
        if let Some(ref metrics) = metrics {
            metrics.record_access();
        }
        let start = std::time::Instant::now();
        let result = self.assemble_inner(overrides);
        match &result {
            Ok(_) => {
                if let Some(ref metrics) = metrics {
                    metrics.record_load_complete(start.elapsed().as_millis() as f64);
                }
            }
            Err(_) => {
                if let Some(ref metrics) = metrics {
                    metrics.record_validation_error();
                }
            }
        }
        result
    }

    fn assemble_inner(self, overrides: Option<ConfigOverrides>) -> ConfigResult<AssembledConfig> {
        let files = default_infra_file_mapping();
        let mut config = Self::load_infrastructure_configs(
            self.explicit_infra_dir.as_deref(),
            self.settings_dir.as_deref(),
            self.project_dir.as_deref(),
            &files,
            self.runtime_env,
            &self.defaults,
            self.config_metrics.as_deref(),
        )?;
        Self::apply_env_overrides(&mut config)?;
        if let Some(o) = overrides {
            Self::apply_overrides(&mut config, o)?;
        }
        Ok(config)
    }

    /// Load all infrastructure config domains using the resolved file mapping.
    /// Per domain the explicit override wins when set; otherwise the
    /// settings layer and the project layer merge with the project winning.
    /// Missing files fall back to caller defaults (host dotfile values first,
    /// then `runtime_env`-optimized defaults); invalid files fail.
    fn load_infrastructure_configs(
        explicit_infra_dir: Option<&Path>,
        settings_dir: Option<&Path>,
        project_dir: Option<&Path>,
        files: &InfrastructurePresetFiles,
        runtime_env: RuntimeEnvironment,
        defaults: &ConfigDefaults,
        metrics: Option<&wf_metrics::ConfigMetricsCollector>,
    ) -> ConfigResult<AssembledConfig> {
        let candidates = |file: &str| -> Vec<PathBuf> {
            match explicit_infra_dir {
                Some(dir) => vec![dir.join(file)],
                None => {
                    let mut paths = Vec::new();
                    if let Some(settings) = settings_dir {
                        paths.push(crate::layout::settings_infra_dir(settings).join(file));
                    }
                    if let Some(project) = project_dir {
                        paths.push(crate::layout::project_infra_dir(project).join(file));
                    }
                    paths
                }
            }
        };

        let storage: StorageConfig = load_merged_domain_config_with_metrics(
            &candidates(&files.storage),
            defaults
                .storage
                .clone()
                .unwrap_or_else(|| get_storage_environment_defaults(runtime_env)),
            metrics,
        )?;
        let metrics_config: MetricsConfig = load_merged_domain_config_with_metrics(
            &candidates(&files.metrics),
            defaults
                .metrics
                .clone()
                .unwrap_or_else(|| get_metrics_environment_defaults(runtime_env)),
            metrics,
        )?;
        let limits: LimitsConfig = load_merged_domain_config_with_metrics(
            &candidates(&files.limits),
            defaults.limits.clone().unwrap_or_default(),
            metrics,
        )?;
        let retention: RetentionConfig = load_merged_domain_config_with_metrics(
            &candidates(&files.retention),
            defaults.retention.clone().unwrap_or_default(),
            metrics,
        )?;

        // Sandbox config is fail-fast: a malformed sandbox.toml must reject
        // startup instead of silently running with the weaker defaults.
        let sandbox_paths = candidates(&files.sandbox);
        let sandbox_existing: Vec<&Path> = sandbox_paths
            .iter()
            .map(PathBuf::as_path)
            .filter(|path| path.exists())
            .collect();
        let sandbox: Option<SandboxGlobalConfig> = if sandbox_existing.is_empty() {
            defaults.sandbox.clone()
        } else {
            let config: SandboxGlobalConfig =
                layered::load_layered_config_sync_with_metrics(&sandbox_existing, metrics)
                    .map_err(|e| {
                        ConfigError::Validation(format!(
                            "Invalid sandbox global config in {}: {e}",
                            display_paths(&sandbox_existing)
                        ))
                    })?;
            validate_sandbox_global(&config)?;
            Some(config)
        };

        // Missing domain files fall back to defaults; present but invalid
        // files fail.
        let mut file_checkpoint = load_merged_domain_config_with_metrics::<FileCheckpointConfig>(
            &candidates(&files.file_checkpoint),
            defaults.file_checkpoint.clone().unwrap_or_default(),
            metrics,
        )?;
        let tool_approval = load_merged_domain_config_with_metrics::<ToolApprovalConfig>(
            &candidates(&files.tool_approval),
            defaults.tool_approval.clone().unwrap_or_default(),
            metrics,
        )?;
        apply_path_grants_to_file_checkpoint(&mut file_checkpoint, &tool_approval)?;
        let prompt_update = load_merged_domain_config_with_metrics::<PromptUpdateConfig>(
            &candidates(&files.prompt_update),
            defaults.prompt_update.clone().unwrap_or_default(),
            metrics,
        )?;
        validate_prompt_update_config(&prompt_update).map_err(ConfigError::Validation)?;
        let presets =
            transform_presets_config(load_merged_domain_config_with_metrics::<PresetsConfig>(
                &candidates(&files.presets),
                defaults
                    .presets
                    .clone()
                    .unwrap_or_else(|| get_presets_environment_defaults(runtime_env)),
                metrics,
            )?)?;
        let tools = load_tool_configs(&candidates(&files.tools), defaults.tools.clone())?;

        // Resources is presence-sensitive: absence keeps `None` so the
        // runtime can tell "no resources.toml anywhere" from "file exists
        // with every path commented out".
        let resources_paths = candidates(&files.resources);
        let resources: Option<ResourcesConfig> = if resources_paths.iter().any(|path| path.exists())
        {
            let config: ResourcesConfig = load_merged_domain_config_with_metrics(
                &resources_paths,
                defaults.resources.clone().unwrap_or_default(),
                metrics,
            )?;
            validate_resources_config(&config)?;
            Some(config)
        } else {
            defaults.resources.clone()
        };

        let storage = merge_storage_with_defaults(&storage);
        let metrics_config = merge_metrics_with_defaults(&metrics_config);
        let file_checkpoint = merge_file_checkpoint_with_defaults(&file_checkpoint);
        let limits = merge_limits_with_defaults(&limits);
        let retention = merge_retention_with_defaults(&retention);
        if let Err(e) = validate_retention_config(&retention) {
            if let Some(metrics) = metrics {
                metrics.record_validation_error();
            }
            return Err(e);
        }
        if let Err(e) = validate_limits_config(&limits) {
            if let Some(metrics) = metrics {
                metrics.record_validation_error();
            }
            return Err(e);
        }
        if let Err(e) = validate_file_checkpoint_config(&file_checkpoint) {
            if let Some(metrics) = metrics {
                metrics.record_validation_error();
            }
            return Err(e);
        }

        Ok(AssembledConfig {
            storage,
            metrics: metrics_config,
            sandbox,
            file_checkpoint,
            tool_approval,
            prompt_update,
            presets,
            tools,
            limits,
            retention,
            resources,
        })
    }

    /// Apply environment variable overrides using declarative mapping.
    fn apply_env_overrides(config: &mut AssembledConfig) -> ConfigResult<()> {
        let mapping = crate::orchestrator_env::build_infra_env_mapping();
        apply_env_overrides(
            |key, value| {
                match key {
                    "storage_type" => {
                        let storage_type = env_string(key, value)?;
                        config.storage.storage_type = match storage_type.as_str() {
                            "sqlite" => StorageType::Sqlite,
                            "postgres" => StorageType::Postgres,
                            "memory" => StorageType::Memory,
                            _ => {
                                return Err(ConfigError::EnvVar(format!(
                                    "unsupported storage type: {storage_type}"
                                )))
                            }
                        };
                    }
                    "storage_sqlite_db_path" => {
                        let path = env_string(key, value)?;
                        if !path.is_empty() {
                            if let Some(ref mut sqlite) = config.storage.sqlite {
                                sqlite.db_path = path;
                            } else {
                                config.storage.sqlite =
                                    Some(wf_types::config::storage::SqliteStorageConfig {
                                        db_path: path,
                                        ..Default::default()
                                    });
                            }
                        }
                    }
                    "limits_agent_max_iterations_cap" => {
                        let limit = env_u32(key, value)?;
                        set_agent_limit(&mut config.limits, |l| l.max_iterations_cap = Some(limit));
                    }
                    "limits_agent_default_max_iterations" => {
                        let limit = env_u32(key, value)?;
                        set_agent_limit(&mut config.limits, |l| {
                            l.default_max_iterations = Some(limit)
                        });
                    }
                    "limits_agent_max_concurrent" => {
                        let limit = env_u32(key, value)?;
                        set_agent_limit(&mut config.limits, |l| l.max_concurrent = Some(limit));
                    }
                    "limits_agent_max_sub_agent_depth" => {
                        let limit = env_u32(key, value)?;
                        set_agent_limit(&mut config.limits, |l| {
                            l.max_sub_agent_depth = Some(limit)
                        });
                    }
                    "limits_agent_max_pause_duration_ms" => {
                        let limit = env_u64(key, value)?;
                        set_agent_limit(&mut config.limits, |l| {
                            l.max_pause_duration_ms = Some(limit)
                        });
                    }
                    "limits_workflow_loop_max_iterations_cap" => {
                        let limit = env_u32(key, value)?;
                        set_workflow_limit(&mut config.limits, |l| {
                            l.loop_max_iterations_cap = Some(limit)
                        });
                    }
                    "limits_workflow_loop_default_max_iterations" => {
                        let limit = env_u32(key, value)?;
                        set_workflow_limit(&mut config.limits, |l| {
                            l.loop_default_max_iterations = Some(limit)
                        });
                    }
                    "limits_workflow_max_navigation_multiplier" => {
                        let limit = env_u32(key, value)?;
                        set_workflow_limit(&mut config.limits, |l| {
                            l.max_navigation_multiplier = Some(limit)
                        });
                    }
                    "limits_workflow_cycle_max_revisits_per_node" => {
                        let limit = env_u32(key, value)?;
                        set_workflow_limit(&mut config.limits, |l| {
                            l.cycle_max_revisits_per_node = Some(limit)
                        });
                    }
                    "limits_exec_node_timeout_ms" => {
                        let timeout = env_u64(key, value)?;
                        set_exec_default(&mut config.limits, |l| l.node_timeout_ms = Some(timeout));
                    }
                    "limits_exec_max_execution_time_ms" => {
                        let timeout = env_u64(key, value)?;
                        set_exec_default(&mut config.limits, |l| {
                            l.max_execution_time_ms = Some(timeout)
                        });
                    }
                    "metrics_enabled" => {
                        config.metrics.enabled = Some(env_bool(key, value)?);
                    }
                    "file_checkpoint_enabled" => {
                        config.file_checkpoint.enabled = env_bool(key, value)?;
                    }
                    "file_checkpoint_workspace_root" => {
                        let root = env_string(key, value)?;
                        if !root.is_empty() {
                            config.file_checkpoint.workspace_root = Some(root);
                        }
                    }
                    "file_checkpoint_manual_watch" => {
                        config.file_checkpoint.manual_watch = env_bool(key, value)?;
                    }
                    "file_checkpoint_manual_poll_ms" => {
                        config.file_checkpoint.manual_poll_ms = Some(env_u64(key, value)?);
                    }
                    "file_checkpoint_gc_interval_secs" => {
                        config.file_checkpoint.gc_interval_secs = Some(env_u64(key, value)?);
                    }
                    "sandbox_mode" => {
                        let mode = match env_string(key, value)?.as_str() {
                            "Disabled" => SandboxMode::Disabled,
                            "Lenient" => SandboxMode::Lenient,
                            "Strict" => SandboxMode::Strict,
                            other => {
                                return Err(ConfigError::EnvVar(format!(
                                    "unsupported sandbox mode: {other}"
                                )))
                            }
                        };
                        match config.sandbox.as_mut() {
                            Some(global) => global.mode = Some(mode),
                            None => {
                                config.sandbox = Some(SandboxGlobalConfig {
                                    mode: Some(mode),
                                    ..Default::default()
                                });
                            }
                        }
                    }
                    "resources_enabled" => {
                        config
                            .resources
                            .get_or_insert_with(Default::default)
                            .enabled = Some(env_bool(key, value)?);
                    }
                    "resources_base_dir" => {
                        let base_dir = env_string(key, value)?;
                        if !base_dir.is_empty() {
                            config
                                .resources
                                .get_or_insert_with(Default::default)
                                .base_dir = Some(base_dir);
                        }
                    }
                    _ => return Err(ConfigError::EnvVar(format!("unknown config key: {key}"))),
                }
                Ok(())
            },
            &mapping,
        )?;
        // Environment overrides participate in the same fail-fast contract
        // as file values: a zero poll interval or an out-of-bounds default
        // scope introduced here aborts startup.
        validate_file_checkpoint_config(&config.file_checkpoint)?;
        validate_limits_config(&config.limits)?;
        if let Some(sandbox) = config.sandbox.as_ref() {
            validate_sandbox_global(sandbox)?;
        }
        Ok(())
    }

    fn apply_overrides(
        config: &mut AssembledConfig,
        overrides: ConfigOverrides,
    ) -> ConfigResult<()> {
        if let Some(storage) = overrides.storage {
            config.storage = merge_storage_with_defaults(&storage);
        }
        if let Some(metrics) = overrides.metrics {
            config.metrics = merge_metrics_with_defaults(&metrics);
        }
        if let Some(sandbox) = overrides.sandbox {
            let base = config.sandbox.clone().unwrap_or_default();
            let merged = merge_sandbox_global_config(&base, &sandbox);
            validate_sandbox_global(&merged)?;
            config.sandbox = Some(merged);
        }
        if let Some(file_checkpoint) = overrides.file_checkpoint {
            config.file_checkpoint = merge_file_checkpoint_with_defaults(&file_checkpoint);
            validate_file_checkpoint_config(&config.file_checkpoint)?;
        }
        if let Some(tool_approval) = overrides.tool_approval {
            validate_tool_approval_config(&tool_approval).map_err(ConfigError::Validation)?;
            apply_path_grants_to_file_checkpoint(&mut config.file_checkpoint, &tool_approval)?;
            config.tool_approval = tool_approval;
        }
        if let Some(prompt_update) = overrides.prompt_update {
            validate_prompt_update_config(&prompt_update).map_err(ConfigError::Validation)?;
            config.prompt_update = prompt_update;
        }
        if let Some(presets) = overrides.presets {
            config.presets = transform_presets_config(presets)?;
        }
        if let Some(tools) = overrides.tools {
            config.tools = tools;
        }
        if let Some(limits) = overrides.limits {
            config.limits = merge_limits_with_defaults(&limits);
            validate_limits_config(&config.limits)?;
        }
        if let Some(retention) = overrides.retention {
            config.retention = merge_retention_with_defaults(&retention);
            validate_retention_config(&config.retention)?;
        }
        if let Some(resources) = overrides.resources {
            validate_resources_config(&resources)?;
            config.resources = Some(resources);
        }
        Ok(())
    }
}

/// Path grants from active authorization presets become untracked write
/// prefixes of the default execution scope. They are deliberately outside
/// checkpoint tracking and outside the workspace-root containment check.
fn apply_path_grants_to_file_checkpoint(
    checkpoint: &mut FileCheckpointConfig,
    approval: &ToolApprovalConfig,
) -> ConfigResult<()> {
    validate_tool_approval_config(approval).map_err(ConfigError::Validation)?;
    let prefixes = approval.untracked_write_prefixes();
    if prefixes.is_empty() {
        return Ok(());
    }
    let scope = checkpoint
        .default_scope
        .get_or_insert_with(Default::default);
    let mut merged = scope.untracked_write_prefixes.clone().unwrap_or_default();
    for prefix in prefixes {
        if !merged.contains(&prefix) {
            merged.push(prefix);
        }
    }
    scope.untracked_write_prefixes = Some(merged);
    Ok(())
}

fn env_string(key: &str, value: EnvValue) -> ConfigResult<String> {
    match value {
        EnvValue::String(value) => Ok(value),
        _ => Err(ConfigError::EnvVar(format!(
            "{key} requires a string value"
        ))),
    }
}

fn env_bool(key: &str, value: EnvValue) -> ConfigResult<bool> {
    match value {
        EnvValue::Bool(value) => Ok(value),
        _ => Err(ConfigError::EnvVar(format!(
            "{key} requires a boolean value"
        ))),
    }
}

fn env_u32(key: &str, value: EnvValue) -> ConfigResult<u32> {
    let raw = match value {
        EnvValue::Int(value) => value,
        _ => return Err(ConfigError::EnvVar(format!("{key} requires an integer"))),
    };
    u32::try_from(raw)
        .map_err(|_| ConfigError::EnvVar(format!("{key} must be between 0 and {}", u32::MAX)))
}

fn env_u64(key: &str, value: EnvValue) -> ConfigResult<u64> {
    let raw = match value {
        EnvValue::Int(value) => value,
        _ => return Err(ConfigError::EnvVar(format!("{key} requires an integer"))),
    };
    u64::try_from(raw)
        .map_err(|_| ConfigError::EnvVar(format!("{key} must be between 0 and {}", u64::MAX)))
}

/// Update the `agent` section of the limits config, materializing it when
/// absent.
fn set_agent_limit(
    config: &mut LimitsConfig,
    update: impl FnOnce(&mut wf_types::config::limits::AgentLimits),
) {
    let entry = config
        .agent
        .get_or_insert_with(wf_types::config::limits::AgentLimits::default);
    update(entry);
}

/// Update the `workflow` section of the limits config, materializing it
/// when absent.
fn set_workflow_limit(
    config: &mut LimitsConfig,
    update: impl FnOnce(&mut wf_types::config::limits::WorkflowLimits),
) {
    let entry = config
        .workflow
        .get_or_insert_with(wf_types::config::limits::WorkflowLimits::default);
    update(entry);
}

/// Update the `execution_defaults` section of the limits config,
/// materializing it when absent.
fn set_exec_default(
    config: &mut LimitsConfig,
    update: impl FnOnce(&mut wf_types::config::limits::ExecutionDefaults),
) {
    let entry = config
        .execution_defaults
        .get_or_insert_with(wf_types::config::limits::ExecutionDefaults::default);
    update(entry);
}

/// Load tool-specific sections from candidate `tools.toml` files in
/// precedence order (low to high). Missing files yield defaults; a present
/// file with invalid or unknown sections fails so a mistyped section name
/// cannot silently disappear.
pub fn load_tool_configs(
    paths: &[PathBuf],
    defaults: Option<ToolConfigs>,
) -> ConfigResult<ToolConfigs> {
    let existing: Vec<&Path> = paths
        .iter()
        .map(PathBuf::as_path)
        .filter(|path| path.exists())
        .collect();
    let mut tools = defaults.unwrap_or_default();
    if existing.is_empty() {
        return Ok(tools);
    }
    let sources = display_paths(&existing);
    let value: toml::Value = layered::load_layered_config_sync(&existing)
        .map_err(|e| ConfigError::Parse(format!("invalid tool configs {sources}: {e}")))?;
    let Some(table) = value.as_table() else {
        return Err(ConfigError::Validation(format!(
            "invalid tool configs {sources}: top-level must be a table"
        )));
    };
    for (section, section_value) in table {
        let json = serde_json::to_value(section_value).map_err(ConfigError::from)?;
        match section.as_str() {
            "read_file" => {
                let config = serde_json::from_value::<ReadFileConfigInput>(json)
                    .map_err(ConfigError::from)
                    .and_then(transform_read_file_config)
                    .map_err(|e| {
                        ConfigError::Validation(format!(
                            "invalid [read_file] section in {sources}: {e}"
                        ))
                    })?;
                tools.read_file = Some(config);
            }
            "glob" => {
                let config = serde_json::from_value::<GlobConfigInput>(json)
                    .map_err(ConfigError::from)
                    .and_then(transform_glob_config)
                    .map_err(|e| {
                        ConfigError::Validation(format!("invalid [glob] section in {sources}: {e}"))
                    })?;
                tools.glob = Some(config);
            }
            "list_files" => {
                let config = serde_json::from_value::<ListFilesConfigInput>(json)
                    .map_err(ConfigError::from)
                    .and_then(transform_list_files_config)
                    .map_err(|e| {
                        ConfigError::Validation(format!(
                            "invalid [list_files] section in {sources}: {e}"
                        ))
                    })?;
                tools.list_files = Some(config);
            }
            "code_context" => {
                let config = serde_json::from_value::<CodeContextConfigInput>(json)
                    .map_err(ConfigError::from)
                    .and_then(transform_code_context_config)
                    .map_err(|e| {
                        ConfigError::Validation(format!(
                            "invalid [code_context] section in {sources}: {e}"
                        ))
                    })?;
                tools.code_context = Some(config);
            }
            "remote_tool" => {
                let config = serde_json::from_value::<RemoteToolConfigInput>(json)
                    .map_err(ConfigError::from)
                    .and_then(transform_remote_tool_config)
                    .map_err(|e| {
                        ConfigError::Validation(format!(
                            "invalid [remote_tool] section in {sources}: {e}"
                        ))
                    })?;
                tools.remote_tool = Some(config);
            }
            "computer" => {
                let config = serde_json::from_value::<ComputerConfigInput>(json)
                    .map_err(ConfigError::from)
                    .and_then(transform_computer_config)
                    .map_err(|e| {
                        ConfigError::Validation(format!(
                            "invalid [computer] section in {sources}: {e}"
                        ))
                    })?;
                tools.computer = Some(config);
            }
            "browser" => {
                let config = serde_json::from_value::<BrowserConfigInput>(json)
                    .map_err(ConfigError::from)
                    .and_then(transform_browser_config)
                    .map_err(|e| {
                        ConfigError::Validation(format!(
                            "invalid [browser] section in {sources}: {e}"
                        ))
                    })?;
                tools.browser = Some(config);
            }
            "shell" => {
                let config = serde_json::from_value::<ShellToolConfigInput>(json)
                    .map_err(ConfigError::from)
                    .and_then(transform_shell_tool_config)
                    .map_err(|e| {
                        ConfigError::Validation(format!(
                            "invalid [shell] section in {sources}: {e}"
                        ))
                    })?;
                tools.shell = Some(config);
            }
            "network" => {
                let config = serde_json::from_value::<NetworkConfig>(json)
                    .map_err(ConfigError::from)
                    .and_then(transform_network_config)
                    .map_err(|e| {
                        ConfigError::Validation(format!(
                            "invalid [network] section in {sources}: {e}"
                        ))
                    })?;
                tools.network = Some(config);
            }
            _ => {
                return Err(ConfigError::Validation(format!(
                    "unknown [{section}] section in {sources}: expected read_file, glob, list_files, shell, code_context, remote_tool, computer, browser or network",
                )));
            }
        }
    }
    Ok(tools)
}

/// Load infrastructure configs from the fixed domain filenames, falling back
/// to code defaults per domain. A missing project root skips the project layer.
pub fn load_default_infrastructure_configs(
    project_dir: Option<&Path>,
) -> ConfigResult<AssembledConfig> {
    ConfigOrchestrator::assemble(project_dir, None)
}

#[cfg(test)]
#[path = "orchestrator_test.rs"]
mod orchestrator_test;
