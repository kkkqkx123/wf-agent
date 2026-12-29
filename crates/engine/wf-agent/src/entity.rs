use std::sync::Arc;

use wf_common::gate::GatePermit;
use wf_core::interruption::{InterruptionSignal, InterruptionState};
use wf_execution_shared::conversation_session::ConversationSession;
use wf_execution_shared::error::ExecutionSharedError;
use wf_execution_shared::hooks::types::HookDefinition;
use wf_execution_shared::types::execution_entity::{ExecutionEntity, ExecutionStatus};
use wf_metrics::TimeoutMetricsCollector;
use wf_types::llm::ToolCallProtocolConfig;
use wf_types::Id;

use crate::coordinator::state_transitor::AgentLoopStateTransitor;
use crate::state::AgentLoopState;
use crate::timeout::{AgentTimeoutManager, TimeoutHandle};

/// Where a runtime append input is buffered by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AgentAppendMode {
    Followup,
    Steering,
}

impl AgentAppendMode {
    pub fn label(self) -> &'static str {
        match self {
            AgentAppendMode::Steering => "steering",
            AgentAppendMode::Followup => "followup",
        }
    }
}

/// Truncation width for audit text previews, shared by the API append path
/// and the coordinator drain path so both emit the same shape.
pub const APPEND_PREVIEW_CHARS: usize = 120;

/// One buffered runtime input. The audit source and submission time travel
/// with the text so the drain-time event matches the append-time event.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RuntimeInput {
    pub text: String,
    pub source: String,
    pub submitted_at: i64,
}

pub struct AgentLoopEntity {
    id: Id,
    /// Id of the agent definition this loop runs against (the `agent_id` of
    /// the loop config). Distinct from `id`, which is the per-run loop id.
    definition_id: Id,
    /// Business version of the definition this loop is pinned to, frozen
    /// at loop entry from the loop config. `None` follows the live
    /// definition. Copied into the persisted execution record.
    definition_version: Option<String>,
    pub state: Arc<tokio::sync::RwLock<AgentLoopState>>,
    interruption: InterruptionState,
    conversation: Arc<tokio::sync::RwLock<ConversationSession>>,
    cancellation: tokio_util::sync::CancellationToken,
    hierarchy: Arc<wf_core::hierarchy::ExecutionHierarchyManager>,
    effective_config: Option<wf_types::agent_execution::AgentLoopConfig>,
    hooks: Vec<HookDefinition>,
    /// LLM profile id serving this loop, frozen at loop entry.
    model: String,
    /// Per-run generation override frozen at loop entry with the model.
    generation: Option<wf_types::llm::generation::LlmGenerationParams>,
    /// Profile-level token-estimation coefficients applied to every request
    /// assembled for this loop.
    token_estimation: Option<wf_types::llm::TokenEstimationConfig>,
    tool_call_protocol: Option<ToolCallProtocolConfig>,
    available_tool_names: Vec<String>,
    initial_tool_names: Vec<String>,
    discoverable_tool_names: Vec<String>,
    enable_general_tool: Option<bool>,
    hidden_tool_names: Vec<String>,
    /// Whether the available pool was unset (`None` in the loop config).
    /// Unset means inherit-all, while an explicit empty list means a pure
    /// chat run with no tools. The flag preserves the distinction that a
    /// plain empty vector would otherwise erase.
    available_is_unset: bool,
    /// Frozen tool membership captured at loop entry. Per-turn assembly
    /// renders from this snapshot so background registry drift does not
    /// silently reshape the declaration array mid-run.
    tool_snapshot: std::sync::RwLock<Option<crate::tool_snapshot::ToolSnapshot>>,
    /// Last project-instruction chain signatures and the merged
    /// content hash computed for them. Per-request drift checks
    /// compare signatures first and only re-read files on change.
    project_drift_cache: std::sync::RwLock<
        Option<(
            Vec<wf_execution_shared::agent_prompt::project_instructions::InstructionFileSignature>,
            Option<String>,
        )>,
    >,
    exposure_overrides: Vec<(String, wf_types::tool::ToolExposure)>,
    /// Opt-in per-turn history projection (`build_agent_request` rewrites the
    /// projected history to the current turn's exposure). Default `false`;
    /// see `AgentLoopConfig::history_normalization` for the tradeoff.
    history_normalization: bool,
    timeout_manager: AgentTimeoutManager,
    timeout_expired: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Entity-scoped monotonic counter for `general`-tool fallback outer
    /// ids. Combined with the execution id it yields collision-free replay
    /// keys without hashing.
    general_outer_seq: std::sync::Arc<std::sync::atomic::AtomicU64>,
    max_pause_duration: Option<u64>,
    pause_timeout_handle: std::sync::RwLock<Option<TimeoutHandle>>,
    timeout_metrics: Option<Arc<TimeoutMetricsCollector>>,
    /// Permit held against the registry's concurrency gate for the duration
    /// of this execution. Released when the execution reaches a terminal
    /// state or when the entity is removed from the registry.
    gate_permit: std::sync::RwLock<Option<GatePermit>>,
    /// Parent-stream observer, installed while this loop runs in streaming
    /// mode and cleared when the run settles. Dispatch paths that only
    /// hold the registered entity (triggered background children) read it
    /// to report their lifecycle upstream.
    subagent_tx: std::sync::RwLock<
        Option<tokio::sync::mpsc::Sender<wf_types::events::ExecutionStreamEvent>>,
    >,
    /// Runtime append-input mode for new inputs when no explicit mode is given.
    append_mode: tokio::sync::Mutex<AgentAppendMode>,
    /// Buffered steering inputs (injected at the next iteration boundary).
    steering_inputs: tokio::sync::Mutex<Vec<RuntimeInput>>,
    /// Buffered follow-up inputs (injected when the run would otherwise stop).
    followup_inputs: tokio::sync::Mutex<Vec<RuntimeInput>>,
    /// Canonical business directory that created the run, stamped at spawn
    /// and copied into the persisted record. `None` marks engine-origin
    /// runs without a requesting directory.
    directory: std::sync::RwLock<Option<String>>,
    /// The single compaction engine bound to this execution, installed once
    /// at assembly and frozen for the run. Stored here so an external
    /// caller holding the registered entity can trigger manual compaction.
    compaction_engine: std::sync::RwLock<Option<Arc<dyn wf_execution_shared::CompactionEngine>>>,
    /// Effective compaction tuning used to build the manual-compaction call.
    compaction_limits: std::sync::RwLock<Option<wf_types::config::limits::CompactionLimits>>,
}

