//! Functional durable task surface.
//!
//! A durable task is a name plus a placeholder graph, not a second
//! execution engine: the graph is the engine's single-node template and
//! execution runs through the ordinary handler model. Registration only
//! records intent (name and description) in process memory, so the graph
//! can reference the name without the application layer inventing a
//! separate executable body or a storage format.

use serde::Serialize;

use wf_types::WorkflowDefinition;

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};

/// Longest accepted task name. Names land in graph node config and in
/// diagnostics, so an unbounded value would be copied into both.
const MAX_TASK_NAME_LEN: usize = 128;

/// One registered durable task as listed to callers. It carries the
/// declaration only; execution stays with the graph and the checkpoint
/// channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DurableTaskEntry {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Process-wide task name index.
///
/// Registration is intent, not a handler binding: the store never holds a
/// callable, so a name cannot smuggle code into the process. Iteration is
/// sorted by name so listings and diagnostics stay stable across runs.
#[derive(Debug, Default)]
pub struct DurableTaskCatalog {
    tasks: dashmap::DashMap<String, DurableTaskEntry>,
}

impl DurableTaskCatalog {
    pub fn new() -> Self {
        Self {
            tasks: dashmap::DashMap::new(),
        }
    }

    /// Register or re-describe a task. Re-registration is idempotent: the
    /// later description wins and the name keeps a single entry, so a host
    /// restarting its bootstrap cannot grow the index.
    pub fn register(&self, name: &str, description: Option<String>) -> ApiResult<DurableTaskEntry> {
        let name = normalize_task_name(name)?;
        let description = description
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let entry = DurableTaskEntry {
            name: name.clone(),
            description,
        };
        self.tasks.insert(name, entry.clone());
        Ok(entry)
    }

    /// Every registered task, sorted by name.
    pub fn list(&self) -> Vec<DurableTaskEntry> {
        let mut entries: Vec<DurableTaskEntry> = self
            .tasks
            .iter()
            .map(|entry| entry.value().clone())
            .collect();
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        entries
    }

    pub fn get(&self, name: &str) -> Option<DurableTaskEntry> {
        self.tasks.get(name).map(|entry| entry.value().clone())
    }

    pub fn contains(&self, name: &str) -> bool {
        self.tasks.contains_key(name)
    }
}

/// Normalize and validate a task name before it reaches the index or a
/// graph node. The accepted shape is deliberately narrow: names are
/// identifiers in graph config, so whitespace, path separators and control
/// characters are rejected instead of escaped.
fn normalize_task_name(name: &str) -> ApiResult<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(ApiError::Validation(
            "durable task name must not be empty".to_string(),
        ));
    }
    if trimmed.len() > MAX_TASK_NAME_LEN {
        return Err(ApiError::Validation(format!(
            "durable task name ({} chars) exceeds the {MAX_TASK_NAME_LEN} char limit",
            trimmed.len()
        )));
    }
    let valid = trimmed
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | ':'));
    if !valid {
        return Err(ApiError::Validation(format!(
            "durable task name '{trimmed}' may only contain letters, digits, '_', '-', '.' and ':'"
        )));
    }
    Ok(trimmed.to_string())
}

/// One task graph outcome: the expanded definition plus whether it was
/// stored. A dry run returns the same shape with `saved == false` so the
/// caller inspects exactly what would be created.
#[derive(Debug, Clone, Serialize)]
pub struct DurableTaskGraphOutcome {
    pub workflow_id: String,
    pub task: String,
    pub node_id: String,
    pub node_count: usize,
    pub edge_count: usize,
    pub saved: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warnings: Option<Vec<String>>,
}

/// Registered tasks visible to this context.
pub fn list_durable_tasks(ctx: &ApiContext) -> Vec<DurableTaskEntry> {
    ctx.durable_tasks.list()
}

/// Register a task name. The name must not already describe a different
/// task: re-registering the same name is allowed and only refreshes the
/// description.
pub fn register_durable_task(
    ctx: &ApiContext,
    name: &str,
    description: Option<String>,
) -> ApiResult<DurableTaskEntry> {
    ctx.durable_tasks.register(name, description)
}

