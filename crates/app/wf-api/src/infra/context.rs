use std::collections::HashMap;
use std::sync::Arc;

use wf_agent::entity::AgentLoopEntity;
use wf_agent::registry::AgentLoopRegistry;
use wf_core::internal_signal::InternalSignalBus;
use wf_core::registry::{ConcurrentRegistry, MutableRegistry, Registry};
use wf_core::EventBus;
use wf_execution_shared::execution_state::ExecutionStateManager;
use wf_execution_shared::hooks::HookHandlerRegistry;
use wf_execution_shared::middleware::MiddlewareChain;
use wf_execution_shared::types::execution_entity::{ExecutionEntity, ExecutionStatus};
use wf_execution_shared::types::execution_instance::ExecutionInstance;
use wf_llm::LlmGateway;
use wf_metrics::MetricsRegistry;
use wf_resource::registry::ResourceRegistries;
use wf_storage::backend::StorageBackend;
use wf_storage::context::StorageContext;
use wf_tools::registry::ToolRegistry;
use wf_types::node::StaticNodeType;
use wf_workflow::entity::WorkflowExecutionEntity;
use wf_workflow::handler::{HandlerRegistry, NodeHandler};
use wf_workflow::registry::WorkflowExecutionRegistry;

use crate::infra::error::ApiError;
use crate::infra::handler_chain::{
    NoopPluginHandlerSource, PluginHandlerSource, PluginNodeAdapter,
};
use crate::infra::hosts;
use crate::infra::persistence::{PersistenceLayer, StorePersistenceLayer};
use crate::infra::tasks::ExecutionTaskRegistry;
use crate::ApiResult;

/// Live execution handle uniting both engines with concrete payloads.
/// Static dispatch on both sides; the variant tag cannot lie because the
/// payload types differ.
pub type LiveExecutionInstance =
    ExecutionInstance<Arc<AgentLoopEntity>, Arc<WorkflowExecutionEntity>>;

