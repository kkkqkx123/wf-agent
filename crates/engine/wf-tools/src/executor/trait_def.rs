use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use crate::callback::ParentLink;
use crate::error::ToolResult;
use crate::general::GeneralToolInvoker;
use wf_checkpoint::CheckpointSession;
use wf_types::tool::ToolExecutionOptions;
use wf_types::tool::ToolExecutionResult;
use wf_types::Id;

#[derive(Clone)]
pub struct ToolExecutionContext {
    pub execution_id: Id,
    pub node_id: Option<String>,
    pub metadata: HashMap<String, Value>,
    /// Live parent execution link captured at the call site. Builtin
    /// dispatch tools (`call_agent` / `execute_workflow`) forward it so the
    /// child links to the calling execution; `None` runs the child as a
    /// root. Unlike `execution_id` this carries the hierarchy handle, so a
    /// parent of any execution type stays linkable.
    pub parent_link: Option<ParentLink>,
    /// Per-execution `general` tool invoker, injected by the engine when the
    /// execution context is built. Carried through the context so the
    /// builtin `general` handler can resolve its inner-tool invoker without
    /// consulting global per-execution state.
    pub general_invoker: Option<Arc<dyn GeneralToolInvoker>>,
    /// Per-execution checkpoint session injected by an upper layer.
    /// `None` keeps plain tool behavior with no file/shell effect recording.
    pub checkpoint_session: Option<CheckpointSession>,
    /// Resolved per-execution filesystem scope injected by the engine.
    /// `None` means no instance scoping; tools fall back to the global
    /// workspace base without range gating.
    pub file_scope: wf_types::config::file_scope::ResolvedExecutionScope,
    /// Abort signal of the owning execution; `None` keeps plain tool
    /// behavior. Engines race tool execution against it so a stop lands
    /// promptly instead of waiting out the tool.
    pub cancellation: Option<tokio_util::sync::CancellationToken>,
    /// Permission decider for ACP reverse requests issued by an external
    /// agent during this execution. Engines build it from the execution's
    /// approval options and human handler; `None` keeps the policy-only
    /// fail-closed behavior in the ACP host adapter.
    pub acp_permission_decider: Option<std::sync::Arc<dyn wf_acp::host::AcpPermissionDecider>>,
    /// Per-execution taint tracker shared across this execution's tool
    /// calls. Engines inject the execution's shared tracker (see
    /// `approval::taint_for_execution`); the default is a fresh empty
    /// tracker so plain contexts stay untainted. Sensitive reads record
    /// labels (and canary content) here after execution.
    pub taint: std::sync::Arc<crate::approval::TaintTracker>,
    /// Workspace collaboration coordinator injected by a host that enables
    /// multi-session conflict notices and command resource locks. `None`
    /// keeps plain single-session tool behavior.
    pub workspace_coordinator: Option<wf_checkpoint::WorkspaceCoordinator>,
    /// Call-level snapshot of the execution observation baseline. Parallel
    /// tool calls receive their own snapshot so two writes in one batch still
    /// detect each other's effect.
    pub workspace_baseline: Option<HashMap<std::path::PathBuf, String>>,
    /// Unique identity of the current tool invocation for command resource
    /// lock ownership and reentrancy. Defaults to the execution id for plain
    /// contexts.
    pub lock_owner_id: String,
}

impl std::fmt::Debug for ToolExecutionContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolExecutionContext")
            .field("execution_id", &self.execution_id)
            .field("node_id", &self.node_id)
            .field("metadata", &self.metadata)
            .field("parent_link", &self.parent_link.is_some())
            .field("general_invoker", &self.general_invoker.is_some())
            .field("checkpoint_session", &self.checkpoint_session.is_some())
            .field("file_scope", &self.file_scope.is_some())
            .field("cancellation", &self.cancellation.is_some())
            .field(
                "acp_permission_decider",
                &self.acp_permission_decider.is_some(),
            )
            .field("taint_labels", &self.taint.label_count())
            .field(
                "workspace_coordinator",
                &self.workspace_coordinator.is_some(),
            )
            .finish()
    }
}

impl ToolExecutionContext {
    pub fn new(execution_id: Id) -> Self {
        let lock_owner_id = execution_id.to_string();
        Self {
            execution_id,
            node_id: None,
            metadata: HashMap::new(),
            parent_link: None,
            general_invoker: None,
            checkpoint_session: None,
            file_scope: wf_types::config::file_scope::ResolvedExecutionScope::none(),
            cancellation: None,
            acp_permission_decider: None,
            taint: std::sync::Arc::new(crate::approval::TaintTracker::new()),
            workspace_coordinator: None,
            workspace_baseline: None,
            lock_owner_id,
        }
    }

    /// Attach a call-level observation baseline snapshot.
    pub fn with_workspace_baseline(
        mut self,
        baseline: Option<HashMap<std::path::PathBuf, String>>,
    ) -> Self {
        self.workspace_baseline = baseline;
        self
    }

    /// Set the unique lock ownership identity for this tool invocation.
    pub fn with_lock_owner_id(mut self, lock_owner_id: impl Into<String>) -> Self {
        self.lock_owner_id = lock_owner_id.into();
        self
    }

