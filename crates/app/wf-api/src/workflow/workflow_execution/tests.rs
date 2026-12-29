use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use super::checkpoint::{
    create_checkpoint, entity_resume_snapshot, restore_and_resume, restore_checkpoint,
};
use super::graph::definition_to_graph;
use super::lifecycle::{
    default_options, entry_timeout_ms, execute, resume, status, validate_workflow_input,
    validate_workflow_input_with_variables_and_policy, ExecuteWorkflowParams,
    DEFAULT_EXECUTION_TIMEOUT_MS,
};
use super::summary::execution_summaries;
use crate::infra::context::ApiContext;
use crate::infra::error::ApiError;
use wf_execution_shared::types::execution_entity::ExecutionEntity;
use wf_resource::registry::ResourceRegistries;
use wf_storage::adapter::base::BaseStorageAdapter;
use wf_storage::context::StorageContext;
use wf_tools::callback::WorkflowOutput;
use wf_types::node::BaseStaticNode;
use wf_types::node::StaticNodeType;
use wf_types::workflow::edge::EdgeType;
use wf_types::workflow::WorkflowDefinition;

fn make_definition(id: &str) -> WorkflowDefinition {
    WorkflowDefinition {
        revision: 0,
        id: id.into(),
        name: format!("Workflow {}", id),
        description: None,
        r#type: None,
        version: Some("1.0.0".into()),
        nodes: vec![
            BaseStaticNode {
                references: Vec::new(),
                id: "start".into(),
                node_type: StaticNodeType::Start,
                name: Some("start".into()),
                description: None,
                config: None,
                execution_config: None,
            },
            BaseStaticNode {
                references: Vec::new(),
                id: "v1".into(),
                node_type: StaticNodeType::Variable,
                name: Some("v1".into()),
                description: None,
                config: Some(serde_json::json!({
                    "variable_name": "final",
                    "expression": "${input.greeting}",
                })),
                execution_config: None,
            },
            BaseStaticNode {
                references: Vec::new(),
                id: "end".into(),
                node_type: StaticNodeType::End,
                name: Some("end".into()),
                description: None,
                config: None,
                execution_config: None,
            },
        ],
        edges: vec![
            wf_types::workflow::Edge {
                id: "e1".into(),
                source_node_id: "start".into(),
                target_node_id: "v1".into(),
                r#type: EdgeType::Default,
                condition: None,
                label: None,
                description: None,
                weight: None,
                metadata: None,
                error_route: None,
            },
            wf_types::workflow::Edge {
                id: "e2".into(),
                source_node_id: "v1".into(),
                target_node_id: "end".into(),
                r#type: EdgeType::Default,
                condition: None,
                label: None,
                description: None,
                weight: None,
                metadata: None,
                error_route: None,
            },
        ],
        config: None,
        variables: None,
        input_strict: None,
        triggered_subworkflow_config: None,
        metadata: None,
        available_tools: None,
        hooks: None,
        layout: None,
        created_at: wf_common::now(),
        updated_at: wf_common::now(),
    }
}

/// A workflow with two intermediate variable nodes so a run can be
/// stopped partway (start -> v1 -> v2 -> end) and resumed from a
/// mid-execution checkpoint.
fn make_multi_step_definition(id: &str) -> WorkflowDefinition {
    WorkflowDefinition {
        revision: 0,
        id: id.into(),
        name: format!("Workflow {}", id),
        description: None,
        r#type: None,
        version: Some("1.0.0".into()),
        nodes: vec![
            BaseStaticNode {
                references: Vec::new(),
                id: "start".into(),
                node_type: StaticNodeType::Start,
                name: Some("start".into()),
                description: None,
                config: None,
                execution_config: None,
            },
            BaseStaticNode {
                references: Vec::new(),
                id: "v1".into(),
                node_type: StaticNodeType::Variable,
                name: Some("v1".into()),
                description: None,
                config: Some(serde_json::json!({
                    "variable_name": "step1",
                    "expression": "${input.greeting}",
                })),
                execution_config: None,
            },
            BaseStaticNode {
                references: Vec::new(),
                id: "v2".into(),
                node_type: StaticNodeType::Variable,
                name: Some("v2".into()),
                description: None,
                config: Some(serde_json::json!({
                    "variable_name": "final",
                    "expression": "${variables.step1}-done",
                })),
                execution_config: None,
            },
            BaseStaticNode {
                references: Vec::new(),
                id: "end".into(),
                node_type: StaticNodeType::End,
                name: Some("end".into()),
                description: None,
                config: None,
                execution_config: None,
            },
        ],
        edges: vec![
            wf_types::workflow::Edge {
                id: "e1".into(),
                source_node_id: "start".into(),
                target_node_id: "v1".into(),
                r#type: EdgeType::Default,
                condition: None,
                label: None,
                description: None,
                weight: None,
                metadata: None,
                error_route: None,
            },
            wf_types::workflow::Edge {
                id: "e2".into(),
                source_node_id: "v1".into(),
                target_node_id: "v2".into(),
                r#type: EdgeType::Default,
                condition: None,
                label: None,
                description: None,
                weight: None,
                metadata: None,
                error_route: None,
            },
            wf_types::workflow::Edge {
                id: "e3".into(),
                source_node_id: "v2".into(),
                target_node_id: "end".into(),
                r#type: EdgeType::Default,
                condition: None,
                label: None,
                description: None,
                weight: None,
                metadata: None,
                error_route: None,
            },
        ],
        config: None,
        variables: None,
        input_strict: None,
        triggered_subworkflow_config: None,
        metadata: None,
        available_tools: None,
        hooks: None,
        layout: None,
        created_at: wf_common::now(),
        updated_at: wf_common::now(),
    }
}