impl AgentLoopEntity {
    /// Apply a resolved preset to the live execution's durable authorization
    /// state. Callers must validate resolved grants against the execution
    /// scope before invoking this; note rendering is derived from the state
    /// on the next request, so no separate prompt mutation is needed.
    pub async fn apply_authorization_preset(
        &self,
        name: &str,
        grants: Vec<wf_types::tool::path_grant::PathGrant>,
    ) {
        self.state
            .write()
            .await
            .authorization_mut()
            .apply_preset(name, grants);
    }

    /// Revoke one preset from the durable authorization state.
    pub async fn revoke_authorization_preset(&self, name: &str) {
        self.state
            .write()
            .await
            .authorization_mut()
            .revoke_preset(name);
    }

    pub fn new(id: Id) -> Self {
        let definition_id = id.clone();
        let hierarchy = Arc::new(wf_core::hierarchy::ExecutionHierarchyManager::new(
            id.clone(),
            wf_types::execution::ExecutionType::Agent,
        ));
        Self {
            id,
            definition_id,
            definition_version: None,
            state: Arc::new(tokio::sync::RwLock::new(AgentLoopState::new())),
            interruption: InterruptionState::new(),
            conversation: Arc::new(tokio::sync::RwLock::new(ConversationSession::new())),
            cancellation: tokio_util::sync::CancellationToken::new(),
            hierarchy,
            effective_config: None,
            hooks: Vec::new(),
            model: String::new(),
            generation: None,
            token_estimation: None,
            tool_call_protocol: None,
            available_tool_names: Vec::new(),
            initial_tool_names: Vec::new(),
            discoverable_tool_names: Vec::new(),
            enable_general_tool: None,
            hidden_tool_names: Vec::new(),
            available_is_unset: true,
            tool_snapshot: std::sync::RwLock::new(None),
            project_drift_cache: std::sync::RwLock::new(None),
            exposure_overrides: Vec::new(),
            history_normalization: false,
            timeout_manager: AgentTimeoutManager::new(),
            timeout_expired: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            general_outer_seq: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            max_pause_duration: None,
            pause_timeout_handle: std::sync::RwLock::new(None),
            timeout_metrics: None,
            gate_permit: std::sync::RwLock::new(None),
            subagent_tx: std::sync::RwLock::new(None),
            append_mode: tokio::sync::Mutex::new(AgentAppendMode::Followup),
            steering_inputs: tokio::sync::Mutex::new(Vec::new()),
            followup_inputs: tokio::sync::Mutex::new(Vec::new()),
            directory: std::sync::RwLock::new(None),
            compaction_engine: std::sync::RwLock::new(None),
            compaction_limits: std::sync::RwLock::new(None),
        }
    }

    /// Bind the compaction engine and its tuning to this execution. Called
    /// once at assembly; later calls are ignored so the run stays frozen.
    pub fn bind_compaction(
        &self,
        engine: Arc<dyn wf_execution_shared::CompactionEngine>,
        limits: wf_types::config::limits::CompactionLimits,
    ) {
        let mut guard = wf_common::lock::write_ok(self.compaction_engine.write());
        if guard.is_none() {
            *guard = Some(engine);
            *wf_common::lock::write_ok(self.compaction_limits.write()) = Some(limits);
        }
    }

