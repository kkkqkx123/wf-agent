//! Workflow validation utilities.

use std::collections::HashMap;

use wf_core::registry::Registry;
use wf_execution_shared::hooks::HookHandlerRegistry;
use wf_storage::adapter::base::BaseStorageAdapter;
use wf_workflow::reference_closure::{validate_workflow_tool_lists, ReferenceContext};

use crate::ApiContext;
use crate::ApiError;
use wf_types::WorkflowDefinition;
use wf_types::{validate_tool_list, ValidationContext, ValidationError, ValidationResult};

use super::workflow_execution::definition_to_graph;

/// Workflow-specific validator that uses the shared [`ValidationContext`].
///
/// Provides `validate()` (shape + graph, draft-friendly) and
/// `validate_for_publish()` (full reference closure + tool lists + hook
/// handler checks).
pub struct WorkflowValidator<'a> {
    ctx: &'a ValidationContext,
}

impl<'a> WorkflowValidator<'a> {
    pub fn new(ctx: &'a ValidationContext) -> Self {
        Self { ctx }
    }

    /// Validate shape and graph structure only (draft-friendly, no external
    /// references). Returns a [`ValidationResult`] with errors/warnings.
    pub fn validate(&self, workflow: &WorkflowDefinition) -> ValidationResult {
        let mut result = ValidationResult::default();

        if let Err(e) = wf_config::processor::workflow::validate_workflow_definition(workflow) {
            result.push_error(ValidationError::new("definition", e.to_string()));
        }

        let graph = definition_to_graph(workflow);
        match wf_workflow::validation::GraphValidator::validate(graph) {
            Ok(_) => {}
            Err(errors) => {
                for e in errors {
                    result.push_error(ValidationError::new(e.field, e.message));
                }
            }
        }

        result
    }

    /// Full formal validation: shape + graph + reference closure + tool list
    /// + hook receiver checks. Warnings allow registration; errors reject it.
    pub fn validate_for_publish(&self, workflow: &WorkflowDefinition) -> ValidationResult {
        let mut result = self.validate(workflow);

        let graph = definition_to_graph(workflow);
        let ref_ctx = val_ctx_to_reference_context(self.ctx);
        let ref_report = wf_workflow::validation::GraphValidator::validate_with_reference_context(
            graph, &ref_ctx,
        );
        match ref_report {
            Ok((_, warnings)) => {
                for w in warnings {
                    result.push_warning(ValidationError::new(w.field, w.message));
                }
            }
            Err(errors) => {
                for e in errors {
                    result.push_error(ValidationError::new(e.field, e.message));
                }
                return result;
            }
        }

        let tool_report = validate_workflow_tool_lists(
            &workflow.id.to_string(),
            workflow.available_tools.as_ref(),
            &ref_ctx,
        );
        result.extend_errors(
            tool_report
                .errors
                .into_iter()
                .map(|e| ValidationError::new(e.field, e.message))
                .collect(),
        );
        result.extend_warnings(
            tool_report
                .warnings
                .into_iter()
                .map(|e| ValidationError::new(e.field, e.message))
                .collect(),
        );

        if let Some(tools) = &workflow.available_tools {
            result.extend_errors(validate_tool_list(&tools.available, self.ctx));
        }

        // Prompt template reference validation requires async storage access,
        // so the sync path cannot check template existence directly. The async
        // validate_workflow_for_publish performs the registry lookup; the sync
        // path documents the reference here for report completeness without
        // blocking on I/O.

        result
    }

    /// Validate tool references in the workflow against the shared context.
    pub fn validate_tool_references(&self, tool_names: &[String]) -> Vec<ValidationError> {
        validate_tool_list(tool_names, self.ctx)
    }

    /// Validate profile references in the workflow against the shared
    /// context.
    pub fn validate_profile_references(&self, profile_ids: &[String]) -> Vec<ValidationError> {
        wf_types::validate_profile_list(profile_ids, self.ctx)
    }
}

/// Validate that all hook `handler` names in the workflow definition are
/// present in the hook registry. Unknown handlers become errors.
fn validate_hook_handler_references(
    workflow: &WorkflowDefinition,
    hook_handler_registry: &HookHandlerRegistry,
    report: &mut wf_workflow::ReferenceClosureReport,
) {
    let Some(hooks) = workflow.hooks.as_ref() else {
        return;
    };
    for (idx, hook) in hooks.iter().enumerate() {
        if let Some(ref handler) = hook.handler {
            if !handler.is_empty() && !hook_handler_registry.contains(handler) {
                report.errors.push(wf_types::ValidationError::new(
                    format!("hooks[{idx}].handler"),
                    format!(
                        "Hook '{}' references handler '{}' which is not registered",
                        hook.hook_type, handler
                    ),
                ));
            }
        }
    }
}