fn make_ctx() -> Arc<ApiContext> {
    Arc::new(ApiContext::new(
        StorageContext::new_memory(),
        Arc::new(ResourceRegistries::new()),
    ))
}

#[test]
fn converts_definition_to_graph() {
    let graph = definition_to_graph(&make_definition("wf-graph"));
    assert_eq!(graph.nodes.len(), 3);
    assert_eq!(graph.start_node_id.as_deref(), Some("start"));
    assert_eq!(graph.end_node_ids, vec!["end".to_string()]);
    assert_eq!(
        graph.nodes[1]
            .inner
            .get("variable_name")
            .and_then(|v| v.as_str()),
        Some("final")
    );
    assert_eq!(graph.nodes[1].node_type, "VARIABLE");
}

#[test]
fn derives_boundaries_from_node_types_not_positions() {
    let mut definition = make_definition("wf-order");
    definition.nodes.reverse();
    let graph = definition_to_graph(&definition);
    assert_eq!(graph.start_node_id.as_deref(), Some("start"));
    assert_eq!(graph.end_node_ids, vec!["end".to_string()]);
}

fn options_with(
    timeout: Option<u64>,
    max_execution_time: Option<u64>,
) -> wf_types::workflow_execution::WorkflowExecutionOptions {
    wf_types::workflow_execution::WorkflowExecutionOptions {
        file_scope: None,
        timeout,
        max_execution_time,
        ..crate::workflow::composition::empty_options()
    }
}

#[test]
fn entry_timeout_explicit_value_wins() {
    assert_eq!(
        entry_timeout_ms(&options_with(Some(5_000), Some(600_000))),
        Some(5_000)
    );
    // Explicit zero disables the entry wall clock entirely.
    assert_eq!(entry_timeout_ms(&options_with(Some(0), None)), None);
}

#[test]
fn entry_timeout_default_without_budget() {
    assert_eq!(
        entry_timeout_ms(&options_with(None, None)),
        Some(DEFAULT_EXECUTION_TIMEOUT_MS)
    );
    // 0 means an unlimited engine budget: the entry guard keeps its default
    // unless the caller/definition explicitly opts out with `timeout = 0`.
    assert_eq!(
        entry_timeout_ms(&options_with(None, Some(0))),
        Some(DEFAULT_EXECUTION_TIMEOUT_MS)
    );
}

#[test]
fn entry_timeout_raised_to_configured_engine_budget() {
    // A configured budget longer than the built-in default must not be
    // clamped by the API entry layer.
    assert_eq!(
        entry_timeout_ms(&options_with(None, Some(600_000))),
        Some(600_000)
    );
    // A shorter configured budget never lowers the entry guard below
    // the built-in default.
    assert_eq!(
        entry_timeout_ms(&options_with(None, Some(60_000))),
        Some(DEFAULT_EXECUTION_TIMEOUT_MS)
    );
}

#[test]
fn workflow_input_shape_gate() {
    assert!(validate_workflow_input(None).is_ok());
    assert!(validate_workflow_input(Some(&Value::Null)).is_ok());
    assert!(validate_workflow_input(Some(&serde_json::json!({}))).is_ok());
    assert!(validate_workflow_input(Some(&serde_json::json!({"a": 1}))).is_ok());
    assert!(validate_workflow_input(Some(&serde_json::json!([1]))).is_err());
    assert!(validate_workflow_input(Some(&serde_json::json!("x"))).is_err());
    assert!(validate_workflow_input(Some(&serde_json::json!(1))).is_err());
}

#[test]
fn workflow_input_typed_gate_checks_declared_types() {
    use wf_types::workflow_execution::{VariableDefinition, VariableValueType};
    let variables = vec![VariableDefinition {
        merge_strategy: None,
        name: "count".to_string(),
        value: serde_json::Value::Null,
        r#type: Some(VariableValueType::Number),
        properties: None,
        element_type: None,
        scope: None,
        readonly: None,
        required: None,
        metadata: None,
    }];
    assert!(validate_workflow_input_with_variables_and_policy(
        Some(&serde_json::json!({"count": 1})),
        Some(&variables),
        false
    )
    .is_ok());
    assert!(validate_workflow_input_with_variables_and_policy(
        Some(&serde_json::json!({"count": "many"})),
        Some(&variables),
        false
    )
    .is_err());
    assert!(validate_workflow_input_with_variables_and_policy(
        Some(&serde_json::json!({"other": "anything"})),
        Some(&variables),
        false
    )
    .is_ok());
}

