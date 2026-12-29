//! Execution context write-back registry (compression chain closure).
//!
//! The event-driven compression chain writes compressed message arrays back
//! into the *named message arrays of a live execution*. The workflow engine
//! owns such arrays in the execution variable map, so the registry maps an
//! execution id to a versioned write-back handle over its variable map and
//! the trigger listener (same crate) writes compressed arrays back through
//! it after a summary workflow completes.
//!
//! Agent sessions are not registered here: the agent engine consumes
//! `CONTEXT_COMPRESSION_COMPLETED` events itself (session self-consumption in
//! wf-agent), so this registry only ever knows workflow variable maps.
//!
//! Versioned write-back: a compression event carries the array version at
//! emission time; the write-back is discarded when the array moved past that
//! version (concurrent appends win over stale compression results).

use std::sync::Arc;

use async_trait::async_trait;
use dashmap::DashMap;
use serde_json::Value;
use wf_types::message::Message;

use crate::message_context;

/// One version pin a live execution carries for a trigger template:
/// the stored definition id and the business version frozen at graph
/// resolution. The trigger registry substitutes the cached snapshot
/// template for the live one while the execution runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerPin {
    pub template_id: String,
    pub version: String,
}

/// Reason a versioned array write-back did not take effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteBackError {
    /// No write-back handle is registered for the execution id (the
    /// execution finished and was unregistered, or never registered).
    NotRegistered,
    /// The array moved past the expected version; the write is discarded
    /// (concurrent appends win over stale compression results).
    VersionMismatch { expected: u64, current: u64 },
    /// The execution is registered but does not own the named array.
    ContextNotFound,
}

impl std::fmt::Display for WriteBackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WriteBackError::NotRegistered => write!(f, "execution is not registered"),
            WriteBackError::VersionMismatch { expected, current } => write!(
                f,
                "array version mismatch (expected {}, current {})",
                expected, current
            ),
            WriteBackError::ContextNotFound => write!(f, "named array is not tracked"),
        }
    }
}

/// Versioned write-back target over the named message arrays of one
/// workflow execution.
///
/// Append-only contract: the compressed messages become the new active view
/// while the previous active messages move to the archive. Destructive
/// range replacement is agent-only: any `Replace` outcome must pass the
/// shared `validate_replacement` gate before reaching a writer, and this
/// writer exposes no range-replacement entry.
#[async_trait]
pub trait ContextWriter: Send + Sync {
    /// Archive the previous active messages of `context_id` and switch the
    /// active view to `messages`, only when the array is still at
    /// `expected_version` (newer messages win otherwise). History is never
    /// deleted; undo via `restore_full_history`.
    async fn write_context(
        &self,
        context_id: &str,
        messages: Vec<Message>,
        expected_version: u64,
    ) -> Result<(), WriteBackError>;
    /// Same as [`ContextWriter::write_context`], but the last `tail_keep`
    /// pre-existing active messages stay visible after the compressed
    /// messages (recent turns survive compression for reference resolution).
    async fn write_context_with_tail(
        &self,
        context_id: &str,
        messages: Vec<Message>,
        expected_version: u64,
        tail_keep: usize,
    ) -> Result<(), WriteBackError>;
    /// Current version of the named array (None when not tracked).
    async fn current_version(&self, context_id: &str) -> Option<u64>;
}

/// Write-back handle over a live workflow execution's variable map.
struct VariableMapWriteBack {
    variables: Arc<DashMap<String, Value>>,
}

#[async_trait]
impl ContextWriter for VariableMapWriteBack {
    async fn write_context(
        &self,
        context_id: &str,
        messages: Vec<Message>,
        expected_version: u64,
    ) -> Result<(), WriteBackError> {
        if !message_context::has_context(&self.variables, context_id) {
            return Err(WriteBackError::ContextNotFound);
        }
        let current = message_context::array_version(&self.variables, context_id);
        if !wf_execution_shared::check_anchor(current, expected_version) {
            return Err(WriteBackError::VersionMismatch {
                expected: expected_version,
                current,
            });
        }
        message_context::register_context(&self.variables, context_id, messages);
        Ok(())
    }

    async fn write_context_with_tail(
        &self,
        context_id: &str,
        messages: Vec<Message>,
        expected_version: u64,
        tail_keep: usize,
    ) -> Result<(), WriteBackError> {
        if !message_context::has_context(&self.variables, context_id) {
            return Err(WriteBackError::ContextNotFound);
        }
        let current = message_context::array_version(&self.variables, context_id);
        if !wf_execution_shared::check_anchor(current, expected_version) {
            return Err(WriteBackError::VersionMismatch {
                expected: expected_version,
                current,
            });
        }
        let active = message_context::get_context(&self.variables, context_id);
        let combined =
            wf_execution_shared::merge_compressed_with_tail(messages, &active, tail_keep);
        message_context::register_context(&self.variables, context_id, combined);
        Ok(())
    }

    async fn current_version(&self, context_id: &str) -> Option<u64> {
        if message_context::has_context(&self.variables, context_id) {
            Some(message_context::array_version(&self.variables, context_id))
        } else {
            None
        }
    }
}