/// Assembled application-facing API context.
///
/// Composes the storage layer (persistent source) with the execution engines
/// (`wf-workflow` / `wf-agent`) and the shared runtime pieces the engines
/// need. Constructed by `wf-runtime` (or an app) through the builder methods;
/// `wf-api` itself never depends on `wf-runtime`.
pub struct ApiContext {
    pub storage: Arc<StorageContext>,
    pub registries: Arc<ResourceRegistries>,
    /// Process-local durable task name index (see `workflow::durable`).
    /// Registration records intent only: no callable is stored and nothing is
    /// persisted, so a name cannot carry code and a restart cannot revive a
    /// stale handler binding.
    pub durable_tasks: Arc<crate::workflow::durable::DurableTaskCatalog>,
    /// Shared event bus; workflow/agent engines publish lifecycle events here
    /// and `ExecutionEventStream` subscribes to them.
    pub event_bus: Arc<EventBus>,
    pub metrics: Option<Arc<MetricsRegistry>>,
    pub llm_gateway: Arc<LlmGateway>,
    /// Runtime LiteLLM catalog snapshot shared with pricing and metadata
    /// queries. The runtime injects the live service; an empty snapshot
    /// until the first successful refresh is the normal pre-refresh state.
    pub litellm_catalog: Arc<wf_llm_catalog::LiteLlmCatalogService>,
    pub tool_registry: Arc<ToolRegistry>,
    /// Shared ACP connection manager for external agents; `None` keeps
    /// every ACP surface reporting unconfigured.
    pub acp_manager: Option<Arc<wf_acp::AcpConnectionManager>>,
    /// Direct (non-conversation) ACP session registry for external-agent
    /// turns driven through the ACP HTTP surface.
    pub acp_direct_sessions: Arc<crate::acp::AcpDirectSessionRegistry>,
    /// Settings file the ACP management surface writes agent entries to;
    /// `None` makes entry editing fail explicitly instead of guessing.
    pub acp_settings_write_path: Option<std::path::PathBuf>,
    /// Shared sandbox runtime used by `ScriptApi::execute` and the script
    /// handlers. Created once per context; profiles/rules are compiled at
    /// construction so per-execution setup stays cheap.
    pub sandbox: Arc<wf_sandbox::SandboxRuntime>,
    /// Storage backend used by the checkpoint integrations of executions
    /// launched through this context (defaults to in-memory).
    pub checkpoint_store: Arc<StorageBackend>,
    /// Live workflow execution handles (pause/resume/cancel/status queries).
    pub workflow_executions: WorkflowExecutionRegistry,
    /// Live agent loop execution handles (pause/resume/cancel/status queries).
    pub agent_loops: Arc<AgentLoopRegistry>,
    /// Node handlers shared by every workflow execution.
    handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
    /// Shared user interaction handler slot (agent config approval / follow-up
    /// wiring). Read and written by `AgentUserInteractionApi`.
    pub user_interaction_handler: Arc<
        tokio::sync::RwLock<
            Option<Arc<dyn crate::agent::agent_user_interaction::UserInteractionHandler>>,
        >,
    >,
    /// Unified write point for persisted execution records
    /// (`WorkflowExecution` / `AgentExecution`). Wired to the storage
    /// adapters; the engines persist through it and `wf-api` stays read-only.
    pub state_manager: ExecutionStateManager,
    /// Durable event / snapshot / metric persistence (buffered + backend).
    /// History/timeline/stats queries in `EventApi` read through this layer.
    pub persistence: Arc<dyn PersistenceLayer>,
    /// Plugin contribution source (node executors / hooks / middleware)
    /// injected by `wf-runtime`. `wf-api` stays independent of `wf-plugin` by
    /// consuming contributions through this trait.
    pub plugin_source: Arc<dyn PluginHandlerSource>,
    /// Abort handles of detached execution driver tasks (workflow `stream()`
    /// drivers, callback forwarders). Teardown (`shutdown`) hard-cancels
    /// anything still running.
    pub execution_tasks: Arc<ExecutionTaskRegistry>,
    /// Per-turn frame buffers of linear chat turns, keyed by session id.
    /// Late subscribers replay missed frames from here instead of losing the
    /// turn on disconnect.
    pub chat_turns: Arc<crate::chat::replay::ChatTurnRegistry>,
    /// Background task persisting bus events through `persistence`. Restarted
    /// when `with_persistence` swaps the layer.
    persistence_bridge: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Trigger runtime state of live workflow executions (which event-driven
    /// triggers fired). Captured into checkpoint `trigger_states` for audit.
    pub trigger_state_registry: Arc<wf_workflow::TriggerStateRegistry>,
    /// Per-execution trigger version pins and the warmed snapshot
    /// template cache, shared with the runtime trigger listener so a
    /// pinned execution keeps firing its frozen template instances.
    /// Graph resolution registers pins here under the execution id.
    pub execution_contexts: Arc<wf_workflow::ExecutionContextRegistry>,
    /// Shared hook handler registry: hook points and engine signals of
    /// executions launched through this context fire through it.
    pub hook_handler_registry: Option<Arc<HookHandlerRegistry>>,
    /// Shared typed signal bus for internal workflow/agent control signals.
    /// `None` keeps the current direct-execution behavior; the runtime
    /// injects the process-wide bus so host-launched executions observe the
    /// same stop/pause/skip signals as trigger executions.
    pub signal_bus: Option<Arc<InternalSignalBus>>,
    /// Optional file checkpoint manager (layertwine-backed): file snapshots
    /// of executions are created/restored through it, and the script handlers
    /// capture workspace changes when it is attached. `None` keeps file
    /// checkpointing disabled.
    file_checkpoint_manager: Option<wf_checkpoint::FileCheckpointManager>,
    /// Primary workspace root resolved at bootstrap. Kept even when file
    /// checkpointing is disabled so workspace collaboration still has a root.
    primary_workspace: Option<std::path::PathBuf>,
    /// Base file-checkpoint config used to open independent managers for
    /// worktree-isolated session roots.
    file_checkpoint_config: Option<wf_types::config::file_checkpoint::FileCheckpointConfig>,
    /// Per-root checkpoint managers for worktree sessions, keyed by canonical
    /// effective workspace root.
    worktree_checkpoint_managers:
        Arc<dashmap::DashMap<std::path::PathBuf, wf_checkpoint::FileCheckpointManager>>,
    /// Workspace collaboration coordinator shared with tools and session APIs.
    /// `None` keeps plain single-session behavior.
    workspace_coordinator: Option<wf_checkpoint::WorkspaceCoordinator>,
    /// Workspace collaboration configuration (conflict mode, lock budgets,
    /// command resource rules, worktree management root).
    workspace_collaboration: wf_types::workspace_collaboration::WorkspaceCollaborationConfig,
    /// Host upper bounds and defaults for persistent directory policies.
    pub workspace_directories:
        wf_types::config::workspace_directories::WorkspaceDirectoryHostConfig,
    /// Host-default tool approval configuration (infrastructure config).
    /// When enabled with no caller-supplied handler, executions launched
    /// through this context route every tool call through the persisted
    /// interaction flow. `None` keeps the library default (auto-approve).
    pub tool_approval: Option<wf_types::config::tool_approval::ToolApprovalConfig>,
    /// Host prompt adoption configuration consulted at task
    /// boundaries when a carried conversation's header differs from
    /// the freshly rendered candidate. `None` keeps the historical
    /// auto-apply behavior.
    pub prompt_update: Option<wf_types::config::prompt_update::PromptUpdateConfig>,
    /// Deferred prompt-update candidates remembered per session, so
    /// a candidate the user already declined at this boundary is not
    /// asked again on the next task. Engine layers stay stateless;
    /// the memory lives with the host context.
    pub prompt_update_deferrals: Arc<PromptUpdateDeferrals>,
    /// Resolved infrastructure limits. `execution_defaults` seeds the
    /// node/total wall-clock budgets of executions launched through this
    /// context when the caller and definition leave them unset, making the
    /// config the single source instead of the engine's hardcoded fallback.
    pub execution_limits: Option<wf_types::config::limits::LimitsConfig>,
    /// Server-owned retention policy used by the cleanup scheduler and the
    /// typed settings API. `None` keeps the conservative built-in default.
    pub retention: Option<wf_types::config::retention::RetentionConfig>,
    /// In-memory stale marks for formal workflows whose upstream references
    /// failed revalidation after an update. Cleared when the workflow is
    /// re-saved formally. Access goes through the mark query methods below.
    stale_workflows: Arc<dashmap::DashSet<String>>,
    /// Process-local materialized reverse dependency index. Rebuilt lazily on
    /// first dependency query and refreshed incrementally after definition
    /// writes; `ready == false` makes queries fall back to a full scan.
    pub(crate) dependency_index:
        Arc<tokio::sync::RwLock<crate::infra::dependency::DependencyIndex>>,
    /// Single-flight guard for the initial dependency-index build.
    pub(crate) dependency_index_build: Arc<tokio::sync::Mutex<()>>,
    /// User repository Git configuration (repo root + timeouts). `None`
    /// keeps the user git domain disabled.
    user_git: Option<wf_types::config::user_git::UserGitConfig>,
    /// Shared retrieval backend for read-only RAG management routes.
    /// `None` keeps the routes registered but unavailable.
    rag_handles: Option<crate::rag::RagHandles>,
    /// Host source ingestion service shared by tools and management routes.
    rag_source_service: Option<std::sync::Arc<crate::rag_source::RagSourceService>>,
    /// Effective retrieval defaults resolved from host configuration. Shared
    /// by the management routes and the workflow node handles so one config
    /// change moves every consumer together.
    rag_defaults: Option<crate::rag::RagDefaults>,
    /// Shared keyword index opened by the host runtime. Stored separately
    /// so hybrid consumers observe it before the vector backend exists.
    keyword_index: Option<std::sync::Arc<dyn keyword_contracts::KeywordIndex>>,
    /// Live code-context service state. `None` keeps the diagnostics view
    /// reporting the service as disabled.
    code_context: Option<wf_integration::SharedCodeContextService>,
    /// Computer-use readiness written at bootstrap. `None` keeps the
    /// diagnostics view reporting the section as absent.
    computer_readiness: Option<wf_integration::SharedComputerReadiness>,
    /// Remote-tool readiness written by the runtime bootstrap.
    remote_tool_readiness: Option<wf_integration::SharedRemoteToolReadiness>,
    /// Plugin-declared integration backend statuses published by the runtime
    /// supervisor; `None` when the host did not wire the plugin engine.
    plugin_backend_statuses: Option<wf_integration::SharedPluginBackendStatuses>,
    /// Browser-use readiness written at bootstrap. `None` keeps the
    /// diagnostics view reporting the section as absent.
    browser_readiness: Option<wf_integration::SharedBrowserReadiness>,
    /// Live computer driver retained for execution-end session release.
    /// `None` while the section is disabled or degraded.
    computer_driver: Option<wf_tools::predefined::computer::ComputerDriver>,
    /// Live browser driver retained for execution-end release. `None`
    /// while the section is disabled or degraded.
    browser_driver: Option<wf_tools::predefined::browser::BrowserDriver>,
}

/// Upper bound on remembered deferrals; reaching it evicts the oldest
/// entry so long-lived hosts cannot grow the table without bound.
pub const MAX_PROMPT_UPDATE_DEFERRAL_ENTRIES: usize = 4096;

/// In-memory record of prompt-update candidates a session already
/// deferred at a task boundary, keyed by (session key, change kind,
/// active hash, candidate hash). Including the active side and the
/// kind keeps a deferred removal (whose candidate side is the empty
/// text) from suppressing later, unrelated decisions. Entries
/// expire after the configured TTL and the table is capped so
/// deferral memory stays bounded.
#[derive(Default)]
pub struct PromptUpdateDeferrals {
    entries: dashmap::DashMap<String, std::time::Instant>,
}

fn deferral_key(session_key: &str, active_hash: &str, candidate_hash: &str, kind: &str) -> String {
    format!("{session_key}|{kind}|{active_hash}|{candidate_hash}")
}

impl PromptUpdateDeferrals {
    pub fn was_deferred(
        &self,
        session_key: &str,
        active_hash: &str,
        candidate_hash: &str,
        kind: &str,
        ttl_ms: u64,
    ) -> bool {
        let key = deferral_key(session_key, active_hash, candidate_hash, kind);
        let Some(entry) = self.entries.get(&key) else {
            return false;
        };
        if entry.elapsed() > std::time::Duration::from_millis(ttl_ms) {
            drop(entry);
            self.entries.remove(&key);
            return false;
        }
        true
    }

    pub fn remember(
        &self,
        session_key: &str,
        active_hash: &str,
        candidate_hash: &str,
        kind: &str,
        ttl_ms: u64,
    ) {
        let ttl = std::time::Duration::from_millis(ttl_ms);
        self.entries.retain(|_, seen| seen.elapsed() <= ttl);
        let key = deferral_key(session_key, active_hash, candidate_hash, kind);
        if !self.entries.contains_key(&key)
            && self.entries.len() >= MAX_PROMPT_UPDATE_DEFERRAL_ENTRIES
        {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|entry| *entry.value())
                .map(|entry| entry.key().clone());
            if let Some(oldest) = oldest {
                self.entries.remove(&oldest);
            }
        }
        self.entries.insert(key, std::time::Instant::now());
    }

    pub fn forget(&self, session_key: &str, active_hash: &str, candidate_hash: &str, kind: &str) {
        self.entries.remove(&deferral_key(
            session_key,
            active_hash,
            candidate_hash,
            kind,
        ));
    }
}

impl ApiContext {
    pub fn new(storage: StorageContext, registries: Arc<ResourceRegistries>) -> Self {
        Self::assemble(
            Arc::new(storage),
            registries,
            Arc::new(EventBus::new(1024)),
            Arc::new(LlmGateway::new()),
            Arc::new(ToolRegistry::new()),
            None,
        )
    }

