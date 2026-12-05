//! Subprocess client for the ssh-wrapper remote-tool CLI.
//!
//! Every call spawns one short-lived `ssh-wrapper tool ... --json` process
//! and decodes its stdout envelope. The backend reports tool failures with
//! exit zero and `success=false`; a non-zero exit therefore always means
//! the invocation itself failed and maps to [`RemoteToolError`].

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::process::Command;

use super::config::{RemoteToolConfig, REMOTE_TOOL_TIMEOUT_SLACK_MS};
use super::error::RemoteToolError;
use super::types::{RemoteToolOutcome, RemoteToolSpec};

/// Shared remote-tool backend handle injected into tool handlers.
pub type SharedRemoteToolClient = Arc<SshWrapperClient>;

/// Timeout the backend applies to one tool call when the caller names none.
fn inner_timeout_ms(config: &RemoteToolConfig, args: &Value, timeout_ms: Option<u64>) -> u64 {
    let mut inner = timeout_ms
        .or(Some(config.timeout_ms))
        .unwrap_or(30_000)
        .max(1);
    if let Some(arg_timeout) = args.get("timeout_ms").and_then(Value::as_u64) {
        if arg_timeout > inner {
            inner = arg_timeout;
        }
    }
    inner
}

/// Largest stdout accepted before the envelope is treated as runaway output
/// rather than parsed: four times the retained budget plus envelope slack.
fn stdout_limit_bytes(config: &RemoteToolConfig) -> u64 {
    config
        .max_output_bytes
        .saturating_mul(4)
        .saturating_add(65_536)
}

/// First bytes of undecodable stdout attached to protocol errors.
fn stdout_prefix(stdout: &[u8]) -> String {
    String::from_utf8_lossy(&stdout[..stdout.len().min(300)]).to_string()
}

/// Stderr tail attached to invocation failures, capped for readability.
fn stderr_tail(stderr: &[u8]) -> String {
    const LIMIT: usize = 4_000;
    let text = String::from_utf8_lossy(stderr);
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(LIMIT).collect();
    if chars.next().is_some() {
        format!("{head}... (truncated)")
    } else {
        head
    }
}

fn io_error(context: &str, error: std::io::Error) -> RemoteToolError {
    use std::io::ErrorKind;
    if error.kind() == ErrorKind::NotFound {
        RemoteToolError::BinaryNotFound(format!("{context}: {error}"))
    } else {
        RemoteToolError::SpawnFailed(format!("{context}: {error}"))
    }
}

/// Typed client over the `ssh-wrapper tool list/run --json` contract.
#[derive(Debug, Clone)]
pub struct SshWrapperClient {
    config: RemoteToolConfig,
}

