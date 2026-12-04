//! Code-first assembly for workflow graphs.
//!
//! The builder is a frontend to the declarative graph structure, never a new
//! execution entry: it only produces [`WorkflowGraphStructure`], and the
//! result still travels through [`GraphValidator`]. No validation rule lives
//! here; [`local_warnings`] offers best-effort hints while the validator
//! stays the single gate.

use std::collections::HashSet;

use serde_json::Value;
use wf_types::workflow::error_branch::{ErrorRouteConfig, WorkflowErrorDefault};
use wf_types::workflow::EdgeType;
use wf_types::workflow_execution::{WorkflowEdge, WorkflowGraphStructure, WorkflowNode};

/// Fluent assembler producing a [`WorkflowGraphStructure`].
///
/// Method order never matters: nodes and edges can be declared in any order,
/// and paired helpers only record the nodes plus the edges the validator
/// expects to see. Missing counterparts stay validator errors, never builder
/// panics.
#[derive(Debug, Clone, Default)]
pub struct WorkflowGraphBuilder {
    nodes: Vec<WorkflowNode>,
    edges: Vec<WorkflowEdge>,
    start_node_id: Option<String>,
    end_node_ids: Vec<String>,
    error_default: Option<WorkflowErrorDefault>,
    edge_seq: usize,
}

impl WorkflowGraphBuilder {
    /// Start from an empty graph.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a node with the given type name and raw config.
    ///
    /// The type name passes through verbatim: builtin names behave as usual
    /// and unknown names stay plugin types for the registry fallback chain.
    /// The config is never interpreted here.
    pub fn node(
        mut self,
        id: impl Into<String>,
        node_type: impl Into<String>,
        inner: Value,
    ) -> Self {
        self.nodes.push(WorkflowNode {
            id: id.into(),
            name: None,
            node_type: node_type.into(),
            inner,
        });
        self
    }

    /// Add a node with a display name.
    pub fn named_node(
        mut self,
        id: impl Into<String>,
        name: impl Into<String>,
        node_type: impl Into<String>,
        inner: Value,
    ) -> Self {
        self.nodes.push(WorkflowNode {
            id: id.into(),
            name: Some(name.into()),
            node_type: node_type.into(),
            inner,
        });
        self
    }

    /// Add a plugin-contributed node: the type name is opaque to the builder
    /// and only forwarded to the handler registry at runtime.
    pub fn plugin_node(
        self,
        id: impl Into<String>,
        type_name: impl Into<String>,
        config: Value,
    ) -> Self {
        self.node(id, type_name, config)
    }

    /// Add a default data/control edge.
    pub fn edge(mut self, source: impl Into<String>, target: impl Into<String>) -> Self {
        let source = source.into();
        let target = target.into();
        let id = self.next_edge_id(&source, &target);
        self.edges.push(WorkflowEdge {
            id,
            source_node_id: source,
            target_node_id: target,
            r#type: EdgeType::Default,
            condition: None,
            label: None,
            description: None,
            error_route: None,
        });
        self
    }

    /// Add a conditional edge carrying the existing condition string
    /// semantics. No functional predicates are accepted: the string travels
    /// untouched into the edge for the validator and the evaluator.
    pub fn conditional_edge(
        mut self,
        source: impl Into<String>,
        target: impl Into<String>,
        condition: impl Into<String>,
    ) -> Self {
        let source = source.into();
        let target = target.into();
        let id = self.next_edge_id(&source, &target);
        self.edges.push(WorkflowEdge {
            id,
            source_node_id: source,
            target_node_id: target,
            r#type: EdgeType::Conditional,
            condition: Some(condition.into()),
            label: None,
            description: None,
            error_route: None,
        });
        self
    }

    /// Add a catch-all error edge.
    pub fn error_edge(self, source: impl Into<String>, target: impl Into<String>) -> Self {
        self.error_edge_with_config(source, target, ErrorRouteConfig::default())
    }

    /// Add an error edge with an explicit route config.
    pub fn error_edge_with_config(
        mut self,
        source: impl Into<String>,
        target: impl Into<String>,
        route: ErrorRouteConfig,
    ) -> Self {
        let source = source.into();
        let target = target.into();
        let id = self.next_edge_id(&source, &target);
        self.edges.push(WorkflowEdge {
            id,
            source_node_id: source,
            target_node_id: target,
            r#type: EdgeType::Error,
            condition: None,
            label: None,
            description: None,
            error_route: Some(route),
        });
        self
    }

    /// Declare the start node.
    pub fn start(mut self, id: impl Into<String>) -> Self {
        self.start_node_id = Some(id.into());
        self
    }

    /// Declare one end node (appended when absent).
    pub fn end(mut self, id: impl Into<String>) -> Self {
        let id = id.into();
        if !self.end_node_ids.contains(&id) {
            self.end_node_ids.push(id);
        }
        self
    }

