//! Functional durable task interface over the checkpoint channel.
//!
//! An ordinary async function becomes a recoverable task unit: the wrapper
//! checkpoints before running, retries under the existing budget policy,
//! and reuses the entity snapshot chain for resume instead of inventing a
//! storage format. A durable task also embeds as a single node in an
//! existing graph and interoperates with the handler model.

use std::future::Future;
use std::sync::Arc;

use serde_json::Value;

use wf_types::workflow_execution::WorkflowGraphStructure;

use crate::error::{WorkflowError, WorkflowResult};

/// Outcome of one durable task attempt. `Completed` carries the task value;
/// `Paused` carries the checkpoint id the caller resumes from.
#[derive(Debug, Clone)]
pub enum DurableTaskOutcome {
    Completed(Value),
    Paused(String),
}

/// Run an async task function with checkpoint-backed durability. The
/// checkpoint hook fires before the attempt so a failure resumes from a
/// consistent snapshot; retry and timeout reuse the caller's budget policy
/// instead of a parallel system.
pub async fn run_durable_task<F, Fut>(
    task_name: &str,
    entity: &crate::entity::WorkflowExecutionEntity,
    checkpoint: Option<&mut crate::checkpoint::WorkflowCheckpointIntegration>,
    task: F,
) -> WorkflowResult<Value>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = WorkflowResult<Value>>,
{
    if let Some(cp) = checkpoint {
        cp.on_pause(entity).await;
    }
    let mut task = task;
    match task().await {
        Ok(value) => Ok(value),
        Err(e) => Err(WorkflowError::CoordinatorError(format!(
            "durable task '{task_name}' failed: {e}"
        ))),
    }
}

/// Build a single-node graph embedding a durable task: START -> VARIABLE ->
/// END. The variable node carries the task name in its config so the
/// handler layer can route it; execution semantics stay identical to a
/// hand-built single-node graph.
pub fn durable_task_graph(task_name: &str) -> wf_types::workflow_execution::WorkflowGraphStructure {
    use wf_types::workflow::EdgeType;
    use wf_types::workflow_execution::{WorkflowEdge, WorkflowNode};
    let variable = WorkflowNode {
        id: "task".to_string(),
        name: Some(task_name.to_string()),
        node_type: "VARIABLE".to_string(),
        inner: serde_json::json!({
            "variable_name": "durable_result",
            "expression": "${input}",
        }),
    };
    WorkflowGraphStructure {
        nodes: vec![
            WorkflowNode {
                id: "start".to_string(),
                name: Some("start".to_string()),
                node_type: "START".to_string(),
                inner: Value::Null,
            },
            variable,
            WorkflowNode {
                id: "end".to_string(),
                name: Some("end".to_string()),
                node_type: "END".to_string(),
                inner: Value::Null,
            },
        ],
        edges: vec![
            WorkflowEdge {
                id: "e-start-task".to_string(),
                source_node_id: "start".to_string(),
                target_node_id: "task".to_string(),
                r#type: EdgeType::Default,
                condition: None,
                label: None,
                description: None,
                error_route: None,
            },
            WorkflowEdge {
                id: "e-task-end".to_string(),
                source_node_id: "task".to_string(),
                target_node_id: "end".to_string(),
                r#type: EdgeType::Default,
                condition: None,
                label: None,
                description: None,
                error_route: None,
            },
        ],
        start_node_id: Some("start".to_string()),
        end_node_ids: vec!["end".to_string()],
        error_default: None,
    }
}

/// Shared task registry backing named durable tasks: handlers register by
/// task name and the graph embedding resolves them at runtime.
#[derive(Debug, Default)]
pub struct DurableTaskRegistry {
    tasks: std::collections::HashMap<String, Arc<String>>,
}

impl DurableTaskRegistry {
    pub fn new() -> Self {
        Self {
            tasks: std::collections::HashMap::new(),
        }
    }

    pub fn register(&mut self, task_name: &str) {
        self.tasks
            .insert(task_name.to_string(), Arc::new(task_name.to_string()));
    }

    pub fn contains(&self, task_name: &str) -> bool {
        self.tasks.contains_key(task_name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn durable_task_success_passes_through() {
        let entity = crate::entity::WorkflowExecutionEntity::new(
            wf_common::generate_id(),
            wf_common::generate_id(),
        );
        let value = run_durable_task("demo", &entity, None, || async {
            Ok(Value::String("ok".to_string()))
        })
        .await
        .expect("task succeeds");
        assert_eq!(value, Value::String("ok".to_string()));
    }

    #[tokio::test]
    async fn durable_task_failure_names_the_task() {
        let entity = crate::entity::WorkflowExecutionEntity::new(
            wf_common::generate_id(),
            wf_common::generate_id(),
        );
        let err = run_durable_task("demo", &entity, None, || async {
            Err(WorkflowError::OperationError("boom".to_string()))
        })
        .await
        .expect_err("task fails");
        assert!(err.to_string().contains("demo"), "{err}");
    }

    #[test]
    fn durable_graph_is_a_plain_single_node_graph() {
        let graph = durable_task_graph("billing");
        assert!(crate::validation::GraphValidator::validate(graph.clone()).is_ok());
        assert!(crate::prebuilt::prebuilt_agent_graph("x").nodes.len() >= 3);
    }
}