impl SshWrapperClient {
    pub fn new(config: RemoteToolConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &RemoteToolConfig {
        &self.config
    }

    /// Fetch the backend tool catalogue. A backend failure surfaces as a
    /// call-chain error; callers degrade to an empty explicit tool set.
    pub async fn list_tools(&self) -> Result<Vec<RemoteToolSpec>, RemoteToolError> {
        let mut command = Command::new(&self.config.binary);
        command
            .arg("tool")
            .arg("list")
            .arg("--json")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(config_path) = self.config.config_path.as_deref() {
            command.arg("--config").arg(config_path);
        }
        let output = self
            .wait_with_watchdog(command, self.config.timeout_ms)
            .await?;
        Self::stdout_or_invocation_failure(&output)?;
        Self::decode_list(&output.stdout)
    }

    /// Run one backend tool. `connection` falls back to the configured
    /// default; `timeout_ms` overrides the configured budget for this call.
    /// The returned outcome carries tool success or failure; only
    /// invocation failures surface as errors.
    pub async fn run_tool(
        &self,
        tool: &str,
        args: &Value,
        connection: Option<&str>,
        timeout_ms: Option<u64>,
    ) -> Result<RemoteToolOutcome, RemoteToolError> {
        let connection = connection
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .or_else(|| {
                self.config
                    .default_connection
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
            })
            .ok_or(RemoteToolError::NoConnection)?;
        let args_json = serde_json::to_string(args).map_err(|error| {
            RemoteToolError::Protocol(format!("arguments are not encodable: {error}"))
        })?;
        let inner = inner_timeout_ms(&self.config, args, timeout_ms);
        let mut command = Command::new(&self.config.binary);
        command
            .arg("tool")
            .arg("run")
            .arg(tool)
            .arg("--conn")
            .arg(connection)
            .arg("--args")
            .arg(args_json)
            .arg("--json")
            .arg("--timeout")
            .arg(inner.to_string())
            .arg("--max-output-bytes")
            .arg(self.config.max_output_bytes.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(config_path) = self.config.config_path.as_deref() {
            command.arg("--config").arg(config_path);
        }
        if self.config.no_cache {
            command.arg("--no-cache");
        }
        let outer = inner.saturating_add(REMOTE_TOOL_TIMEOUT_SLACK_MS);
        let output = self.wait_with_watchdog(command, outer).await?;
        Self::stdout_or_invocation_failure(&output)?;
        Self::decode_outcome(&self.config, tool, &output.stdout)
    }

    fn stdout_or_invocation_failure(
        output: &std::process::Output,
    ) -> Result<&[u8], RemoteToolError> {
        if !output.status.success() {
            return Err(RemoteToolError::NonZeroExit {
                code: output.status.code().unwrap_or(-1),
                stderr: stderr_tail(&output.stderr),
            });
        }
        Ok(&output.stdout)
    }

    fn decode_list(stdout: &[u8]) -> Result<Vec<RemoteToolSpec>, RemoteToolError> {
        serde_json::from_slice(stdout).map_err(|error| {
            RemoteToolError::Protocol(format!(
                "tool list output is not a tool catalogue: {error}; prefix: {}",
                stdout_prefix(stdout)
            ))
        })
    }

    fn decode_outcome(
        config: &RemoteToolConfig,
        tool: &str,
        stdout: &[u8],
    ) -> Result<RemoteToolOutcome, RemoteToolError> {
        if stdout.len() as u64 > stdout_limit_bytes(config) {
            return Err(RemoteToolError::Protocol(format!(
                "tool run output of {tool} exceeds the envelope limit of {} bytes",
                stdout_limit_bytes(config)
            )));
        }
        serde_json::from_slice(stdout).map_err(|error| {
            RemoteToolError::Protocol(format!(
                "tool run output of {tool} is not a tool envelope: {error}; prefix: {}",
                stdout_prefix(stdout)
            ))
        })
    }

    async fn wait_with_watchdog(
        &self,
        mut command: Command,
        timeout_ms: u64,
    ) -> Result<std::process::Output, RemoteToolError> {
        let binary = self.config.binary.clone();
        let output = command.spawn().map_err(|error| io_error(&binary, error))?;
        match tokio::time::timeout(
            Duration::from_millis(timeout_ms.max(1)),
            output.wait_with_output(),
        )
        .await
        {
            Ok(Ok(output)) => Ok(output),
            Ok(Err(error)) => Err(RemoteToolError::Io(format!(
                "failed waiting for {binary}: {error}"
            ))),
            // The timed-out future is dropped here; `kill_on_drop` on the
            // child guarantees no orphan process survives the watchdog.
            Err(_) => Err(RemoteToolError::Timeout { timeout_ms }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn write_stub(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, body).expect("write stub");
        let mut permissions = std::fs::metadata(&path).expect("stat stub").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).expect("chmod stub");
        path
    }

    #[cfg(unix)]
    fn stub_dir() -> tempfile::TempDir {
        tempfile::tempdir().expect("temp dir")
    }

    #[cfg(unix)]
    fn client_for(binary: &std::path::Path) -> SshWrapperClient {
        SshWrapperClient::new(RemoteToolConfig {
            enabled: true,
            binary: binary.to_string_lossy().to_string(),
            ..RemoteToolConfig::default()
        })
    }

    #[cfg(unix)]
    fn list_stub_body() -> String {
        r#"#!/bin/sh
echo '[{"name":"exec","description":"run","inputSchema":{"type":"object"},"riskLevel":"execute"}]'
"#
        .to_string()
    }

    #[cfg(unix)]
    fn run_ok_stub_body() -> String {
        "#!/bin/sh\ncat <<'OUTCOME_EOF'\n{\"success\":true,\"tool\":\"exec\",\"exitCode\":0,\"stdout\":\"hi\\n\",\"stderr\":\"\",\"durationMs\":3,\"truncated\":false,\"retryCount\":0}\nOUTCOME_EOF\n"
        .to_string()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn list_tools_decodes_the_catalogue() {
        let dir = stub_dir();
        let binary = write_stub(dir.path(), "ssh-wrapper", &list_stub_body());
        let specs = client_for(&binary).list_tools().await.expect("list works");
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].name, "exec");
        assert_eq!(specs[0].risk_level, "execute");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_tool_returns_the_envelope() {
        let dir = stub_dir();
        let binary = write_stub(dir.path(), "ssh-wrapper", &run_ok_stub_body());
        let outcome = client_for(&binary)
            .run_tool(
                "exec",
                &serde_json::json!({"command": "uptime"}),
                Some("box"),
                None,
            )
            .await
            .expect("run works");
        assert!(outcome.success);
        assert_eq!(outcome.stdout, "hi\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_tool_without_connection_fails_closed() {
        let dir = stub_dir();
        let binary = write_stub(dir.path(), "ssh-wrapper", &run_ok_stub_body());
        let error = SshWrapperClient::new(RemoteToolConfig {
            enabled: true,
            binary: binary.to_string_lossy().to_string(),
            ..RemoteToolConfig::default()
        })
        .run_tool("exec", &serde_json::json!({}), None, None)
        .await
        .expect_err("missing connection must fail");
        assert_eq!(error, RemoteToolError::NoConnection);
        assert!(!error.retryable());
    }

    #[tokio::test]
    async fn missing_binary_maps_to_not_found() {
        let error = SshWrapperClient::new(RemoteToolConfig {
            enabled: true,
            binary: "/nonexistent/ssh-wrapper-for-test".to_string(),
            ..RemoteToolConfig::default()
        })
        .list_tools()
        .await
        .expect_err("missing binary must fail");
        assert!(matches!(error, RemoteToolError::BinaryNotFound(_)));
        assert!(error.retryable());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn nonzero_exit_is_an_invocation_failure() {
        let dir = stub_dir();
        let binary = write_stub(
            dir.path(),
            "ssh-wrapper",
            "#!/bin/sh\necho 'usage error' >&2\nexit 2\n",
        );
        let error = client_for(&binary)
            .list_tools()
            .await
            .expect_err("nonzero exit must fail");
        assert!(matches!(
            error,
            RemoteToolError::NonZeroExit { code: 2, .. }
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn undecodable_stdout_is_a_protocol_error() {
        let dir = stub_dir();
        let binary = write_stub(
            dir.path(),
            "ssh-wrapper",
            "#!/bin/sh\necho 'not json at all'\n",
        );
        let error = client_for(&binary)
            .list_tools()
            .await
            .expect_err("garbage must fail");
        assert!(matches!(error, RemoteToolError::Protocol(_)));
        assert!(error.to_string().contains("not json"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watchdog_timeout_kills_the_child() {
        let dir = stub_dir();
        let binary = write_stub(dir.path(), "ssh-wrapper", "#!/bin/sh\nsleep 30\n");
        let client = SshWrapperClient::new(RemoteToolConfig {
            enabled: true,
            binary: binary.to_string_lossy().to_string(),
            timeout_ms: 50,
            ..RemoteToolConfig::default()
        });
        let started = std::time::Instant::now();
        let error = client
            .run_tool("exec", &serde_json::json!({}), Some("box"), Some(50))
            .await
            .expect_err("sleeping stub must time out");
        assert!(matches!(error, RemoteToolError::Timeout { .. }));
        assert!(started.elapsed() < Duration::from_secs(20));
    }
}
