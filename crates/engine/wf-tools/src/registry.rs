use async_trait::async_trait;
use dashmap::DashMap;
use std::sync::Arc;
use wf_core::registry::Registry;

use crate::callback::ExecutionCallback;
use crate::error::{ToolError, ToolResult};
use crate::executor::{
    register_default_builtin_handlers, BuiltinExecutor, BuiltinToolHandler, InstanceFactory,
    McpExecutor, RestExecutor, StatefulExecutor, StatelessAsyncHandler, StatelessExecutor,
    StatelessHandler, ToolExecutor, ToolExecutorExt,
};
use crate::mcp::connection::McpConnectionManager;
use wf_types::tool::ToolType;
use wf_types::Id;

type ExecutorFactory =
    Arc<dyn Fn(&wf_types::tool::Tool) -> ToolResult<Arc<dyn ToolExecutor>> + Send + Sync>;

#[async_trait]
pub trait ToolStorage: Send + Sync {
    async fn load_tools(&self) -> ToolResult<Vec<wf_types::tool::Tool>>;
    async fn save_tool(&self, tool: &wf_types::tool::Tool) -> ToolResult<()>;
    async fn delete_tool(&self, tool_id: &str) -> ToolResult<()>;
}

/// Runtime wiring injected into a [`ToolRegistry`].
///
/// Skill loader, MCP/ACP connection managers, shell config, sandbox runtime,
/// metrics collector and the builtin execution callback are runtime services
/// rather than tool-definition state. Keeping them in one shared context lets
/// [`ToolRegistry`] stay focused on storing tools and resolving executors,
/// while every executor factory reads a single service handle instead of
/// capturing each slot separately.
#[derive(Default)]
pub struct ToolServices {
    builtin_callback: std::sync::Mutex<Option<Arc<dyn ExecutionCallback>>>,
    skill_loader: std::sync::Mutex<Option<Arc<crate::skill::SkillLoader>>>,
    mcp_manager: std::sync::Mutex<Option<Arc<McpConnectionManager>>>,
    acp_manager: std::sync::Mutex<Option<Arc<wf_acp::AcpConnectionManager>>>,
    shell_config: std::sync::Mutex<Option<Arc<wf_shell::config::ShellToolConfig>>>,
    sandbox: std::sync::Mutex<Option<Arc<wf_sandbox::SandboxRuntime>>>,
    tool_metrics: std::sync::Mutex<Option<Arc<wf_metrics::ToolMetricsCollector>>>,
}

impl ToolServices {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_builtin_callback(&self, callback: Arc<dyn ExecutionCallback>) {
        *wf_common::lock::lock_ok(self.builtin_callback.lock()) = Some(callback);
    }

    pub fn builtin_callback(&self) -> Option<Arc<dyn ExecutionCallback>> {
        wf_common::lock::lock_ok(self.builtin_callback.lock()).clone()
    }

    pub fn set_skill_loader(&self, loader: Arc<crate::skill::SkillLoader>) {
        *wf_common::lock::lock_ok(self.skill_loader.lock()) = Some(loader);
    }

    pub fn skill_loader(&self) -> Option<Arc<crate::skill::SkillLoader>> {
        wf_common::lock::lock_ok(self.skill_loader.lock()).clone()
    }

    pub fn set_mcp_manager(&self, manager: Arc<McpConnectionManager>) {
        *wf_common::lock::lock_ok(self.mcp_manager.lock()) = Some(manager);
    }

    pub fn mcp_manager(&self) -> Option<Arc<McpConnectionManager>> {
        wf_common::lock::lock_ok(self.mcp_manager.lock()).clone()
    }

    pub fn set_acp_manager(&self, manager: Arc<wf_acp::AcpConnectionManager>) {
        *wf_common::lock::lock_ok(self.acp_manager.lock()) = Some(manager);
    }

    pub fn acp_manager(&self) -> Option<Arc<wf_acp::AcpConnectionManager>> {
        wf_common::lock::lock_ok(self.acp_manager.lock()).clone()
    }

    pub fn set_shell_config(&self, config: Arc<wf_shell::config::ShellToolConfig>) {
        *wf_common::lock::lock_ok(self.shell_config.lock()) = Some(config);
    }

    pub fn shell_config(&self) -> Option<Arc<wf_shell::config::ShellToolConfig>> {
        wf_common::lock::lock_ok(self.shell_config.lock()).clone()
    }