    /// Convenience constructor wiring the pieces a runtime bootstrap already
    /// owns: the shared storage context, resource registries, the shared event
    /// bus, the LLM gateway and the shared tool registry.
    pub fn from_runtime_parts(
        storage: Arc<StorageContext>,
        registries: Arc<ResourceRegistries>,
        event_bus: Arc<EventBus>,
        llm_gateway: Arc<LlmGateway>,
        tool_registry: Arc<ToolRegistry>,
        metrics: Option<Arc<MetricsRegistry>>,
    ) -> Self {
        Self::assemble(
            storage,
            registries,
            event_bus,
            llm_gateway,
            tool_registry,
            metrics,
        )
    }

    /// Shared construction for the two public constructors. Field defaults
    /// live here so the test entry and the runtime entry cannot drift apart.
    fn assemble(
        storage: Arc<StorageContext>,
        registries: Arc<ResourceRegistries>,
        event_bus: Arc<EventBus>,
        llm_gateway: Arc<LlmGateway>,
        tool_registry: Arc<ToolRegistry>,
        metrics: Option<Arc<MetricsRegistry>>,
    ) -> Self {
        let agent_loops = Arc::new(AgentLoopRegistry::new());
        let handlers = wf_workflow::create_default_handlers_with(
            llm_gateway.clone(),
            None,
            None,
            Some(agent_loops.clone()),
        );
        let ctx = Self {
            storage: storage.clone(),
            registries,
            durable_tasks: Arc::new(crate::workflow::durable::DurableTaskCatalog::new()),
            event_bus,
            metrics,
            llm_gateway,
            litellm_catalog: Arc::new(wf_llm_catalog::LiteLlmCatalogService::empty()),
            tool_registry,
            acp_manager: None,
            acp_direct_sessions: Arc::new(crate::acp::AcpDirectSessionRegistry::new()),
            acp_settings_write_path: None,
            sandbox: Arc::new(wf_sandbox::SandboxRuntime::new()),
            checkpoint_store: Arc::new(storage.checkpoint.store().clone()),
            keyword_index: None,
            code_context: None,
            computer_readiness: None,
            remote_tool_readiness: None,
            plugin_backend_statuses: None,
            browser_readiness: None,
            computer_driver: None,
            browser_driver: None,
            workflow_executions: ConcurrentRegistry::new(),
            agent_loops,
            user_interaction_handler: Arc::new(tokio::sync::RwLock::new(None)),
            state_manager: ExecutionStateManager::new()
                .with_workflow_store(Arc::new(storage.workflow_execution.clone()))
                .with_agent_store(Arc::new(storage.agent_execution.clone())),
            persistence: Arc::new(StorePersistenceLayer::memory()),
            plugin_source: Arc::new(NoopPluginHandlerSource),
            execution_tasks: Arc::new(ExecutionTaskRegistry::new()),
            chat_turns: Arc::new(crate::chat::replay::ChatTurnRegistry::new()),
            persistence_bridge: std::sync::Mutex::new(None),
            handlers,
            trigger_state_registry: Arc::new(wf_workflow::TriggerStateRegistry::new()),
            execution_contexts: Arc::new(wf_workflow::ExecutionContextRegistry::new()),
            hook_handler_registry: None,
            signal_bus: None,
            file_checkpoint_manager: None,
            primary_workspace: None,
            file_checkpoint_config: None,
            worktree_checkpoint_managers: Arc::new(dashmap::DashMap::new()),
            workspace_coordinator: None,
            workspace_collaboration:
                wf_types::workspace_collaboration::WorkspaceCollaborationConfig::default(),
            workspace_directories:
                wf_types::config::workspace_directories::WorkspaceDirectoryHostConfig::default(),
            tool_approval: None,
            prompt_update: None,
            prompt_update_deferrals: Arc::new(PromptUpdateDeferrals::default()),
            execution_limits: None,
            retention: None,
            stale_workflows: Arc::new(dashmap::DashSet::new()),
            dependency_index: Arc::new(tokio::sync::RwLock::new(Default::default())),
            dependency_index_build: Arc::new(tokio::sync::Mutex::new(())),
            user_git: None,
            rag_handles: None,
            rag_source_service: None,
            rag_defaults: None,
        };
        // Persist every engine event published on the shared bus.
        ctx.restart_persistence_bridge();
        ctx
    }

    /// Inject the host-default tool approval configuration (from the
    /// infrastructure config layer).
    pub fn with_tool_approval(
        mut self,
        config: wf_types::config::tool_approval::ToolApprovalConfig,
    ) -> Self {
        self.tool_approval = Some(config);
        self
    }

    /// Inject the host prompt adoption configuration.
    pub fn with_prompt_update(
        mut self,
        config: wf_types::config::prompt_update::PromptUpdateConfig,
    ) -> Self {
        self.prompt_update = Some(config);
        self
    }

    /// Effective prompt adoption policy (`Auto` when unconfigured).
    pub fn resolved_prompt_update_policy(
        &self,
    ) -> wf_types::config::prompt_update::PromptUpdatePolicy {
        self.prompt_update
            .as_ref()
            .map(|config| config.resolved_policy())
            .unwrap_or_default()
    }

    /// Effective ask wait bound in milliseconds; `None` waits
    /// unbounded (or when unconfigured).
    pub fn resolved_prompt_update_ask_timeout_ms(&self) -> Option<u64> {
        self.prompt_update
            .as_ref()
            .and_then(|config| config.resolved_ask_timeout_ms())
    }

    /// Effective prompt update configuration snapshot (library
    /// default when unconfigured).
    pub fn resolved_prompt_update_config(
        &self,
    ) -> wf_types::config::prompt_update::PromptUpdateConfig {
        self.prompt_update.clone().unwrap_or_default()
    }

    /// Inject the resolved infrastructure limits so executions launched
    /// through this context inherit the configured execution defaults.
    pub fn with_execution_limits(mut self, limits: wf_types::config::limits::LimitsConfig) -> Self {
        self.execution_limits = Some(limits);
        self
    }

    /// Attach the server-owned retention policy resolved by the host runtime.
    pub fn with_retention(
        mut self,
        retention: wf_types::config::retention::RetentionConfig,
    ) -> Self {
        self.retention = Some(retention);
        self
    }

    /// Inject the shared hook handler registry (hook points + engine
    /// signals of executions launched through this context).
    pub fn with_hook_handler_registry(mut self, registry: Arc<HookHandlerRegistry>) -> Self {
        self.hook_handler_registry = Some(registry);
        self
    }

    /// Inject the shared typed signal bus so host-launched executions share
    /// the trigger subsystem control plane. `None` keeps direct executions
    /// signal-free for tests and embedded use.
    pub fn with_signal_bus(mut self, bus: Arc<InternalSignalBus>) -> Self {
        self.signal_bus = Some(bus);
        self
    }

    pub fn with_metrics(mut self, metrics: Arc<MetricsRegistry>) -> Self {
        self.metrics = Some(metrics);
        self
    }

    /// Inject the runtime LiteLLM catalog service built at bootstrap.
    /// The same handle backs gateway pricing, so a refresh is visible to
    /// metadata queries, model lists, and new usage pricing at once.
    pub fn with_litellm_catalog(
        mut self,
        catalog: Arc<wf_llm_catalog::LiteLlmCatalogService>,
    ) -> Self {
        self.litellm_catalog = catalog;
        self
    }

    /// The runtime LiteLLM catalog service held by this context.
    pub fn litellm_catalog(&self) -> &Arc<wf_llm_catalog::LiteLlmCatalogService> {
        &self.litellm_catalog
    }

    pub fn with_checkpoint_store(mut self, store: Arc<StorageBackend>) -> Self {
        self.checkpoint_store = store;
        self
    }

    /// Replace the whole handler map. Apply before the registry and manager
    /// swaps below; those swaps rebuild the default set and would drop a
    /// map installed here. Retrieval handlers always go last.
    pub fn with_handlers(
        mut self,
        handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
    ) -> Self {
        self.handlers = handlers;
        self
    }

    /// Swap in a custom persistence layer (e.g. buffered + sqlite from the
    /// runtime bootstrap) and restart the event persistence bridge so
    /// subsequent bus events land in the new layer.
    pub fn with_persistence(mut self, persistence: Arc<dyn PersistenceLayer>) -> Self {
        self.persistence = persistence;
        self.restart_persistence_bridge();
        self
    }