    /// Read-only handle to the compaction engine bound to this execution,
    /// if any. Consumers use it to feed write-back observations (such as the
    /// repeat-compression retention ratio) to the live engine instance.
    pub fn compaction_engine_handle(
        &self,
    ) -> Option<Arc<dyn wf_execution_shared::CompactionEngine>> {
        wf_common::lock::read_ok(self.compaction_engine.read()).clone()
    }

    /// Whether a compaction engine is bound to this execution.
    pub fn has_compaction_engine(&self) -> bool {
        wf_common::lock::read_ok(self.compaction_engine.read()).is_some()
    }

    /// Engine selection snapshotted into checkpoints so auto-resume rebuilds
    /// the same engine instance. Derived from the frozen limits.
    pub fn compaction_engine_snapshot(&self) -> (Option<String>, Option<serde_json::Value>) {
        let limits = wf_common::lock::read_ok(self.compaction_limits.read());
        match limits.as_ref() {
            Some(limits) => (limits.engine.clone(), limits.engine_config.clone()),
            None => (None, None),
        }
    }

    /// Trigger one manual compaction through the bound engine and return its
    /// outcome for the caller to apply through the host write-back path.
    /// Returns `None` when no engine is bound (compaction disabled).
    pub async fn compact_now(
        &self,
        reason: &str,
    ) -> Option<wf_execution_shared::CompactionEngineResult<wf_execution_shared::CompactionOutcome>>
    {
        let engine = wf_common::lock::read_ok(self.compaction_engine.read())
            .as_ref()
            .cloned()?;
        let limits = wf_common::lock::read_ok(self.compaction_limits.read()).clone()?;
        {
            let mut conversation = self.conversation().write().await;
            let version = conversation.conversation_version();
            if let Some(flight) = conversation.compression_flight() {
                if wf_execution_shared::check_anchor(flight.version, version) {
                    return Some(Err(
                        wf_execution_shared::CompactionEngineError::Rejected {
                            engine: engine.name().to_string(),
                            reason: format!(
                                "compression flight already anchored at version {version}; retry after settle"
                            ),
                        },
                    ));
                }
                conversation.clear_pending_compaction();
                conversation.end_compression_flight(flight.version);
            }
        }
        let conversation = self.conversation().read().await;
        let snapshot = conversation.view_messages();
        let cancel = self.get_abort_signal();
        let request = wf_execution_shared::ManualRequest {
            reason: reason.to_string(),
            force: true,
        };
        let call = wf_execution_shared::CompactionCall {
            execution_id: self.id(),
            messages: &snapshot,
            history: conversation.messages(),
            seqs: conversation.message_seqs(),
            fold_anchors: conversation.anchors(),
            view: conversation.active_view(),
            state: conversation.compaction_state(),
            limits: &limits,
            hot_tokens: conversation.compaction_state().hot_tokens,
            estimator: conversation.estimator(),
            window_tokens: conversation.compaction_window(),
            context_limit: conversation.context_limit(),
            version: conversation.conversation_version(),
            cancel: &cancel,
        };
        let sink = wf_execution_shared::TracingProgressSink::new(engine.name(), self.id());
        let outcome = engine.compact_now(&call, &sink, &request).await;
        Some(outcome)
    }

    /// Manual compaction with host-owned write-back. The engine decides the
    /// outcome; this method applies a `Replace` through the host shrink-proof
    /// gate and versioned view write-back, and returns the applied outcome
    /// with its host-recomputed proof and the pruned fold segment ids for
    /// notification. `View` and `Noop` outcomes are returned unchanged with
    /// an empty pruned list for the caller to route through the forced
    /// summary-signal path.
    pub async fn compact_now_applied(
        &self,
        reason: &str,
    ) -> Option<
        wf_execution_shared::CompactionEngineResult<(
            wf_execution_shared::CompactionOutcome,
            Option<wf_execution_shared::ShrinkProof>,
            Vec<String>,
        )>,
    > {
        let raw = self.compact_now(reason).await?;
        let outcome = match raw {
            Ok(outcome) => outcome,
            Err(e) => return Some(Err(e)),
        };
        let replacement = match outcome {
            wf_execution_shared::CompactionOutcome::Replace(replacement) => *replacement,
            other => return Some(Ok((other, None, Vec::new()))),
        };
        // Recompute the proof from host-owned data before applying. The call
        // version is the write-back anchor, captured while the read lock is
        // held and reused after it is released.
        let (proof, anchor) = {
            let engine = wf_common::lock::read_ok(self.compaction_engine.read())
                .as_ref()
                .cloned()?;
            let limits = wf_common::lock::read_ok(self.compaction_limits.read())
                .as_ref()
                .cloned()?;
            let conversation = self.conversation().read().await;
            let snapshot = conversation.view_messages();
            let cancel = self.get_abort_signal();
            let version = conversation.conversation_version();
            let call = wf_execution_shared::CompactionCall {
                execution_id: self.id(),
                messages: &snapshot,
                history: conversation.messages(),
                seqs: conversation.message_seqs(),
                fold_anchors: conversation.anchors(),
                view: conversation.active_view(),
                state: conversation.compaction_state(),
                limits: &limits,
                hot_tokens: conversation.compaction_state().hot_tokens,
                estimator: conversation.estimator(),
                window_tokens: conversation.compaction_window(),
                context_limit: conversation.context_limit(),
                version,
                cancel: &cancel,
            };
            let proof = wf_execution_shared::validate_replacement(
                engine.name(),
                engine.capabilities(),
                &call,
                &replacement,
                wf_execution_shared::R_MIN_RANGE_DEFAULT,
            );
            (proof, version)
        };
        match proof {
            Ok(proof) => {
                let applied = crate::conversation_compression::apply_replacement(
                    &self.conversation,
                    anchor,
                    &replacement,
                )
                .await;
                match applied {
                    Some((_, pruned)) => Some(Ok((
                        wf_execution_shared::CompactionOutcome::Replace(Box::new(replacement)),
                        Some(proof),
                        pruned,
                    ))),
                    None => Some(Err(wf_execution_shared::CompactionEngineError::Rejected {
                        engine: "host".to_string(),
                        reason: "replacement anchor went stale before write-back".to_string(),
                    })),
                }
            }
            Err(e) => Some(Err(e)),
        }
    }