#[tokio::test]
async fn executes_workflow_and_queries_status() {
    let ctx = make_ctx();
    let definition = make_definition("wf-exec-1");
    ctx.storage.workflow.save(&definition).await.unwrap();

    let output = execute(
        &ctx,
        ExecuteWorkflowParams {
            workflow_id: "wf-exec-1".into(),
            input: Some(serde_json::json!({"greeting": "hello"})),
            options: None,
            version: None,
            debug: None,

            directory: None,
        },
    )
    .await
    .expect("workflow should complete");
    assert!(!output.execution_id.is_empty());
    assert_eq!(output.result, serde_json::json!({"greeting": "hello"}));

    let status = status(&ctx, &output.execution_id.to_string())
        .await
        .expect("status query");
    assert_eq!(status, wf_types::ExecutionStatus::Completed);

    // The execution record is persisted with the full snapshot
    // (status / variables / node results / graph / timestamps).
    use wf_storage::adapter::base::BaseStorageAdapter;
    let executions = ctx.storage.workflow_execution.list(None).await.unwrap();
    assert_eq!(executions.len(), 1, "workflow execution must be persisted");
    let record = executions.into_iter().next().unwrap();
    assert_eq!(record.id, output.execution_id);
    assert_eq!(record.workflow_id, wf_types::Id::from("wf-exec-1"));
    assert_eq!(record.status, wf_types::ExecutionStatus::Completed);
    assert!(record.graph.is_some(), "graph must be captured");
    assert_eq!(
        record.output,
        Some(serde_json::json!({"greeting": "hello"}))
    );
    let variables = record.variables.expect("variables captured");
    assert!(
        variables.iter().any(|v| v.name == "final"),
        "workflow variables must be captured"
    );
    let node_results = record.node_results.expect("node results captured");
    assert!(
        node_results.iter().any(|r| r.node_id == "v1"),
        "node results must be captured"
    );
}

/// After a real `execute`, the persisted record is
/// readable through a fresh context (empty live registries), so the
/// persisted branches of the history / execution-state queries return real
/// data.
#[tokio::test]
async fn persisted_execution_readable_after_restart() {
    use wf_core::EventBus;
    use wf_llm::{LlmGateway, LlmResponseSpec, MockLlmClient};
    use wf_metrics::MetricsRegistry;

    let storage = Arc::new(StorageContext::new_memory());
    let definition = make_definition("wf-persist");
    storage.workflow.save(&definition).await.unwrap();

    let mock = Arc::new(MockLlmClient::new());
    mock.script(LlmResponseSpec::text("ok"));
    let gateway = Arc::new(LlmGateway::new());
    gateway.register_mock("mock", mock);

    let mut ctx1 = ApiContext::from_runtime_parts(
        storage.clone(),
        Arc::new(ResourceRegistries::new()),
        Arc::new(EventBus::new(64)),
        gateway.clone(),
        Arc::new(wf_tools::create_default_tool_registry()),
        Some(Arc::new(MetricsRegistry::new())),
    );
    ctx1 = ctx1.with_checkpoint_store(Arc::new(wf_storage::backend::StorageBackend::new_memory()));

    let ctx1 = Arc::new(ctx1);
    let output = execute(
        &ctx1,
        ExecuteWorkflowParams {
            workflow_id: "wf-persist".into(),
            input: Some(serde_json::json!({"greeting": "persist"})),
            options: None,
            version: None,
            debug: None,

            directory: None,
        },
    )
    .await
    .expect("workflow completes");
    let execution_id = output.execution_id.to_string();

    // A fresh context over the same storage has empty live registries: the
    // execution-state query must fall back to the persisted record.
    let ctx2 = Arc::new(ApiContext::from_runtime_parts(
        storage,
        Arc::new(ResourceRegistries::new()),
        Arc::new(EventBus::new(64)),
        gateway,
        Arc::new(wf_tools::create_default_tool_registry()),
        None,
    ));

    use crate::workflow::execution_state::workflow_execution_get_state;
    let view = workflow_execution_get_state(&ctx2, &execution_id)
        .await
        .expect("persisted state query");
    assert_eq!(view.source, "persisted");
    assert_eq!(view.status, wf_types::ExecutionStatus::Completed);
    assert!(
        view.variables.contains_key("final"),
        "workflow variables must round-trip through the persisted record"
    );

    // The execution is also visible to `list_executions` and `search`.
    let listed = crate::workflow::list_executions(&ctx2, None).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, output.execution_id);

    use crate::analysis::search::{SearchOptions, SearchResourceType};
    let hits = crate::analysis::search::search(
        &ctx2,
        "wf-persist",
        &SearchOptions {
            types: Some(vec![SearchResourceType::Execution]),
            ..Default::default()
        },
    )
    .await
    .expect("search executions");
    assert!(
        hits.items.iter().any(|h| h.id == execution_id),
        "persisted execution must be searchable"
    );
}

#[tokio::test]
async fn rejects_unknown_workflow() {
    let ctx = make_ctx();
    let err = execute(
        &ctx,
        ExecuteWorkflowParams {
            workflow_id: "missing".into(),
            input: None,
            options: None,
            version: None,
            debug: None,

            directory: None,
        },
    )
    .await
    .expect_err("unknown workflow must fail");
    assert!(matches!(err, ApiError::NotFound { .. }));
}

