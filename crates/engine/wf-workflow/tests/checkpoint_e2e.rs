//! End-to-end tests for workflow checkpoint pause/resume only.
//! Uses linear VARIABLE chains (no loops, no branches) so the file
//! covers checkpoint/persistence without mixing in other features.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use wf_execution_shared::context::{NodeExecutionContext, NodeExecutionResult};
use wf_storage::backend::StorageBackend;
use wf_tools::registry::ToolRegistry;
use wf_types::node::StaticNodeType;
use wf_types::workflow::EdgeType;
use wf_types::workflow_execution::{
    WorkflowEdge, WorkflowExecutionOptions, WorkflowGraphStructure, WorkflowNode,
};
use wf_workflow::coordinator::{ResumeWorkflowParams, WorkflowExecutionParams};
use wf_workflow::handler::NodeHandler;
use wf_workflow::{HandlerRegistry, NodeCheckpointStrategy, WorkflowLifecycleCoordinator};

struct CountingScript {
    count: Arc<std::sync::Mutex<u32>>,
}

#[async_trait]
impl NodeHandler for CountingScript {
    fn node_type(&self) -> StaticNodeType {
        StaticNodeType::Script
    }

    async fn execute(
        &self,
        _ctx: &mut NodeExecutionContext,
    ) -> wf_execution_shared::error::ExecutionSharedResult<NodeExecutionResult> {
        *self.count.lock().unwrap() += 1;
        Ok(NodeExecutionResult::simple(serde_json::json!({})))
    }
}

/// A script body that requests a pause through the typed signal bus on its
/// first attempt and succeeds afterwards. The signal lands after the node
/// completes, so the run parks through the standard pause path (paused
/// snapshot, typed pause result) instead of the node-failure path. Later
/// attempts are plain successes.
struct PausingScript {
    count: Arc<std::sync::Mutex<u32>>,
}

#[async_trait]
impl NodeHandler for PausingScript {
    fn node_type(&self) -> StaticNodeType {
        StaticNodeType::Script
    }

