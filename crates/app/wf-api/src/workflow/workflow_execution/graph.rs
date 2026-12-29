use serde_json::Value;

use wf_storage::adapter::base::BaseStorageAdapter;
use wf_types::workflow_execution::{WorkflowEdge, WorkflowGraphStructure, WorkflowNode};
use wf_workflow::validation::GraphValidator;

use crate::infra::context::ApiContext;
use crate::infra::error::{not_found, ApiError};

/// Application-facing workflow graph resolution.
///
/// Load a stored workflow definition and convert it into an executable
/// graph, running shape plus graph plus reference closure validation.
/// Stored workflows that went stale after an upstream change fail here
/// explicitly instead of failing piecemeal at node runtime.
pub async fn resolve_graph(
    ctx: &ApiContext,
    workflow_id: &str,
) -> crate::infra::error::ApiResult<WorkflowGraphStructure> {
    if ctx.is_stale(workflow_id) {
        tracing::warn!(
            workflow_id = %workflow_id,
            "workflow is marked stale after an upstream update; revalidation runs before execution"
        );
    }
    let mut definition = ctx
        .storage
        .workflow
        .load(workflow_id)
        .await?
        .ok_or_else(|| not_found("workflow", workflow_id))?;
    resolve_graph_for_definition(ctx, workflow_id, &mut definition).await
}

/// Build the executable graph from an already-resolved definition.
///
/// Version-pinned executions load their definition up front, so graph
/// resolution works from that definition instead of re-reading the stored
/// one; template expansion, validation and reference closure run the same
/// either way.
pub async fn resolve_graph_for_definition(
    ctx: &ApiContext,
    workflow_id: &str,
    definition: &mut wf_types::workflow::WorkflowDefinition,
) -> crate::infra::error::ApiResult<WorkflowGraphStructure> {
    if ctx.is_stale(workflow_id) {
        tracing::warn!(
            workflow_id = %workflow_id,
            "workflow is marked stale after an upstream change; revalidation runs before execution"
        );
    }
    crate::template::composition::apply_templates_to_definition(ctx, definition).await?;
    pin_referenced_workflow_versions(ctx, definition).await?;
    let graph = definition_to_graph(definition);
    let val_ctx = crate::workflow::validation::build_reference_context(ctx).await;
    let ref_ctx = crate::workflow::validation::val_ctx_to_reference_context(&val_ctx);
    let (validated, warnings) = GraphValidator::validate_with_reference_context(graph, &ref_ctx)
        .map_err(|errors| {
            let detail = errors
                .iter()
                .map(|e| format!("{}: {}", e.field, e.message))
                .collect::<Vec<_>>()
                .join("; ");
            ApiError::Validation(format!(
                "workflow reference closure failed ({} error(s)): {}",
                errors.len(),
                detail
            ))
        })?;
    if !warnings.is_empty() {
        tracing::warn!(
            workflow_id = %workflow_id,
            warnings = %warnings.iter().map(|w| format!("{}: {}", w.field, w.message)).collect::<Vec<_>>().join("; "),
            "workflow executes with reference warnings"
        );
    }
    let tool_report = wf_workflow::reference_closure::validate_workflow_tool_lists(
        workflow_id,
        definition.available_tools.as_ref(),
        &ref_ctx,
    );
    if !tool_report.errors.is_empty() {
        let detail = tool_report
            .errors
            .iter()
            .map(|e| format!("{}: {}", e.field, e.message))
            .collect::<Vec<_>>()
            .join("; ");
        return Err(ApiError::Validation(format!(
            "workflow reference closure failed ({} error(s)): {}",
            tool_report.errors.len(),
            detail
        )));
    }
    Ok(validated.into_inner())
}