#[tokio::test]
async fn checkpoint_create_and_restore_roundtrip() {
    let ctx = make_ctx();
    let definition = make_definition("wf-cp-1");
    ctx.storage.workflow.save(&definition).await.unwrap();

    let output = execute(
        &ctx,
        ExecuteWorkflowParams {
            workflow_id: "wf-cp-1".into(),
            input: Some(serde_json::json!({"greeting": "cp"})),
            options: None,
            version: None,
            debug: None,

            directory: None,
        },
    )
    .await
    .expect("workflow completes");

    let id = output.execution_id.to_string();
    let checkpoint_id = create_checkpoint(&ctx, &id)
        .await
        .expect("create checkpoint");

    let restored = restore_checkpoint(&ctx, &checkpoint_id)
        .await
        .expect("restore checkpoint");
    assert_eq!(restored.execution_id, id);
    assert_eq!(restored.checkpoint_id, checkpoint_id);
    assert_eq!(restored.status, "Completed");
    // Node results captured in the checkpoint snapshot round-trip.
    let node_results = restored.node_results.expect("node results captured");
    assert!(node_results.contains_key("v1"));

    // Checkpoints are persisted onto the shared checkpoint store. With
    // checkpoints enabled by default the execution itself creates a
    // start/node/end snapshot chain, and the manual checkpoint is
    // appended on top.
    use wf_storage::domain::store::Store;
    let listed = ctx.checkpoint_store.list(None).await.unwrap();
    assert!(
        !listed.is_empty(),
        "execution checkpoints must be persisted on the shared store"
    );
}

/// A checkpoint captured mid-execution restores into a
/// runnable entity that resumes from the breakpoint and produces the same
/// final result as a full uninterrupted run.
#[tokio::test]
async fn restore_checkpoint_then_resume_continues_from_breakpoint() {
    let ctx = make_ctx();
    let definition = make_multi_step_definition("wf-cp-break");
    ctx.storage.workflow.save(&definition).await.unwrap();

    let full = execute(
        &ctx,
        ExecuteWorkflowParams {
            workflow_id: "wf-cp-break".into(),
            input: Some(serde_json::json!({"greeting": "hi"})),
            options: None,
            version: None,
            debug: None,

            directory: None,
        },
    )
    .await
    .expect("full run completes");

    // Stop partway (after start + v1) via the step budget: the run rejects
    // completion before v2, and the engine's automatic checkpoint at v1
    // captures a genuine mid-execution state.
    let mut partial_options = default_options();
    partial_options.max_steps = Some(2);
    let err = execute(
        &ctx,
        ExecuteWorkflowParams {
            workflow_id: "wf-cp-break".into(),
            input: Some(serde_json::json!({"greeting": "hi"})),
            options: Some(partial_options),
            version: None,
            debug: None,

            directory: None,
        },
    )
    .await
    .expect_err("step budget before END must reject completion");
    assert!(err.to_string().contains("max_steps"));
    let full_id = full.execution_id.to_string();
    let execution_id = wf_core::registry::Registry::list(&ctx.workflow_executions)
        .into_iter()
        .find(|id| id != &full_id)
        .expect("partial execution id");
    let entity = ctx.workflow_execution(&execution_id).expect("live entity");
    let completed = entity.state.read().await.completed_nodes().to_vec();
    assert!(
        completed.contains(&"v1".to_string()) && !completed.contains(&"v2".to_string()),
        "partial run must stop after v1, got {completed:?}"
    );

    use wf_checkpoint::CheckpointStateManager;
    let sm = wf_checkpoint::WorkflowCheckpointStateManager::new(ctx.checkpoint_store.clone());
    let checkpoint_id = sm
        .get_latest(&execution_id)
        .await
        .expect("checkpoint exists")
        .expect("mid-run checkpoint exists")
        .id;

    let restored = restore_checkpoint(&ctx, &checkpoint_id)
        .await
        .expect("restore checkpoint");
    assert_eq!(restored.execution_id, execution_id);
    // The restored snapshot carries v1's result and the breakpoint node.
    let node_results = restored.node_results.expect("node results captured");
    assert!(node_results.contains_key("v1"));
    assert!(
        !node_results.contains_key("v2"),
        "v2 must not have run before the breakpoint"
    );
    assert!(
        restored.variables.contains_key("step1"),
        "step1 variable must be restored"
    );

    // Restore-and-resume drives the restored entity to completion and the
    // final output matches the uninterrupted full run.
    let resumed = restore_and_resume(&ctx, &checkpoint_id)
        .await
        .expect("restore and resume");
    assert_eq!(resumed.result, full.result);
    assert_eq!(resumed.execution_id.to_string(), execution_id);
}

#[tokio::test]
async fn resume_returns_resumed_execution_result() {
    let ctx = make_ctx();
    let definition = make_definition("wf-resume-1");
    ctx.storage.workflow.save(&definition).await.unwrap();

    let output = execute(
        &ctx,
        ExecuteWorkflowParams {
            workflow_id: "wf-resume-1".into(),
            input: Some(serde_json::json!({"greeting": "r"})),
            options: None,
            version: None,
            debug: None,

            directory: None,
        },
    )
    .await
    .expect("workflow completes");

    let resumed = resume(&ctx, &output.execution_id.to_string())
        .await
        .expect("resume completed execution");
    assert_eq!(resumed.result, serde_json::json!({"greeting": "r"}));
}