    async fn execute(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> wf_execution_shared::error::ExecutionSharedResult<NodeExecutionResult> {
        let mut count = self.count.lock().unwrap();
        *count += 1;
        if *count == 1 {
            if let Some(ref bus) = ctx.signal_bus {
                bus.publish(wf_core::internal_signal::InternalSignal::PauseWorkflow {
                    source: ctx.execution_id.clone(),
                    target_execution_id: ctx.execution_id.clone(),
                    reason: Some("pause for resume test".to_string()),
                });
            }
        }
        Ok(NodeExecutionResult::simple(serde_json::json!({})))
    }
}

fn node(id: &str, node_type: &str, inner: serde_json::Value) -> WorkflowNode {
    WorkflowNode {
        id: id.to_string(),
        name: Some(id.to_string()),
        node_type: node_type.to_string(),
        inner,
    }
}

fn edge(source: &str, target: &str) -> WorkflowEdge {
    WorkflowEdge {
        id: format!("{}-{}", source, target),
        source_node_id: source.to_string(),
        target_node_id: target.to_string(),
        r#type: EdgeType::Default,
        condition: None,
        label: None,
        description: None,
        error_route: None,
    }
}

fn linear_graph() -> WorkflowGraphStructure {
    WorkflowGraphStructure {
        nodes: vec![
            node("start", "START", serde_json::json!({})),
            node(
                "v1",
                "VARIABLE",
                serde_json::json!({"variable_name": "a", "expression": "0 + 1"}),
            ),
            node(
                "v2",
                "VARIABLE",
                serde_json::json!({"variable_name": "b", "expression": "${a} + 1"}),
            ),
            node(
                "body",
                "SCRIPT",
                serde_json::json!({"script_name": "s", "risk": "medium"}),
            ),
            node("end", "END", serde_json::json!({})),
        ],
        edges: vec![
            edge("start", "v1"),
            edge("v1", "v2"),
            edge("v2", "body"),
            edge("body", "end"),
        ],
        start_node_id: Some("start".to_string()),
        end_node_ids: vec!["end".to_string()],
        error_default: None,
    }
}

fn handlers(
    count: Arc<std::sync::Mutex<u32>>,
) -> Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>> {
    let mut reg = HandlerRegistry::new();
    reg.register_defaults(Arc::new(wf_llm::LlmGateway::new()));
    reg.register(Box::new(CountingScript { count }));
    reg.into_arc()
}

fn pausing_handlers(
    count: Arc<std::sync::Mutex<u32>>,
) -> Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>> {
    let mut reg = HandlerRegistry::new();
    reg.register_defaults(Arc::new(wf_llm::LlmGateway::new()));
    reg.register(Box::new(PausingScript { count }));
    reg.into_arc()
}

#[tokio::test]
async fn checkpoint_pause_and_resume_completes_linear_workflow() {
    let store = Arc::new(StorageBackend::new_memory());
    let signal_bus = Arc::new(wf_core::internal_signal::InternalSignalBus::new());
    let lifecycle = WorkflowLifecycleCoordinator::with_store(None, store.clone())
        .with_checkpoint_strategy(NodeCheckpointStrategy::every_node())
        .with_signal_bus(signal_bus);
    let workflow_id = wf_types::Id::from("wf-checkpoint-linear".to_string());
    let tool_registry = Arc::new(ToolRegistry::new());
    let count = Arc::new(std::sync::Mutex::new(0u32));
    let g = linear_graph();

    let first_opts = WorkflowExecutionOptions {
        policy_pause: None,
        file_scope: None,
        input: None,
        max_steps: None,
        timeout: None,
        max_execution_time: None,
        enable_checkpoints: Some(true),
        node_timeout: None,
        max_pause_duration: None,
        max_navigation_multiplier: None,
        loop_max_iterations_cap: None,
        cycle_max_revisits_per_node: None,
    };
    let err = lifecycle
        .execute_workflow(WorkflowExecutionParams {
            execution_id: wf_types::Id::from("exec-checkpoint-linear".to_string()),
            workflow_id: workflow_id.clone(),
            graph: g.clone(),
            options: first_opts,
            handlers: pausing_handlers(count.clone()),
            tool_registry: tool_registry.clone(),
            resource_registries: None,
            input: None,
            hooks: Vec::new(),
            variables: None,
            prompt_update_handler: None,
        })
        .await
        .expect_err("first run must pause on the script body");
    assert!(
        err.to_string().contains("paused"),
        "unexpected error: {err}"
    );

    let resumed = lifecycle
        .resume_workflow(
            "exec-checkpoint-linear",
            ResumeWorkflowParams {
                workflow_id,
                graph: g,
                handlers: handlers(count.clone()),
                tool_registry,
                hooks: Vec::new(),
                variables: None,
            },
        )
        .await
        .expect("resume must complete the workflow");
    assert_eq!(resumed.execution_id, "exec-checkpoint-linear");
    assert_eq!(
        *count.lock().unwrap(),
        1,
        "body completed before the pause, so the resume must skip it"
    );
}

#[tokio::test]
async fn checkpoint_disabled_runs_without_store() {
    let lifecycle = WorkflowLifecycleCoordinator::new(None);
    let workflow_id = wf_types::Id::from("wf-no-checkpoint".to_string());
    let count = Arc::new(std::sync::Mutex::new(0u32));
    let output = lifecycle
        .execute_workflow(WorkflowExecutionParams {
            execution_id: wf_types::Id::from("exec-no-checkpoint".to_string()),
            workflow_id,
            graph: linear_graph(),
            options: WorkflowExecutionOptions {
                policy_pause: None,
                file_scope: None,
                input: None,
                max_steps: None,
                timeout: None,
                max_execution_time: None,
                enable_checkpoints: Some(false),
                node_timeout: None,
                max_pause_duration: None,
                max_navigation_multiplier: None,
                loop_max_iterations_cap: None,
                cycle_max_revisits_per_node: None,
            },
            handlers: handlers(count.clone()),
            tool_registry: Arc::new(ToolRegistry::new()),
            resource_registries: None,
            input: None,
            hooks: Vec::new(),
            variables: None,
            prompt_update_handler: None,
        })
        .await
        .expect("checkpoint-disabled run must complete directly");
    assert_eq!(*count.lock().unwrap(), 1);
    assert_eq!(output.execution_id, "exec-no-checkpoint");
}

/// Script handler for the frozen-header roundtrip: the `freeze` step
/// writes the per-execution frozen prompt header as an internal
/// variable and then parks the run through the pause signal; the
/// `probe` step (which only runs after resume) reads the internal
/// variable back and records what it found.
#[derive(Clone)]
struct FrozenHeaderScript {
    freeze_count: Arc<std::sync::Mutex<u32>>,
    probed_header: Arc<std::sync::Mutex<Option<String>>>,
}

#[async_trait]
impl NodeHandler for FrozenHeaderScript {
    fn node_type(&self) -> StaticNodeType {
        StaticNodeType::Script
    }

