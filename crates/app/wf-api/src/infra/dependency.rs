//! Reverse dependency index and update impact reporting.
//!
//! The index scans stored workflows (and agent templates) for references to
//! shared resources. It backs update-time impact checks and one-click
//! audits. Delete protection in `reference.rs` stays unchanged; this module
//! extends coverage to profiles, sub-workflows and triggers.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use wf_core::registry::Registry;
use wf_storage::adapter::base::BaseStorageAdapter;
use wf_types::events::{BaseEvent, EventType};

use crate::definition::draft::DefinitionKind;
use crate::infra::context::ApiContext;

/// Resource kinds tracked by the reverse index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyKind {
    Tool,
    Script,
    Profile,
    SubWorkflow,
    Trigger,
    Node,
}

impl DependencyKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            DependencyKind::Tool => "tool",
            DependencyKind::Script => "script",
            DependencyKind::Profile => "profile",
            DependencyKind::SubWorkflow => "sub_workflow",
            DependencyKind::Trigger => "trigger",
            DependencyKind::Node => "node",
        }
    }
}

/// One dependent location referencing a shared resource.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct DependentEntry {
    /// Dependent container kind: `workflow`, `agent_template` or
    /// `trigger_target`. Consumers route on this instead of parsing the
    /// `workflow_id` prefix.
    pub dependent_kind: String,
    pub workflow_id: String,
    pub workflow_name: String,
    /// `(workflow-level)` for workflow-level tool lists,
    /// `(agent-template)` for agent template references,
    /// `(trigger-target)` for trigger creation targets, otherwise node id.
    pub node_id: String,
    pub field: String,
}

pub(crate) const DEPENDENT_KIND_WORKFLOW: &str = "workflow";
pub(crate) const DEPENDENT_KIND_AGENT_TEMPLATE: &str = "agent_template";
pub(crate) const DEPENDENT_KIND_TRIGGER_TARGET: &str = "trigger_target";

/// One edge indexed from a dependent document to a referenced resource.
#[derive(Debug, Clone)]
struct IndexedEdge {
    kind: DependencyKind,
    resource_ref: String,
    entry: DependentEntry,
}

/// Process-local materialized reverse dependency index.
///
/// `docs` owns each dependent document's outgoing edges so a definition write
/// can replace one document's edges without touching the others; `reverse`
/// projects those edges by `(resource kind, raw reference id)`. The index is
/// a rebuildable cache: when it is not ready the caller falls back to a full
/// scan.
#[derive(Default)]
pub(crate) struct DependencyIndex {
    ready: bool,
    docs: HashMap<String, Vec<IndexedEdge>>,
    reverse: HashMap<(DependencyKind, String), Vec<DependentEntry>>,
}

impl DependencyIndex {
    fn replace_doc(&mut self, doc_key: &str, edges: Vec<IndexedEdge>) {
        if let Some(old) = self.docs.remove(doc_key) {
            let mut empty_keys = Vec::new();
            for edge in old {
                let key = (edge.kind, edge.resource_ref);
                if let Some(list) = self.reverse.get_mut(&key) {
                    if let Some(pos) = list.iter().position(|entry| *entry == edge.entry) {
                        list.remove(pos);
                    }
                    if list.is_empty() {
                        empty_keys.push(key);
                    }
                }
            }
            for key in empty_keys {
                if self.reverse.get(&key).is_some_and(Vec::is_empty) {
                    self.reverse.remove(&key);
                }
            }
        }
        for edge in &edges {
            self.reverse
                .entry((edge.kind, edge.resource_ref.clone()))
                .or_default()
                .push(edge.entry.clone());
        }
        if !edges.is_empty() {
            self.docs.insert(doc_key.to_string(), edges);
        }
    }

    fn remove_doc(&mut self, doc_key: &str) {
        self.replace_doc(doc_key, Vec::new());
    }

    fn lookup(&self, kind: DependencyKind, candidates: &[String]) -> Vec<DependentEntry> {
        let mut out = Vec::new();
        for candidate in candidates {
            if let Some(list) = self.reverse.get(&(kind, candidate.clone())) {
                out.extend(list.iter().cloned());
            }
        }
        if kind == DependencyKind::Tool {
            // Mirror the scan: a workflow-level tool hit suppresses node hits
            // for the same workflow.
            let workflow_hits: HashSet<String> = out
                .iter()
                .filter(|entry| entry.node_id == "(workflow-level)")
                .map(|entry| entry.workflow_id.clone())
                .collect();
            if !workflow_hits.is_empty() {
                out.retain(|entry| {
                    entry.node_id == "(workflow-level)"
                        || !workflow_hits.contains(entry.workflow_id.as_str())
                });
            }
        }
        if kind == DependencyKind::SubWorkflow {
            // A trigger target prefers its workflow target over its agent
            // target when both match, matching the scan's if/else order.
            let workflow_targets: HashSet<String> = out
                .iter()
                .filter(|entry| entry.field == "producer.spec.target.workflow_id")
                .map(|entry| entry.workflow_id.clone())
                .collect();
            if !workflow_targets.is_empty() {
                out.retain(|entry| {
                    !(entry.node_id == "(trigger-target)"
                        && entry.field == "producer.spec.target.agent_id"
                        && workflow_targets.contains(entry.workflow_id.as_str()))
                });
            }
        }
        out.sort_by(|a, b| {
            a.workflow_id
                .cmp(&b.workflow_id)
                .then(a.node_id.cmp(&b.node_id))
                .then(a.field.cmp(&b.field))
        });
        out.dedup_by(|a, b| {
            a.workflow_id == b.workflow_id && a.node_id == b.node_id && a.field == b.field
        });
        out
    }
}

fn normalize_edges(edges: Vec<IndexedEdge>) -> Vec<IndexedEdge> {
    let mut seen = HashSet::new();
    edges
        .into_iter()
        .filter(|edge| {
            !edge.resource_ref.trim().is_empty()
                && seen.insert((
                    edge.kind,
                    edge.resource_ref.clone(),
                    edge.entry.workflow_id.clone(),
                    edge.entry.node_id.clone(),
                    edge.entry.field.clone(),
                ))
        })
        .collect()
}

fn indexed_edge(
    kind: DependencyKind,
    resource_ref: &str,
    dependent_kind: &str,
    workflow_id: String,
    workflow_name: &str,
    node_id: String,
    field: String,
) -> IndexedEdge {
    IndexedEdge {
        kind,
        resource_ref: resource_ref.to_string(),
        entry: DependentEntry {
            dependent_kind: dependent_kind.to_string(),
            workflow_id,
            workflow_name: workflow_name.to_string(),
            node_id,
            field,
        },
    }
}

