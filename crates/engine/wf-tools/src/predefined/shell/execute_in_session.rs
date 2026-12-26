//! Definition and stateful instance of the execute_in_session tool.

use serde_json::Value;
use std::sync::Arc;

use wf_types::tool::{ToolRiskLevel, ToolType};

use crate::error::{ToolError, ToolResult};
use crate::executor::StatefulInstance;
use crate::predefined::schema::{ToolDefinition, ToolParameter};
use crate::registry::ToolRegistry;
use wf_shell::engine::BackgroundShellStore;

use super::checkpoint_handle::ShellCheckpointHandle;
use super::session_observe::SharedSessionForwarder;

pub static EXECUTE_IN_SESSION: ToolDefinition = ToolDefinition {
    id: "execute_in_session",
    tool_type: ToolType::Stateful,
    risk_level: ToolRiskLevel::Execute,
    create_checkpoint: None,
    category: "shell",
    tags: &["shell", "session", "command"],
    description: "Execute a command inside an existing background shell session (from get_or_create_shell or backend_shell). The command runs as its own subprocess inheriting the session's working directory, environment and terminal mode; its output accumulates in the session buffer. The session must be idle; executing while a command is running returns an error. Blocks until the command finishes or the timeout elapses (then the command is terminated gracefully). Returns the exit code and the output produced by this command.",
    parameters: &[
        ToolParameter { name: "session_id", r#type: "string", required: true, description: "The session ID returned by get_or_create_shell or backend_shell", default_json: None, constraints: None },
        ToolParameter { name: "command", r#type: "string", required: true, description: "The command to execute inside the session", default_json: None, constraints: None },
        ToolParameter { name: "timeout", r#type: "number", required: false, description: "Timeout in seconds (default 300); on timeout the command is terminated gracefully", default_json: Some("300"), constraints: None },
        ToolParameter { name: "lock_resources", r#type: "array", required: false, description: "Explicit workspace lock resource names to acquire while the command runs (overrides automatic mapping)", default_json: None, constraints: None },
        ToolParameter { name: "lock_wait_timeout_ms", r#type: "integer", required: false, description: "Maximum time in milliseconds to wait for requested workspace locks before failing with resource busy", default_json: None, constraints: None },
    ],
    tips: Some(&["Reuse one session for a sequence of related commands"]),
    examples: Some(&[
        "execute_in_session(\"abc123\", \"npm install\")",
        "execute_in_session(\"abc123\", \"npm test\", timeout=30)",
    ]),
};

/// Stateful instance for the execute_in_session tool. Each completed
/// session command is a sampling boundary: the session cwd and command
/// completion are reported so the upper layer can diff the scope.
struct ExecuteInSessionInstance {
    store: Arc<BackgroundShellStore>,
    checkpoint: ShellCheckpointHandle,
}

impl StatefulInstance for ExecuteInSessionInstance {
    fn execute_with_context(
        &self,
        params: &Value,
        ctx: &crate::executor::trait_def::ToolExecutionContext,
    ) -> ToolResult<Value> {
        let session_id = params
            .get("session_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let command = params.get("command").and_then(|v| v.as_str());
        // Gate on the session working directory so follow-up commands cannot
        // drift outside the execution scope after a gated creation.
        let session_cwd = self
            .store
            .get(session_id)
            .and_then(|s| s.cwd())
            .map(|p| p.to_string_lossy().to_string());
        crate::shell::gate_session_shell(
            "execute_in_session",
            session_cwd.as_deref(),
            command,
            ctx,
        )?;
        self.checkpoint.attach_ctx(ctx);
        let guard =
            crate::workspace::acquire_command_locks_blocking(ctx, params, command.unwrap_or(""))?;
        let mut value = self.execute(params)?;
        if let Some(guard) = guard {
            let finish = guard.finish();
            let notice = crate::workspace::lock_finish_notice(&finish);
            if !notice.is_empty() {
                value["workspace_notice"] = Value::String(notice.clone());
                value["stale_changes"] =
                    crate::workspace::stale_changes_json(&finish.stale_changes);
                let updated_content = value
                    .get("content")
                    .and_then(|v| v.as_str())
                    .map(|content| format!("{content}\n{notice}"));
                if let Some(updated) = updated_content {
                    value["content"] = Value::String(updated);
                }
            }
        }
        Ok(value)
    }

    fn execute(&self, params: &Value) -> ToolResult<Value> {
        let session_id = params
            .get("session_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ToolError::ValidationFailed("Missing or invalid 'session_id' parameter".into())
            })?;
        let command = params
            .get("command")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ToolError::ValidationFailed("Missing or invalid 'command' parameter".into())
            })?;
        let timeout = super::timeout_secs_to_ms(params);

        let scope_dir = self.store.get(session_id).and_then(|s| s.cwd());
        let effect = self.store.policy().effect(command);
        let effect_label = if effect.is_read() {
            "read"
        } else if effect.is_write() {
            "write"
        } else {
            "unknown"
        };
        let window = if effect.is_read() {
            wf_checkpoint::ShellWindowOutcome::Disabled
        } else if effect.is_write() {
            if let Some(scope) = scope_dir.as_ref() {
                self.checkpoint.acquire_scoped_write_blocking(scope)
            } else {
                wf_checkpoint::ShellWindowOutcome::Disabled
            }
        } else {
            self.checkpoint.acquire_unknown_blocking()
        };
        let degraded = matches!(window, wf_checkpoint::ShellWindowOutcome::TimedOut);
        let _shell_window = match window {
            wf_checkpoint::ShellWindowOutcome::Acquired(guard) => Some(guard),
            wf_checkpoint::ShellWindowOutcome::Disabled
            | wf_checkpoint::ShellWindowOutcome::TimedOut => None,
        };
        let _suspended = self.checkpoint.suspend_forwarder();
        if degraded {
            tracing::warn!(
                execution = %self.checkpoint.execution_id(),
                session = %session_id,
                effect = effect_label,
                "shell window timed out; executing without sampling"
            );
        }
        wf_shell::engine::background_task_registry().register(
            session_id,
            command,
            self.checkpoint.execution_id(),
        );
        let result: crate::error::ToolResult<serde_json::Value> = self
            .store
            .execute_in_session(session_id, command, timeout)
            .map_err(Into::into);
        let settled = match &result {
            Ok(value) => (
                value
                    .get("exit_code")
                    .and_then(|v| v.as_i64())
                    .map(|c| c as i32),
                value
                    .get("success")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
            ),
            Err(_) => (None, false),
        };
        wf_shell::engine::background_task_registry().settle(session_id, settled.0, settled.1);
        if result.is_ok() && !degraded && !effect.is_read() {
            let scope = scope_dir.or_else(|| self.store.get(session_id).and_then(|s| s.cwd()));
            self.checkpoint.command_finished(session_id, scope);
        }
        match result {
            Ok(mut value) => {
                if degraded {
                    value["sampling_degraded"] = serde_json::Value::Bool(true);
                    value["sampling_effect"] = serde_json::Value::String(effect_label.to_string());
                }
                Ok(value)
            }
            Err(err) => Err(err),
        }
    }

    fn destroy(&self) -> ToolResult<()> {
        self.checkpoint.end_all_and_release(&self.store);
        Ok(())
    }
}

/// Register the execute_in_session stateful factory into the registry.
pub fn register(
    registry: &ToolRegistry,
    store: &Arc<BackgroundShellStore>,
    forwarder: &SharedSessionForwarder,
) -> ToolResult<()> {
    let store = store.clone();
    let forwarder = forwarder.clone();
    registry.register_stateful_factory(
        "execute_in_session",
        Arc::new(move |execution_id| {
            Box::new(ExecuteInSessionInstance {
                store: store.clone(),
                checkpoint: ShellCheckpointHandle::new(execution_id, &forwarder),
            })
        }),
    );
    Ok(())
}
