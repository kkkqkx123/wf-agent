//! Functional durable task interface over the checkpoint channel.
//!
//! An ordinary async function becomes a recoverable task unit: the wrapper
//! checkpoints before running and reuses the entity snapshot chain for
//! resume instead of inventing a storage format. Retry and timeout stay
//! with the caller budget; a durable task also embeds as a single node in
//! an existing graph as a plain placeholder the handler model can run.

use std::collections::HashSet;
use std::future::Future;

use serde_json::Value;

use wf_types::workflow_execution::WorkflowGraphStructure;

use crate::error::{WorkflowError, WorkflowResult};

/// Run an async task function with checkpoint-backed durability. The
/// checkpoint hook fires before the attempt so a failure resumes from a
/// consistent snapshot; retry and timeout stay with the caller instead of
/// a parallel system. Failures name the task for triage.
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
/// END. The variable node carries the task name in its config so the name
/// stays recoverable from the graph; execution semantics stay identical to
/// a hand-built single-node graph.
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
            "durable_task": task_name,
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

/// Named durable task placeholders referenced by graph embeddings.
/// Registration records intent; execution still runs through the normal
/// handler model and the checkpoint channel.
#[derive(Debug, Default)]
pub struct DurableTaskRegistry {
    tasks: HashSet<String>,
}

impl DurableTaskRegistry {
    pub fn new() -> Self {
        Self {
            tasks: HashSet::new(),
        }
    }

    pub fn register(&mut self, task_name: &str) {
        self.tasks.insert(task_name.to_string());
    }

    pub fn contains(&self, task_name: &str) -> bool {
        self.tasks.contains(task_name)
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
        assert_eq!(graph.nodes.len(), 3);
        let task_node = graph
            .nodes
            .iter()
            .find(|n| n.id == "task")
            .expect("task node");
        assert_eq!(
            task_node.inner.get("durable_task").and_then(|v| v.as_str()),
            Some("billing")
        );
    }
}