    pub fn hierarchy_manager(&self) -> Arc<wf_core::hierarchy::ExecutionHierarchyManager> {
        self.hierarchy.clone()
    }

    pub fn with_hierarchy_manager(
        mut self,
        manager: Arc<wf_core::hierarchy::ExecutionHierarchyManager>,
    ) -> Self {
        self.hierarchy = manager;
        self
    }

    pub fn with_effective_config(
        mut self,
        config: wf_types::agent_execution::AgentLoopConfig,
    ) -> Self {
        self.effective_config = Some(config);
        self
    }

    pub fn effective_config(&self) -> Option<&wf_types::agent_execution::AgentLoopConfig> {
        self.effective_config.as_ref()
    }

    /// Set the agent definition id (the `agent_id` of the loop config). The
    /// definition id identifies the agent definition; `id` is the per-run
    /// loop id.
    pub fn with_definition_id(mut self, definition_id: Id) -> Self {
        self.definition_id = definition_id;
        self
    }

    /// Freeze the pinned definition version at loop entry, beside the
    /// definition id and model freezes.
    pub fn with_definition_version(mut self, version: Option<String>) -> Self {
        self.definition_version = version;
        self
    }

    /// Pinned definition version frozen at loop entry, when this loop
    /// runs against a snapshot.
    pub fn definition_version(&self) -> Option<&str> {
        self.definition_version.as_deref()
    }

    pub fn with_hooks(mut self, hooks: Vec<HookDefinition>) -> Self {
        self.hooks = hooks;
        self
    }

    pub fn with_model(mut self, model: String) -> Self {
        self.model = model;
        self
    }

    pub fn with_generation(
        mut self,
        generation: Option<wf_types::llm::generation::LlmGenerationParams>,
    ) -> Self {
        self.generation = generation;
        self
    }

    /// Per-run generation override frozen at loop entry, if any. Every
    /// request assembled for this loop carries it so the gateway merges
    /// it over the profile-level generation.
    pub fn generation(&self) -> Option<&wf_types::llm::generation::LlmGenerationParams> {
        self.generation.as_ref()
    }

    pub fn with_token_estimation(
        mut self,
        config: Option<wf_types::llm::TokenEstimationConfig>,
    ) -> Self {
        self.token_estimation = config;
        self
    }

    pub fn token_estimation(&self) -> Option<&wf_types::llm::TokenEstimationConfig> {
        self.token_estimation.as_ref()
    }

    /// Stamp the owning business directory at spawn. The persisted record
    /// copies this value, so ownership follows the run, not later edits.
    pub fn with_directory(self, directory: Option<String>) -> Self {
        *self.directory.write().expect("entity directory lock") = directory;
        self
    }

    /// Owning business directory, if the run was created with one.
    pub fn directory(&self) -> Option<String> {
        self.directory
            .read()
            .expect("entity directory lock")
            .clone()
    }

    pub fn with_tool_call_protocol(mut self, format: ToolCallProtocolConfig) -> Self {
        self.tool_call_protocol = Some(format);
        self
    }

    pub fn with_available_tool_names(mut self, names: Vec<String>) -> Self {
        self.available_is_unset = false;
        self.available_tool_names = names;
        self
    }

    /// Mark the available pool as unset (inherit-all). Kept separate from
    /// an explicit empty list, which means a pure chat run with no tools.
    pub fn with_available_unset(mut self, unset: bool) -> Self {
        self.available_is_unset = unset;
        if unset {
            self.available_tool_names = Vec::new();
        }
        self
    }