/// Expand a registered task into a workflow definition without storing it.
///
/// The graph comes from the engine template, so the placeholder is the same
/// single-node shape a hand-built graph would be. An unknown name is
/// rejected here rather than at execution: an unregistered placeholder would
/// only fail later, with the graph already stored.
pub fn expand_durable_task(
    ctx: &ApiContext,
    task: &str,
    workflow_id: Option<&str>,
) -> ApiResult<WorkflowDefinition> {
    let entry = ctx
        .durable_tasks
        .get(task.trim())
        .ok_or_else(|| ApiError::not_found("durable_task", task))?;
    let graph = wf_workflow::durable_task_graph(&entry.name);
    let id = workflow_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(wf_common::generate_id);
    let description = entry
        .description
        .clone()
        .unwrap_or_else(|| format!("Durable task placeholder for '{}'", entry.name));
    crate::workflow::workflow_execution::definition_from_graph(
        &graph,
        &id,
        &entry.name,
        Some(description),
    )
}

/// Expand and validate a task graph without storing it.
pub async fn preview_durable_task(
    ctx: &ApiContext,
    task: &str,
    workflow_id: Option<&str>,
) -> ApiResult<DurableTaskGraphOutcome> {
    let definition = expand_durable_task(ctx, task, workflow_id)?;
    let warnings = validation_warnings(ctx, &definition).await?;
    Ok(outcome(&definition, task.trim(), false, warnings))
}

/// Expand a task graph and store it as an ordinary workflow.
///
/// Storage runs through the standard create path, so the same validation,
/// version handling and impact report apply as for a hand-built graph. The
/// task name is recorded as derivation lineage, so the stored definition no
/// longer depends on the registration surviving a restart.
pub async fn create_durable_task_workflow(
    ctx: &ApiContext,
    task: &str,
    workflow_id: Option<&str>,
) -> ApiResult<DurableTaskGraphOutcome> {
    let mut definition = expand_durable_task(ctx, task, workflow_id)?;
    if crate::workflow::definition::workflow_exists(ctx, &definition.id).await? {
        return Err(ApiError::already_exists("workflow", &definition.id));
    }
    let metadata = definition.metadata.get_or_insert_with(Default::default);
    metadata.published = Some(false);
    metadata.derived_from = Some(wf_types::workflow::definition::DefinitionDerivation::new(
        "durable_task",
        task.trim(),
        wf_common::now(),
    ));
    let warnings = validation_warnings(ctx, &definition).await?;
    crate::workflow::definition::save_workflow(ctx, &definition).await?;
    Ok(outcome(&definition, task.trim(), true, warnings))
}

/// Task names referenced by a graph's variable nodes.
///
/// Returned with the node id so a validation error can point at the node
/// that carries the reference instead of the workflow as a whole.
pub fn durable_task_references(definition: &WorkflowDefinition) -> Vec<(String, String)> {
    let mut references = Vec::new();
    for node in &definition.nodes {
        if node.node_type != wf_types::node::StaticNodeType::Variable {
            continue;
        }
        let Some(config) = node.config.as_ref() else {
            continue;
        };
        let Some(task) = config.get("durable_task").and_then(|value| value.as_str()) else {
            continue;
        };
        let task = task.trim();
        if !task.is_empty() {
            references.push((node.id.to_string(), task.to_string()));
        }
    }
    references
}

/// Validate that every `durable_task` reference in the definition names a
/// registered task. Unknown names become errors located at the node, so a
/// placeholder cannot silently route to a task that does not exist.
pub fn validate_durable_task_references(
    ctx: &ApiContext,
    definition: &WorkflowDefinition,
) -> Vec<wf_types::ValidationError> {
    let mut errors = Vec::new();
    for (node_id, task) in durable_task_references(definition) {
        if ctx.durable_tasks.contains(&task) {
            continue;
        }
        errors.push(wf_types::ValidationError::new(
            format!("nodes[{node_id}].config.durable_task"),
            format!("Durable task '{task}' is not registered"),
        ));
    }
    errors
}