    /// Replace the whole end set.
    pub fn ends(mut self, ids: Vec<String>) -> Self {
        self.end_node_ids = ids;
        self
    }

    /// Declare the workflow-level catch-all error target.
    pub fn error_default(mut self, target: impl Into<String>) -> Self {
        self.error_default = Some(WorkflowErrorDefault {
            target_node_id: target.into(),
            suspend: None,
        });
        self
    }

    /// Declare the catch-all error target with an explicit suspend flag.
    pub fn error_default_with_suspend(
        mut self,
        target: impl Into<String>,
        suspend: Option<bool>,
    ) -> Self {
        self.error_default = Some(WorkflowErrorDefault {
            target_node_id: target.into(),
            suspend,
        });
        self
    }

    /// Remove the catch-all error target.
    pub fn clear_error_default(mut self) -> Self {
        self.error_default = None;
        self
    }

    /// Add a ROUTE node plus one edge per branch target and default.
    ///
    /// The routing semantics stay in the node config (condition array plus
    /// default target); the edges exist so traversal and reachability keep
    /// seeing the same topology as the declarative form. Targets may be
    /// declared before or after this call.
    pub fn route(
        mut self,
        id: impl Into<String>,
        branches: Vec<(String, String)>,
        default_target: Option<String>,
    ) -> Self {
        let id = id.into();
        let conditions: Vec<Value> = branches
            .iter()
            .map(|(expression, target)| {
                serde_json::json!({
                    "expression": expression,
                    "target_node_id": target,
                })
            })
            .collect();
        let mut inner = serde_json::json!({ "conditions": conditions });
        if let Some(ref default) = default_target {
            if let Some(obj) = inner.as_object_mut() {
                obj.insert(
                    "default_target_node_id".to_string(),
                    Value::String(default.clone()),
                );
            }
        }
        let targets: Vec<String> = branches.into_iter().map(|(_, target)| target).collect();
        self.nodes.push(WorkflowNode {
            id: id.clone(),
            name: None,
            node_type: "ROUTE".to_string(),
            inner,
        });
        for target in targets {
            let edge_id = self.next_edge_id(&id, &target);
            self.edges.push(WorkflowEdge {
                id: edge_id,
                source_node_id: id.clone(),
                target_node_id: target,
                r#type: EdgeType::Default,
                condition: None,
                label: None,
                description: None,
                error_route: None,
            });
        }
        if let Some(default) = default_target {
            let edge_id = self.next_edge_id(&id, &default);
            self.edges.push(WorkflowEdge {
                id: edge_id,
                source_node_id: id,
                target_node_id: default,
                r#type: EdgeType::Default,
                condition: None,
                label: None,
                description: None,
                error_route: None,
            });
        }
        self
    }

    /// Add a paired FORK plus JOIN: the fork carries `fork_paths`, the join
    /// carries `fork_path_ids` with a wait-for-all strategy, and the builder
    /// records fork-to-branch and branch-to-join edges.
    ///
    /// Branch bodies themselves are added separately with [`node`]; pairing
    /// here only removes the config-shape mistakes, while the validator
    /// still owns the pairing rules.
    pub fn fork_join(
        mut self,
        fork_id: impl Into<String>,
        paths: Vec<(String, String)>,
        join_id: impl Into<String>,
    ) -> Self {
        let fork_id = fork_id.into();
        let join_id = join_id.into();
        let fork_paths: Vec<Value> = paths
            .iter()
            .map(|(path_id, child_id)| {
                serde_json::json!({
                    "path_id": path_id,
                    "child_node_id": child_id,
                })
            })
            .collect();
        let path_ids: Vec<Value> = paths
            .iter()
            .map(|(path_id, _)| Value::String(path_id.clone()))
            .collect();
        self.nodes.push(WorkflowNode {
            id: fork_id.clone(),
            name: None,
            node_type: "FORK".to_string(),
            inner: serde_json::json!({ "fork_paths": fork_paths }),
        });
        self.nodes.push(WorkflowNode {
            id: join_id.clone(),
            name: None,
            node_type: "JOIN".to_string(),
            inner: serde_json::json!({
                "fork_path_ids": path_ids,
                "join_strategy": "wait_for_all",
            }),
        });
        for (_, child_id) in &paths {
            let edge_id = self.next_edge_id(&fork_id, child_id);
            self.edges.push(WorkflowEdge {
                id: edge_id,
                source_node_id: fork_id.clone(),
                target_node_id: child_id.clone(),
                r#type: EdgeType::Default,
                condition: None,
                label: None,
                description: None,
                error_route: None,
            });
        }
        for (_, child_id) in &paths {
            let edge_id = self.next_edge_id(child_id, &join_id);
            self.edges.push(WorkflowEdge {
                id: edge_id,
                source_node_id: child_id.clone(),
                target_node_id: join_id.clone(),
                r#type: EdgeType::Default,
                condition: None,
                label: None,
                description: None,
                error_route: None,
            });
        }
        self
    }