#[tokio::test]
async fn short_timeout_maps_to_timeout_error() {
    // The `with_timeout` primitive is what `execute`/`run` wrap their
    // futures with; a short deadline over a slow future must map onto
    // `ApiError::Timeout`.
    let err = crate::infra::error::with_timeout(Duration::from_millis(10), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        Ok::<_, ApiError>(WorkflowOutput {
            execution_id: wf_types::Id::from("x".to_string()),
            result: Value::Null,
        })
    })
    .await
    .expect_err("short deadline must elapse");
    assert!(matches!(err, ApiError::Timeout(_)));
}

#[tokio::test]
async fn execution_summaries_project_persisted_records() {
    let ctx = make_ctx();
    let definition = make_definition("wf-sum-1");
    ctx.storage.workflow.save(&definition).await.unwrap();
    let output = execute(
        &ctx,
        ExecuteWorkflowParams {
            workflow_id: "wf-sum-1".into(),
            input: Some(serde_json::json!({"greeting": "hi"})),
            options: None,
            version: None,
            debug: None,

            directory: None,
        },
    )
    .await
    .expect("workflow completes");

    let summaries = execution_summaries(&ctx, None).await.unwrap();
    let execution = summaries
        .iter()
        .find(|s| s.id.as_str() == output.execution_id.as_str())
        .expect("execution present");
    assert_eq!(execution.workflow_id, "wf-sum-1");
    assert!(matches!(
        execution.status,
        wf_types::ExecutionStatus::Completed
    ));
    assert!(execution.elapsed_ms.is_some());
    assert_eq!(execution.error_count, 0);

    let filtered = execution_summaries(
        &ctx,
        Some(
            wf_storage::adapter::execution::WorkflowExecutionListOptions {
                workflow_id_filter: Some("wf-sum-1".into()),
                ..Default::default()
            },
        ),
    )
    .await
    .unwrap();
    assert_eq!(filtered.len(), 1);
}

#[tokio::test]
async fn build_hierarchy_carries_depth_root_and_fork_path() {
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
    let fork_manager = root_manager
        .derive_child(
            "branch".to_string(),
            wf_types::execution::ExecutionType::Workflow,
            Some(wf_types::execution::ForkPath::new("fork-1", "path-a")),
        )
        .expect("derive");
    let entity =
        wf_workflow::entity::WorkflowExecutionEntity::new("child".to_string(), "wf-1".to_string())
            .with_hierarchy_manager(child_manager);
    let fork_entity =
        wf_workflow::entity::WorkflowExecutionEntity::new("branch".to_string(), "wf-1".to_string())
            .with_hierarchy_manager(fork_manager);
    let hierarchy = super::checkpoint::build_hierarchy(&entity)
        .await
        .expect("hierarchy built");
    assert_eq!(hierarchy.depth(), 1);
    assert_eq!(hierarchy.root_execution_id(), "root");
    assert_eq!(hierarchy.parent_execution_id().as_deref(), Some("root"));
    assert_eq!(hierarchy.ancestors(), vec!["root".to_string()]);
    // Creation provenance belongs to the child, never to a child list on
    // the parent.
    assert!(hierarchy.fork_path.is_none());
    let fork_hierarchy = super::checkpoint::build_hierarchy(&fork_entity)
        .await
        .expect("hierarchy built");
    assert_eq!(
        fork_hierarchy
            .fork_path
            .as_ref()
            .map(|p| p.branch_path_id()),
        Some("path-a")
    );
}

#[tokio::test]
async fn restore_relinks_depth_root_and_children() {
    let ctx = make_ctx();
    let definition = make_multi_step_definition("wf-restore-hier");
    ctx.storage.workflow.save(&definition).await.unwrap();
    let output = execute(
        &ctx,
        ExecuteWorkflowParams {
            workflow_id: "wf-restore-hier".into(),
            input: Some(serde_json::json!({"greeting": "hi"})),
            options: None,
            version: None,
            debug: None,

            directory: None,
        },
    )
    .await
    .expect("workflow completes");
    let checkpoint_id = create_checkpoint(&ctx, &output.execution_id.to_string())
        .await
        .expect("create checkpoint");
    let restored = restore_checkpoint(&ctx, &checkpoint_id)
        .await
        .expect("restore succeeds");
    let entity = restored.entity;
    assert!(entity.parent_execution_id().is_none());
    assert_eq!(entity.get_hierarchy_depth(), 0);
}

