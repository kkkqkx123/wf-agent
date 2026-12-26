use std::sync::Arc;

use wf_core::event::EventBus;
use wf_core::internal_signal::InternalSignalBus;
use wf_execution_shared::hooks::HookHandlerRegistry;
use wf_llm::LlmGateway;
use wf_resource::registry::ResourceRegistries;
use wf_workflow::trigger::TriggerEventListener;

use crate::error::RuntimeResult;
use crate::lifecycle::{ShutdownHandle, ShutdownWaiter};
use crate::metrics::MetricsContext;
use crate::mode::ModeInfo;
use crate::storage_manager::StorageManager;
use crate::trigger_listener::{ExecutionContextRegistry, TimerBindingRegistry};

pub struct Runtime {
    pub storage_manager: StorageManager,
    pub mode_info: ModeInfo,
    pub shutdown_handle: ShutdownHandle,
    pub _shutdown_waiter: ShutdownWaiter,
    pub registries: Arc<ResourceRegistries>,
    pub skill_loader: Arc<wf_tools::SkillLoader>,
    /// Shared tool registry (builtin handlers + skill loader + MCP tools);
    /// injected into every execution through the trigger listener.
    pub tool_registry: Arc<wf_tools::registry::ToolRegistry>,
    /// Shared MCP connection manager; `None` when MCP is not configured.
    pub mcp_manager: Option<Arc<wf_tools::mcp::connection::McpConnectionManager>>,
    /// Shared ACP connection manager; `None` when no external ACP agent
    /// is configured.
    pub acp_manager: Option<Arc<wf_acp::AcpConnectionManager>>,
    /// Settings file ACP entry edits are written to; `None` when ACP has
    /// no configured source.
    pub acp_settings_write_path: Option<std::path::PathBuf>,
    pub event_bus: Arc<EventBus>,
    pub metrics: Option<Arc<MetricsContext>>,
    pub llm_gateway: Arc<LlmGateway>,
    /// Runtime LiteLLM catalog service built at bootstrap. The same
    /// handle backs gateway pricing and the API context snapshot views.
    pub(super) litellm_catalog: Arc<wf_llm_catalog::LiteLlmCatalogService>,
    /// Shared sandbox runtime: global profiles and routing rules compiled
    /// at bootstrap, injected into every script handler.
    pub sandbox_runtime: Arc<wf_sandbox::SandboxRuntime>,
    /// Variable maps of live workflow executions (write-back target of the
    /// event-driven context compression chain).
    pub execution_contexts: Arc<ExecutionContextRegistry>,
    /// Background event-driven trigger listener (context compression).
    pub trigger_listener: Option<Arc<TriggerEventListener>>,
    pub(super) trigger_listener_shutdown: Option<tokio_util::sync::CancellationToken>,
    pub(super) trigger_listener_handle: Option<tokio::task::JoinHandle<()>>,
    /// Trigger runtime state registry: the listener records fired triggers
    /// here and checkpoints capture them as the `trigger_states` audit trail.
    pub trigger_state_registry: Arc<wf_workflow::TriggerStateRegistry>,
    /// Runtime mount table of execution-scoped schedule timers: whoever owns
    /// a timed execution binds its schedule name here so scheduler ticks name
    /// the live execution. Shared with the scheduler background task.
    pub timer_bindings: Arc<TimerBindingRegistry>,
    /// Shared hook handler registry: engine hook points and signals
    /// (context compression) fire through it; the compression service is
    /// registered on the `CONTEXT_COMPRESSION_REQUESTED` signal point.
    pub hook_handler_registry: Arc<HookHandlerRegistry>,
    /// Shared typed signal bus for internal workflow/agent control signals.
    /// Retained so host-launched executions share the trigger control plane.
    pub(super) signal_bus: Arc<InternalSignalBus>,
    /// Shared agent loop registry of the composite execution callback;
    /// injected into the API context so tool-dispatched executions appear in
    /// the server execution views.
    pub(super) agent_registry: std::sync::Arc<wf_agent::registry::AgentLoopRegistry>,
    #[cfg(feature = "plugins")]
    pub plugin_engine: Option<wf_plugin::PluginEngine>,
    /// Durable event persistence backend (buffered + store mirroring the
    /// runtime storage). `None` keeps events in memory only.
    pub(super) event_persistence: Option<Arc<dyn wf_api::PersistenceLayer>>,
    /// Durable checkpoint store backend (crash recovery): execution
    /// checkpoints written through `ApiContext::checkpoint_store` land in the
    /// same backend as the runtime storage. Falls back to in-memory when
    /// storage is memory-only or the backend cannot be opened.
    pub(super) checkpoint_store: Arc<wf_storage::backend::StorageBackend>,
    /// Shared keyword index singleton opened at bootstrap (file-backed
    /// next to the storage database, in-memory for memory storage).
    /// `None` only when explicitly disabled. Held through the API
    /// facade's shared handle so the runtime never depends on the
    /// retrieval core directly.
    pub(super) keyword_index: Option<wf_api::rag::SharedKeywordIndex>,
    /// Shared retrieval handles assembled at bootstrap. `None` while the
    /// embedding provider is not configured.
    pub(super) rag_handles: Option<wf_api::rag::RagHandles>,
    /// Retrieval defaults resolved from the declarative config. Shared by the
    /// management routes and the workflow node handles.
    pub(super) rag_defaults: Option<wf_api::rag::RagDefaults>,
    /// Source ingestion service shared by tools, routes and workflow nodes.
    pub(super) rag_source_service: Option<std::sync::Arc<wf_api::rag_source::RagSourceService>>,
    /// Capability state built over the durable source state store.
    pub(super) rag_capability_state: wf_api::rag_capabilities::RagCapabilityState,
    /// Shared web fetch transport used by both `web_fetch` and RAG URL ingest.
    pub(super) web_fetch_backend: Arc<dyn wf_tools::WebFetchBackend>,
    /// Lazily-created application-facing API context; shared so live execution
    /// handles (pause/resume/cancel) stay valid across calls.
    pub(super) api_ctx: std::sync::OnceLock<std::sync::Arc<wf_api::ApiContext>>,
    /// File checkpoint manager (layertwine-backed): execution file snapshots
    /// are created/restored through it and script handlers capture workspace
    /// changes when it is attached. `None` keeps file checkpointing disabled.
    pub(super) file_checkpoint_manager: Option<wf_checkpoint::FileCheckpointManager>,
    /// File-checkpoint config retained for opening independent checkpoint
    /// managers for worktree-isolated session workspaces.
    pub(super) file_checkpoint_config:
        Option<wf_types::config::file_checkpoint::FileCheckpointConfig>,
    /// Primary workspace root resolved at bootstrap, independent of whether
    /// file checkpointing is enabled.
    pub(super) workspace_root: Option<std::path::PathBuf>,
    /// Workspace collaboration configuration resolved from the file checkpoint
    /// config; shared with the API context and workspace coordinator.
    pub(super) workspace_collaboration:
        wf_types::workspace_collaboration::WorkspaceCollaborationConfig,
    /// Host default tool approval configuration, applied to the API context
    /// so executions launched through it route tool calls through the
    /// persisted interaction flow when enabled.
    pub(super) tool_approval: wf_types::config::tool_approval::ToolApprovalConfig,
    /// Host prompt adoption configuration, applied to the API context
    /// so task boundaries follow the configured snapshot/ask/auto policy.
    pub(super) prompt_update: wf_types::config::prompt_update::PromptUpdateConfig,
    /// Resolved infrastructure values retained from bootstrap for downstream
    /// readers. `limits` drives the agent executor and trigger subsystem;
    /// `presets` and `tools` are resolved (file layer or programmatic) and
    /// retained here so hosts can observe the effective configuration.
    pub presets: wf_types::config::presets::PresetsConfig,
    pub tools: wf_config::orchestrator::ToolConfigs,
    pub limits: wf_types::config::limits::LimitsConfig,
    /// Effective retention policy for the periodic cleanup sweep.
    pub retention: wf_types::config::retention::RetentionConfig,
    pub user_git: Option<wf_types::config::user_git::UserGitConfig>,
    /// Manual change service: watches the workspace root and routes
    /// human/external file edits into the manual partition. Started when
    /// file checkpointing is enabled with a workspace root and `manual_watch`.
    pub(super) manual_change_service: Option<wf_checkpoint::watcher::ManualChangeService>,
    /// Process-lifetime lease file for the manual watcher; held here so the
    /// OS lock is not released while the runtime is alive.
    pub(super) _manual_watch_lease: Option<std::fs::File>,
    /// Forwarder task from the file-checkpoint event bus onto the shared
    /// event bus (CheckpointFileChanged / CheckpointMergeConflicted with the
    /// `DeltaSummary` payload). Kept alive for the runtime lifetime.
    pub(super) checkpoint_event_bridge_handle: Option<tokio::task::JoinHandle<()>>,
    /// Optional periodic GC timer that runs `FileCheckpointManager::run_gc`
    /// at the configured `gc_interval_secs` interval. `None` when periodic
    /// GC is disabled (explicit `run_gc` / API only).
    pub(super) gc_timer_handle: Option<tokio::task::JoinHandle<()>>,
    /// Optional periodic execution retention sweep. Started only when the
    /// policy is enabled and not report-only.
    pub(super) retention_timer_handle: Option<tokio::task::JoinHandle<()>>,
    /// Periodic LSP idle-session reaper. `None` when reaping is
    /// disabled by configuration; aborted during shutdown before the
    /// pooled language servers stop.
    pub(super) lsp_reaper_handle: Option<tokio::task::JoinHandle<()>>,
    /// Supervised local code-context service for managed transport. Kept
    /// alive for the runtime lifetime and stopped during shutdown.
    pub(super) code_context_sidecar: Option<wf_integration::RunningSidecar>,
    /// Live code-context service state. Shared with the API context so
    /// diagnostics read the same instance every consumer uses.
    pub(super) code_context_service: Option<wf_integration::SharedCodeContextService>,
    /// Computer-use readiness written by the bootstrap and read by the API
    /// diagnostics surface, so an optional backend that degraded can still
    /// explain why no desktop tools are registered.
    pub(super) computer_readiness: wf_integration::SharedComputerReadiness,
    /// Browser-use readiness with the same contract, so an optional ego
    /// backend that degraded can still explain why no browser tools are
    /// registered.
    pub(super) browser_readiness: wf_integration::SharedBrowserReadiness,
    /// Remote-tool readiness written by the bootstrap, so an optional
    /// backend that degraded can still explain why only local tools serve.
    pub(super) remote_tool_readiness: wf_integration::SharedRemoteToolReadiness,
    /// Plugin-declared integration backend statuses, wholesale-replaced by
    /// the runtime supervisor on activation and teardown. Shared with the
    /// API diagnostics surface; stays empty while plugins are disabled.
    pub(super) plugin_backend_statuses: wf_integration::SharedPluginBackendStatuses,
    /// Live computer driver retained for execution-end session release and
    /// live observability. `None` while the section is disabled or degraded.
    pub(super) computer_driver: Option<wf_tools::predefined::computer::ComputerDriver>,
    /// Live browser driver retained for execution-end release and live
    /// observability. `None` while the section is disabled or degraded.
    pub(super) browser_driver: Option<wf_tools::predefined::browser::BrowserDriver>,
}

