use std::collections::HashMap;

use serde_json::Value;
use wf_metrics::MetricsRegistry;
use wf_resource::registry::ResourceRegistries;
use wf_tools::registry::ToolRegistry;

/// Narrow variable access shared by the workflow variable table and the
/// direct path input context.
pub trait VariableSource {
    fn get_variable(&self, name: &str) -> Option<Value>;
}

impl VariableSource for HashMap<String, Value> {
    fn get_variable(&self, name: &str) -> Option<Value> {
        self.get(name).cloned()
    }
}

impl VariableSource for dashmap::DashMap<String, Value> {
    fn get_variable(&self, name: &str) -> Option<Value> {
        self.get(name).map(|v| v.clone())
    }
}

impl VariableSource for std::sync::Arc<dashmap::DashMap<String, Value>> {
    fn get_variable(&self, name: &str) -> Option<Value> {
        self.get(name).map(|v| v.clone())
    }
}

impl crate::context::NodeExecutionContext {
    fn variable_source_get(&self, name: &str) -> Option<Value> {
        self.variables.get(name).map(|v| v.clone())
    }
}

impl VariableSource for crate::context::NodeExecutionContext {
    fn get_variable(&self, name: &str) -> Option<Value> {
        self.variable_source_get(name)
    }
}

/// Environment the assembly reads through: resource templates, tool state
/// for skill and MCP enrichment, metrics for template observability, and
/// the host-resolved prompt adoption policy for task boundaries.
pub struct PromptEnvironment<'a> {
    pub resource_registries: Option<&'a ResourceRegistries>,
    pub tool_registry: Option<&'a ToolRegistry>,
    pub metrics: Option<&'a MetricsRegistry>,
    pub prompt_update_policy: wf_types::config::prompt_update::PromptUpdatePolicy,
    /// Skip stable-header rendering (frozen-header cache hits in
    /// workflow execution): runtime declarations and volatile inputs
    /// are still assembled, but no template render or instruction
    /// file read happens for the header itself.
    pub skip_stable_header: bool,
}

impl<'a> PromptEnvironment<'a> {
    pub fn new(
        resource_registries: Option<&'a ResourceRegistries>,
        tool_registry: Option<&'a ToolRegistry>,
        metrics: Option<&'a MetricsRegistry>,
    ) -> Self {
        Self {
            resource_registries,
            tool_registry,
            metrics,
            prompt_update_policy: wf_types::config::prompt_update::PromptUpdatePolicy::default(),
            skip_stable_header: false,
        }
    }

    pub fn empty() -> Self {
        Self {
            resource_registries: None,
            tool_registry: None,
            metrics: None,
            prompt_update_policy: wf_types::config::prompt_update::PromptUpdatePolicy::default(),
            skip_stable_header: false,
        }
    }

    /// Attach the host-resolved prompt adoption policy. Callers that
    /// resolve an `Ask` decision themselves (async boundaries) pass
    /// Ask here so synchronous assembly keeps the active header; the
    /// approved candidate lands through the adoption helper.
    /// Mark stable-header rendering as skippable for this assembly.
    pub fn with_skip_stable_header(mut self, skip: bool) -> Self {
        self.skip_stable_header = skip;
        self
    }

    pub fn with_prompt_update_policy(
        mut self,
        policy: wf_types::config::prompt_update::PromptUpdatePolicy,
    ) -> Self {
        self.prompt_update_policy = policy;
        self
    }

    pub(super) fn template_metrics(
        &self,
    ) -> Option<std::sync::Arc<wf_metrics::TemplateMetricsCollector>> {
        self.metrics.map(|m| m.template())
    }
}