#[tokio::test]
async fn executes_pinned_version_instead_of_current_definition() {
    let ctx = make_ctx();
    let pinned = make_definition("wf-versioned");
    ctx.storage.workflow.save(&pinned).await.unwrap();
    crate::workflow::version::save_workflow_version(&ctx, "wf-versioned", "1.0.0", &pinned)
        .await
        .expect("pin the initial definition");

    // Break the live definition so a current-definition run cannot succeed;
    // only the pinned snapshot stays executable.
    let mut broken = pinned.clone();
    broken.version = Some("2.0.0".into());
    broken
        .nodes
        .retain(|node| node.node_type != StaticNodeType::Start);
    ctx.storage.workflow.save(&broken).await.unwrap();

    let output = execute(
        &ctx,
        ExecuteWorkflowParams {
            workflow_id: "wf-versioned".into(),
            version: Some("1.0.0".into()),
            input: Some(serde_json::json!({"greeting": "pinned"})),
            options: None,
            debug: None,

            directory: None,
        },
    )
    .await
    .expect("pinned version executes from the saved snapshot");
    assert_eq!(output.result, serde_json::json!({"greeting": "pinned"}));

    let records = ctx.storage.workflow_execution.list(None).await.unwrap();
    assert_eq!(records.len(), 1, "only the pinned run is persisted");
    assert_eq!(records[0].workflow_version.as_deref(), Some("1.0.0"));

    let unknown = execute(
        &ctx,
        ExecuteWorkflowParams {
            workflow_id: "wf-versioned".into(),
            version: Some("9.9.9".into()),
            input: None,
            options: None,
            debug: None,

            directory: None,
        },
    )
    .await;
    assert!(unknown.is_err(), "unknown version must not execute");

    let current = execute(
        &ctx,
        ExecuteWorkflowParams {
            workflow_id: "wf-versioned".into(),
            version: None,
            input: None,
            options: None,
            debug: None,

            directory: None,
        },
    )
    .await;
    assert!(
        current.is_err(),
        "broken current definition must fail validation"
    );
}

#[tokio::test]
async fn rerun_links_new_execution_to_source() {
    let ctx = make_ctx();
    ctx.storage
        .workflow
        .save(&make_definition("wf-rerun"))
        .await
        .unwrap();
    crate::workflow::version::save_workflow_version(
        &ctx,
        "wf-rerun",
        "1.0.0",
        &make_definition("wf-rerun"),
    )
    .await
    .unwrap();

    let first = execute(
        &ctx,
        ExecuteWorkflowParams {
            workflow_id: "wf-rerun".into(),
            version: Some("1.0.0".into()),
            input: Some(serde_json::json!({"greeting": "again"})),
            options: None,
            debug: None,

            directory: None,
        },
    )
    .await
    .expect("first run should complete");

    let second = super::lifecycle::rerun(&ctx, &first.execution_id.to_string())
        .await
        .expect("rerun should complete");
    assert_ne!(second.execution_id, first.execution_id);

    let record = crate::workflow::execution::get_execution(&ctx, &second.execution_id.to_string())
        .await
        .expect("rerun record must be persisted");
    assert_eq!(record.workflow_version.as_deref(), Some("1.0.0"));
    assert_eq!(
        record.rerun_of,
        Some(first.execution_id.clone()),
        "rerun record must point back at its source"
    );
}

#[test]
fn runtime_budgets_must_be_positive_when_set() {
    use super::lifecycle::validate_runtime_options;
    assert!(validate_runtime_options(None).is_ok());
    let mut options = super::lifecycle::default_options();
    assert!(validate_runtime_options(Some(&options)).is_ok());
    options.max_steps = Some(0);
    assert!(validate_runtime_options(Some(&options)).is_err());
    options.max_steps = Some(3);
    // Explicit zero disables a wall-clock bound instead of being rejected.
    options.timeout = Some(0);
    options.node_timeout = Some(0);
    options.max_execution_time = Some(0);
    assert!(validate_runtime_options(Some(&options)).is_ok());
    options.max_navigation_multiplier = Some(0);
    assert!(validate_runtime_options(Some(&options)).is_err());
}

#[tokio::test]
async fn debug_marker_persists_and_rerun_preserves_it() {
    let ctx = make_ctx();
    ctx.storage
        .workflow
        .save(&make_definition("wf-debug"))
        .await
        .unwrap();
    crate::workflow::version::save_workflow_version(
        &ctx,
        "wf-debug",
        "1.0.0",
        &make_definition("wf-debug"),
    )
    .await
    .unwrap();
    let output = execute(
        &ctx,
        ExecuteWorkflowParams {
            workflow_id: "wf-debug".into(),
            version: None,
            input: None,
            options: None,
            debug: Some(true),

            directory: None,
        },
    )
    .await
    .expect("debug run should complete");
    let record = crate::workflow::execution::get_execution(&ctx, &output.execution_id.to_string())
        .await
        .expect("debug record must be persisted");
    assert_eq!(record.debug, Some(true));
    let second = super::lifecycle::rerun(&ctx, &output.execution_id.to_string())
        .await
        .expect("rerun should complete");
    let rerun_record =
        crate::workflow::execution::get_execution(&ctx, &second.execution_id.to_string())
            .await
            .expect("rerun record must be persisted");
    assert_eq!(rerun_record.debug, Some(true));
}