    async fn execute(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> wf_execution_shared::error::ExecutionSharedResult<NodeExecutionResult> {
        let script_name = ctx
            .node_config
            .as_ref()
            .and_then(|config| config.get("script_name"))
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        match script_name.as_str() {
            "freeze" => {
                ctx.set_internal_variable(
                    "__prompt_header__src1",
                    serde_json::json!("frozen header"),
                );
                let mut count = self.freeze_count.lock().unwrap();
                *count += 1;
                if *count == 1 {
                    if let Some(ref bus) = ctx.signal_bus {
                        bus.publish(wf_core::internal_signal::InternalSignal::PauseWorkflow {
                            source: ctx.execution_id.clone(),
                            target_execution_id: ctx.execution_id.clone(),
                            reason: Some("pause after freezing the prompt header".to_string()),
                        });
                    }
                }
            }
            "probe" => {
                let value = ctx.get_variable("__prompt_header__src1");
                *self.probed_header.lock().unwrap() =
                    value.and_then(|v| v.as_str().map(str::to_string));
            }
            _ => {}
        }
        Ok(NodeExecutionResult::simple(serde_json::json!({})))
    }
}

fn frozen_header_graph() -> WorkflowGraphStructure {
    WorkflowGraphStructure {
        nodes: vec![
            node("start", "START", serde_json::json!({})),
            node(
                "freeze",
                "SCRIPT",
                serde_json::json!({"script_name": "freeze", "risk": "medium"}),
            ),
            node(
                "probe",
                "SCRIPT",
                serde_json::json!({"script_name": "probe", "risk": "medium"}),
            ),
            node("end", "END", serde_json::json!({})),
        ],
        edges: vec![
            edge("start", "freeze"),
            edge("freeze", "probe"),
            edge("probe", "end"),
        ],
        start_node_id: Some("start".to_string()),
        end_node_ids: vec!["end".to_string()],
        error_default: None,
    }
}

fn frozen_header_handlers(
    script: FrozenHeaderScript,
) -> Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>> {
    let mut reg = HandlerRegistry::new();
    reg.register_defaults(Arc::new(wf_llm::LlmGateway::new()));
    reg.register(Box::new(script));
    reg.into_arc()
}

#[tokio::test]
async fn checkpoint_roundtrip_preserves_frozen_prompt_header() {
    // The frozen prompt header lives in an internal
    // (`__prompt_header__*`) variable. Checkpoint capture must carry
    // internal variables into the snapshot and restore must put them
    // back, so the resumed execution keeps rendering under the header
    // it froze even if the template changed while parked.
    let store = Arc::new(StorageBackend::new_memory());
    let signal_bus = Arc::new(wf_core::internal_signal::InternalSignalBus::new());
    let lifecycle = WorkflowLifecycleCoordinator::with_store(None, store.clone())
        .with_checkpoint_strategy(NodeCheckpointStrategy::every_node())
        .with_signal_bus(signal_bus);
    let workflow_id = wf_types::Id::from("wf-frozen-header".to_string());
    let tool_registry = Arc::new(ToolRegistry::new());
    let script = FrozenHeaderScript {
        freeze_count: Arc::new(std::sync::Mutex::new(0)),
        probed_header: Arc::new(std::sync::Mutex::new(None)),
    };
    let g = frozen_header_graph();

    let options = WorkflowExecutionOptions {
        policy_pause: None,
        file_scope: None,
        input: None,
        max_steps: None,
        timeout: None,
        max_execution_time: None,
        enable_checkpoints: Some(true),
        node_timeout: None,
        max_pause_duration: None,
        max_navigation_multiplier: None,
        loop_max_iterations_cap: None,
        cycle_max_revisits_per_node: None,
    };
    let err = lifecycle
        .execute_workflow(WorkflowExecutionParams {
            execution_id: wf_types::Id::from("exec-frozen-header".to_string()),
            workflow_id: workflow_id.clone(),
            graph: g.clone(),
            options,
            handlers: frozen_header_handlers(script.clone()),
            tool_registry: tool_registry.clone(),
            resource_registries: None,
            input: None,
            hooks: Vec::new(),
            variables: None,
            prompt_update_handler: None,
        })
        .await
        .expect_err("first run must pause after freezing the header");
    assert!(
        err.to_string().contains("paused"),
        "unexpected error: {err}"
    );
    assert!(
        script.probed_header.lock().unwrap().is_none(),
        "probe must not run before the pause"
    );

    let resumed = lifecycle
        .resume_workflow(
            "exec-frozen-header",
            ResumeWorkflowParams {
                workflow_id,
                graph: g,
                handlers: frozen_header_handlers(script.clone()),
                tool_registry,
                hooks: Vec::new(),
                variables: None,
            },
        )
        .await
        .expect("resume must complete the workflow");
    assert_eq!(resumed.execution_id, "exec-frozen-header");
    assert_eq!(
        script.probed_header.lock().unwrap().as_deref(),
        Some("frozen header"),
        "the frozen header internal variable must survive checkpoint/restore"
    );
}
