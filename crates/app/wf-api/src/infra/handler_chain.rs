use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use wf_execution_shared::context::ExecutorContext;
use wf_execution_shared::context::NodeExecutionResult as NodeHandlerResult;
use wf_execution_shared::error::ExecutionSharedResult;
use wf_execution_shared::middleware::MiddlewarePort;
use wf_types::node::StaticNodeType;
use wf_types::workflow_execution::WorkflowExecutionOptions;
use wf_workflow::error::WorkflowError;
use wf_workflow::handler::NodeHandler;
use wf_workflow::WorkflowCoordinator;

use crate::infra::error::ApiResult;

/// Plugin-agnostic node executor. Implemented by `wf-runtime` over
/// `wf_plugin::PluginNodeHandler`; keeping the trait here lets `wf-api`
/// consume plugin contributions without depending on `wf-plugin`.
#[async_trait]
pub trait PluginNodeExecutor: Send + Sync {
    /// Execute a plugin node. `node_id` / `inputs` / `config` mirror the
    /// fields of the engine's node execution context.
    async fn execute(&self, node_id: &str, inputs: &Value, config: &Value) -> ApiResult<Value>;
}

/// Contribution source injected by `wf-runtime`. The handler resolution chain
/// in [`crate::infra::context::ApiContext`] reads plugin contributions through this
/// trait (builtin → plugin → template fallback) without a `wf-plugin`
/// dependency.
pub trait PluginHandlerSource: Send + Sync {
    /// Look up a plugin node executor registered under `type_name`.
    fn node_executor(&self, type_name: &str) -> Option<Arc<dyn PluginNodeExecutor>>;

    /// All node type names with a plugin-registered executor.
    fn plugin_node_types(&self) -> Vec<String> {
        Vec::new()
    }

    /// Names of plugin-contributed LLM providers (backing
    /// `LlmFormat::Custom(name)` resolution through the host codec
    /// registry once bridged).
    fn llm_provider_names(&self) -> Vec<String> {
        Vec::new()
    }

    /// Event types with at least one plugin-registered event handler
    /// (dispatched by the plugin engine's event tasks).
    fn event_handler_event_types(&self) -> Vec<String> {
        Vec::new()
    }

    /// Declarative persistent directory policies contributed by active
    /// plugins. Each entry is the raw manifest declaration; the host parses
    /// and validates it against its own upper bounds before use.
    fn workspace_directory_policies(&self) -> Vec<serde_json::Value> {
        Vec::new()
    }

    /// Plugin middleware port: one adapter over the plugin-side onion chain.
    ///
    /// `None` means no plugin engine is wired, so every injection point is a
    /// no-op. The port returns the rewritten body and hides the chain (and
    /// therefore plugin priority) from the engine.
    fn middleware_port(&self) -> Option<Arc<dyn MiddlewarePort>> {
        None
    }

    /// Versioned CLI snapshot (commands, completions, settings, tool
    /// summaries, Markdown rules) published to shells. Empty by default
    /// so plugin-less servers behave builtin-only without any wiring.
    fn cli_snapshot(&self) -> wf_types::cli::CliSnapshot {
        wf_types::cli::CliSnapshot::empty()
    }
}

/// No-op contribution source; the default when no plugin engine is wired.
pub struct NoopPluginHandlerSource;

impl PluginHandlerSource for NoopPluginHandlerSource {
    fn node_executor(&self, _type_name: &str) -> Option<Arc<dyn PluginNodeExecutor>> {
        None
    }
}

/// Canonical SCREAMING_SNAKE_CASE name of a static node type (mirrors the
/// serde representation used by the workflow graph and plugin registries).
pub fn node_type_name(node_type: &StaticNodeType) -> String {
    node_type.canonical_name().to_string()
}

/// Adapter turning a [`PluginNodeExecutor`] into an engine [`NodeHandler`].
pub struct PluginNodeAdapter {
    executor: Arc<dyn PluginNodeExecutor>,
    node_type: StaticNodeType,
}

impl PluginNodeAdapter {
    pub fn new(executor: Arc<dyn PluginNodeExecutor>, node_type: StaticNodeType) -> Self {
        Self {
            executor,
            node_type,
        }
    }
}

#[async_trait]
impl NodeHandler for PluginNodeAdapter {
    fn node_type(&self) -> StaticNodeType {
        self.node_type.clone()
    }

    async fn execute(
        &self,
        ctx: &mut wf_execution_shared::context::NodeExecutionContext,
    ) -> ExecutionSharedResult<NodeHandlerResult> {
        let inputs = ctx.input.clone();
        let config = ctx.node_config.clone().unwrap_or(Value::Null);
        match self.executor.execute(&ctx.node_id, &inputs, &config).await {
            Ok(output) => Ok(NodeHandlerResult {
                output,
                next_node_ids: Vec::new(),
                metadata: HashMap::new(),
            }),
            Err(err) => Err(WorkflowError::NodeExecutionFailed {
                node_id: ctx.node_id.clone(),
                reason: format!("plugin node error: {err}"),
            }
            .into()),
        }
    }
}

/// Template-fallback handler: executes a workflow registered under a stored
/// node template id as a subgraph. Serves the third tier of the resolution
/// chain — a node whose type has no builtin handler can be backed by a stored
/// node template.
pub struct TemplateSubgraphHandler {
    workflow_id: String,
    graph: wf_types::workflow_execution::WorkflowGraphStructure,
    handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
}