impl Runtime {
    pub fn registries(&self) -> &ResourceRegistries {
        &self.registries
    }

    /// The attached file checkpoint manager (layertwine-backed), when file
    /// checkpointing is enabled with a storage backend.
    pub fn file_checkpoint_manager(&self) -> Option<&wf_checkpoint::FileCheckpointManager> {
        self.file_checkpoint_manager.as_ref()
    }

    /// Shared skill loader; skills are scanned from configured paths at bootstrap.
    pub fn skill_loader(&self) -> &Arc<wf_tools::SkillLoader> {
        &self.skill_loader
    }

    /// Shared tool registry; injected into executions started by this runtime.
    pub fn tool_registry(&self) -> &Arc<wf_tools::registry::ToolRegistry> {
        &self.tool_registry
    }

    /// Shared MCP connection manager, when MCP settings were configured.
    pub fn mcp_manager(&self) -> Option<&Arc<wf_tools::mcp::connection::McpConnectionManager>> {
        self.mcp_manager.as_ref()
    }

    /// Shared ACP connection manager for external agents; `None` when no
    /// ACP agent is configured.
    pub fn acp_manager(&self) -> Option<&Arc<wf_acp::AcpConnectionManager>> {
        self.acp_manager.as_ref()
    }

    /// Shared keyword index singleton opened at bootstrap. Hosts wire it
    /// into retrieval handles, tool services and workflow node handles;
    /// `None` only when explicitly disabled.
    pub fn keyword_index(&self) -> Option<&wf_api::rag::SharedKeywordIndex> {
        self.keyword_index.as_ref()
    }