    /// Whether the available pool was unset in the loop config.
    pub fn available_is_unset(&self) -> bool {
        self.available_is_unset
    }

    /// Available pool view for exposure resolution: unset inherits all
    /// registered tools, an explicit list (even empty) is the closed
    /// whitelist.
    pub fn available_pool(&self) -> wf_tools::tool_exposure::AvailablePool<'_> {
        if self.available_is_unset {
            wf_tools::tool_exposure::AvailablePool::Unset
        } else {
            wf_tools::tool_exposure::AvailablePool::Explicit(&self.available_tool_names)
        }
    }

    /// Explicit pure chat run: available pool set to an empty list with no
    /// initial or discoverable tools.
    pub fn is_explicit_no_tools(&self) -> bool {
        wf_tools::tool_exposure::is_explicit_no_tools(
            self.available_pool(),
            &self.initial_tool_names,
            &self.discoverable_tool_names,
        )
    }

    /// Store the frozen tool membership captured at loop entry.
    pub fn set_tool_snapshot(&self, snapshot: crate::tool_snapshot::ToolSnapshot) {
        *wf_common::lock::write_ok(self.tool_snapshot.write()) = Some(snapshot);
    }

    /// Frozen tool membership captured at loop entry, if any.
    pub fn tool_snapshot(&self) -> Option<crate::tool_snapshot::ToolSnapshot> {
        wf_common::lock::read_ok(self.tool_snapshot.read()).clone()
    }

    /// Cached instruction-chain signatures with the merged content
    /// hash computed for them, when a drift check already ran.
    pub(crate) fn project_drift_snapshot(
        &self,
    ) -> Option<(
        Vec<wf_execution_shared::agent_prompt::project_instructions::InstructionFileSignature>,
        Option<String>,
    )> {
        wf_common::lock::read_ok(self.project_drift_cache.read()).clone()
    }

    /// Record the signatures and merged hash from a full drift check.
    pub(crate) fn store_project_drift(
        &self,
        signatures: Vec<
            wf_execution_shared::agent_prompt::project_instructions::InstructionFileSignature,
        >,
        current_hash: Option<String>,
    ) {
        *wf_common::lock::write_ok(self.project_drift_cache.write()) =
            Some((signatures, current_hash));
    }

    /// Tools visible in the initial schema; when absent all available tools
    /// are initially visible.
    pub fn with_initial_tool_names(mut self, names: Vec<String>) -> Self {
        self.initial_tool_names = names;
        self
    }

    /// Discoverable tools: metadata-only injection, invoked via `general`.
    pub fn with_discoverable_tool_names(mut self, names: Vec<String>) -> Self {
        self.discoverable_tool_names = names;
        self
    }

    /// Escape hatch controlling `general` tool exposure (default: auto).
    pub fn with_enable_general_tool(mut self, enabled: Option<bool>) -> Self {
        self.enable_general_tool = enabled;
        self
    }

    pub fn with_hidden_tool_names(mut self, names: Vec<String>) -> Self {
        self.hidden_tool_names = names;
        self
    }

    /// Override the declared exposure of specific tools for this run
    /// (e.g. guardian/reviewer forms switch tool sets by changing inputs).
    pub fn with_exposure_overrides(
        mut self,
        overrides: Vec<(String, wf_types::tool::ToolExposure)>,
    ) -> Self {
        self.exposure_overrides = overrides;
        self
    }

    /// Opt into per-turn history projection for this run. Off by default.
    pub fn with_history_normalization(mut self, enabled: bool) -> Self {
        self.history_normalization = enabled;
        self
    }

    pub fn with_max_pause_duration(mut self, duration_ms: u64) -> Self {
        self.max_pause_duration = Some(duration_ms);
        self
    }

    pub fn with_timeout_metrics(mut self, metrics: Arc<TimeoutMetricsCollector>) -> Self {
        self.timeout_metrics = Some(metrics);
        self
    }

    pub fn timeout_metrics(&self) -> Option<Arc<TimeoutMetricsCollector>> {
        self.timeout_metrics.clone()
    }

    pub fn id(&self) -> &Id {
        &self.id
    }

    pub fn definition_id(&self) -> &Id {
        &self.definition_id
    }

    pub fn conversation(&self) -> &Arc<tokio::sync::RwLock<ConversationSession>> {
        &self.conversation
    }

    pub fn interruption(&self) -> &InterruptionState {
        &self.interruption
    }

    /// The event bus the interruption publishes lifecycle events to (wired
    /// through `set_event_bus` at entity build time).
    pub fn event_bus(&self) -> Option<Arc<wf_core::EventBus>> {
        self.interruption.event_bus()
    }

    /// Wait until the interruption leaves the `Pause` state. Returns as soon
    /// as the loop is `Active` (resumed) or `Stop`ped (timeout / explicit
    /// stop), so a paused loop waiting on this never blocks a forced stop.
    pub async fn wait_until_active(&self) {
        let mut rx = self.interruption.subscribe();
        loop {
            let signal = rx.borrow().clone();
            match signal {
                InterruptionSignal::Active | InterruptionSignal::Stop => return,
                InterruptionSignal::Pause => {
                    if rx.changed().await.is_err() {
                        return;
                    }
                }
            }
        }
    }

    pub fn hooks(&self) -> &[HookDefinition] {
        &self.hooks
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn tool_call_protocol(&self) -> Option<&ToolCallProtocolConfig> {
        self.tool_call_protocol.as_ref()
    }

    pub fn available_tool_names(&self) -> &[String] {
        &self.available_tool_names
    }

    pub fn initial_tool_names(&self) -> &[String] {
        &self.initial_tool_names
    }

    pub fn discoverable_tool_names(&self) -> &[String] {
        &self.discoverable_tool_names
    }

    pub fn enable_general_tool(&self) -> Option<bool> {
        self.enable_general_tool
    }

    pub fn hidden_tool_names(&self) -> &[String] {
        &self.hidden_tool_names
    }

    pub fn exposure_overrides(&self) -> &[(String, wf_types::tool::ToolExposure)] {
        &self.exposure_overrides
    }

    pub fn history_normalization_enabled(&self) -> bool {
        self.history_normalization
    }

    pub fn timeout_manager(&self) -> &AgentTimeoutManager {
        &self.timeout_manager
    }

    pub fn timeout_expired(&self) -> bool {
        self.timeout_expired
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn timeout_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        self.timeout_expired.clone()
    }

    /// Collision-free fallback outer id for `general`-tool invocations that
    /// carry no stamped outer call id. Monotonic within the execution and
    /// scoped by the execution id, so two inner calls in one run never share
    /// a replay key.
    pub fn next_general_outer_id(&self) -> String {
        let seq = self
            .general_outer_seq
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        format!("general-{}-{seq}", self.id)
    }

    pub fn max_pause_duration(&self) -> Option<u64> {
        self.max_pause_duration
    }

    pub fn parent_execution_id(&self) -> Option<Id> {
        self.hierarchy.parent_id()
    }

    pub fn ancestors(&self) -> Vec<Id> {
        self.hierarchy.ancestors()
    }

    pub fn child_ids(&self) -> Vec<Id> {
        let mut ids: Vec<Id> = self
            .hierarchy
            .children()
            .into_iter()
            .map(|c| c.child_id)
            .collect();
        ids.sort();
        ids
    }

    pub async fn register_child(&self, child_id: Id) {
        let already = self
            .hierarchy
            .children()
            .iter()
            .any(|c| c.child_id == child_id);
        if already {
            return;
        }
        self.hierarchy
            .register_child_ref(wf_core::ChildExecutionReference {
                child_type: wf_types::execution::ExecutionType::Agent,
                child_id,
                created_at: wf_common::now(),
                fork_path: None,
            });
    }

    pub async fn register_child_ref(&self, child_ref: wf_core::ChildExecutionReference) {
        self.hierarchy.register_child_ref(child_ref);
    }

    pub async fn unregister_child(&self, child_id: &Id) {
        for child_type in [
            wf_types::execution::ExecutionType::Workflow,
            wf_types::execution::ExecutionType::Agent,
        ] {
            if self.hierarchy.remove_child(child_id, &child_type) {
                break;
            }
        }
    }

    /// Read the shared status from a synchronous context. Tries a non-blocking
    /// `try_read` first; when the lock is contended it blocks on the tokio
    /// runtime (multi-thread only, where `block_in_place` is safe). When no
    /// suitable runtime context exists — `block_in_place` would panic on a
    /// current-thread runtime and blocking outside tokio would deadlock — it
    /// infers a coherent status from the sync-visible signals (cancellation /
    /// interruption) instead of fabricating contradictory values.
    fn sync_status(&self) -> ExecutionStatus {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread {
                return tokio::task::block_in_place(|| {
                    handle.block_on(async { self.state.read().await.status() })
                });
            }
        }
        if self.cancellation.is_cancelled() {
            return ExecutionStatus::Cancelled;
        }
        match self.interruption.check() {
            Some(InterruptionSignal::Stop) => return ExecutionStatus::Cancelled,
            Some(InterruptionSignal::Pause) => return ExecutionStatus::Paused,
            _ => {}
        }
        ExecutionStatus::Running
    }
}

