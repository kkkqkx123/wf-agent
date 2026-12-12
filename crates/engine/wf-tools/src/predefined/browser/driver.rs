//! Live handle to one ego-browser backend.
//!
//! Every `ego-browser nodejs` invocation is a short-lived process; all
//! durable state (task spaces, pages) lives in the browser service. The
//! driver therefore keeps only the execution-to-space map and delegates
//! the process mechanics (serialized input, stdin delivery, timeout and
//! cancellation racing) to the shared scripted process runner.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use wf_integration::{BrowserConfig, BrowserTarget};

use super::script;
use crate::error::{ToolError, ToolResult};
use crate::process_runner::{ProcessSpec, ScriptedProcessRunner};

/// Native tool id executing a browser script.
pub const BROWSER_RUN_TOOL: &str = "browser_run";
/// Native tool id releasing the execution's task space early.
pub const BROWSER_FINISH_TOOL: &str = "browser_finish";
/// Re-exported grant scope key so tool metadata and the approval gate share
/// one spelling.
pub use crate::approval::BROWSER_GRANT_SCOPE_KEY;

/// Live handle to one browser backend.
///
/// Cloned into every handler. Holds the spawn target, the space map and
/// the shared scripted process runner, so all tools of one backend share
/// the space bindings and the serialization point.
#[derive(Clone)]
pub struct BrowserDriver {
    target: BrowserTarget,
    config: BrowserConfig,
    spaces: Arc<tokio::sync::Mutex<HashMap<String, u64>>>,
    runner: ScriptedProcessRunner,
    /// Outcome of the most recent best-effort release, for leak debugging.
    last_release: Arc<std::sync::Mutex<Option<String>>>,
}

