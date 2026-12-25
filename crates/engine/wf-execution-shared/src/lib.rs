pub mod acp_permission;
pub mod agent_prompt;
pub mod approval;
pub mod checkpoint_scope;
pub mod compaction;
pub mod context;
pub mod context_store;
pub mod conversation_session;
pub mod error;
pub mod event_metrics_bridge;
pub mod execution_loop;
pub mod execution_state;
pub mod fold_operation;
pub mod fork;
pub mod handler;
pub mod hooks;
pub mod ingest_preprocess;
pub mod interaction;
pub mod interactive_script_session;
pub mod interruption;
pub mod message_ops;
pub mod messaging_impl;
pub mod middleware;
pub mod recap;
pub mod script_router;
pub mod single_shot;
pub mod title;
pub mod token_events;
pub mod token_tracker;
pub mod types;

pub use acp_permission::acp_permission_decider;
pub use approval::{ToolApprovalHandler, ToolApprovalRequest, ToolApprovalResult};
pub use checkpoint_scope::CheckpointScope;
pub use context::{
    cap_metadata_value, metadata_map_to_value, metadata_value_to_map, node_metadata,
    record_agent_loop_binding, ExecutorContext, NodeExecutionContext, NodeExecutionResult,
    NodeInputShape,
};
pub use error::{ExecutionSharedError, ExecutionSharedResult, InterruptionKind};
pub use event_metrics_bridge::EventMetricsBridge;
pub use execution_loop::{
    is_pause_signal, is_paused, is_stop_signal, is_stopped, wait_for_resume, HasInterruption,
    LoopDecision,
};
pub use execution_state::ExecutionStateManager;
pub use fold_operation::{execute_fold, FoldOutcome, FoldParams};
pub use fork::{BranchRecord, BranchStatus, ForkChildStatus, ForkRegistry};
pub use handler::{NodeHandler, NodeHandlerRegistry};
pub use hooks::{
    evaluate_hook_condition, filter_and_sort_hooks, fire, publish_hook_audit_event, HandlerResult,
    HookContext, HookHandler, HookHandlerRegistry, HookOutcome,
};
pub use interruption::{
    check_execution_interruption, combine_cancellation_tokens, execute_with_interruption_handling,
    iterate_with_interruption_handling,
};
pub use middleware::{
    MiddlewareChain, MiddlewareEnvelope, MiddlewareError, MiddlewarePort, MiddlewarePurpose,
    MiddlewareRun,
};
pub use types::{ExecutionInstance, ExecutionKind};
pub use wf_shell::background_task::{
    background_task_registry, BackgroundTask, BackgroundTaskRegistry, BackgroundTaskStatus,
};
// Conversation and token-usage engine contract: session state, message-array
// operations, usage tracking and event builders relocated from the LLM
// transport crate, which now only owns transport, config and estimation.
pub use compaction::{
    build_compaction_engine, build_compaction_engine_with_config, has_compaction_engine,
    recompute_shrink_proof, register_compaction_engine, registered_compaction_engines,
    unregister_compaction_engine, validate_replacement, CompactionCall, CompactionEngine,
    CompactionEngineError, CompactionEngineFactory, CompactionEngineResult, CompactionOutcome,
    EngineCapabilities, ManualRequest, NoopProgressSink, ProgressSink, Replacement, ShrinkProof,
    TracingProgressSink, ViewPlan, BUILTIN_ENGINE_NAME, ECONOMIC_ENGINE_NAME, ENGINE_API_VERSION,
};
pub use compaction::{
    build_plan, builtin_compaction_limits, compaction_ratios_valid, compaction_strategy_name,
    context_budget_from_profile, context_budget_from_window,
    context_budget_from_window_with_percent, context_budget_percent_from_metadata,
    decide_compaction, is_builtin_strategy, is_single_summary_strategy, outcomes_match_plan,
    plan_covers_snapshot, process_compaction_limits, rebuild_after_truncate, recompute_block_sizes,
    resolve_compaction_thresholds, resolve_effective_compaction_limits,
    set_process_compaction_limits, should_emit_workflow_hot, stateless_plan_for_estimate,
    strategy_workflow_ids, sync_blocks, workflow_emit_line, BlockOutcome, CompactionDecision,
    CompactionMode, CompactionPlan, CompactionPlanItem, CompactionThresholds,
    BUILTIN_COMPRESSION_STRATEGY_NAME, CONTEXT_BUDGET_METADATA_KEY, CONTEXT_BUDGET_PERCENT,
    H_TARGET_RATIO_DEFAULT, K_REPRESS_DEFAULT, REASON_ALL_BLOCKS_SMALL, REASON_HARD_LIMIT,
    REASON_NO_COMPRESSIBLE_TARGET, REASON_POST_COMPACT_STILL_HIGH, RECENT_RAW_TURNS_DEFAULT,
    R_MIN_RANGE_DEFAULT, R_REPRESS_DEFAULT, SINGLE_SUMMARY_STRATEGY_NAME, T_COMPACT_RATIO_DEFAULT,
    T_HANDOFF_RATIO_DEFAULT, T_HARD_RATIO_DEFAULT,
};
pub use compaction::{EconomicAssessment, EconomicEngine, EconomicPolicy};
pub use context_store::{
    annotate_compression_audit, apply_calibration_bias, array_mark_emitted, array_should_emit,
    array_version_of, build_preflight_warning_event, build_stale_discarded_event, check_anchor,
    classify_signal_outcome, compression_event, compression_request, deliver_compression_signal,
    dispatch_compression_signal, dynamic_request_overhead, find_compression_failure,
    flight_expired, forced_stateless_plan, hot_estimate_with_shared_dynamic,
    install_compression_budgets, over_budget, reader_hot, refine_request_estimate,
    regular_emit_allowed, report_forced_no_taker, report_no_taker, request_hot_estimate,
    settle_compression_anchor, settle_parking_message, should_emit_hot, signal_anchors_flight,
    stable_projection, still_over_budget_park_message, unknown_window_holds, writer_hot,
    CompressionSettleOutcome, CompressionSignalOutcome, CompressionSignalRequest,
    RefinedRequestEstimate, SignalDisposition, WritebackOp,
};
pub use conversation_session::compression::HandoffLifecycle;
pub use conversation_session::{ConversationSession, ConversationState, CONVERSATION_CONTEXT_ID};
pub use ingest_preprocess::{
    approx_tokens, blake3_hex, classify_tool, distill_tool_output, distill_tool_output_economic,
    file_pointer_text, IngestEconomics, ToolOutputKind, ARCHIVE_REF_KEY, ARCHIVE_REF_PREFIX,
};
pub use message_ops::{
    apply as apply_message_operation, extract_by_role, is_agent_safe, merge_compressed_with_tail,
    select_tail_start,
};
pub use script_router::{RoutedScriptResult, ScriptRouter};
pub use single_shot::{
    collect_tool_calls, execute_allowlisted_tools, generate_text_once, generate_with_tools_once,
    summarize_once, SingleShotOutcome, SingleShotToolExecution, MAX_SINGLE_SHOT_TOOL_CALLS,
};
pub use token_events::{
    build_context_compression_completed_event, build_context_compression_discarded_event,
    build_context_compression_failed_event, build_context_compression_requested_event,
    build_context_compression_routed_event, build_conversation_writeback_completed_event,
    build_llm_failed_event, build_llm_requested_event, build_llm_responded_event,
    build_llm_stream_aborted_event, build_llm_stream_error_event, build_token_limit_exceeded_event,
    build_token_usage_warning_event, compression_request_hook_data, compression_routed_messages,
    compression_routed_plan, compression_routed_token_estimation, compression_run_id,
    compression_settle_timeout_ms, effective_settle_timeout_ms, is_compression_routed_event,
    is_stream_abort, match_compression_failure, set_compression_run_id,
    set_compression_settle_timeout_ms, CompressionAttachment, CompressionFailureMatch,
    ContextCompressionCompleted, ContextCompressionCompletedMeta, ContextCompressionDiscardedMeta,
    ContextCompressionFailedMeta, ContextCompressionRequest, ContextCompressionRequestedMeta,
    ConversationWritebackCompletedMeta, TokenEventMetaError, TokenLimitExceededMeta,
    TokenUsageWarningMeta, COMPRESSION_SETTLE_POLL_MS, COMPRESSION_SIGNAL_HOOK_TYPE,
    COMPRESSION_TAKEOVER_HANDLER_NAME, DEFAULT_COMPRESSION_SETTLE_TIMEOUT_MS,
    DEFAULT_COMPRESSION_TAIL_KEEP, DEFAULT_TOKEN_WARNING_THRESHOLD, KEY_ARRAY_VERSION, KEY_BLOCKS,
    KEY_BUDGET_UNKNOWN, KEY_CANCELLED, KEY_COMPLETION_TOKENS, KEY_COMPRESSION_ATTEMPTS,
    KEY_COMPRESSION_DEPTH, KEY_COMPRESSION_ERROR, KEY_COMPRESSION_ROUTED, KEY_COMPRESSION_RUN_ID,
    KEY_CURRENT_VERSION, KEY_DEGRADED, KEY_DEGRADED_DROPPED, KEY_DISCARD_REASON, KEY_FORCED,
    KEY_INJECTED_MESSAGE_COUNT, KEY_MESSAGES, KEY_MESSAGE_COUNT, KEY_MODEL, KEY_NO_TAKER, KEY_PLAN,
    KEY_PLAN_COUNT, KEY_PROFILE_ID, KEY_PROMPT_TOKENS, KEY_STILL_OVER_BUDGET,
    KEY_STREAM_ABORT_REASON, KEY_STREAM_ERROR, KEY_TAIL_KEEP, KEY_TARGET_CONTEXT_ID,
    KEY_TOKENIZER_ID, KEY_TOKENS_AFTER, KEY_TOKENS_USED, KEY_TOKEN_COUNT_SOURCE,
    KEY_TOKEN_ESTIMATION, KEY_TOKEN_LIMIT, KEY_TOOL_COUNT, KEY_USAGE_PERCENTAGE,
    KEY_WRITEBACK_OPERATION, WRITEBACK_OPERATION_APPEND, WRITEBACK_OPERATION_REPLACE,
};
pub use token_tracker::{
    settle_failure_escalated, still_over_budget_escalated, CompressionFlight, RequestUsage,
    TokenTrackerState, TokenUsageTracker,
};
