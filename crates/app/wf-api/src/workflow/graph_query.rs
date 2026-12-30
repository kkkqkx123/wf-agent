//! Workflow graph structure query API.
//!
//! Thin wrappers: the graph conversion lives in `workflow_execution`
//! (`definition_to_graph` / `resolve_graph`) and the graph algorithms in
//! `wf-workflow::analysis`. This module only exposes them as query functions
//! over a stored workflow id.

use std::collections::BTreeMap;

use serde::Serialize;

use wf_core::registry::Registry;
use wf_types::workflow_execution::{WorkflowEdge, WorkflowGraphStructure, WorkflowNode};

use crate::infra::context::ApiContext;
use crate::infra::error::ApiResult;

/// Node view of a workflow graph.
#[derive(Debug, Clone, Serialize)]
pub struct GraphNodeView {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub node_type: String,
}

/// Edge view of a workflow graph.
#[derive(Debug, Clone, Serialize)]
pub struct GraphEdgeView {
    pub id: String,
    pub source_node_id: String,
    pub target_node_id: String,
    pub edge_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
}

/// Aggregate summary of a workflow graph.
#[derive(Debug, Clone, Serialize)]
pub struct GraphSummary {
    pub workflow_id: String,
    pub node_count: usize,
    pub edge_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_node_id: Option<String>,
    pub end_node_ids: Vec<String>,
    pub node_counts_by_type: BTreeMap<String, usize>,
}

/// Neighbors of one graph node: its predecessors and successors.
#[derive(Debug, Clone, Serialize)]
pub struct GraphNeighborsView {
    pub node_id: String,
    pub predecessors: Vec<String>,
    pub successors: Vec<String>,
}

/// Resolve the executable graph of a stored workflow (validated).
pub async fn get_graph(ctx: &ApiContext, workflow_id: &str) -> ApiResult<WorkflowGraphStructure> {
    crate::workflow::workflow_execution::resolve_graph(ctx, workflow_id).await
}

/// Aggregate summary of a workflow graph.
pub async fn graph_summary(ctx: &ApiContext, workflow_id: &str) -> ApiResult<GraphSummary> {
    let graph = get_graph(ctx, workflow_id).await?;
    let mut node_counts_by_type = BTreeMap::new();
    for node in &graph.nodes {
        *node_counts_by_type
            .entry(node.node_type.clone())
            .or_insert(0) += 1;
    }
    Ok(GraphSummary {
        workflow_id: workflow_id.to_string(),
        node_count: graph.nodes.len(),
        edge_count: graph.edges.len(),
        start_node_id: graph.start_node_id,
        end_node_ids: graph.end_node_ids,
        node_counts_by_type,
    })
}

/// All nodes of a workflow graph.
pub async fn graph_nodes(ctx: &ApiContext, workflow_id: &str) -> ApiResult<Vec<GraphNodeView>> {
    Ok(get_graph(ctx, workflow_id)
        .await?
        .nodes
        .into_iter()
        .map(graph_node_view)
        .collect())
}

/// Nodes of a workflow graph filtered by node type.
pub async fn graph_nodes_by_type(
    ctx: &ApiContext,
    workflow_id: &str,
    node_type: &str,
) -> ApiResult<Vec<GraphNodeView>> {
    Ok(get_graph(ctx, workflow_id)
        .await?
        .nodes
        .into_iter()
        .filter(|n| n.node_type == node_type)
        .map(graph_node_view)
        .collect())
}

/// All edges of a workflow graph.
pub async fn graph_edges(ctx: &ApiContext, workflow_id: &str) -> ApiResult<Vec<GraphEdgeView>> {
    Ok(get_graph(ctx, workflow_id)
        .await?
        .edges
        .into_iter()
        .map(graph_edge_view)
        .collect())
}

/// Predecessors and successors of a graph node.
pub async fn graph_node_neighbors(
    ctx: &ApiContext,
    workflow_id: &str,
    node_id: &str,
) -> ApiResult<GraphNeighborsView> {
    let graph = get_graph(ctx, workflow_id).await?;
    Ok(GraphNeighborsView {
        node_id: node_id.to_string(),
        predecessors: graph
            .edges
            .iter()
            .filter(|e| e.target_node_id == node_id)
            .map(|e| e.source_node_id.clone())
            .collect(),
        successors: graph
            .edges
            .iter()
            .filter(|e| e.source_node_id == node_id)
            .map(|e| e.target_node_id.clone())
            .collect(),
    })
}