/// Registry of live workflow executions' write-back targets, keyed by
/// execution id. Executions are registered at start and unregistered at end
/// by the execution entry points (wf-runtime assembly); the trigger listener
/// dispatches compression write-back through it.
#[derive(Default)]
pub struct ExecutionContextRegistry {
    entries: DashMap<String, Arc<dyn ContextWriter>>,
    /// Raw variable maps of live workflow executions, keyed by execution id.
    /// Used by the event-driven trigger listener to execute actions that
    /// mutate the emitting execution's variables (set_variable, stop/pause,
    /// skip_node).
    variable_maps: DashMap<String, Arc<DashMap<String, Value>>>,
    /// Trigger template version pins of live executions, keyed by
    /// execution id. Registered with the execution and dropped when it
    /// unregisters, so a finished execution never keeps matching on a
    /// stale pin set.
    trigger_pins: DashMap<String, Vec<TriggerPin>>,
    /// Snapshot trigger templates warmed at graph resolution, keyed by
    /// (definition id, business version). Snapshots are immutable, so
    /// entries never expire; the trigger registry reads them on the hot
    /// matching path without touching storage.
    trigger_templates: DashMap<(String, String), wf_types::trigger::TriggerTemplate>,
}

impl ExecutionContextRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a workflow execution's variable map as its write-back target.
    pub fn register_workflow(
        &self,
        execution_id: impl Into<String>,
        variables: Arc<DashMap<String, Value>>,
    ) {
        let key = execution_id.into();
        self.variable_maps.insert(key.clone(), variables.clone());
        self.register(key, Arc::new(VariableMapWriteBack { variables }));
    }

    /// Register an execution's write-back target (generic form; used by
    /// tests with recording targets and by [`ExecutionContextRegistry::register_workflow`]).
    pub fn register(&self, execution_id: impl Into<String>, target: Arc<dyn ContextWriter>) {
        self.entries.insert(execution_id.into(), target);
    }

    pub fn unregister(&self, execution_id: &str) {
        self.entries.remove(execution_id);
        self.variable_maps.remove(execution_id);
        self.trigger_pins.remove(execution_id);
    }

    /// Register the trigger pins an execution froze at graph resolution.
    /// Re-registering replaces the set, so a resumed execution re-freezes
    /// against the current definition.
    pub fn register_trigger_pins(&self, execution_id: impl Into<String>, pins: Vec<TriggerPin>) {
        self.trigger_pins.insert(execution_id.into(), pins);
    }

    /// Drop one execution's trigger pin set without touching its
    /// variable map or write-back target (execution teardown calls this
    /// alongside the generic unregister).
    pub fn unregister_trigger_pins(&self, execution_id: &str) {
        self.trigger_pins.remove(execution_id);
    }

    /// The trigger pins registered for a live execution, empty when the
    /// execution pinned nothing (or is not registered).
    pub fn trigger_pins_for(&self, execution_id: &str) -> Vec<TriggerPin> {
        self.trigger_pins
            .get(execution_id)
            .map(|entry| entry.clone())
            .unwrap_or_default()
    }

    /// Warm the snapshot cache with one pinned trigger template.
    pub fn cache_trigger_template(
        &self,
        template_id: &str,
        version: &str,
        template: wf_types::trigger::TriggerTemplate,
    ) {
        self.trigger_templates
            .insert((template_id.to_string(), version.to_string()), template);
    }

    /// The warmed snapshot template for one pin, when graph resolution
    /// froze it.
    pub fn cached_trigger_template(
        &self,
        template_id: &str,
        version: &str,
    ) -> Option<wf_types::trigger::TriggerTemplate> {
        self.trigger_templates
            .get(&(template_id.to_string(), version.to_string()))
            .map(|entry| entry.clone())
    }

    pub fn registered(&self, execution_id: &str) -> bool {
        self.entries.contains_key(execution_id)
    }

    /// The live variable map of a registered workflow execution (`None` for
    /// unregistered executions and for non-workflow targets).
    pub fn variables_for(&self, execution_id: &str) -> Option<Arc<DashMap<String, Value>>> {
        self.variable_maps
            .get(execution_id)
            .map(|entry| entry.clone())
    }

    /// Versioned write-back into the execution's named array (see
    /// [`ContextWriter`] for the semantics).
    pub async fn write_context(
        &self,
        execution_id: &str,
        context_id: &str,
        messages: Vec<Message>,
        expected_version: u64,
    ) -> Result<(), WriteBackError> {
        match self.entries.get(execution_id) {
            Some(entry) => {
                entry
                    .write_context(context_id, messages, expected_version)
                    .await
            }
            None => Err(WriteBackError::NotRegistered),
        }
    }

    /// Versioned write-back with tail retention (see
    /// [`ContextWriter::write_context_with_tail`]).
    pub async fn write_context_with_tail(
        &self,
        execution_id: &str,
        context_id: &str,
        messages: Vec<Message>,
        expected_version: u64,
        tail_keep: usize,
    ) -> Result<(), WriteBackError> {
        match self.entries.get(execution_id) {
            Some(entry) => {
                entry
                    .write_context_with_tail(context_id, messages, expected_version, tail_keep)
                    .await
            }
            None => Err(WriteBackError::NotRegistered),
        }
    }

    /// Current version of the execution's named array (None when the
    /// execution is not registered or does not own the array).
    pub async fn current_version(&self, execution_id: &str, context_id: &str) -> Option<u64> {
        let entry = self.entries.get(execution_id)?;
        entry.current_version(context_id).await
    }
}
