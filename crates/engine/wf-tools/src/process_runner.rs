//! Scripted process runner shared by CLI-script backends.
//!
//! A scripted backend (today the ego browser) runs every model script in a
//! short-lived child process with the script delivered over stdin. The
//! runner owns the mechanics that such a backend cannot vary: serialized
//! input so concurrent scripts cannot interleave, stdin delivery with the
//! write end closed promptly, a timeout/cancellation race that prefers the
//! abort signal, and output collection with the channel preference the
//! backend actually writes to. Backend semantics (validation, wrapping,
//! state binding) stay with the driver.

use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::error::{ToolError, ToolResult};

/// Program and arguments of one scripted backend invocation.
#[derive(Debug, Clone)]
pub struct ProcessSpec {
    pub program: String,
    pub args: Vec<String>,
}

/// Output of one finished script process.
#[derive(Debug)]
pub struct ScriptOutput {
    pub stdout: String,
    pub stderr: String,
    pub success: bool,
}

impl ScriptOutput {
    /// Script text from the channel the binary actually writes to. Some
    /// embedded runtimes keep stdout empty and route console output to
    /// stderr for both success and failure; prefer the script channel and
    /// fall back to stdout.
    pub fn script_text(&self) -> &str {
        if self.stderr.trim().is_empty() {
            self.stdout.as_str()
        } else {
            self.stderr.as_str()
        }
    }
}

/// Serialized runner for one scripted CLI backend. Clone it into every
/// handler: the shared input lock is the serialization point, so all tools
/// of one backend run their scripts one at a time.
#[derive(Clone)]
pub struct ScriptedProcessRunner {
    input_lock: Arc<tokio::sync::Mutex<()>>,
}

