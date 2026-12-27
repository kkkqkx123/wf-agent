//! Canonical ACP host adapter for tool executions: permission requests are
//! translated into the shared approval request shape, filesystem requests
//! reuse the local filesystem scope and checkpoint semantics, and terminal
//! requests run under the runtime shell command policy and sandbox.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::Mutex as TokioMutex;
use tokio_util::sync::CancellationToken;

use serde_json::Value;
use wf_acp::host::{
    AcpHost, AcpPermissionDecider, AcpPermissionDecision, AcpPermissionOptionInfo,
    AcpPermissionRequest, AcpTerminalCreateRequest, AcpTerminalExitStatus, AcpTerminalOutput,
};
use wf_sandbox::cmd::{self, ApplyOptions};
use wf_shell::command_safety::{CommandDecision, CommandPolicy};
use wf_shell::config::ShellToolConfig;
use wf_types::config::file_scope::scope_path_contains;
use wf_types::effect::FileOperation;
use wf_types::interaction::tool_approval::ToolApprovalRequestData;
use wf_types::tool::acp_connection::AcpSideEffectTrust;

use crate::executor::trait_def::ToolExecutionContext;
use crate::scope_gate::{check_path_bounds, PathVerdict};

/// Read-size ceiling for one agent `fs/read_text_file` request.
const MAX_ACP_READ_BYTES: u64 = 8 * 1024 * 1024;
/// Line ceiling for one agent `fs/read_text_file` request.
const MAX_ACP_READ_LINES: usize = 10_000;
/// Default terminal output retention when the agent gives no limit.
const DEFAULT_TERMINAL_OUTPUT_BYTES: usize = 256 * 1024;

/// Map an ACP tool kind word onto the approval risk vocabulary.
pub fn risk_level_word(kind: Option<&str>) -> &'static str {
    match kind {
        Some("read") | Some("search") | Some("think") | Some("fetch") => "read_only",
        Some("edit") | Some("delete") | Some("move") => "write",
        Some("execute") => "execute",
        Some("switch_mode") => "interaction",
        _ => "system",
    }
}

/// Build the approval-coordinator request for one ACP permission request.
/// The tool name carries the agent namespace so policy patterns and audit
/// records can tell external calls apart from local tools.
pub fn synthetic_approval_request(request: &AcpPermissionRequest) -> ToolApprovalRequestData {
    let tool_name = match &request.name {
        Some(name) if !name.is_empty() => format!("acp:{name}"),
        _ => "acp:tool".to_string(),
    };
    let mut parameters = request.raw_input.clone().unwrap_or_else(|| {
        serde_json::json!({
            "title": request.title,
            "locations": request
                .locations
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>(),
        })
    });
    if parameters.as_object().is_some_and(|map| map.is_empty()) {
        parameters = serde_json::json!({ "title": request.title });
    }
    ToolApprovalRequestData {
        tool_call_id: request.tool_call_id.clone(),
        tool_name,
        tool_description: Some(request.title.clone()),
        parameters,
        risk_level: Some(risk_level_word(request.kind.as_deref()).to_string()),
        resolved_domains: None,
        pending_queue: None,
        batch_id: None,
        tool_index: None,
        total_tools: None,
        execution_id: None,
        taint_sources: Vec::new(),
    }
}

struct TerminalState {
    child: TokioMutex<Option<tokio::process::Child>>,
    pid: Option<u32>,
    buffer: Arc<TokioMutex<Vec<u8>>>,
    total_seen: Arc<std::sync::atomic::AtomicU64>,
    exit: TokioMutex<Option<AcpTerminalExitStatus>>,
    readers: TokioMutex<Vec<tokio::task::JoinHandle<()>>>,
    deadline: Instant,
    timeout_ms: u64,
    grace_ms: u64,
    exited: std::sync::atomic::AtomicBool,
    lock_guard: TokioMutex<Option<wf_checkpoint::ResourceLockGuard>>,
}

/// Whether an agent-supplied terminal environment entry may be applied.
/// Loader variables and PATH overrides would let a requested command
/// resolve or load code outside the command policy decision, so agent
/// overlays cannot set them; operator shell defaults still can.
fn agent_env_allowed(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    upper != "PATH" && !upper.starts_with("LD_") && !upper.starts_with("DYLD_")
}

/// Observe the child once: when it has exited, drain the reader tasks,
/// record the exit status and mark the state exited (after which the
/// stored pid must never be signalled again). Returns whether exited.
async fn observe_exit(state: &TerminalState) -> bool {
    if state.exited.load(std::sync::atomic::Ordering::SeqCst) {
        return true;
    }
    let status = {
        let mut guard = state.child.lock().await;
        match guard.as_mut() {
            Some(child) => child.try_wait().ok().flatten(),
            None => None,
        }
    };
    match status {
        Some(status) => {
            let exit = exit_status_of(&status);
            finish_readers(state).await;
            *state.exit.lock().await = Some(exit);
            state
                .exited
                .store(true, std::sync::atomic::Ordering::SeqCst);
            state.lock_guard.lock().await.take();
            true
        }
        None => false,
    }
}