/// Full structural analysis of a workflow graph (cycles / topo sort /
/// reachability / node-type distribution). Passthrough to
/// `wf-workflow::analysis::analyze_graph`.
pub async fn graph_analysis(
    ctx: &ApiContext,
    workflow_id: &str,
) -> ApiResult<wf_workflow::analysis::GraphAnalysis> {
    let graph = get_graph(ctx, workflow_id).await?;
    Ok(wf_workflow::analysis::analyze_graph(&graph))
}

/// Detect structural cycles in a workflow graph.
pub async fn graph_detect_cycles(
    ctx: &ApiContext,
    workflow_id: &str,
) -> ApiResult<wf_workflow::analysis::CycleDetectionResult> {
    let graph = get_graph(ctx, workflow_id).await?;
    Ok(wf_workflow::analysis::detect_cycles(&graph))
}

/// Topological sort of a workflow graph.
pub async fn graph_topological_sort(
    ctx: &ApiContext,
    workflow_id: &str,
) -> ApiResult<wf_workflow::analysis::TopologicalSortResult> {
    let graph = get_graph(ctx, workflow_id).await?;
    Ok(wf_workflow::analysis::topological_sort(&graph))
}

/// Reachability analysis of a workflow graph.
pub async fn graph_reachability(
    ctx: &ApiContext,
    workflow_id: &str,
) -> ApiResult<wf_workflow::analysis::ReachabilityResult> {
    let graph = get_graph(ctx, workflow_id).await?;
    Ok(wf_workflow::analysis::analyze_reachability(&graph))
}

/// Ids of the workflows currently registered in the execution index.
pub async fn list_graph_workflows(ctx: &ApiContext) -> ApiResult<Vec<String>> {
    Ok(ctx.registries.workflows().list())
}

// ── text export ─────────────────────────────────────────────────────────

/// Cap for one batch export request. Exporting is a review/debug aid, not
/// a bulk transfer path, so an unbounded id list is rejected instead of
/// pinning the request on a large preallocated result.
pub const MAX_GRAPH_EXPORT_BATCH: usize = 100;

/// Exported text of one workflow graph.
#[derive(Debug, Clone, Serialize)]
pub struct GraphExportView {
    pub workflow_id: String,
    /// Review-facing text. Stable for the same graph: no timestamps, no
    /// execution state, no coordinates.
    pub text: String,
}