    /// Add a data-parallel FORK plus JOIN: the fork carries the items
    /// expression with caps and a single template edge to `template_id`,
    /// the join carries `fork_id` with a wait-for-all strategy.
    ///
    /// The template body itself is added separately with [`node`]; pairing
    /// here only removes the config-shape mistakes, while the validator
    /// still owns the pairing rules.
    pub fn dynamic_fork_join(
        mut self,
        fork_id: impl Into<String>,
        template_id: impl Into<String>,
        join_id: impl Into<String>,
        items: impl Into<String>,
    ) -> Self {
        let fork_id = fork_id.into();
        let template_id = template_id.into();
        let join_id = join_id.into();
        self.nodes.push(WorkflowNode {
            id: fork_id.clone(),
            name: None,
            node_type: "FORK".to_string(),
            inner: serde_json::json!({
                "fork_mode": "dynamic",
                "items": items.into(),
            }),
        });
        self.nodes.push(WorkflowNode {
            id: join_id.clone(),
            name: None,
            node_type: "JOIN".to_string(),
            inner: serde_json::json!({
                "fork_id": fork_id,
                "join_strategy": "wait_for_all",
            }),
        });
        let edge_id = self.next_edge_id(&fork_id, &template_id);
        self.edges.push(WorkflowEdge {
            id: edge_id,
            source_node_id: fork_id,
            target_node_id: template_id,
            r#type: EdgeType::Default,
            condition: None,
            label: None,
            description: None,
            error_route: None,
        });
        self
    }

    /// Add a paired LOOP_START plus LOOP_END sharing one loop id.
    ///
    /// The end node carries the `loop_start_node_id` routing hint so no
    /// explicit back edge is required; the loop body edges (start to body to
    /// end, plus the end forward edge) are added separately with [`edge`].
    pub fn loop_pair(
        mut self,
        loop_id: impl Into<String>,
        start_id: impl Into<String>,
        end_id: impl Into<String>,
    ) -> Self {
        let loop_id = loop_id.into();
        let start_id = start_id.into();
        let end_id = end_id.into();
        self.nodes.push(WorkflowNode {
            id: start_id.clone(),
            name: None,
            node_type: "LOOP_START".to_string(),
            inner: serde_json::json!({ "loop_id": loop_id }),
        });
        self.nodes.push(WorkflowNode {
            id: end_id,
            name: None,
            node_type: "LOOP_END".to_string(),
            inner: serde_json::json!({
                "loop_id": loop_id,
                "loop_start_node_id": start_id,
            }),
        });
        self
    }

