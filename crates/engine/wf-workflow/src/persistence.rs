//! Execution record construction for the workflow engine.
//!
//! The coordinator turns its live [`WorkflowExecutionEntity`] state into a
//! persisted [`wf_types::WorkflowExecution`] record. The record keeps the
//! variables / node_results / graph / status / timestamps the downstream
//! history and analysis APIs read.

use serde_json::Value;

use wf_execution_shared::types::execution_entity::ExecutionEntity;
use wf_execution_shared::types::state_manager::StateManager;
use wf_types::execution::ExecutionHierarchy;
use wf_types::workflow_execution::{
    NodeExecutionResult, VariableDefinition, WorkflowExecutionStatus, WorkflowExecutionType,
};
use wf_types::workflow_execution::{WorkflowExecutionOptions, WorkflowGraphStructure};
use wf_types::WorkflowExecution;

use crate::entity::WorkflowExecutionEntity;

/// Build a persisted `WorkflowExecution` record from the entity's live state.
///
/// `output` is the final workflow result when the execution completed; pass
/// `None` while the execution is still running or when it failed before
/// producing an output.
pub async fn build_workflow_execution(
    entity: &WorkflowExecutionEntity,
    graph: &WorkflowGraphStructure,
    options: &WorkflowExecutionOptions,
    output: Option<Value>,
    debug: Option<bool>,
) -> WorkflowExecution {
    // A snapshot failure degrades the persisted record to a bare `Created`
    // state; that loss must be loud, because history/analysis APIs will read
    // an execution that actually progressed as if it never started.
    let snapshot = match entity.state.read().await.create_snapshot().await {
        Ok(snapshot) => snapshot,
        Err(e) => {
            tracing::error!(
                execution_id = %entity.id(),
                error = %e,
                "execution state snapshot failed; persisting a bare Created record"
            );
            crate::state::WorkflowExecutionStateSnapshot {
                status: wf_execution_shared::types::execution_entity::ExecutionStatus::Created,
                current_node_id: None,
                completed_nodes: Vec::new(),
                node_execution_history: Vec::new(),
                start_time: wf_common::now(),
                end_time: None,
                error: None,
                error_records: Vec::new(),
                operation_state: None,
                interruption_records: Vec::new(),
                event_records: Vec::new(),
                timeout_count: 0,
                error_suspend: None,
            }
        }
    };
    let status: WorkflowExecutionStatus = snapshot.status.clone().into();

    let variables = entity
        .variables()
        .iter()
        .filter(|entry| !WorkflowExecutionEntity::is_internal_variable(entry.key()))
        .map(|entry| VariableDefinition {
            merge_strategy: None,
            name: entry.key().clone(),
            value: entry.value().clone(),
            r#type: None,
            properties: None,
            element_type: None,
            scope: None,
            readonly: None,
            required: None,
            metadata: None,
        })
        .collect();

    let node_results = entity
        .node_results()
        .iter()
        .map(|entry| {
            let record = snapshot
                .node_execution_history
                .iter()
                .rev()
                .find(|r| &r.node_id == entry.key());
            NodeExecutionResult {
                node_id: entry.key().clone(),
                status: record
                    .map(|r| if r.success { "completed" } else { "failed" }.to_string())
                    .unwrap_or_else(|| "completed".to_string()),
                input: record.and_then(|r| r.input.clone()),
                output: Some(entry.value().clone()),
                error: record.and_then(|r| r.error.clone()),
                started_at: record.map(|r| r.start_time),
                completed_at: record.and_then(|r| r.end_time),
                node_name: record.map(|r| r.node_name.clone()),
                node_type: record.map(|r| r.node_type.clone()),
                metadata: record.and_then(|r| r.metadata.clone()),
            }
        })
        .collect();

    let errors = if snapshot.error_records.is_empty() {
        None
    } else {
        Some(
            snapshot
                .error_records
                .iter()
                .map(|r| r.error.clone())
                .collect(),
        )
    };

    let hierarchy = build_persisted_hierarchy(entity).await;
    let execution_type = entity.execution_type().or_else(|| {
        if entity.parent_execution_id().is_none() {
            Some(WorkflowExecutionType::Main)
        } else {
            None
        }
    });
    WorkflowExecution {
        id: entity.id().clone(),
        workflow_id: entity.workflow_id().clone(),
        workflow_version: entity.workflow_version(),
        status,
        current_node_id: snapshot.current_node_id,
        graph: Some(graph.clone()),
        variables: Some(variables),
        input: options.input.clone(),
        output,
        node_results: Some(node_results),
        errors,
        started_at: snapshot.start_time,
        completed_at: snapshot.end_time,
        error: snapshot.error,
        execution_type,
        fork_join_context: None,
        hierarchy,

        rerun_of: None,
        debug,
        directory: entity.directory(),
    }
}

