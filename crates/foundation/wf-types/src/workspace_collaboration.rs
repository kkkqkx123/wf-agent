//! Shared contracts for multi-session workspace collaboration: file conflict
//! notices, command resource locks, session workspace bindings and
//! coordinator events.

use serde::{Deserialize, Serialize};

/// Policy applied when a write targets a file modified by another session or
/// an external editor.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum FileConflictMode {
    /// No pre-write checks and no notices.
    Off,
    /// Warn and continue writing (default).
    #[default]
    Notify,
    /// Reject writes until the caller explicitly acknowledges the conflict.
    RequireAck,
}

impl FileConflictMode {
    pub fn as_str(self) -> &'static str {
        match self {
            FileConflictMode::Off => "off",
            FileConflictMode::Notify => "notify",
            FileConflictMode::RequireAck => "require_ack",
        }
    }
}

/// Workspace isolation mode selected per independent session. Sub-agents and
/// workflow child executions always inherit their owning session and never
/// change this mode.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SessionWorkspaceMode {
    /// Share the source workspace with other sessions (default).
    #[default]
    Shared,
    /// Run in a detached Git worktree rooted outside the source workspace.
    Worktree,
}

impl SessionWorkspaceMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionWorkspaceMode::Shared => "shared",
            SessionWorkspaceMode::Worktree => "worktree",
        }
    }
}

/// One command-to-resource mapping rule. A command segment matches when its
/// executable basename is listed and, if `args_prefix` is present, the first
/// argument tokens equal the configured prefix in order.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CommandLockRule {
    pub resource: String,
    pub executables: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args_prefix: Option<Vec<String>>,
}

impl CommandLockRule {
    pub fn matches(&self, executable: &str, args: &[String]) -> bool {
        let base = executable.rsplit(['/', '\\']).next().unwrap_or(executable);
        if !self.executables.iter().any(|item| item == base) {
            return false;
        }
        match &self.args_prefix {
            None => true,
            Some(prefix) => {
                prefix.len() <= args.len()
                    && prefix
                        .iter()
                        .zip(args.iter())
                        .all(|(expected, actual)| expected == actual)
            }
        }
    }
}

/// Workspace collaboration configuration. Lives under the file-checkpoint
/// configuration surface rather than a new fixed infrastructure file.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceCollaborationConfig {
    /// Master switch for coordination features.
    #[serde(default = "default_collaboration_enabled")]
    pub enabled: bool,
    /// Pre-write file conflict behavior.
    #[serde(default)]
    pub file_conflict_mode: FileConflictMode,
    /// Session presence lease in milliseconds.
    #[serde(default = "default_presence_ttl_ms")]
    pub presence_ttl_ms: u64,
    /// Default wait budget for command resource locks in milliseconds.
    #[serde(default = "default_lock_timeout_ms")]
    pub lock_default_timeout_ms: u64,
    /// Automatically map commands to configured resources. Disable to require
    /// explicit `lock_resources` declarations on shell tools.
    #[serde(default = "default_auto_lock_commands")]
    pub auto_lock_commands: bool,
    /// Command-to-resource mapping rules.
    #[serde(default = "default_command_lock_rules")]
    pub command_lock_rules: Vec<CommandLockRule>,
    /// Management root for session worktrees. `None` uses a per-user data
    /// directory derived from the source workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_root: Option<String>,
}

const fn default_collaboration_enabled() -> bool {
    true
}

const fn default_presence_ttl_ms() -> u64 {
    30_000
}

const fn default_lock_timeout_ms() -> u64 {
    60_000
}

const fn default_auto_lock_commands() -> bool {
    true
}

impl Default for WorkspaceCollaborationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            file_conflict_mode: FileConflictMode::default(),
            presence_ttl_ms: default_presence_ttl_ms(),
            lock_default_timeout_ms: default_lock_timeout_ms(),
            auto_lock_commands: true,
            command_lock_rules: default_command_lock_rules(),
            worktree_root: None,
        }
    }
}

/// Default conservative build/check/test resource mapping.
pub fn default_command_lock_rules() -> Vec<CommandLockRule> {
    let rule = |resource: &str, executables: &[&str], args: Option<&[&str]>| CommandLockRule {
        resource: resource.to_string(),
        executables: executables.iter().map(|item| item.to_string()).collect(),
        args_prefix: args.map(|items| items.iter().map(|item| item.to_string()).collect()),
    };
    vec![
        rule("rust.build", &["cargo"], Some(&["build"])),
        rule("rust.build", &["cargo"], Some(&["check"])),
        rule("rust.build", &["cargo"], Some(&["clippy"])),
        rule("test", &["cargo"], Some(&["test"])),
        rule("test", &["pytest"], None),
        rule("test", &["go"], Some(&["test"])),
        rule("node.typecheck", &["tsc"], None),
        rule("node.typecheck", &["vue-tsc"], None),
        rule(
            "node.build",
            &["npm", "pnpm", "yarn", "bun"],
            Some(&["run", "build"]),
        ),
        rule(
            "node.typecheck",
            &["npm", "pnpm", "yarn", "bun"],
            Some(&["run", "typecheck"]),
        ),
        rule("cpp.build", &["cmake"], Some(&["--build"])),
        rule("cpp.build", &["make", "ninja", "msbuild"], None),
    ]
}