/// One entry of a batch export. A failed entry carries the error and no
/// text, so a single bad id never hides the other results.
#[derive(Debug, Clone, Serialize)]
pub struct GraphExportItem {
    pub workflow_id: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Export one stored workflow graph as review text.
///
/// Resolution runs first, so an unresolvable or invalid graph returns the
/// validation error instead of a partial rendering.
pub async fn export_graph_text(ctx: &ApiContext, workflow_id: &str) -> ApiResult<GraphExportView> {
    let graph = get_graph(ctx, workflow_id).await?;
    Ok(GraphExportView {
        workflow_id: workflow_id.to_string(),
        text: wf_workflow::export_graph_text(&graph),
    })
}

/// Export a batch of workflow graphs, one entry per requested id in the
/// requested order. Each id resolves independently.
pub async fn export_graphs_text(
    ctx: &ApiContext,
    workflow_ids: &[String],
) -> ApiResult<Vec<GraphExportItem>> {
    if workflow_ids.is_empty() {
        return Err(crate::infra::error::ApiError::Validation(
            "graph export requires at least one workflow id".to_string(),
        ));
    }
    if workflow_ids.len() > MAX_GRAPH_EXPORT_BATCH {
        return Err(crate::infra::error::ApiError::Validation(format!(
            "graph export accepts at most {MAX_GRAPH_EXPORT_BATCH} workflow ids per request, got {}",
            workflow_ids.len()
        )));
    }
    let mut items = Vec::with_capacity(workflow_ids.len());
    for workflow_id in workflow_ids {
        items.push(match export_graph_text(ctx, workflow_id).await {
            Ok(view) => GraphExportItem {
                workflow_id: view.workflow_id,
                ok: true,
                text: Some(view.text),
                error: None,
            },
            Err(e) => GraphExportItem {
                workflow_id: workflow_id.clone(),
                ok: false,
                text: None,
                error: Some(e.to_string()),
            },
        });
    }
    Ok(items)
}

fn graph_node_view(node: WorkflowNode) -> GraphNodeView {
    GraphNodeView {
        id: node.id,
        name: node.name,
        node_type: node.node_type,
    }
}

fn graph_edge_view(edge: WorkflowEdge) -> GraphEdgeView {
    GraphEdgeView {
        id: edge.id,
        source_node_id: edge.source_node_id,
        target_node_id: edge.target_node_id,
        edge_type: format!("{:?}", edge.r#type),
        condition: edge.condition,
    }
}

// ── execution graph queries ─────────────────────────────────────────────

/// Resolve the graph of an executed workflow: the persisted execution's own
/// graph when present, otherwise its workflow definition converted to a
/// graph. Empty graph when the execution cannot be resolved.
pub async fn get_execution_graph(
    ctx: &ApiContext,
    execution_id: &str,
) -> ApiResult<WorkflowGraphStructure> {
    Ok(
        crate::workflow::execution_graph::resolve_graph(ctx, execution_id)
            .await?
            .unwrap_or_else(|| WorkflowGraphStructure {
                nodes: Vec::new(),
                edges: Vec::new(),
                start_node_id: None,
                end_node_ids: Vec::new(),
                error_default: None,
            }),
    )
}

/// Nodes of an execution's graph.
pub async fn execution_graph_nodes(
    ctx: &ApiContext,
    execution_id: &str,
) -> ApiResult<Vec<GraphNodeView>> {
    Ok(get_execution_graph(ctx, execution_id)
        .await?
        .nodes
        .into_iter()
        .map(graph_node_view)
        .collect())
}

/// Edges of an execution's graph.
pub async fn execution_graph_edges(
    ctx: &ApiContext,
    execution_id: &str,
) -> ApiResult<Vec<GraphEdgeView>> {
    Ok(get_execution_graph(ctx, execution_id)
        .await?
        .edges
        .into_iter()
        .map(graph_edge_view)
        .collect())
}

/// Neighbors of a node in an execution's graph.
pub async fn execution_graph_node_neighbors(
    ctx: &ApiContext,
    execution_id: &str,
    node_id: &str,
) -> ApiResult<GraphNeighborsView> {
    let graph = get_execution_graph(ctx, execution_id).await?;
    Ok(GraphNeighborsView {
        node_id: node_id.to_string(),
        predecessors: graph
            .edges
            .iter()
            .filter(|e| e.target_node_id == node_id)
            .map(|e| e.source_node_id.clone())
            .collect(),
        successors: graph
            .edges
            .iter()
            .filter(|e| e.source_node_id == node_id)
            .map(|e| e.target_node_id.clone())
            .collect(),
    })
}

/// Path statistics of an execution: the resolved execution paths and the
/// node-type distribution.
pub async fn get_execution_path_statistics(
    ctx: &ApiContext,
    execution_id: &str,
) -> ApiResult<Vec<ExecutionPathStatsView>> {
    let graph = get_execution_graph(ctx, execution_id).await?;
    let paths = crate::workflow::execution_graph::enumerate_paths(&graph);
    Ok(paths.into_iter().map(execution_path_stats).collect())
}

/// Digest of one resolved execution path.
#[derive(Debug, Clone, Serialize)]
pub struct ExecutionPathStatsView {
    pub node_count: usize,
    pub edge_count: usize,
    pub nodes: Vec<String>,
}

fn execution_path_stats(
    path: crate::workflow::execution_graph::ExecutionPath,
) -> ExecutionPathStatsView {
    let edge_count = path.nodes.len().saturating_sub(1);
    ExecutionPathStatsView {
        node_count: path.nodes.len(),
        edge_count,
        nodes: path.nodes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wf_resource::registry::ResourceRegistries;
    use wf_storage::context::StorageContext;

    use crate::workflow::save_workflow;

    fn make_ctx() -> Arc<ApiContext> {
        let ctx = Arc::new(ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        ));
        let profile = wf_types::llm::LlmProfile {
            id: "default".into(),
            name: "default".into(),
            format: wf_types::llm::LlmFormat::OpenaiChat,
            provider_id: None,
            model: "mock-model".into(),
            supported_thinking_levels: Vec::new(),
            api_key: None,
            base_url: None,
            request_limits: None,
            generation: None,
            timeout: None,
            max_retries: None,
            retry_delay: None,
            headers: None,
            metadata: None,
            tool_call_protocol: None,
            custom_body: None,
            custom_body_enabled: None,
            query_params: None,
            stream_options: None,
            context_window_size: None,
            max_output_tokens: None,
            proxy: None,
            no_proxy: None,
            circuit_breaker: None,
            prompt_caching: None,
            token_estimation: None,
            auth: None,
            compat: None,
            identity: None,
            transport: None,
            env: None,
            ws: None,
        };
        let _ = ctx.llm_gateway.profile_registry().register(profile);
        ctx
    }

    fn make_workflow(id: &str) -> wf_types::WorkflowDefinition {
        wf_types::WorkflowDefinition {
            revision: 0,
            id: id.into(),
            name: format!("Workflow {id}"),
            description: None,
            r#type: None,
            version: None,
            nodes: vec![
                wf_types::node::BaseStaticNode {
                    references: Vec::new(),
                    id: "start".into(),
                    node_type: wf_types::node::StaticNodeType::Start,
                    name: Some("start".into()),
                    description: None,
                    config: None,
                    execution_config: None,
                },
                wf_types::node::BaseStaticNode {
                    references: Vec::new(),
                    id: "llm-1".into(),
                    node_type: wf_types::node::StaticNodeType::Llm,
                    name: Some("llm".into()),
                    description: None,
                    config: Some(serde_json::json!({ "profile_id": "default" })),
                    execution_config: None,
                },
                wf_types::node::BaseStaticNode {
                    references: Vec::new(),
                    id: "end".into(),
                    node_type: wf_types::node::StaticNodeType::End,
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
                    target_node_id: "llm-1".into(),
                    r#type: wf_types::workflow::EdgeType::Default,
                    condition: None,
                    label: None,
                    description: None,
                    weight: None,
                    metadata: None,
                    error_route: None,
                },
                wf_types::workflow::Edge {
                    id: "e2".into(),
                    source_node_id: "llm-1".into(),
                    target_node_id: "end".into(),
                    r#type: wf_types::workflow::EdgeType::Default,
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

    #[tokio::test]
    async fn graph_query_api_smoke() {
        let ctx = make_ctx();
        save_workflow(&ctx, &make_workflow("gq-1")).await.unwrap();

        let summary = graph_summary(&ctx, "gq-1").await.unwrap();
        assert_eq!(summary.node_count, 3);
        assert_eq!(summary.edge_count, 2);
        assert_eq!(summary.start_node_id.as_deref(), Some("start"));
        assert_eq!(summary.node_counts_by_type.get("LLM"), Some(&1));

        let nodes = graph_nodes(&ctx, "gq-1").await.unwrap();
        assert_eq!(nodes.len(), 3);

        let llm = graph_nodes_by_type(&ctx, "gq-1", "LLM").await.unwrap();
        assert_eq!(llm.len(), 1);

        let edges = graph_edges(&ctx, "gq-1").await.unwrap();
        assert_eq!(edges.len(), 2);

        let neighbors = graph_node_neighbors(&ctx, "gq-1", "llm-1").await.unwrap();
        assert_eq!(neighbors.predecessors, vec!["start".to_string()]);
        assert_eq!(neighbors.successors, vec!["end".to_string()]);
    }

    #[tokio::test]
    async fn graph_analysis_passthrough_and_registry_list() {
        let ctx = make_ctx();
        save_workflow(&ctx, &make_workflow("gq-2")).await.unwrap();

        let analysis = graph_analysis(&ctx, "gq-2").await.unwrap();
        assert!(!analysis.cycle_detection.has_cycle);
        assert_eq!(analysis.node_total, 3);

        let sort = graph_topological_sort(&ctx, "gq-2").await.unwrap();
        assert!(!sort.sorted_nodes.is_empty());

        let reachability = graph_reachability(&ctx, "gq-2").await.unwrap();
        assert!(!reachability.reachable_from_start.is_empty());

        let registered = list_graph_workflows(&ctx).await.unwrap();
        assert!(registered.contains(&"gq-2".to_string()));
    }

    #[tokio::test]
    async fn graph_export_is_stable_and_batches_per_id() {
        let ctx = make_ctx();
        save_workflow(&ctx, &make_workflow("gq-export"))
            .await
            .unwrap();

        let first = export_graph_text(&ctx, "gq-export").await.unwrap();
        let second = export_graph_text(&ctx, "gq-export").await.unwrap();
        assert_eq!(first.workflow_id, "gq-export");
        assert_eq!(first.text, second.text, "export must be reproducible");
        assert!(first.text.contains("node llm-1 type=LLM"), "{}", first.text);
        assert!(first.text.contains("edge e1 [normal] start -> llm-1"));

        let items = export_graphs_text(&ctx, &["gq-export".to_string(), "missing".to_string()])
            .await
            .unwrap();
        assert_eq!(items.len(), 2);
        assert!(items[0].ok);
        assert_eq!(items[0].text.as_deref(), Some(first.text.as_str()));
        assert!(!items[1].ok);
        assert!(items[1].text.is_none());
        assert!(items[1].error.is_some());

        let empty = export_graphs_text(&ctx, &[]).await;
        assert!(empty.is_err(), "an empty batch is rejected");
    }

    #[tokio::test]
    async fn graph_export_reports_validation_failure_without_text() {
        let ctx = make_ctx();
        // An unresolvable id surfaces as an error, never as partial text.
        let err = export_graph_text(&ctx, "no-such-workflow").await;
        assert!(err.is_err());
    }
}