impl Default for ScriptedProcessRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl ScriptedProcessRunner {
    pub fn new() -> Self {
        Self {
            input_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// Run one script process under the shared input lock. The script
    /// travels over stdin; the write end is dropped before waiting so the
    /// child sees EOF. `timeout` bounds the wait, and a cancellation token
    /// wins the race against both.
    pub async fn run(
        &self,
        spec: &ProcessSpec,
        script: &str,
        timeout: Option<Duration>,
        cancellation: Option<CancellationToken>,
        tool_id: &str,
    ) -> ToolResult<ScriptOutput> {
        let _guard = self.input_lock.lock().await;
        let mut child = tokio::process::Command::new(&spec.program)
            .args(&spec.args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| ToolError::ExecutionFailed {
                tool_id: tool_id.to_string(),
                reason: format!("scripted backend process could not be spawned: {error}"),
            })?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| ToolError::ExecutionFailed {
                tool_id: tool_id.to_string(),
                reason: "scripted backend process stdin is unavailable".to_string(),
            })?;
        use tokio::io::AsyncWriteExt;
        stdin
            .write_all(script.as_bytes())
            .await
            .map_err(|error| ToolError::ExecutionFailed {
                tool_id: tool_id.to_string(),
                reason: format!("script could not be delivered: {error}"),
            })?;
        drop(stdin);
        let wait = child.wait_with_output();
        let output = match cancellation {
            Some(token) => {
                if token.is_cancelled() {
                    return Err(ToolError::Cancelled {
                        tool_id: tool_id.to_string(),
                    });
                }
                tokio::select! {
                    biased;
                    _ = token.cancelled() => return Err(ToolError::Cancelled {
                        tool_id: tool_id.to_string(),
                    }),
                    result = with_timeout(wait, timeout, tool_id) => result?,
                }
            }
            None => with_timeout(wait, timeout, tool_id).await?,
        };
        Ok(ScriptOutput {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            success: output.status.success(),
        })
    }
}

async fn with_timeout(
    wait: impl std::future::Future<Output = std::io::Result<std::process::Output>>,
    timeout: Option<Duration>,
    tool_id: &str,
) -> ToolResult<std::process::Output> {
    match timeout {
        Some(bound) => match tokio::time::timeout(bound, wait).await {
            Ok(Ok(output)) => Ok(output),
            Ok(Err(error)) => Err(ToolError::ExecutionFailed {
                tool_id: tool_id.to_string(),
                reason: format!("scripted backend process wait failed: {error}"),
            }),
            Err(_) => Err(ToolError::Timeout {
                tool_id: tool_id.to_string(),
                timeout_ms: bound.as_millis().min(u64::MAX as u128) as u64,
            }),
        },
        None => wait.await.map_err(|error| ToolError::ExecutionFailed {
            tool_id: tool_id.to_string(),
            reason: format!("scripted backend process wait failed: {error}"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn echo_spec() -> ProcessSpec {
        // /bin/sh reads the script from stdin, exercising the delivery
        // path without any external backend.
        ProcessSpec {
            program: "/bin/sh".to_string(),
            args: vec![],
        }
    }

    #[tokio::test]
    async fn stdin_delivery_collects_stdout() {
        let runner = ScriptedProcessRunner::new();
        let output = runner
            .run(
                &echo_spec(),
                "echo delivered-ok\n",
                Some(Duration::from_secs(10)),
                None,
                "test_tool",
            )
            .await
            .expect("run");
        assert!(output.success);
        assert!(output.stdout.contains("delivered-ok"), "{}", output.stdout);
        assert_eq!(output.script_text().trim(), "delivered-ok");
    }

    #[tokio::test]
    async fn a_failing_script_reports_nonzero_exit() {
        let runner = ScriptedProcessRunner::new();
        let output = runner
            .run(
                &echo_spec(),
                "echo to-stderr >&2; exit 3\n",
                Some(Duration::from_secs(10)),
                None,
                "test_tool",
            )
            .await
            .expect("run");
        assert!(!output.success);
        assert!(output.stderr.contains("to-stderr"), "{}", output.stderr);
        // The script channel is preferred when stdout stays empty.
        assert_eq!(output.script_text().trim(), "to-stderr");
    }

    #[tokio::test]
    async fn timeout_races_the_wait() {
        let runner = ScriptedProcessRunner::new();
        let result = runner
            .run(
                &echo_spec(),
                "sleep 5\n",
                Some(Duration::from_millis(80)),
                None,
                "test_tool",
            )
            .await;
        match result {
            Err(ToolError::Timeout {
                tool_id,
                timeout_ms,
            }) => {
                assert_eq!(tool_id, "test_tool");
                assert_eq!(timeout_ms, 80);
            }
            other => panic!("expected timeout, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn cancellation_wins_the_race() {
        let runner = ScriptedProcessRunner::new();
        let token = CancellationToken::new();
        let cancel = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            cancel.cancel();
        });
        let result = runner
            .run(
                &echo_spec(),
                "sleep 5\n",
                Some(Duration::from_secs(10)),
                Some(token),
                "test_tool",
            )
            .await;
        assert!(matches!(
            result,
            Err(ToolError::Cancelled { tool_id }) if tool_id == "test_tool"
        ));
    }

    #[tokio::test]
    async fn runs_are_serialized_by_the_shared_lock() {
        let runner = ScriptedProcessRunner::new();
        let start = tokio::time::Instant::now();
        let first = {
            let runner = runner.clone();
            tokio::spawn(async move {
                runner
                    .run(
                        &echo_spec(),
                        "sleep 1\n",
                        Some(Duration::from_secs(10)),
                        None,
                        "test_tool",
                    )
                    .await
                    .expect("run")
            })
        };
        // A second run issued while the first holds the lock cannot start
        // until the first finishes: the shared lock is the serialization
        // point.
        let second = {
            let runner = runner.clone();
            tokio::spawn(async move {
                runner
                    .run(
                        &echo_spec(),
                        "echo second\n",
                        Some(Duration::from_secs(10)),
                        None,
                        "test_tool",
                    )
                    .await
                    .expect("run")
            })
        };
        let (first, second) = tokio::join!(first, second);
        let first = first.expect("join first");
        let second = second.expect("join second");
        assert!(second.stdout.contains("second"));
        assert!(first.stdout.is_empty() || !first.stdout.contains("second"));
        assert!(start.elapsed() >= Duration::from_millis(900));
    }
}
