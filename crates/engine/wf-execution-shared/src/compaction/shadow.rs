//! Shadow-mode wrapper for compaction engines.
//!
//! A shadow engine runs a second engine on the same call purely for
//! observability: the primary outcome drives the host exactly as if no
//! shadow existed, while the shadow outcome is compared and reported
//! through a recorder. This is how an execution that must stay bound to
//! one frozen engine can still measure how a candidate engine would
//! have decided — divergence rate first; realized savings cannot be
//! read off shadow data because the candidate's state trajectory would
//! have diverged from this point.
//!
//! Only the automatic entrance is shadowed. Manual and region requests
//! are operator actions; shadowing them would double summary-chain
//! accounting for no calibration value, so they pass through untouched.

use std::sync::Arc;

use async_trait::async_trait;
use wf_types::message::SeqRange;

use super::engine::{
    CompactionCall, CompactionEngine, CompactionEngineResult, CompactionOutcome,
    EngineCapabilities, ManualRequest, ProgressSink,
};

/// One shadow comparison. Outcome kinds are stable strings so recorders
/// can aggregate without depending on the outcome payloads.
#[derive(Debug, Clone, PartialEq)]
pub struct ShadowRecord {
    pub primary_engine: String,
    pub shadow_engine: String,
    pub primary_outcome: &'static str,
    pub shadow_outcome: &'static str,
    pub primary_freed_tokens: Option<u64>,
    pub shadow_freed_tokens: Option<u64>,
    pub divergent: bool,
}

/// Consumer for shadow comparisons. The registry wiring installs a
/// `tracing` recorder; tests and hosts that need counters pass their own.
pub type ShadowRecorder = Arc<dyn Fn(&ShadowRecord) + Send + Sync>;

fn outcome_kind(outcome: &CompactionOutcome) -> &'static str {
    match outcome {
        CompactionOutcome::Noop => "noop",
        CompactionOutcome::View(_) => "view",
        CompactionOutcome::Replace(_) => "replace",
    }
}

fn outcome_freed(outcome: &CompactionOutcome) -> Option<u64> {
    match outcome {
        CompactionOutcome::View(plan) => Some(plan.freed_tokens),
        _ => None,
    }
}

/// An engine that executes the primary and observes with the shadow.
pub struct ShadowEngine {
    primary: Arc<dyn CompactionEngine>,
    shadow: Arc<dyn CompactionEngine>,
    recorder: ShadowRecorder,
}

impl std::fmt::Debug for ShadowEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShadowEngine")
            .field("primary", &self.primary.name())
            .field("shadow", &self.shadow.name())
            .finish()
    }
}

impl ShadowEngine {
    pub fn new(
        primary: Arc<dyn CompactionEngine>,
        shadow: Arc<dyn CompactionEngine>,
        recorder: ShadowRecorder,
    ) -> Self {
        Self {
            primary,
            shadow,
            recorder,
        }
    }

    pub fn shadow_name(&self) -> &str {
        self.shadow.name()
    }
}

#[async_trait]
impl CompactionEngine for ShadowEngine {
    fn name(&self) -> &str {
        // The execution remains bound to the primary engine's identity;
        // the shadow is an observer, not a second binding.
        self.primary.name()
    }

    fn capabilities(&self) -> EngineCapabilities {
        self.primary.capabilities()
    }

    fn observe_reuse(&self, distance_steps: f64) {
        // Both engines see the same observed events so the shadow's learned
        // priors track reality even though only the primary drives the host.
        self.primary.observe_reuse(distance_steps);
        self.shadow.observe_reuse(distance_steps);
    }

    fn observe_archive_miss(&self, distance_steps: f64) {
        self.primary.observe_archive_miss(distance_steps);
        self.shadow.observe_archive_miss(distance_steps);
    }

    fn observe_offload(&self, reread: bool) {
        self.primary.observe_offload(reread);
        self.shadow.observe_offload(reread);
    }

    fn observe_step(&self, tokens: u64) {
        self.primary.observe_step(tokens);
        self.shadow.observe_step(tokens);
    }

    fn observe_fold(&self, ratio: f64) {
        self.primary.observe_fold(ratio);
        self.shadow.observe_fold(ratio);
    }

    fn reuse_prior(&self) -> Option<(f64, f64)> {
        self.primary.reuse_prior()
    }

