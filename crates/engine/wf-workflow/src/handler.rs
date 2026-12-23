pub mod acp_agent;
pub mod agent_loop;
pub mod context_processor;
pub mod decision;
pub mod embed_boundary;
pub mod fork_join;
pub mod interaction_keys;
pub mod interactive_script;
pub mod llm;
pub mod loop_handler;
pub mod message_node;
pub mod output_mapping;
pub mod rag;
pub mod route;
pub mod script;
pub mod start_end;
pub mod subgraph;
pub mod sync;
pub mod tool_visibility;
pub mod trigger;
pub mod user_interaction;
pub mod variable;
pub mod variable_mapping;

pub use wf_execution_shared::context::NodeExecutionResult as NodeHandlerResult;
pub use wf_execution_shared::handler::NodeHandler;

use std::collections::HashMap;
use std::sync::Arc;

use wf_execution_shared::handler::NodeHandlerRegistry;
use wf_llm::LlmGateway;
use wf_types::node::StaticNodeType;

use crate::error::{WorkflowError, WorkflowResult};

/// Resolve the shared handler registry from a node execution context.
///
/// The registry is strongly typed (see `wf_execution_shared::handler`); a
/// missing registry is the only failure mode and is surfaced as a structured
/// error instead of silently degrading.
pub(crate) fn resolve_handler_registry(
    ctx: &wf_execution_shared::context::NodeExecutionContext,
) -> WorkflowResult<Arc<NodeHandlerRegistry>> {
    ctx.handler_registry.clone().ok_or_else(|| {
        WorkflowError::CoordinatorError(
            "no handler registry available in node execution context".to_string(),
        )
    })
}

pub struct HandlerRegistry {
    handlers: HashMap<StaticNodeType, Box<dyn NodeHandler>>,
    /// Shared agent loop registry handed to the AGENT_LOOP handler when the
    /// default set is registered. Nested loops register through it and become
    /// addressable at runtime.
    agent_loop_registry: Option<Arc<wf_agent::registry::AgentLoopRegistry>>,
    /// Shared decision profile registry handed to the DECISION handler.
    /// Absent registries keep node-level profile references failing fast
    /// instead of resolving against an empty set.
    decision_registry: Option<wf_llm::SharedDecisionProfileRegistry>,
    /// Shared ACP connection manager handed to the ACP_AGENT handler.
    /// Absent keeps the node failing fast with an explicit error.
    acp_manager: Option<Arc<wf_acp::AcpConnectionManager>>,
}

impl HandlerRegistry {
    // Empty intermediate state: callers register handlers (including the
    // LLM gateway via `register_defaults`) before the registry is usable.
    pub fn new() -> Self {
        Self {
            handlers: HashMap::new(),
            agent_loop_registry: None,
            decision_registry: None,
            acp_manager: None,
        }
    }

    /// Attach the shared agent loop registry consumed by the AGENT_LOOP
    /// handler registered by `register_defaults*`.
    pub fn with_agent_loop_registry(
        mut self,
        registry: Arc<wf_agent::registry::AgentLoopRegistry>,
    ) -> Self {
        self.agent_loop_registry = Some(registry);
        self
    }

    /// Attach the shared decision profile registry consumed by the DECISION
    /// handler registered by `register_defaults*`.
    /// Attach the shared ACP connection manager consumed by the
    /// ACP_AGENT handler registered by `register_defaults*`.
    pub fn with_acp_manager(mut self, manager: Arc<wf_acp::AcpConnectionManager>) -> Self {
        self.acp_manager = Some(manager);
        self
    }

    pub fn with_decision_registry(
        mut self,
        registry: wf_llm::SharedDecisionProfileRegistry,
    ) -> Self {
        self.decision_registry = Some(registry);
        self
    }

    pub fn register(&mut self, handler: Box<dyn NodeHandler>) {
        self.handlers.insert(handler.node_type(), handler);
    }

    pub fn get(&self, node_type: &StaticNodeType) -> Option<&dyn NodeHandler> {
        self.handlers.get(node_type).map(|h| h.as_ref())
    }

    pub fn has_handler(&self, node_type: &StaticNodeType) -> bool {
        self.handlers.contains_key(node_type)
    }

    pub fn into_arc(self) -> Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>> {
        Arc::new(self.handlers)
    }

