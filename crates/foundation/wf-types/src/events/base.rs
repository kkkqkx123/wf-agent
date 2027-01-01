use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EventType {
    WorkflowExecutionStarted,
    WorkflowExecutionCompleted,
    WorkflowExecutionFailed,
    WorkflowExecutionPaused,
    WorkflowExecutionResumed,
    /// A debug-mode breakpoint froze the run before or after a node.
    /// Emitted only when debug breakpoints are armed; deployments never
    /// produce it. Payload carries execution, node, and position.
    WorkflowDebugBreakpointHit,
    /// A debug-paused run continued with an operator variable patch.
    /// Payload carries the resumed node and the patched variable names
    /// (never the values).
    WorkflowDebugResumed,
    WorkflowExecutionCancelled,
    WorkflowExecutionStateChanged,
    WorkflowExecutionForkStarted,
    WorkflowExecutionForkCompleted,
    WorkflowExecutionJoinStarted,
    WorkflowExecutionJoinConditionMet,
    WorkflowExecutionJoinCompleted,
    WorkflowExecutionJoinFailed,
    WorkflowExecutionCopyStarted,
    WorkflowExecutionCopyCompleted,
    NodeStarted,
    NodeCompleted,
    NodeFailed,
    NodeSkipped,
    NodeCustomEvent,
    ForkStarted,
    ForkBranchStarted,
    ForkBranchCompleted,
    ForkCompleted,
    TokenLimitExceeded,
    TokenUsageWarning,
    ContextCompressionRequested,
    ContextCompressionCompleted,
    /// A context compression run exhausted its retries without producing a
    /// usable summary. Consumers clear their in-flight compression record on
    /// this event; the emission guard stays so the same array version does
    /// not loop, and a newer version re-arms naturally.
    ContextCompressionFailed,
    /// A compression result arrived after its target array had moved past the
    /// emission version and was discarded without a write-back. The anchor is
    /// released and the emitter continues; this is normal concurrency, not a
    /// failure, and never parks the execution.
    ContextCompressionDiscarded,
    /// A triggered (nested) agent result was written back to the parent
    /// agent conversation (replace or append). Carries the anchor version
    /// the write-back was produced from; the conversation consumer applies
    /// it only while the session is still at that version.
    ConversationWritebackCompleted,
    MessageAdded,
    MessageContextUpdated,
    NotificationSent,
    ToolCallStarted,
    ToolCallCompleted,
    ToolCallFailed,
    ToolCallBlocked,
    ToolAdded,
    ToolVisibilityChanged,
    ConversationStateChanged,
    Error,
    CheckpointCreated,
    CheckpointRestored,
    CheckpointDeleted,
    CheckpointFailed,
    SubgraphStarted,
    SubgraphCompleted,
    TriggeredSubgraphStarted,
    TriggeredSubgraphCompleted,
    TriggeredSubgraphFailed,
    VariableChanged,
    ToolApprovalRequested,
    ToolApprovalResponded,
    ToolApprovalFailed,
    FollowupQuestionRequested,
    FollowupQuestionResponded,
    FollowupQuestionFailed,
    LlmStreamAborted,
    LlmStreamError,
    /// A non-streaming LLM request was issued (online visibility).
    LlmRequested,
    /// A non-streaming LLM request completed successfully.
    LlmResponded,
    /// A non-streaming LLM request failed.
    LlmFailed,
    /// A failed LLM request was scheduled for retry (emission position: the
    /// retry loop in `LlmClientImpl`, after the budget check and before the
    /// delay). Metadata carries the retry payload (`attempt`, `max_retries`,
    /// `delay_ms`, `reason`; see `RetryAttemptDescriptor::event_metadata`).
    /// Observable: trigger templates subscribe for post-hoc side effects;
    /// sync observation uses hook handlers and gating uses approval.
    LlmRetryScheduled,
    SkillLoadStarted,
    SkillLoadCompleted,
    SkillLoadFailed,
    AsyncCompletionRegistered,
    AsyncCompletionTriggered,
    AsyncCompletionErrorTriggered,
    AsyncCompletionFailed,
    AsyncCompletionCleanedUp,
    AgentStarted,
    AgentCompleted,
    AgentTurnStarted,
    AgentTurnCompleted,
    AgentMessageStarted,
    AgentMessageCompleted,
    AgentToolExecutionStarted,
    AgentToolExecutionCompleted,
    TimeoutRegistered,
    TimeoutExpired,
    TimeoutCancelled,
    TimeoutWarning,
    AgentIterationStarted,
    AgentIterationCompleted,
    HookTriggered,
    AgentPaused,
    AgentCancelled,
    AgentResumed,
    AgentFailed,
    ExecutionPaused,
    ExecutionCancelled,
    ExecutionResumed,
    ProgressiveToolExecutionStart,
    ProgressiveToolExecutionEnd,
    ToolQueueUpdate,
    ToolApprovalAnnotated,
    NodeSyncStarted,
    NodeSyncCompleted,
    NodeSyncFailed,
    AttemptCompletion,
    ExecutionStopped,
    AgentSteeringInjected,
    AgentFollowupQueued,
    WorkflowExecutionTriggered,
    WorkflowExecutionSubgraphStarted,
    WorkflowExecutionSubgraphCompleted,
    LlmStreamChunk,
    LlmStreamDone,
    ToolCallEdited,
    ToolCallApproved,
    ToolCallDenied,
    ToolConfigUpdated,
    ScriptStarted,
    ScriptCompleted,
    ScriptFailed,
    AllBranchesCompleted,
    Heartbeat,
    SystemMaintenance,
    CheckpointRestoreStarted,
    CheckpointRestoreCompleted,
    /// A file change was recorded into a file-checkpoint actor partition
    /// (agent edit / manual edit / merge). The event payload carries the
    /// `DeltaSummary` (file / source / timestamp).
    CheckpointFileChanged,
    /// An actor submission was copied to a review ref and marked pending.
    /// The payload carries the actor and the review head commit.
    CheckpointReviewSubmitted,
    /// A pending approval left the pending state (approved via merge or
    /// rejected). The payload carries the actor, the decision and the
    /// resulting commit.
    CheckpointApprovalResolved,
    /// A merge produced conflicts (marker strategy applied).
    CheckpointMergeConflicted,
    /// A file-checkpoint garbage collection run completed. The event
    /// payload carries the `GcStats` (removed checkpoints / snapshots).
    CheckpointGcCompleted,
    ExecutionTimeoutWarning,
    ExecutionTimeoutExpired,
    ShellSessionCreated,
    ShellCommandStarted,
    ShellOutputReceived,
    ShellCommandCompleted,
    ShellSessionTerminated,
    /// A node terminal failure matched an error route and control jumps to
    /// the branch target instead of interrupting the execution. The payload
    /// carries only the error summary (category, message prefix, source and
    /// target nodes, attempts).
    WorkflowErrorBranchTaken,
    /// An error route entered a suspend point: the execution parks for
    /// external handling and resumes from the branch target.
    WorkflowErrorBranchSuspended,
    /// A suspended error branch resumed from its branch target.
    WorkflowErrorBranchResumed,
    /// An externally submitted workflow variable injection was applied at a
    /// node boundary. Metadata carries `variable_name`, `new_value`,
    /// `old_value` (when present), `source`, `submitted_at`, `applied_at`,
    /// `policy` and `boundary_node_id`.
    WorkflowVariableInjected,
    /// A PTY terminal session stopped producing output: process exit, idle
    /// reclaim or explicit removal. Metadata carries `session_id`, `exit_code`
    /// and `reason` (process/idle/removed).
    PtyExited,
    /// A definition editing lease changed hands: acquired, released or
    /// expired. Metadata carries `kind` (workflow/agent), `definition_id`,
    /// `action` (acquired/released/expired) and the holder identity. Pushes
    /// only carry the transition; holders re-read the lease over REST.
    DefinitionLockChanged,
    /// A formal definition was saved or deleted. Metadata carries `kind`,
    /// `definition_id` and `action` (saved/deleted). Pushes only carry the
    /// transition; readers re-fetch the definition and its impact over REST.
    DefinitionChanged,
    /// The git workbench state changed through the server write entry.
    /// Metadata carries `source` (action/watch) and the triggering action
    /// name. Pushes only carry the transition; the fingerprint stays the
    /// cheap change guard over REST.
    GitChanged,
    /// A git network operation emitted one progress line. Metadata carries
    /// `source` (action-progress), the triggering `action`, the client
    /// `progress_key` correlating the stream, the raw `line` text and
    /// whether the command finished (`done`). Progress is observable-only:
    /// never persisted, never replayed; completion is still announced by
    /// the action response and a GitChanged transition.
    GitProgress,
    /// A git network operation asked for an interactive credential or host
    /// key answer. Metadata carries `request_id`, `prompt`, `kind`
    /// (username/password/passphrase/confirm/text), `directory` and `source`.
    /// The client answers through the `askpass.respond` git action.
    GitAskpass,
    /// A conversation-tree turn started generating: the user node is already
    /// in the tree, the reply is `Pending`. Metadata carries `turn_id`,
    /// `node_id` and the parent node.
    ConversationTurnStarted,
    /// A conversation-tree turn converged: the reply is written and the tree
    /// is at the version the event carries. Metadata carries `turn_id`,
    /// `node_id`, `message_id` and the usage block.
    ConversationTurnCompleted,
    /// A conversation-tree turn ended without a usable reply (failure or
    /// cancellation). Metadata carries `turn_id`, `node_id`, `error` and
    /// `reason` (`failed` or `cancelled`).
    ConversationTurnFailed,
    /// The tree shape or one node's content changed. Metadata carries
    /// `version`, `change` and the affected `node_id`.
    ConversationTreeChanged,
    /// The set of stale answers changed. Metadata carries `version`, `total`
    /// and the `nodes` list with per-node positions.
    ConversationDirtyChanged,
    /// A stepping run started. Metadata carries `job_id`, `mode` and the
    /// planned node list.
    ConversationStepStarted,
    /// A stepping run ended. Metadata carries `job_id`, `reason`, the number
    /// of regenerated steps and the final node.
    ConversationStepCompleted,
    /// A read-only tool round executed one allow-listed tool during a
    /// conversation-tree turn. Metadata carries `turn_id`, `node_id`,
    /// `tool_name`, `call_id` and `success`.
    ConversationTurnTool,
    /// A pooled language-server subprocess started for one session.
    /// Metadata carries `session_id`, `server_id`, `language_id`, `root`
    /// and `pid`. Observable only: consumers re-read session state over
    /// the LSP REST surface when they need more than the transition.
    LspServerStarted,
    /// A pooled language-server subprocess exited (crash or orderly
    /// stop). Metadata carries `session_id`, `server_id`,
    /// `language_id`, `root` and `reason`. Observable only.
    LspServerExited,
    /// The accepted diagnostics set for one document changed. Metadata
    /// carries `session_id`, `server_id`, `uri` (browser-facing) and
    /// `count`. Observable only: the Problems panel reads the snapshot
    /// over REST on first paint and after a dropped push.
    LspDiagnosticsChanged,
    /// A file write observed that another session, human editor or external
    /// process changed the target after this execution's observation. Metadata
    /// carries the structured conflict notice (never file content).
    WorkspaceFileConflict,
    /// A command resource lock changed state (waiting/acquired/released/
    /// timed_out/cancelled). Metadata carries workspace, action, resources,
    /// holder session/execution and wait duration.
    WorkspaceLockChanged,
    /// A workspace session registered, updated or left. Metadata carries the
    /// session info (id, title, mode, active state, workspace root).
    WorkspaceSessionChanged,
    /// A tracked file change advanced the workspace change epoch. Metadata
    /// carries workspace root, epoch and the change summary.
    WorkspaceChangeRecorded,
}

