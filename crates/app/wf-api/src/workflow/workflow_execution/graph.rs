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
    resolve_graph_for_definition(ctx, workflow_id, &mut definition, None).await
}

/// Build the executable graph from an already-resolved definition.
///
/// Version-pinned executions load their definition up front, so graph
/// resolution works from that definition instead of re-reading the stored
/// one; template expansion, validation and reference closure run the same
/// either way.
/// `execution_id` names the execution being resolved for, when the
/// caller already spawned its entity: frozen trigger pins register
/// under it. Analysis and query resolutions pass `None` — they still
/// validate and warm the snapshot cache, but register no pin set.
pub async fn resolve_graph_for_definition(
    ctx: &ApiContext,
    workflow_id: &str,
    definition: &mut wf_types::workflow::WorkflowDefinition,
    execution_id: Option<&str>,
) -> crate::infra::error::ApiResult<WorkflowGraphStructure> {
    if ctx.is_stale(workflow_id) {
        tracing::warn!(
            workflow_id = %workflow_id,
            "workflow is marked stale after an upstream change; revalidation runs before execution"
        );
    }
    crate::template::composition::apply_templates_to_definition(ctx, definition).await?;
    pin_referenced_workflow_versions(ctx, definition).await?;
    freeze_trigger_references(ctx, definition, execution_id).await?;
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
/// A node's typed `SubWorkflow` or `TriggeredWorkflow` reference may pin
/// a business version. Each pinned reference loads the pinned snapshot,
/// recursively freezes its own references, registers the resulting
/// graph under the composite `{id}:v{version}` key the engine handlers
/// look up, and rewrites the reference to that key; graph conversion
/// then expands the composite into the config the handler reads.
/// References without a version keep resolving through the live graph
/// registry. A reference cycle through pinned versions is a validation
/// error.
async fn pin_referenced_workflow_versions(
    ctx: &ApiContext,
    definition: &mut wf_types::workflow::WorkflowDefinition,
) -> crate::infra::error::ApiResult<()> {
    let mut stack: Vec<String> = vec![definition.id.to_string()];
    for node in &mut definition.nodes {
        pin_node_references(ctx, node, &mut stack).await?;
    }
    Ok(())
}

/// Freeze version-pinned trigger template references.
///
/// For every node carrying a typed trigger reference with a version,
/// the pinned snapshot must exist (missing is a validation failure,
/// exactly like a pinned node template), its typed instance is warmed
/// into the shared snapshot cache, and the `(id, version)` pin joins
/// the execution's pin set when an execution id is present. Unpinned
/// references follow the live template and freeze nothing.
async fn freeze_trigger_references(
    ctx: &ApiContext,
    definition: &wf_types::workflow::WorkflowDefinition,
    execution_id: Option<&str>,
) -> crate::infra::error::ApiResult<()> {
    let mut pins: Vec<wf_workflow::TriggerPin> = Vec::new();
    for node in &definition.nodes {
        let Some(reference) = node.reference(wf_types::node::NodeReferenceKind::TriggerTemplate)
        else {
            continue;
        };
        let Some(version) = reference.version() else {
            continue;
        };
        let template_id = reference.id();
        let stored =
            crate::trigger::version::get_trigger_template_version(ctx, template_id, version)
                .await?;
        let typed = crate::trigger::template::to_typed(&stored);
        ctx.execution_contexts
            .cache_trigger_template(template_id, version, typed);
        let pin = wf_workflow::TriggerPin {
            template_id: template_id.to_string(),
            version: version.to_string(),
        };
        if !pins.contains(&pin) {
            pins.push(pin);
        }
    }
    if let Some(execution_id) = execution_id {
        if !pins.is_empty() {
            ctx.execution_contexts
                .register_trigger_pins(execution_id, pins);
        }
    }
    Ok(())
}

async fn pin_node_references(
    ctx: &ApiContext,
    node: &mut wf_types::node::BaseStaticNode,
    stack: &mut Vec<String>,
) -> crate::infra::error::ApiResult<()> {
    use wf_types::node::NodeReferenceKind;
    for reference in node.references.iter_mut() {
        if !matches!(
            reference.kind(),
            NodeReferenceKind::SubWorkflow | NodeReferenceKind::TriggeredWorkflow
        ) {
            continue;
        }
        let Some(version) = reference.version().map(str::to_string) else {
            continue;
        };
        let target = reference.id().to_string();
        let composite = format!("{target}:v{version}");
        if stack.contains(&composite) {
            return Err(ApiError::Validation(format!(
                "pinned sub-workflow reference cycle at '{composite}'"
            )));
        }
        let mut child =
            crate::workflow::version::get_workflow_version(ctx, &target, &version).await?;
        crate::template::composition::apply_templates_to_definition(ctx, &mut child).await?;
        stack.push(composite.clone());
        for child_node in &mut child.nodes {
            Box::pin(pin_node_references(ctx, child_node, stack)).await?;
        }
        stack.pop();
        wf_workflow::register_graph(&composite, definition_to_graph(&child));
        *reference = reference.pinned_to(composite);
    }
    Ok(())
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
        let (config, references) = match &node.inner {
            Value::Null => (None, Vec::new()),
            other => lift_references(other.clone()),
        };
        nodes.push(BaseStaticNode {
            id: node.id.clone(),
            node_type,
            name: node.name.clone(),
            description: None,
            config,
            references,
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
        revision: 0,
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
/// (execution config wins on conflicts), with the node's typed
/// references expanded into the canonical config keys the engine
/// handlers read. The runtime reads node-level behavior (`checkpoint`,
/// `timeout_seconds`, retry policy, ...) from the node's `inner` blob,
/// so the typed `execution_config` surface is merged here instead of
/// being dropped at graph conversion.
fn node_inner_config(node: &wf_types::node::BaseStaticNode) -> Value {
    let mut inner = match (&node.config, &node.execution_config) {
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
    };
    expand_references(node, &mut inner);
    inner
}

/// The canonical `(id key, version key)` pair a reference kind expands
/// into for one node type. Sub-workflow references take the key the
/// node's own handler reads: `embed_id` on EMBED_GRAPH nodes (the
/// preprocessor's lookup), `subgraph_id` everywhere else.
fn reference_keys(
    kind: wf_types::node::NodeReferenceKind,
    node_type: &wf_types::node::StaticNodeType,
) -> (&'static str, &'static str) {
    use wf_types::node::{NodeReferenceKind, StaticNodeType};
    match kind {
        NodeReferenceKind::NodeTemplate => ("template_id", "template_version"),
        NodeReferenceKind::SubWorkflow => {
            if *node_type == StaticNodeType::EmbedGraph {
                ("embed_id", "subgraph_version")
            } else {
                ("subgraph_id", "subgraph_version")
            }
        }
        NodeReferenceKind::TriggeredWorkflow => {
            ("triggered_workflow_id", "triggered_workflow_version")
        }
        NodeReferenceKind::TriggerTemplate => ("trigger_template_id", "trigger_template_version"),
    }
}

/// Write a node's typed references into its expanded config object.
///
/// The canonical keys land at the top level (typed references win over
/// any residual key), and every nested occurrence of a present kind's
/// id key — trigger actions nested under `config.trigger` are the live
/// example — is rewritten to the same target with its version key set
/// or removed to match. Legacy alias keys a present kind supersedes
/// (`node_template_id`, the other sub-workflow id key, `trigger_id`)
/// are removed.
fn expand_references(node: &wf_types::node::BaseStaticNode, inner: &mut Value) {
    if node.references.is_empty() {
        return;
    }
    if !inner.is_object() {
        *inner = Value::Object(serde_json::Map::new());
    }
    // The canonical keys always land at the root: the engine handlers
    // read the node's own top-level config. Nested occurrences are
    // rewritten by the walk below.
    if let Value::Object(map) = inner {
        for reference in &node.references {
            let (id_key, version_key) = reference_keys(reference.kind(), &node.node_type);
            map.insert(
                id_key.to_string(),
                Value::String(reference.id().to_string()),
            );
            match reference.version() {
                Some(version) => {
                    map.insert(version_key.to_string(), Value::String(version.to_string()));
                }
                None => {
                    map.remove(version_key);
                }
            }
        }
    }
    expand_value_references(node, inner);
}

fn expand_value_references(node: &wf_types::node::BaseStaticNode, value: &mut Value) {
    use wf_types::node::NodeReferenceKind;
    match value {
        Value::Object(map) => {
            for reference in &node.references {
                let (id_key, version_key) = reference_keys(reference.kind(), &node.node_type);
                // Only materialize the canonical key where the reference
                // is actually stated: at the root (the caller seeds the
                // root object) or next to a nested occurrence.
                let stated = map.contains_key(id_key)
                    || match reference.kind() {
                        NodeReferenceKind::NodeTemplate => map.contains_key("node_template_id"),
                        NodeReferenceKind::SubWorkflow => {
                            map.contains_key("subgraph_id") || map.contains_key("embed_id")
                        }
                        NodeReferenceKind::TriggerTemplate => map.contains_key("trigger_id"),
                        NodeReferenceKind::TriggeredWorkflow => false,
                    };
                if stated {
                    map.insert(
                        id_key.to_string(),
                        Value::String(reference.id().to_string()),
                    );
                    match reference.version() {
                        Some(version) => {
                            map.insert(version_key.to_string(), Value::String(version.to_string()));
                        }
                        None => {
                            map.remove(version_key);
                        }
                    }
                }
            }
            // Legacy aliases superseded by a present typed reference.
            if node.reference(NodeReferenceKind::NodeTemplate).is_some() {
                map.remove("node_template_id");
            }
            if node.reference(NodeReferenceKind::SubWorkflow).is_some() {
                let keep = reference_keys(NodeReferenceKind::SubWorkflow, &node.node_type).0;
                for alias in ["subgraph_id", "embed_id"] {
                    if alias != keep {
                        map.remove(alias);
                    }
                }
            }
            if node.reference(NodeReferenceKind::TriggerTemplate).is_some() {
                map.remove("trigger_id");
            }
            for nested in map.values_mut() {
                expand_value_references(node, nested);
            }
        }
        Value::Array(items) => {
            for nested in items.iter_mut() {
                expand_value_references(node, nested);
            }
        }
        _ => {}
    }
}

/// Lift expanded reference keys out of an engine node config back into
/// typed references, the inverse of [`expand_references`]. Used when a
/// graph built in code becomes a stored definition, so the stored form
/// carries references only in typed shape.
fn lift_references(mut config: Value) -> (Option<Value>, Vec<wf_types::node::NodeReference>) {
    use wf_types::node::NodeReference;
    let mut references = Vec::new();
    let Some(map) = config.as_object_mut() else {
        return (Some(config), references);
    };
    let take = |map: &mut serde_json::Map<String, Value>,
                id_keys: &[&str],
                version_key: &str|
     -> Option<(String, Option<String>)> {
        let id = id_keys.iter().find_map(|key| {
            map.get(*key)
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })?;
        let version = map
            .get(version_key)
            .and_then(|v| v.as_str())
            .map(str::to_string);
        for key in id_keys {
            map.remove(*key);
        }
        map.remove(version_key);
        Some((id, version))
    };
    if let Some((id, version)) = take(
        map,
        &["template_id", "node_template_id"],
        "template_version",
    ) {
        references.push(NodeReference::NodeTemplate { id, version });
    }
    if let Some((id, version)) = take(map, &["subgraph_id", "embed_id"], "subgraph_version") {
        references.push(NodeReference::SubWorkflow { id, version });
    }
    if let Some((id, version)) = take(
        map,
        &["triggered_workflow_id"],
        "triggered_workflow_version",
    ) {
        references.push(NodeReference::TriggeredWorkflow { id, version });
    }
    if let Some((id, version)) = take(
        map,
        &["trigger_template_id", "trigger_id"],
        "trigger_template_version",
    ) {
        references.push(NodeReference::TriggerTemplate { id, version });
    }
    let config = if matches!(&config, Value::Object(m) if m.is_empty()) {
        None
    } else {
        Some(config)
    };
    (config, references)
}

#[cfg(test)]
mod expansion_tests {
    use super::*;
    use wf_types::node::{NodeReference, StaticNodeType};

    fn node(
        node_type: StaticNodeType,
        references: Vec<NodeReference>,
    ) -> wf_types::node::BaseStaticNode {
        wf_types::node::BaseStaticNode {
            id: "n1".into(),
            node_type,
            name: None,
            description: None,
            config: Some(serde_json::json!({"profile_id": "p1"})),
            references,
            execution_config: None,
        }
    }

    #[test]
    fn typed_references_expand_into_engine_keys() {
        let subgraph = node(
            StaticNodeType::Subgraph,
            vec![NodeReference::SubWorkflow {
                id: "child".into(),
                version: Some("1.0.0".into()),
            }],
        );
        let inner = node_inner_config(&subgraph);
        assert_eq!(inner["subgraph_id"], "child");
        assert_eq!(inner["subgraph_version"], "1.0.0");
        assert_eq!(inner["profile_id"], "p1");

        // EMBED_GRAPH expands under the key its preprocessor reads.
        let embed = node(
            StaticNodeType::EmbedGraph,
            vec![NodeReference::SubWorkflow {
                id: "child".into(),
                version: None,
            }],
        );
        let inner = node_inner_config(&embed);
        assert_eq!(inner["embed_id"], "child");
        assert!(inner.get("subgraph_version").is_none());
    }

    #[test]
    fn graph_round_trip_lifts_expanded_keys_back_to_typed_references() {
        let (config, references) = lift_references(serde_json::json!({
            "subgraph_id": "child",
            "subgraph_version": "1.0.0",
            "on_child_error": "ignore",
        }));
        assert_eq!(references.len(), 1);
        assert_eq!(references[0].id(), "child");
        assert_eq!(references[0].version(), Some("1.0.0"));
        let config = config.expect("remaining config");
        assert!(config.get("subgraph_id").is_none());
        assert_eq!(config["on_child_error"], "ignore");
    }
}