#[async_trait::async_trait]
impl ExecutionEntity for AgentLoopEntity {
    fn id(&self) -> &Id {
        &self.id
    }

    fn status(&self) -> ExecutionStatus {
        if let Ok(state) = self.state.try_read() {
            return state.status();
        }
        self.sync_status()
    }

    fn is_running(&self) -> bool {
        matches!(self.status(), ExecutionStatus::Running)
    }

    fn is_paused(&self) -> bool {
        matches!(self.status(), ExecutionStatus::Paused)
    }

    fn is_completed(&self) -> bool {
        matches!(self.status(), ExecutionStatus::Completed)
    }

    fn is_failed(&self) -> bool {
        matches!(self.status(), ExecutionStatus::Failed)
    }

    fn is_cancelled(&self) -> bool {
        matches!(
            self.status(),
            ExecutionStatus::Cancelled | ExecutionStatus::Stopped
        )
    }

    async fn pause(&self) -> Result<(), wf_execution_shared::error::ExecutionSharedError> {
        AgentLoopStateTransitor::pause_agent_loop(self, self.event_bus().as_deref())
            .await
            .map_err(|e| ExecutionSharedError::StateError(e.to_string()))?;
        self.interruption.pause()?;
        self.start_pause_timeout();
        Ok(())
    }