impl EventType {
    /// Canonical SCREAMING_SNAKE_CASE serialized name of the event type.
    ///
    /// Mirrors the serde `rename_all = "SCREAMING_SNAKE_CASE"` representation
    /// so consumers can match typed events against string-configured
    /// conditions without a serialization round trip.
    pub fn as_str(&self) -> &'static str {
        match self {
            EventType::WorkflowExecutionStarted => "WORKFLOW_EXECUTION_STARTED",
            EventType::WorkflowExecutionCompleted => "WORKFLOW_EXECUTION_COMPLETED",
            EventType::WorkflowExecutionFailed => "WORKFLOW_EXECUTION_FAILED",
            EventType::WorkflowExecutionPaused => "WORKFLOW_EXECUTION_PAUSED",
            EventType::WorkflowExecutionResumed => "WORKFLOW_EXECUTION_RESUMED",
            EventType::WorkflowDebugBreakpointHit => "WORKFLOW_DEBUG_BREAKPOINT_HIT",
            EventType::WorkflowDebugResumed => "WORKFLOW_DEBUG_RESUMED",
            EventType::WorkflowExecutionCancelled => "WORKFLOW_EXECUTION_CANCELLED",
            EventType::WorkflowExecutionStateChanged => "WORKFLOW_EXECUTION_STATE_CHANGED",
            EventType::WorkflowExecutionForkStarted => "WORKFLOW_EXECUTION_FORK_STARTED",
            EventType::WorkflowExecutionForkCompleted => "WORKFLOW_EXECUTION_FORK_COMPLETED",
            EventType::WorkflowExecutionJoinStarted => "WORKFLOW_EXECUTION_JOIN_STARTED",
            EventType::WorkflowExecutionJoinConditionMet => "WORKFLOW_EXECUTION_JOIN_CONDITION_MET",
            EventType::WorkflowExecutionJoinCompleted => "WORKFLOW_EXECUTION_JOIN_COMPLETED",
            EventType::WorkflowExecutionJoinFailed => "WORKFLOW_EXECUTION_JOIN_FAILED",
            EventType::WorkflowExecutionCopyStarted => "WORKFLOW_EXECUTION_COPY_STARTED",
            EventType::WorkflowExecutionCopyCompleted => "WORKFLOW_EXECUTION_COPY_COMPLETED",
            EventType::NodeStarted => "NODE_STARTED",
            EventType::NodeCompleted => "NODE_COMPLETED",
            EventType::NodeFailed => "NODE_FAILED",
            EventType::NodeSkipped => "NODE_SKIPPED",
            EventType::NodeCustomEvent => "NODE_CUSTOM_EVENT",
            EventType::ForkStarted => "FORK_STARTED",
            EventType::ForkBranchStarted => "FORK_BRANCH_STARTED",
            EventType::ForkBranchCompleted => "FORK_BRANCH_COMPLETED",
            EventType::ForkCompleted => "FORK_COMPLETED",
            EventType::TokenLimitExceeded => "TOKEN_LIMIT_EXCEEDED",
            EventType::TokenUsageWarning => "TOKEN_USAGE_WARNING",
            EventType::ContextCompressionRequested => "CONTEXT_COMPRESSION_REQUESTED",
            EventType::ContextCompressionCompleted => "CONTEXT_COMPRESSION_COMPLETED",
            EventType::ContextCompressionFailed => "CONTEXT_COMPRESSION_FAILED",
            EventType::ContextCompressionDiscarded => "CONTEXT_COMPRESSION_DISCARDED",
            EventType::ConversationWritebackCompleted => "CONVERSATION_WRITEBACK_COMPLETED",
            EventType::MessageAdded => "MESSAGE_ADDED",
            EventType::MessageContextUpdated => "MESSAGE_CONTEXT_UPDATED",
            EventType::NotificationSent => "NOTIFICATION_SENT",
            EventType::ToolCallStarted => "TOOL_CALL_STARTED",
            EventType::ToolCallCompleted => "TOOL_CALL_COMPLETED",
            EventType::ToolCallFailed => "TOOL_CALL_FAILED",
            EventType::ToolCallBlocked => "TOOL_CALL_BLOCKED",
            EventType::ToolAdded => "TOOL_ADDED",
            EventType::ToolVisibilityChanged => "TOOL_VISIBILITY_CHANGED",
            EventType::ConversationStateChanged => "CONVERSATION_STATE_CHANGED",
            EventType::Error => "ERROR",
            EventType::CheckpointCreated => "CHECKPOINT_CREATED",
            EventType::CheckpointRestored => "CHECKPOINT_RESTORED",
            EventType::CheckpointDeleted => "CHECKPOINT_DELETED",
            EventType::CheckpointFailed => "CHECKPOINT_FAILED",
            EventType::SubgraphStarted => "SUBGRAPH_STARTED",
            EventType::SubgraphCompleted => "SUBGRAPH_COMPLETED",
            EventType::TriggeredSubgraphStarted => "TRIGGERED_SUBGRAPH_STARTED",
            EventType::TriggeredSubgraphCompleted => "TRIGGERED_SUBGRAPH_COMPLETED",
            EventType::TriggeredSubgraphFailed => "TRIGGERED_SUBGRAPH_FAILED",
            EventType::VariableChanged => "VARIABLE_CHANGED",
            EventType::ToolApprovalRequested => "TOOL_APPROVAL_REQUESTED",
            EventType::ToolApprovalResponded => "TOOL_APPROVAL_RESPONDED",
            EventType::ToolApprovalFailed => "TOOL_APPROVAL_FAILED",
            EventType::FollowupQuestionRequested => "FOLLOWUP_QUESTION_REQUESTED",
            EventType::FollowupQuestionResponded => "FOLLOWUP_QUESTION_RESPONDED",
            EventType::FollowupQuestionFailed => "FOLLOWUP_QUESTION_FAILED",
            EventType::LlmStreamAborted => "LLM_STREAM_ABORTED",
            EventType::LlmStreamError => "LLM_STREAM_ERROR",
            EventType::LlmRequested => "LLM_REQUESTED",
            EventType::LlmResponded => "LLM_RESPONDED",
            EventType::LlmFailed => "LLM_FAILED",
            EventType::LlmRetryScheduled => "LLM_RETRY_SCHEDULED",
            EventType::SkillLoadStarted => "SKILL_LOAD_STARTED",
            EventType::SkillLoadCompleted => "SKILL_LOAD_COMPLETED",
            EventType::SkillLoadFailed => "SKILL_LOAD_FAILED",
            EventType::AsyncCompletionRegistered => "ASYNC_COMPLETION_REGISTERED",
            EventType::AsyncCompletionTriggered => "ASYNC_COMPLETION_TRIGGERED",
            EventType::AsyncCompletionErrorTriggered => "ASYNC_COMPLETION_ERROR_TRIGGERED",
            EventType::AsyncCompletionFailed => "ASYNC_COMPLETION_FAILED",
            EventType::AsyncCompletionCleanedUp => "ASYNC_COMPLETION_CLEANED_UP",
            EventType::AgentStarted => "AGENT_STARTED",
            EventType::AgentCompleted => "AGENT_COMPLETED",
            EventType::AgentTurnStarted => "AGENT_TURN_STARTED",
            EventType::AgentTurnCompleted => "AGENT_TURN_COMPLETED",
            EventType::AgentMessageStarted => "AGENT_MESSAGE_STARTED",
            EventType::AgentMessageCompleted => "AGENT_MESSAGE_COMPLETED",
            EventType::AgentToolExecutionStarted => "AGENT_TOOL_EXECUTION_STARTED",
            EventType::AgentToolExecutionCompleted => "AGENT_TOOL_EXECUTION_COMPLETED",
            EventType::TimeoutRegistered => "TIMEOUT_REGISTERED",
            EventType::TimeoutExpired => "TIMEOUT_EXPIRED",
            EventType::TimeoutCancelled => "TIMEOUT_CANCELLED",
            EventType::TimeoutWarning => "TIMEOUT_WARNING",
            EventType::AgentIterationStarted => "AGENT_ITERATION_STARTED",
            EventType::AgentIterationCompleted => "AGENT_ITERATION_COMPLETED",
            EventType::HookTriggered => "HOOK_TRIGGERED",
            EventType::AgentPaused => "AGENT_PAUSED",
            EventType::AgentCancelled => "AGENT_CANCELLED",
            EventType::AgentResumed => "AGENT_RESUMED",
            EventType::AgentFailed => "AGENT_FAILED",
            EventType::ExecutionPaused => "EXECUTION_PAUSED",
            EventType::ExecutionCancelled => "EXECUTION_CANCELLED",
            EventType::ExecutionResumed => "EXECUTION_RESUMED",
            EventType::ProgressiveToolExecutionStart => "PROGRESSIVE_TOOL_EXECUTION_START",
            EventType::ProgressiveToolExecutionEnd => "PROGRESSIVE_TOOL_EXECUTION_END",
            EventType::ToolQueueUpdate => "TOOL_QUEUE_UPDATE",
            EventType::ToolApprovalAnnotated => "TOOL_APPROVAL_ANNOTATED",
            EventType::NodeSyncStarted => "NODE_SYNC_STARTED",
            EventType::NodeSyncCompleted => "NODE_SYNC_COMPLETED",
            EventType::NodeSyncFailed => "NODE_SYNC_FAILED",
            EventType::AttemptCompletion => "ATTEMPT_COMPLETION",
            EventType::ExecutionStopped => "EXECUTION_STOPPED",
            EventType::AgentSteeringInjected => "AGENT_STEERING_INJECTED",
            EventType::AgentFollowupQueued => "AGENT_FOLLOWUP_QUEUED",
            EventType::WorkflowExecutionTriggered => "WORKFLOW_EXECUTION_TRIGGERED",
            EventType::WorkflowExecutionSubgraphStarted => "WORKFLOW_EXECUTION_SUBGRAPH_STARTED",
            EventType::WorkflowExecutionSubgraphCompleted => {
                "WORKFLOW_EXECUTION_SUBGRAPH_COMPLETED"
            }
            EventType::LlmStreamChunk => "LLM_STREAM_CHUNK",
            EventType::LlmStreamDone => "LLM_STREAM_DONE",
            EventType::ToolCallEdited => "TOOL_CALL_EDITED",
            EventType::ToolCallApproved => "TOOL_CALL_APPROVED",
            EventType::ToolCallDenied => "TOOL_CALL_DENIED",
            EventType::ToolConfigUpdated => "TOOL_CONFIG_UPDATED",
            EventType::ScriptStarted => "SCRIPT_STARTED",
            EventType::ScriptCompleted => "SCRIPT_COMPLETED",
            EventType::ScriptFailed => "SCRIPT_FAILED",
            EventType::AllBranchesCompleted => "ALL_BRANCHES_COMPLETED",
            EventType::Heartbeat => "HEARTBEAT",
            EventType::SystemMaintenance => "SYSTEM_MAINTENANCE",
            EventType::CheckpointRestoreStarted => "CHECKPOINT_RESTORE_STARTED",
            EventType::CheckpointRestoreCompleted => "CHECKPOINT_RESTORE_COMPLETED",
            EventType::CheckpointFileChanged => "CHECKPOINT_FILE_CHANGED",
            EventType::CheckpointReviewSubmitted => "CHECKPOINT_REVIEW_SUBMITTED",
            EventType::CheckpointApprovalResolved => "CHECKPOINT_APPROVAL_RESOLVED",
            EventType::CheckpointMergeConflicted => "CHECKPOINT_MERGE_CONFLICTED",
            EventType::CheckpointGcCompleted => "CHECKPOINT_GC_COMPLETED",
            EventType::ExecutionTimeoutWarning => "EXECUTION_TIMEOUT_WARNING",
            EventType::ExecutionTimeoutExpired => "EXECUTION_TIMEOUT_EXPIRED",
            EventType::ShellSessionCreated => "SHELL_SESSION_CREATED",
            EventType::ShellCommandStarted => "SHELL_COMMAND_STARTED",
            EventType::ShellOutputReceived => "SHELL_OUTPUT_RECEIVED",
            EventType::ShellCommandCompleted => "SHELL_COMMAND_COMPLETED",
            EventType::ShellSessionTerminated => "SHELL_SESSION_TERMINATED",
            EventType::WorkflowErrorBranchTaken => "WORKFLOW_ERROR_BRANCH_TAKEN",
            EventType::WorkflowErrorBranchSuspended => "WORKFLOW_ERROR_BRANCH_SUSPENDED",
            EventType::WorkflowErrorBranchResumed => "WORKFLOW_ERROR_BRANCH_RESUMED",
            EventType::WorkflowVariableInjected => "WORKFLOW_VARIABLE_INJECTED",
            EventType::PtyExited => "PTY_EXITED",
            EventType::DefinitionLockChanged => "DEFINITION_LOCK_CHANGED",
            EventType::DefinitionChanged => "DEFINITION_CHANGED",
            EventType::GitChanged => "GIT_CHANGED",
            EventType::GitProgress => "GIT_PROGRESS",
            EventType::GitAskpass => "GIT_ASKPASS",
            EventType::ConversationTurnStarted => "CONVERSATION_TURN_STARTED",
            EventType::ConversationTurnCompleted => "CONVERSATION_TURN_COMPLETED",
            EventType::ConversationTurnFailed => "CONVERSATION_TURN_FAILED",
            EventType::ConversationTreeChanged => "CONVERSATION_TREE_CHANGED",
            EventType::ConversationDirtyChanged => "CONVERSATION_DIRTY_CHANGED",
            EventType::ConversationStepStarted => "CONVERSATION_STEP_STARTED",
            EventType::ConversationStepCompleted => "CONVERSATION_STEP_COMPLETED",
            EventType::ConversationTurnTool => "CONVERSATION_TURN_TOOL",
            EventType::LspServerStarted => "LSP_SERVER_STARTED",
            EventType::LspServerExited => "LSP_SERVER_EXITED",
            EventType::LspDiagnosticsChanged => "LSP_DIAGNOSTICS_CHANGED",
            EventType::WorkspaceFileConflict => "WORKSPACE_FILE_CONFLICT",
            EventType::WorkspaceLockChanged => "WORKSPACE_LOCK_CHANGED",
            EventType::WorkspaceSessionChanged => "WORKSPACE_SESSION_CHANGED",
            EventType::WorkspaceChangeRecorded => "WORKSPACE_CHANGE_RECORDED",
        }
    }
}