/// Validate shape and graph structure only (draft-friendly, no external
/// references). Used by draft saves and internal checks.
pub fn validate_workflow(workflow: &WorkflowDefinition) -> crate::ApiResult<()> {
    wf_config::processor::workflow::validate_workflow_definition(workflow)
        .map_err(|e| ApiError::Validation(e.to_string()))?;

    let graph = definition_to_graph(workflow);
    wf_workflow::validation::GraphValidator::validate(graph)
        .map(|_| ())
        .map_err(|errors| {
            let detail = errors
                .iter()
                .map(|e| format!("{}: {}", e.field, e.message))
                .collect::<Vec<_>>()
                .join("; ");
            ApiError::Validation(format!(
                "workflow graph validation failed ({} error(s)): {}",
                errors.len(),
                detail
            ))
        })
}

/// Assemble the definition-time reference context from live registry
/// snapshots and stored workflows. Reuses the shared infrastructure context
/// for base identifier sets, then adds workflow graphs and trigger template
/// details required for publish-time closure checks. All sources are
/// memory-known state; no network or file access is performed.
pub async fn build_reference_context(ctx: &ApiContext) -> ValidationContext {
    let mut val_ctx = crate::infra::validation::build_validation_context(ctx).await;

    let mut workflow_graphs: HashMap<String, wf_types::workflow_execution::WorkflowGraphStructure> =
        HashMap::new();
    if let Ok(stored) = ctx.storage.workflow.list(None).await {
        for wf in &stored {
            workflow_graphs.insert(wf.id.to_string(), definition_to_graph(wf));
        }
    }
    // Registered templates are addressable subgraph children too; their
    // graphs join the closure set so nested references resolve the same way
    // stored workflows do.
    for id in ctx.registries.workflows.list() {
        if let Some(template) = ctx.registries.workflows.get(&id) {
            workflow_graphs.insert(id, definition_to_graph(&template.definition));
        }
    }
    // Ad-hoc executions register directly into the process-wide graph index
    // without touching storage or the template registry; their graphs join
    // the closure set so nested reference checks see the same universe that
    // existence checks (which already union the global index) see.
    for id in wf_workflow::registry::WorkflowRegistry::global()
        .graphs()
        .list()
    {
        if let std::collections::hash_map::Entry::Vacant(e) = workflow_graphs.entry(id) {
            if let Some(graph) =
                wf_workflow::registry::WorkflowRegistry::global().lookup_graph(e.key())
            {
                e.insert(graph);
            }
        }
    }
    val_ctx.workflow_graphs = workflow_graphs;

    for id in ctx.registries.trigger_templates.list() {
        if let Some(template) = ctx.registries.trigger_templates.get(&id) {
            val_ctx.trigger_templates.push((*template).clone());
        }
    }
    if let Ok(stored) = ctx.storage.trigger_template.list(None).await {
        for meta in &stored {
            val_ctx.trigger_ids.insert(meta.name.clone());
            if let (Some(condition_val), Some(action_val)) = (&meta.condition, &meta.action_config)
            {
                if let (Ok(condition), Ok(action)) = (
                    serde_json::from_value::<wf_types::trigger::TriggerCondition>(
                        condition_val.clone(),
                    ),
                    serde_json::from_value::<wf_types::trigger::TriggerAction>(action_val.clone()),
                ) {
                    val_ctx
                        .trigger_templates
                        .push(wf_types::trigger::TriggerTemplate {
                            name: meta.name.clone(),
                            description: meta.description.clone(),
                            condition: Some(condition),
                            action: Some(action),
                            enabled: Some(meta.enabled),
                            max_triggers: meta.max_triggers,
                            priority: meta.priority,
                            dispatch_mode: meta.dispatch_mode,
                            metadata: None,
                            created_at: meta.created_at,
                            updated_at: meta.updated_at,
                            create_checkpoint: None,
                            checkpoint_description_template: None,
                        });
                }
            }
        }
    }

    val_ctx
}

