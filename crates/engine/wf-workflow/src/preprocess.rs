use std::collections::{HashMap, HashSet};

use serde_json::Value;
use wf_types::workflow::edge::EdgeType;
use wf_types::workflow_execution::{WorkflowEdge, WorkflowGraphStructure, WorkflowNode};

use crate::analysis::{analyze_graph, GraphAnalysis};
use crate::validation::{GraphValidator, ValidationError};

const MAX_EMBED_DEPTH: usize = 16;

/// An embedded subgraph extracted from an EMBED_GRAPH node.
#[derive(Debug, Clone)]
pub struct EmbedSubgraph {
    pub embed_node_id: String,
    /// The embedded graph after recursive embed expansion (un-namespaced).
    pub graph: WorkflowGraphStructure,
    pub validation_errors: Vec<ValidationError>,
    pub analysis: GraphAnalysis,
    /// Nested embeds of the embedded graph, recursively processed.
    pub nested_embeds: Vec<EmbedSubgraph>,
}

/// The preprocessed view of a workflow graph. `graph` is the *execution*
/// graph: every EMBED_GRAPH node has been expanded in place (START converted
/// to EMBED_START, END to EMBED_END, node ids namespaced with the embed node
/// id). Runtime executes exactly this structure, so the preprocessed graph
/// is the single source of truth for execution, analysis and validation.
#[derive(Debug, Clone)]
pub struct PreprocessedGraph {
    pub graph: WorkflowGraphStructure,
    pub validation_errors: Vec<ValidationError>,
    /// Non-blocking consistency warnings (e.g. structural cycles that cannot
    /// converge through loop state). Surfaced to logs, never reject the
    /// workflow.
    pub warnings: Vec<String>,
    pub analysis: GraphAnalysis,
    pub embeds: Vec<EmbedSubgraph>,
}

impl PreprocessedGraph {
    pub fn is_valid(&self) -> bool {
        self.validation_errors.is_empty()
    }
}

/// Resolve the embedded graph of an EMBED_GRAPH node config.
///
/// Inline `graph_definition` takes precedence and never falls back to
/// `embed_id`: a present non-null inline that fails to parse is an error.
/// Returns `Err` for an invalid inline definition, `Ok(Some)` for a resolved
/// graph, and `Ok(None)` when neither inline nor a registered `embed_id`
/// resolves.
pub fn extract_embed_graph(node: &WorkflowNode) -> Result<Option<WorkflowGraphStructure>, String> {
    if let Some(inline) = node.inner.get("graph_definition") {
        if !inline.is_null() {
            return match serde_json::from_value(inline.clone()) {
                Ok(graph) => Ok(Some(graph)),
                Err(e) => Err(format!("invalid graph_definition: {e}")),
            };
        }
    }
    let embed_id = node
        .inner
        .get("embed_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    match embed_id {
        Some(id) => Ok(crate::registry::lookup_graph(id)),
        None => Ok(None),
    }
}

/// Enforce the EMBED_GRAPH constraints on an embedded workflow definition:
/// it must not define variables, must not define triggers, and must not
/// contain VARIABLE nodes. Violations are reported as structured
/// validation errors that block execution.
pub fn validate_embed_graph_constraints(
    embed_node_id: &str,
    definition: &Value,
    sub: &WorkflowGraphStructure,
) -> Vec<ValidationError> {
    let mut errors = Vec::new();

    let variables = definition.get("variables");
    if variables.is_some_and(|v| v.as_array().is_some_and(|a| !a.is_empty()) || v.is_object()) {
        errors.push(ValidationError::new(
            format!("nodes.{}", embed_node_id),
            format!(
                "EMBED_GRAPH node '{}' embeds a workflow that defines variables; embedded workflows cannot define variables (use SUBGRAPH for variable passing)",
                embed_node_id
            ),
        ));
    }

    let triggers = definition.get("triggers");
    if triggers.is_some_and(|v| v.as_array().is_some_and(|a| !a.is_empty())) {
        errors.push(ValidationError::new(
            format!("nodes.{}", embed_node_id),
            format!(
                "EMBED_GRAPH node '{}' embeds a workflow that defines triggers; embedded workflows cannot define triggers",
                embed_node_id
            ),
        ));
    }

    if sub.nodes.iter().any(|n| n.node_type == "VARIABLE") {
        errors.push(ValidationError::new(
            format!("nodes.{}", embed_node_id),
            format!(
                "EMBED_GRAPH node '{}' embeds a workflow that contains VARIABLE nodes; embedded workflows cannot contain VARIABLE nodes",
                embed_node_id
            ),
        ));
    }

    errors
}

/// Preprocess a workflow graph: validate every inline embedded subgraph
/// (recursively), enforce EMBED_GRAPH constraints, and produce the flattened
/// execution graph.
pub fn preprocess_graph(graph: WorkflowGraphStructure) -> PreprocessedGraph {
    preprocess_graph_inner(graph, 0, false)
}

