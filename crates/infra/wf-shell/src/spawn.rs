//! Shared shell process spawning.
//!
//! Single place that turns `(command, cwd, env, shell_type)` into a spawned
//! shell process with process-group setup, reused by both the stateless
//! runner (`crate::runner`) and the session engine backends
//! ([`crate::backend`]) so the two entries never drift on env, cwd or kill
//! semantics.
//!
//! **Env inheritance rule**: every spawned shell inherits the parent
//! process environment and then overlays the session/command `env`. A
//! variable set in the overlay therefore replaces the inherited value
//! (including special vars such as `PATH`).
//!
//! When a sandbox policy is attached, the shell runs through the shared
//! `wf-sandbox` execution gateway instead: the inherited environment is
//! cleared (shared minimal whitelist restored) before the explicit `env`
//! overlay is applied, so host secrets do not leak into the child. PTY
//! sessions have no sandbox gateway, so they clear the inherited
//! environment the same way and rebuild the minimal whitelist (plus
//! TERM) before the session overlay.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use wf_sandbox::cmd::{self, ApplyOptions, LandlockEnforcement};
use wf_types::script::sandbox::SandboxPolicy;

use crate::backend::{graceful_kill_child, PipeBackend, PtyBackend};
use crate::error::{ShellError, ShellResult};
use crate::session::{OutputPipeline, ShellSession};
use crate::shell_detector::{default_shell_detector, resolve_shell_command, ShellType};

/// How long a graceful kill waits after SIGTERM before forcing SIGKILL for
/// one-shot commands.
const DEFAULT_GRACEFUL_KILL_TIMEOUT_MS: u64 = 5000;

/// Landlock enforcement required by a policy's declared path intent: any
/// non-empty derived path bucket means the operator configured path
/// restrictions, so kernel enforcement is required and spawn fails
/// closed when Landlock is unavailable. An empty derivation keeps
/// best-effort: only the seccomp class-level gate was ever configured,
/// and demanding Landlock on old kernels would break every command for
/// no path-level gain. Pure function of the policy.
pub(crate) fn landlock_enforcement_for_policy(policy: &SandboxPolicy) -> LandlockEnforcement {
    cmd::enforcement_for_policy(policy)
}

/// Build a configured shell invocation without spawning: resolved shell
/// program, command arguments, working directory and process-group setup.
/// Every entry (runner, session engine) builds its `Command` from here.
///
/// When `policy` is `Some`, the shared sandbox gateway hardens the spawn
/// (seccomp + rlimits + env clearing).
pub fn build_shell_command(
    shell_type: Option<ShellType>,
    command: &str,
    cwd: Option<&Path>,
    policy: Option<&SandboxPolicy>,
) -> ShellResult<Command> {
    let (shell, shell_args) = resolve_shell_command(default_shell_detector(), shell_type, command);
    let mut cmd = Command::new(shell);
    cmd.args(shell_args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Make the child the leader of its own process group so a graceful
        // kill can terminate the shell and its descendants together.
        cmd.process_group(0);
    }
    if let Some(policy) = policy {
        cmd::apply(
            &mut cmd,
            policy,
            &ApplyOptions {
                clear_env: true,
                enforcement: landlock_enforcement_for_policy(policy),
                cwd: cwd.map(|p| p.to_path_buf()),
            },
        )
        .map_err(|e| ShellError::ExecutionError(format!("Failed to sandbox command: {e}")))?;
    }
    Ok(cmd)
}

/// Run a single command to completion in the current (blocking) thread,
/// capturing stdout/stderr and enforcing a timeout. An optional one-shot
/// `input` line is written to stdin right after start, then stdin is closed.
/// The process inherits the parent environment with the optional `env`
/// overlay merged on top (see the crate-level env inheritance note); when
/// `policy` is `Some` the environment is cleared first and `env` is the only
/// injection point.
pub fn run_shell_blocking(
    shell_type: Option<ShellType>,
    command: &str,
    cwd: Option<&Path>,
    env: Option<&HashMap<String, String>>,
    input: Option<&str>,
    timeout: Duration,
    policy: Option<&SandboxPolicy>,
) -> ShellResult<Output> {
    let mut cmd = build_shell_command(shell_type, command, cwd, policy)?;
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    if let Some(env) = env {
        cmd.envs(env);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| ShellError::ExecutionError(format!("Failed to spawn command: {}", e)))?;

    if let Some(text) = input {
        if let Some(mut stdin) = child.stdin.take() {
            let mut bytes = text.as_bytes().to_vec();
            bytes.push(b'\n');
            let _ = stdin.write_all(&bytes);
        }
    }

    // Drain stdout/stderr concurrently so a full pipe never deadlocks the
    // blocking wait below. On a timeout the child is killed first, closing
    // the pipes, so the detached reader threads terminate on their own.
    let stdout = child.stdout.take().map(read_pipe_thread);
    let stderr = child.stderr.take().map(read_pipe_thread);

    let status = wait_with_timeout(&mut child, timeout)?;
    let stdout = stdout.map(join_pipe_thread).unwrap_or_default();
    let stderr = stderr.map(join_pipe_thread).unwrap_or_default();
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

/// Block until the child exits or `timeout` elapses; on timeout the child is
/// terminated gracefully and an error is returned.
fn wait_with_timeout(
    child: &mut Child,
    timeout: Duration,
) -> ShellResult<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = graceful_kill_child(child, DEFAULT_GRACEFUL_KILL_TIMEOUT_MS);
                    return Err(ShellError::ExecutionError(format!(
                        "Command timed out after {} seconds",
                        timeout.as_secs()
                    )));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                return Err(ShellError::ExecutionError(format!(
                    "Failed to run command: {}",
                    e
                )));
            }
        }
    }
}