    /// Inject the plugin contribution source (built by `wf-runtime` over the
    /// plugin engine's `ContributionManager`).
    pub fn with_plugin_source(mut self, plugin_source: Arc<dyn PluginHandlerSource>) -> Self {
        self.plugin_source = plugin_source;
        self
    }

    /// Replace the shared agent loop registry and rebuild the default
    /// handler set so AGENT_LOOP handlers address loops through the new
    /// registry (nested loops register through its capacity gate). Apply
    /// before the retrieval handler wiring below; the rebuild drops
    /// previously registered retrieval handlers.
    pub fn with_agent_loop_registry(mut self, registry: Arc<AgentLoopRegistry>) -> Self {
        self.agent_loops = registry;
        self.handlers = self.build_default_handlers();
        self
    }

    /// The default handler set wired with this context's sandbox, file
    /// checkpoint manager and agent loop registry.
    fn build_default_handlers(&self) -> Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>> {
        wf_workflow::create_default_handlers_with_acp(
            self.llm_gateway.clone(),
            Some(self.sandbox.clone()),
            self.file_checkpoint_manager.clone(),
            Some(self.agent_loops.clone()),
            self.acp_manager.clone(),
        )
    }

    /// Attach the shared ACP connection manager and rebuild the handler
    /// set so ACP_AGENT nodes resolve it. Apply after sandbox and file
    /// checkpoint wiring for the same reason as the RAG handlers.
    pub fn with_acp_manager(mut self, manager: Arc<wf_acp::AcpConnectionManager>) -> Self {
        self.acp_manager = Some(manager);
        self.handlers = self.build_default_handlers();
        self
    }

    /// Set the settings file path ACP entry edits are written to.
    pub fn with_acp_settings_write_path(mut self, path: std::path::PathBuf) -> Self {
        self.acp_settings_write_path = Some(path);
        self
    }

    /// Inject the shared execution-context registry (the trigger
    /// listener reads trigger pins and warmed snapshot templates from
    /// it; graph resolution writes them).
    pub fn with_execution_contexts(
        mut self,
        contexts: Arc<wf_workflow::ExecutionContextRegistry>,
    ) -> Self {
        self.execution_contexts = contexts;
        self
    }

    /// Inject the shared trigger runtime state registry (wf-runtime listener
    /// records into it; checkpoints capture its `trigger_states` audit trail).
    pub fn with_trigger_state_registry(
        mut self,
        registry: Arc<wf_workflow::TriggerStateRegistry>,
    ) -> Self {
        self.trigger_state_registry = registry;
        self
    }

    /// Attach the file checkpoint manager. When attached:
    ///
    /// - workflow/agent checkpoint coordinators create/restore file
    ///   snapshots alongside execution checkpoints,
    /// - the shared handler set is rebuilt so script handlers capture their
    ///   workspace changes onto the executing actor partition.
    ///
    /// Apply before the retrieval handler wiring below; the rebuild drops
    /// previously registered retrieval handlers.
    pub fn with_file_checkpoint_manager(
        mut self,
        manager: wf_checkpoint::FileCheckpointManager,
    ) -> Self {
        let revisions = self.storage.revisions.clone();
        manager.set_revision_hook(Arc::new(move |execution_id, archive_hash| {
            let revisions = revisions.clone();
            let execution_id = execution_id.to_string();
            tokio::spawn(async move {
                if let Err(error) = revisions
                    .advance_file_archive(&execution_id, archive_hash)
                    .await
                {
                    tracing::warn!(
                        execution_id = %execution_id,
                        error = %error,
                        "archive revision advance failed; reconciliation will repair it"
                    );
                }
            });
        }));
        if let Some(root) = manager.workspace_root() {
            wf_checkpoint::register_workspace_checkpoint_manager(root, manager.clone());
        }
        self.file_checkpoint_manager = Some(manager);
        self.ensure_workspace_coordinator();
        self.handlers = self.build_default_handlers();
        self
    }

    /// The attached file checkpoint manager, if any.
    pub fn file_checkpoint_manager(&self) -> Option<&wf_checkpoint::FileCheckpointManager> {
        self.file_checkpoint_manager.as_ref()
    }

    /// Set the primary workspace root. Collaboration works even when the
    /// file checkpoint manager is absent.
    pub fn with_primary_workspace(mut self, root: std::path::PathBuf) -> Self {
        self.primary_workspace = Some(wf_checkpoint::normalize_workspace_root(&root));
        self.ensure_workspace_coordinator();
        self
    }

    /// Retain the base file-checkpoint config so worktree-isolated sessions can
    /// open independent managers rooted at their own worktree.
    pub fn with_file_checkpoint_config(
        mut self,
        config: wf_types::config::file_checkpoint::FileCheckpointConfig,
    ) -> Self {
        self.file_checkpoint_config = Some(config);
        self
    }

    /// Effective file checkpoint manager for an effective session directory.
    /// Paths inside the primary workspace reuse the primary manager; worktree
    /// roots outside it open and cache an independent manager rooted at the
    /// worktree path.
    pub fn file_checkpoint_manager_for_directory(
        &self,
        directory: &std::path::Path,
    ) -> Option<wf_checkpoint::FileCheckpointManager> {
        let normalized = wf_checkpoint::normalize_workspace_root(directory);
        if let Some(manager) = self.file_checkpoint_manager.as_ref() {
            let managed = manager
                .workspace_root()
                .map(wf_checkpoint::normalize_workspace_root);
            if managed
                .as_ref()
                .is_some_and(|root| normalized == *root || normalized.starts_with(root))
            {
                return Some(manager.clone());
            }
        }
        let config = self.file_checkpoint_config.as_ref()?;
        if !config.enabled {
            return None;
        }
        if let Some(existing) = self.worktree_checkpoint_managers.get(&normalized) {
            return Some(existing.clone());
        }
        let mut root_config = config.clone();
        root_config.workspace_root = Some(normalized.to_string_lossy().into_owned());
        // Storage binds to its workspace root, so a worktree opens its own
        // per-root store instead of reusing the primary database.
        root_config.storage = None;
        root_config.manual_watch = false;
        match wf_checkpoint::FileCheckpointManager::open_from_config(&root_config) {
            Ok(manager) => {
                wf_checkpoint::register_workspace_checkpoint_manager(&normalized, manager.clone());
                self.worktree_checkpoint_managers
                    .insert(normalized, manager.clone());
                Some(manager)
            }
            Err(error) => {
                tracing::warn!(
                    workspace = %normalized.display(),
                    error = %error,
                    "failed to open independent file checkpoint manager for session workspace"
                );
                None
            }
        }
    }

    /// Inject workspace collaboration configuration. The coordinator is
    /// created or updated immediately when a workspace root is known.
    /// Replace the host configuration governing plugin-declared directory
    /// policies (allowed roots, conflict-relaxation permission).
    pub fn with_workspace_directories(
        mut self,
        config: wf_types::config::workspace_directories::WorkspaceDirectoryHostConfig,
    ) -> Self {
        self.workspace_directories = config;
        self
    }

    pub fn with_workspace_collaboration(
        mut self,
        config: wf_types::workspace_collaboration::WorkspaceCollaborationConfig,
    ) -> Self {
        self.workspace_collaboration = config;
        self.ensure_workspace_coordinator();
        self
    }

    /// Attach an explicit workspace coordinator (used by the runtime and
    /// tests). The coordinator's events are bridged onto the shared event bus
    /// when a Tokio runtime is available.
    pub fn with_workspace_coordinator(
        mut self,
        coordinator: wf_checkpoint::WorkspaceCoordinator,
    ) -> Self {
        if self.workspace_coordinator.as_ref() == Some(&coordinator) {
            return self;
        }
        if let Some(manager) = self.file_checkpoint_manager.as_ref() {
            coordinator.attach_checkpoint_manager(manager.clone());
        }
        self.install_workspace_coordinator(coordinator);
        self
    }

