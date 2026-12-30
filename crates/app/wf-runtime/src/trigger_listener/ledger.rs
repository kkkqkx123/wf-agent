use std::sync::Arc;

use async_trait::async_trait;
use wf_types::events::BaseEvent;
use wf_types::trigger::TriggerTemplate;
use wf_types::Id;

#[async_trait]
pub trait TriggerExecutionRecorder: Send + Sync {
    async fn record(
        &self,
        metadata: wf_types::TriggerExecutionStorageMetadata,
    ) -> Result<(), wf_storage::error::StorageError>;
}

#[async_trait]
impl<S> TriggerExecutionRecorder for S
where
    S: wf_storage::adapter::trigger_execution::TriggerExecutionStorageAdapter,
{
    async fn record(
        &self,
        metadata: wf_types::TriggerExecutionStorageMetadata,
    ) -> Result<(), wf_storage::error::StorageError> {
        self.save(&metadata).await
    }
}

/// Durable-ledger collaborators shared by every trigger-action runner: the
/// optional execution recorder and the checkpoint trigger-state registry.
/// Wrapped in an `Arc` so all runners and the listener handle observe one
/// shared write-failure count.
#[derive(Default)]
pub struct TriggerLedger {
    pub storage: Option<Arc<dyn TriggerExecutionRecorder>>,
    pub trigger_state_registry: Option<Arc<wf_workflow::TriggerStateRegistry>>,
    /// Ledger write failures (recorder present but the durable write
    /// errored). The ledger stays best-effort — a failed write never blocks
    /// the emitter — but the count makes "the fallback itself is broken"
    /// observable through the listener handle.
    pub(crate) write_failures: std::sync::atomic::AtomicU64,
}

impl TriggerLedger {
    pub fn new(
        storage: Option<Arc<dyn TriggerExecutionRecorder>>,
        trigger_state_registry: Option<Arc<wf_workflow::TriggerStateRegistry>>,
    ) -> Self {
        Self {
            storage,
            trigger_state_registry,
            write_failures: std::sync::atomic::AtomicU64::default(),
        }
    }

    pub fn write_failures(&self) -> u64 {
        self.write_failures
            .load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Result of one trigger-action execution, recorded to the durable ledger.
pub(crate) struct TriggerOutcome<'a> {
    pub(crate) action_type: &'a str,
    pub(crate) outcome: wf_types::TriggerExecutionOutcome,
    pub(crate) error: Option<String>,
    pub(crate) execution_time_ms: i64,
    pub(crate) child_execution_id: Option<Id>,
}

/// Record a trigger execution in the optional durable ledger (management
/// surface). Best-effort: storage failures never propagate to the emitter,
/// but each failed write is logged at `error` level and counted on the
/// ledger.
pub(crate) async fn record_trigger_execution(
    ledger: &Option<Arc<TriggerLedger>>,
    template: &TriggerTemplate,
    event: &BaseEvent,
    outcome: TriggerOutcome<'_>,
) {
    let TriggerOutcome {
        action_type,
        outcome,
        error,
        execution_time_ms,
        child_execution_id,
    } = outcome;
    let Some(ledger) = ledger.as_ref() else {
        return;
    };
    let Some(storage) = ledger.storage.as_ref() else {
        return;
    };
    // Producer and fire identity travel on the triggering event's
    // metadata (stamped by the scheduler / webhook gateway); engine
    // events carry no stamp and read as plain event-bus fires. The
    // emitting execution stays in `execution_id`; a child the action
    // created goes to `child_execution_id` so parent-side history and
    // cold-start origin lookups both resolve.
    let producer_source = event
        .metadata
        .as_ref()
        .and_then(|meta| meta.get(wf_types::trigger::PRODUCER_SOURCE_METADATA_KEY))
        .and_then(|value| value.as_str())
        .and_then(|source| source.parse::<wf_types::TriggerProducerSource>().ok())
        .unwrap_or(wf_types::TriggerProducerSource::Event);
    let fire_id = event
        .metadata
        .as_ref()
        .and_then(|meta| meta.get(wf_types::trigger::FIRE_ID_METADATA_KEY))
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let metadata = wf_types::TriggerExecutionStorageMetadata {
        producer_source: Some(producer_source),
        fire_id,
        agent_loop_id: event.agent_loop_id.clone(),
        child_execution_id,
        id: Id::new(),
        trigger_name: template.name.clone(),
        template_id: template.source_id.clone(),
        template_version: template.source_version.clone(),
        event: event.r#type.as_str().to_string(),
        execution_id: event.execution_id.clone(),
        workflow_id: event.workflow_id.clone(),
        outcome,
        result: None,
        error,
        action_type: Some(action_type.to_string()),
        execution_time_ms,
        triggered_at: event.timestamp,
    };
    if let Err(e) = storage.record(metadata).await {
        ledger
            .write_failures
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        tracing::error!(
            "Failed to record trigger execution '{}' ({}): {}",
            template.name,
            action_type,
            e
        );
    }
}
