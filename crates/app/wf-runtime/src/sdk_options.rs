use wf_config::orchestrator::{ConfigOverrides, ToolConfigs};
use wf_types::config::file_checkpoint::FileCheckpointConfig;
use wf_types::config::limits::LimitsConfig;
use wf_types::config::metrics::MetricsConfig;
use wf_types::config::presets::PresetsConfig;
use wf_types::config::prompt_update::PromptUpdateConfig;
use wf_types::config::retention::RetentionConfig;
use wf_types::config::storage::StorageConfig;
use wf_types::config::tool_approval::ToolApprovalConfig;
use wf_types::script::sandbox::SandboxGlobalConfig;

#[derive(Debug, Clone, Default)]
pub struct SdkOptions {
    pub storage: Option<StorageConfig>,
    pub metrics: Option<MetricsConfig>,
    pub sandbox: Option<SandboxGlobalConfig>,
    pub presets: Option<PresetsConfig>,
    pub tools: Option<ToolConfigs>,
    pub file_checkpoint: Option<FileCheckpointConfig>,
    pub tool_approval: Option<ToolApprovalConfig>,
    pub prompt_update: Option<PromptUpdateConfig>,
    pub limits: Option<LimitsConfig>,
    /// Server-owned retention policy override.
    pub retention: Option<RetentionConfig>,
    pub graceful_shutdown_timeout: Option<u64>,
    pub enable_recovery: Option<bool>,
}

impl SdkOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_storage(mut self, config: StorageConfig) -> Self {
        self.storage = Some(config);
        self
    }

    pub fn with_metrics(mut self, config: MetricsConfig) -> Self {
        self.metrics = Some(config);
        self
    }

    pub fn with_sandbox(mut self, config: SandboxGlobalConfig) -> Self {
        self.sandbox = Some(config);
        self
    }

    pub fn with_presets(mut self, config: PresetsConfig) -> Self {
        self.presets = Some(config);
        self
    }

    pub fn with_tools(mut self, config: ToolConfigs) -> Self {
        self.tools = Some(config);
        self
    }

    pub fn with_file_checkpoint(mut self, config: FileCheckpointConfig) -> Self {
        self.file_checkpoint = Some(config);
        self
    }

    pub fn with_tool_approval(mut self, config: ToolApprovalConfig) -> Self {
        self.tool_approval = Some(config);
        self
    }

    pub fn with_prompt_update(mut self, config: PromptUpdateConfig) -> Self {
        self.prompt_update = Some(config);
        self
    }

    pub fn with_limits(mut self, config: LimitsConfig) -> Self {
        self.limits = Some(config);
        self
    }

    pub fn with_retention(mut self, config: RetentionConfig) -> Self {
        self.retention = Some(config);
        self
    }

    pub fn with_graceful_shutdown_timeout(mut self, timeout_ms: u64) -> Self {
        self.graceful_shutdown_timeout = Some(timeout_ms);
        self
    }

    pub fn with_recovery(mut self, enable: bool) -> Self {
        self.enable_recovery = Some(enable);
        self
    }

    /// Convert into `ConfigOverrides` for use with the orchestrator.
    pub fn into_overrides(self) -> ConfigOverrides {
        ConfigOverrides {
            storage: self.storage,
            metrics: self.metrics,
            sandbox: self.sandbox,
            presets: self.presets,
            tools: self.tools,
            file_checkpoint: self.file_checkpoint,
            tool_approval: self.tool_approval,
            prompt_update: self.prompt_update,
            limits: self.limits,
            retention: self.retention,
            resources: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_disabled_without_config() {
        let options = SdkOptions::new();
        assert!(options.metrics.is_none());
        let overrides = options.into_overrides();
        assert!(overrides.metrics.is_none());
    }

    #[test]
    fn into_overrides_preserves_fields() {
        let options = SdkOptions::new()
            .with_storage(StorageConfig {
                storage_type: wf_types::config::storage::StorageType::Sqlite,
                ..Default::default()
            })
            .with_metrics(MetricsConfig {
                enabled: Some(false),
                ..Default::default()
            });

        let overrides = options.into_overrides();
        assert!(overrides.storage.is_some());
        assert!(overrides.metrics.is_some());
    }
}