    /// The workspace coordinator attached to this context, if any.
    pub fn workspace_coordinator(&self) -> Option<&wf_checkpoint::WorkspaceCoordinator> {
        self.workspace_coordinator.as_ref()
    }

    /// Effective workspace collaboration configuration.
    pub fn workspace_collaboration_config(
        &self,
    ) -> wf_types::workspace_collaboration::WorkspaceCollaborationConfig {
        self.workspace_collaboration.clone()
    }

    /// Resolve the coordinator for an effective session workspace directory.
    /// The primary coordinator covers the host workspace; worktree sessions
    /// get their own coordinator rooted at the worktree so isolation holds.
    pub fn coordinator_for_directory(
        &self,
        directory: &std::path::Path,
    ) -> Option<wf_checkpoint::WorkspaceCoordinator> {
        if !self.workspace_collaboration.enabled {
            return None;
        }
        let normalized = wf_checkpoint::normalize_workspace_root(directory);
        if let Some(primary) = self.workspace_coordinator.as_ref() {
            let primary_root = wf_checkpoint::normalize_workspace_root(primary.workspace_root());
            if normalized == primary_root || normalized.starts_with(&primary_root) {
                return Some(primary.clone());
            }
            let coordinator = wf_checkpoint::WorkspaceCoordinator::for_workspace(
                &normalized,
                self.workspace_collaboration.clone(),
            );
            if let Some(manager) = self.file_checkpoint_manager_for_directory(&normalized) {
                coordinator.attach_checkpoint_manager(manager);
            }
            return Some(coordinator);
        }
        if !self.workspace_collaboration.enabled {
            return None;
        }
        let coordinator = wf_checkpoint::WorkspaceCoordinator::for_workspace(
            &normalized,
            self.workspace_collaboration.clone(),
        );
        if let Some(manager) = self.file_checkpoint_manager_for_directory(&normalized) {
            coordinator.attach_checkpoint_manager(manager);
        }
        Some(coordinator)
    }

    fn ensure_workspace_coordinator(&mut self) {
        let root = self
            .file_checkpoint_manager
            .as_ref()
            .and_then(|manager| manager.workspace_root().map(|root| root.to_path_buf()))
            .or_else(|| self.primary_workspace.clone());
        let Some(root) = root else {
            return;
        };
        let root = wf_checkpoint::normalize_workspace_root(&root);
        if let Some(existing) = self.workspace_coordinator.as_ref() {
            if wf_checkpoint::normalize_workspace_root(existing.workspace_root()) == root {
                if let Some(manager) = self.file_checkpoint_manager.as_ref() {
                    let managed = manager
                        .workspace_root()
                        .map(wf_checkpoint::normalize_workspace_root);
                    if managed.as_ref() == Some(&root) {
                        existing.attach_checkpoint_manager(manager.clone());
                    }
                }
                existing.set_config(self.workspace_collaboration.clone());
                return;
            }
        }
        let coordinator = wf_checkpoint::WorkspaceCoordinator::for_workspace(
            &root,
            self.workspace_collaboration.clone(),
        );
        if let Some(manager) = self.file_checkpoint_manager.as_ref() {
            let managed = manager
                .workspace_root()
                .map(wf_checkpoint::normalize_workspace_root);
            if managed.as_ref() == Some(&root) {
                coordinator.attach_checkpoint_manager(manager.clone());
            }
        }
        self.install_workspace_coordinator(coordinator);
    }

