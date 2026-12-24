//! Subprocess supervision for stdio ACP agents: environment allowlisting,
//! bounded stderr capture and process-group termination. The SDK's own
//! `AcpAgent` inherits the parent environment wholesale, which would leak
//! host credentials into the agent; spawning here keeps the child
//! environment to an explicit allowlist plus the entry's configured env.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex as TokioMutex;

use crate::error::{AcpError, AcpResult};

/// Bounded tail retained for failure diagnostics.
pub const STDERR_TAIL_LIMIT: usize = 64 * 1024;

pub struct SpawnedAgentProcess {
    /// Taken once when the byte-stream transport is built.
    pub stdin: Option<ChildStdin>,
    /// Taken once when the byte-stream transport is built.
    pub stdout: Option<ChildStdout>,
    pub child: Arc<TokioMutex<Option<Child>>>,
    pub stderr_tail: Arc<std::sync::Mutex<String>>,
}

/// Environment keys inherited from the host process. Anything not listed
/// here (provider keys, tokens, session secrets) stays out of the child
/// unless the agent entry explicitly configures it.
const INHERITED_ENV_KEYS: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TERM",
    "TMPDIR",
    "SystemRoot",
    "PATHEXT",
    "ComSpec",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "TEMP",
    "TMP",
];

fn is_inherited_key(key: &str) -> bool {
    INHERITED_ENV_KEYS.contains(&key) || key.starts_with("LC_") || key.starts_with("XDG_")
}

/// Build the child environment: allowlisted host variables overridden by
/// the entry's explicit env. Explicit entries win even for secret-shaped
/// keys, because configuring them is the operator's deliberate act.
pub fn filtered_child_env(
    overrides: &std::collections::HashMap<String, String>,
) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    for (key, value) in std::env::vars_os() {
        let key = key.to_string_lossy().into_owned();
        if is_inherited_key(&key) {
            env.insert(key, value.to_string_lossy().into_owned());
        }
    }
    for (key, value) in overrides {
        // Loader variables would let the agent process load code outside
        // the configured command, so entry env cannot set them; this
        // mirrors the terminal host's agent-env filter.
        let upper = key.to_ascii_uppercase();
        if upper.starts_with("LD_") || upper.starts_with("DYLD_") {
            tracing::warn!(env_key = %key, "ignoring loader variable in ACP agent env override");
            continue;
        }
        env.insert(key.clone(), value.clone());
    }
    env
}

impl SpawnedAgentProcess {
    /// Bounded stderr tail captured so far, trimmed for error messages.
    pub fn stderr_tail(&self) -> String {
        let guard = match self.stderr_tail.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let trimmed = guard.trim();
        let start = trimmed.len().saturating_sub(500);
        let mut start = start;
        while start < trimmed.len() && !trimmed.is_char_boundary(start) {
            start += 1;
        }
        trimmed[start..].to_string()
    }
}

fn push_stderr_tail(tail: &Arc<std::sync::Mutex<String>>, chunk: &[u8]) {
    let text = String::from_utf8_lossy(chunk);
    let mut guard = match tail.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.push_str(&text);
    if guard.len() > STDERR_TAIL_LIMIT {
        let excess = guard.len() - STDERR_TAIL_LIMIT;
        guard.drain(..excess);
    }
}

fn drain_stderr(
    stderr: ChildStderr,
    tail: Arc<std::sync::Mutex<String>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr);
        let mut line: Vec<u8> = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    push_stderr_tail(&tail, &line);
                    let text = String::from_utf8_lossy(&line);
                    let trimmed = text.trim_end();
                    if !trimmed.is_empty() {
                        let preview: String = trimmed.chars().take(500).collect();
                        tracing::debug!(agent_stderr = %preview, "ACP agent stderr");
                    }
                }
            }
        }
    })
}

/// Spawn the agent subprocess with a filtered environment. The child leads
/// its own process group so wrapper launchers (npx, uvx) terminate whole.
pub async fn spawn_agent_process(
    command: &str,
    args: &[String],
    env_overrides: &std::collections::HashMap<String, String>,
    cwd: Option<&Path>,
) -> AcpResult<SpawnedAgentProcess> {
    let mut cmd = Command::new(command);
    cmd.args(args)
        .env_clear()
        .envs(filtered_child_env(env_overrides))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| AcpError::Connection(format!("failed to spawn ACP agent '{command}': {e}")))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| AcpError::Connection("ACP agent stdin unavailable".to_string()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AcpError::Connection("ACP agent stdout unavailable".to_string()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| AcpError::Connection("ACP agent stderr unavailable".to_string()))?;
    let stderr_tail = Arc::new(std::sync::Mutex::new(String::new()));
    let _drain = drain_stderr(stderr, Arc::clone(&stderr_tail));
    Ok(SpawnedAgentProcess {
        stdin: Some(stdin),
        stdout: Some(stdout),
        child: Arc::new(TokioMutex::new(Some(child))),
        stderr_tail,
    })
}

/// Signal the child's whole process group. Best effort: a group that is
/// already gone is not an error.
#[cfg(unix)]
fn signal_process_group(pid: u32, signal: libc::c_int) {
    // SAFETY: pid comes from the live child handle owned by this process;
    // killpg with a stale group simply fails with ESRCH, which is ignored.
    unsafe {
        libc::killpg(pid as libc::pid_t, signal);
    }
}

#[cfg(not(unix))]
fn signal_process_group(_pid: u32, _signal: i32) {}

/// Terminate a spawned agent: SIGTERM to the process group, a bounded
/// grace period, then SIGKILL. Safe to call more than once.
pub async fn terminate_spawned(process: &SpawnedAgentProcess) {
    let pid = {
        let guard = process.child.lock().await;
        guard.as_ref().and_then(|child| child.id())
    };
    if let Some(pid) = pid {
        #[cfg(unix)]
        signal_process_group(pid, libc::SIGTERM);
    }
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(1);
    loop {
        let exited = {
            let mut guard = process.child.lock().await;
            match guard.as_mut() {
                Some(child) => child.try_wait().ok().flatten().is_some(),
                None => true,
            }
        };
        if exited || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    if let Some(pid) = pid {
        #[cfg(unix)]
        signal_process_group(pid, libc::SIGKILL);
    }
    let mut guard = process.child.lock().await;
    if let Some(mut child) = guard.take() {
        let _ = child.start_kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_env_keeps_allowlist_and_drops_secrets() {
        std::env::set_var("WF_TEST_ACP_SECRET_TOKEN", "leak-me-not");
        let env = filtered_child_env(&std::collections::HashMap::new());
        assert!(
            !env.contains_key("WF_TEST_ACP_SECRET_TOKEN"),
            "unconfigured secrets must not inherit into agent children"
        );
        assert!(env.contains_key("PATH"), "PATH is required to spawn agents");
        std::env::remove_var("WF_TEST_ACP_SECRET_TOKEN");
    }

    #[test]
    fn child_env_explicit_override_wins() {
        let mut overrides = std::collections::HashMap::new();
        overrides.insert("MY_AGENT_KEY".to_string(), "configured".to_string());
        let env = filtered_child_env(&overrides);
        assert_eq!(
            env.get("MY_AGENT_KEY").map(String::as_str),
            Some("configured")
        );
    }
}