impl TemplateSubgraphHandler {
    pub fn new(
        workflow_id: String,
        graph: wf_types::workflow_execution::WorkflowGraphStructure,
        handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
    ) -> Self {
        Self {
            workflow_id,
            graph,
            handlers,
        }
    }
}

#[async_trait]
impl NodeHandler for TemplateSubgraphHandler {
    fn node_type(&self) -> StaticNodeType {
        StaticNodeType::Subgraph
    }

    async fn execute(
        &self,
        ctx: &mut wf_execution_shared::context::NodeExecutionContext,
    ) -> ExecutionSharedResult<NodeHandlerResult> {
        let options = WorkflowExecutionOptions {
            policy_pause: None,
            file_scope: ctx.file_scope.inner.clone().map(|resolved| {
                wf_types::config::file_scope::ExecutionFileScope {
                    conflict_mode_overrides: None,
                    enabled: Some(resolved.enabled),
                    read_prefixes: Some(resolved.read_prefixes.clone()),
                    write_prefixes: Some(resolved.write_prefixes.clone()),
                    checkpoint_prefixes: Some(resolved.checkpoint_prefixes.clone()),
                    untracked_write_prefixes: Some(resolved.untracked_write_prefixes.clone()),
                    workdir: resolved.workdir.clone(),
                    checkpoint_ignore_patterns: if resolved.checkpoint_ignore_patterns.is_empty() {
                        None
                    } else {
                        Some(resolved.checkpoint_ignore_patterns.clone())
                    },
                    checkpoint_force_include_prefixes: if resolved
                        .checkpoint_force_include_prefixes
                        .is_empty()
                    {
                        None
                    } else {
                        Some(resolved.checkpoint_force_include_prefixes.clone())
                    },
                }
            }),
            input: Some(ctx.input.clone()),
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

        let event_bus = ctx.event_bus.clone();
        let tool_registry = ctx
            .tool_registry
            .clone()
            .unwrap_or_else(|| Arc::new(wf_tools::registry::ToolRegistry::new()));

        let child_id = wf_types::Id::new();
        let mut exec_ctx = ExecutorContext::new(
            child_id.clone(),
            wf_types::Id::from(self.workflow_id.clone()),
            event_bus,
            tool_registry,
            options,
        );
        if let Some(parent) = ctx.hierarchy_manager.clone() {
            let child_manager = parent
                .derive_child(child_id, wf_types::execution::ExecutionType::Workflow, None)
                .map_err(|e| {
                    wf_execution_shared::error::ExecutionSharedError::StateError(e.to_string())
                })?;
            exec_ctx = exec_ctx.with_hierarchy_manager(child_manager);
        }
        if let Some(metrics) = &ctx.metrics {
            exec_ctx = exec_ctx.with_metrics(metrics.clone());
        }
        if let Some(regs) = &ctx.resource_registries {
            exec_ctx = exec_ctx.with_resource_registries(regs.clone());
        }
        exec_ctx.hook_handler_registry = ctx.hook_handler_registry.clone();

        let mut coordinator =
            WorkflowCoordinator::new(exec_ctx, self.graph.clone(), self.handlers.clone())?;
        let output = coordinator.execute().await?;

        Ok(NodeHandlerResult {
            output,
            next_node_ids: Vec::new(),
            metadata: HashMap::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_execution_shared::context::NodeExecutionContext;

    struct EchoExecutor(Value);

    #[async_trait]
    impl PluginNodeExecutor for EchoExecutor {
        async fn execute(
            &self,
            _node_id: &str,
            inputs: &Value,
            _config: &Value,
        ) -> ApiResult<Value> {
            Ok(if self.0 == Value::Null {
                inputs.clone()
            } else {
                self.0.clone()
            })
        }
    }

    fn make_context(node_type: StaticNodeType, input: Value) -> NodeExecutionContext {
        NodeExecutionContext::new(
            wf_types::Id::new(),
            "n-plugin".into(),
            node_type,
            input,
            Arc::new(dashmap::DashMap::new()),
        )
    }

    #[tokio::test]
    async fn plugin_adapter_forwards_to_executor() {
        let adapter =
            PluginNodeAdapter::new(Arc::new(EchoExecutor(Value::Null)), StaticNodeType::Llm);
        assert_eq!(adapter.node_type(), StaticNodeType::Llm);

        let mut ctx = make_context(StaticNodeType::Llm, serde_json::json!({"x": 1}));
        let result = adapter.execute(&mut ctx).await.unwrap();
        assert_eq!(result.output, serde_json::json!({"x": 1}));
    }

    #[tokio::test]
    async fn plugin_adapter_maps_failure_to_workflow_error() {
        struct Failing;
        #[async_trait]
        impl PluginNodeExecutor for Failing {
            async fn execute(&self, _n: &str, _i: &Value, _c: &Value) -> ApiResult<Value> {
                Err(crate::ApiError::execution("boom"))
            }
        }
        let adapter = PluginNodeAdapter::new(Arc::new(Failing), StaticNodeType::Script);
        let mut ctx = make_context(StaticNodeType::Script, Value::Null);
        let err = match adapter.execute(&mut ctx).await {
            Ok(_) => panic!("failing executor must error"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("boom"));
    }

    #[test]
    fn node_type_name_uses_screaming_snake_case() {
        assert_eq!(node_type_name(&StaticNodeType::Llm), "LLM");
        assert_eq!(node_type_name(&StaticNodeType::AgentLoop), "AGENT_LOOP");
    }
}