impl WorkspaceCollaborationConfig {
    /// Startup validation: reject zero budgets and malformed rules.
    pub fn validate(&self) -> Result<(), String> {
        if self.presence_ttl_ms == 0 {
            return Err("workspace collaboration presence_ttl_ms must not be zero".to_string());
        }
        if self.lock_default_timeout_ms == 0 {
            return Err(
                "workspace collaboration lock_default_timeout_ms must not be zero".to_string(),
            );
        }
        for (index, rule) in self.command_lock_rules.iter().enumerate() {
            if !valid_resource_name(&rule.resource) {
                return Err(format!(
                    "workspace collaboration command_lock_rules[{index}].resource is invalid: '{}'",
                    rule.resource
                ));
            }
            if rule.executables.is_empty()
                || rule
                    .executables
                    .iter()
                    .any(|item| item.is_empty() || item.contains('/') || item.contains('\\'))
            {
                return Err(format!(
                    "workspace collaboration command_lock_rules[{index}].executables must list non-empty basenames"
                ));
            }
            if rule
                .args_prefix
                .as_ref()
                .is_some_and(|prefix| prefix.iter().any(|item| item.is_empty()))
            {
                return Err(format!(
                    "workspace collaboration command_lock_rules[{index}].args_prefix must not contain empty tokens"
                ));
            }
        }
        if let Some(root) = self.worktree_root.as_deref() {
            if root.trim().is_empty() || root.contains('\0') {
                return Err("workspace collaboration worktree_root must be non-empty".to_string());
            }
        }
        Ok(())
    }

    /// Resolve matching resources for one parsed command segment.
    pub fn resources_for_segment(&self, executable: &str, args: &[String]) -> Vec<String> {
        if !self.auto_lock_commands {
            return Vec::new();
        }
        let mut resources = Vec::new();
        for rule in &self.command_lock_rules {
            if rule.matches(executable, args) && !resources.contains(&rule.resource) {
                resources.push(rule.resource.clone());
            }
        }
        resources
    }

    /// Map a full command string (shell segments) to the union of matched
    /// resources. Segments with dynamic expansion are skipped.
    pub fn resources_for_command(&self, command: &str) -> Vec<String> {
        if !self.auto_lock_commands {
            return Vec::new();
        }
        let mut resources = Vec::new();
        for segment in wf_sandbox_segments(command) {
            if segment_has_dynamic_expansion(&segment) {
                continue;
            }
            let tokens = split_segment_tokens(&segment);
            let Some((executable, args)) = tokens.split_first() else {
                continue;
            };
            for resource in self.resources_for_segment(executable, args) {
                if !resources.contains(&resource) {
                    resources.push(resource);
                }
            }
        }
        resources
    }
}

fn valid_resource_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' || c == ':')
}

/// Split a shell command into segments using a quote-aware separator scan.
/// Mirrors the chain parser used by the execution policy.
fn wf_sandbox_segments(command: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut chars = command.chars().peekable();
    while let Some(ch) = chars.next() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            current.push(ch);
            escaped = true;
            continue;
        }
        if let Some(active) = quote {
            current.push(ch);
            if ch == active {
                quote = None;
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            current.push(ch);
            continue;
        }
        if matches!(ch, ';' | '|' | '&' | '\n') {
            if ch == '&' && chars.peek() == Some(&'&') {
                chars.next();
            }
            if ch == '|' && chars.peek() == Some(&'|') {
                chars.next();
            }
            if !current.trim().is_empty() {
                segments.push(current.trim().to_string());
            }
            current.clear();
            continue;
        }
        current.push(ch);
    }
    if !current.trim().is_empty() {
        segments.push(current.trim().to_string());
    }
    segments
}

fn segment_has_dynamic_expansion(segment: &str) -> bool {
    segment.contains("$(")
        || segment.contains('`')
        || segment.contains("${")
        || segment.contains("<(")
        || segment.contains(">(")
        || (!segment.contains('\'')
            && segment
                .split_whitespace()
                .any(|token| token.starts_with('$') || token.starts_with('~')))
}

fn split_segment_tokens(segment: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in segment.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            continue;
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            } else {
                current.push(ch);
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            continue;
        }
        if ch.is_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(ch);
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    // Drop leading environment assignments from a segment.
    let first_command = tokens
        .iter()
        .position(|token| !token.contains('=') || token.starts_with('-'))
        .unwrap_or(tokens.len());
    tokens.into_iter().skip(first_command).collect()
}

/// Kind of file conflict notice.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FileConflictKind {
    /// Written by another session that is currently active.
    OtherSessionModified,
    /// Written by another session whose presence is no longer active.
    InactiveSessionModified,
    /// Changed by a human editor or an external process.
    ExternalModified,
    /// The file no longer matches the version this execution observed.
    BaselineChanged,
}

/// Structured conflict notice. Never carries file contents.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileConflictNotice {
    pub path: String,
    pub kind: FileConflictKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_session_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_actor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_changed_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    pub other_active: bool,
    pub external: bool,
}

