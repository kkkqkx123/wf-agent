//! Ports through which the trigger machinery reaches runtime services.
//!
//! wf-workflow stays decoupled from wf-resource and from concrete trigger
//! business: templates are looked up through [`TriggerTemplateRegistry`],
//! sub-workflow execution through [`SubworkflowRunner`] and the action itself
//! through [`TriggerActionRunner`], all implemented by wf-runtime during
//! assembly.

use async_trait::async_trait;

use wf_types::events::BaseEvent;
use wf_types::trigger::TriggerTemplate;

use crate::error::WorkflowResult;

/// Lookup source for trigger templates. Implemented by wf-runtime over the
/// wf-resource registrar, where the predefined templates are registered.
pub trait TriggerTemplateRegistry: Send + Sync {
    /// All enabled trigger templates to match `event` against.
    ///
    /// The event travels with the lookup so implementations serving a
    /// live execution can substitute version-pinned templates for that
    /// execution: the listener holds the event during selection, and
    /// pinning is frozen per execution id at graph resolution, never
    /// loaded here. Events without an execution id (cold starts) always
    /// see the live set.
    fn templates(&self, event: &BaseEvent) -> Vec<TriggerTemplate>;
}

/// Result of one triggered sub-workflow run: the child execution id the
/// runner created plus its final output. The id travels back so callers
/// can link ledger rows to the execution they created instead of
/// recording an unattributable fire.
#[derive(Debug, Clone)]
pub struct SubworkflowRunOutput {
    pub execution_id: String,
    pub output: serde_json::Value,
}

/// Executes a triggered sub-workflow and returns its final output.
/// Implemented by wf-runtime over the workflow coordinator. Used by
/// concrete [`TriggerActionRunner`] implementations (e.g. the compression
/// chain runner) that need to run a workflow from a trigger event.
#[async_trait]
pub trait SubworkflowRunner: Send + Sync {
    async fn run(
        &self,
        workflow_id: &str,
        input: serde_json::Value,
    ) -> WorkflowResult<SubworkflowRunOutput>;
}

/// Executes the action of a matched trigger template for one event.
///
/// Implemented by wf-runtime: `SubworkflowActionRunner` handles the
/// user-template sub-workflow action; other runners can be assembled for
/// other event/action combinations. The context-compression chain itself no
/// longer runs through the listener — the engine dispatches the
/// `CONTEXT_COMPRESSION_REQUESTED` signal to hook receivers registered on
/// the shared hook registry (see `wf-runtime`'s `CompressionService`).
#[async_trait]
pub trait TriggerActionRunner: Send + Sync {
    /// Run the action of `template` for `event`. Best-effort: the listener
    /// logs failures, never propagates them to the emitting execution.
    async fn run(&self, template: &TriggerTemplate, event: &BaseEvent) -> WorkflowResult<()>;
}