    fn install_workspace_coordinator(&mut self, coordinator: wf_checkpoint::WorkspaceCoordinator) {
        self.workspace_coordinator = Some(coordinator.clone());
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut receiver = coordinator.subscribe();
        let event_bus = self.event_bus.clone();
        handle.spawn(async move {
            loop {
                match receiver.recv().await {
                    Ok(event) => {
                        crate::workspace::publish_coordinator_event(
                            &event_bus,
                            Some(&coordinator),
                            &event,
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        });
    }

    /// Attach the user git configuration. `None` keeps the domain disabled.
    pub fn with_user_git(mut self, config: wf_types::config::user_git::UserGitConfig) -> Self {
        self.user_git = Some(config);
        self
    }

    /// The configured user git domain, if any.
    pub fn user_git_config(&self) -> Option<&wf_types::config::user_git::UserGitConfig> {
        self.user_git.as_ref()
    }

    /// Inject the shared retrieval backend for RAG management routes.
    pub fn with_rag_handles(mut self, handles: crate::rag::RagHandles) -> Self {
        self.rag_handles = Some(handles);
        self
    }

    /// The shared retrieval backend, if configured.
    pub fn rag_handles(&self) -> Option<&crate::rag::RagHandles> {
        self.rag_handles.as_ref()
    }

    /// Attaches the host source ingestion service.
    pub fn with_rag_source_service(
        mut self,
        service: std::sync::Arc<crate::rag_source::RagSourceService>,
    ) -> Self {
        self.rag_source_service = Some(service);
        self
    }

    /// Attaches the resolved retrieval defaults shared by routes and nodes.
    pub fn with_rag_defaults(mut self, defaults: crate::rag::RagDefaults) -> Self {
        self.rag_defaults = Some(defaults);
        self
    }

    /// The resolved retrieval defaults, if the host supplied them.
    pub fn rag_defaults(&self) -> Option<&crate::rag::RagDefaults> {
        self.rag_defaults.as_ref()
    }

    /// Borrows the shared source ingestion service.
    pub fn rag_source_service(
        &self,
    ) -> Option<&std::sync::Arc<crate::rag_source::RagSourceService>> {
        self.rag_source_service.as_ref()
    }

    /// Adds RAG workflow handlers to the existing handler map. Apply after
    /// the registry, manager, and custom handler swaps above; those swaps
    /// rebuild the default set and would drop handlers registered here.
    /// When the map is already shared, rebuild from the default set first
    /// so the returned context still carries retrieval capability.
    pub fn with_rag_node_handlers(
        mut self,
        handles: wf_workflow::handler::rag::RagNodeHandles,
    ) -> Self {
        if let Some(map) = Arc::get_mut(&mut self.handlers) {
            let mut registry = HandlerRegistry::from_map(std::mem::take(map));
            wf_workflow::handler::rag::register_rag_handlers(&mut registry, handles);
            *map = registry.into_map();
        } else {
            let owned = Arc::try_unwrap(self.build_default_handlers()).unwrap_or_default();
            let mut registry = HandlerRegistry::from_map(owned);
            wf_workflow::handler::rag::register_rag_handlers(&mut registry, handles);
            self.handlers = Arc::new(registry.into_map());
        }
        self
    }

    /// Inject the shared keyword index built by the host runtime. The
    /// index is stored separately from the retrieval handles so hybrid
    /// consumers can observe it before the vector backend exists.
    pub fn with_keyword_index(
        mut self,
        keyword: std::sync::Arc<dyn keyword_contracts::KeywordIndex>,
    ) -> Self {
        self.keyword_index = Some(keyword);
        self
    }

    /// The shared keyword index, if the host opened one.
    pub fn keyword_index(&self) -> Option<&std::sync::Arc<dyn keyword_contracts::KeywordIndex>> {
        self.keyword_index.as_ref()
    }

    /// Inject the live code-context service handle read by the diagnostics
    /// view. The same instance backs the tool handlers and the fold chains.
    pub fn with_code_context(mut self, service: wf_integration::SharedCodeContextService) -> Self {
        self.code_context = Some(service);
        self
    }

    /// Attached code-context service, when the runtime wired one.
    pub fn code_context(&self) -> Option<&wf_integration::SharedCodeContextService> {
        self.code_context.as_ref()
    }

    /// Inject the computer-use readiness handle written at bootstrap.
    pub fn with_computer_readiness(
        mut self,
        readiness: wf_integration::SharedComputerReadiness,
    ) -> Self {
        self.computer_readiness = Some(readiness);
        self
    }

    /// Computer-use readiness shared with the bootstrap, when attached.
    /// `None` means the host did not wire a `[computer]` section at all;
    /// callers report it as `disabled` rather than as a failure.
    pub fn computer_readiness(&self) -> Option<&wf_integration::SharedComputerReadiness> {
        self.computer_readiness.as_ref()
    }

    /// Inject the browser-use readiness handle written at bootstrap.
    pub fn with_browser_readiness(
        mut self,
        readiness: wf_integration::SharedBrowserReadiness,
    ) -> Self {
        self.browser_readiness = Some(readiness);
        self
    }

    /// Browser-use readiness shared with the bootstrap, when attached.
    /// `None` means the host did not wire a `[browser]` section at all;
    /// callers report it as `disabled` rather than as a failure.
    pub fn browser_readiness(&self) -> Option<&wf_integration::SharedBrowserReadiness> {
        self.browser_readiness.as_ref()
    }

    /// Inject the plugin backend status snapshot the supervisor writes to.
    pub fn with_plugin_backends(
        mut self,
        statuses: wf_integration::SharedPluginBackendStatuses,
    ) -> Self {
        self.plugin_backend_statuses = Some(statuses);
        self
    }

    /// Plugin backend statuses shared with the runtime supervisor, when
    /// attached. `None` means no plugin engine was wired; callers report
    /// no plugin backends rather than a failure.
    pub fn plugin_backends(&self) -> Option<&wf_integration::SharedPluginBackendStatuses> {
        self.plugin_backend_statuses.as_ref()
    }

    /// Inject the remote-tool readiness handle written at bootstrap.
    pub fn with_remote_tool_readiness(
        mut self,
        readiness: wf_integration::SharedRemoteToolReadiness,
    ) -> Self {
        self.remote_tool_readiness = Some(readiness);
        self
    }

    /// Remote-tool readiness shared with the bootstrap, when attached.
    /// `None` means the host did not wire a `[remote_tool]` section at all;
    /// callers report it as `disabled` rather than as a failure.
    pub fn remote_tool_readiness(&self) -> Option<&wf_integration::SharedRemoteToolReadiness> {
        self.remote_tool_readiness.as_ref()
    }

    /// Inject the live computer driver retained at bootstrap.
    pub fn with_computer_driver(
        mut self,
        driver: wf_tools::predefined::computer::ComputerDriver,
    ) -> Self {
        self.computer_driver = Some(driver);
        self
    }

    /// Live computer driver, when the backend came up.
    pub fn computer_driver(&self) -> Option<&wf_tools::predefined::computer::ComputerDriver> {
        self.computer_driver.as_ref()
    }

    /// Inject the live browser driver retained at bootstrap.
    pub fn with_browser_driver(
        mut self,
        driver: wf_tools::predefined::browser::BrowserDriver,
    ) -> Self {
        self.browser_driver = Some(driver);
        self
    }

    /// Live browser driver, when the backend came up.
    pub fn browser_driver(&self) -> Option<&wf_tools::predefined::browser::BrowserDriver> {
        self.browser_driver.as_ref()
    }

    /// Best-effort release for every managed backend attached to one
    /// execution. Never fails: a missing driver is a no-op, and release
    /// errors only update the shared readiness for leak debugging. Both
    /// backends go through the managed-backend lifecycle surface so every
    /// host-side release path shares one shape and one call site. The same
    /// terminal boundary drops the execution-scoped security state (taint
    /// labels and skill tool caps), matching the grant-memory lifetime.
    pub async fn release_managed_backends_for(&self, execution_id: &str) {
        wf_tools::approval::clear_taint_for_execution(execution_id);
        wf_tools::clear_skill_tool_cap(execution_id);
        self.release_computer_for(execution_id).await;
        self.release_browser_for(execution_id).await;
    }

    /// Best-effort computer release for one execution. No driver, no
    /// session and transport failures are all no-ops for the caller; the
    /// idle TTL remains the fallback when this best-effort release misses.
    async fn release_computer_for(&self, execution_id: &str) {
        let Some(driver) = self.computer_driver.clone() else {
            return;
        };
        let backend: &dyn wf_tools::managed_backend::ManagedBackend = &driver;
        backend.release_execution(execution_id).await;
        if let Some(readiness) = self.computer_readiness.as_ref() {
            let mut state = readiness.write().await;
            if state.ready {
                *state = state
                    .clone()
                    .with_sessions(backend.live_handle_count().await, backend.last_release());
            }
        }
    }

    /// Best-effort browser release for one execution, behind the unified
    /// entry above. Kept private so no execution path can release only one
    /// of the managed backends.
    async fn release_browser_for(&self, execution_id: &str) {
        let Some(driver) = self.browser_driver.clone() else {
            return;
        };
        let backend: &dyn wf_tools::managed_backend::ManagedBackend = &driver;
        backend.release_execution(execution_id).await;
        if let Some(readiness) = self.browser_readiness.as_ref() {
            let mut state = readiness.write().await;
            if state.ready {
                *state = state
                    .clone()
                    .with_spaces(backend.live_handle_count().await, backend.last_release());
            }
        }
    }

    /// Effective keyword index shared by execution and observability.
    /// Retrieval-handle state wins; the context-level index fills the
    /// gap so node behavior and management counts observe one rule.
    pub fn effective_keyword_index(
        &self,
    ) -> Option<std::sync::Arc<dyn keyword_contracts::KeywordIndex>> {
        self.rag_handles
            .as_ref()
            .and_then(|handles| handles.keyword.clone())
            .or_else(|| self.keyword_index.clone())
    }

    /// Builds workflow retrieval handles from the shared backend once it
    /// is configured. Returns `None` while the vector backend is missing;
    /// the keyword side passes through when present.
    pub fn rag_node_handles(
        &self,
        collection: impl Into<String>,
        namespace: impl Into<String>,
    ) -> Option<wf_workflow::handler::rag::RagNodeHandles> {
        let namespace = namespace.into();
        let handles = self.rag_handles.as_ref()?;
        let mut node_handles = wf_workflow::handler::rag::RagNodeHandles::new(
            handles.store.clone(),
            handles.embedder.clone(),
            collection,
            namespace,
        )
        // Host-owned extensions must reach nodes; otherwise plugin analyzers
        // and postprocessors registered through the runtime bridge are invisible here.
        .with_extensions(handles.extensions.clone());
        if let Some(keyword) = self.effective_keyword_index() {
            node_handles = node_handles.with_keyword(keyword);
        }
        // Nodes read the same shaping the tools and previews use; without
        // this they would silently fall back to the built-in defaults.
        if let Some(defaults) = &self.rag_defaults {
            node_handles = node_handles
                .with_default_query(defaults.query.clone())
                .with_default_index(defaults.index.clone());
        }
        Some(node_handles)
    }

    pub fn handlers(&self) -> Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>> {
        self.handlers.clone()
    }

    /// Materialize plugin-contributed node handlers as engine handlers for
    /// the node types registered on the plugin source (builtin handlers
    /// always win: a plugin cannot shadow a builtin node type).
    pub fn plugin_handlers(&self) -> Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>> {
        let mut map: HashMap<StaticNodeType, Box<dyn NodeHandler>> = HashMap::new();
        for type_name in self.plugin_source.plugin_node_types() {
            if let Some(node_type) = self.plugin_node_type(&type_name) {
                if self.handlers.contains_key(&node_type) {
                    continue;
                }
                if let Some(executor) = self.plugin_source.node_executor(&type_name) {
                    map.insert(
                        node_type.clone(),
                        Box::new(PluginNodeAdapter::new(executor, node_type)),
                    );
                }
            }
        }
        Arc::new(map)
    }

    /// Parse a plugin node type name into a graph node type. Builtin types
    /// parse strictly; anything else is a plugin-contributed custom type.
    fn plugin_node_type(&self, type_name: &str) -> Option<StaticNodeType> {
        match StaticNodeType::from_str_ci(type_name) {
            Some(node_type) => Some(node_type),
            None => serde_json::from_value::<StaticNodeType>(serde_json::Value::String(
                type_name.to_string(),
            ))
            .ok(),
        }
    }

    /// Resolve the builtin handler for `node_type` from the shared handler
    /// map. The map is immutable after construction, so callers borrow the
    /// resolved handler rather than taking ownership of a per-handler clone.
    ///
    /// Plugin contributions (node executors / middleware) are resolved
    /// through `plugin_source` instead (see [`Self::plugin_handlers`] and
    /// [`Self::middleware_chain`]).
    pub fn resolve_handler(&self, node_type: StaticNodeType) -> Option<&dyn NodeHandler> {
        self.handlers
            .get(&node_type)
            .map(|handler| handler.as_ref())
    }

    /// Capability views over this composition root. They borrow current
    /// handles, so builder swaps are visible without rebuilding any view.
    pub fn agent_host(&self) -> hosts::AgentHost<'_> {
        hosts::AgentHost::new(self)
    }

    pub fn workflow_host(&self) -> hosts::WorkflowHost<'_> {
        hosts::WorkflowHost::new(self)
    }

    pub fn chat_host(&self) -> wf_chat::ChatHost {
        wf_chat::ChatHost::new(
            self.hook_handler_registry.clone(),
            self.event_bus.clone(),
            self.middleware_chain(),
        )
    }

    /// Middleware chain over the wired plugin source.
    ///
    /// Returns `MiddlewareChain::none()` when no plugin engine is wired, so
    /// call sites never branch on plugin presence. Failures inside the chain
    /// fall back to the original payload: this method has no error path by
    /// design, because a plugin must not fail an execution.
    pub fn middleware_chain(&self) -> MiddlewareChain {
        match self.plugin_source.middleware_port() {
            Some(port) => MiddlewareChain::new(port),
            None => MiddlewareChain::none(),
        }
    }

    /// Look up a live workflow execution handle by id.
    pub fn workflow_execution(&self, id: &str) -> Option<Arc<WorkflowExecutionEntity>> {
        self.workflow_executions.get(id)
    }

    /// Whether a formal workflow is marked stale after an upstream update.
    pub fn is_stale(&self, workflow_id: &str) -> bool {
        self.stale_workflows.contains(workflow_id)
    }

    /// Mark a formal workflow stale. Idempotent.
    pub fn mark_stale(&self, workflow_id: &str) {
        self.stale_workflows.insert(workflow_id.to_string());
    }

    /// Clear the stale mark after a successful formal re-save.
    pub fn clear_stale(&self, workflow_id: &str) {
        self.stale_workflows.remove(workflow_id);
    }

    /// All currently stale workflow ids, sorted for stable output.
    pub fn list_stale(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.stale_workflows.iter().map(|r| r.clone()).collect();
        ids.sort();
        ids
    }

    /// Look up a live agent loop handle by id.
    pub fn agent_loop(&self, id: &str) -> Option<Arc<wf_agent::entity::AgentLoopEntity>> {
        self.agent_loops.get(&wf_types::Id::from(id.to_string()))
    }

    /// Look up any live execution (workflow first, then agent loop) behind
    /// the unified control-plane handle. Engine internals keep using the
    /// typed registries; shared surfaces (status, pause/resume/stop/cancel,
    /// subtree, teardown) go through here instead of branching twice.
    /// Snapshot and progress queries keep typed access because they need
    /// engine-specific state. When one id exists in both registries the
    /// workflow handle wins.
    pub fn execution_instance(&self, id: &str) -> Option<LiveExecutionInstance> {
        if let Some(entity) = self.workflow_executions.get(id) {
            return Some(LiveExecutionInstance::workflow(entity));
        }
        self.agent_loop(id).map(LiveExecutionInstance::agent)
    }

    /// Live status of any execution behind the unified handle.
    pub fn live_execution_status(&self, id: &str) -> ApiResult<ExecutionStatus> {
        self.execution_instance(id)
            .map(|handle| handle.status())
            .ok_or_else(|| ApiError::execution_not_found(id))
    }

    /// Pause any live execution behind the unified handle.
    pub async fn pause_execution(&self, id: &str) -> ApiResult<()> {
        let handle = self
            .execution_instance(id)
            .ok_or_else(|| ApiError::execution_not_found(id))?;
        handle
            .pause()
            .await
            .map_err(|e| ApiError::execution(e.to_string()))
    }

    /// Resume any live execution behind the unified handle.
    pub async fn resume_execution(&self, id: &str) -> ApiResult<()> {
        let handle = self
            .execution_instance(id)
            .ok_or_else(|| ApiError::execution_not_found(id))?;
        handle
            .resume()
            .await
            .map_err(|e| ApiError::execution(e.to_string()))
    }

    /// Stop any live execution behind the unified handle. Idempotent:
    /// stopping an already-terminal execution succeeds.
    pub async fn stop_execution(&self, id: &str) -> ApiResult<()> {
        let handle = self
            .execution_instance(id)
            .ok_or_else(|| ApiError::execution_not_found(id))?;
        handle
            .stop()
            .await
            .map_err(|e| ApiError::execution(e.to_string()))
    }

    /// Cancel any live execution: stop the entity and drop its background
    /// driver task handle when one is tracked (agent task registry and the
    /// shared driver task registry).
    pub async fn cancel_execution(&self, id: &str) -> ApiResult<()> {
        self.stop_execution(id).await?;
        let key = wf_types::Id::from(id.to_string());
        self.agent_loops.abort_task(&key);
        self.execution_tasks.abort(id);
        Ok(())
    }

    /// Pause a whole subtree rooted at `root_id`, children first so a parent
    /// does not keep driving while its children are still running.
    pub async fn pause_subtree(&self, root_id: &str) -> ApiResult<()> {
        let mut handles = self.execution_subtree(root_id);
        handles.reverse();
        for handle in handles {
            handle
                .pause()
                .await
                .map_err(|e| ApiError::execution(e.to_string()))?;
        }
        Ok(())
    }

    /// Resume a whole subtree rooted at `root_id`, root first so children
    /// reattach to a running parent.
    pub async fn resume_subtree(&self, root_id: &str) -> ApiResult<()> {
        for handle in self.execution_subtree(root_id) {
            handle
                .resume()
                .await
                .map_err(|e| ApiError::execution(e.to_string()))?;
        }
        Ok(())
    }

    /// Stop a whole subtree rooted at `root_id`, children first.
    pub async fn stop_subtree(&self, root_id: &str) -> ApiResult<()> {
        let mut handles = self.execution_subtree(root_id);
        handles.reverse();
        for handle in handles {
            handle
                .stop()
                .await
                .map_err(|e| ApiError::execution(e.to_string()))?;
        }
        Ok(())
    }

    /// Cancel a whole subtree: stop every member then drop tracked driver
    /// tasks for each member id.
    pub async fn cancel_subtree(&self, root_id: &str) -> ApiResult<()> {
        let ids: Vec<String> = self
            .execution_subtree(root_id)
            .iter()
            .map(|h| h.id().to_string())
            .collect();
        self.stop_subtree(root_id).await?;
        for id in ids {
            let key = wf_types::Id::from(id.clone());
            self.agent_loops.abort_task(&key);
            self.execution_tasks.abort(&id);
        }
        Ok(())
    }

    /// Every live execution in the hierarchy rooted at `root_id`, including
    /// the root itself, ordered by id for stable output. Traversed through
    /// the root manager child references so fork branches registered on the
    /// manager are located without scanning the registries by guess.
    pub fn execution_subtree(&self, root_id: &str) -> Vec<LiveExecutionInstance> {
        let Some(root) = self.execution_instance(root_id) else {
            return Vec::new();
        };
        let mut matches = vec![root.clone()];
        let mut queue: Vec<LiveExecutionInstance> = vec![root];
        let mut visited = std::collections::HashSet::new();
        visited.insert(root_id.to_string());
        while let Some(handle) = queue.pop() {
            let children = handle
                .hierarchy_manager()
                .map(|m| m.children())
                .unwrap_or_default();
            for child in children {
                let child_id = child.child_id.as_str();
                if !visited.insert(child_id.to_string()) {
                    continue;
                }
                if let Some(child_handle) = self.execution_instance(child_id) {
                    matches.push(child_handle.clone());
                    queue.push(child_handle);
                }
            }
        }
        matches.sort_by(|a, b| a.id().as_str().cmp(b.id().as_str()));
        matches
    }

    /// Whether a child at `parent_depth` fits the shared nesting gate.
    /// The gate is owned by the agent registry; workflow executions have no
    /// independent quota yet and share this limit for cross-engine nesting.
    pub fn child_depth_allowed(&self, parent_depth: u32) -> bool {
        self.agent_loops.depth_allowed(parent_depth)
    }

    /// Remove terminated executions from both live registries (agent results
    /// and task handles go with them). Termination is judged through the
    /// unified handle so both engines share one terminal definition.
    /// Returns the total removed.
    pub async fn cleanup_terminated_executions(&self) -> usize {
        let agent_ids: Vec<String> = self
            .agent_loops
            .get_all_ids()
            .iter()
            .map(|id| id.as_str().to_string())
            .collect();
        let mut removed = self.agent_loops.cleanup_terminated().await;
        for id in &agent_ids {
            if self
                .agent_loops
                .get(&wf_types::Id::from(id.clone()))
                .is_none()
            {
                self.release_managed_backends_for(id).await;
            }
        }
        for key in self.workflow_executions.list() {
            let terminal = self
                .workflow_executions
                .get(&key)
                .map(|entity| LiveExecutionInstance::workflow(entity).is_terminal())
                .unwrap_or(true);
            if terminal {
                self.workflow_executions.unregister(&key);
                self.release_managed_backends_for(&key).await;
                removed += 1;
            }
        }
        removed
    }

    /// Gracefully converge every live execution into a terminal `Cancelled`
    /// state as part of an active shutdown, then abort their driver tasks.
    ///
    /// A host shutdown already sets the `wf_common::shutdown` marker, so the
    /// coordinator classifies the resulting stop as `Cancelled` rather than
    /// `Failed`. Calling this before storage closes is what keeps a quit from
    /// leaving `Running` records that look like errors or trigger retries.
    /// Stopping is idempotent: already-terminal executions are skipped.
    ///
    /// Settling is async by necessity: stopping an entity publishes its
    /// terminal event and releases the capacity permit. This is the single
    /// teardown entry; a dropped context stops nothing, callers shut down
    /// explicitly.
    pub async fn shutdown_executions(&self) {
        // Agent loops: stop the entity (moves it to Cancelled and releases
        // its gate permit) before aborting the background driver task.
        let agent_ids: Vec<wf_types::Id> = self.agent_loops.get_all_ids();
        for id in agent_ids {
            if let Some(entity) = self.agent_loops.get(&id) {
                if !LiveExecutionInstance::agent(entity.clone()).is_terminal() {
                    let _ = entity.stop().await;
                }
            }
            self.release_managed_backends_for(id.as_str()).await;
            self.agent_loops.abort_task(&id);
        }

        // Workflows: same shape, keyed by string id in the shared registry.
        for key in self.workflow_executions.list() {
            if let Some(entity) = self.workflow_executions.get(&key) {
                if !LiveExecutionInstance::workflow(entity.clone()).is_terminal() {
                    let _ = entity.stop().await;
                }
            }
            self.release_managed_backends_for(&key).await;
        }

        // Finally abort detached workflow `stream()` drivers and forwarders
        // and stop the persistence bridge, matching the synchronous path.
        self.execution_tasks.abort_all();
        self.stop_persistence_bridge();
    }

    /// Spawn the event persistence bridge over the current `persistence`
    /// layer, replacing any previous one.
    fn restart_persistence_bridge(&self) {
        self.stop_persistence_bridge();
        let handle =
            crate::infra::event_persistence::EventPersistenceBridge::new(self.persistence.clone())
                .spawn(self.event_bus.clone());
        *wf_common::lock::lock_ok(self.persistence_bridge.lock()) = Some(handle);
    }

    fn stop_persistence_bridge(&self) {
        if let Some(handle) = wf_common::lock::lock_ok(self.persistence_bridge.lock()).take() {
            handle.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wf_integration::{
        new_browser_readiness, new_readiness, BrowserConfig, BrowserReadiness, BrowserTarget,
        ComputerConfig, ComputerReadiness,
    };
    use wf_resource::registry::ResourceRegistries;
    use wf_storage::context::StorageContext;
    use wf_tools::mcp::connection::{McpConnectionManager, McpServerRegistry};

    fn empty_computer_driver() -> wf_tools::predefined::computer::ComputerDriver {
        let registry = Arc::new(McpServerRegistry::new());
        let manager = Arc::new(McpConnectionManager::new(registry));
        wf_tools::predefined::computer::ComputerDriver::new(
            manager,
            "computer",
            ComputerConfig {
                enabled: true,
                ..ComputerConfig::default()
            },
        )
    }

    fn empty_browser_driver() -> wf_tools::predefined::browser::BrowserDriver {
        let target = BrowserTarget {
            exe: "ego-browser".to_string(),
            server_name: None,
        };
        wf_tools::predefined::browser::BrowserDriver::new(target, BrowserConfig::default())
    }

    #[tokio::test]
    async fn unified_release_touches_every_attached_backend() {
        let computer_readiness = new_readiness();
        *computer_readiness.write().await = ComputerReadiness::ready("desktop", 1);
        let browser_readiness = new_browser_readiness();
        *browser_readiness.write().await = BrowserReadiness::ready(1);

        let ctx = ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        )
        .with_computer_driver(empty_computer_driver())
        .with_computer_readiness(computer_readiness.clone())
        .with_browser_driver(empty_browser_driver())
        .with_browser_readiness(browser_readiness.clone());

        let computer = ctx.computer_driver().expect("computer driver");
        let browser = ctx.browser_driver().expect("browser driver");

        ctx.release_managed_backends_for("exec-none").await;

        assert!(computer.last_release().is_some());
        assert!(browser.last_release().is_some());
        assert!(computer_readiness.read().await.last_release.is_some());
        assert!(browser_readiness.read().await.last_release.is_some());
    }

    #[tokio::test]
    async fn unified_release_without_backends_is_a_noop() {
        let ctx = ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        );
        ctx.release_managed_backends_for("exec-none").await;
    }

    #[tokio::test]
    async fn unified_release_clears_execution_security_state() {
        let ctx = ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        );
        let execution_id = format!("release-sec-{}", wf_common::generate_id());
        wf_tools::approval::taint_for_execution(&execution_id).mark("read_file", ".env");
        wf_tools::record_skill_tool_cap(&execution_id, Some(&["read_file".to_string()]));

        ctx.release_managed_backends_for(&execution_id).await;

        assert!(wf_tools::approval::existing_taint(&execution_id).is_none());
        assert!(wf_tools::skill_tool_cap(&execution_id).is_none());
    }

    #[test]
    fn deferrals_expire_after_ttl() {
        let deferrals = PromptUpdateDeferrals::default();
        deferrals.remember("session", "active", "candidate", "replacement", 60_000);
        assert!(deferrals.was_deferred("session", "active", "candidate", "replacement", 60_000));
        assert!(
            !deferrals.was_deferred("session", "active", "candidate", "replacement", 0),
            "zero TTL expires the entry"
        );
        assert!(!deferrals.was_deferred("session", "active", "candidate", "replacement", 60_000));
        // A later removal from a different active header is a distinct
        // decision and must not be suppressed by this deferral.
        deferrals.remember("session", "active-2", "", "removal", 60_000);
        assert!(!deferrals.was_deferred("session", "active-3", "", "removal", 60_000));
    }

    #[test]
    fn deferrals_capacity_evicts_oldest_entry() {
        let deferrals = PromptUpdateDeferrals::default();
        for index in 0..=MAX_PROMPT_UPDATE_DEFERRAL_ENTRIES {
            deferrals.remember(
                "session",
                "active",
                &format!("candidate-{index}"),
                "replacement",
                60_000,
            );
        }
        assert_eq!(deferrals.entries.len(), MAX_PROMPT_UPDATE_DEFERRAL_ENTRIES);
        assert!(
            !deferrals.was_deferred("session", "active", "candidate-0", "replacement", 60_000),
            "oldest entry is evicted when capacity is reached"
        );
        assert!(deferrals.was_deferred("session", "active", "candidate-1", "replacement", 60_000));
    }
}