    /// Attaches the optional RAG tools to this runtime.
    ///
    /// The host supplies retrieval handles and the declarative capability
    /// config. The shared fetch backend opened at bootstrap is reused, so URL
    /// ingestion follows the same proxy, domain and robots policy as
    /// `web_fetch`. Nothing is registered unless the master switch and at
    /// least one enhanced capability are enabled.
    pub fn attach_rag_capabilities(
        &self,
        config: &wf_types::config::rag::RagCapabilitiesConfig,
    ) -> crate::error::RuntimeResult<()> {
        config
            .validate()
            .map_err(crate::error::RuntimeError::Config)?;
        if !config.any_enabled() {
            return Ok(());
        }
        let Some(handles) = self.rag_handles.clone() else {
            return Err(crate::error::RuntimeError::Config(
                "RAG capabilities require a configured embedding provider".to_string(),
            ));
        };
        let settings = wf_api::RagCapabilitySettings::from_config(config);
        let service = wf_api::RagCapabilityService::new(
            handles,
            self.web_fetch_backend.clone(),
            settings,
            self.rag_capability_state.clone(),
        );
        let service = match &self.rag_source_service {
            Some(source) => service.with_source_service(source.clone()),
            None => service,
        };
        let service = std::sync::Arc::new(service);
        let tool_config = service.tool_config();
        wf_tools::predefined::rag::register(&self.tool_registry, &tool_config)
            .map_err(|error| crate::error::RuntimeError::Config(error.to_string()))?;
        wf_resource::predefined::tool_descriptions::register_rag_capabilities(&self.registries);
        Ok(())
    }