    /// Attach the workspace collaboration coordinator. `None` keeps plain
    /// single-session behavior.
    pub fn with_workspace_coordinator(
        mut self,
        coordinator: Option<wf_checkpoint::WorkspaceCoordinator>,
    ) -> Self {
        self.workspace_coordinator = coordinator;
        self
    }

    /// Inject the execution's shared taint tracker. Plain `new` contexts
    /// carry a private empty tracker; engines that run a multi-call
    /// execution pass the per-execution tracker so sensitive reads taint
    /// later approval decisions.
    pub fn with_taint(mut self, taint: std::sync::Arc<crate::approval::TaintTracker>) -> Self {
        self.taint = taint;
        self
    }

    pub fn with_node_id(mut self, node_id: impl Into<String>) -> Self {
        self.node_id = Some(node_id.into());
        self
    }

    pub fn with_metadata(mut self, key: impl Into<String>, value: Value) -> Self {
        self.metadata.insert(key.into(), value);
        self
    }

    /// Attach the live parent execution link. `None` keeps root behavior.
    pub fn with_parent_link(mut self, parent_link: Option<ParentLink>) -> Self {
        self.parent_link = parent_link;
        self
    }

    pub fn with_general_invoker(mut self, invoker: Arc<dyn GeneralToolInvoker>) -> Self {
        self.general_invoker = Some(invoker);
        self
    }

    /// Inject the checkpoint session. `None` keeps plain tool behavior.
    pub fn with_checkpoint_session(mut self, session: Option<CheckpointSession>) -> Self {
        self.checkpoint_session = session;
        self
    }

    /// Inject the resolved execution filesystem scope. `None` keeps the
    /// legacy global workspace behavior without range gating.
    pub fn with_file_scope(
        mut self,
        scope: Option<wf_types::config::file_scope::ResolvedFileScope>,
    ) -> Self {
        self.file_scope = wf_types::config::file_scope::ResolvedExecutionScope { inner: scope };
        self
    }

    /// Attach the ACP permission decider built from this execution's
    /// approval wiring. Keeps inner external-agent permission requests on
    /// the same policy-first path as local tool calls.
    pub fn with_acp_permission_decider(
        mut self,
        decider: Option<std::sync::Arc<dyn wf_acp::host::AcpPermissionDecider>>,
    ) -> Self {
        self.acp_permission_decider = decider;
        self
    }

    /// Inject the owning execution abort signal. `None` keeps plain tool
    /// behavior with no cooperative cancellation.
    pub fn with_cancellation(
        mut self,
        cancellation: Option<tokio_util::sync::CancellationToken>,
    ) -> Self {
        self.cancellation = cancellation;
        self
    }
}

#[async_trait]
pub trait ToolExecutor: Send + Sync {
    async fn execute(
        &self,
        tool: &wf_types::tool::Tool,
        parameters: &Value,
        options: &ToolExecutionOptions,
        context: &ToolExecutionContext,
    ) -> ToolResult<ToolExecutionResult>;

    fn executor_type(&self) -> &str;

    async fn cleanup(&self) -> ToolResult<()> {
        Ok(())
    }
}

pub trait ToolExecutorExt: ToolExecutor {
    fn execute_with_retry(
        &self,
        tool: &wf_types::tool::Tool,
        parameters: &Value,
        options: &ToolExecutionOptions,
        context: &ToolExecutionContext,
    ) -> impl std::future::Future<Output = ToolResult<ToolExecutionResult>> + Send {
        let policy = wf_common::retry::RetryPolicy {
            max_retries: options.retries.unwrap_or(0),
            base_delay_ms: options.retry_delay.unwrap_or(1000),
            exponential_backoff: options.exponential_backoff.unwrap_or(false),
        };
        async move {
            wf_common::retry::execute_with_retry(
                Some(&policy),
                |r: &Result<ToolExecutionResult, crate::error::ToolError>| {
                    !matches!(r, Ok(x) if x.success)
                },
                None,
                || self.execute(tool, parameters, options, context),
            )
            .await
        }
    }

    fn execute_with_timeout(
        &self,
        tool: &wf_types::tool::Tool,
        parameters: &Value,
        options: &ToolExecutionOptions,
        context: &ToolExecutionContext,
    ) -> impl std::future::Future<Output = ToolResult<ToolExecutionResult>> + Send {
        let timeout_ms = options
            .timeout
            .unwrap_or(wf_types::tool::DEFAULT_TOOL_TIMEOUT_MS);
        let start = Instant::now();
        async move {
            let result = wf_common::exec::execute_with_timeout(
                self.execute(tool, parameters, options, context),
                Some(timeout_ms),
            )
            .await;

            match result {
                Ok(r) => Ok(r),
                Err(wf_common::exec::TimeoutError::Failed(e)) => Err(e),
                Err(wf_common::exec::TimeoutError::TimedOut(_)) => Ok(ToolExecutionResult {
                    success: false,
                    result: None,
                    error: Some(format!(
                        "tool '{}' timed out after {}ms",
                        tool.name, timeout_ms
                    )),
                    error_code: Some("timeout".to_string()),
                    execution_time: start.elapsed().as_millis() as i64,
                    retry_count: 0,
                    // An executor-level timeout is transient by nature.
                    retryable: Some(true),
                    spill: Default::default(),
                }),
            }
        }
    }
}

impl<T: ToolExecutor + ?Sized> ToolExecutorExt for T {}