    /// Returns the owned handler map.
    pub fn into_map(self) -> HashMap<StaticNodeType, Box<dyn NodeHandler>> {
        self.handlers
    }

    /// Wraps an existing handler map so callers can add handlers without
    /// rebuilding the default set.
    pub fn from_map(handlers: HashMap<StaticNodeType, Box<dyn NodeHandler>>) -> Self {
        Self {
            handlers,
            agent_loop_registry: None,
            decision_registry: None,
            acp_manager: None,
        }
    }

    /// Register the standard handler set. The LLM gateway is injected here
    /// and shared by the LLM and AGENT_LOOP handlers; script handlers fall
    /// back to their own default sandbox runtime.
    pub fn register_defaults(&mut self, gateway: Arc<LlmGateway>) {
        self.register_defaults_with_sandbox(gateway, None)
    }

    /// Register the standard handler set with a caller-provided shared
    /// sandbox runtime (profiles + global routing rules precompiled).
    pub fn register_defaults_with_sandbox(
        &mut self,
        gateway: Arc<LlmGateway>,
        sandbox: Option<Arc<wf_sandbox::SandboxRuntime>>,
    ) {
        self.register_defaults_with_capture(gateway, sandbox, None)
    }

    /// Like [`Self::register_defaults_with_sandbox`], additionally attaching
    /// the file-checkpoint manager to the script handlers so script
    /// executions diff their workspace scope and record changes on the
    /// executing actor partition.
    pub fn register_defaults_with_file_checkpoint(
        &mut self,
        gateway: Arc<LlmGateway>,
        sandbox: Option<Arc<wf_sandbox::SandboxRuntime>>,
        file_checkpoint: Option<wf_checkpoint::FileCheckpointManager>,
    ) {
        self.register_defaults_with_capture(gateway, sandbox, file_checkpoint)
    }

    fn register_defaults_with_capture(
        &mut self,
        gateway: Arc<LlmGateway>,
        sandbox: Option<Arc<wf_sandbox::SandboxRuntime>>,
        file_checkpoint: Option<wf_checkpoint::FileCheckpointManager>,
    ) {
        self.register(Box::new(start_end::StartHandler));
        self.register(Box::new(start_end::EndHandler));
        self.register(Box::new(route::RouteHandler));
        self.register(Box::new(
            decision::DecisionHandler::new().with_registry_opt(self.decision_registry.clone()),
        ));
        self.register(Box::new(variable::VariableHandler));
        self.register(Box::new(loop_handler::LoopStartHandler));
        self.register(Box::new(loop_handler::LoopEndHandler));
        self.register(Box::new(fork_join::ForkHandler));
        self.register(Box::new(fork_join::JoinHandler));
        self.register(Box::new(sync::SyncHandler::new()));
        self.register(Box::new(subgraph::SubgraphHandler));
        self.register(Box::new(
            llm::LlmHandler::new(gateway.clone()).with_file_checkpoint_opt(file_checkpoint.clone()),
        ));
        self.register(Box::new(context_processor::ContextProcessorHandler));
        self.register(Box::new(
            script::ScriptHandler::with_sandbox_opt(sandbox.clone())
                .with_file_checkpoint_opt(file_checkpoint.clone()),
        ));
        self.register(Box::new(
            acp_agent::AcpAgentHandler::new()
                .with_acp_manager(self.acp_manager.clone())
                .with_file_checkpoint_opt(file_checkpoint.clone()),
        ));
        self.register(Box::new(
            interactive_script::InteractiveScriptHandler::with_sandbox_opt(sandbox)
                .with_llm_gateway_opt(Some(gateway.clone()))
                .with_file_checkpoint_opt(file_checkpoint),
        ));
        self.register(Box::new(
            agent_loop::AgentLoopHandler::new(gateway)
                .with_agent_loop_registry_opt(self.agent_loop_registry.clone()),
        ));
        self.register(Box::new(tool_visibility::ToolVisibilityHandler));
        self.register(Box::new(embed_boundary::EmbedStartHandler));
        self.register(Box::new(embed_boundary::EmbedEndHandler));
        self.register(Box::new(user_interaction::UserInteractionHandler));
        self.register(Box::new(message_node::StartFromMessageHandler));
        self.register(Box::new(message_node::ContinueFromMessageHandler));
    }
}

impl Default for HandlerRegistry {
    fn default() -> Self {
        Self::new()
    }
}