    pub fn storage(&self) -> &StorageManager {
        &self.storage_manager
    }

    /// Recover incomplete (running/paused/created) workflow and agent
    /// executions left by a previous process: scans the execution stores and
    /// restores the latest checkpoint of each one through the API resume
    /// path. Targets without a usable checkpoint are reported as skipped,
    /// never as spuriously recovered.
    ///
    /// Without a persistent checkpoint store executions are reported as
    /// skipped, never as spuriously recovered.
    pub async fn recover_incomplete_executions(
        &self,
    ) -> RuntimeResult<crate::recovery::RecoveryResult> {
        use crate::recovery::RecoveryOrchestrator;
        use crate::recovery::RecoveryScanner;

        let Some(storage) = self.storage_manager.shared_context() else {
            return Err(crate::error::RuntimeError::NotInitialized);
        };
        let scanner = RecoveryScanner::new(storage.workflow_execution.clone())
            .with_agent_store(storage.agent_execution.clone());
        let ctx = self.api_context();

        RecoveryOrchestrator::new(scanner)
            .with_recovery_executor(Arc::new(crate::recovery::ApiRecoveryExecutor))
            .recover_all(ctx)
            .await
    }

    pub fn mode(&self) -> &ModeInfo {
        &self.mode_info
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutdown_handle.is_shutting_down()
    }

    pub fn trigger_shutdown(&self) {
        self.shutdown_handle.trigger();
    }

    /// Optional metrics system; absent when metrics are disabled.
    pub fn metrics(&self) -> Option<&Arc<MetricsContext>> {
        self.metrics.as_ref()
    }

    /// Shared LLM gateway; workflow and agent execution are injected with
    /// this instance so all LLM calls resolve profiles from one registry.
    pub fn llm_gateway(&self) -> &Arc<LlmGateway> {
        &self.llm_gateway
    }

    /// Shared sandbox runtime (global profiles + routing rules compiled at
    /// bootstrap). Injected into the script handlers of every workflow
    /// execution started by this runtime.
    pub fn sandbox_runtime(&self) -> &Arc<wf_sandbox::SandboxRuntime> {
        &self.sandbox_runtime
    }

    #[cfg(feature = "plugins")]
    pub fn plugin_engine(&self) -> Option<&wf_plugin::PluginEngine> {
        self.plugin_engine.as_ref()
    }
}