/// Parse an event type from its canonical SCREAMING_SNAKE_CASE name (the
/// `as_str()` representation), mirroring the serde rename rule. Used to
/// convert string-configured trigger conditions into typed subscriptions.
impl std::str::FromStr for EventType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let de =
            serde::de::value::StringDeserializer::<serde::de::value::Error>::new(s.to_string());
        Self::deserialize(de).map_err(|e| format!("unknown event type '{}': {}", s, e))
    }
}

/// Effect category of an event: whether losing it is acceptable and whether
/// it requires complete checking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventCategory {
    /// Record-only visibility: loss is acceptable, sampling and dropping are
    /// allowed, zero subscribers are legal.
    Observable,
    /// Requires downstream handling: loss is not acceptable, needs
    /// idempotency and a registered handler.
    Request,
    /// State has already changed: needs write-back, audit and version checks.
    Mutated,
}

impl EventCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            EventCategory::Observable => "observable",
            EventCategory::Request => "request",
            EventCategory::Mutated => "mutated",
        }
    }
}

impl EventType {
    /// Effect category of the event type.
    ///
    /// Unknown-adjacent generic types default to `Observable` so forward
    /// compatibility keeps the loosest checking.
    pub fn category(&self) -> EventCategory {
        match self {
            EventType::ContextCompressionRequested
            | EventType::ToolApprovalRequested
            | EventType::FollowupQuestionRequested
            | EventType::TimeoutExpired
            | EventType::ExecutionTimeoutExpired
            | EventType::AsyncCompletionTriggered
            | EventType::AsyncCompletionErrorTriggered => EventCategory::Request,
            EventType::VariableChanged
            | EventType::WorkflowVariableInjected
            | EventType::MessageAdded
            | EventType::MessageContextUpdated
            | EventType::ConversationWritebackCompleted
            | EventType::ContextCompressionCompleted
            | EventType::ContextCompressionFailed
            | EventType::ContextCompressionDiscarded
            | EventType::CheckpointCreated
            | EventType::CheckpointRestored
            | EventType::CheckpointDeleted
            | EventType::CheckpointFileChanged
            | EventType::CheckpointReviewSubmitted
            | EventType::CheckpointApprovalResolved
            | EventType::CheckpointMergeConflicted
            | EventType::WorkspaceFileConflict
            | EventType::WorkspaceLockChanged
            | EventType::WorkspaceSessionChanged
            | EventType::TriggeredSubgraphStarted
            | EventType::TriggeredSubgraphCompleted
            | EventType::TriggeredSubgraphFailed
            | EventType::ToolCallBlocked
            | EventType::ToolCallApproved
            | EventType::ToolCallDenied
            | EventType::ToolCallEdited => EventCategory::Mutated,
            _ => EventCategory::Observable,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BaseEvent {
    pub id: super::super::Id,
    pub r#type: EventType,
    pub timestamp: super::super::Timestamp,
    /// Secondary event discriminator.
    /// `NODE_CUSTOM_EVENT`-style events carry their concrete name here;
    /// trigger conditions match it alongside `event_type` when configured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<super::super::Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<super::super::Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_loop_id: Option<super::super::Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<super::super::Metadata>,
}

pub type EventListener = Box<dyn Fn(&BaseEvent) + Send + Sync>;

/// Read-only filter over stored audit events (e.g. `HOOK_TRIGGERED`).
/// Both fields are optional; an unset field matches everything. Execution
/// matching covers `execution_id` and `agent_loop_id` so loop-scoped audit
/// copies are found by the same execution identity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditEventFilter {
    pub execution_id: Option<String>,
    pub event_type: Option<String>,
}

impl AuditEventFilter {
    /// Whether `event` matches every set field.
    pub fn matches(&self, event: &BaseEvent) -> bool {
        if let Some(want) = &self.event_type {
            if event.r#type.as_str() != want {
                return false;
            }
        }
        if let Some(want) = &self.execution_id {
            let hit = event.execution_id.as_deref() == Some(want.as_str())
                || event.agent_loop_id.as_deref() == Some(want.as_str());
            if !hit {
                return false;
            }
        }
        true
    }

    /// Filter an audit event slice without copying the events.
    pub fn filter<'a>(&self, events: &'a [BaseEvent]) -> Vec<&'a BaseEvent> {
        events.iter().filter(|e| self.matches(e)).collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EventHandler {
    pub event_type: EventType,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ListenerOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<i32>,
    /// Per-listener timeout in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_cleanup: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_events_require_handling() {
        assert_eq!(
            EventType::ContextCompressionRequested.category(),
            EventCategory::Request
        );
        assert_eq!(
            EventType::ToolApprovalRequested.category(),
            EventCategory::Request
        );
    }