impl FileConflictNotice {
    /// Short model-visible warning line (no file content).
    pub fn summary_line(&self) -> String {
        let source = match &self.other_session_title {
            Some(title) if !title.is_empty() => match &self.other_session_id {
                Some(id) => format!("session '{title}' ({id})"),
                None => format!("session '{title}'"),
            },
            _ => match &self.other_session_id {
                Some(id) => format!("session {id}"),
                None => "an external process".to_string(),
            },
        };
        let state = if self.external {
            "outside this session"
        } else if self.other_active {
            "another active session"
        } else {
            "an inactive session"
        };
        let actor = self
            .other_actor
            .as_deref()
            .map(|actor| format!(" by {actor}"))
            .unwrap_or_default();
        format!(
            "Workspace notice: '{}' was modified {}{} ({source}); another session or editor changed it after your last observation.",
            self.path,
            if self.external { "" } else { "by " },
            format_args!("{state}{actor}")
        )
    }
}

/// Persisted workspace binding of a session created in worktree mode.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionWorkspaceBinding {
    pub mode: SessionWorkspaceMode,
    pub source_workspace: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_commit: Option<String>,
    pub created_at: i64,
}

/// One active or recent session known to a workspace coordinator.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceSessionInfo {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub workspace_root: String,
    pub mode: SessionWorkspaceMode,
    pub active: bool,
    pub last_seen_at: i64,
    #[serde(default)]
    pub executions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<SessionWorkspaceBinding>,
}

/// Current holder of one resource lock.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LockHolder {
    pub resource: String,
    pub session_id: String,
    pub execution_id: String,
    pub acquired_at: i64,
    pub command_summary: String,
    #[serde(default)]
    pub reentrant: u32,
}

/// One queued waiter for a resource lock.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LockWaiter {
    pub resource: String,
    pub session_id: String,
    pub execution_id: String,
    pub since: i64,
    pub command_summary: String,
}

/// Snapshot of holders and waiters of one resource.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResourceLockStatus {
    pub workspace_root: String,
    pub resource: String,
    #[serde(default)]
    pub holders: Vec<LockHolder>,
    #[serde(default)]
    pub waiters: Vec<LockWaiter>,
}

/// One recorded file change used for freshness and conflict summaries.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceChangeSummary {
    pub path: String,
    pub source: String,
    pub timestamp: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

/// Lock lifecycle actions emitted by the coordinator.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LockAction {
    Waiting,
    Acquired,
    Released,
    TimedOut,
    Cancelled,
}

impl LockAction {
    pub fn as_str(self) -> &'static str {
        match self {
            LockAction::Waiting => "waiting",
            LockAction::Acquired => "acquired",
            LockAction::Released => "released",
            LockAction::TimedOut => "timed_out",
            LockAction::Cancelled => "cancelled",
        }
    }
}

/// One coordinator event broadcast to listeners (API bridge, tests, UI).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkspaceCoordinatorEvent {
    FileConflict {
        workspace_root: String,
        execution_id: String,
        session_id: Option<String>,
        notice: FileConflictNotice,
        detected_at: i64,
    },
    LockChanged {
        workspace_root: String,
        action: LockAction,
        resources: Vec<String>,
        session_id: String,
        execution_id: String,
        holder: Option<LockHolder>,
        waited_ms: Option<u64>,
    },
    SessionChanged {
        workspace_root: String,
        session: WorkspaceSessionInfo,
    },
    ChangeRecorded {
        workspace_root: String,
        epoch: u64,
        change: WorkspaceChangeSummary,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_rules_map_build_and_test_commands() {
        let config = WorkspaceCollaborationConfig::default();
        assert_eq!(
            config.resources_for_command("cargo build --release"),
            vec!["rust.build".to_string()]
        );
        assert_eq!(
            config.resources_for_command("cargo test && tsc --noEmit"),
            vec!["test".to_string(), "node.typecheck".to_string()]
        );
        assert!(config.resources_for_command("echo hi").is_empty());
    }

    #[test]
    fn dynamic_segments_are_not_auto_locked() {
        let config = WorkspaceCollaborationConfig::default();
        assert!(config.resources_for_command("$BUILD_TOOL build").is_empty());
    }

    #[test]
    fn auto_lock_can_be_disabled() {
        let config = WorkspaceCollaborationConfig {
            auto_lock_commands: false,
            ..Default::default()
        };
        assert!(config.resources_for_command("cargo build").is_empty());
    }

    #[test]
    fn validate_rejects_zero_budgets() {
        let config = WorkspaceCollaborationConfig {
            presence_ttl_ms: 0,
            ..Default::default()
        };
        assert!(config.validate().is_err());
        let config = WorkspaceCollaborationConfig {
            lock_default_timeout_ms: 0,
            ..Default::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn config_round_trips_with_defaults() {
        let parsed: WorkspaceCollaborationConfig = serde_json::from_str("{}").unwrap();
        assert!(parsed.enabled);
        assert_eq!(parsed.file_conflict_mode, FileConflictMode::Notify);
        assert!(parsed.validate().is_ok());
    }
}