    async fn compact_if_needed(
        &self,
        call: &CompactionCall<'_>,
        progress: &dyn ProgressSink,
    ) -> CompactionEngineResult<Option<CompactionOutcome>> {
        let outcome = self.primary.compact_if_needed(call, progress).await?;
        let (primary_kind, primary_freed) = match &outcome {
            Some(inner) => (outcome_kind(inner), outcome_freed(inner)),
            None => ("none", None),
        };
        let shadow_outcome = self.shadow.compact_if_needed(call, progress).await;
        let (shadow_kind, shadow_freed) = match &shadow_outcome {
            Ok(Some(inner)) => (outcome_kind(inner), outcome_freed(inner)),
            Ok(None) => ("none", None),
            Err(_) => ("error", None),
        };
        let divergent = primary_kind != shadow_kind;
        (self.recorder)(&ShadowRecord {
            primary_engine: self.primary.name().to_string(),
            shadow_engine: self.shadow.name().to_string(),
            primary_outcome: primary_kind,
            shadow_outcome: shadow_kind,
            primary_freed_tokens: primary_freed,
            shadow_freed_tokens: shadow_freed,
            divergent,
        });
        Ok(outcome)
    }

    async fn compact_now(
        &self,
        call: &CompactionCall<'_>,
        progress: &dyn ProgressSink,
        request: &ManualRequest,
    ) -> CompactionEngineResult<CompactionOutcome> {
        self.primary.compact_now(call, progress, request).await
    }