    async fn resume(&self) -> Result<(), wf_execution_shared::error::ExecutionSharedError> {
        self.cancel_pause_timeout();
        AgentLoopStateTransitor::resume_agent_loop(self, self.event_bus().as_deref())
            .await
            .map_err(|e| ExecutionSharedError::StateError(e.to_string()))?;
        self.interruption.resume()?;
        Ok(())
    }

    async fn stop(&self) -> Result<(), wf_execution_shared::error::ExecutionSharedError> {
        if self.status().is_terminal() {
            return Ok(());
        }
        AgentLoopStateTransitor::cancel_agent_loop(self, self.event_bus().as_deref())
            .await
            .map_err(|e| ExecutionSharedError::StateError(e.to_string()))?;
        self.interruption.stop()?;
        self.cancellation.cancel();
        Ok(())
    }

    async fn abort(&self) {
        self.cancellation.cancel();
    }

    fn get_abort_signal(&self) -> tokio_util::sync::CancellationToken {
        self.cancellation.clone()
    }

    fn get_hierarchy_depth(&self) -> u32 {
        self.hierarchy.depth()
    }

    fn get_root_execution_id(&self) -> Option<Id> {
        Some(self.hierarchy.root_execution_id())
    }

    fn get_ancestors(&self) -> Vec<Id> {
        self.hierarchy.ancestors()
    }

    fn hierarchy_manager(&self) -> Option<Arc<wf_core::hierarchy::ExecutionHierarchyManager>> {
        Some(self.hierarchy.clone())
    }
}

impl AgentLoopEntity {
    /// Attach the capacity-gate permit to this entity (registration path).
    pub fn set_gate_permit(&self, permit: Option<GatePermit>) {
        *wf_common::lock::write_ok(self.gate_permit.write()) = permit;
    }

    /// Detach and return the capacity-gate permit; dropping it releases the
    /// concurrency slot.
    pub fn take_gate_permit(&self) -> Option<GatePermit> {
        wf_common::lock::write_ok(self.gate_permit.write()).take()
    }

    /// Release the capacity-gate permit immediately (terminal transition or
    /// failed placeholder registration).
    pub fn release_gate_permit(&self) {
        drop(self.take_gate_permit());
    }

    /// Install the parent-stream observer for the duration of a streaming
    /// run. Runs without a stream never carry one, so dispatch paths that
    /// only hold the entity stay silent.
    pub fn set_subagent_tx(
        &self,
        tx: tokio::sync::mpsc::Sender<wf_types::events::ExecutionStreamEvent>,
    ) {
        *wf_common::lock::write_ok(self.subagent_tx.write()) = Some(tx);
    }

    /// Drop the parent-stream observer once the run settles, so the
    /// forwarding task can exit instead of outliving the loop.
    pub fn clear_subagent_tx(&self) {
        wf_common::lock::write_ok(self.subagent_tx.write()).take();
    }

    /// The parent-stream observer of this loop, when it runs streaming.
    pub fn subagent_tx(
        &self,
    ) -> Option<tokio::sync::mpsc::Sender<wf_types::events::ExecutionStreamEvent>> {
        wf_common::lock::read_ok(self.subagent_tx.read()).clone()
    }

    /// Register a pause timeout: if the loop stays paused beyond
    /// `max_pause_duration` the interruption state is stopped.
    fn start_pause_timeout(&self) {
        let Some(max_pause) = self.max_pause_duration else {
            return;
        };
        if max_pause == 0 {
            return;
        }
        self.clear_pause_timeout();
        let interruption = self.interruption.clone();
        let timeout_expired = self.timeout_expired.clone();
        let agent_loop_id = self.id.clone();
        let execution_id = self.id.to_string();
        let metrics = self.timeout_metrics.clone();
        if let Some(ref metrics) = metrics {
            metrics.record_registration("agent_pause", max_pause as f64, &execution_id);
        }
        let registered_at = std::time::Instant::now();
        let handle = self.timeout_manager.register(
            format!("pause-{}", self.id),
            std::time::Duration::from_millis(max_pause),
            move || {
                tracing::warn!(
                    agent_loop_id = %agent_loop_id,
                    max_pause_duration = max_pause,
                    "Agent loop pause timeout exceeded, stopping execution"
                );
                if let Some(ref metrics) = metrics {
                    metrics.record_expiration(
                        "agent_pause",
                        registered_at.elapsed().as_millis() as f64,
                        &execution_id,
                    );
                }
                timeout_expired.store(true, std::sync::atomic::Ordering::SeqCst);
                let _ = interruption.stop();
            },
        );
        *wf_common::lock::write_ok(self.pause_timeout_handle.write()) = Some(handle);
    }