    /// Best-effort local hints. Never a gate: the validator decides.
    pub fn local_warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        for node in &self.nodes {
            if !seen.insert(node.id.as_str()) {
                warnings.push(format!("duplicate node id '{}'", node.id));
            }
        }
        if self.start_node_id.is_none() {
            warnings.push("no start node declared".to_string());
        }
        if self.end_node_ids.is_empty() {
            warnings.push("no end node declared".to_string());
        }
        let known: HashSet<&str> = self.nodes.iter().map(|n| n.id.as_str()).collect();
        for edge in &self.edges {
            if !known.contains(edge.source_node_id.as_str()) {
                warnings.push(format!(
                    "edge '{}' references unknown source '{}'",
                    edge.id, edge.source_node_id
                ));
            }
            if !known.contains(edge.target_node_id.as_str()) {
                warnings.push(format!(
                    "edge '{}' references unknown target '{}'",
                    edge.id, edge.target_node_id
                ));
            }
        }
        warnings
    }

    /// Consume the builder into the declarative graph structure.
    pub fn build(self) -> WorkflowGraphStructure {
        WorkflowGraphStructure {
            nodes: self.nodes,
            edges: self.edges,
            start_node_id: self.start_node_id,
            end_node_ids: self.end_node_ids,
            error_default: self.error_default,
        }
    }

    /// Build and run the shared validator in one step. The builder caches
    /// nothing: every call revalidates the produced structure.
    pub fn build_validated(
        self,
    ) -> Result<super::validation::ValidatedGraph, Vec<wf_types::ValidationError>> {
        let graph = self.build();
        super::validation::GraphValidator::validate(graph)
    }

    fn next_edge_id(&mut self, source: &str, target: &str) -> String {
        let base = format!("{source}-{target}");
        let taken: HashSet<&str> = self.edges.iter().map(|e| e.id.as_str()).collect();
        if !taken.contains(base.as_str()) {
            return base;
        }
        self.edge_seq += 1;
        let mut candidate = format!("{base}#{}", self.edge_seq);
        while taken.contains(candidate.as_str()) {
            self.edge_seq += 1;
            candidate = format!("{base}#{}", self.edge_seq);
        }
        candidate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manual_linear() -> WorkflowGraphStructure {
        WorkflowGraphStructure {
            nodes: vec![
                WorkflowNode {
                    id: "start".to_string(),
                    name: None,
                    node_type: "START".to_string(),
                    inner: serde_json::json!({}),
                },
                WorkflowNode {
                    id: "end".to_string(),
                    name: None,
                    node_type: "END".to_string(),
                    inner: serde_json::json!({}),
                },
            ],
            edges: vec![WorkflowEdge {
                id: "start-end".to_string(),
                source_node_id: "start".to_string(),
                target_node_id: "end".to_string(),
                r#type: EdgeType::Default,
                condition: None,
                label: None,
                description: None,
                error_route: None,
            }],
            start_node_id: Some("start".to_string()),
            end_node_ids: vec!["end".to_string()],
            error_default: None,
        }
    }

    #[test]
    fn builder_matches_declarative_validation() {
        let built = WorkflowGraphBuilder::new()
            .node("start", "START", serde_json::json!({}))
            .node("end", "END", serde_json::json!({}))
            .edge("start", "end")
            .start("start")
            .end("end")
            .build();
        let manual = manual_linear();
        assert_eq!(built, manual);
        let built_result = super::super::validation::GraphValidator::validate(built);
        let manual_result = super::super::validation::GraphValidator::validate(manual);
        assert_eq!(built_result.is_ok(), manual_result.is_ok());
        assert!(built_result.is_ok());
    }

    #[test]
    fn builder_misconfiguration_is_still_rejected() {
        let missing_start = WorkflowGraphBuilder::new()
            .node("end", "END", serde_json::json!({}))
            .end("end")
            .build();
        let result = super::super::validation::GraphValidator::validate(missing_start);
        assert!(result.is_err());

        let isolated = WorkflowGraphBuilder::new()
            .node("start", "START", serde_json::json!({}))
            .node(
                "lonely",
                "VARIABLE",
                serde_json::json!({"variable_name": "x", "expression": "1"}),
            )
            .node("end", "END", serde_json::json!({}))
            .edge("start", "end")
            .start("start")
            .end("end")
            .build();
        let result = super::super::validation::GraphValidator::validate(isolated);
        assert!(result.is_err());
    }

    #[test]
    fn paired_helpers_produce_valid_fragments() {
        let graph = WorkflowGraphBuilder::new()
            .node("start", "START", serde_json::json!({}))
            .node(
                "v",
                "VARIABLE",
                serde_json::json!({"variable_name": "choice", "expression": "\"a\""}),
            )
            .route(
                "route",
                vec![("eq(choice, \"a\")".to_string(), "a".to_string())],
                Some("b".to_string()),
            )
            .node(
                "a",
                "SCRIPT",
                serde_json::json!({"script_name": "s", "risk": "medium"}),
            )
            .node(
                "b",
                "SCRIPT",
                serde_json::json!({"script_name": "s", "risk": "medium"}),
            )
            .node("end", "END", serde_json::json!({}))
            .edge("start", "v")
            .edge("v", "route")
            .edge("a", "end")
            .edge("b", "end")
            .start("start")
            .end("end")
            .build();
        let result = super::super::validation::GraphValidator::validate(graph);
        assert!(result.is_ok());
    }

    #[test]
    fn fork_join_and_loop_helpers_validate() {
        let graph = WorkflowGraphBuilder::new()
            .node("start", "START", serde_json::json!({}))
            .fork_join(
                "fork",
                vec![
                    ("p1".to_string(), "a".to_string()),
                    ("p2".to_string(), "b".to_string()),
                ],
                "join",
            )
            .node(
                "a",
                "SCRIPT",
                serde_json::json!({"script_name": "s", "risk": "medium"}),
            )
            .node(
                "b",
                "SCRIPT",
                serde_json::json!({"script_name": "s", "risk": "medium"}),
            )
            .node("end", "END", serde_json::json!({}))
            .edge("start", "fork")
            .edge("join", "end")
            .start("start")
            .end("end")
            .build();
        let result = super::super::validation::GraphValidator::validate(graph);
        assert!(result.is_ok());

        let looped = WorkflowGraphBuilder::new()
            .node("start", "START", serde_json::json!({}))
            .loop_pair("l1", "ls", "le")
            .node(
                "body",
                "SCRIPT",
                serde_json::json!({"script_name": "s", "risk": "medium"}),
            )
            .node("end", "END", serde_json::json!({}))
            .edge("start", "ls")
            .edge("ls", "body")
            .edge("body", "le")
            .edge("le", "end")
            .start("start")
            .end("end")
            .build();
        let result = super::super::validation::GraphValidator::validate(looped);
        assert!(result.is_ok());
    }
}