    pub fn set_sandbox(&self, runtime: Arc<wf_sandbox::SandboxRuntime>) {
        *wf_common::lock::lock_ok(self.sandbox.lock()) = Some(runtime);
    }

    pub fn sandbox(&self) -> Option<Arc<wf_sandbox::SandboxRuntime>> {
        wf_common::lock::lock_ok(self.sandbox.lock()).clone()
    }

    pub fn set_tool_metrics(&self, metrics: Arc<wf_metrics::ToolMetricsCollector>) {
        *wf_common::lock::lock_ok(self.tool_metrics.lock()) = Some(metrics);
    }

    pub fn tool_metrics(&self) -> Option<Arc<wf_metrics::ToolMetricsCollector>> {
        wf_common::lock::lock_ok(self.tool_metrics.lock()).clone()
    }
}

/// Stores tool definitions and resolves their executors.
///
/// Runtime service dependencies live in [`ToolServices`]; only the tool table,
/// executor factories and handler maps stay on the registry itself.
pub struct ToolRegistry {
    executors: DashMap<ToolType, ExecutorFactory>,
    tools: DashMap<Id, wf_types::tool::Tool>,
    stateless_handlers: Arc<DashMap<String, StatelessHandler>>,
    stateless_async_handlers: Arc<DashMap<String, StatelessAsyncHandler>>,
    stateful_factories: Arc<DashMap<String, InstanceFactory>>,
    builtin_handlers: Arc<DashMap<String, Arc<dyn BuiltinToolHandler>>>,
    services: Arc<ToolServices>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        let stateless_handlers = Arc::new(DashMap::new());
        let stateless_async_handlers: Arc<DashMap<String, StatelessAsyncHandler>> =
            Arc::new(DashMap::new());
        let stateful_factories = Arc::new(DashMap::new());
        let sl_handlers = stateless_handlers.clone();
        let sl_async_handlers = stateless_async_handlers.clone();
        let sf_factories = stateful_factories.clone();
        let builtin_handlers: Arc<DashMap<String, Arc<dyn BuiltinToolHandler>>> =
            Arc::new(DashMap::new());
        register_default_builtin_handlers(&builtin_handlers);
        let services = Arc::new(ToolServices::new());
        let registry = Self {
            executors: DashMap::new(),
            tools: DashMap::new(),
            stateless_handlers,
            stateless_async_handlers,
            stateful_factories,
            builtin_handlers,
            services,
        };
        registry.register_defaults_shared(sl_handlers, sl_async_handlers, sf_factories);
        registry
    }

    pub fn stateless_handlers(&self) -> &Arc<DashMap<String, StatelessHandler>> {
        &self.stateless_handlers
    }

    pub fn register_stateless_handler(&self, tool_id: &str, handler: StatelessHandler) {
        self.stateless_handlers.insert(tool_id.to_string(), handler);
    }

    pub fn register_stateless_async_handler(&self, tool_id: &str, handler: StatelessAsyncHandler) {
        self.stateless_async_handlers
            .insert(tool_id.to_string(), handler);
    }

    pub fn unregister_stateless_handler(&self, tool_id: &str) {
        self.stateless_handlers.remove(tool_id);
        self.stateless_async_handlers.remove(tool_id);
    }

    /// Remove only the async override for one tool, keeping the sync
    /// local handler so the tool falls back to local execution.
    /// Proxy exit uses this: async handlers take precedence over sync
    /// ones, so dropping the async entry restores local behavior.
    pub fn unregister_stateless_async_handler(&self, tool_id: &str) {
        self.stateless_async_handlers.remove(tool_id);
    }

    pub fn stateful_factories(&self) -> &Arc<DashMap<String, InstanceFactory>> {
        &self.stateful_factories
    }

    pub fn register_stateful_factory(&self, tool_id: &str, factory: InstanceFactory) {
        self.stateful_factories.insert(tool_id.to_string(), factory);
    }

    pub fn unregister_stateful_factory(&self, tool_id: &str) {
        self.stateful_factories.remove(tool_id);
    }

    pub fn builtin_handlers(&self) -> &Arc<DashMap<String, Arc<dyn BuiltinToolHandler>>> {
        &self.builtin_handlers
    }

    /// Register a builtin tool handler. A later registration for the same
    /// tool name replaces the earlier one.
    pub fn register_builtin_handler(&self, tool_id: &str, handler: Arc<dyn BuiltinToolHandler>) {
        self.builtin_handlers.insert(tool_id.to_string(), handler);
    }

    pub fn unregister_builtin_handler(&self, tool_id: &str) {
        self.builtin_handlers.remove(tool_id);
    }

    pub fn set_builtin_callback(&self, callback: Arc<dyn ExecutionCallback>) {
        self.services.set_builtin_callback(callback);
    }

    pub fn set_skill_loader(&self, loader: Arc<crate::skill::SkillLoader>) {
        self.services.set_skill_loader(loader);
    }

    pub fn skill_loader(&self) -> Option<Arc<crate::skill::SkillLoader>> {
        self.services.skill_loader()
    }

    /// Inject the shared MCP connection manager into the Mcp executor
    /// factory. All MCP tools executed through this registry then share the
    /// manager's server connections.
    pub fn set_mcp_manager(&self, manager: Arc<McpConnectionManager>) {
        self.services.set_mcp_manager(manager);
    }

    pub fn mcp_manager(&self) -> Option<Arc<McpConnectionManager>> {
        self.services.mcp_manager()
    }

    /// Inject the shared ACP connection manager. All `call_external_agent`
    /// executions through this registry then share its agent connections.
    pub fn set_acp_manager(&self, manager: Arc<wf_acp::AcpConnectionManager>) {
        self.services.set_acp_manager(manager);
    }

    pub fn acp_manager(&self) -> Option<Arc<wf_acp::AcpConnectionManager>> {
        self.services.acp_manager()
    }

    /// Inject the runtime-resolved shell configuration shared with ACP
    /// host constructions.
    pub fn set_shell_config(&self, config: Arc<wf_shell::config::ShellToolConfig>) {
        self.services.set_shell_config(config);
    }

    pub fn shell_config(&self) -> Option<Arc<wf_shell::config::ShellToolConfig>> {
        self.services.shell_config()
    }

    /// Inject the shared sandbox runtime used by ACP host terminals.
    pub fn set_sandbox(&self, runtime: Arc<wf_sandbox::SandboxRuntime>) {
        self.services.set_sandbox(runtime);
    }

    pub fn sandbox(&self) -> Option<Arc<wf_sandbox::SandboxRuntime>> {
        self.services.sandbox()
    }

    /// Attach the unified tool metrics collector. Executions record call
    /// start, completion and error into it; absent collectors add zero
    /// overhead and keep every non-metrics path unchanged.
    pub fn set_tool_metrics(&self, metrics: Arc<wf_metrics::ToolMetricsCollector>) {
        self.services.set_tool_metrics(metrics);
    }

    pub fn tool_metrics(&self) -> Option<Arc<wf_metrics::ToolMetricsCollector>> {
        self.services.tool_metrics()
    }

    fn register_defaults_shared(
        &self,
        sl_handlers: Arc<DashMap<String, StatelessHandler>>,
        sl_async_handlers: Arc<DashMap<String, StatelessAsyncHandler>>,
        sf_factories: Arc<DashMap<String, InstanceFactory>>,
    ) {
        let h = sl_handlers.clone();
        let ah = sl_async_handlers.clone();
        self.register_executor(
            ToolType::Stateless,
            Arc::new(move |_tool| {
                Ok(Arc::new(
                    StatelessExecutor::from_tool_config_shared(h.clone())
                        .with_async_handlers(ah.clone()),
                ))
            }),
        );
        let f = sf_factories.clone();
        self.register_executor(
            ToolType::Stateful,
            Arc::new(move |_tool| Ok(Arc::new(StatefulExecutor::new_shared(f.clone())))),
        );
        self.register_executor(
            ToolType::Rest,
            Arc::new(|_tool| {
                RestExecutor::new().map(|executor| Arc::new(executor) as Arc<dyn ToolExecutor>)
            }),
        );
        let services = self.services.clone();
        let builtin_handlers = self.builtin_handlers.clone();
        self.register_executor(
            ToolType::BuiltIn,
            Arc::new(move |_tool| {
                let cb = services.builtin_callback();
                let loader = services.skill_loader();
                let acp = services.acp_manager();
                let mcp = services.mcp_manager();
                let shell = services.shell_config();
                let sandbox = services.sandbox();
                Ok(Arc::new(
                    BuiltinExecutor::new_shared(builtin_handlers.clone(), cb, loader)
                        .with_acp_manager(acp)
                        .with_mcp_manager(mcp)
                        .with_shell_config(shell)
                        .with_sandbox(sandbox),
                ))
            }),
        );
        let mcp_services = self.services.clone();
        self.register_executor(
            ToolType::Mcp,
            Arc::new(move |tool| {
                let mut executor = McpExecutor::from_tool_config(tool)?;
                if let Some(manager) = mcp_services.mcp_manager() {
                    executor = executor.with_connection_manager((*manager).clone());
                }
                Ok(Arc::new(executor))
            }),
        );
    }

    pub fn register_executor(&self, tool_type: ToolType, factory: ExecutorFactory) {
        self.executors.insert(tool_type, factory);
    }

    pub fn register_tool(&self, tool: wf_types::tool::Tool) {
        self.tools.insert(tool.id.clone(), tool);
    }

    /// Register a tool, returning the old tool if one with the same id existed.
    pub fn register_tool_or_replace(
        &self,
        tool: wf_types::tool::Tool,
    ) -> Option<wf_types::tool::Tool> {
        self.tools.insert(tool.id.clone(), tool)
    }

    pub fn get_tool(&self, tool_id: &str) -> Option<wf_types::tool::Tool> {
        self.tools.get(tool_id).map(|t| t.clone())
    }

    pub fn remove_tool(&self, tool_id: &str) -> Option<wf_types::tool::Tool> {
        self.tools.remove(tool_id).map(|(_, t)| t)
    }

    pub fn list_tools(&self) -> Vec<wf_types::tool::Tool> {
        self.tools
            .iter()
            .map(|entry| entry.value().clone())
            .collect()
    }

    pub fn list_tools_by_type(&self, tool_type: &ToolType) -> Vec<wf_types::tool::Tool> {
        self.tools
            .iter()
            .filter(|entry| &entry.value().tool_type == tool_type)
            .map(|entry| entry.value().clone())
            .collect()
    }

    pub fn get_executor(&self, tool: &wf_types::tool::Tool) -> ToolResult<Arc<dyn ToolExecutor>> {
        let factory = self.executors.get(&tool.tool_type).ok_or_else(|| {
            ToolError::NotFound(format!(
                "No executor registered for tool type: {:?}",
                tool.tool_type
            ))
        })?;
        (factory)(tool)
    }

    pub async fn execute_tool(
        &self,
        tool_id: &str,
        parameters: &serde_json::Value,
        options: &wf_types::tool::ToolExecutionOptions,
        context: &crate::executor::trait_def::ToolExecutionContext,
    ) -> ToolResult<wf_types::tool::ToolExecutionResult> {
        let tool_metrics = self.tool_metrics();
        let parameter_size = parameters.to_string().len() as u64;
        if let Some(ref metrics) = tool_metrics {
            metrics.record_tool_call_start(tool_id);
        }
        let start = std::time::Instant::now();

        let tool = self
            .get_tool(tool_id)
            .ok_or_else(|| ToolError::NotFound(tool_id.to_string()));
        let tool = match tool {
            Ok(tool) => tool,
            Err(e) => {
                if let Some(ref metrics) = tool_metrics {
                    metrics.record_tool_call_error(tool_id, "not_found");
                }
                return Err(e);
            }
        };

        if tool.enabled == Some(false) {
            if let Some(ref metrics) = tool_metrics {
                metrics.record_tool_call_error(tool_id, "disabled");
            }
            return Err(ToolError::ExecutionFailed {
                tool_id: tool_id.to_string(),
                reason: "Tool is disabled".into(),
            });
        }

        let executor = match self.get_executor(&tool) {
            Ok(executor) => executor,
            Err(e) => {
                if let Some(ref metrics) = tool_metrics {
                    metrics.record_tool_call_error(tool_id, "no_executor");
                }
                return Err(e);
            }
        };
        let duration_ms = || start.elapsed().as_millis() as f64;
        match executor
            .execute_with_timeout(&tool, parameters, options, context)
            .await
        {
            Ok(result) => {
                // Central taint marking: a successful sensitive read taints
                // the execution tracker carried by the context, after the
                // tool ran, so only later calls see the labels. Marking
                // here (not per tool) covers file tools, shell reads and
                // MCP resources — including inner calls through the
                // `general` proxy dispatch — through one path.
                if result.success {
                    crate::approval::taint::mark_from_call(
                        &context.taint,
                        &tool.name,
                        tool.metadata.as_ref().and_then(|m| m.risk_level),
                        parameters,
                        result.result.as_ref(),
                    );
                }
                if let Some(ref metrics) = tool_metrics {
                    let result_size = result
                        .result
                        .as_ref()
                        .map(|v| v.to_string().len() as u64)
                        .unwrap_or(0);
                    if result.success {
                        metrics.record_tool_call_complete(
                            tool_id,
                            true,
                            duration_ms(),
                            parameter_size,
                            result_size,
                        );
                    } else {
                        metrics.record_tool_call_error(
                            tool_id,
                            result.error.as_deref().unwrap_or("failed"),
                        );
                    }
                }
                Ok(result)
            }
            Err(e) => {
                if let Some(ref metrics) = tool_metrics {
                    metrics.record_tool_call_error(tool_id, error_type(&e));
                }
                Err(e)
            }
        }
    }

    pub fn tool_count(&self) -> usize {
        self.tools.len()
    }

    pub fn clear(&self) {
        self.tools.clear();
    }

    pub fn search(&self, query: &str) -> Vec<wf_types::tool::Tool> {
        let query_lower = query.to_lowercase();
        self.tools
            .iter()
            .filter(|entry| {
                let tool = entry.value();
                tool.name.to_lowercase().contains(&query_lower)
                    || tool.description.to_lowercase().contains(&query_lower)
            })
            .map(|entry| entry.value().clone())
            .collect()
    }

    pub async fn initialize_from_storage(&self, storage: &dyn ToolStorage) -> ToolResult<()> {
        let tools = storage.load_tools().await?;
        for tool in tools {
            self.tools.insert(tool.id.clone(), tool);
        }
        Ok(())
    }

    pub async fn persist_tool(
        &self,
        tool: &wf_types::tool::Tool,
        storage: &dyn ToolStorage,
    ) -> ToolResult<()> {
        storage.save_tool(tool).await?;
        self.tools.insert(tool.id.clone(), tool.clone());
        Ok(())
    }

    pub async fn remove_tool_persistent(
        &self,
        tool_id: &str,
        storage: &dyn ToolStorage,
    ) -> ToolResult<Option<wf_types::tool::Tool>> {
        storage.delete_tool(tool_id).await?;
        Ok(self.remove_tool(tool_id))
    }
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Executor error classifier for tool metrics: maps each failure to a
/// low-cardinality error type label.
fn error_type(error: &ToolError) -> &'static str {
    match error {
        ToolError::NotFound(_) => "not_found",
        ToolError::ExecutionFailed { .. } => "execution_failed",
        ToolError::ValidationFailed(_) => "validation_failed",
        ToolError::Timeout { .. } => "timeout",
        ToolError::Cancelled { .. } => "cancelled",
        ToolError::RetryExhausted { .. } => "retry_exhausted",
        ToolError::McpError(_) => "mcp_error",
        ToolError::TransportError(_) => "transport_error",
        ToolError::ConnectionFailed { .. } => "connection_failed",
        ToolError::RestError { .. } => "rest_error",
        ToolError::HttpError(_) => "http_error",
        ToolError::Serialization(_) => "serialization_error",
        ToolError::Io(_) => "io_error",
        ToolError::CallbackNotRegistered(_) => "callback_not_registered",
        ToolError::Internal(_) => "internal_error",
        ToolError::ExecutionError(_) => "execution_error",
        ToolError::ScopeViolation { .. } => "scope_violation",
    }
}