/// Read a pipe to EOF into a byte vector on a background thread.
fn read_pipe_thread(pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut reader = pipe;
        let mut buffer = [0u8; 4096];
        let mut out = Vec::new();
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&buffer[..n]),
                Err(_) => break,
            }
        }
        out
    })
}

/// Join a reader thread, defaulting to an empty buffer on panic.
fn join_pipe_thread(handle: std::thread::JoinHandle<Vec<u8>>) -> Vec<u8> {
    handle.join().unwrap_or_default()
}

/// Spawn a pipe-backed session (std child with piped stdin/stdout/stderr).
/// The process is built through [`build_shell_command`] so the session engine
/// and the stateless runner share the same spawn configuration.
pub(crate) fn spawn_pipe_backend(
    shell_type: Option<ShellType>,
    command: &str,
    cwd: Option<&Path>,
    env: &HashMap<String, String>,
    pipeline: &OutputPipeline,
    policy: Option<&SandboxPolicy>,
) -> ShellResult<PipeBackend> {
    let mut cmd = build_shell_command(shell_type, command, cwd, policy)?;
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::piped());
    cmd.envs(env);
    let mut child = cmd
        .spawn()
        .map_err(|e| ShellError::ExecutionError(format!("Failed to spawn command: {}", e)))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| ShellError::ExecutionError("Failed to capture stdin".into()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| ShellError::ExecutionError("Failed to capture stdout".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| ShellError::ExecutionError("Failed to capture stderr".into()))?;
    ShellSession::spawn_output_reader(stdout, pipeline.clone());
    ShellSession::spawn_output_reader(stderr, pipeline.clone());
    Ok(PipeBackend::new(child, stdin))
}