fn extract_workflow_edges(workflow: &wf_types::WorkflowDefinition) -> Vec<IndexedEdge> {
    let mut edges = Vec::new();
    let mut push = |kind: DependencyKind,
                    resource_ref: &str,
                    node_id: String,
                    field: String| {
        edges.push(indexed_edge(
            kind,
            resource_ref,
            DEPENDENT_KIND_WORKFLOW,
            workflow.id.to_string(),
            &workflow.name,
            node_id,
            field,
        ));
    };
    if let Some(tools) = workflow.available_tools.as_ref() {
        let empty: &[String] = &[];
        let lists: [(&str, &[String]); 4] = [
            ("available", tools.available.as_slice()),
            ("initial", tools.initial.as_deref().unwrap_or(empty)),
            (
                "discoverable",
                tools.discoverable.as_deref().unwrap_or(empty),
            ),
            ("hidden", tools.hidden.as_deref().unwrap_or(empty)),
        ];
        let mut first_list: HashMap<&str, &str> = HashMap::new();
        for (key, names) in lists {
            for name in names {
                if !name.trim().is_empty() {
                    first_list.entry(name.as_str()).or_insert(key);
                }
            }
        }
        for (name, key) in first_list {
            push(
                DependencyKind::Tool,
                name,
                "(workflow-level)".to_string(),
                format!("workflow.{}.available_tools.{}", workflow.id, key),
            );
        }
    }
    for node in &workflow.nodes {
        use wf_types::node::NodeReferenceKind;
        for reference in &node.references {
            let raw = reference.id();
            let field = match reference.kind() {
                NodeReferenceKind::SubWorkflow => {
                    push(
                        DependencyKind::SubWorkflow,
                        raw,
                        node.id.clone(),
                        format!("nodes.{}.references.sub_workflow", node.id),
                    );
                    None
                }
                NodeReferenceKind::TriggeredWorkflow => {
                    push(
                        DependencyKind::SubWorkflow,
                        raw,
                        node.id.clone(),
                        format!("nodes.{}.references.triggered_workflow", node.id),
                    );
                    push(
                        DependencyKind::Trigger,
                        raw,
                        node.id.clone(),
                        format!("nodes.{}.references.triggered_workflow", node.id),
                    );
                    None
                }
                NodeReferenceKind::TriggerTemplate => Some((DependencyKind::Trigger, "trigger_template")),
                NodeReferenceKind::NodeTemplate => Some((DependencyKind::Node, "node_template")),
            };
            if let Some((kind, field)) = field {
                push(
                    kind,
                    raw,
                    node.id.clone(),
                    format!("nodes.{}.references.{}", node.id, field),
                );
            }
        }
        let Some(config) = node.config.as_ref() else {
            continue;
        };
        let node_field = |key: &str| format!("nodes.{}.config.{}", node.id, key);
        if let Some(profile) = config_string(config, "profile_id") {
            push(
                DependencyKind::Profile,
                &profile,
                node.id.clone(),
                node_field("profile_id"),
            );
        }
        if let Some(profile) = config
            .get("decision_policy")
            .and_then(|policy| policy.get("decision_profile_id"))
            .and_then(|v| v.as_str())
        {
            push(
                DependencyKind::Profile,
                profile,
                node.id.clone(),
                node_field("decision_policy.decision_profile_id"),
            );
        }
        for name in config_string_array(config, "tool_ids") {
            push(
                DependencyKind::Tool,
                &name,
                node.id.clone(),
                node_field("tool_ids"),
            );
        }
        for key in ["tool_id", "tool_name"] {
            if let Some(name) = config_string(config, key) {
                push(DependencyKind::Tool, &name, node.id.clone(), node_field(key));
            }
        }
        if let Some(name) = config_string(config, "script_name") {
            push(
                DependencyKind::Script,
                &name,
                node.id.clone(),
                node_field("script_name"),
            );
        }
        if let Some(inline) = inline_agent_config(node) {
            if let Some(profile) = config_string(inline, "profile_id") {
                push(
                    DependencyKind::Profile,
                    &profile,
                    node.id.clone(),
                    format!("nodes.{}.config.inline_definition.config.profile_id", node.id),
                );
            }
            if let Some(profile) = inline
                .get("decision_policy")
                .and_then(|policy| policy.get("decision_profile_id"))
                .and_then(|v| v.as_str())
            {
                push(
                    DependencyKind::Profile,
                    profile,
                    node.id.clone(),
                    format!(
                        "nodes.{}.config.inline_definition.config.decision_policy.decision_profile_id",
                        node.id
                    ),
                );
            }
            if let Some(tools) = inline.get("available_tools") {
                for list_key in ["available", "initial", "discoverable", "hidden"] {
                    if let Some(arr) = tools.get(list_key).and_then(|v| v.as_array()) {
                        for entry in arr {
                            if let Some(name) = entry.as_str() {
                                push(
                                    DependencyKind::Tool,
                                    name,
                                    node.id.clone(),
                                    format!(
                                        "nodes.{}.config.inline_definition.config.available_tools.{}",
                                        node.id, list_key
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    normalize_edges(edges)
}

fn extract_agent_edges(
    template_id: &str,
    template_name: &str,
    definition: &wf_types::agent::AgentDefinition,
) -> Vec<IndexedEdge> {
    let Some(config) = definition.config.as_ref() else {
        return Vec::new();
    };
    let mut edges = Vec::new();
    let mut push = |kind: DependencyKind, raw: &str| {
        edges.push(indexed_edge(
            kind,
            raw,
            DEPENDENT_KIND_AGENT_TEMPLATE,
            format!("agent:{}", template_id),
            template_name,
            "(agent-template)".to_string(),
            format!("agent.{}.config", template_id),
        ));
    };
    if let Some(profile) = config_string_value(config.profile_id.as_deref()) {
        push(DependencyKind::Profile, profile);
    }
    if let Some(profile) = config_string_value(
        config
            .decision_policy
            .as_ref()
            .and_then(|policy| policy.decision_profile_id.as_deref()),
    ) {
        push(DependencyKind::Profile, profile);
    }
    if let Some(tools) = config.available_tools.as_ref() {
        let empty: &[String] = &[];
        let lists: [&[String]; 4] = [
            tools.available.as_slice(),
            tools.initial.as_deref().unwrap_or(empty),
            tools.discoverable.as_deref().unwrap_or(empty),
            tools.hidden.as_deref().unwrap_or(empty),
        ];
        for names in lists {
            for name in names {
                push(DependencyKind::Tool, name);
            }
        }
    }
    normalize_edges(edges)
}

fn config_string_value(value: Option<&str>) -> Option<&str> {
    value.filter(|s| !s.trim().is_empty())
}

fn extract_trigger_edges(trigger: &wf_types::TriggerTemplateStorageMetadata) -> Vec<IndexedEdge> {
    let Some(producer) = trigger.producer.as_ref() else {
        return Vec::new();
    };
    let wf_types::trigger::TriggerTarget::Create {
        workflow_id,
        agent_id,
        ..
    } = producer.target()
    else {
        return Vec::new();
    };
    let mut edges = Vec::new();
    if let Some(workflow_id) = workflow_id.as_deref().filter(|s| !s.trim().is_empty()) {
        edges.push(indexed_edge(
            DependencyKind::SubWorkflow,
            workflow_id,
            DEPENDENT_KIND_TRIGGER_TARGET,
            format!("trigger:{}", trigger.id),
            &trigger.name,
            "(trigger-target)".to_string(),
            "producer.spec.target.workflow_id".to_string(),
        ));
    }
    if let Some(agent_id) = agent_id.as_deref().filter(|s| !s.trim().is_empty()) {
        edges.push(indexed_edge(
            DependencyKind::SubWorkflow,
            agent_id,
            DEPENDENT_KIND_TRIGGER_TARGET,
            format!("trigger:{}", trigger.id),
            &trigger.name,
            "(trigger-target)".to_string(),
            "producer.spec.target.agent_id".to_string(),
        ));
    }
    normalize_edges(edges)
}

async fn build_dependency_index(ctx: &ApiContext) -> crate::ApiResult<DependencyIndex> {
    let mut index = DependencyIndex::default();
    let workflows = ctx.storage.workflow.list(None).await?;
    for workflow in &workflows {
        let doc_key = format!("workflow:{}", workflow.id);
        index.replace_doc(&doc_key, extract_workflow_edges(workflow));
    }
    for agent_id in ctx.registries.agent_templates().list() {
        if let Some(template) = ctx.registries.agent_templates().get(&agent_id) {
            let doc_key = format!("agent:{}", template.id);
            index.replace_doc(
                &doc_key,
                extract_agent_edges(
                    &template.id.to_string(),
                    &template.name,
                    &template.definition,
                ),
            );
        }
    }
    let triggers = ctx.storage.trigger_template.list(None).await?;
    for trigger in &triggers {
        let doc_key = format!("trigger:{}", trigger.id);
        index.replace_doc(&doc_key, extract_trigger_edges(trigger));
    }
    index.ready = true;
    Ok(index)
}

async fn ensure_index_ready(ctx: &ApiContext) -> bool {
    if ctx.dependency_index.read().await.ready {
        return true;
    }
    let _guard = ctx.dependency_index_build.lock().await;
    if ctx.dependency_index.read().await.ready {
        return true;
    }
    match build_dependency_index(ctx).await {
        Ok(index) => {
            *ctx.dependency_index.write().await = index;
            true
        }
        Err(err) => {
            tracing::warn!(
                target: "wf_api",
                %err,
                "dependency index build failed; falling back to scan"
            );
            false
        }
    }
}

/// Refresh the indexed outgoing edges of one dependent definition after its
/// persisted write succeeded. No-op while the index is not materialized: the
/// next build reads the storage snapshot fresh.
pub(crate) async fn refresh_dependent_index(ctx: &ApiContext, kind: DefinitionKind, id: &str) {
    let doc_key = match kind {
        DefinitionKind::Workflow => format!("workflow:{id}"),
        DefinitionKind::Agent => format!("agent:{id}"),
        DefinitionKind::Trigger => format!("trigger:{id}"),
        DefinitionKind::Node => return,
    };
    let edges = match kind {
        DefinitionKind::Workflow => match ctx.storage.workflow.load(id).await {
            Ok(Some(workflow)) => extract_workflow_edges(&workflow),
            Ok(None) => Vec::new(),
            Err(err) => {
                tracing::warn!(target: "wf_api", kind = %kind.as_str(), id, %err, "dependency index refresh failed; invalidating index");
                ctx.dependency_index.write().await.ready = false;
                return;
            }
        },
        DefinitionKind::Agent => match ctx.registries.agent_templates().get(id) {
            Some(template) => extract_agent_edges(
                &template.id.to_string(),
                &template.name,
                &template.definition,
            ),
            None => Vec::new(),
        },
        DefinitionKind::Trigger => match ctx.storage.trigger_template.load(id).await {
            Ok(Some(trigger)) => extract_trigger_edges(&trigger),
            Ok(None) => Vec::new(),
            Err(err) => {
                tracing::warn!(target: "wf_api", kind = %kind.as_str(), id, %err, "dependency index refresh failed; invalidating index");
                ctx.dependency_index.write().await.ready = false;
                return;
            }
        },
        DefinitionKind::Node => unreachable!(),
    };
    let mut index = ctx.dependency_index.write().await;
    if index.ready {
        index.replace_doc(&doc_key, edges);
    }
}

/// Remove one dependent definition's node from the reverse index after it
/// was deleted.
pub(crate) async fn remove_dependent_index(ctx: &ApiContext, kind: DefinitionKind, id: &str) {
    let doc_key = match kind {
        DefinitionKind::Workflow => format!("workflow:{id}"),
        DefinitionKind::Agent => format!("agent:{id}"),
        DefinitionKind::Trigger => format!("trigger:{id}"),
        DefinitionKind::Node => return,
    };
    let mut index = ctx.dependency_index.write().await;
    if index.ready {
        index.remove_doc(&doc_key);
    }
}

/// Revalidation outcome for one dependent workflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpactLevel {
    Pass,
    Warning,
    Error,
}

/// Per-dependent revalidation result.
#[derive(Debug, Clone, Serialize)]
pub struct DependentImpact {
    pub dependent_kind: String,
    pub workflow_id: String,
    pub workflow_name: String,
    pub node_id: String,
    pub field: String,
    pub level: ImpactLevel,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

/// Impact report for updating a shared resource.
#[derive(Debug, Clone, Serialize)]
pub struct UpdateImpactReport {
    pub resource_kind: DependencyKind,
    pub resource_id: String,
    pub dependents: Vec<DependentImpact>,
    pub error_count: usize,
    pub warning_count: usize,
    pub pass_count: usize,
}

impl UpdateImpactReport {
    pub fn has_errors(&self) -> bool {
        self.error_count > 0
    }
}

fn config_string(config: &serde_json::Value, key: &str) -> Option<String> {
    config
        .get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
}

fn config_string_array(config: &serde_json::Value, key: &str) -> Vec<String> {
    config
        .get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

fn inline_agent_config(node: &wf_types::node::BaseStaticNode) -> Option<&serde_json::Value> {
    node.config
        .as_ref()?
        .get("inline_definition")?
        .get("config")
}

fn node_matches(
    node: &wf_types::node::BaseStaticNode,
    kind: DependencyKind,
    id: &str,
) -> Vec<(String, String)> {
    let mut hits = Vec::new();
    // Typed references are stated beside the config, so they match even
    // on a config-less node.
    {
        use wf_types::node::NodeReferenceKind;
        let reference_field = |field: &str| format!("nodes.{}.references.{}", node.id, field);
        let mut typed_hit = |want: NodeReferenceKind, field: &'static str| {
            if node
                .references
                .iter()
                .any(|r| r.kind() == want && r.id() == id)
            {
                hits.push((node.id.clone(), reference_field(field)));
            }
        };
        match kind {
            DependencyKind::SubWorkflow => {
                typed_hit(NodeReferenceKind::SubWorkflow, "sub_workflow");
                typed_hit(NodeReferenceKind::TriggeredWorkflow, "triggered_workflow");
            }
            DependencyKind::Trigger => {
                typed_hit(NodeReferenceKind::TriggerTemplate, "trigger_template");
                typed_hit(NodeReferenceKind::TriggeredWorkflow, "triggered_workflow");
            }
            DependencyKind::Node => typed_hit(NodeReferenceKind::NodeTemplate, "node_template"),
            _ => {}
        }
    }
    let Some(config) = node.config.as_ref() else {
        return hits;
    };
    let node_field = |key: &str| format!("nodes.{}.config.{}", node.id, key);
    match kind {
        DependencyKind::Profile => {
            if config_string(config, "profile_id").as_deref() == Some(id) {
                hits.push((node.id.clone(), node_field("profile_id")));
            }
            if config
                .get("decision_policy")
                .and_then(|policy| policy.get("decision_profile_id"))
                .and_then(|v| v.as_str())
                == Some(id)
            {
                hits.push((
                    node.id.clone(),
                    node_field("decision_policy.decision_profile_id"),
                ));
            }
            if let Some(inline) = inline_agent_config(node) {
                if config_string(inline, "profile_id").as_deref() == Some(id) {
                    hits.push((
                        node.id.clone(),
                        format!(
                            "nodes.{}.config.inline_definition.config.profile_id",
                            node.id
                        ),
                    ));
                }
                if inline
                    .get("decision_policy")
                    .and_then(|policy| policy.get("decision_profile_id"))
                    .and_then(|v| v.as_str())
                    == Some(id)
                {
                    hits.push((
                        node.id.clone(),
                        format!(
                            "nodes.{}.config.inline_definition.config.decision_policy.decision_profile_id",
                            node.id
                        ),
                    ));
                }
            }
        }
        DependencyKind::Tool => {
            for name in config_string_array(config, "tool_ids") {
                if name == id {
                    hits.push((node.id.clone(), node_field("tool_ids")));
                }
            }
            for key in ["tool_id", "tool_name"] {
                if config_string(config, key).as_deref() == Some(id) {
                    hits.push((node.id.clone(), node_field(key)));
                }
            }
            if let Some(inline) = inline_agent_config(node) {
                if let Some(tools) = inline.get("available_tools") {
                    for list_key in ["available", "initial", "discoverable", "hidden"] {
                        if let Some(arr) = tools.get(list_key).and_then(|v| v.as_array()) {
                            for entry in arr {
                                if entry.as_str() == Some(id) {
                                    hits.push((
                                        node.id.clone(),
                                        format!(
                                            "nodes.{}.config.inline_definition.config.available_tools.{}",
                                            node.id, list_key
                                        ),
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        DependencyKind::Script => {
            if config_string(config, "script_name").as_deref() == Some(id) {
                hits.push((node.id.clone(), node_field("script_name")));
            }
        }
        // SubWorkflow, Trigger and Node dependencies are stated as typed
        // references and matched above; the config blob carries no
        // reference keys of its own anymore.
        DependencyKind::SubWorkflow | DependencyKind::Trigger | DependencyKind::Node => {}
    }
    hits
}

fn workflow_level_tool_hits(
    workflow: &wf_types::WorkflowDefinition,
    id: &str,
) -> Vec<(String, String)> {
    let mut hits = Vec::new();
    if let Some(tools) = workflow.available_tools.as_ref() {
        let empty: &[String] = &[];
        let lists: [(&str, &[String]); 4] = [
            ("available", tools.available.as_slice()),
            ("initial", tools.initial.as_deref().unwrap_or(empty)),
            (
                "discoverable",
                tools.discoverable.as_deref().unwrap_or(empty),
            ),
            ("hidden", tools.hidden.as_deref().unwrap_or(empty)),
        ];
        for (key, names) in lists {
            if names.iter().any(|n| n == id) {
                hits.push((
                    "(workflow-level)".to_string(),
                    format!("workflow.{}.available_tools.{}", workflow.id, key),
                ));
                break;
            }
        }
    }
    hits
}

/// Find all workflow locations referencing `resource_id` of `kind`.
///
/// Uses the process-local materialized reverse index when available and
/// falls back to a full scan when the index has not been built or failed.
pub async fn find_dependents(
    ctx: &ApiContext,
    kind: DependencyKind,
    resource_id: &str,
) -> crate::ApiResult<Vec<DependentEntry>> {
    if ensure_index_ready(ctx).await {
        let candidates = resolve_candidates(ctx, kind, resource_id).await;
        let index = ctx.dependency_index.read().await;
        return Ok(index.lookup(kind, &candidates));
    }
    scan_dependents(ctx, kind, resource_id).await
}

/// Full-scan implementation kept as the index fallback and rebuild reference.
/// Find all workflow locations referencing `resource_id` of `kind`.
async fn scan_dependents(
    ctx: &ApiContext,
    kind: DependencyKind,
    resource_id: &str,
) -> crate::ApiResult<Vec<DependentEntry>> {
    let workflows = ctx.storage.workflow.list(None).await?;
    let mut out = Vec::new();
    let candidates = resolve_candidates(ctx, kind, resource_id).await;
    for workflow in &workflows {
        if kind == DependencyKind::Tool {
            for candidate in &candidates {
                for (node_id, field) in workflow_level_tool_hits(workflow, candidate) {
                    out.push(DependentEntry {
                        dependent_kind: DEPENDENT_KIND_WORKFLOW.to_string(),
                        workflow_id: workflow.id.to_string(),
                        workflow_name: workflow.name.clone(),
                        node_id,
                        field,
                    });
                }
            }
            let workflow_hit = out
                .iter()
                .any(|e| e.workflow_id == workflow.id && e.node_id == "(workflow-level)");
            if workflow_hit {
                continue;
            }
        }
        for node in &workflow.nodes {
            for candidate in &candidates {
                for (node_id, field) in node_matches(node, kind, candidate) {
                    out.push(DependentEntry {
                        dependent_kind: DEPENDENT_KIND_WORKFLOW.to_string(),
                        workflow_id: workflow.id.to_string(),
                        workflow_name: workflow.name.clone(),
                        node_id,
                        field,
                    });
                }
            }
        }
    }
    if matches!(kind, DependencyKind::Profile | DependencyKind::Tool) {
        for agent_id in ctx.registries.agent_templates().list() {
            if let Some(template) = ctx.registries.agent_templates().get(&agent_id) {
                for candidate in &candidates {
                    if agent_matches(&template.definition, kind, candidate) {
                        out.push(DependentEntry {
                            dependent_kind: DEPENDENT_KIND_AGENT_TEMPLATE.to_string(),
                            workflow_id: format!("agent:{}", template.id),
                            workflow_name: template.name.clone(),
                            node_id: "(agent-template)".to_string(),
                            field: format!("agent.{}.config", template.id),
                        });
                        break;
                    }
                }
            }
        }
    }
    // Triggers route their producer fires to a creation target; a workflow
    // or agent referenced there depends on this definition as a sub-workflow.
    if kind == DependencyKind::SubWorkflow {
        let triggers = ctx.storage.trigger_template.list(None).await?;
        for trigger in &triggers {
            let Some(producer) = trigger.producer.as_ref() else {
                continue;
            };
            let wf_types::trigger::TriggerTarget::Create {
                workflow_id,
                agent_id,
                ..
            } = producer.target()
            else {
                continue;
            };
            let hit_field = if workflow_id
                .as_deref()
                .is_some_and(|target| candidates.iter().any(|c| c == target))
            {
                Some("producer.spec.target.workflow_id")
            } else if agent_id
                .as_deref()
                .is_some_and(|target| candidates.iter().any(|c| c == target))
            {
                Some("producer.spec.target.agent_id")
            } else {
                None
            };
            if let Some(field) = hit_field {
                out.push(DependentEntry {
                    dependent_kind: DEPENDENT_KIND_TRIGGER_TARGET.to_string(),
                    workflow_id: format!("trigger:{}", trigger.id),
                    workflow_name: trigger.name.clone(),
                    node_id: "(trigger-target)".to_string(),
                    field: field.to_string(),
                });
            }
        }
    }
    out.sort_by(|a, b| {
        a.workflow_id
            .cmp(&b.workflow_id)
            .then(a.node_id.cmp(&b.node_id))
            .then(a.field.cmp(&b.field))
    });
    out.dedup_by(|a, b| {
        a.workflow_id == b.workflow_id && a.node_id == b.node_id && a.field == b.field
    });
    Ok(out)
}

async fn resolve_candidates(
    ctx: &ApiContext,
    kind: DependencyKind,
    resource_id: &str,
) -> Vec<String> {
    let mut candidates = vec![resource_id.to_string()];
    match kind {
        DependencyKind::Tool => {
            if let Ok(Some(meta)) = ctx.storage.tool.load(resource_id).await {
                if meta.tool_id.as_str() != resource_id {
                    candidates.push(meta.tool_id);
                }
                if meta.id.as_str() != resource_id {
                    candidates.push(meta.id);
                }
            }
        }
        DependencyKind::Script => {
            if let Ok(Some(meta)) = ctx.storage.script.load(resource_id).await {
                if meta.name.as_str() != resource_id {
                    candidates.push(meta.name);
                }
                if meta.id.as_str() != resource_id {
                    candidates.push(meta.id);
                }
            }
        }
        DependencyKind::Trigger => {
            if let Ok(Some(meta)) = ctx.storage.trigger_template.load(resource_id).await {
                if meta.name.as_str() != resource_id {
                    candidates.push(meta.name);
                }
                if meta.id.as_str() != resource_id {
                    candidates.push(meta.id);
                }
            }
        }
        DependencyKind::Profile | DependencyKind::SubWorkflow | DependencyKind::Node => {}
    }
    let mut seen = HashSet::new();
    candidates.retain(|c| seen.insert(c.clone()));
    candidates
}

fn agent_matches(
    definition: &wf_types::agent::AgentDefinition,
    kind: DependencyKind,
    id: &str,
) -> bool {
    let Some(config) = definition.config.as_ref() else {
        return false;
    };
    match kind {
        DependencyKind::Profile => {
            config.profile_id.as_deref() == Some(id)
                || config
                    .decision_policy
                    .as_ref()
                    .and_then(|policy| policy.decision_profile_id.as_deref())
                    == Some(id)
        }
        DependencyKind::Tool => config
            .available_tools
            .as_ref()
            .map(|tools| {
                tools.available.iter().any(|n| n == id)
                    || tools
                        .initial
                        .as_ref()
                        .is_some_and(|v| v.iter().any(|n| n == id))
                    || tools
                        .discoverable
                        .as_ref()
                        .is_some_and(|v| v.iter().any(|n| n == id))
                    || tools
                        .hidden
                        .as_ref()
                        .is_some_and(|v| v.iter().any(|n| n == id))
            })
            .unwrap_or(false),
        DependencyKind::Script
        | DependencyKind::SubWorkflow
        | DependencyKind::Trigger
        | DependencyKind::Node => false,
    }
}

/// Pinned version of a node's template reference, when the node pins the
/// given template to a stored snapshot.
fn pinned_template_version(
    workflow: &wf_types::WorkflowDefinition,
    node_id: &str,
    template_id: &str,
) -> Option<String> {
    workflow
        .nodes
        .iter()
        .find(|node| node.id == node_id)
        .and_then(|node| {
            node.references
                .iter()
                .find_map(|reference| match reference {
                    wf_types::node::NodeReference::NodeTemplate { id, version }
                        if id == template_id =>
                    {
                        version.clone()
                    }
                    _ => None,
                })
        })
}

/// Revalidate every dependent of `resource_id` and report pass/warn/error.
///
/// Each dependent workflow is loaded and formally validated once against
/// the template-expanded definition that execution would see, with the
/// outcome reused across all live reference locations inside that workflow.
/// Node references pinned to a stored version snapshot are reported as
/// unaffected by live template edits. Agent template hits keep their formal
/// validation messages. This is a read-only audit: stale markers and events
/// are applied by `apply_write_impact`.
pub async fn check_update_impact(
    ctx: &ApiContext,
    kind: DependencyKind,
    resource_id: &str,
) -> crate::ApiResult<UpdateImpactReport> {
    let dependents = find_dependents(ctx, kind, resource_id).await?;
    let mut impacts = Vec::new();
    let mut workflow_defs: HashMap<String, wf_types::WorkflowDefinition> = HashMap::new();
    let mut workflow_checks: HashMap<String, Result<Vec<String>, String>> = HashMap::new();
    for entry in &dependents {
        if entry.dependent_kind == DEPENDENT_KIND_TRIGGER_TARGET {
            // A trigger target only names the definition; there is no
            // workflow document to revalidate, so the reference stands.
            impacts.push(DependentImpact {
                dependent_kind: entry.dependent_kind.clone(),
                workflow_id: entry.workflow_id.clone(),
                workflow_name: entry.workflow_name.clone(),
                node_id: entry.node_id.clone(),
                field: entry.field.clone(),
                level: ImpactLevel::Pass,
                errors: Vec::new(),
                warnings: Vec::new(),
            });
            continue;
        }
        if entry.dependent_kind == DEPENDENT_KIND_AGENT_TEMPLATE {
            let agent_id = entry.workflow_id.trim_start_matches("agent:");
            let (level, errors, warnings) =
                if let Some(template) = ctx.registries.agent_templates().get(agent_id) {
                    match crate::agent::validate_agent_definition(ctx, &template.definition) {
                        Ok(warnings) if warnings.is_empty() => {
                            (ImpactLevel::Pass, Vec::new(), Vec::new())
                        }
                        Ok(warnings) => (
                            ImpactLevel::Warning,
                            Vec::new(),
                            warnings
                                .into_iter()
                                .map(|w| format!("{}: {}", w.field, w.message))
                                .collect(),
                        ),
                        Err(err) => (ImpactLevel::Error, vec![err.to_string()], Vec::new()),
                    }
                } else {
                    (ImpactLevel::Pass, Vec::new(), Vec::new())
                };
            impacts.push(DependentImpact {
                dependent_kind: entry.dependent_kind.clone(),
                workflow_id: entry.workflow_id.clone(),
                workflow_name: entry.workflow_name.clone(),
                node_id: entry.node_id.clone(),
                field: entry.field.clone(),
                level,
                errors,
                warnings,
            });
            continue;
        }
        if !workflow_defs.contains_key(&entry.workflow_id) {
            let workflow = ctx
                .storage
                .workflow
                .load(&entry.workflow_id)
                .await?
                .ok_or_else(|| crate::ApiError::not_found("workflow", &entry.workflow_id))?;
            workflow_defs.insert(entry.workflow_id.clone(), workflow);
        }
        let Some(workflow) = workflow_defs.get(&entry.workflow_id) else {
            continue;
        };
        if kind == DependencyKind::Node {
            if let Some(version) = pinned_template_version(workflow, &entry.node_id, resource_id) {
                impacts.push(DependentImpact {
                    dependent_kind: entry.dependent_kind.clone(),
                    workflow_id: entry.workflow_id.clone(),
                    workflow_name: entry.workflow_name.clone(),
                    node_id: entry.node_id.clone(),
                    field: entry.field.clone(),
                    level: ImpactLevel::Pass,
                    errors: Vec::new(),
                    warnings: vec![format!(
                        "pinned to node template version {version}; live template edits do not affect this workflow"
                    )],
                });
                continue;
            }
        }
        if !workflow_checks.contains_key(&entry.workflow_id) {
            let outcome =
                match crate::workflow::validation::validate_workflow_with_templates(ctx, workflow)
                    .await
                {
                    Ok(warnings) => Ok(warnings
                        .into_iter()
                        .map(|w| format!("{}: {}", w.field, w.message))
                        .collect()),
                    Err(crate::ApiError::Validation(detail)) => Err(detail),
                    Err(e) => return Err(e),
                };
            workflow_checks.insert(entry.workflow_id.clone(), outcome);
        }
        let Some(outcome) = workflow_checks.get(&entry.workflow_id) else {
            continue;
        };
        let (level, errors, warnings) = match outcome {
            Ok(warnings) if warnings.is_empty() => (ImpactLevel::Pass, Vec::new(), Vec::new()),
            Ok(warnings) => (ImpactLevel::Warning, Vec::new(), warnings.clone()),
            Err(detail) => (ImpactLevel::Error, vec![detail.clone()], Vec::new()),
        };
        impacts.push(DependentImpact {
            dependent_kind: entry.dependent_kind.clone(),
            workflow_id: entry.workflow_id.clone(),
            workflow_name: entry.workflow_name.clone(),
            node_id: entry.node_id.clone(),
            field: entry.field.clone(),
            level,
            errors,
            warnings,
        });
    }
    let error_count = impacts
        .iter()
        .filter(|i| i.level == ImpactLevel::Error)
        .count();
    let warning_count = impacts
        .iter()
        .filter(|i| i.level == ImpactLevel::Warning)
        .count();
    let pass_count = impacts
        .iter()
        .filter(|i| i.level == ImpactLevel::Pass)
        .count();
    Ok(UpdateImpactReport {
        resource_kind: kind,
        resource_id: resource_id.to_string(),
        dependents: impacts,
        error_count,
        warning_count,
        pass_count,
    })
}

/// Publish a transition on the shared event bus. Bus failures are logged
/// without failing the write that already succeeded.
pub async fn publish_resource_changed(ctx: &ApiContext, kind: &str, id: &str, action: &str) {
    let mut metadata = HashMap::new();
    metadata.insert("kind".to_string(), serde_json::json!(kind));
    metadata.insert("definition_id".to_string(), serde_json::json!(id));
    metadata.insert("action".to_string(), serde_json::json!(action));
    let event = BaseEvent {
        id: wf_common::generate_id(),
        r#type: EventType::DefinitionChanged,
        timestamp: crate::now(),
        workflow_id: None,
        execution_id: None,
        agent_loop_id: None,
        event_name: Some("definition.changed".to_string()),
        metadata: Some(metadata),
    };
    if let Err(err) = crate::infra::events::dispatch(ctx, event).await {
        tracing::warn!(
            target: "wf_api",
            kind,
            id,
            action,
            %err,
            "definition event dispatch failed"
        );
    }
}

/// Single write-side hook for any shared resource change: revalidate
/// downstream dependents, mark broken workflows stale, and announce the
/// transition so connected clients invalidate their cached views.
pub async fn apply_resource_impact(
    ctx: &ApiContext,
    dependency_kind: DependencyKind,
    resource_id: &str,
    event_kind: &str,
    action: &str,
) -> crate::ApiResult<UpdateImpactReport> {
    // The write that triggered this hook is already committed. A failing
    // impact scan must never turn that committed write into an API error or
    // suppress the change event other clients rely on; log the failure,
    // skip stale marking, and still announce the transition.
    let report = match check_update_impact(ctx, dependency_kind, resource_id).await {
        Ok(report) => report,
        Err(err) => {
            tracing::warn!(
                target: "wf_api",
                dependency_kind = ?dependency_kind,
                resource_id,
                %err,
                "post-write impact check failed; change event still published"
            );
            UpdateImpactReport {
                resource_kind: dependency_kind,
                resource_id: resource_id.to_string(),
                dependents: Vec::new(),
                error_count: 0,
                warning_count: 0,
                pass_count: 0,
            }
        }
    };
    for impact in &report.dependents {
        let is_workflow =
            impact.dependent_kind == DEPENDENT_KIND_WORKFLOW || impact.dependent_kind.is_empty();
        if impact.level == ImpactLevel::Error && is_workflow {
            ctx.mark_stale(&impact.workflow_id);
        }
    }
    publish_resource_changed(ctx, event_kind, resource_id, action).await;
    Ok(report)
}

/// Definition-specific entry over `apply_resource_impact`.
pub async fn apply_write_impact(
    ctx: &ApiContext,
    kind: DefinitionKind,
    id: &str,
    action: &str,
) -> crate::ApiResult<UpdateImpactReport> {
    refresh_dependent_index(ctx, kind, id).await;
    let dependency_kind = match kind {
        DefinitionKind::Workflow | DefinitionKind::Agent => DependencyKind::SubWorkflow,
        DefinitionKind::Node => DependencyKind::Node,
        DefinitionKind::Trigger => DependencyKind::Trigger,
    };
    apply_resource_impact(ctx, dependency_kind, id, kind.as_str(), action).await
}

/// One-click audit: revalidate every stored workflow formally and report
/// those with errors or warnings.
pub async fn audit_all_workflows(ctx: &ApiContext) -> crate::ApiResult<Vec<DependentImpact>> {
    let workflows = ctx.storage.workflow.list(None).await?;
    let mut out = Vec::new();
    for workflow in &workflows {
        match crate::workflow::validation::validate_workflow_with_templates(ctx, workflow).await {
            Ok(warnings) => {
                if !warnings.is_empty() {
                    out.push(DependentImpact {
                        dependent_kind: DEPENDENT_KIND_WORKFLOW.to_string(),
                        workflow_id: workflow.id.to_string(),
                        workflow_name: workflow.name.clone(),
                        node_id: "(workflow)".to_string(),
                        field: format!("workflow.{}", workflow.id),
                        level: ImpactLevel::Warning,
                        errors: Vec::new(),
                        warnings: warnings
                            .into_iter()
                            .map(|w| format!("{}: {}", w.field, w.message))
                            .collect(),
                    });
                }
            }
            Err(crate::ApiError::Validation(detail)) => {
                out.push(DependentImpact {
                    dependent_kind: DEPENDENT_KIND_WORKFLOW.to_string(),
                    workflow_id: workflow.id.to_string(),
                    workflow_name: workflow.name.clone(),
                    node_id: "(workflow)".to_string(),
                    field: format!("workflow.{}", workflow.id),
                    level: ImpactLevel::Error,
                    errors: vec![detail],
                    warnings: Vec::new(),
                });
            }
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wf_resource::registry::ResourceRegistries;
    use wf_storage::adapter::NodeTemplateStorageAdapter;
    use wf_storage::context::StorageContext;

    fn make_ctx() -> Arc<ApiContext> {
        let ctx = Arc::new(ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        ));
        let profile = wf_types::llm::LlmProfile {
            id: "p1".into(),
            name: "p1".into(),
            format: wf_types::llm::LlmFormat::OpenaiChat,
            provider_id: None,
            model: "m".into(),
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

    fn workflow_with_profile(id: &str, profile: &str) -> wf_types::WorkflowDefinition {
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
                    config: Some(serde_json::json!({"profile_id": profile})),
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
    async fn reverse_index_finds_profile_dependents() {
        let ctx = make_ctx();
        ctx.storage
            .workflow
            .save(&workflow_with_profile("wf-dep", "p1"))
            .await
            .unwrap();
        let deps = find_dependents(&ctx, DependencyKind::Profile, "p1")
            .await
            .unwrap();
        assert_eq!(deps.len(), 1);
        assert_eq!(deps[0].workflow_id, "wf-dep");
        assert_eq!(deps[0].node_id, "llm-1");
    }

    #[tokio::test]
    async fn update_impact_reports_pass_for_healthy_dependents() {
        let ctx = make_ctx();
        ctx.storage
            .workflow
            .save(&workflow_with_profile("wf-ok", "p1"))
            .await
            .unwrap();
        let report = check_update_impact(&ctx, DependencyKind::Profile, "p1")
            .await
            .unwrap();
        assert_eq!(report.error_count, 0);
        assert_eq!(report.pass_count, 1);
    }

    #[tokio::test]
    async fn audit_reports_stale_workflow_after_profile_removed() {
        let ctx = make_ctx();
        ctx.storage
            .workflow
            .save(&workflow_with_profile("wf-stale", "ghost"))
            .await
            .unwrap();
        let audit = audit_all_workflows(&ctx).await.unwrap();
        assert!(audit
            .iter()
            .any(|i| i.workflow_id == "wf-stale" && i.level == ImpactLevel::Error));
    }

    #[tokio::test]
    async fn read_only_impact_leaves_stale_to_the_write_hook() {
        let ctx = make_ctx();
        ctx.storage
            .workflow
            .save(&workflow_with_profile("wf-hook", "ghost"))
            .await
            .unwrap();
        let report = check_update_impact(&ctx, DependencyKind::Profile, "ghost")
            .await
            .unwrap();
        assert_eq!(report.error_count, 1);
        assert!(!ctx.is_stale("wf-hook"));

        apply_resource_impact(&ctx, DependencyKind::Profile, "ghost", "profile", "saved")
            .await
            .unwrap();
        assert!(ctx.is_stale("wf-hook"));
    }

    fn workflow_with_node_references(
        id: &str,
        references: Vec<wf_types::node::NodeReference>,
        config: serde_json::Value,
    ) -> wf_types::WorkflowDefinition {
        let mut workflow = workflow_with_profile(id, "p1");
        workflow.nodes[1].references = references;
        workflow.nodes[1].config = Some(config);
        workflow
    }

    fn node_template_node(
        id: &str,
        default_config: serde_json::Value,
    ) -> wf_types::workflow::NodeTemplate {
        wf_types::workflow::NodeTemplate {
            id: id.into(),
            name: id.into(),
            description: String::new(),
            node_type: "LLM".into(),
            default_config: Some(default_config),
            version: None,
        }
    }

    #[tokio::test]
    async fn impact_check_expands_template_defaults_and_marks_stale() {
        use wf_core::registry::MutableRegistry;

        let ctx = make_ctx();
        ctx.registries
            .node_templates()
            .register(
                "nt-1".into(),
                std::sync::Arc::new(node_template_node(
                    "nt-1",
                    serde_json::json!({"profile_id": "ghost"}),
                )),
            )
            .expect("register template");
        let workflow = workflow_with_node_references(
            "wf-tmpl",
            vec![wf_types::node::NodeReference::NodeTemplate {
                id: "nt-1".into(),
                version: None,
            }],
            serde_json::json!({}),
        );
        // Unexpanded validation only sees the missing required key; the
        // impact check must expand the live template defaults first so the
        // invalid profile supplied by the template is what gets reported.
        let unexpanded =
            crate::workflow::validation::validate_workflow_for_publish(&ctx, &workflow)
                .await
                .unwrap_err();
        assert!(unexpanded.to_string().contains("missing required config"));
        ctx.storage.workflow.save(&workflow).await.unwrap();

        let report = check_update_impact(&ctx, DependencyKind::Node, "nt-1")
            .await
            .unwrap();
        assert_eq!(report.error_count, 1);
        assert!(
            report.dependents[0]
                .errors
                .iter()
                .any(|e| e.contains("ghost")),
            "impact report should reflect the expanded template default: {:?}",
            report.dependents[0].errors
        );
        assert!(!ctx.is_stale("wf-tmpl"));

        apply_resource_impact(&ctx, DependencyKind::Node, "nt-1", "node", "saved")
            .await
            .unwrap();
        assert!(ctx.is_stale("wf-tmpl"));
    }

    #[tokio::test]
    async fn pinned_template_reference_is_unaffected_by_live_edits() {
        use wf_core::registry::MutableRegistry;

        let ctx = make_ctx();
        let stored = wf_types::NodeTemplateStorageMetadata {
            revision: 0,
            id: "nt-1".into(),
            name: "nt-1".into(),
            node_type: "LLM".into(),
            description: None,
            version: Some("1.0.0".into()),
            default_config: Some(serde_json::json!({"profile_id": "p1"})),
            derived_from: None,
            created_at: 1000,
            updated_at: 1000,
        };
        ctx.storage
            .node_template
            .save_version(
                "nt-1",
                "1.0.0",
                wf_types::SnapshotKind::Release,
                "manual",
                &stored,
            )
            .await
            .unwrap();
        ctx.registries
            .node_templates()
            .register(
                "nt-1".into(),
                std::sync::Arc::new(node_template_node(
                    "nt-1",
                    serde_json::json!({"profile_id": "ghost"}),
                )),
            )
            .expect("register template");
        let workflow = workflow_with_node_references(
            "wf-pinned",
            vec![wf_types::node::NodeReference::NodeTemplate {
                id: "nt-1".into(),
                version: Some("1.0.0".into()),
            }],
            serde_json::json!({}),
        );
        ctx.storage.workflow.save(&workflow).await.unwrap();

        let report = check_update_impact(&ctx, DependencyKind::Node, "nt-1")
            .await
            .unwrap();
        assert_eq!(report.error_count, 0);
        assert_eq!(report.pass_count, 1);
        assert!(report.dependents[0]
            .warnings
            .iter()
            .any(|w| w.contains("pinned to node template version 1.0.0")));
    }

    fn trigger_targeting_workflow(
        id: &str,
        workflow_id: &str,
    ) -> wf_types::TriggerTemplateStorageMetadata {
        wf_types::TriggerTemplateStorageMetadata {
            id: id.into(),
            name: format!("Trigger {id}"),
            description: None,
            version: None,
            category: None,
            tags: None,
            enabled: true,
            max_triggers: None,
            priority: None,
            dispatch_mode: None,
            condition: None,
            action_config: None,
            producer: Some(wf_types::trigger::TriggerProducer::Schedule(
                wf_types::trigger::ScheduleSpec {
                    cron: "0 * * * *".into(),
                    tz: None,
                    target: wf_types::trigger::TriggerTarget::Create {
                        workflow_id: Some(workflow_id.into()),
                        agent_id: None,
                        input: None,
                    },
                    misfire: wf_types::trigger::ScheduleMisfirePolicy::Skip,
                    enabled: true,
                },
            )),
            derived_from: None,
            revision: 0,
            created_at: 1000,
            updated_at: 1000,
        }
    }

    #[tokio::test]
    async fn indexed_lookup_matches_scan_and_tracks_incremental_writes() {
        let ctx = make_ctx();
        ctx.storage
            .workflow
            .save(&workflow_with_profile("wf-initial", "p1"))
            .await
            .unwrap();

        // First query materializes the process-local index.
        let indexed = find_dependents(&ctx, DependencyKind::Profile, "p1")
            .await
            .unwrap();
        let scanned = scan_dependents(&ctx, DependencyKind::Profile, "p1")
            .await
            .unwrap();
        assert_eq!(indexed, scanned);
        assert!(ctx.dependency_index.read().await.ready);

        // A later write refreshes only that document's outgoing edges.
        ctx.storage
            .workflow
            .save(&workflow_with_profile("wf-added", "p1"))
            .await
            .unwrap();
        refresh_dependent_index(&ctx, DefinitionKind::Workflow, "wf-added").await;
        let indexed = find_dependents(&ctx, DependencyKind::Profile, "p1")
            .await
            .unwrap();
        let scanned = scan_dependents(&ctx, DependencyKind::Profile, "p1")
            .await
            .unwrap();
        assert_eq!(indexed, scanned);
        assert!(indexed.iter().any(|entry| entry.workflow_id == "wf-added"));

        // Deleting the definition removes its edges without a full rebuild.
        ctx.storage.workflow.delete("wf-added").await.unwrap();
        remove_dependent_index(&ctx, DefinitionKind::Workflow, "wf-added").await;
        let indexed = find_dependents(&ctx, DependencyKind::Profile, "p1")
            .await
            .unwrap();
        assert!(indexed.iter().all(|entry| entry.workflow_id != "wf-added"));
        assert_eq!(
            indexed,
            scan_dependents(&ctx, DependencyKind::Profile, "p1")
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn trigger_creation_target_is_discovered_as_dependent() {
        let ctx = make_ctx();
        ctx.storage
            .workflow
            .save(&workflow_with_profile("wf-triggered", "p1"))
            .await
            .unwrap();
        ctx.storage
            .trigger_template
            .save(&trigger_targeting_workflow("trig-1", "wf-triggered"))
            .await
            .unwrap();

        let deps = find_dependents(&ctx, DependencyKind::SubWorkflow, "wf-triggered")
            .await
            .unwrap();
        assert!(deps.iter().any(|d| {
            d.workflow_id == "trigger:trig-1" && d.field == "producer.spec.target.workflow_id"
        }));

        let report = check_update_impact(&ctx, DependencyKind::SubWorkflow, "wf-triggered")
            .await
            .unwrap();
        assert_eq!(report.error_count, 0);
        assert_eq!(report.pass_count, 1);
        assert_eq!(report.dependents[0].workflow_id, "trigger:trig-1");
    }

    #[tokio::test]
    async fn triggered_workflow_reference_is_discovered() {
        let ctx = make_ctx();
        ctx.storage
            .workflow
            .save(&workflow_with_profile("wf-child", "p1"))
            .await
            .unwrap();
        let parent = workflow_with_node_references(
            "wf-parent",
            vec![wf_types::node::NodeReference::TriggeredWorkflow {
                id: "wf-child".into(),
                version: None,
            }],
            serde_json::json!({}),
        );
        ctx.storage.workflow.save(&parent).await.unwrap();

        let deps = find_dependents(&ctx, DependencyKind::SubWorkflow, "wf-child")
            .await
            .unwrap();
        assert!(deps
            .iter()
            .any(|d| { d.workflow_id == "wf-parent" && d.field.contains("triggered_workflow") }));
    }
}