// ── Registry<Tool> implementation ──

impl Registry<wf_types::tool::Tool> for ToolRegistry {
    fn get(&self, key: &str) -> Option<Arc<wf_types::tool::Tool>> {
        self.tools.get(key).map(|t| Arc::new(t.clone()))
    }

    fn has(&self, key: &str) -> bool {
        self.tools.contains_key(key)
    }

    fn list(&self) -> Vec<String> {
        self.tools.iter().map(|entry| entry.key().clone()).collect()
    }

    fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    fn len(&self) -> usize {
        self.tools.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_tool(id: &str, name: &str, tool_type: ToolType) -> wf_types::tool::Tool {
        wf_types::tool::Tool {
            id: id.into(),
            name: name.into(),
            description: format!("Test tool: {}", name),
            tool_type,
            parameters: None,
            metadata: None,
            config: None,
            enabled: Some(true),
            strict: None,
            default_timeout_ms: None,
        }
    }

    #[test]
    fn test_register_and_get_tool() {
        let registry = ToolRegistry::new();
        let tool = make_tool("t1", "test_tool", ToolType::Stateless);
        registry.register_tool(tool.clone());

        let retrieved = registry.get_tool("t1").unwrap();
        assert_eq!(retrieved.id, "t1");
        assert_eq!(retrieved.name, "test_tool");
    }

    #[test]
    fn test_list_tools_by_type() {
        let registry = ToolRegistry::new();
        registry.register_tool(make_tool("t1", "stateless1", ToolType::Stateless));
        registry.register_tool(make_tool("t2", "stateless2", ToolType::Stateless));
        registry.register_tool(make_tool("t3", "rest1", ToolType::Rest));

        let stateless = registry.list_tools_by_type(&ToolType::Stateless);
        assert_eq!(stateless.len(), 2);

        let rest = registry.list_tools_by_type(&ToolType::Rest);
        assert_eq!(rest.len(), 1);
    }

    #[tokio::test]
    async fn test_disabled_tool_returns_error() {
        let registry = ToolRegistry::new();
        let mut tool = make_tool("t1", "disabled_tool", ToolType::Stateless);
        tool.enabled = Some(false);
        registry.register_tool(tool);

        let ctx = crate::executor::trait_def::ToolExecutionContext::new("exec1".into());
        let options = wf_types::tool::ToolExecutionOptions {
            timeout: Some(1000),
            retries: None,
            retry_delay: None,
            exponential_backoff: None,
        };

        let result = registry
            .execute_tool("t1", &serde_json::json!({}), &options, &ctx)
            .await;
        assert!(result.is_err());
    }

    #[test]
    fn test_get_executor_for_type() {
        let registry = ToolRegistry::new();
        let tool = make_tool("t1", "stateless", ToolType::Stateless);
        let executor = registry.get_executor(&tool).unwrap();
        assert_eq!(executor.executor_type(), "stateless");
    }

    #[test]
    fn test_default_builtin_handlers_registered_in_registry() {
        let registry = ToolRegistry::new();
        let handlers = registry.builtin_handlers();
        for name in [
            "call_agent",
            "execute_workflow",
            "query_workflow_status",
            "cancel_workflow",
            "skill",
        ] {
            assert!(
                handlers.contains_key(name),
                "registry must serve default builtin handler '{name}'"
            );
        }
    }

    #[tokio::test]
    async fn test_injected_builtin_handler_reaches_execute_tool() {
        struct EchoBuiltin;

        #[async_trait]
        impl crate::executor::BuiltinToolHandler for EchoBuiltin {
            fn tool_name(&self) -> &'static str {
                "echo_builtin"
            }

            async fn handle(
                &self,
                parameters: &serde_json::Value,
                _context: &crate::executor::trait_def::ToolExecutionContext,
                _resources: &crate::executor::BuiltinHandlerResources,
            ) -> ToolResult<serde_json::Value> {
                Ok(parameters.clone())
            }
        }

        let registry = ToolRegistry::new();
        registry.register_builtin_handler("echo_builtin", Arc::new(EchoBuiltin));
        let mut tool = make_tool("echo_builtin", "echo_builtin", ToolType::BuiltIn);
        let mut properties = std::collections::BTreeMap::new();
        properties.insert(
            "x".to_string(),
            wf_types::tool::ToolPropertySchema::typed("integer"),
        );
        tool.parameters = Some(wf_types::tool::ToolParameterSchema {
            r#type: "object".into(),
            properties,
            required: Vec::new(),
            additional_properties: Some(false),
        });
        registry.register_tool(tool);

        let ctx = crate::executor::trait_def::ToolExecutionContext::new("exec1".into());
        let options = wf_types::tool::ToolExecutionOptions {
            timeout: Some(1000),
            retries: None,
            retry_delay: None,
            exponential_backoff: None,
        };
        let result = registry
            .execute_tool(
                "echo_builtin",
                &serde_json::json!({ "x": 1 }),
                &options,
                &ctx,
            )
            .await
            .expect("injected builtin handler must be reachable via execute_tool");
        assert!(result.success);
        assert_eq!(result.result.unwrap(), serde_json::json!({ "x": 1 }));
    }
}