fn preprocess_graph_inner(
    graph: WorkflowGraphStructure,
    depth: usize,
    validate_graph: bool,
) -> PreprocessedGraph {
    // Full graph validation runs on embedded subgraphs (they must be
    // standalone workflows) and is reported per-embed; the top-level graph's
    // validation is owned by the callers, because the coordinator also
    // executes branch/continuation subgraphs that are not standalone
    // workflows (fork branches, triggered continuations).
    let mut validation_errors = if validate_graph {
        GraphValidator::validate(graph.clone())
            .err()
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let mut embeds = Vec::new();
    if depth >= MAX_EMBED_DEPTH {
        for node in &graph.nodes {
            if node.node_type != "EMBED_GRAPH" {
                continue;
            }
            validation_errors.push(ValidationError::new(
                format!("nodes.{}", node.id),
                format!(
                    "EMBED_GRAPH node '{}' exceeds the maximum embed depth ({})",
                    node.id, MAX_EMBED_DEPTH
                ),
            ));
        }
    }
    if depth < MAX_EMBED_DEPTH {
        for node in &graph.nodes {
            if node.node_type != "EMBED_GRAPH" {
                continue;
            }
            match extract_embed_graph(node) {
                Ok(Some(sub)) => {
                    if sub.nodes.is_empty() {
                        validation_errors.push(ValidationError::new(
                            format!("nodes.{}", node.id),
                            format!(
                                "EMBED_GRAPH node '{}' embeds an empty workflow; embedded workflows must contain at least one node",
                                node.id
                            ),
                        ));
                        continue;
                    }
                    validation_errors.extend(validate_embed_graph_constraints(
                        &node.id,
                        node.inner.get("graph_definition").unwrap_or(&Value::Null),
                        &sub,
                    ));
                    let sub_pre = preprocess_graph_inner(sub, depth + 1, true);
                    embeds.push(EmbedSubgraph {
                        embed_node_id: node.id.clone(),
                        graph: sub_pre.graph,
                        validation_errors: sub_pre.validation_errors,
                        analysis: sub_pre.analysis,
                        nested_embeds: sub_pre.embeds,
                    });
                }
                Err(detail) => {
                    validation_errors.push(ValidationError::new(
                        format!("nodes.{}", node.id),
                        format!(
                            "EMBED_GRAPH node '{}' has an invalid graph_definition: {}",
                            node.id, detail
                        ),
                    ));
                }
                Ok(None) => {
                    validation_errors.push(ValidationError::new(
                        format!("nodes.{}", node.id),
                        format!(
                            "EMBED_GRAPH node '{}' cannot be expanded: no graph_definition and no registered embed_id",
                            node.id
                        ),
                    ));
                }
            }
        }
    }

    for embed in &embeds {
        collect_embed_errors(embed, &mut validation_errors);
    }

    let flattened = flatten_graph(&graph);
    let analysis = analyze_graph(&flattened);

    // Free cycles are legal data-driven control flow outside LOOP_START
    // and LOOP_END. Revisit convergence is bounded by the per-node revisit
    // budget first, with the navigation backstop as the safety net.
    // Reported as a warning, never a rejection.
    let mut warnings = Vec::new();
    if analysis.cycle_detection.has_cycle {
        let mut message = format!(
            "Free cycle detected through nodes [{}]; execution is bounded by the per-node revisit budget (cycle_max_revisits_per_node) with the navigation backstop as safety net",
            analysis.cycle_detection.cycle_nodes.join(", ")
        );
        if cycle_exits_are_all_conditional(&flattened, &analysis.cycle_detection.cycle_nodes) {
            message.push_str("; all exits from the cycle are conditional, so constantly-false conditions leave the cycle with no way out - verify the exit conditions instead of tuning the budgets");
        }
        warnings.push(message);
    }
    warnings.extend(degenerate_loop_warnings(&flattened));
    warnings.extend(non_integer_number_iterable_warnings(&flattened));
    warnings.extend(duplicate_fork_path_warnings(&flattened));

    PreprocessedGraph {
        graph: flattened,
        validation_errors,
        warnings,
        analysis,
        embeds,
    }
}

/// True when a detected free cycle has at least one exit edge and every
/// exit is conditional. A constantly-false exit condition then leaves the
/// cycle with no way out, so the warning points at the conditions rather
/// than the runtime budgets. ERROR edges are routing, not normal exits,
/// and are excluded.
fn cycle_exits_are_all_conditional(graph: &WorkflowGraphStructure, cycle: &[String]) -> bool {
    let in_cycle: HashSet<&str> = cycle.iter().map(String::as_str).collect();
    let mut exits = graph.edges.iter().filter(|e| {
        in_cycle.contains(e.source_node_id.as_str())
            && !in_cycle.contains(e.target_node_id.as_str())
            && e.r#type != EdgeType::Error
    });
    let Some(first) = exits.next() else {
        return false;
    };
    first.condition.is_some() && exits.all(|e| e.condition.is_some())
}

/// Warn about degenerate loops whose LOOP_START connects directly to its
/// LOOP_END: the body holds no business nodes, so the loop only spins to
/// its iteration cap. Reported as a warning, never a rejection.
fn degenerate_loop_warnings(graph: &WorkflowGraphStructure) -> Vec<String> {
    let mut ends_by_loop: HashMap<&str, Vec<&str>> = HashMap::new();
    for node in &graph.nodes {
        if node.node_type == "LOOP_END" {
            if let Some(id) = node.inner.get("loop_id").and_then(|v| v.as_str()) {
                if !id.is_empty() {
                    ends_by_loop.entry(id).or_default().push(node.id.as_str());
                }
            }
        }
    }
    let mut warnings = Vec::new();
    for node in &graph.nodes {
        if node.node_type != "LOOP_START" {
            continue;
        }
        let Some(loop_id) = node.inner.get("loop_id").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(ends) = ends_by_loop.get(loop_id) else {
            continue;
        };
        if ends.len() != 1 {
            continue;
        }
        let direct = graph
            .edges
            .iter()
            .any(|e| e.source_node_id == node.id && e.target_node_id == ends[0]);
        if direct {
            warnings.push(format!(
                "Loop '{}' (LOOP_START node '{}') connects directly to its LOOP_END node ('{}'): the loop body has no business nodes and the loop only spins to its iteration cap",
                loop_id, node.id, ends[0]
            ));
        }
    }
    warnings
}

/// Warn about LOOP_START nodes declaring a literal number iterable that is
/// negative or fractional. Loop length truncates such values, so the loop
/// may silently run zero times; only clean non-negative integers (or
/// integer-valued floats) iterate as written. Variable expressions cannot
/// be checked statically and are left alone.
fn non_integer_number_iterable_warnings(graph: &WorkflowGraphStructure) -> Vec<String> {
    let mut warnings = Vec::new();
    for node in &graph.nodes {
        if node.node_type != "LOOP_START" {
            continue;
        }
        let Some(iterable) = node
            .inner
            .get("data_source")
            .and_then(|d| d.get("iterable"))
        else {
            continue;
        };
        let Value::Number(n) = iterable else {
            continue;
        };
        let clean = n.as_f64().is_some_and(|f| f >= 0.0 && f.fract() == 0.0);
        if !clean {
            warnings.push(format!(
                "LOOP_START node '{}' declares a non-integer number iterable ({}): the loop length truncates, so the loop may silently run zero times; use a non-negative integer or an array",
                node.id, n
            ));
        }
    }
    warnings
}

/// Propagate nested embed diagnostics to the outermost report so any invalid
/// embedded workflow blocks execution instead of surfacing only in the nested
/// report while the top-level graph stays valid. Each direct child already
/// carries its full transitive subtree diagnostics, so a single-level walk
/// without separate recursion avoids duplicate reports. Fields are prefixed
/// with the embed path to keep the failure location unambiguous.
fn collect_embed_errors(embed: &EmbedSubgraph, out: &mut Vec<ValidationError>) {
    for e in &embed.validation_errors {
        out.push(ValidationError::new(
            format!("nodes.{}.embed.{}", embed.embed_node_id, e.field),
            e.message.clone(),
        ));
    }
}

/// Warn when the same fork branch identifier is offered by more than one
/// FORK node in the flattened execution graph. Branch identifiers are
/// intentionally not namespaced, and fork resolution matches on the whole
/// graph, so a parent workflow and an embedded workflow reusing the same
/// `path_id` can misroute a JOIN. Reported as a warning, never a rejection.
fn duplicate_fork_path_warnings(graph: &WorkflowGraphStructure) -> Vec<String> {
    let mut owners: HashMap<String, Vec<String>> = HashMap::new();
    for node in &graph.nodes {
        if node.node_type != "FORK" {
            continue;
        }
        let Some(paths) = node.inner.get("fork_paths").and_then(|v| v.as_array()) else {
            continue;
        };
        for path in paths {
            if let Some(id) = path.get("path_id").and_then(|v| v.as_str()) {
                if !id.is_empty() {
                    owners
                        .entry(id.to_string())
                        .or_default()
                        .push(node.id.clone());
                }
            }
        }
    }
    let mut warnings = Vec::new();
    for (path_id, nodes) in owners {
        if nodes.len() > 1 {
            let mut embeds: Vec<String> = nodes
                .iter()
                .filter_map(|id| id.split_once(':').map(|(embed, _)| embed.to_string()))
                .collect();
            embeds.sort();
            embeds.dedup();
            let where_hint = if embeds.is_empty() {
                "parent workflow".to_string()
            } else {
                format!("embed node(s) {}", embeds.join(", "))
            };
            warnings.push(format!(
                "Fork path_id '{}' is offered by multiple FORK nodes [{}] ({}); fork resolution matches on the whole graph, so a JOIN may match across the embed boundary",
                path_id,
                nodes.join(", "),
                where_hint,
            ));
        }
    }
    warnings
}

/// Remap internal node-id references and loop ids inside an embedded node's
/// config to their namespaced counterparts, so embedded control-flow nodes
/// (LOOP_END routing, ROUTE targets, FORK branch targets) keep working in
/// the flattened execution graph. Unknown references (pointing outside the
/// embed) are left untouched.
fn remap_node_references(inner: &mut Value, node_id_map: &HashMap<String, String>, prefix: &str) {
    let remap_id = |value: &mut Value| {
        if let Some(s) = value.as_str() {
            if let Some(mapped) = node_id_map.get(s) {
                *value = Value::String(mapped.clone());
            }
        }
    };

    // LOOP_START / LOOP_END: the loop id becomes namespaced so parent and
    // embedded loops cannot collide in the loop state stack.
    if let Some(v) = inner.get_mut("loop_id") {
        if let Some(s) = v.as_str() {
            *v = Value::String(format!("{}{}", prefix, s));
        }
    }
    // LOOP_END: routing hint back to the loop start node.
    if let Some(v) = inner.get_mut("loop_start_node_id") {
        remap_id(v);
    }
    // ROUTE: condition targets and the default target.
    if let Some(conditions) = inner.get_mut("conditions").and_then(|v| v.as_array_mut()) {
        for condition in conditions {
            if let Some(v) = condition.get_mut("target_node_id") {
                remap_id(v);
            }
        }
    }
    if let Some(v) = inner.get_mut("default_target_node_id") {
        remap_id(v);
    }
    // FORK: branch entry node ids.
    if let Some(paths) = inner.get_mut("fork_paths").and_then(|v| v.as_array_mut()) {
        for path in paths {
            if let Some(v) = path.get_mut("child_node_id") {
                remap_id(v);
            }
        }
    }
}

/// Entry points of an embedded graph: the declared start node, falling back
/// to nodes with in-degree 0.
fn entry_nodes(sub: &WorkflowGraphStructure) -> Vec<String> {
    if let Some(ref start) = sub.start_node_id {
        if sub.nodes.iter().any(|n| &n.id == start) {
            return vec![start.clone()];
        }
    }
    let has_incoming: HashSet<&str> = sub
        .edges
        .iter()
        .map(|e| e.target_node_id.as_str())
        .collect();
    sub.nodes
        .iter()
        .filter(|n| !has_incoming.contains(n.id.as_str()))
        .map(|n| n.id.clone())
        .collect()
}

/// Exit points of an embedded graph: the declared end nodes, falling back to
/// nodes with out-degree 0.
fn exit_nodes(sub: &WorkflowGraphStructure) -> Vec<String> {
    if !sub.end_node_ids.is_empty()
        && sub
            .end_node_ids
            .iter()
            .all(|id| sub.nodes.iter().any(|n| &n.id == id))
    {
        return sub.end_node_ids.clone();
    }
    let has_outgoing: HashSet<&str> = sub
        .edges
        .iter()
        .map(|e| e.source_node_id.as_str())
        .collect();
    sub.nodes
        .iter()
        .filter(|n| !has_outgoing.contains(n.id.as_str()))
        .map(|n| n.id.clone())
        .collect()
}

struct EmbedExpansion {
    node_id: String,
    entry_ids: Vec<String>,
    exit_ids: Vec<String>,
    nodes: Vec<WorkflowNode>,
    edges: Vec<WorkflowEdge>,
    /// Original-id -> namespaced-id map of the embedded nodes, used to
    /// remap the embedded catch-all default when it is adopted.
    node_id_map: HashMap<String, String>,
    error_default: Option<wf_types::workflow::error_branch::WorkflowErrorDefault>,
}

/// Expand all EMBED_GRAPH nodes in place (recursively, depth-capped). Each
/// embedded subgraph is namespaced with `<embed_node_id>:`; the subgraph
/// START node is converted to EMBED_START and each END node to EMBED_END
/// (carrying `original_node_id`/`embed_node_id` metadata); edges touching
/// the EMBED_GRAPH node are rewired to the boundary nodes. The produced
/// structure is the execution graph: EMBED_GRAPH nodes themselves never run.
///
/// Private to force validation through `preprocess_graph`: unresolvable,
/// invalid, or empty embeds are skipped here but reported as errors there,
/// so a valid preprocessed graph never retains an EMBED_GRAPH node.
fn flatten_graph(graph: &WorkflowGraphStructure) -> WorkflowGraphStructure {
    flatten_graph_inner(graph, 0)
}

fn flatten_graph_inner(graph: &WorkflowGraphStructure, depth: usize) -> WorkflowGraphStructure {
    if depth >= MAX_EMBED_DEPTH {
        return graph.clone();
    }

    let mut expansions: Vec<EmbedExpansion> = Vec::new();

    for node in &graph.nodes {
        if node.node_type != "EMBED_GRAPH" {
            continue;
        }
        let Ok(Some(sub)) = extract_embed_graph(node) else {
            continue;
        };
        if sub.nodes.is_empty() {
            continue;
        }

        // Recursively expand nested embeds before namespacing.
        let sub = flatten_graph_inner(&sub, depth + 1);

        let prefix = format!("{}:", node.id);
        let node_id_map: HashMap<String, String> = sub
            .nodes
            .iter()
            .map(|n| (n.id.clone(), format!("{}{}", prefix, n.id)))
            .collect();

        let mut sub_nodes: Vec<WorkflowNode> = Vec::new();
        for n in &sub.nodes {
            let mut nn = n.clone();
            nn.id = node_id_map[&n.id].clone();
            match n.node_type.as_str() {
                "START" => {
                    nn.node_type = "EMBED_START".to_string();
                    if !nn.inner.is_object() {
                        nn.inner = Value::Object(serde_json::Map::new());
                    }
                    nn.inner["original_node_id"] = Value::String(n.id.clone());
                    nn.inner["embed_node_id"] = Value::String(node.id.clone());
                }
                "END" => {
                    nn.node_type = "EMBED_END".to_string();
                    if !nn.inner.is_object() {
                        nn.inner = Value::Object(serde_json::Map::new());
                    }
                    nn.inner["original_node_id"] = Value::String(n.id.clone());
                    nn.inner["embed_node_id"] = Value::String(node.id.clone());
                }
                _ => {}
            }
            remap_node_references(&mut nn.inner, &node_id_map, &prefix);
            sub_nodes.push(nn);
        }

        let mut sub_edges: Vec<WorkflowEdge> = Vec::new();
        for e in &sub.edges {
            let mut ne = e.clone();
            ne.id = format!("{}{}", prefix, e.id);
            // Endpoints outside the embedded graph keep their original id
            // (a dangling reference) so validation reports it instead of an
            // empty-node-id corruption.
            ne.source_node_id = node_id_map
                .get(&e.source_node_id)
                .cloned()
                .unwrap_or_else(|| e.source_node_id.clone());
            ne.target_node_id = node_id_map
                .get(&e.target_node_id)
                .cloned()
                .unwrap_or_else(|| e.target_node_id.clone());
            sub_edges.push(ne);
        }

        expansions.push(EmbedExpansion {
            node_id: node.id.clone(),
            entry_ids: entry_nodes(&sub)
                .into_iter()
                .filter_map(|id| node_id_map.get(&id).cloned())
                .collect(),
            exit_ids: exit_nodes(&sub)
                .into_iter()
                .filter_map(|id| node_id_map.get(&id).cloned())
                .collect(),
            nodes: sub_nodes,
            edges: sub_edges,
            node_id_map,
            error_default: sub.error_default.clone(),
        });
    }

    let embed_ids: HashSet<&str> = expansions.iter().map(|e| e.node_id.as_str()).collect();

    let mut nodes: Vec<WorkflowNode> = graph
        .nodes
        .iter()
        .filter(|n| !embed_ids.contains(n.id.as_str()))
        .cloned()
        .collect();
    for expansion in &expansions {
        nodes.extend(expansion.nodes.clone());
    }

    let mut edges: Vec<WorkflowEdge> = Vec::new();
    for expansion in &expansions {
        edges.extend(expansion.edges.clone());
    }
    for edge in &graph.edges {
        let source_is_embed = embed_ids.contains(edge.source_node_id.as_str());
        let target_is_embed = embed_ids.contains(edge.target_node_id.as_str());

        if source_is_embed && target_is_embed {
            let Some(expansion) = expansions.iter().find(|e| e.node_id == edge.source_node_id)
            else {
                continue;
            };
            for exit in &expansion.exit_ids {
                for entry in &expansion.entry_ids {
                    let mut ne = edge.clone();
                    ne.id = format!("{}-{}", edge.id, exit);
                    ne.source_node_id = exit.clone();
                    ne.target_node_id = entry.clone();
                    edges.push(ne);
                }
            }
        } else if target_is_embed {
            let Some(expansion) = expansions.iter().find(|e| e.node_id == edge.target_node_id)
            else {
                continue;
            };
            for entry in &expansion.entry_ids {
                let mut ne = edge.clone();
                ne.id = format!("{}-{}", edge.id, entry);
                ne.target_node_id = entry.clone();
                edges.push(ne);
            }
        } else if source_is_embed {
            let Some(expansion) = expansions.iter().find(|e| e.node_id == edge.source_node_id)
            else {
                continue;
            };
            for exit in &expansion.exit_ids {
                let mut ne = edge.clone();
                ne.id = format!("{}-{}", edge.id, exit);
                ne.source_node_id = exit.clone();
                edges.push(ne);
            }
        } else {
            edges.push(edge.clone());
        }
    }

    let mut start_node_id = graph.start_node_id.clone();
    if let Some(ref start) = graph.start_node_id {
        if let Some(expansion) = expansions.iter().find(|e| e.node_id == *start) {
            start_node_id = expansion.entry_ids.first().cloned();
        }
    }

    let mut end_node_ids: Vec<String> = Vec::new();
    for end_id in &graph.end_node_ids {
        if let Some(expansion) = expansions.iter().find(|e| e.node_id == *end_id) {
            end_node_ids.extend(expansion.exit_ids.clone());
        } else {
            end_node_ids.push(end_id.clone());
        }
    }

    // The flattened workflow carries exactly one catch-all default: the
    // parent's wins; an embedded subgraph default is remapped to its
    // namespaced target only when the parent declares none (a second one
    // would be ambiguous and is dropped with a warning).
    let mut error_default = graph.error_default.clone();
    for expansion in &expansions {
        let Some(sub_default) = &expansion.error_default else {
            continue;
        };
        if error_default.is_some() {
            tracing::warn!(
                embed_node_id = expansion.node_id,
                "embedded graph declares an error_default but the workflow already has one; ignoring"
            );
            continue;
        }
        let mut carried = sub_default.clone();
        if let Some(mapped) = expansion.node_id_map.get(&carried.target_node_id) {
            carried.target_node_id = mapped.clone();
        }
        error_default = Some(carried);
    }

    WorkflowGraphStructure {
        nodes,
        edges,
        start_node_id,
        end_node_ids,
        error_default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::workflow::EdgeType;

    fn node(id: &str, node_type: &str) -> WorkflowNode {
        WorkflowNode {
            id: id.to_string(),
            name: Some(id.to_string()),
            node_type: node_type.to_string(),
            inner: serde_json::json!({}),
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

    fn graph(
        nodes: Vec<WorkflowNode>,
        edges: Vec<WorkflowEdge>,
        start: Option<&str>,
        ends: Vec<&str>,
    ) -> WorkflowGraphStructure {
        WorkflowGraphStructure {
            nodes,
            edges,
            start_node_id: start.map(String::from),
            end_node_ids: ends.into_iter().map(String::from).collect(),
            error_default: None,
        }
    }

    fn embed_node(id: &str, sub: &WorkflowGraphStructure) -> WorkflowNode {
        WorkflowNode {
            id: id.to_string(),
            name: Some(id.to_string()),
            node_type: "EMBED_GRAPH".to_string(),
            inner: serde_json::json!({ "graph_definition": sub }),
        }
    }

    #[test]
    fn flatten_inlines_embed_subgraph() {
        let sub = graph(
            vec![
                node("s2", "START"),
                node("w", "VARIABLE"),
                node("e2", "END"),
            ],
            vec![edge("s2", "w"), edge("w", "e2")],
            Some("s2"),
            vec!["e2"],
        );
        let g = graph(
            vec![
                node("start", "START"),
                embed_node("embed", &sub),
                node("end", "END"),
            ],
            vec![edge("start", "embed"), edge("embed", "end")],
            Some("start"),
            vec!["end"],
        );

        let flat = flatten_graph(&g);

        let ids: HashSet<String> = flat.nodes.iter().map(|n| n.id.clone()).collect();
        assert!(ids.contains("start"));
        assert!(ids.contains("end"));
        assert!(ids.contains("embed:s2"));
        assert!(ids.contains("embed:w"));
        assert!(ids.contains("embed:e2"));
        assert!(!ids.contains("embed"), "embed node must be expanded away");

        // START/END are converted to boundary node types.
        let type_of = |id: &str| -> String {
            flat.nodes
                .iter()
                .find(|n| n.id == id)
                .map(|n| n.node_type.clone())
                .unwrap_or_default()
        };
        assert_eq!(type_of("embed:s2"), "EMBED_START");
        assert_eq!(type_of("embed:e2"), "EMBED_END");
        assert_eq!(type_of("start"), "START");
        assert_eq!(type_of("end"), "END");

        // Boundary nodes carry the original-location metadata.
        let embed_start = flat.nodes.iter().find(|n| n.id == "embed:s2").unwrap();
        assert_eq!(
            embed_start.inner.get("original_node_id"),
            Some(&Value::String("s2".to_string()))
        );
        assert_eq!(
            embed_start.inner.get("embed_node_id"),
            Some(&Value::String("embed".to_string()))
        );

        // start -> embed:s2 -> embed:w -> embed:e2 -> end
        let starts = flat
            .edges
            .iter()
            .filter(|e| e.source_node_id == "start")
            .map(|e| e.target_node_id.clone())
            .collect::<Vec<_>>();
        assert_eq!(starts, vec!["embed:s2".to_string()]);

        let ends = flat
            .edges
            .iter()
            .filter(|e| e.target_node_id == "end")
            .map(|e| e.source_node_id.clone())
            .collect::<Vec<_>>();
        assert_eq!(ends, vec!["embed:e2".to_string()]);

        assert_eq!(flat.start_node_id.as_deref(), Some("start"));
        assert_eq!(flat.end_node_ids, vec!["end".to_string()]);
    }

    #[test]
    fn flatten_keeps_plain_graph_unchanged() {
        let g = graph(
            vec![node("start", "START"), node("end", "END")],
            vec![edge("start", "end")],
            Some("start"),
            vec!["end"],
        );
        let flat = flatten_graph(&g);
        assert_eq!(flat.nodes.len(), 2);
        assert_eq!(flat.edges.len(), 1);
        assert_eq!(flat.start_node_id, g.start_node_id);
        assert_eq!(flat.end_node_ids, g.end_node_ids);
    }

    #[test]
    fn flatten_expands_nested_embeds_recursively() {
        let inner = graph(
            vec![node("s3", "START"), node("e3", "END")],
            vec![edge("s3", "e3")],
            Some("s3"),
            vec!["e3"],
        );
        let mid = graph(
            vec![
                node("s2", "START"),
                embed_node("embed2", &inner),
                node("e2", "END"),
            ],
            vec![edge("s2", "embed2"), edge("embed2", "e2")],
            Some("s2"),
            vec!["e2"],
        );
        let g = graph(
            vec![
                node("start", "START"),
                embed_node("embed1", &mid),
                node("end", "END"),
            ],
            vec![edge("start", "embed1"), edge("embed1", "end")],
            Some("start"),
            vec!["end"],
        );

        let flat = flatten_graph(&g);
        let ids: HashSet<String> = flat.nodes.iter().map(|n| n.id.clone()).collect();
        assert!(ids.contains("embed1:s2"));
        assert!(ids.contains("embed1:embed2:s3"));
        assert!(ids.contains("embed1:embed2:e3"));
        assert!(!ids.contains("embed1:embed2"), "nested embed expanded away");
        assert!(!ids.contains("embed2"), "nested embed expanded away");

        // The nested START/END are converted too.
        let type_of = |id: &str| -> String {
            flat.nodes
                .iter()
                .find(|n| n.id == id)
                .map(|n| n.node_type.clone())
                .unwrap_or_default()
        };
        assert_eq!(type_of("embed1:s2"), "EMBED_START");
        assert_eq!(type_of("embed1:embed2:s3"), "EMBED_START");
        assert_eq!(type_of("embed1:embed2:e3"), "EMBED_END");

        let analysis = analyze_graph(&flat);
        assert!(!analysis.cycle_detection.has_cycle);
    }

    #[test]
    fn preprocess_validates_embeds_recursively() {
        let inner = graph(
            vec![node("s3", "START"), node("e3", "END")],
            vec![edge("s3", "e3")],
            Some("s3"),
            vec!["e3"],
        );
        let mid = graph(
            vec![
                node("s2", "START"),
                embed_node("embed2", &inner),
                node("e2", "END"),
            ],
            vec![edge("s2", "embed2"), edge("embed2", "e2")],
            Some("s2"),
            vec!["e2"],
        );
        let g = graph(
            vec![
                node("start", "START"),
                embed_node("embed1", &mid),
                node("end", "END"),
            ],
            vec![edge("start", "embed1"), edge("embed1", "end")],
            Some("start"),
            vec!["end"],
        );

        let pre = preprocess_graph(g);
        assert!(
            pre.is_valid(),
            "valid graph with nested embeds: {:?}",
            pre.validation_errors
        );
        assert_eq!(pre.embeds.len(), 1);
        assert_eq!(pre.embeds[0].nested_embeds.len(), 1);

        // The preprocessed graph is the flattened execution graph.
        assert!(pre.graph.nodes.iter().all(|n| n.node_type != "EMBED_GRAPH"));
        let type_of = |id: &str| -> String {
            pre.graph
                .nodes
                .iter()
                .find(|n| n.id == id)
                .map(|n| n.node_type.clone())
                .unwrap_or_default()
        };
        assert_eq!(type_of("embed1:embed2:s3"), "EMBED_START");
        assert!(!pre.analysis.cycle_detection.has_cycle);
    }

    #[test]
    fn preprocess_reports_invalid_embed() {
        // The embedded graph has an LLM node without a profile.
        let bad_sub = graph(
            vec![node("s2", "START"), node("llm", "LLM"), node("e2", "END")],
            vec![edge("s2", "llm"), edge("llm", "e2")],
            Some("s2"),
            vec!["e2"],
        );
        let g = graph(
            vec![
                node("start", "START"),
                embed_node("embed", &bad_sub),
                node("end", "END"),
            ],
            vec![edge("start", "embed"), edge("embed", "end")],
            Some("start"),
            vec!["end"],
        );

        let pre = preprocess_graph(g);
        assert!(
            !pre.is_valid(),
            "invalid embedded workflow must block execution"
        );
        assert_eq!(pre.embeds.len(), 1);
        assert!(
            pre.embeds[0]
                .validation_errors
                .iter()
                .any(|e| e.message.contains("profile_id")),
            "embed validation errors must be collected: {:?}",
            pre.embeds[0].validation_errors
        );
        assert!(
            pre.validation_errors
                .iter()
                .any(|e| e.message.contains("profile_id")),
            "nested embed errors must propagate to the top report: {:?}",
            pre.validation_errors
        );
    }

    #[test]
    fn preprocess_rejects_embed_constraint_violations() {
        let plain_sub = graph(
            vec![node("s2", "START"), node("e2", "END")],
            vec![edge("s2", "e2")],
            Some("s2"),
            vec!["e2"],
        );

        // The graph_definition carries `variables`/`triggers` metadata
        // alongside the graph structure: both must be rejected.
        let mut definition = serde_json::to_value(&plain_sub).unwrap();
        if let Value::Object(map) = &mut definition {
            map.insert("variables".to_string(), serde_json::json!([{"name": "x"}]));
            map.insert(
                "triggers".to_string(),
                serde_json::json!([{"trigger_id": "t1"}]),
            );
        }
        let mut embed = embed_node("embed", &plain_sub);
        embed.inner["graph_definition"] = definition;

        let g = graph(
            vec![node("start", "START"), embed, node("end", "END")],
            vec![edge("start", "embed"), edge("embed", "end")],
            Some("start"),
            vec!["end"],
        );
        let pre = preprocess_graph(g);
        assert!(
            !pre.is_valid(),
            "constraint violations must block execution"
        );
        assert!(
            pre.validation_errors
                .iter()
                .any(|e| e.message.contains("defines variables")),
            "variables rule must be reported: {:?}",
            pre.validation_errors
        );
        assert!(
            pre.validation_errors
                .iter()
                .any(|e| e.message.contains("defines triggers")),
            "triggers rule must be reported: {:?}",
            pre.validation_errors
        );

        // An embedded workflow containing a VARIABLE node is rejected too.
        let with_variable_node = graph(
            vec![
                node("s2", "START"),
                node("v", "VARIABLE"),
                node("e2", "END"),
            ],
            vec![edge("s2", "v"), edge("v", "e2")],
            Some("s2"),
            vec!["e2"],
        );
        let g2 = graph(
            vec![
                node("start", "START"),
                embed_node("embed", &with_variable_node),
                node("end", "END"),
            ],
            vec![edge("start", "embed"), edge("embed", "end")],
            Some("start"),
            vec!["end"],
        );
        let pre2 = preprocess_graph(g2);
        assert!(!pre2.is_valid(), "VARIABLE nodes in embed must be rejected");
        assert!(
            pre2.validation_errors
                .iter()
                .any(|e| e.message.contains("VARIABLE nodes")),
            "VARIABLE rule must be reported: {:?}",
            pre2.validation_errors
        );
    }

    #[test]
    fn deep_embed_recursion_is_capped() {
        let mut sub = graph(
            vec![node("s2", "START"), node("e2", "END")],
            vec![edge("s2", "e2")],
            Some("s2"),
            vec!["e2"],
        );
        for _ in 0..(MAX_EMBED_DEPTH + 2) {
            let inner = std::mem::replace(&mut sub, graph(vec![], vec![], None, vec![]));
            sub = graph(
                vec![
                    node("sx", "START"),
                    WorkflowNode {
                        id: "embed".to_string(),
                        name: None,
                        node_type: "EMBED_GRAPH".to_string(),
                        inner: serde_json::json!({ "graph_definition": inner }),
                    },
                    node("ex", "END"),
                ],
                vec![edge("sx", "embed"), edge("embed", "ex")],
                Some("sx"),
                vec!["ex"],
            );
        }
        let pre = preprocess_graph(sub);
        // Depth cap must stop recursion without hanging; validation of the
        // outermost graph still completes.
        let mut depth = 0;
        let mut current: &[EmbedSubgraph] = &pre.embeds;
        while !current.is_empty() {
            depth += 1;
            current = &current[0].nested_embeds;
        }
        assert!(
            depth <= MAX_EMBED_DEPTH,
            "embed recursion must be capped, got depth {}",
            depth
        );
    }

    #[test]
    fn free_cycle_emits_warning_but_stays_valid() {
        let g = graph(
            vec![
                node("start", "START"),
                node("a", "VARIABLE"),
                node("b", "VARIABLE"),
            ],
            vec![edge("start", "a"), edge("a", "b"), edge("b", "a")],
            Some("start"),
            vec![],
        );
        let pre = preprocess_graph(g);
        assert!(pre.is_valid(), "cycle warnings must not reject the graph");
        assert!(
            pre.warnings.iter().any(|w| w.contains("Free cycle")
                && w.contains("revisit budget")
                && w.contains("a")
                && w.contains("b")),
            "expected a free cycle warning, got: {:?}",
            pre.warnings
        );
    }

    #[test]
    fn conditional_only_cycle_exit_points_at_conditions() {
        let conditional_edge = |id: &str, source: &str, target: &str| WorkflowEdge {
            id: id.to_string(),
            source_node_id: source.to_string(),
            target_node_id: target.to_string(),
            r#type: EdgeType::Conditional,
            condition: Some("eq(done,true)".to_string()),
            label: None,
            description: None,
            error_route: None,
        };
        let g = graph(
            vec![
                node("start", "START"),
                node("a", "VARIABLE"),
                node("b", "VARIABLE"),
                node("end", "END"),
            ],
            vec![
                edge("start", "a"),
                edge("a", "b"),
                edge("b", "a"),
                conditional_edge("exit", "b", "end"),
            ],
            Some("start"),
            vec!["end"],
        );
        let pre = preprocess_graph(g);
        assert!(pre.is_valid(), "exit hints must not reject the graph");
        assert!(
            pre.warnings
                .iter()
                .any(|w| w.contains("verify the exit conditions")),
            "expected a conditional-exit hint, got: {:?}",
            pre.warnings
        );
    }

    #[test]
    fn unconditional_cycle_exit_emits_no_exit_hint() {
        let g = graph(
            vec![
                node("start", "START"),
                node("a", "VARIABLE"),
                node("b", "VARIABLE"),
                node("end", "END"),
            ],
            vec![
                edge("start", "a"),
                edge("a", "b"),
                edge("b", "a"),
                edge("b", "end"),
            ],
            Some("start"),
            vec!["end"],
        );
        let pre = preprocess_graph(g);
        assert!(
            pre.warnings.iter().any(|w| w.contains("Free cycle")),
            "expected the base free cycle warning, got: {:?}",
            pre.warnings
        );
        assert!(
            pre.warnings
                .iter()
                .all(|w| !w.contains("verify the exit conditions")),
            "unconditional exit must not hint at conditions, got: {:?}",
            pre.warnings
        );
    }

    #[test]
    fn degenerate_loop_warns_but_stays_valid() {
        let loop_node = |id: &str, node_type: &str| WorkflowNode {
            id: id.to_string(),
            name: Some(id.to_string()),
            node_type: node_type.to_string(),
            inner: serde_json::json!({"loop_id": "l1"}),
        };
        let g = graph(
            vec![
                node("start", "START"),
                loop_node("ls", "LOOP_START"),
                loop_node("le", "LOOP_END"),
                node("end", "END"),
            ],
            vec![
                edge("start", "ls"),
                edge("ls", "le"),
                edge("le", "ls"),
                edge("le", "end"),
            ],
            Some("start"),
            vec!["end"],
        );
        let pre = preprocess_graph(g);
        assert!(pre.is_valid(), "degenerate loops warn, never reject");
        assert!(
            pre.warnings.iter().any(|w| w.contains("no business nodes")),
            "expected a degenerate loop warning, got: {:?}",
            pre.warnings
        );
    }

    #[test]
    fn non_integer_number_iterable_warns_but_stays_valid() {
        let loop_start = |iterable: serde_json::Value| WorkflowNode {
            id: "ls".to_string(),
            name: Some("ls".to_string()),
            node_type: "LOOP_START".to_string(),
            inner: serde_json::json!({
                "loop_id": "l1",
                "data_source": {"iterable": iterable, "variable_name": "x"},
            }),
        };
        let build = |iterable: serde_json::Value| {
            graph(
                vec![
                    node("start", "START"),
                    loop_start(iterable),
                    node("end", "END"),
                ],
                vec![edge("start", "ls"), edge("ls", "end")],
                Some("start"),
                vec!["end"],
            )
        };
        for raw in [serde_json::json!(-2), serde_json::json!(2.5)] {
            let pre = preprocess_graph(build(raw.clone()));
            assert!(pre.is_valid(), "iterable warnings never reject");
            assert!(
                pre.warnings
                    .iter()
                    .any(|w| w.contains("non-integer number iterable")),
                "expected a truncation warning for {raw}, got: {:?}",
                pre.warnings
            );
        }
        let clean = preprocess_graph(build(serde_json::json!(3)));
        assert!(
            clean
                .warnings
                .iter()
                .all(|w| !w.contains("non-integer number iterable")),
            "clean integer iterable must not warn, got: {:?}",
            clean.warnings
        );
    }

    #[test]
    fn invalid_inline_definition_is_not_masked_by_embed_id() {
        let sub = graph(
            vec![node("s2", "START"), node("e2", "END")],
            vec![edge("s2", "e2")],
            Some("s2"),
            vec!["e2"],
        );
        crate::registry::register_graph("embed-mask-target", sub);
        let bad_node = WorkflowNode {
            id: "embed".to_string(),
            name: Some("embed".to_string()),
            node_type: "EMBED_GRAPH".to_string(),
            inner: serde_json::json!({
                "graph_definition": {"nodes": "not-a-graph"},
                "embed_id": "embed-mask-target",
            }),
        };
        assert!(
            extract_embed_graph(&bad_node).is_err(),
            "invalid inline must not fall back to embed_id"
        );
        let g = graph(
            vec![node("start", "START"), bad_node, node("end", "END")],
            vec![edge("start", "embed"), edge("embed", "end")],
            Some("start"),
            vec!["end"],
        );
        let pre = preprocess_graph(g);
        assert!(!pre.is_valid(), "invalid inline must block execution");
    }

    #[test]
    fn embed_depth_overflow_is_rejected() {
        let mut sub = graph(
            vec![node("s2", "START"), node("e2", "END")],
            vec![edge("s2", "e2")],
            Some("s2"),
            vec!["e2"],
        );
        for _ in 0..(MAX_EMBED_DEPTH + 1) {
            let inner = std::mem::replace(&mut sub, graph(vec![], vec![], None, vec![]));
            sub = graph(
                vec![
                    node("sx", "START"),
                    WorkflowNode {
                        id: "embed".to_string(),
                        name: None,
                        node_type: "EMBED_GRAPH".to_string(),
                        inner: serde_json::json!({ "graph_definition": inner }),
                    },
                    node("ex", "END"),
                ],
                vec![edge("sx", "embed"), edge("embed", "ex")],
                Some("sx"),
                vec!["ex"],
            );
        }
        let pre = preprocess_graph(sub);
        assert!(!pre.is_valid(), "depth overflow must block execution");
        assert!(
            pre.validation_errors
                .iter()
                .any(|e| e.message.contains("maximum embed depth")),
            "overflow must be reported: {:?}",
            pre.validation_errors
        );
    }

    #[test]
    fn empty_embed_is_rejected() {
        let empty = graph(vec![], vec![], None, vec![]);
        let g = graph(
            vec![
                node("start", "START"),
                embed_node("embed", &empty),
                node("end", "END"),
            ],
            vec![edge("start", "embed"), edge("embed", "end")],
            Some("start"),
            vec!["end"],
        );
        let pre = preprocess_graph(g);
        assert!(!pre.is_valid(), "empty embed must block execution");
        assert!(
            pre.validation_errors
                .iter()
                .any(|e| e.message.contains("empty")),
            "empty embed must be reported: {:?}",
            pre.validation_errors
        );
    }

    #[test]
    fn legal_loop_emits_no_cycle_warning() {
        let g = graph(
            vec![
                node("start", "START"),
                node("ls", "LOOP_START"),
                node("body", "VARIABLE"),
                node("le", "LOOP_END"),
                node("end", "END"),
            ],
            vec![
                edge("start", "ls"),
                edge("ls", "body"),
                edge("body", "le"),
                edge("le", "ls"),
                edge("le", "end"),
            ],
            Some("start"),
            vec!["end"],
        );
        let pre = preprocess_graph(g);
        assert!(
            pre.warnings.is_empty(),
            "legal loop must not warn, got: {:?}",
            pre.warnings
        );
    }

    #[test]
    fn duplicate_fork_path_ids_emit_warning_but_stay_valid() {
        // Both definitions are valid standalone workflows on their own (every
        // FORK is paired with a JOIN and points at an existing branch entry),
        // yet they reuse the same fork `path_id`. Each definition validates
        // independently, so the collision is only detectable — and only
        // reported — on the flattened execution graph.
        let fork = |id: &str, child: &str| WorkflowNode {
            id: id.to_string(),
            name: Some(id.to_string()),
            node_type: "FORK".to_string(),
            inner: serde_json::json!({"fork_paths": [{"path_id": "p1", "child_node_id": child}]}),
        };
        let join = |id: &str| WorkflowNode {
            id: id.to_string(),
            name: Some(id.to_string()),
            node_type: "JOIN".to_string(),
            inner: serde_json::json!({"fork_path_ids": ["p1"]}),
        };
        let sub = graph(
            vec![
                node("s2", "START"),
                fork("f2", "b2"),
                node("b2", "TOOL"),
                join("j2"),
                node("e2", "END"),
            ],
            vec![
                edge("s2", "f2"),
                edge("f2", "b2"),
                edge("b2", "j2"),
                edge("j2", "e2"),
            ],
            Some("s2"),
            vec!["e2"],
        );
        // Guard the fixture itself: the embedded definition must be a valid
        // standalone workflow, otherwise the collision warning below would be
        // masked by real validation errors.
        assert!(
            GraphValidator::validate(sub.clone()).is_ok(),
            "the embedded definition must be valid on its own: {:?}",
            GraphValidator::validate(sub.clone()).err()
        );
        let g = graph(
            vec![
                node("start", "START"),
                fork("f1", "embed"),
                embed_node("embed", &sub),
                join("j1"),
                node("end", "END"),
            ],
            vec![
                edge("start", "f1"),
                edge("f1", "embed"),
                edge("embed", "j1"),
                edge("j1", "end"),
            ],
            Some("start"),
            vec!["end"],
        );
        let pre = preprocess_graph(g);
        assert!(
            pre.is_valid(),
            "path collision is a warning, not a rejection: {:?}",
            pre.validation_errors
        );
        assert!(
            pre.warnings.iter().any(|w| w.contains("p1")),
            "expected a fork path collision warning, got: {:?}",
            pre.warnings
        );
    }
}
