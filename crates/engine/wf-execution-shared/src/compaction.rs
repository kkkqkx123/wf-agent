pub mod blocks;
pub mod budget;
pub mod builtin;
pub mod decision;
pub mod economic;
pub mod engine;
pub mod estimator;
pub mod observation;
pub mod plan;
pub mod registry;
pub mod shadow;
pub mod strategy;

#[cfg(test)]
mod tests;

pub use blocks::{rebuild_after_truncate, recompute_block_sizes, sync_blocks};
pub use budget::{
    builtin_compaction_limits, compaction_ratios_valid, context_budget_from_profile,
    context_budget_from_window, context_budget_from_window_with_percent,
    context_budget_percent_from_metadata, resolve_compaction_thresholds,
    resolve_summary_call_budget, should_emit_workflow_hot, stateless_plan_factor,
    workflow_emit_line, CONTEXT_BUDGET_METADATA_KEY, CONTEXT_BUDGET_PERCENT,
    H_TARGET_RATIO_DEFAULT, K_REPRESS_DEFAULT, PLAN_MAX_ITEMS_DEFAULT, RECENT_RAW_TURNS_DEFAULT,
    R_MIN_RANGE_DEFAULT, R_REPRESS_DEFAULT, SUMMARY_CALL_BUDGET_DEFAULT, SUMMARY_CALL_BUDGET_MAX,
    SUMMARY_CALL_BUDGET_MIN, T_COMPACT_RATIO_DEFAULT, T_HANDOFF_RATIO_DEFAULT,
    T_HARD_RATIO_DEFAULT,
};
pub use decision::{
    decide_compaction, CompactionDecision, REASON_ALL_BLOCKS_SMALL, REASON_HARD_LIMIT,
    REASON_NO_COMPRESSIBLE_TARGET, REASON_POST_COMPACT_STILL_HIGH,
};
pub use economic::{
    normalize_model_id, resolve_model_defaults, EconomicAssessment, EconomicEngine, EconomicPolicy,
    EffectiveEstimates, EstimatorSnapshot, ModelDefaults, RentSample, ECONOMIC_ENGINE_NAME,
};
pub use engine::{
    recompute_shrink_proof, validate_replacement, CompactionCall, CompactionEngine,
    CompactionEngineError, CompactionEngineFactory, CompactionEngineResult, CompactionOutcome,
    EngineCapabilities, ManualRequest, NoopProgressSink, ProgressSink, Replacement, ShrinkProof,
    TracingProgressSink, ViewPlan, BUILTIN_ENGINE_NAME, ENGINE_API_VERSION,
};
pub use estimator::{
    ReuseEstimator, INIT_COMPACT_OUT_TOKENS, INIT_FOLD_RATIO, INIT_OFFLOAD_ALPHA,
    INIT_OFFLOAD_BETA, INIT_REUSE_TAU, INIT_STEP_TOKENS, INIT_SUMMARY_RATIO,
};
pub use observation::archive_read_observations;
pub use plan::{
    build_plan, build_stateless_plan, outcomes_match_plan, plan_covers_snapshot,
    sanitize_directive, stateless_plan_for_estimate, CompactionPlan, DirectiveTooLong,
    DIRECTIVE_MAX_CHARS, DIRECTIVE_MAX_EST_TOKENS,
};
pub use registry::{
    build_compaction_engine, build_compaction_engine_with_config, has_compaction_engine,
    register_compaction_engine, registered_compaction_engines, unregister_compaction_engine,
};
pub use shadow::{ShadowEngine, ShadowRecord, ShadowRecorder};
pub use strategy::{
    compaction_strategy_name, is_builtin_strategy, is_single_summary_strategy,
    process_compaction_limits, resolve_effective_compaction_limits, set_process_compaction_limits,
    strategy_workflow_ids, BUILTIN_COMPRESSION_STRATEGY_NAME, SINGLE_SUMMARY_STRATEGY_NAME,
};
pub use wf_types::message::{
    BlockOutcome, CompactionMode, CompactionPlanItem, CompactionThresholds, FileReadEntry,
};