async fn build_persisted_hierarchy(entity: &WorkflowExecutionEntity) -> Option<ExecutionHierarchy> {
    let manager = entity.hierarchy_manager();
    let parent = manager.parent();
    let ancestors = entity.get_ancestors();
    if parent.is_none() && ancestors.is_empty() && manager.fork_path().is_none() {
        return None;
    }
    Some(ExecutionHierarchy::new(
        entity.workflow_id().clone(),
        entity.id().clone(),
        ancestors,
        parent.as_ref().map(|p| p.parent_type),
        Some(manager.root_execution_type()),
        manager.fork_path(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::workflow_execution::{WorkflowExecutionOptions, WorkflowGraphStructure};

    fn empty_graph() -> WorkflowGraphStructure {
        WorkflowGraphStructure {
            start_node_id: None,
            end_node_ids: Vec::new(),
            nodes: Vec::new(),
            edges: Vec::new(),
            error_default: None,
        }
    }

    fn empty_options() -> WorkflowExecutionOptions {
        WorkflowExecutionOptions {
            policy_pause: None,
            file_scope: None,
            input: None,
            max_steps: None,
            timeout: None,
            max_execution_time: None,
            enable_checkpoints: None,
            node_timeout: None,
            max_pause_duration: None,
            max_navigation_multiplier: None,
            loop_max_iterations_cap: None,
            cycle_max_revisits_per_node: None,
        }
    }

    #[tokio::test]
    async fn root_record_carries_main_type_and_no_hierarchy() {
        let entity = WorkflowExecutionEntity::new("root".to_string(), "wf-1".to_string());
        let record =
            build_workflow_execution(&entity, &empty_graph(), &empty_options(), None, None).await;
        assert_eq!(record.hierarchy, None);
        assert_eq!(
            record.execution_type,
            Some(wf_types::workflow_execution::WorkflowExecutionType::Main)
        );
    }

    #[tokio::test]
    async fn child_record_carries_depth_root_and_children() {
        let root_manager = std::sync::Arc::new(wf_core::hierarchy::ExecutionHierarchyManager::new(
            "root".to_string(),
            wf_types::execution::ExecutionType::Workflow,
        ));
        let child_manager = root_manager
            .derive_child(
                "child".to_string(),
                wf_types::execution::ExecutionType::Workflow,
                None,
            )
            .expect("derive");
        let entity = WorkflowExecutionEntity::new("child".to_string(), "wf-1".to_string())
            .with_hierarchy_manager(child_manager)
            .with_execution_type(wf_types::workflow_execution::WorkflowExecutionType::Subgraph);
        let record =
            build_workflow_execution(&entity, &empty_graph(), &empty_options(), None, None).await;
        let hierarchy = record.hierarchy.expect("child must carry hierarchy");
        assert_eq!(hierarchy.depth(), 1);
        assert_eq!(hierarchy.root_execution_id(), "root");
        assert_eq!(hierarchy.parent_execution_id().as_deref(), Some("root"));
        assert_eq!(hierarchy.ancestors(), vec!["root".to_string()]);
        // A child never records its own children; the tree is recovered by
        // querying the child records.
        assert_eq!(root_manager.children().len(), 1);
        assert_eq!(
            record.execution_type,
            Some(wf_types::workflow_execution::WorkflowExecutionType::Subgraph)
        );
    }
}
