use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;
use wf_execution_shared::context::{NodeExecutionContext, NodeExecutionResult, NodeInputShape};
use wf_execution_shared::types::execution_entity::ExecutionEntity as _;
use wf_types::node::StaticNodeType;

use crate::error::{WorkflowError, WorkflowResult};

use super::WorkflowCoordinator;

pub(super) fn parse_node_type(node_type_str: &str) -> WorkflowResult<StaticNodeType> {
    // Single parsing rule shared with deserialization: builtin names win
    // (matched case-insensitively), anything else is a plugin-contributed
    // type kept verbatim for handler resolution to decide.
    Ok(StaticNodeType::from_str_ci(node_type_str)
        .unwrap_or_else(|| StaticNodeType::Custom(node_type_str.to_string())))
}

impl WorkflowCoordinator {
    fn select_next_from_outgoing(
        &self,
        _current_id: &str,
        outgoing: &[&wf_types::workflow_execution::WorkflowEdge],
    ) -> Option<String> {
        if outgoing.is_empty() {
            return None;
        }
        if outgoing.len() == 1 {
            return Some(outgoing[0].target_node_id.clone());
        }
        let mut context_map = HashMap::new();
        for entry in self.ctx.variables.iter() {
            context_map.insert(entry.key().clone(), entry.value().clone());
        }
        let entries: Vec<(Option<&str>, &str)> = outgoing
            .iter()
            .map(|edge| (edge.condition.as_deref(), edge.target_node_id.as_str()))
            .collect();
        // Unified navigation entry: ordered conditions with an
        // unconditional tail, shared with ROUTE and DECISION direct
        // routing. Loop break conditions and trigger matchers evaluate a
        // single boolean and stay on the condition evaluator directly.
        crate::navigation_resolve::first_matching_target(&entries, &context_map).map(str::to_string)
    }

    fn require_next_target(
        &self,
        current_id: &str,
        outgoing: &[&wf_types::workflow_execution::WorkflowEdge],
    ) -> WorkflowResult<String> {
        self.select_next_from_outgoing(current_id, outgoing)
            .ok_or_else(|| {
                WorkflowError::CoordinatorError(format!(
                    "Node '{current_id}' has no matching outgoing edge and is not an END node"
                ))
            })
    }

    pub(super) async fn determine_next_node_without_output(
        &self,
    ) -> WorkflowResult<Option<String>> {
        let current_id = self
            .current_node_id
            .as_ref()
            .ok_or_else(|| WorkflowError::CoordinatorError("No current node to route from".into()))?
            .clone();
        if self.traversal.is_end_node(&current_id) {
            return Ok(None);
        }
        let outgoing = self.traversal.get_outgoing_edges(&current_id);
        Ok(Some(self.require_next_target(&current_id, &outgoing)?))
    }

