//! Text export of a workflow graph for docs, review and triage.
//!
//! Pure function of the graph structure: no execution state, no
//! checkpoint access. Dynamic targets render verbatim and are marked as
//! runtime-resolved; normal and error edges stay distinguishable and
//! subgraph references name the referenced graph.

use wf_types::workflow_execution::WorkflowGraphStructure;

/// Render a graph as stable human-readable text. Nodes sort by id, edges
/// sort by (source, target, kind) so the output is reproducible.
pub fn export_graph_text(graph: &WorkflowGraphStructure) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "workflow nodes={} edges={}\n",
        graph.nodes.len(),
        graph.edges.len()
    ));
    if let Some(ref start) = graph.start_node_id {
        out.push_str(&format!("start: {start}\n"));
    }
    if !graph.end_node_ids.is_empty() {
        out.push_str(&format!("ends: {}\n", graph.end_node_ids.join(", ")));
    }
    let mut nodes: Vec<_> = graph.nodes.iter().collect();
    nodes.sort_by(|a, b| a.id.cmp(&b.id));
    for node in nodes {
        out.push_str(&format!("node {} type={}", node.id, node.node_type));
        if let Some(ref name) = node.name {
            if !name.trim().is_empty() && name != &node.id {
                out.push_str(&format!(" name={name}"));
            }
        }
        if node.node_type == "SUBGRAPH" {
            if let Some(target) = node
                .inner
                .get("workflow_id")
                .or_else(|| node.inner.get("graph_id"))
                .and_then(|v| v.as_str())
            {
                out.push_str(&format!(" subgraph_ref={target}"));
            }
        }
        out.push('\n');
        if let Some(conditions) = node.inner.get("conditions").and_then(|v| v.as_array()) {
            for condition in conditions {
                let target = condition
                    .get("target_node_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("?");
                let expression = condition
                    .get("expression")
                    .and_then(|v| v.as_str())
                    .unwrap_or("<unconditional>");
                let dynamic = crate::validation::route::is_dynamic_target(target);
                out.push_str(&format!(
                    "  route when `{expression}` -> {target}{}\n",
                    if dynamic {
                        " [dynamic: runtime-resolved]"
                    } else {
                        ""
                    }
                ));
            }
        }
        if let Some(default) = node
            .inner
            .get("default_target_node_id")
            .and_then(|v| v.as_str())
        {
            let dynamic = crate::validation::route::is_dynamic_target(default);
            out.push_str(&format!(
                "  route default -> {default}{}\n",
                if dynamic {
                    " [dynamic: runtime-resolved]"
                } else {
                    ""
                }
            ));
        }
    }
    let mut edges: Vec<_> = graph.edges.iter().collect();
    edges.sort_by(|a, b| {
        (
            &a.source_node_id,
            &a.target_node_id,
            crate::error_branch::is_error_edge(a),
        )
            .cmp(&(
                &b.source_node_id,
                &b.target_node_id,
                crate::error_branch::is_error_edge(b),
            ))
    });
    for edge in edges {
        let kind = if crate::error_branch::is_error_edge(edge) {
            "error"
        } else {
            "normal"
        };
        out.push_str(&format!(
            "edge {} [{}] {} -> {}",
            edge.id, kind, edge.source_node_id, edge.target_node_id
        ));
        // Edge conditions are boolean expressions, never navigation
        // targets: render them verbatim without dynamic-target marking.
        // Dynamic marking only applies to ROUTE-style targets above.
        if let Some(ref condition) = edge.condition {
            if !condition.trim().is_empty() {
                out.push_str(&format!(" when `{condition}`"));
            }
        }
        out.push('\n');
    }
    if let Some(ref default) = graph.error_default {
        out.push_str(&format!("error_default -> {}\n", default.target_node_id));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::workflow::EdgeType;
    use wf_types::workflow_execution::{WorkflowEdge, WorkflowNode};

    fn node(id: &str, node_type: &str, inner: serde_json::Value) -> WorkflowNode {
        WorkflowNode {
            id: id.to_string(),
            name: None,
            node_type: node_type.to_string(),
            inner,
        }
    }

    fn edge(id: &str, source: &str, target: &str, kind: EdgeType) -> WorkflowEdge {
        WorkflowEdge {
            id: id.to_string(),
            source_node_id: source.to_string(),
            target_node_id: target.to_string(),
            r#type: kind,
            condition: None,
            label: None,
            description: None,
            error_route: None,
        }
    }

    #[test]
    fn export_marks_dynamic_and_error_edges() {
        let graph = WorkflowGraphStructure {
            nodes: vec![
                node("start", "START", serde_json::json!({})),
                node(
                    "route",
                    "ROUTE",
                    serde_json::json!({
                        "conditions": [{"expression": "x == 1", "target_node_id": "${next}"}],
                        "default_target_node_id": "end",
                    }),
                ),
                node("end", "END", serde_json::json!({})),
            ],
            edges: vec![
                edge("e1", "start", "route", EdgeType::Default),
                edge("e2", "route", "end", EdgeType::Error),
            ],
            start_node_id: Some("start".to_string()),
            end_node_ids: vec!["end".to_string()],
            error_default: None,
        };
        let text = export_graph_text(&graph);
        assert!(text.contains("start: start"), "{text}");
        assert!(text.contains("[dynamic: runtime-resolved]"), "{text}");
        assert!(text.contains("[error]"), "{text}");
        assert!(text.contains("[normal]"), "{text}");
        let again = export_graph_text(&graph);
        assert_eq!(text, again, "export must be reproducible");
    }
}