    async fn compact_region(
        &self,
        call: &CompactionCall<'_>,
        progress: &dyn ProgressSink,
        range: SeqRange,
    ) -> CompactionEngineResult<CompactionOutcome> {
        self.primary.compact_region(call, progress, range).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use crate::compaction::budget::resolve_compaction_thresholds;
    use tokio_util::sync::CancellationToken;
    use wf_llm::TokenEstimator;
    use wf_types::config::limits::CompactionLimits;
    use wf_types::message::{
        BlockState, CompactionState, Message, MessageContentValue, MessageRole, MessageView,
        SeqRange,
    };

    use super::*;
    use crate::compaction::builtin::BuiltinEngine;
    use crate::compaction::economic::{EconomicEngine, EconomicPolicy};
    use crate::compaction::engine::NoopProgressSink;

    fn limits() -> CompactionLimits {
        CompactionLimits {
            h_target_ratio: Some(0.30),
            t_handoff_ratio: Some(0.55),
            t_compact_ratio: Some(0.70),
            t_hard_ratio: Some(0.85),
            r_repress: None,
            r_min_range: None,
            k_repress: None,
            recent_raw_turns: None,
            tool_distill: None,
            file_dedup: None,
            plan_max_items: None,
            summary_call_budget_tokens: None,
            strategy: Some("builtin".to_string()),
            engine: None,
            engine_config: None,
        }
    }

    fn msg(id: &str, tokens: usize) -> Message {
        Message {
            id: id.to_string(),
            role: MessageRole::User,
            content: MessageContentValue::Text("a".repeat(tokens * 4)),
            timestamp: 0,
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        }
    }

    /// Ten equal raw blocks; at hot=172100 the plan frees ~120k with an
    /// ~80k retained suffix, which the deep-discount policy vetoes.
    fn fixture() -> (Vec<Message>, Vec<u64>, CompactionState, CompactionLimits) {
        let limits = limits();
        let window = 240_000u64;
        let messages: Vec<Message> = (0..20).map(|i| msg(&format!("m{i}"), 10_000)).collect();
        let seqs: Vec<u64> = (0..20).collect();
        let blocks: Vec<wf_types::message::CompressionBlock> = (0..10u64)
            .map(|i| wf_types::message::CompressionBlock {
                block_id: format!("b{i:04}"),
                state: BlockState::Raw,
                topic: String::new(),
                summary_message_id: String::new(),
                spans: vec![SeqRange {
                    start: i * 2,
                    end: i * 2 + 1,
                }],
                merged_blocks: Vec::new(),
                size_tokens: 20_000,
                source_tokens: 20_000,
                repress_count: 0,
                active: true,
                created_at: 0,
                compressed_at: None,
            })
            .collect();
        let state = CompactionState {
            window_tokens: window,
            thresholds: resolve_compaction_thresholds(window, &limits),
            blocks,
            ..Default::default()
        };
        (messages, seqs, state, limits)
    }

    struct CallFixture {
        messages: Vec<Message>,
        seqs: Vec<u64>,
        state: CompactionState,
        limits: CompactionLimits,
        estimator: TokenEstimator,
        cancel: CancellationToken,
    }

    impl CallFixture {
        fn call(&self) -> CompactionCall<'_> {
            self.call_with_version(1)
        }

        fn call_with_version(&self, version: u64) -> CompactionCall<'_> {
            CompactionCall {
                execution_id: "shadow-test",
                messages: &self.messages,
                history: &self.messages,
                seqs: &self.seqs,
                fold_anchors: &[],
                view: &MessageView::Full,
                state: &self.state,
                limits: &self.limits,
                hot_tokens: 172_100,
                estimator: &self.estimator,
                window_tokens: 240_000,
                context_limit: 240_000,
                version,
                cancel: &self.cancel,
            }
        }
    }

    fn deepseek_economic() -> Arc<dyn CompactionEngine> {
        Arc::new(EconomicEngine::new(EconomicPolicy::from_config(
            &serde_json::json!({"price_rates": [0.15, 0.003, 0.6]}),
        )))
    }

    #[tokio::test]
    async fn shadow_records_divergence_and_preserves_primary_outcome() {
        let (messages, seqs, state, limits) = fixture();
        let mut estimator = TokenEstimator::default();
        estimator.message_overhead = 0;
        let fx = CallFixture {
            messages,
            seqs,
            state,
            limits,
            estimator,
            cancel: CancellationToken::new(),
        };
        let records: Arc<Mutex<Vec<ShadowRecord>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = records.clone();
        let recorder: ShadowRecorder = Arc::new(move |record| {
            sink.lock().expect("records lock").push(record.clone());
        });
        let engine = ShadowEngine::new(Arc::new(BuiltinEngine), deepseek_economic(), recorder);
        assert_eq!(engine.name(), "builtin");
        assert_eq!(engine.shadow_name(), "economic");

        let outcome = engine
            .compact_if_needed(&fx.call(), &NoopProgressSink)
            .await
            .expect("shadow call");
        assert!(
            matches!(outcome, Some(CompactionOutcome::View(_))),
            "primary builtin outcome must pass through untouched"
        );
        let records = records.lock().expect("records lock");
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.primary_engine, "builtin");
        assert_eq!(record.shadow_engine, "economic");
        assert_eq!(record.primary_outcome, "view");
        assert_eq!(record.shadow_outcome, "none");
        assert!(record.divergent);
        assert!(record.primary_freed_tokens.is_some_and(|f| f > 0));
    }

    #[tokio::test]
    async fn shadow_agreement_records_no_divergence() {
        let (messages, seqs, state, limits) = fixture();
        let mut estimator = TokenEstimator::default();
        estimator.message_overhead = 0;
        let fx = CallFixture {
            messages,
            seqs,
            state,
            limits,
            estimator,
            cancel: CancellationToken::new(),
        };
        let records: Arc<Mutex<Vec<ShadowRecord>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = records.clone();
        let recorder: ShadowRecorder = Arc::new(move |record| {
            sink.lock().expect("records lock").push(record.clone());
        });
        // Standard-priced economic gate agrees with builtin here.
        let engine = ShadowEngine::new(
            Arc::new(BuiltinEngine),
            Arc::new(EconomicEngine::new(EconomicPolicy::from_config(
                &serde_json::json!({"price_rates": [10.0, 1.0, 50.0]}),
            ))),
            recorder,
        );
        // The economic gate accrues current-period rent across settlements,
        // so feed successive conversation versions until its forward and rent
        // checks both pass; the shadow must then agree with builtin.
        let mut agreed = false;
        for version in 1..=60u64 {
            let outcome = engine
                .compact_if_needed(&fx.call_with_version(version), &NoopProgressSink)
                .await
                .expect("shadow call");
            assert!(matches!(outcome, Some(CompactionOutcome::View(_))));
            let records_guard = records.lock().expect("records lock");
            if let Some(record) = records_guard.last() {
                if !record.divergent {
                    agreed = true;
                    break;
                }
            }
        }
        assert!(agreed, "shadow never agreed within the rent horizon");
    }

    #[test]
    fn registry_wraps_primary_when_shadow_is_configured() {
        use crate::compaction::registry::build_compaction_engine_with_config;
        let engine = build_compaction_engine_with_config(
            "builtin",
            serde_json::json!({"shadow": "economic", "price_rates": [0.15, 0.003, 0.6]}),
        )
        .expect("shadow-wrapped builtin builds");
        assert_eq!(engine.name(), "builtin");
        assert!(engine.capabilities() == EngineCapabilities::default());
        // Self-shadowing is ignored rather than recursing.
        let plain = build_compaction_engine_with_config(
            "builtin",
            serde_json::json!({"shadow": "builtin"}),
        )
        .expect("self-shadow build falls back to plain primary");
        assert_eq!(plain.name(), "builtin");
    }
}