    pub(super) async fn build_node_context(
        &self,
        node_id: &str,
        node_type: &StaticNodeType,
    ) -> WorkflowResult<NodeExecutionContext> {
        let node = self.traversal.get_node(node_id);
        let node_name = node.and_then(|n| n.name.clone());
        let node_config = node.map(|n| n.inner.clone());

        let (input, input_shape) = self.compute_node_input(node_id);

        let mut ctx = NodeExecutionContext::new(
            self.ctx.execution_id.clone(),
            node_id.to_string(),
            node_type.clone(),
            input,
            self.ctx.variables.clone(),
        );
        ctx.input_shape = input_shape;

        if let Some(name) = node_name {
            ctx = ctx.with_node_name(name);
        }
        let mut node_file_scope: Option<wf_types::config::file_scope::ExecutionFileScope> = None;
        if let Some(config) = node_config {
            if let Some(raw_scope) = config.get("file_scope") {
                // Node scopes may reference execution variables (for example
                // `${plan_path}` bound by a directory policy). Resolution is
                // strict: an unresolved placeholder fails closed instead of
                // reaching scope validation as a literal path.
                let resolved_scope = crate::variable::VariableResolver::resolve_strict(
                    raw_scope,
                    &self.ctx.variables,
                    None,
                )
                .map_err(|detail| WorkflowError::ConfigError {
                    node_id: node_id.to_string(),
                    field: "file_scope".to_string(),
                    detail: format!("unresolved node file scope variable: {detail}"),
                })?;
                let parsed = serde_json::from_value::<
                    wf_types::config::file_scope::ExecutionFileScope,
                >(resolved_scope)
                .map_err(|error| WorkflowError::ConfigError {
                    node_id: node_id.to_string(),
                    field: "file_scope".to_string(),
                    detail: format!("invalid node file scope: {error}"),
                })?;
                node_file_scope = Some(parsed);
            }
            ctx = ctx.with_node_config(config);
        }
        if let Some(manager) = self
            .entity
            .as_ref()
            .and_then(|e| e.hierarchy_manager())
            .or_else(|| self.ctx.hierarchy_manager.clone())
        {
            ctx = ctx.with_hierarchy_manager(manager);
        }
        if let Some(scope) = self.ctx.checkpoint_scope.clone() {
            ctx = ctx.with_checkpoint_scope(scope);
        }
        if let Some(node_scope) = node_file_scope.as_ref() {
            let resolved = wf_checkpoint::resolve_execution_scope_checked(
                None,
                self.ctx.file_scope.as_ref(),
                Some(node_scope),
                None,
                None,
            )
            .map_err(|detail| WorkflowError::ConfigError {
                node_id: node_id.to_string(),
                field: "file_scope".to_string(),
                detail,
            })?;
            ctx = ctx.with_file_scope(Some(resolved));
        } else {
            ctx = ctx.with_file_scope(self.ctx.file_scope.inner.clone());
        }
        ctx.event_bus = self.ctx.event_bus.clone();
        ctx.handler_registry = Some(self.handlers.clone());
        ctx.graph_structure = Some(Arc::new(self.traversal.graph().clone()));
        ctx.tool_registry = Some(self.ctx.tool_registry.clone());
        ctx.resource_registries = self.ctx.resource_registries.clone();
        ctx.metrics = self.ctx.metrics.clone();
        ctx.token_tracker = self.ctx.token_tracker.clone();
        ctx.cancellation = self.entity.as_ref().map(|e| e.get_abort_signal());
        ctx.interruption = self.entity.as_ref().map(|e| e.interruption().clone());
        ctx.hook_handler_registry = self.ctx.hook_handler_registry.clone();
        ctx.middleware_chain = self.ctx.middleware_chain.clone();
        ctx.tool_approval_handler = self.ctx.tool_approval_handler.clone();
        ctx.tool_approval_options = self.ctx.tool_approval_options.clone();
        ctx.prompt_update_handler = self.ctx.prompt_update_handler.clone();
        ctx.prompt_update_config = self.ctx.prompt_update_config.clone();
        ctx.fork_registries = self.ctx.fork_registries.clone();
        ctx.signal_bus = self.ctx.signal_bus.clone();
        // Carry the owning execution's resolved budgets so a TRIGGER
        // sub-workflow inherits the same source (entry config / limits)
        // rather than resetting to the engine fallback.
        ctx = ctx.with_parent_timeouts(
            self.ctx.options.node_timeout,
            self.ctx.options.max_execution_time,
        );
        ctx = ctx.with_parent_checkpoints(self.ctx.options.enable_checkpoints);
        ctx = ctx.with_parent_retry_policy(self.ctx.retry_policy.clone());
        // Declared merge strategies ride the execution context into every
        // node visit so VARIABLE writes merge deterministically.
        if let Some(ref strategies) = self.ctx.merge_strategies {
            ctx = ctx.with_merge_strategies(strategies.clone());
        }
        if let Some(ref limits) = self.ctx.compaction_limits {
            ctx = ctx.with_compaction_limits(limits.clone());
        }
        if let Some(ref engine) = self.ctx.compaction_engine {
            ctx = ctx.with_compaction_engine(engine.clone());
        }

        // Message nodes execute trigger actions within one visit; give them a
        // shared session cache so consecutive actions can exchange state.
        if matches!(
            node_type,
            StaticNodeType::StartFromMessage | StaticNodeType::ContinueFromMessage
        ) {
            ctx.session_cache = Some(Arc::new(std::sync::Mutex::new(HashMap::new())));
        }

        Ok(ctx)
    }

