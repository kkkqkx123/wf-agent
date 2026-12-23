//! Canonical ACP host adapter for tool executions: permission requests are
//! translated into the shared approval request shape, filesystem requests
//! are scope-checked and checkpoint-recorded, and terminal requests run
//! under the shell command policy with captured output.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::Mutex as TokioMutex;
use tokio_util::sync::CancellationToken;

use serde_json::Value;
use wf_acp::host::{
    AcpHost, AcpPermissionDecider, AcpPermissionDecision, AcpPermissionRequest,
    AcpTerminalCreateRequest, AcpTerminalExitStatus, AcpTerminalOutput,
};
use wf_shell::command_safety::CommandPolicy;
use wf_types::config::file_scope::{normalize_scope_path, scope_path_contains};
use wf_types::effect::{FileMutation, FileOperation};
use wf_types::interaction::tool_approval::ToolApprovalRequestData;

use crate::approval::{ApprovalDecision, ToolApprovalCoordinator};
use crate::executor::trait_def::ToolExecutionContext;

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
    }
}

/// Policy-only permission decision used when no engine decider is attached:
/// the coordinator decides and `Ask` fails closed.
fn policy_only_decision(request: &AcpPermissionRequest) -> AcpPermissionDecision {
    let data = synthetic_approval_request(request);
    let coordinator = ToolApprovalCoordinator::new(
        wf_types::tool::approval::ToolApprovalOptions::balanced_defaults(),
    );
    match coordinator.evaluate(std::slice::from_ref(&data))[0] {
        ApprovalDecision::Approve => request.pick_allow_once(),
        ApprovalDecision::Deny(_) => request.pick_reject_once(),
        ApprovalDecision::Ask => AcpPermissionDecision::Cancelled,
    }
}

struct TerminalState {
    child: TokioMutex<Option<tokio::process::Child>>,
    buffer: Arc<TokioMutex<Vec<u8>>>,
    total_seen: Arc<std::sync::atomic::AtomicU64>,
    exit: TokioMutex<Option<AcpTerminalExitStatus>>,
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
    policy: CommandPolicy,
    terminals: Arc<TokioMutex<HashMap<String, Arc<TerminalState>>>>,
    terminal_seq: Arc<std::sync::atomic::AtomicU64>,
}