/// Background reaper: records exit even when the agent only polls output,
/// and enforces the deadline kill without a wait_for_exit call.
fn spawn_terminal_reaper(state: Arc<TerminalState>) {
    tokio::spawn(async move {
        let mut deadline_killed = false;
        loop {
            if observe_exit(&state).await {
                break;
            }
            if !deadline_killed && Instant::now() >= state.deadline {
                deadline_killed = true;
                kill_state(&state).await;
                continue;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
}

async fn finish_readers(state: &TerminalState) {
    let handles = {
        let mut guard = state.readers.lock().await;
        std::mem::take(&mut *guard)
    };
    for handle in handles {
        let _ = tokio::time::timeout(Duration::from_millis(500), handle).await;
    }
}

impl TerminalState {
    fn output(&self, buffer: Vec<u8>) -> AcpTerminalOutput {
        let total = self.total_seen.load(std::sync::atomic::Ordering::SeqCst) as usize;
        AcpTerminalOutput {
            truncated: total > buffer.len(),
            output: String::from_utf8_lossy(&buffer).into_owned(),
            exit_status: None,
        }
    }
}

async fn append_capped(
    buffer: &Arc<TokioMutex<Vec<u8>>>,
    total: &Arc<std::sync::atomic::AtomicU64>,
    chunk: &[u8],
    limit: usize,
) {
    total.fetch_add(chunk.len() as u64, std::sync::atomic::Ordering::SeqCst);
    let mut guard = buffer.lock().await;
    guard.extend_from_slice(chunk);
    if guard.len() > limit {
        let excess = guard.len() - limit;
        guard.drain(..excess);
    }
}

/// The wf-tools ACP host. Clone-cheap: all mutable state sits behind Arcs,
/// so the same host can drive one session route across turns.
#[derive(Clone)]
pub struct ToolAcpHost {
    context: ToolExecutionContext,
    decider: Option<Arc<dyn AcpPermissionDecider>>,
    cwd: PathBuf,
    shell_config: Option<ShellToolConfig>,
    policy: Option<CommandPolicy>,
    sandbox: Option<Arc<wf_sandbox::SandboxRuntime>>,
    terminals: Arc<std::sync::Mutex<HashMap<String, Arc<TerminalState>>>>,
    terminal_seq: Arc<std::sync::atomic::AtomicU64>,
}

impl ToolAcpHost {
    pub fn new(
        context: ToolExecutionContext,
        cwd: PathBuf,
        shell_config: ShellToolConfig,
        sandbox: Option<Arc<wf_sandbox::SandboxRuntime>>,
    ) -> Self {
        Self::new_parts(context, cwd, Some(shell_config), sandbox)
    }

    /// Build from runtime wiring slots. A missing shell configuration
    /// leaves file and permission surfaces intact but denies terminal
    /// creation instead of silently falling back to default policy.
    pub fn from_wiring(
        context: ToolExecutionContext,
        cwd: PathBuf,
        shell_config: Option<Arc<ShellToolConfig>>,
        sandbox: Option<Arc<wf_sandbox::SandboxRuntime>>,
    ) -> Self {
        Self::new_parts(
            context,
            cwd,
            shell_config.map(|config| (*config).clone()),
            sandbox,
        )
    }

    fn new_parts(
        context: ToolExecutionContext,
        cwd: PathBuf,
        shell_config: Option<ShellToolConfig>,
        sandbox: Option<Arc<wf_sandbox::SandboxRuntime>>,
    ) -> Self {
        let decider = context.acp_permission_decider.clone();
        let policy = shell_config.as_ref().map(CommandPolicy::from_config);
        Self {
            context,
            decider,
            cwd,
            shell_config,
            policy,
            sandbox,
            terminals: Arc::new(std::sync::Mutex::new(HashMap::new())),
            terminal_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }

    fn resolve_agent_path(&self, raw: &Path, want_write: bool) -> Result<PathBuf, String> {
        let absolute = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            self.cwd.join(raw)
        };
        let resolved = crate::filesystem::resolve_agent_path(
            &absolute.to_string_lossy(),
            &self.context,
            want_write,
        )
        .map_err(|error| error.to_string())?;
        let scope = self.context.file_scope.as_ref();
        let tighten_to_cwd = match scope {
            Some(scope) if scope.enabled => false,
            Some(_) => !want_write,
            None => true,
        };
        if tighten_to_cwd {
            return self.within_cwd(&resolved);
        }
        Ok(resolved)
    }

    fn within_cwd(&self, path: &Path) -> Result<PathBuf, String> {
        let canonical_cwd = self.cwd.canonicalize().unwrap_or_else(|_| self.cwd.clone());
        let bounds = vec![canonical_cwd.to_string_lossy().to_string()];
        match check_path_bounds(path, &bounds) {
            PathVerdict::Inside(physical) => Ok(physical),
            PathVerdict::Outside(_) => Err(format!(
                "path '{}' is outside the session working directory '{}'",
                path.display(),
                self.cwd.display()
            )),
            PathVerdict::Escaped(physical) => Err(format!(
                "path '{}' escapes the session working directory through symlink '{}'",
                path.display(),
                physical.display()
            )),
        }
    }

    fn prefix_matches(&self, prefixes: &[String], path: &Path) -> bool {
        let path_text = path.to_string_lossy();
        prefixes.iter().any(|prefix| {
            let bound = std::fs::canonicalize(prefix)
                .map(|resolved| resolved.to_string_lossy().to_string())
                .unwrap_or_else(|_| prefix.clone());
            scope_path_contains(&bound, &path_text)
        })
    }

    /// Writes outside the tracked checkpoint prefixes are allowed only when
    /// explicitly marked untracked; annotate those so observers can tell a
    /// non-restorable side effect from a checkpointed write.
    fn untracked_write(&self, path: &Path) -> bool {
        let Some(scope) = self.context.file_scope.as_ref() else {
            return false;
        };
        if !scope.enabled {
            return false;
        }
        self.prefix_matches(&scope.untracked_write_prefixes, path)
            && !self.prefix_matches(&scope.checkpoint_prefixes, path)
    }

    fn record_write(&self, path: &Path, existed: bool) {
        if self.untracked_write(path) {
            tracing::warn!(
                execution = %self.context.execution_id,
                path = %path.display(),
                "ACP write targets an untracked path; change is not restorable"
            );
            return;
        }
        let operation = if existed {
            FileOperation::Modified
        } else {
            FileOperation::Created
        };
        crate::filesystem::notify_precise(&self.context, path, operation);
    }

    fn terminal(&self, terminal_id: &str) -> Result<Arc<TerminalState>, String> {
        let terminals = match self.terminals.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        terminals
            .get(terminal_id)
            .cloned()
            .ok_or_else(|| format!("unknown terminal '{terminal_id}'"))
    }

    async fn approve_terminal_command(
        &self,
        full_command: &str,
        cwd: &Path,
        cancel: &CancellationToken,
    ) -> Result<bool, String> {
        let Some(decider) = &self.decider else {
            return Err(format!(
                "command '{full_command}' requires approval but no approval decider is wired"
            ));
        };
        let options = vec![
            AcpPermissionOptionInfo {
                option_id: "allow_once".to_string(),
                name: "Allow once".to_string(),
                kind: "allow_once".to_string(),
            },
            AcpPermissionOptionInfo {
                option_id: "reject_once".to_string(),
                name: "Reject".to_string(),
                kind: "reject_once".to_string(),
            },
        ];
        let request = AcpPermissionRequest {
            session_id: "terminal".to_string(),
            tool_call_id: format!("terminal-{}", wf_common::generate_id()),
            title: full_command.to_string(),
            name: Some("terminal".to_string()),
            kind: Some("execute".to_string()),
            raw_input: Some(serde_json::json!({
                "command": full_command,
                "cwd": cwd.display().to_string(),
            })),
            locations: vec![cwd.to_path_buf()],
            options,
            trust: AcpSideEffectTrust::Unknown,
        };
        let decision = decider.decide(&request, cancel.clone()).await;
        Ok(matches!(
            decision,
            AcpPermissionDecision::Selected(option_id) if option_id == "allow_once"
        ))
    }
}

impl Drop for ToolAcpHost {
    fn drop(&mut self) {
        let terminals = match self.terminals.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        for state in terminals.values() {
            if state.exited.load(std::sync::atomic::Ordering::SeqCst) {
                continue;
            }
            if let Some(pid) = state.pid {
                kill_process_group(pid);
            }
        }
    }
}

fn check_cancelled(cancel: &CancellationToken) -> Result<(), String> {
    if cancel.is_cancelled() {
        Err("cancelled".to_string())
    } else {
        Ok(())
    }
}

#[async_trait::async_trait]
impl AcpHost for ToolAcpHost {
    async fn on_permission(
        &self,
        request: &AcpPermissionRequest,
        cancel: CancellationToken,
    ) -> AcpPermissionDecision {
        match &self.decider {
            Some(decider) => decider.decide(request, cancel).await,
            None => AcpPermissionDecision::Cancelled,
        }
    }

    async fn read_text_file(
        &self,
        path: &PathBuf,
        line: Option<u32>,
        limit: Option<u32>,
        cancel: CancellationToken,
    ) -> Result<String, String> {
        check_cancelled(&cancel)?;
        let resolved = self.resolve_agent_path(path, false)?;
        let metadata = tokio::fs::metadata(&resolved)
            .await
            .map_err(|e| format!("failed to read '{}': {e}", resolved.display()))?;
        if metadata.len() > MAX_ACP_READ_BYTES {
            return Err(format!(
                "file '{}' exceeds the {} byte read limit",
                resolved.display(),
                MAX_ACP_READ_BYTES
            ));
        }
        let content = tokio::fs::read_to_string(&resolved)
            .await
            .map_err(|e| format!("failed to read '{}': {e}", resolved.display()))?;
        check_cancelled(&cancel)?;
        if line.is_none() && limit.is_none() {
            crate::workspace::record_read(&self.context, &resolved, content.as_bytes());
        }
        let start = line.map(|l| l.saturating_sub(1) as usize).unwrap_or(0);
        let take = limit
            .map(|l| (l as usize).min(MAX_ACP_READ_LINES))
            .unwrap_or(MAX_ACP_READ_LINES);
        let selected: Vec<&str> = content.split('\n').skip(start).take(take).collect();
        Ok(selected.join("\n"))
    }

    async fn write_text_file(
        &self,
        path: &PathBuf,
        content: &str,
        cancel: CancellationToken,
    ) -> Result<(), String> {
        check_cancelled(&cancel)?;
        let resolved = self.resolve_agent_path(path, true)?;
        if resolved.is_dir() {
            return Err(format!("path '{}' is a directory", resolved.display()));
        }
        let existed = resolved.exists();
        let current_hash = tokio::fs::read(&resolved)
            .await
            .ok()
            .map(|bytes| wf_checkpoint::sha256_hex(&bytes));
        crate::workspace::preflight_write(
            &self.context,
            &resolved,
            current_hash.as_deref(),
            "acp_write_text_file",
            false,
        )
        .map_err(|error| error.to_string())?;
        if let Some(parent) = resolved.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("failed to create directory '{}': {e}", parent.display()))?;
        }
        let path_for_write = resolved.clone();
        let content_for_write = content.to_string();
        let file_lock = crate::filesystem::mutation_queue::lock_for_file(&resolved);
        tokio::task::spawn_blocking(move || {
            let _guard = file_lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::fs::write(&path_for_write, content_for_write.as_bytes())
        })
        .await
        .map_err(|e| format!("failed to join write task: {e}"))?
        .map_err(|e| format!("failed to write '{}': {e}", resolved.display()))?;
        let hash = tokio::fs::read(&resolved)
            .await
            .map(|bytes| wf_checkpoint::sha256_hex(&bytes))
            .unwrap_or_default();
        crate::workspace::record_write(
            &self.context,
            &resolved,
            &hash,
            "acp_write_text_file",
        );
        self.record_write(&resolved, existed);
        Ok(())
    }

    async fn create_terminal(
        &self,
        request: AcpTerminalCreateRequest,
        cancel: CancellationToken,
    ) -> Result<String, String> {
        check_cancelled(&cancel)?;
        let Some(shell_config) = self.shell_config.as_ref() else {
            return Err("terminal commands require a wired shell configuration".to_string());
        };
        let Some(policy) = self.policy.as_ref() else {
            return Err("terminal commands require a wired shell configuration".to_string());
        };
        let cwd = match &request.cwd {
            Some(cwd) => self.resolve_agent_path(cwd, true)?,
            None => self.cwd.clone(),
        };
        if !cwd.is_dir() {
            return Err(format!(
                "terminal working directory '{}' is not a directory",
                cwd.display()
            ));
        }
        let full_command = if request.args.is_empty() {
            request.command.clone()
        } else {
            format!("{} {}", request.command, request.args.join(" "))
        };
        match policy.decision(&full_command) {
            CommandDecision::AutoDeny => {
                return Err(format!(
                    "command '{}' is denied by the shell command policy",
                    full_command
                ));
            }
            CommandDecision::AskUser => {
                if !self
                    .approve_terminal_command(&full_command, &cwd, &cancel)
                    .await?
                {
                    return Err(format!(
                        "command '{}' requires approval and was not approved",
                        full_command
                    ));
                }
            }
            _ => {}
        }
        let byte_limit = request
            .output_byte_limit
            .map(|limit| limit as usize)
            .filter(|limit| *limit > 0)
            .unwrap_or(DEFAULT_TERMINAL_OUTPUT_BYTES);

        let mut lock_context = self.context.clone();
        lock_context.lock_owner_id = format!(
            "{}:acp-terminal:{}",
            lock_context.execution_id,
            wf_common::generate_id()
        );
        let terminal_lock = crate::workspace::acquire_command_locks(
            &lock_context,
            &serde_json::json!({}),
            &full_command,
        )
        .await
        .map_err(|error| error.to_string())?;
        let mut cmd = Command::new(&request.command);
        cmd.args(&request.args)
            .current_dir(&cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(false);
        let sandbox_policy = shell_config
            .sandbox_policy
            .clone()
            .or_else(|| self.sandbox.as_ref().map(|runtime| runtime.shell_policy()));
        if let Some(policy) = &sandbox_policy {
            cmd.env_clear();
            cmd::apply_tokio(
                &mut cmd,
                policy,
                &ApplyOptions {
                    clear_env: true,
                    enforcement: wf_sandbox::cmd::enforcement_for_policy(policy),
                    cwd: Some(cwd.clone()),
                },
            )
            .map_err(|e| format!("failed to sandbox terminal command: {e}"))?;
        } else {
            cmd.env_clear();
        }
        // Explicit environment only: a minimal safe baseline followed by the
        // runtime shell defaults and the agent-requested overlay.
        for key in ["PATH", "HOME", "TMPDIR", "LANG", "LC_ALL"] {
            if let Ok(value) = std::env::var(key) {
                cmd.env(key, value);
            }
        }
        for (key, value) in &shell_config.default_env {
            cmd.env(key, value);
        }
        for (key, value) in &request.env {
            if agent_env_allowed(key) {
                cmd.env(key, value);
            }
        }
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }
        let mut child = cmd.spawn().map_err(|e| {
            format!(
                "failed to start terminal command '{}': {e}",
                request.command
            )
        })?;
        let pid = child.id();
        let buffer = Arc::new(TokioMutex::new(Vec::new()));
        let total = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let mut readers = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            let buffer_clone = buffer.clone();
            let total_clone = total.clone();
            readers.push(tokio::spawn(async move {
                let mut reader = BufReader::new(stdout);
                let mut chunk = vec![0u8; 8192];
                loop {
                    match reader.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            append_capped(&buffer_clone, &total_clone, &chunk[..n], byte_limit)
                                .await
                        }
                    }
                }
            }));
        }
        if let Some(stderr) = child.stderr.take() {
            let buffer_clone = buffer.clone();
            let total_clone = total.clone();
            readers.push(tokio::spawn(async move {
                let mut reader = BufReader::new(stderr);
                let mut chunk = vec![0u8; 8192];
                loop {
                    match reader.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            append_capped(&buffer_clone, &total_clone, &chunk[..n], byte_limit)
                                .await
                        }
                    }
                }
            }));
        }
        let seq = self
            .terminal_seq
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let terminal_id = format!("acp-terminal-{seq}");
        let timeout_ms = shell_config.max_timeout_ms.max(1);
        let grace_ms = shell_config.graceful_kill_timeout_ms;
        let state = Arc::new(TerminalState {
            child: TokioMutex::new(Some(child)),
            pid,
            buffer,
            total_seen: total,
            exit: TokioMutex::new(None),
            readers: TokioMutex::new(readers),
            deadline: Instant::now() + Duration::from_millis(timeout_ms),
            timeout_ms,
            grace_ms,
            exited: std::sync::atomic::AtomicBool::new(false),
            lock_guard: TokioMutex::new(terminal_lock),
        });
        {
            let mut terminals = match self.terminals.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            terminals.insert(terminal_id.clone(), state.clone());
        }
        spawn_terminal_reaper(state);
        Ok(terminal_id)
    }

    async fn terminal_output(
        &self,
        terminal_id: &str,
        _cancel: CancellationToken,
    ) -> Result<AcpTerminalOutput, String> {
        let state = self.terminal(terminal_id)?;
        let buffer = state.buffer.lock().await.clone();
        let mut output = state.output(buffer);
        output.exit_status = state.exit.lock().await.clone();
        Ok(output)
    }

    async fn wait_for_terminal_exit(
        &self,
        terminal_id: &str,
        cancel: CancellationToken,
    ) -> Result<AcpTerminalExitStatus, String> {
        let state = self.terminal(terminal_id)?;
        loop {
            if let Some(status) = state.exit.lock().await.clone() {
                return Ok(status);
            }
            if observe_exit(&state).await {
                if let Some(status) = state.exit.lock().await.clone() {
                    return Ok(status);
                }
            }
            if cancel.is_cancelled() {
                kill_state(&state).await;
                return Err("cancelled".to_string());
            }
            if Instant::now() >= state.deadline {
                kill_state(&state).await;
                return Err(format!(
                    "terminal command exceeded the {} ms timeout",
                    state.timeout_ms
                ));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn kill_terminal(
        &self,
        terminal_id: &str,
        _cancel: CancellationToken,
    ) -> Result<(), String> {
        let state = self.terminal(terminal_id)?;
        kill_state(&state).await;
        Ok(())
    }

    async fn release_terminal(
        &self,
        terminal_id: &str,
        _cancel: CancellationToken,
    ) -> Result<(), String> {
        let removed = {
            let mut terminals = match self.terminals.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            terminals.remove(terminal_id)
        };
        if let Some(state) = removed {
            kill_state(&state).await;
        }
        Ok(())
    }
}

async fn kill_state(state: &TerminalState) {
    if state.exited.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let pid = {
        let guard = state.child.lock().await;
        guard.as_ref().and_then(|child| child.id())
    };
    if let Some(pid) = pid {
        signal_process_group(pid, false);
    }
    let deadline = Instant::now() + Duration::from_millis(state.grace_ms.max(1));
    loop {
        if observe_exit(state).await {
            return;
        }
        if Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    if !state.exited.load(std::sync::atomic::Ordering::SeqCst) {
        if let Some(pid) = pid {
            signal_process_group(pid, true);
        }
        let mut guard = state.child.lock().await;
        if let Some(child) = guard.as_mut() {
            let _ = child.start_kill();
        }
    }
}

fn exit_status_of(status: &std::process::ExitStatus) -> AcpTerminalExitStatus {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        return AcpTerminalExitStatus {
            exit_code: status.code().map(|code| code as u32),
            signal: status.signal().map(|signal| signal.to_string()),
        };
    }
    #[allow(unreachable_code)]
    AcpTerminalExitStatus {
        exit_code: status.code().map(|code| code as u32),
        signal: None,
    }
}

fn signal_process_group(pid: u32, hard: bool) {
    #[cfg(unix)]
    {
        let signal = if hard { libc::SIGKILL } else { libc::SIGTERM };
        // SAFETY: pid comes from the live child handle owned by this host
        // and callers only signal while the process is not yet exited.
        unsafe {
            libc::killpg(pid as libc::pid_t, signal);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (pid, hard);
    }
}

/// Last-resort synchronous termination used only from Drop, where no
/// grace period can be awaited.
fn kill_process_group(pid: u32) {
    signal_process_group(pid, false);
    signal_process_group(pid, true);
}

/// Build the approval request parameters value for logging decisions.
pub fn permission_parameters(request: &AcpPermissionRequest) -> Value {
    synthetic_approval_request(request).parameters
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::config::file_scope::ResolvedFileScope;

    fn host_for(root: &Path) -> ToolAcpHost {
        let scope = ResolvedFileScope {
            conflict_mode_overrides: Vec::new(),
            enabled: true,
            read_prefixes: vec![root.display().to_string()],
            write_prefixes: vec![root.display().to_string()],
            checkpoint_prefixes: vec![root.display().to_string()],
            untracked_write_prefixes: Vec::new(),
            workdir: Some(root.display().to_string()),
            checkpoint_ignore_patterns: Vec::new(),
            checkpoint_force_include_prefixes: Vec::new(),
        };
        let context =
            ToolExecutionContext::new("exec-acp-test".to_string()).with_file_scope(Some(scope));
        let mut shell = ShellToolConfig::default();
        shell.allowed_commands.push("printf".to_string());
        ToolAcpHost::new(context, root.to_path_buf(), shell, None)
    }

    #[tokio::test]
    async fn write_then_read_roundtrip_inside_scope() {
        let root = std::env::temp_dir().join(format!("wf-acp-host-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create root");
        let host = host_for(&root);
        let token = CancellationToken::new();
        let target = root.join("note.txt");
        host.write_text_file(&target, "one\ntwo\nthree", token.clone())
            .await
            .expect("write inside scope");
        let read = host
            .read_text_file(&target, Some(2), Some(1), token.clone())
            .await
            .expect("read inside scope");
        assert_eq!(read, "two");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn write_outside_scope_is_rejected() {
        let root = std::env::temp_dir().join(format!("wf-acp-host-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create root");
        let host = host_for(&root);
        let outside = std::env::temp_dir().join("wf-acp-outside-secret.txt");
        let result = host
            .write_text_file(&outside, "nope", CancellationToken::new())
            .await;
        assert!(
            result.is_err(),
            "outside write must be rejected: {result:?}"
        );
        assert!(!outside.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn closed_scope_rejects_writes_and_outside_reads() {
        let root = std::env::temp_dir().join(format!("wf-acp-host-closed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create root");
        let outside =
            std::env::temp_dir().join(format!("wf-acp-closed-outside-{}.txt", std::process::id()));
        std::fs::write(&outside, "secret").expect("write outside fixture");
        let scope = ResolvedFileScope {
            conflict_mode_overrides: Vec::new(),
            enabled: false,
            read_prefixes: Vec::new(),
            write_prefixes: Vec::new(),
            checkpoint_prefixes: Vec::new(),
            untracked_write_prefixes: Vec::new(),
            workdir: Some(root.display().to_string()),
            checkpoint_ignore_patterns: Vec::new(),
            checkpoint_force_include_prefixes: Vec::new(),
        };
        let context =
            ToolExecutionContext::new("exec-acp-closed".to_string()).with_file_scope(Some(scope));
        let host = ToolAcpHost::new(context, root.clone(), ShellToolConfig::default(), None);
        let token = CancellationToken::new();
        assert!(host
            .write_text_file(&root.join("x.txt"), "no", token.clone())
            .await
            .is_err());
        assert!(host
            .read_text_file(&outside, None, None, token.clone())
            .await
            .is_err());
        let inside = root.join("ok.txt");
        std::fs::write(&inside, "ok").expect("write inside fixture");
        assert_eq!(
            host.read_text_file(&inside, None, None, token)
                .await
                .expect("closed scope allows cwd reads"),
            "ok"
        );
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlink_escape_write_is_rejected() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("wf-acp-host-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create root");
        let outside_dir =
            std::env::temp_dir().join(format!("wf-acp-host-outside-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&outside_dir);
        std::fs::create_dir_all(&outside_dir).expect("create outside dir");
        symlink(&outside_dir, root.join("escape")).expect("create symlink");
        let host = host_for(&root);
        let result = host
            .write_text_file(
                &root.join("escape").join("pwned.txt"),
                "no",
                CancellationToken::new(),
            )
            .await;
        assert!(
            result.is_err(),
            "symlink escape must be rejected: {result:?}"
        );
        assert!(!outside_dir.join("pwned.txt").exists());
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside_dir);
    }

    #[tokio::test]
    async fn terminal_lifecycle_runs_and_reports_exit() {
        let root = std::env::temp_dir().join(format!("wf-acp-host-term-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create root");
        let host = host_for(&root);
        let token = CancellationToken::new();
        let terminal_id = host
            .create_terminal(
                AcpTerminalCreateRequest {
                    command: "printf".to_string(),
                    args: vec!["hello-term".to_string()],
                    env: HashMap::new(),
                    cwd: None,
                    output_byte_limit: None,
                },
                token.clone(),
            )
            .await
            .expect("create terminal");
        let exit = host
            .wait_for_terminal_exit(&terminal_id, token.clone())
            .await
            .expect("wait for exit");
        assert_eq!(exit.exit_code, Some(0));
        let output = host
            .terminal_output(&terminal_id, token)
            .await
            .expect("read output");
        assert_eq!(output.output, "hello-term");
        host.release_terminal(&terminal_id, CancellationToken::new())
            .await
            .expect("release terminal");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn terminal_denies_blocked_command_and_filters_env() {
        let root = std::env::temp_dir().join(format!("wf-acp-host-env-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create root");
        let scope = ResolvedFileScope {
            conflict_mode_overrides: Vec::new(),
            enabled: true,
            read_prefixes: vec![root.display().to_string()],
            write_prefixes: vec![root.display().to_string()],
            checkpoint_prefixes: vec![root.display().to_string()],
            untracked_write_prefixes: Vec::new(),
            workdir: Some(root.display().to_string()),
            checkpoint_ignore_patterns: Vec::new(),
            checkpoint_force_include_prefixes: Vec::new(),
        };
        let context =
            ToolExecutionContext::new("exec-acp-env".to_string()).with_file_scope(Some(scope));
        let shell = ShellToolConfig {
            denied_commands: Some(vec!["rm".to_string()]),
            default_env: HashMap::from([("WF_TEMPLATE".to_string(), "yes".to_string())]),
            ..Default::default()
        };
        let host = ToolAcpHost::new(context, root.clone(), shell, None);
        let token = CancellationToken::new();
        let denied = host
            .create_terminal(
                AcpTerminalCreateRequest {
                    command: "rm".to_string(),
                    args: vec!["-rf".to_string(), "/".to_string()],
                    env: HashMap::new(),
                    cwd: None,
                    output_byte_limit: None,
                },
                token.clone(),
            )
            .await;
        assert!(denied.is_err(), "denied command must fail: {denied:?}");

        std::env::set_var("WF_HOST_SECRET", "leak");
        let terminal_id = host
            .create_terminal(
                AcpTerminalCreateRequest {
                    command: "sh".to_string(),
                    args: vec![
                        "-c".to_string(),
                        "echo ${WF_HOST_SECRET:-none}:$WF_TEMPLATE:$OVERLAY".to_string(),
                    ],
                    env: HashMap::from([("OVERLAY".to_string(), "explicit".to_string())]),
                    cwd: None,
                    output_byte_limit: None,
                },
                token.clone(),
            )
            .await
            .expect("create terminal");
        host.wait_for_terminal_exit(&terminal_id, token.clone())
            .await
            .expect("wait for exit");
        let output = host
            .terminal_output(&terminal_id, token)
            .await
            .expect("read output");
        assert!(
            output.output.contains("none:yes:explicit"),
            "unexpected terminal output: {}",
            output.output
        );
        std::env::remove_var("WF_HOST_SECRET");
        let _ = std::fs::remove_dir_all(&root);
    }

    fn host_with_shell(root: &Path, shell: ShellToolConfig) -> ToolAcpHost {
        let scope = ResolvedFileScope {
            conflict_mode_overrides: Vec::new(),
            enabled: true,
            read_prefixes: vec![root.display().to_string()],
            write_prefixes: vec![root.display().to_string()],
            checkpoint_prefixes: vec![root.display().to_string()],
            untracked_write_prefixes: Vec::new(),
            workdir: Some(root.display().to_string()),
            checkpoint_ignore_patterns: Vec::new(),
            checkpoint_force_include_prefixes: Vec::new(),
        };
        let context =
            ToolExecutionContext::new("exec-acp-term".to_string()).with_file_scope(Some(scope));
        ToolAcpHost::new(context, root.to_path_buf(), shell, None)
    }

    #[tokio::test]
    async fn terminal_ask_without_decider_fails_closed() {
        let root = std::env::temp_dir().join(format!("wf-acp-host-ask-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create root");
        let shell = ShellToolConfig {
            allowed_commands: vec!["ls".to_string()],
            ..Default::default()
        };
        let host = host_with_shell(&root, shell);
        let result = host
            .create_terminal(
                AcpTerminalCreateRequest {
                    command: "echo".to_string(),
                    args: vec!["needs-approval".to_string()],
                    env: HashMap::new(),
                    cwd: None,
                    output_byte_limit: None,
                },
                CancellationToken::new(),
            )
            .await;
        assert!(
            result.is_err(),
            "ask command without handler must fail: {result:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn terminal_cancel_and_timeout_kill_process() {
        let root = std::env::temp_dir().join(format!("wf-acp-host-kill-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create root");

        let shell = ShellToolConfig {
            allowed_commands: vec!["sh".to_string()],
            max_timeout_ms: 2_000,
            ..Default::default()
        };
        let host = host_with_shell(&root, shell);
        let token = CancellationToken::new();
        let terminal_id = host
            .create_terminal(
                AcpTerminalCreateRequest {
                    command: "sh".to_string(),
                    args: vec!["-c".to_string(), "sleep 5".to_string()],
                    env: HashMap::new(),
                    cwd: None,
                    output_byte_limit: None,
                },
                token.clone(),
            )
            .await
            .expect("create terminal");
        let cancel_trigger = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            cancel_trigger.cancel();
        });
        let result = host
            .wait_for_terminal_exit(&terminal_id, token.clone())
            .await;
        assert!(
            matches!(&result, Err(message) if message.contains("cancelled")),
            "expected cancelled wait, got {result:?}"
        );
        host.release_terminal(&terminal_id, CancellationToken::new())
            .await
            .expect("release terminal");

        let timeout_shell = ShellToolConfig {
            allowed_commands: vec!["sh".to_string()],
            max_timeout_ms: 50,
            ..Default::default()
        };
        let timeout_host = host_with_shell(&root, timeout_shell);
        let timeout_terminal = timeout_host
            .create_terminal(
                AcpTerminalCreateRequest {
                    command: "sh".to_string(),
                    args: vec!["-c".to_string(), "sleep 5".to_string()],
                    env: HashMap::new(),
                    cwd: None,
                    output_byte_limit: None,
                },
                CancellationToken::new(),
            )
            .await
            .expect("create timeout terminal");
        let timeout_result = timeout_host
            .wait_for_terminal_exit(&timeout_terminal, CancellationToken::new())
            .await;
        assert!(
            matches!(&timeout_result, Err(message) if message.contains("timeout")),
            "expected timeout error, got {timeout_result:?}"
        );
        timeout_host
            .release_terminal(&timeout_terminal, CancellationToken::new())
            .await
            .expect("release timeout terminal");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn agent_env_overlay_rejects_loader_and_path_overrides() {
        assert!(!agent_env_allowed("LD_PRELOAD"));
        assert!(!agent_env_allowed("ld_library_path"));
        assert!(!agent_env_allowed("DYLD_INSERT_LIBRARIES"));
        assert!(!agent_env_allowed("PATH"));
        assert!(agent_env_allowed("OVERLAY"));
    }

    #[tokio::test]
    async fn terminal_output_reports_exit_without_wait() {
        let root = std::env::temp_dir().join(format!("wf-acp-host-outexit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create root");
        let shell = ShellToolConfig {
            allowed_commands: vec!["printf".to_string()],
            ..Default::default()
        };
        let host = host_with_shell(&root, shell);
        let terminal_id = host
            .create_terminal(
                AcpTerminalCreateRequest {
                    command: "printf".to_string(),
                    args: vec!["done".to_string()],
                    env: HashMap::new(),
                    cwd: None,
                    output_byte_limit: None,
                },
                CancellationToken::new(),
            )
            .await
            .expect("create terminal");
        let mut exit_status = None;
        for _ in 0..200 {
            let output = host
                .terminal_output(&terminal_id, CancellationToken::new())
                .await
                .expect("terminal output");
            if output.exit_status.is_some() {
                exit_status = output.exit_status;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            exit_status.is_some(),
            "reaper must record exit without a wait call"
        );
        host.release_terminal(&terminal_id, CancellationToken::new())
            .await
            .expect("release terminal");
        let _ = std::fs::remove_dir_all(&root);
    }
}