impl BrowserDriver {
    pub fn new(target: BrowserTarget, config: BrowserConfig) -> Self {
        Self {
            target,
            config,
            spaces: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            runner: ScriptedProcessRunner::new(),
            last_release: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    pub fn config(&self) -> &BrowserConfig {
        &self.config
    }

    /// Best-effort count of spaces the adapter still treats as live.
    pub async fn spaces_count(&self) -> usize {
        self.spaces.lock().await.len()
    }

    /// Outcome of the most recent best-effort release, if any.
    pub fn last_release(&self) -> Option<String> {
        wf_common::lock::lock_ok(self.last_release.lock()).clone()
    }

    /// Best-effort release for one execution. Never fails and never asks for
    /// approval: closing must not be stuck behind a human prompt. Failures
    /// only update the recorded outcome; the space simply stays open.
    /// The finish script reuses the configured per-call bound so a busy
    /// backend cannot park the release forever.
    pub async fn release_execution(&self, execution_id: &str) {
        crate::approval::clear_browser_grants_for_execution(execution_id);
        let space_id = self.spaces.lock().await.remove(execution_id);
        let Some(space_id) = space_id else {
            *wf_common::lock::lock_ok(self.last_release.lock()) =
                Some(format!("inactive:{execution_id}"));
            return;
        };
        let timeout = Duration::from_millis(self.config.call_timeout_ms);
        let note = match self
            .run_raw(&script::finish_space_script(space_id), Some(timeout), None)
            .await
        {
            Ok(output) if output.success => format!("ok:space-{space_id}"),
            Ok(output) => format!(
                "refused:space-{space_id}:{}",
                first_non_empty(single_line(&output.stderr), single_line(&output.stdout))
            ),
            Err(error) => format!("transport:space-{space_id}:{error}"),
        };
        if note.starts_with("transport:") {
            tracing::warn!(space = space_id, note = %note, "browser space release failed");
        } else {
            tracing::debug!(space = space_id, note = %note, "browser space released");
        }
        *wf_common::lock::lock_ok(self.last_release.lock()) = Some(note);
    }

    /// Run a model script bound to the execution's task space and shape the
    /// result for the model. Script errors (non-zero exit) are returned as
    /// failure payloads the model can repair; transport failures (no spawn,
    /// timeout, cancellation) are typed errors.
    pub async fn run_script(
        &self,
        execution_id: &str,
        user_script: &str,
        timeout_ms: Option<u64>,
        cancellation: Option<CancellationToken>,
    ) -> ToolResult<Value> {
        if user_script.trim().is_empty() {
            return Err(ToolError::ValidationFailed(
                "browser script must not be empty".to_string(),
            ));
        }
        if user_script.chars().count() > self.config.script_max_chars {
            return Err(ToolError::ValidationFailed(format!(
                "browser script exceeds scriptMaxChars = {}",
                self.config.script_max_chars
            )));
        }
        if script::declares_reserved_binding(user_script) {
            return Err(ToolError::ValidationFailed(format!(
                "browser script must not declare '{}'-prefixed bindings; the adapter owns them",
                script::RESERVED_PREFIX
            )));
        }
        let space_id = self
            .ensure_space(execution_id, cancellation.clone())
            .await?;
        let wrapped = script::wrap_script(space_id, user_script);
        let timeout = timeout_ms
            .filter(|timeout| *timeout > 0)
            .map(Duration::from_millis)
            .unwrap_or_else(|| Duration::from_millis(self.config.call_timeout_ms));
        let output = self
            .run_raw(&wrapped, Some(timeout), cancellation)
            .await
            .map_err(|error| match error {
                ToolError::Timeout { .. } => ToolError::Timeout {
                    tool_id: BROWSER_RUN_TOOL.to_string(),
                    timeout_ms: timeout.as_millis().min(u64::MAX as u128) as u64,
                },
                ToolError::Cancelled { .. } => ToolError::Cancelled {
                    tool_id: BROWSER_RUN_TOOL.to_string(),
                },
                other => other,
            })?;
        if !output.success {
            return Ok(failure_payload(
                "script_error",
                first_non_empty(single_line(&output.stderr), single_line(&output.stdout)),
            ));
        }
        let channel = output.script_text();
        let (text, _) = script::clip_stdout(channel, self.config.stdout_max_chars);
        let mut blocks = vec![json!({ "type": "text", "text": text })];
        blocks.extend(self.collect_images(channel));
        Ok(success_payload(blocks))
    }

    /// Make sure the execution's task space exists and return its id.
    /// `taskSpace(name)` is reuse-or-create, so concurrent first calls for
    /// the same execution converge on one space under the input lock.
    async fn ensure_space(
        &self,
        execution_id: &str,
        cancellation: Option<CancellationToken>,
    ) -> ToolResult<u64> {
        if let Some(space_id) = self.spaces.lock().await.get(execution_id).copied() {
            return Ok(space_id);
        }
        let name = script::space_name_for(execution_id);
        let timeout = Duration::from_millis(self.config.call_timeout_ms);
        let output = self
            .run_raw(
                &script::create_space_script(&name),
                Some(timeout),
                cancellation,
            )
            .await?;
        if !output.success {
            return Err(ToolError::ExecutionFailed {
                tool_id: BROWSER_RUN_TOOL.to_string(),
                reason: format!(
                    "browser task space creation failed: {}",
                    first_non_empty(single_line(&output.stderr), single_line(&output.stdout))
                ),
            });
        }
        let Some(space_id) = script::parse_space_id(output.script_text()) else {
            return Err(ToolError::ExecutionFailed {
                tool_id: BROWSER_RUN_TOOL.to_string(),
                reason: "browser task space creation printed no space id".to_string(),
            });
        };
        self.spaces
            .lock()
            .await
            .insert(execution_id.to_string(), space_id);
        Ok(space_id)
    }

    /// Spawn one `ego-browser nodejs` process with the script on stdin via
    /// the shared scripted process runner. Serialized per backend: scripts
    /// share one browser service and concurrent input would interleave.
    async fn run_raw(
        &self,
        script_text: &str,
        timeout: Option<Duration>,
        cancellation: Option<CancellationToken>,
    ) -> ToolResult<crate::process_runner::ScriptOutput> {
        let spec = ProcessSpec {
            program: self.target.exe.clone(),
            args: self.target.nodejs_args(),
        };
        self.runner
            .run(&spec, script_text, timeout, cancellation, BROWSER_RUN_TOOL)
            .await
    }

    /// Read harvested screenshot paths back into image blocks. Missing or
    /// oversize files become placeholder text, never errors: a screenshot
    /// that cannot be attached must not fail the whole call.
    fn collect_images(&self, stdout: &str) -> Vec<Value> {
        let mut blocks = Vec::new();
        let mut attached = 0usize;
        for raw in script::harvest_image_paths(stdout) {
            if attached >= crate::image_blocks::MAX_IMAGES_PER_CALL {
                blocks.push(json!({
                    "type": "text",
                    "text": crate::image_blocks::over_limit_note(
                        crate::image_blocks::MAX_IMAGES_PER_CALL,
                    ),
                }));
                break;
            }
            let Some(local) = script::translate_image_path(&raw) else {
                continue;
            };
            match crate::image_blocks::read_attachment(&raw, &local) {
                crate::image_blocks::ImageAttachment::Block(block) => {
                    attached += 1;
                    blocks.push(block);
                }
                crate::image_blocks::ImageAttachment::Note(text) => {
                    blocks.push(json!({ "type": "text", "text": text }));
                }
                crate::image_blocks::ImageAttachment::Skip => {}
            }
        }
        blocks
    }
}

/// Model-facing failure payload: the driver's own text when it has one.
fn failure_payload(code: &str, message: String) -> Value {
    let message = if message.trim().is_empty() {
        "browser script reported failure".to_string()
    } else {
        message
    };
    json!({
        "content": [{ "type": "text", "text": message }],
        "success": false,
        "error": message,
        "error_code": code,
    })
}

fn success_payload(blocks: Vec<Value>) -> Value {
    json!({
        "content": blocks,
        "success": true,
    })
}

/// First non-empty line of process output, for compact error notes.
fn single_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// First non-empty of two texts, preferring the primary.
fn first_non_empty(primary: String, secondary: String) -> String {
    if primary.trim().is_empty() {
        secondary
    } else {
        primary
    }
}