#[tokio::test]
async fn resume_snapshot_carries_frozen_prompt_headers() {
    // The per-execution frozen prompt header lives in an internal
    // (`__`-prefixed) variable. The resume snapshot is the restore
    // input for a checkpointed execution, so the frozen header must
    // ride it verbatim: after a checkpoint/restore roundtrip the
    // execution must keep rendering under the header it froze, even
    // if the template changed in between.
    let ctx = make_ctx();
    let entity = Arc::new(wf_workflow::entity::WorkflowExecutionEntity::new(
        wf_types::Id::from("exec-frozen-header"),
        wf_types::Id::from("wf-frozen"),
    ));
    entity.variables().insert(
        "__prompt_header__abc123".to_string(),
        Value::String("frozen header text".to_string()),
    );
    let snapshot = entity_resume_snapshot(&ctx, &entity).await;
    assert_eq!(
        snapshot
            .variable_state
            .variables
            .get("__prompt_header__abc123"),
        Some(&Value::String("frozen header text".to_string()))
    );
}

#[tokio::test]
async fn directory_bindings_resolve_on_execute_and_guard_fails_closed() {
    use super::lifecycle::guard_bindings_resolved;
    use crate::workflow::directory_policy::BINDINGS_RESOLVED_VAR;

    let ctx = make_ctx();
    let dir = tempfile::tempdir().expect("temp workspace");
    let mut definition = make_definition("wf-dir-guard");
    definition.config = Some(
        serde_json::from_value(serde_json::json!({
            "directories": [{"policy": "plan"}]
        }))
        .expect("workflow config"),
    );
    ctx.storage.workflow.save(&definition).await.unwrap();

    let output = execute(
        &ctx,
        ExecuteWorkflowParams {
            workflow_id: "wf-dir-guard".into(),
            input: Some(serde_json::json!({"greeting": "hello", "session_key": "guard-test"})),
            options: None,
            version: None,
            debug: None,
            directory: Some(dir.path().to_string_lossy().to_string()),
        },
    )
    .await
    .expect("workflow with a directory binding should complete");

    // The launch path resolved the binding: the guard marker is set and the
    // session document was claimed on disk.
    let entity = ctx
        .workflow_execution(&output.execution_id.to_string())
        .expect("execution entity");
    assert_eq!(
        entity.get_variable(BINDINGS_RESOLVED_VAR),
        Some(Value::Bool(true))
    );
    // The claim protocol creates the ownership record; the document itself
    // is written later by the workflow.
    assert!(dir
        .path()
        .join(".wf/plan/.state/sessions/guard-test/claims.json")
        .exists());

    // An entity without the marker (a launch path that skipped binding
    // resolution) is rejected instead of running un-narrowed.
    let bare = Arc::new(wf_workflow::entity::WorkflowExecutionEntity::new(
        wf_types::Id::from("exec-no-guard"),
        wf_types::Id::from("wf-dir-guard"),
    ));
    let error = guard_bindings_resolved(&bare).expect_err("guard must reject");
    match error {
        ApiError::Validation(message) => {
            assert!(message.contains("directory bindings"));
        }
        other => panic!("expected validation error, got {other:?}"),
    }
}

fn trigger_stored(event_type: &str, version: &str) -> wf_types::TriggerTemplateStorageMetadata {
    wf_types::TriggerTemplateStorageMetadata {
        id: "tt-1".into(),
        name: "guard".into(),
        trigger_type: "event".into(),
        description: None,
        version: Some(version.into()),
        category: None,
        tags: None,
        enabled: true,
        max_triggers: None,
        priority: None,
        dispatch_mode: None,
        condition: Some(serde_json::json!({"event_type": event_type})),
        action_config: Some(serde_json::json!({
            "type": "set_variable",
            "variable_name": "hit",
            "value": version,
        })),
        derived_from: None,
        revision: 0,
        created_at: 1000,
        updated_at: 1000,
    }
}

/// A typed trigger reference pinned to a version freezes that snapshot
/// at graph resolution: the pin registers under the execution id and
/// the snapshot instance warms the shared cache, so later live edits
/// cannot drift the running execution. A missing snapshot fails
/// resolution outright.
#[tokio::test]
async fn pinned_trigger_reference_freezes_snapshot_at_resolution() {
    use wf_storage::adapter::base::BaseStorageAdapter;
    use wf_storage::adapter::trigger_template::TriggerTemplateStorageAdapter;
    let ctx = make_ctx();
    ctx.storage
        .trigger_template
        .save(&trigger_stored("new_event", "2.0.0"))
        .await
        .unwrap();
    ctx.storage
        .trigger_template
        .save_version(
            "tt-1",
            "1.0.0",
            wf_types::SnapshotKind::Release,
            "manual",
            &trigger_stored("old_event", "1.0.0"),
        )
        .await
        .unwrap();

    let mut parent = make_definition("wf-parent");
    parent.nodes[1].references = vec![wf_types::node::NodeReference::TriggerTemplate {
        id: "tt-1".into(),
        version: Some("1.0.0".into()),
    }];
    super::graph::resolve_graph_for_definition(&ctx, "wf-parent", &mut parent, Some("exec-1"))
        .await
        .unwrap();
    let pins = ctx.execution_contexts.trigger_pins_for("exec-1");
    assert_eq!(pins.len(), 1);
    assert_eq!(pins[0].template_id, "tt-1");
    assert_eq!(pins[0].version, "1.0.0");
    let cached = ctx
        .execution_contexts
        .cached_trigger_template("tt-1", "1.0.0")
        .expect("snapshot warmed");
    assert_eq!(cached.source_version.as_deref(), Some("1.0.0"));
    assert_eq!(
        cached.condition.as_ref().expect("condition").event_type,
        "old_event"
    );
    ctx.execution_contexts.unregister_trigger_pins("exec-1");
    assert!(ctx.execution_contexts.trigger_pins_for("exec-1").is_empty());

    // A pinned version with no snapshot fails resolution.
    let mut parent = make_definition("wf-parent");
    parent.nodes[1].references = vec![wf_types::node::NodeReference::TriggerTemplate {
        id: "tt-1".into(),
        version: Some("9.9.9".into()),
    }];
    let err =
        super::graph::resolve_graph_for_definition(&ctx, "wf-parent", &mut parent, Some("exec-2"))
            .await
            .unwrap_err();
    assert!(
        matches!(err, ApiError::NotFound { .. }),
        "missing pinned snapshot must fail resolution: {err:?}"
    );
    assert!(
        ctx.execution_contexts.trigger_pins_for("exec-2").is_empty(),
        "a failed freeze registers no pins"
    );
}