    /// Compute a node's input and how it was assembled from incoming edges.
    ///
    /// Shape contract (aligned with `NodeInputShape`): a node with no incoming
    /// edges receives the workflow-level input; a node with exactly one
    /// incoming edge receives that source's raw output unwrapped (`Single`).
    /// A node with multiple incoming edges normally receives an object
    /// merging each edge's output keyed by source node id / edge label
    /// (`Merged`), unless the node declares a `merge_strategy` config: the
    /// outputs then fold in edge order under the cached strategy and the
    /// result is the input directly. A cycle revisit keeps the shape stable
    /// by preferring the immediate predecessor output (`Single`) when the
    /// last completed node is one of the incoming sources; only an
    /// undecidable fan-in merges.
    pub(super) fn compute_node_input(&self, node_id: &str) -> (Value, NodeInputShape) {
        let incoming_edges = self.traversal.get_incoming_edges(node_id);

        if incoming_edges.is_empty() {
            return (
                self.ctx.options.input.clone().unwrap_or(Value::Null),
                NodeInputShape::None,
            );
        }

        let mut inputs = serde_json::Map::new();
        for edge in &incoming_edges {
            if let Some(output) = self.node_outputs.get(&edge.source_node_id) {
                let key = edge.label.as_deref().unwrap_or(&edge.source_node_id);
                inputs.insert(key.to_string(), output.clone());
            }
        }

        if inputs.len() == 1 {
            return (
                inputs.values().next().cloned().unwrap_or(Value::Null),
                NodeInputShape::Single,
            );
        }
        if inputs.len() > 1 {
            if let Some(last) = self.completed_nodes.last() {
                let is_incoming = incoming_edges.iter().any(|e| &e.source_node_id == last);
                if is_incoming {
                    if let Some(output) = self.node_outputs.get(last) {
                        return (output.clone(), NodeInputShape::Single);
                    }
                }
            }
        }
        if inputs.len() == 1 {
            (
                inputs.values().next().cloned().unwrap_or(Value::Null),
                NodeInputShape::Single,
            )
        } else {
            // Declared fan-in merge: fold the edge outputs in edge order
            // under the node's cached strategy instead of packaging by
            // source. The cache is parsed once at construction; absent
            // means the default source-keyed package.
            if let Some(strategy) = self.merge_strategy_cache.get(node_id).copied() {
                let mut merged = Value::Null;
                let mut first = true;
                for value in inputs.values() {
                    if first {
                        merged = value.clone();
                        first = false;
                        continue;
                    }
                    // Reuse the shared kernels: only `merge` reports
                    // conflicted keys, other strategies fold silently.
                    let (next, conflicted_keys) = match strategy {
                        crate::variable::MergeStrategy::Merge => {
                            crate::variable::merge_values_with_conflicts(&merged, value)
                        }
                        other => (
                            crate::variable::apply_merge_strategy(
                                Some(&merged),
                                value.clone(),
                                other,
                            ),
                            Vec::new(),
                        ),
                    };
                    if !conflicted_keys.is_empty() {
                        let mut keys = conflicted_keys;
                        keys.sort();
                        tracing::warn!(
                            node_id = %node_id,
                            keys = ?keys,
                            "fan-in merge overwrote keys; later edge output won"
                        );
                        // Last-wins must stay diagnosable after the run:
                        // the same data-degradation audit channel the branch
                        // join uses carries the overwritten key names only.
                        crate::degradation::emit_data_degradation(
                            self.ctx.event_bus.as_deref(),
                            Some(self.ctx.workflow_id.clone()),
                            &self.ctx.execution_id,
                            "fanin_merge_conflicts",
                            &format!(
                                "fan-in merge at node '{node_id}' overwrote keys [{}]; later edge output won",
                                keys.join(", ")
                            ),
                        );
                    }
                    merged = next;
                }
                return (merged, NodeInputShape::Merged);
            }
            (Value::Object(inputs), NodeInputShape::Merged)
        }
    }