impl ToolAcpHost {
    pub fn new(context: ToolExecutionContext, cwd: PathBuf, policy: CommandPolicy) -> Self {
        let decider = context.acp_permission_decider.clone();
        Self {
            context,
            decider,
            cwd,
            policy,
            terminals: Arc::new(TokioMutex::new(HashMap::new())),
            terminal_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }

    fn scope(&self) -> Option<wf_types::config::file_scope::ResolvedFileScope> {
        self.context.file_scope.as_ref().cloned()
    }

    /// Canonicalize the deepest existing ancestor so symlink escapes are
    /// judged on the real location, then re-append the lexical tail.
    fn canonical_candidate(path: &Path) -> PathBuf {
        let mut current: &Path = path;
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        loop {
            match std::fs::canonicalize(current) {
                Ok(resolved) => {
                    let mut out = resolved;
                    for part in tail.iter().rev() {
                        out.push(part);
                    }
                    return out;
                }
                Err(_) => match current.file_name() {
                    Some(name) => {
                        tail.push(name.to_os_string());
                        match current.parent() {
                            Some(parent) => current = parent,
                            None => return path.to_path_buf(),
                        }
                    }
                    None => return path.to_path_buf(),
                },
            }
        }
    }

    fn prefix_contains(prefixes: &[String], candidate: &Path) -> bool {
        let canonical_candidate = Self::canonical_candidate(candidate);
        let candidate_text = canonical_candidate.to_string_lossy();
        prefixes.iter().any(|prefix| {
            // A prefix that exists on disk decides by canonical location:
            // symlink aliases of an allowed root stay allowed, escapes out
            // of a lexically matching prefix do not.
            if let Ok(canonical_prefix) = std::fs::canonicalize(prefix) {
                return scope_path_contains(
                    &canonical_prefix.to_string_lossy(),
                    &normalize_scope_path(&candidate_text),
                );
            }
            scope_path_contains(prefix, &candidate_text)
        })
    }

    fn resolve_checked(&self, raw_path: &Path, want_write: bool) -> Result<PathBuf, String> {
        let absolute = if raw_path.is_absolute() {
            raw_path.to_path_buf()
        } else {
            self.cwd.join(raw_path)
        };
        let normalized = PathBuf::from(normalize_scope_path(&absolute.to_string_lossy()));
        let canonical = Self::canonical_candidate(&normalized);
        if let Some(scope) = self.scope() {
            if !scope.enabled {
                if want_write {
                    return Err(format!(
                        "path '{}' cannot be written: the file channel is closed for this execution",
                        absolute.display()
                    ));
                }
                return Ok(normalized);
            }
            let allowed = if want_write {
                let mut prefixes = scope.write_prefixes.clone();
                prefixes.extend(scope.untracked_write_prefixes.iter().cloned());
                prefixes
            } else {
                scope.read_prefixes.clone()
            };
            if allowed.is_empty() || !Self::prefix_contains(&allowed, &canonical) {
                let kind = if want_write { "write" } else { "read" };
                return Err(format!(
                    "path '{}' is outside the allowed {kind} prefixes for this execution",
                    absolute.display()
                ));
            }
            return Ok(normalized);
        }
        // Scope-less executions fall back to the session cwd subtree.
        let cwd_canonical = Self::canonical_candidate(&self.cwd);
        if !scope_path_contains(
            &cwd_canonical.to_string_lossy(),
            &canonical.to_string_lossy(),
        ) {
            return Err(format!(
                "path '{}' is outside the session working directory '{}'",
                absolute.display(),
                self.cwd.display()
            ));
        }
        Ok(normalized)
    }

    fn in_checkpoint_prefixes(&self, path: &Path) -> bool {
        match self.scope() {
            Some(scope) => {
                !scope.enabled || Self::prefix_contains(&scope.checkpoint_prefixes, path)
            }
            None => true,
        }
    }

    fn record_write(&self, path: &Path, content: &[u8], existed: bool) {
        let Some(session) = self.context.checkpoint_session.as_ref() else {
            return;
        };
        if !self.in_checkpoint_prefixes(path) {
            return;
        }
        let operation = if existed {
            FileOperation::Modified
        } else {
            FileOperation::Created
        };
        let mutation = FileMutation::new(path.to_path_buf(), operation)
            .with_execution(self.context.execution_id.clone())
            .with_content(content.to_vec(), wf_checkpoint::sha256_hex(content));
        let stats = session.record_file_mutation(&self.context.execution_id, mutation);
        if !stats.out_of_scope.is_empty() || !stats.failed.is_empty() {
            tracing::warn!(
                execution = %self.context.execution_id,
                path = %path.display(),
                "ACP write checkpoint apply incomplete"
            );
        }
    }

    async fn terminal(&self, terminal_id: &str) -> Result<Arc<TerminalState>, String> {
        let terminals = self.terminals.lock().await;
        terminals
            .get(terminal_id)
            .cloned()
            .ok_or_else(|| format!("unknown terminal '{terminal_id}'"))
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
            None => policy_only_decision(request),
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
        let resolved = self.resolve_checked(path, false)?;
        let content = tokio::fs::read_to_string(&resolved)
            .await
            .map_err(|e| format!("failed to read '{}': {e}", resolved.display()))?;
        check_cancelled(&cancel)?;
        let start = line.map(|l| l.saturating_sub(1) as usize).unwrap_or(0);
        let take = limit.map(|l| l as usize).unwrap_or(usize::MAX);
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
        let resolved = self.resolve_checked(path, true)?;
        if resolved.is_dir() {
            return Err(format!("path '{}' is a directory", resolved.display()));
        }
        let existed = resolved.exists();
        if let Some(parent) = resolved.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("failed to create directory '{}': {e}", parent.display()))?;
        }
        tokio::fs::write(&resolved, content)
            .await
            .map_err(|e| format!("failed to write '{}': {e}", resolved.display()))?;
        self.record_write(&resolved, content.as_bytes(), existed);
        Ok(())
    }

    async fn create_terminal(
        &self,
        request: AcpTerminalCreateRequest,
        cancel: CancellationToken,
    ) -> Result<String, String> {
        check_cancelled(&cancel)?;
        if self.policy.is_denied(&request.command) {
            return Err(format!(
                "command '{}' is denied by the shell command policy",
                request.command
            ));
        }
        let cwd = match &request.cwd {
            Some(cwd) => self.resolve_checked(cwd, true)?,
            None => self.cwd.clone(),
        };
        let byte_limit = request
            .output_byte_limit
            .map(|limit| limit as usize)
            .filter(|limit| *limit > 0)
            .unwrap_or(256 * 1024);
        let mut cmd = Command::new(&request.command);
        cmd.args(&request.args)
            .current_dir(&cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(false)
            .envs(&request.env);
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
        let buffer = Arc::new(TokioMutex::new(Vec::new()));
        let total = Arc::new(std::sync::atomic::AtomicU64::new(0));
        if let Some(stdout) = child.stdout.take() {
            let buffer_clone = buffer.clone();
            let total_clone = total.clone();
            tokio::spawn(async move {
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
            });
        }
        if let Some(stderr) = child.stderr.take() {
            let buffer_clone = buffer.clone();
            let total_clone = total.clone();
            tokio::spawn(async move {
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
            });
        }
        let seq = self
            .terminal_seq
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let terminal_id = format!("acp-terminal-{seq}");
        let state = Arc::new(TerminalState {
            child: TokioMutex::new(Some(child)),
            buffer,
            total_seen: total,
            exit: TokioMutex::new(None),
        });
        self.terminals
            .lock()
            .await
            .insert(terminal_id.clone(), state);
        Ok(terminal_id)
    }

    async fn terminal_output(
        &self,
        terminal_id: &str,
        _cancel: CancellationToken,
    ) -> Result<AcpTerminalOutput, String> {
        let state = self.terminal(terminal_id).await?;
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
        let state = self.terminal(terminal_id).await?;
        loop {
            if let Some(status) = state.exit.lock().await.clone() {
                return Ok(status);
            }
            {
                let mut guard = state.child.lock().await;
                if let Some(child) = guard.as_mut() {
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            let exit = exit_status_of(&status);
                            *state.exit.lock().await = Some(exit.clone());
                            return Ok(exit);
                        }
                        Ok(None) => {}
                        Err(e) => return Err(format!("failed to wait for terminal: {e}")),
                    }
                } else if let Some(status) = state.exit.lock().await.clone() {
                    return Ok(status);
                }
            }
            check_cancelled(&cancel)?;
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    async fn kill_terminal(
        &self,
        terminal_id: &str,
        _cancel: CancellationToken,
    ) -> Result<(), String> {
        let state = self.terminal(terminal_id).await?;
        let mut guard = state.child.lock().await;
        if let Some(child) = guard.as_mut() {
            kill_child(child);
        }
        Ok(())
    }

    async fn release_terminal(
        &self,
        terminal_id: &str,
        _cancel: CancellationToken,
    ) -> Result<(), String> {
        let mut terminals = self.terminals.lock().await;
        if let Some(state) = terminals.remove(terminal_id) {
            let mut guard = state.child.lock().await;
            if let Some(child) = guard.as_mut() {
                kill_child(child);
            }
        }
        Ok(())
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

fn kill_child(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: pid comes from the live child handle owned by this host.
        unsafe {
            libc::killpg(pid as libc::pid_t, libc::SIGTERM);
        }
    }
    let _ = child.start_kill();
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
            enabled: true,
            read_prefixes: vec![root.display().to_string()],
            write_prefixes: vec![root.display().to_string()],
            checkpoint_prefixes: vec![root.display().to_string()],
            untracked_write_prefixes: Vec::new(),
            workdir: Some(root.display().to_string()),
        };
        let context =
            ToolExecutionContext::new("exec-acp-test".to_string()).with_file_scope(Some(scope));
        ToolAcpHost::new(
            context,
            root.to_path_buf(),
            CommandPolicy::default_allowed(),
        )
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
}