#[tokio::test]
async fn pinned_subworkflow_reference_freezes_snapshot_graph() {
    let ctx = make_ctx();
    let child = make_definition("wf-child");
    ctx.storage.workflow.save(&child).await.unwrap();
    crate::workflow::version::save_workflow_version(&ctx, "wf-child", "1.0.0", &child)
        .await
        .unwrap();

    let mut parent = make_definition("wf-parent");
    parent.nodes[1].node_type = StaticNodeType::Subgraph;
    parent.nodes[1].references = vec![wf_types::node::NodeReference::SubWorkflow {
        id: "wf-child".into(),
        version: Some("1.0.0".into()),
    }];
    ctx.storage.workflow.save(&parent).await.unwrap();

    let graph = super::graph::resolve_graph(&ctx, "wf-parent")
        .await
        .unwrap();
    let subgraph = graph
        .nodes
        .iter()
        .find(|node| node.id == "v1")
        .expect("subgraph node remains in the resolved graph");
    assert_eq!(subgraph.inner["subgraph_id"], "wf-child:v1.0.0");
    assert!(subgraph.inner.get("subgraph_version").is_none());
    assert!(wf_workflow::registry::lookup_graph("wf-child:v1.0.0").is_some());
}

#[tokio::test]
async fn replace_workflow_rejects_stale_writer_and_preserves_prior_state() {
    let ctx = make_ctx();
    crate::workflow::definition::save_workflow(&ctx, &make_definition("wf-replace"))
        .await
        .unwrap();
    let stored = crate::workflow::definition::get_workflow(&ctx, "wf-replace")
        .await
        .unwrap();

    assert_eq!(stored.revision, 1, "a new formal row starts at revision 1");
    let mut stale = stored.clone();
    stale.name = "Stale writer".into();
    stale.revision = 0;

    // A writer that did not read the current revision cannot overwrite
    // it, and the rejected replace leaves no preservation snapshot.
    let err = crate::workflow::definition::replace_workflow(&ctx, &stale)
        .await
        .unwrap_err();
    assert!(
        matches!(err, ApiError::Conflict(_)),
        "stale replace must conflict: {err:?}"
    );
    assert!(
        crate::workflow::list_workflow_versions(&ctx, "wf-replace")
            .await
            .unwrap()
            .is_empty(),
        "a conflicted replace must not create a prior-state snapshot"
    );
    assert_eq!(
        crate::workflow::definition::get_workflow(&ctx, "wf-replace")
            .await
            .unwrap()
            .name,
        "Workflow wf-replace"
    );

    // A faithful replace preserves the prior state as a snapshot first.
    let mut update = stored.clone();
    update.name = "Renamed".into();
    crate::workflow::definition::replace_workflow(&ctx, &update)
        .await
        .unwrap();
    let replaced = crate::workflow::definition::get_workflow(&ctx, "wf-replace")
        .await
        .unwrap();
    assert_eq!(replaced.name, "Renamed");
    assert_eq!(
        replaced.revision, 2,
        "a replace advances the revision by one"
    );

    // A second faithful replace advances again, and replaying the first
    // revision now conflicts.
    let mut second = replaced.clone();
    second.name = "Renamed again".into();
    crate::workflow::definition::replace_workflow(&ctx, &second)
        .await
        .unwrap();
    assert_eq!(
        crate::workflow::definition::get_workflow(&ctx, "wf-replace")
            .await
            .unwrap()
            .revision,
        3
    );
    let err = crate::workflow::definition::replace_workflow(&ctx, &replaced)
        .await
        .unwrap_err();
    assert!(
        matches!(err, ApiError::Conflict(_)),
        "replayed revision must conflict: {err:?}"
    );
    let versions = crate::workflow::list_workflow_versions(&ctx, "wf-replace")
        .await
        .unwrap();
    assert!(
        versions.iter().any(|v| v.name == "Workflow wf-replace"),
        "prior state must be preserved: {versions:?}"
    );
}