/// Formal validation of a task graph, projected to readable warnings.
async fn validation_warnings(
    ctx: &ApiContext,
    definition: &WorkflowDefinition,
) -> ApiResult<Vec<String>> {
    let warnings =
        crate::workflow::validation::validate_workflow_for_publish(ctx, definition).await?;
    Ok(warnings
        .iter()
        .map(|warning| format!("{}: {}", warning.field, warning.message))
        .collect())
}

fn outcome(
    definition: &WorkflowDefinition,
    task: &str,
    saved: bool,
    warnings: Vec<String>,
) -> DurableTaskGraphOutcome {
    DurableTaskGraphOutcome {
        workflow_id: definition.id.to_string(),
        task: task.to_string(),
        node_id: "task".to_string(),
        node_count: definition.nodes.len(),
        edge_count: definition.edges.len(),
        saved,
        warnings: if warnings.is_empty() {
            None
        } else {
            Some(warnings)
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wf_resource::registry::ResourceRegistries;
    use wf_storage::context::StorageContext;

    fn make_ctx() -> Arc<ApiContext> {
        Arc::new(ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        ))
    }

    #[test]
    fn task_names_reject_separators_and_empty_values() {
        assert!(normalize_task_name("billing").is_ok());
        assert!(normalize_task_name(" billing.sync ").is_ok());
        assert!(normalize_task_name("").is_err());
        assert!(normalize_task_name("a/b").is_err());
        assert!(normalize_task_name("a b").is_err());
    }

    #[test]
    fn registration_is_idempotent_and_listing_is_sorted() {
        let catalog = DurableTaskCatalog::new();
        catalog.register("b", None).unwrap();
        catalog.register("a", Some("first".to_string())).unwrap();
        catalog.register("a", Some("second".to_string())).unwrap();
        let names: Vec<String> = catalog.list().into_iter().map(|e| e.name).collect();
        assert_eq!(names, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(
            catalog.get("a").unwrap().description.as_deref(),
            Some("second")
        );
    }

    #[tokio::test]
    async fn preview_of_an_unregistered_task_is_rejected() {
        let ctx = make_ctx();
        let err = preview_durable_task(&ctx, "ghost", None)
            .await
            .expect_err("unknown task rejected");
        assert!(err.to_string().contains("ghost"), "{err}");
    }

    #[tokio::test]
    async fn task_graph_is_stored_as_an_ordinary_workflow() {
        let ctx = make_ctx();
        register_durable_task(&ctx, "billing", Some("nightly billing".to_string()))
            .expect("task registered");
        let outcome = create_durable_task_workflow(&ctx, "billing", Some("billing-flow"))
            .await
            .expect("task graph stored");
        assert!(outcome.saved);
        assert_eq!(outcome.node_count, 3);
        assert_eq!(outcome.edge_count, 2);
        let stored = crate::workflow::definition::get_workflow(&ctx, "billing-flow")
            .await
            .expect("stored workflow loads");
        let lineage = stored
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.derived_from.clone())
            .expect("task lineage recorded");
        assert_eq!(lineage.source_kind, "durable_task");
        assert_eq!(lineage.source_id.to_string(), "billing");
        // The reference resolves because the task is registered.
        assert!(validate_durable_task_references(&ctx, &stored).is_empty());
    }

    #[tokio::test]
    async fn unregistered_reference_is_located_at_the_node() {
        let ctx = make_ctx();
        register_durable_task(&ctx, "billing", None).expect("task registered");
        let definition = expand_durable_task(&ctx, "billing", Some("refs")).expect("expands");
        let errors = validate_durable_task_references(&ctx, &definition);
        assert!(errors.is_empty());

        // Drop the registration: the stored graph still references the name,
        // and the error points at the node that carries it.
        let mut stale = definition.clone();
        if let Some(config) = stale.nodes[1].config.as_mut() {
            config["durable_task"] = serde_json::json!("ghost");
        }
        let errors = validate_durable_task_references(&ctx, &stale);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].field.contains("task"), "{}", errors[0].field);
        assert!(errors[0].message.contains("ghost"), "{}", errors[0].message);
    }
}