    /// Resolve the next node through the unified navigation entry.
    /// Handler-proposed hops share the existence check with routed hops:
    /// unknown ids fail as routing errors so the caller routes them
    /// through the error branch instead of advancing silently. Loop
    /// back-edges arrive here as handler-proposed hops and receive the
    /// same check.
    pub(super) async fn determine_next_node(
        &self,
        result: &NodeExecutionResult,
    ) -> WorkflowResult<Option<String>> {
        let current_id = self
            .current_node_id
            .as_ref()
            .ok_or_else(|| WorkflowError::CoordinatorError("No current node to route from".into()))?
            .clone();
        if self.traversal.is_end_node(&current_id) {
            return Ok(None);
        }

        if !result.next_node_ids.is_empty() {
            let proposed = result.next_node_ids.first().cloned().expect("non-empty");
            crate::navigation_resolve::validate_hop(self.traversal.graph(), &proposed)?;
            return Ok(Some(proposed));
        }

        let outgoing = self.traversal.get_outgoing_edges(&current_id);
        Ok(Some(self.require_next_target(&current_id, &outgoing)?))
    }

    /// Final output is always the raw output of the terminal node that
    /// ended the run, regardless of how many END nodes the graph declares.
    pub(super) fn compute_final_output(&self) -> Value {
        self.completed_nodes
            .iter()
            .rev()
            .find(|id| self.traversal.is_end_node(id))
            .and_then(|id| self.node_outputs.get(id))
            .cloned()
            .unwrap_or(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::parse_node_type;
    use super::WorkflowCoordinator;
    use wf_types::node::StaticNodeType;

    #[test]
    fn cycle_revisit_prefers_predecessor_input() {
        use serde_json::Value;
        use std::collections::HashMap;
        use std::sync::Arc;
        use wf_execution_shared::context::NodeInputShape;
        use wf_tools::registry::ToolRegistry;
        use wf_types::workflow::EdgeType;
        use wf_types::workflow_execution::{
            WorkflowEdge, WorkflowExecutionOptions, WorkflowGraphStructure, WorkflowNode,
        };
        fn node(id: &str, node_type: &str) -> WorkflowNode {
            WorkflowNode {
                id: id.to_string(),
                name: Some(id.to_string()),
                node_type: node_type.to_string(),
                inner: Value::Null,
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
        let graph = WorkflowGraphStructure {
            nodes: vec![
                node("start", "START"),
                node("a", "VARIABLE"),
                node("b", "VARIABLE"),
                node("end", "END"),
            ],
            edges: vec![
                edge("start", "a"),
                edge("a", "b"),
                edge("b", "a"),
                edge("b", "end"),
            ],
            start_node_id: Some("start".to_string()),
            end_node_ids: vec!["end".to_string()],
            error_default: None,
        };
        let options = WorkflowExecutionOptions {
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
        };
        let exec_ctx = wf_execution_shared::context::ExecutorContext::new(
            wf_common::generate_id(),
            wf_common::generate_id(),
            None,
            Arc::new(ToolRegistry::new()),
            options,
        );
        let handlers: Arc<HashMap<StaticNodeType, Box<dyn crate::handler::NodeHandler>>> =
            Arc::new(HashMap::new());
        let mut coordinator = WorkflowCoordinator::new_preprocessed(exec_ctx, graph, handlers)
            .expect("coordinator builds");
        coordinator
            .node_outputs
            .insert("start".to_string(), Value::String("from-start".to_string()));
        coordinator
            .node_outputs
            .insert("b".to_string(), Value::String("from-receiver".to_string()));
        coordinator.completed_nodes = vec!["start".to_string(), "a".to_string(), "b".to_string()];
        let (input, shape) = coordinator.compute_node_input("a");
        assert_eq!(shape, NodeInputShape::Single);
        assert_eq!(input, Value::String("from-receiver".to_string()));
    }

    #[test]
    fn routing_covers_all_builtin_node_types() {
        for name in StaticNodeType::ALL {
            let parsed = parse_node_type(name).expect("builtin parses");
            assert!(
                !matches!(parsed, StaticNodeType::Custom(_)),
                "{name} must not fall through to Custom"
            );
            let canonical = StaticNodeType::from_str_ci(name).expect("static parses");
            assert_eq!(parsed, canonical, "{name} diverges between parsers");
        }
    }
}
