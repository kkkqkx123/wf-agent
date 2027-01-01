//! Workflow domain APIs: definitions, builders, composition, execution,
//! iteration, execution graph/state analysis, approvals and checkpointing.

pub mod acceptance;
pub mod agent_loops;
pub mod approval;
pub mod assembly;
pub mod builder;
pub mod composition;
pub mod definition;
pub mod directory_policy;
pub mod draft;
pub mod durable;
pub mod execution;
pub mod execution_builder;
pub mod execution_graph;
pub mod execution_state;
pub mod graph_query;
pub mod import_export;
pub mod iteration;
pub mod node_builder;
pub mod search;
pub mod summary;
pub mod tool_approval_handler;
pub mod validation;
pub mod variable;
pub mod variable_injection;
pub mod version;
pub mod versioning;
pub mod workflow_execution;
pub mod workflow_iteration;

pub use agent_loops::*;
pub use assembly::{
    assembly_flavors, create_assembled_workflow, expand_assembly, preview_assembly, AssemblyFlavor,
    AssemblyFlavorView, AssemblyOutcome,
};

pub use definition::{
    carry_metadata, clone_workflow, delete_workflow, derive_workflow_from_template, get_workflow,
    library_entry, library_facts, list_workflows, publish_workflow, replace_workflow,
    replace_workflow_with_impact, reset_workflow_layout, rollback_workflow, save_workflow,
    save_workflow_layout,
    save_workflow_with_impact, set_published, unpublish_workflow, update_workflow_metadata,
    upsert_workflow_registry, workflow_exists, LibraryFacts,
};
pub use durable::{
    create_durable_task_workflow, durable_task_references, expand_durable_task, list_durable_tasks,
    preview_durable_task, register_durable_task, validate_durable_task_references,
    DurableTaskCatalog, DurableTaskEntry, DurableTaskGraphOutcome,
};
pub use execution::{
    delete_execution, delete_execution_full, get_execution, list_executions, save_execution,
    update_execution_status,
};
pub use import_export::{
    export_workflow, export_workflow_json, export_workflows, import_workflow, import_workflow_json,
    import_workflows,
};
pub use search::{
    get_workflow_by_name, get_workflows_by_author, get_workflows_by_category,
    get_workflows_by_tags, search_workflows, WorkflowSearchOptions,
};
pub use summary::{to_summary, workflow_summaries, WorkflowSummary};
pub use validation::{validate_workflow, WorkflowValidator};
pub use variable::{
    convert_type, create_store, eval_expression, get_variable, has_variable, list_variables,
    remove_variable, set_variable, ExpressionResult,
};
pub use variable_injection::{
    list_variable_injections, remove_variable_injection, submit_variable_injection,
};
pub use version::{
    delete_workflow_version, get_workflow_version, list_workflow_versions, save_workflow_version,
};
pub use versioning::{
    auto_increment_version, create_versioned_update, VersionStrategy, WorkflowChanges,
};
pub use wf_types::{
    ExecutionStatus, WorkflowDefinition as WfWorkflowDefinition, WorkflowExecution,
};