/// Formal validation: shape plus graph plus reference closure. Warnings
/// allow registration; errors reject it. Returns warnings on success.
pub async fn validate_workflow_for_publish(
    ctx: &ApiContext,
    workflow: &WorkflowDefinition,
) -> crate::ApiResult<Vec<wf_types::ValidationError>> {
    wf_config::processor::workflow::validate_workflow_definition(workflow)
        .map_err(|e| ApiError::Validation(e.to_string()))?;

    if let Some(ref config) = workflow.config {
        // Workflow-level initial prompts have no runtime consumer: execution
        // merges only limits and input defaults, node prompts read node
        // config, and rich assembly lives behind AGENT_LOOP nodes. Reject
        // set values instead of silently ignoring them so authors place
        // initial prompts where they actually run.
        let mut dormant = Vec::new();
        if config
            .initial_messages
            .as_ref()
            .is_some_and(|messages| !messages.is_empty())
        {
            dormant.push("initial_messages");
        }
        if config
            .system_prompt
            .as_ref()
            .is_some_and(|prompt| !prompt.trim().is_empty())
        {
            dormant.push("system_prompt");
        }
        if config.system_prompt_template_id.is_some() {
            dormant.push("system_prompt_template_id");
        }
        if config
            .system_prompt_template_variables
            .as_ref()
            .is_some_and(|variables| !variables.is_empty())
        {
            dormant.push("system_prompt_template_variables");
        }
        if config
            .static_contexts
            .as_ref()
            .is_some_and(|contexts| !contexts.is_empty())
        {
            dormant.push("static_contexts");
        }
        if !dormant.is_empty() {
            return Err(ApiError::Validation(format!(
                "workflow '{}' sets {} which no workflow runtime consumes; put initial prompts on nodes (LLM node system_prompt/messages, or an AGENT_LOOP node) instead",
                workflow.id,
                dormant.join(", ")
            )));
        }
    }

    let graph = definition_to_graph(workflow);

    // A variable node may name a durable task; an unregistered name would
    // otherwise only surface at execution, with the graph already stored.
    // Checked before the reference closure so the error points at the node
    // instead of the workflow as a whole.
    let durable_errors = crate::workflow::durable::validate_durable_task_references(ctx, workflow);
    if !durable_errors.is_empty() {
        let detail = durable_errors
            .iter()
            .map(|e| format!("{}: {}", e.field, e.message))
            .collect::<Vec<_>>()
            .join("; ");
        return Err(ApiError::Validation(format!(
            "durable task reference validation failed ({} error(s)): {}",
            durable_errors.len(),
            detail
        )));
    }

    let val_ctx = build_reference_context(ctx).await;
    let ref_ctx = val_ctx_to_reference_context(&val_ctx);
    match wf_workflow::validation::GraphValidator::validate_with_reference_context(graph, &ref_ctx)
    {
        Ok((_, warnings)) => {
            let tool_report = validate_workflow_tool_lists(
                &workflow.id.to_string(),
                workflow.available_tools.as_ref(),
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

            let mut handler_report = wf_workflow::ReferenceClosureReport::default();
            if let Some(ref hook_handler_registry) = ctx.hook_handler_registry {
                validate_hook_handler_references(
                    workflow,
                    hook_handler_registry.as_ref(),
                    &mut handler_report,
                );
            }
            if !handler_report.errors.is_empty() {
                let detail = handler_report
                    .errors
                    .iter()
                    .map(|e| format!("{}: {}", e.field, e.message))
                    .collect::<Vec<_>>()
                    .join("; ");
                return Err(ApiError::Validation(format!(
                    "hook handler validation failed ({} error(s)): {}",
                    handler_report.errors.len(),
                    detail
                )));
            }

            let mut warnings = warnings;
            warnings.extend(tool_report.warnings);
            warnings.extend(handler_report.warnings);
            Ok(warnings)
        }
        Err(errors) => {
            let detail = errors
                .iter()
                .map(|e| format!("{}: {}", e.field, e.message))
                .collect::<Vec<_>>()
                .join("; ");
            Err(ApiError::Validation(format!(
                "workflow reference closure failed ({} error(s)): {}",
                errors.len(),
                detail
            )))
        }
    }
}

/// Convert a ValidationContext to a ReferenceContext for compatibility
/// with the wf-workflow GraphValidator.
///
/// Single conversion point shared by `WorkflowValidator::validate_for_publish`
/// and the async `validate_workflow_for_publish`.
pub(crate) fn val_ctx_to_reference_context(val_ctx: &ValidationContext) -> ReferenceContext {
    let mut ref_ctx = ReferenceContext::new();

    for id in &val_ctx.profile_ids {
        ref_ctx.profile_ids.insert(id.clone());
    }
    for (id, format) in &val_ctx.profile_formats {
        ref_ctx.profile_formats.insert(id.clone(), format.clone());
    }
    for name in &val_ctx.tool_names {
        ref_ctx.tool_names.insert(name.clone());
    }
    for name in &val_ctx.disabled_tools {
        ref_ctx.disabled_tools.insert(name.clone());
    }
    for name in &val_ctx.script_names {
        ref_ctx.script_names.insert(name.clone());
    }
    for id in &val_ctx.workflow_ids {
        ref_ctx.workflow_ids.insert(id.clone());
    }
    for (id, graph) in &val_ctx.workflow_graphs {
        ref_ctx.workflow_graphs.insert(id.clone(), graph.clone());
    }
    for id in &val_ctx.trigger_ids {
        ref_ctx.trigger_ids.insert(id.clone());
    }
    for template in &val_ctx.trigger_templates {
        ref_ctx.trigger_templates.push(template.clone());
    }

    ref_ctx
}