    #[test]
    fn mutated_events_require_write_back() {
        assert_eq!(
            EventType::VariableChanged.category(),
            EventCategory::Mutated
        );
        assert_eq!(
            EventType::ContextCompressionCompleted.category(),
            EventCategory::Mutated
        );
    }

    #[test]
    fn observability_events_skip_completeness_checks() {
        assert_eq!(
            EventType::HookTriggered.category(),
            EventCategory::Observable
        );
        assert_eq!(
            EventType::LlmStreamChunk.category(),
            EventCategory::Observable
        );
        assert_eq!(EventType::Heartbeat.category(), EventCategory::Observable);
    }

    #[test]
    fn retry_scheduled_event_is_observable_and_parseable() {
        assert_eq!(EventType::LlmRetryScheduled.as_str(), "LLM_RETRY_SCHEDULED");
        assert_eq!(
            EventType::LlmRetryScheduled.category(),
            EventCategory::Observable
        );
        let parsed: EventType = "LLM_RETRY_SCHEDULED".parse().expect("parse retry event");
        assert_eq!(parsed, EventType::LlmRetryScheduled);
    }

    fn audit_event(event_type: EventType, execution_id: &str) -> BaseEvent {
        BaseEvent {
            id: crate::Id::from("evt-1".to_string()),
            r#type: event_type,
            timestamp: 0,
            event_name: None,
            workflow_id: None,
            execution_id: Some(crate::Id::from(execution_id.to_string())),
            agent_loop_id: Some(crate::Id::from(execution_id.to_string())),
            metadata: None,
        }
    }

    #[test]
    fn audit_filter_matches_execution_and_type() {
        let events = vec![
            audit_event(EventType::HookTriggered, "exec-1"),
            audit_event(EventType::LlmFailed, "exec-1"),
            audit_event(EventType::HookTriggered, "exec-2"),
        ];
        let filter = AuditEventFilter {
            execution_id: Some("exec-1".to_string()),
            event_type: Some("HOOK_TRIGGERED".to_string()),
        };
        let matched = filter.filter(&events);
        assert_eq!(matched.len(), 1);

        let by_execution = AuditEventFilter {
            execution_id: Some("exec-1".to_string()),
            event_type: None,
        };
        assert_eq!(by_execution.filter(&events).len(), 2);

        let empty = AuditEventFilter::default();
        assert_eq!(empty.filter(&events).len(), 3);
    }
}