/// Spawn a PTY-backed session via `portable-pty`. The single master stream is
/// read on a background thread with CRLF normalization; the master handle is
/// retained for resizing.
pub(crate) fn spawn_pty_backend(
    shell_type: Option<ShellType>,
    command: &str,
    cwd: Option<&Path>,
    env: &HashMap<String, String>,
    pty_size: (u16, u16),
    pipeline: &OutputPipeline,
) -> ShellResult<PtyBackend> {
    use portable_pty::{native_pty_system, CommandBuilder, PtySize};

    let (shell, shell_args) = resolve_shell_command(default_shell_detector(), shell_type, command);
    let size = pty_size;
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: size.0.max(1),
            cols: size.1.max(1),
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| ShellError::ExecutionError(format!("Failed to open PTY: {}", e)))?;

    let mut cmd = CommandBuilder::new(shell);
    cmd.args(shell_args);
    if let Some(dir) = cwd {
        cmd.cwd(dir);
    }
    // A PTY session inherits the full parent environment through the
    // command builder's base env; clear it and rebuild the shared
    // minimal environment (plus TERM, without which interactive line
    // editing degrades), then overlay the session's explicit env.
    cmd.env_clear();
    for (key, value) in wf_sandbox::cmd::minimal_env_entries() {
        cmd.env(key, value);
    }
    if let Ok(term) = std::env::var("TERM") {
        cmd.env("TERM", term);
    }
    for (key, value) in env {
        cmd.env(key, value);
    }
    let child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|e| ShellError::ExecutionError(format!("Failed to spawn PTY command: {}", e)))?;
    let reader = pair
        .master
        .try_clone_reader()
        .map_err(|e| ShellError::ExecutionError(format!("Failed to clone PTY reader: {}", e)))?;
    let writer = pair
        .master
        .take_writer()
        .map_err(|e| ShellError::ExecutionError(format!("Failed to take PTY writer: {}", e)))?;
    let master = pair.master;
    ShellSession::spawn_pty_reader(reader, pipeline.clone());
    Ok(PtyBackend::new(child, master, writer))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn echo_policy() -> Option<SandboxPolicy> {
        // Default strict policy so sandboxed tests exercise the gateway.
        Some(wf_sandbox::default_policy::default_sandbox_policy().clone())
    }

    #[test]
    fn enforcement_follows_declared_path_intent() {
        use wf_types::script::sandbox::{FilesystemPolicy, SandboxPolicy};
        fn policy_with(filesystem: Option<FilesystemPolicy>) -> SandboxPolicy {
            SandboxPolicy {
                mode: None,
                shell: None,
                python: None,
                javascript: None,
                lua: None,
                filesystem,
                process: None,
                network: None,
                resource: None,
            }
        }
        // No filesystem policy at all: no path intent, best effort.
        assert_eq!(
            landlock_enforcement_for_policy(&policy_with(None)),
            LandlockEnforcement::BestEffort
        );
        // Filesystem policy with every bucket empty: still no intent.
        assert_eq!(
            landlock_enforcement_for_policy(&policy_with(Some(FilesystemPolicy::default()))),
            LandlockEnforcement::BestEffort
        );
        // Any non-empty bucket is declared path intent: required.
        for filesystem in [
            FilesystemPolicy {
                allowed_read_paths: Some(vec!["/r".to_string()]),
                ..FilesystemPolicy::default()
            },
            FilesystemPolicy {
                allowed_write_paths: Some(vec!["/w".to_string()]),
                ..FilesystemPolicy::default()
            },
            FilesystemPolicy {
                allowed_remove_paths: Some(vec!["/d".to_string()]),
                ..FilesystemPolicy::default()
            },
            FilesystemPolicy {
                allowed_execute_paths: Some(vec!["/x".to_string()]),
                ..FilesystemPolicy::default()
            },
        ] {
            assert_eq!(
                landlock_enforcement_for_policy(&policy_with(Some(filesystem))),
                LandlockEnforcement::Required
            );
        }
    }

    #[test]
    fn test_run_shell_blocking_echo() {
        let output = run_shell_blocking(
            None,
            "echo hello-blocking",
            None,
            None,
            None,
            Duration::from_secs(10),
            None,
        )
        .unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("hello-blocking"));
    }

    #[test]
    fn test_run_shell_blocking_echo_sandboxed() {
        let output = run_shell_blocking(
            None,
            "echo hello-sandboxed",
            None,
            None,
            None,
            Duration::from_secs(10),
            echo_policy().as_ref(),
        )
        .unwrap();
        assert!(
            output.status.success(),
            "sandboxed echo should work: {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("hello-sandboxed"));
    }

    #[test]
    fn test_run_shell_blocking_input() {
        let output = run_shell_blocking(
            None,
            "cat",
            None,
            None,
            Some("hello-input"),
            Duration::from_secs(10),
            None,
        )
        .unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("hello-input"));
    }

    #[test]
    fn test_run_shell_blocking_env_overlay() {
        let mut env = HashMap::new();
        env.insert("WF_TEST_OVERLAY".to_string(), "overlay-value".to_string());
        let output = run_shell_blocking(
            None,
            "echo $WF_TEST_OVERLAY",
            None,
            Some(&env),
            None,
            Duration::from_secs(10),
            None,
        )
        .unwrap();
        assert!(String::from_utf8_lossy(&output.stdout).contains("overlay-value"));
    }

    #[test]
    fn test_run_shell_blocking_sandboxed_env_is_cleared() {
        std::env::set_var("WF_LEAK_SECRET", "top-secret");
        let mut env = HashMap::new();
        env.insert("WF_TEST_OVERLAY".to_string(), "overlay-value".to_string());
        let output = run_shell_blocking(
            None,
            "echo ${WF_LEAK_SECRET:-none} $WF_TEST_OVERLAY",
            None,
            Some(&env),
            None,
            Duration::from_secs(10),
            echo_policy().as_ref(),
        )
        .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("none"),
            "sandboxed env must be cleared: {stdout}"
        );
        assert!(
            stdout.contains("overlay-value"),
            "explicit overlay must survive env clearing: {stdout}"
        );
        std::env::remove_var("WF_LEAK_SECRET");
    }

    #[test]
    fn test_run_shell_blocking_timeout() {
        let result = run_shell_blocking(
            None,
            "sleep 10",
            None,
            None,
            None,
            Duration::from_millis(200),
            None,
        );
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("timed out"));
    }

    #[test]
    fn test_run_shell_blocking_nonzero_exit() {
        let output = run_shell_blocking(
            None,
            "exit 3",
            None,
            None,
            None,
            Duration::from_secs(10),
            None,
        )
        .unwrap();
        assert_eq!(output.status.code(), Some(3));
    }
}