    fn cancel_pause_timeout(&self) {
        let had_handle = self.clear_pause_timeout();
        if had_handle {
            if let Some(ref metrics) = self.timeout_metrics {
                metrics.record_cancellation("agent_pause", "resume", &self.id.to_string());
            }
        }
    }

    fn clear_pause_timeout(&self) -> bool {
        let had_handle = wf_common::lock::write_ok(self.pause_timeout_handle.write())
            .take()
            .is_some();
        self.timeout_manager.cancel(&format!("pause-{}", self.id));
        had_handle
    }
}

impl AgentLoopEntity {
    /// Buffer a runtime append input. `mode` overrides the run's default
    /// append mode when provided. The audit source and submission time are
    /// stored with the text so drain-time events stay consistent.
    pub async fn append_runtime_input(
        &self,
        text: String,
        mode: Option<AgentAppendMode>,
        source: String,
        submitted_at: i64,
    ) -> AgentAppendMode {
        let resolved = match mode {
            Some(m) => m,
            None => *self.append_mode.lock().await,
        };
        let input = RuntimeInput {
            text,
            source,
            submitted_at,
        };
        if resolved == AgentAppendMode::Steering {
            self.steering_inputs.lock().await.push(input);
        } else {
            self.followup_inputs.lock().await.push(input);
        }
        resolved
    }

    pub async fn set_append_mode(&self, mode: AgentAppendMode) {
        *self.append_mode.lock().await = mode;
    }

    pub async fn append_mode(&self) -> AgentAppendMode {
        *self.append_mode.lock().await
    }

    pub async fn convert_pending_to_steering(&self) {
        let mut followups = self.followup_inputs.lock().await;
        let mut steering = self.steering_inputs.lock().await;
        steering.append(&mut *followups);
        followups.clear();
    }

    pub async fn drain_steering_inputs(&self) -> Vec<RuntimeInput> {
        let mut buf = self.steering_inputs.lock().await;
        std::mem::take(&mut *buf)
    }

    pub async fn drain_followup_inputs(&self) -> Vec<RuntimeInput> {
        let mut buf = self.followup_inputs.lock().await;
        std::mem::take(&mut *buf)
    }

    pub async fn pending_append_counts(&self) -> (usize, usize) {
        let s = self.steering_inputs.lock().await.len();
        let f = self.followup_inputs.lock().await.len();
        (s, f)
    }
}

impl wf_execution_shared::execution_loop::HasInterruption for AgentLoopEntity {
    fn interruption(&self) -> &InterruptionState {
        &self.interruption
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn manual_compaction_requires_a_bound_engine() {
        let entity = AgentLoopEntity::new(Id::from("exec-compact-1".to_string()));
        assert!(!entity.has_compaction_engine());
        assert!(entity.compact_now("test").await.is_none());

        let engine = Arc::new(wf_execution_shared::compaction::builtin::BuiltinEngine);
        entity.bind_compaction(
            engine,
            wf_types::config::limits::CompactionLimits::default(),
        );
        assert!(entity.has_compaction_engine());
        let result = entity.compact_now("test").await;
        assert!(matches!(
            result,
            Some(Ok(wf_execution_shared::CompactionOutcome::Noop))
        ));
    }

    #[test]
    fn general_outer_ids_are_unique_within_a_run() {
        let entity = AgentLoopEntity::new(Id::from("exec-1".to_string()));
        let first = entity.next_general_outer_id();
        let second = entity.next_general_outer_id();
        assert_ne!(first, second);
        assert!(first.starts_with("general-exec-1-"));
        assert!(second.starts_with("general-exec-1-"));
    }

    /// A shutdown converge calls `stop()` on live entities, which must
    /// settle them as `Cancelled` (not `Running`/`Failed`) so a host quit
    /// leaves no spurious error records. This is the state move the graceful
    /// shutdown path relies on.
    #[tokio::test]
    async fn stop_settles_live_entity_as_cancelled() {
        use wf_execution_shared::types::execution_entity::ExecutionEntity;

        let entity = AgentLoopEntity::new(Id::from("shutdown-cancel".to_string()));
        assert!(!entity.is_cancelled());
        entity.stop().await.expect("stop succeeds once");
        assert!(
            entity.is_cancelled(),
            "stop must settle the entity as Cancelled"
        );
        // Idempotent: a second stop on a terminal entity is a no-op.
        entity.stop().await.expect("second stop is idempotent");
        assert!(entity.is_cancelled());
    }
}
