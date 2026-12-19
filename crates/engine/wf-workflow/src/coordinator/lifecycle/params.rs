use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;
use wf_execution_shared::hooks::types::HookDefinition;
use wf_types::node::StaticNodeType;
use wf_types::workflow_execution::{WorkflowExecutionOptions, WorkflowGraphStructure};

use crate::handler::NodeHandler;

use wf_resource::registry::ResourceRegistries;

pub struct WorkflowExecutionParams {
    pub execution_id: wf_types::Id,
    pub workflow_id: wf_types::Id,
    pub graph: WorkflowGraphStructure,
    pub options: WorkflowExecutionOptions,
    pub handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
    pub tool_registry: Arc<wf_tools::registry::ToolRegistry>,
    /// Shared resource registries injected into the execution context
    /// (template rendering in handlers; absent executions fall back to
    /// built-in texts).
    pub resource_registries: Option<Arc<ResourceRegistries>>,
    pub input: Option<Value>,
    pub hooks: Vec<HookDefinition>,
    /// Optional variable declarations for input defaults and typed checks.
    /// `None` keeps the historical unchecked behavior for definitions
    /// without declarations.
    pub variables: Option<Vec<wf_types::workflow_execution::VariableDefinition>>,
    /// Per-run prompt-update confirmation handler. Wins over the
    /// lifecycle-installed handler when set; `None` keeps the
    /// lifecycle default (registry wait, then snapshot deferral).
    pub prompt_update_handler:
        Option<Arc<dyn wf_execution_shared::agent_prompt::PromptUpdateHandler>>,
}

/// Inputs shared by every resume and time-travel entry point. Bundling
/// them keeps the coordinator surface at two arguments (the lookup key
/// plus this struct) instead of repeating the same seven parameters on
/// every function.
#[derive(Clone)]
pub struct ResumeWorkflowParams {
    pub workflow_id: wf_types::Id,
    pub graph: WorkflowGraphStructure,
    pub handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
    pub tool_registry: Arc<wf_tools::registry::ToolRegistry>,
    pub hooks: Vec<HookDefinition>,
    /// Optional variable declarations for input defaults and typed checks.
    /// `None` keeps the historical unchecked behavior.
    pub variables: Option<Vec<wf_types::workflow_execution::VariableDefinition>>,
}