/// Freeze sub-workflow references that carry a pinned version.
///
/// A node config may state `subgraph_version` next to `subgraph_id` or
/// `embed_id`, or `triggered_workflow_version` next to
/// `triggered_workflow_id`. Each such reference loads the pinned
/// snapshot, recursively freezes its own references, registers the
/// resulting graph under the composite `{id}:v{version}` key the engine
/// handlers look up, and rewrites the config id to that key. References
/// without a version keep resolving through the live graph registry.
/// A reference cycle through pinned versions is a validation error.
async fn pin_referenced_workflow_versions(
    ctx: &ApiContext,
    definition: &mut wf_types::workflow::WorkflowDefinition,
) -> crate::infra::error::ApiResult<()> {
    let mut stack: Vec<String> = vec![definition.id.to_string()];
    for node in &mut definition.nodes {
        if let Some(config) = node.config.as_mut() {
            pin_value_references(ctx, config, &mut stack).await?;
        }
    }
    Ok(())
}

async fn pin_value_references(
    ctx: &ApiContext,
    value: &mut Value,
    stack: &mut Vec<String>,
) -> crate::infra::error::ApiResult<()> {
    match value {
        Value::Object(map) => {
            let reference = [
                ("triggered_workflow_id", "triggered_workflow_version"),
                ("subgraph_id", "subgraph_version"),
                ("embed_id", "subgraph_version"),
            ]
            .iter()
            .find_map(|(id_key, version_key)| {
                let target = map.get(*id_key)?.as_str()?.to_string();
                let version = map.get(*version_key)?.as_str()?.to_string();
                Some((target, version, id_key.to_string(), version_key.to_string()))
            });
            if let Some((target, version, id_key, version_key)) = reference {
                let composite = format!("{target}:v{version}");
                if stack.contains(&composite) {
                    return Err(ApiError::Validation(format!(
                        "pinned sub-workflow reference cycle at '{composite}'"
                    )));
                }
                let mut child =
                    crate::workflow::version::get_workflow_version(ctx, &target, &version).await?;
                crate::template::composition::apply_templates_to_definition(ctx, &mut child)
                    .await?;
                stack.push(composite.clone());
                for child_node in &mut child.nodes {
                    if let Some(child_config) = child_node.config.as_mut() {
                        Box::pin(pin_value_references(ctx, child_config, stack)).await?;
                    }
                }
                stack.pop();
                wf_workflow::register_graph(&composite, definition_to_graph(&child));
                map.insert(id_key, Value::String(composite));
                map.remove(&version_key);
            }
            for nested in map.values_mut() {
                Box::pin(pin_value_references(ctx, nested, stack)).await?;
            }
            Ok(())
        }
        Value::Array(items) => {
            for nested in items {
                Box::pin(pin_value_references(ctx, nested, stack)).await?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Convert a stored [`WorkflowDefinition`](wf_types::workflow::WorkflowDefinition) into an executable graph.
///
/// Nodes map their `config` onto the flattened `inner` field consumed by the
/// node handlers; edges map directly. Graph boundaries are derived from node
/// types (the START / END nodes, or the message pair for triggered
/// subgraphs): node order carries no semantics. A definition without a
/// boundary node yields an empty boundary and fails graph validation.
pub fn definition_to_graph(
    definition: &wf_types::workflow::WorkflowDefinition,
) -> WorkflowGraphStructure {
    use wf_types::node::StaticNodeType;
    let nodes: Vec<WorkflowNode> = definition
        .nodes
        .iter()
        .map(|node| WorkflowNode {
            id: node.id.clone(),
            name: node.name.clone(),
            node_type: node_type_string(&node.node_type),
            inner: node_inner_config(node),
        })
        .collect();
    let edges: Vec<WorkflowEdge> = definition
        .edges
        .iter()
        .map(|edge| WorkflowEdge {
            id: edge.id.clone(),
            source_node_id: edge.source_node_id.clone(),
            target_node_id: edge.target_node_id.clone(),
            r#type: edge.r#type.clone(),
            condition: edge.condition.clone(),
            label: edge.label.clone(),
            description: edge.description.clone(),
            error_route: edge.error_route.clone(),
        })
        .collect();
    WorkflowGraphStructure {
        start_node_id: definition
            .nodes
            .iter()
            .find(|n| n.node_type == StaticNodeType::Start)
            .or_else(|| {
                definition
                    .nodes
                    .iter()
                    .find(|n| n.node_type == StaticNodeType::StartFromMessage)
            })
            .map(|n| n.id.clone()),
        end_node_ids: {
            let ends: Vec<String> = definition
                .nodes
                .iter()
                .filter(|n| n.node_type == StaticNodeType::End)
                .map(|n| n.id.clone())
                .collect();
            if ends.is_empty() {
                definition
                    .nodes
                    .iter()
                    .filter(|n| n.node_type == StaticNodeType::ContinueFromMessage)
                    .map(|n| n.id.clone())
                    .collect()
            } else {
                ends
            }
        },
        nodes,
        edges,
        error_default: definition
            .config
            .as_ref()
            .and_then(|config| config.error_default.clone()),
    }
}

fn node_type_string(node_type: &wf_types::node::StaticNodeType) -> String {
    node_type.canonical_name().to_string()
}

/// Convert a graph structure back into a workflow definition.
///
/// The inverse of [`definition_to_graph`] for graphs that originate in code
/// rather than in stored JSON (assembly templates, task placeholders). Node
/// payloads become the node's `config`; the start/end declarations carried
/// by the graph are re-derived from the nodes on the next conversion, so
/// they are not written into the workflow config here. Unknown node type
/// names are kept as plugin-contributed custom types, exactly like the
/// deserializer does.
pub fn definition_from_graph(
    graph: &WorkflowGraphStructure,
    id: &str,
    name: &str,
    description: Option<String>,
) -> Result<wf_types::WorkflowDefinition, ApiError> {
    use wf_types::node::{BaseStaticNode, StaticNodeType};
    use wf_types::workflow::Edge;

    let mut nodes = Vec::with_capacity(graph.nodes.len());
    for node in &graph.nodes {
        let node_type = StaticNodeType::from_str_ci(&node.node_type)
            .unwrap_or_else(|| StaticNodeType::Custom(node.node_type.clone()));
        nodes.push(BaseStaticNode {
            id: node.id.clone(),
            node_type,
            name: node.name.clone(),
            description: None,
            config: match &node.inner {
                Value::Null => None,
                other => Some(other.clone()),
            },
            execution_config: None,
        });
    }
    let edges = graph
        .edges
        .iter()
        .map(|edge| Edge {
            id: edge.id.clone(),
            source_node_id: edge.source_node_id.clone(),
            target_node_id: edge.target_node_id.clone(),
            r#type: edge.r#type.clone(),
            condition: edge.condition.clone(),
            label: edge.label.clone(),
            description: edge.description.clone(),
            weight: None,
            error_route: edge.error_route.clone(),
            metadata: None,
        })
        .collect();

    Ok(wf_types::WorkflowDefinition {
        id: id.into(),
        name: name.to_string(),
        description,
        r#type: None,
        version: None,
        nodes,
        edges,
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
    })
}

/// Node config plus execution config merged into a single JSON object
/// (execution config wins on conflicts). The runtime reads node-level
/// behavior (`checkpoint`, `timeout_seconds`, retry policy, ...) from the
/// node's `inner` blob, so the typed `execution_config` surface is merged
/// here instead of being dropped at graph conversion.
fn node_inner_config(node: &wf_types::node::BaseStaticNode) -> Value {
    match (&node.config, &node.execution_config) {
        (Some(config), Some(execution_config)) => {
            let mut map = match config {
                Value::Object(m) => m.clone(),
                _ => serde_json::Map::new(),
            };
            map.extend(execution_config.config_fields());
            Value::Object(map)
        }
        (Some(config), None) => config.clone(),
        (None, Some(execution_config)) => Value::Object(execution_config.config_fields()),
        (None, None) => Value::Null,
    }
}
