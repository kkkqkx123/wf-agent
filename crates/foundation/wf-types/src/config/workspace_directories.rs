use serde::{Deserialize, Serialize};

use crate::config::file_scope::{scope_path_contains, validate_scope_path, ExecutionFileScope};

/// Identifier of the built-in directory policy backing plan mode.
pub const BUILTIN_PLAN_DIRECTORY_POLICY_ID: &str = "plan";

/// Reserved directories a policy root must never equal or contain.
const RESERVED_ROOTS: &[&str] = &[
    ".git",
    ".wf-checkpoint-git",
    ".wf/meta",
    ".wf/tmp",
    ".wf-user",
];

/// Access level granted to one channel (agent tools, scripts, humans).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum DirectoryAccess {
    None,
    #[default]
    Read,
    ReadWrite,
}

impl DirectoryAccess {
    pub fn can_write(self) -> bool {
        matches!(self, Self::ReadWrite)
    }

    pub fn can_read(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Whether files under a policy root participate in file checkpoint history.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum DirectoryCheckpointMode {
    #[default]
    Tracked,
    Ignored,
}

/// Conflict-preflight override declared by a directory policy.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum DirectoryConflictMode {
    /// Keep the workspace-level conflict mode.
    #[default]
    Inherit,
    Off,
    Notify,
    RequireAck,
}

impl DirectoryConflictMode {
    /// Concrete preflight mode; `Inherit` yields `None` so the workspace
    /// configuration stays in force.
    pub fn to_file_conflict_mode(self) -> Option<crate::workspace_collaboration::FileConflictMode> {
        match self {
            DirectoryConflictMode::Inherit => None,
            DirectoryConflictMode::Off => {
                Some(crate::workspace_collaboration::FileConflictMode::Off)
            }
            DirectoryConflictMode::Notify => {
                Some(crate::workspace_collaboration::FileConflictMode::Notify)
            }
            DirectoryConflictMode::RequireAck => {
                Some(crate::workspace_collaboration::FileConflictMode::RequireAck)
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DirectoryCheckpointPolicy {
    #[serde(default)]
    pub mode: DirectoryCheckpointMode,
    /// Root-relative ignore patterns excluded even inside a tracked root.
    #[serde(default)]
    pub ignore: Vec<String>,
}

impl Default for DirectoryCheckpointPolicy {
    fn default() -> Self {
        Self {
            mode: DirectoryCheckpointMode::Tracked,
            ignore: Vec::new(),
        }
    }
}

/// Session-document naming rule for a policy root.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DirectoryNamingPolicy {
    /// File name template; must contain `<session>` and stay a single path
    /// segment.
    #[serde(default = "default_file_template")]
    pub file_template: String,
    /// Top-level workflow input key carrying the session key.
    #[serde(default = "default_session_key_input")]
    pub session_key_input: String,
    /// Input key that receives the resolved workspace-relative document path.
    #[serde(default = "default_path_variable")]
    pub path_variable: String,
    /// Input key that receives the resolved workspace-relative state directory.
    #[serde(default = "default_session_dir_variable")]
    pub session_dir_variable: String,
}

fn default_file_template() -> String {
    "<session>.md".to_string()
}

fn default_session_key_input() -> String {
    "session_key".to_string()
}

fn default_path_variable() -> String {
    "plan_path".to_string()
}

fn default_session_dir_variable() -> String {
    "plan_session_dir".to_string()
}

impl Default for DirectoryNamingPolicy {
    fn default() -> Self {
        Self {
            file_template: default_file_template(),
            session_key_input: default_session_key_input(),
            path_variable: default_path_variable(),
            session_dir_variable: default_session_dir_variable(),
        }
    }
}

/// A directory policy describes how the host treats one workspace directory
/// used for persistent artifacts: who may read or write it, how checkpoints
/// treat it and how conflict preflight behaves there.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceDirectoryPolicy {
    pub id: String,
    /// Workspace-relative directory root.
    pub root: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Agent file-tool access inside the root.
    #[serde(default = "default_access")]
    pub agent: DirectoryAccess,
    /// Script/sandbox access inside the root.
    #[serde(default = "default_access")]
    pub script: DirectoryAccess,
    /// Whether human-facing file APIs may write inside the root.
    #[serde(default = "default_human_editable")]
    pub human_editable: bool,
    #[serde(default)]
    pub checkpoint: DirectoryCheckpointPolicy,
    #[serde(default)]
    pub conflict_mode: DirectoryConflictMode,
    /// Optional session-document naming rule.
    #[serde(default)]
    pub naming: Option<DirectoryNamingPolicy>,
}

fn default_access() -> DirectoryAccess {
    DirectoryAccess::Read
}

fn default_human_editable() -> bool {
    true
}

/// Operator-level upper bounds for directory policies. Plugins can only
/// narrow relative to this host configuration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceDirectoryHostConfig {
    /// Workspace-relative prefixes plugin-declared policy roots may live under.
    #[serde(default = "default_allowed_roots")]
    pub allowed_roots: Vec<String>,
    /// When false, policies declaring `off`/`notify` conflict modes are
    /// rejected because they relax the workspace default.
    #[serde(default)]
    pub allow_conflict_relaxation: bool,
}

fn default_allowed_roots() -> Vec<String> {
    vec![".wf".to_string()]
}

impl Default for WorkspaceDirectoryHostConfig {
    fn default() -> Self {
        Self {
            allowed_roots: default_allowed_roots(),
            allow_conflict_relaxation: false,
        }
    }
}

/// Workflow-definition binding of one directory policy.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DirectoryBinding {
    pub policy: String,
    /// Input key carrying the session key; absent uses the policy naming rule.
    #[serde(default)]
    pub session_key_from: Option<String>,
}

/// Validate a policy root lexical shape: workspace-relative, normalized
/// without escape, not the workspace itself, not a reserved directory.
pub fn validate_policy_root(root: &str) -> Result<(), String> {
    if root.trim().is_empty() {
        return Err("directory policy root must not be empty".to_string());
    }
    if root.contains('\0') {
        return Err("directory policy root must not contain NUL".to_string());
    }
    if root.starts_with('/') {
        return Err(format!(
            "directory policy root '{root}' must be workspace-relative"
        ));
    }
    validate_scope_path(root, "directory policy root")?;
    let normalized = crate::config::file_scope::normalize_scope_path(root);
    if normalized == "." || normalized.is_empty() {
        return Err("directory policy root must not be the workspace root".to_string());
    }
    if normalized == ".wf" {
        return Err(
            "directory policy root must not be the .wf root itself; declare a subdirectory"
                .to_string(),
        );
    }
    for reserved in RESERVED_ROOTS {
        if scope_path_contains(reserved, &normalized) {
            return Err(format!(
                "directory policy root '{root}' targets reserved path '{reserved}'"
            ));
        }
    }
    if normalized.split('/').any(|seg| seg == "..") {
        return Err(format!(
            "directory policy root '{root}' must not contain '..'"
        ));
    }
    Ok(())
}

/// Validate one policy against a host config. `plugin_owned` applies the
/// stricter plugin rules: roots must sit inside the host allowlist and
/// conflict relaxation needs explicit operator permission.
pub fn validate_workspace_directory_policy(
    policy: &WorkspaceDirectoryPolicy,
    host: &WorkspaceDirectoryHostConfig,
    plugin_owned: bool,
    builtin_ids: &[&str],
) -> Result<(), String> {
    if policy.id.trim().is_empty() {
        return Err("directory policy id must not be empty".to_string());
    }
    if policy.id.contains('/') || policy.id.contains('\\') || policy.id.contains(' ') {
        return Err(format!(
            "directory policy id '{}' must be a single path-safe token",
            policy.id
        ));
    }
    if plugin_owned && builtin_ids.iter().any(|id| *id == policy.id) {
        return Err(format!(
            "directory policy '{}' is reserved by a built-in policy and cannot be overridden",
            policy.id
        ));
    }
    validate_policy_root(&policy.root)?;
    let normalized = crate::config::file_scope::normalize_scope_path(&policy.root);
    if plugin_owned {
        let allowed = host.allowed_roots.iter().any(|allowed_root| {
            let allowed_norm = crate::config::file_scope::normalize_scope_path(allowed_root);
            allowed_norm != "." && scope_path_contains(&allowed_norm, &normalized)
        });
        if !allowed {
            return Err(format!(
                "directory policy '{}' root '{}' is outside the allowed roots [{}]",
                policy.id,
                policy.root,
                host.allowed_roots.join(", ")
            ));
        }
    }
    if matches!(
        policy.conflict_mode,
        DirectoryConflictMode::Off | DirectoryConflictMode::Notify
    ) && plugin_owned
        && !host.allow_conflict_relaxation
    {
        return Err(format!(
            "directory policy '{}' relaxes conflict preflight to {:?}; enable allow_conflict_relaxation to permit it",
            policy.id, policy.conflict_mode
        ));
    }
    for pattern in &policy.checkpoint.ignore {
        crate::config::parse_checkpoint_ignore_pattern(pattern).map_err(|reason| {
            format!(
                "directory policy '{}' has an invalid checkpoint ignore pattern '{pattern}': {reason}",
                policy.id
            )
        })?;
    }
    if let Some(naming) = &policy.naming {
        validate_naming_policy(&policy.id, naming)?;
    }
    Ok(())
}

fn validate_naming_policy(policy_id: &str, naming: &DirectoryNamingPolicy) -> Result<(), String> {
    if !naming.file_template.contains("<session>") {
        return Err(format!(
            "directory policy '{policy_id}' file_template must contain '<session>'"
        ));
    }
    if naming.file_template.contains('/') || naming.file_template.contains('\\') {
        return Err(format!(
            "directory policy '{policy_id}' file_template must stay a single file name"
        ));
    }
    for (field, value) in [
        ("session_key_input", &naming.session_key_input),
        ("path_variable", &naming.path_variable),
        ("session_dir_variable", &naming.session_dir_variable),
    ] {
        if value.trim().is_empty() {
            return Err(format!(
                "directory policy '{policy_id}' {field} must not be empty"
            ));
        }
    }
    Ok(())
}

/// True when two workspace-relative roots overlap (equal or nested).
pub fn policy_roots_overlap(a: &str, b: &str) -> bool {
    let a = crate::config::file_scope::normalize_scope_path(a);
    let b = crate::config::file_scope::normalize_scope_path(b);
    scope_path_contains(&a, &b) || scope_path_contains(&b, &a)
}

/// Built-in policy backing plan mode: `.wf/plan`, tracked checkpoints with
/// the session state directory ignored, human-editable, require-ack writes.
pub fn builtin_plan_directory_policy() -> WorkspaceDirectoryPolicy {
    WorkspaceDirectoryPolicy {
        id: BUILTIN_PLAN_DIRECTORY_POLICY_ID.to_string(),
        root: ".wf/plan".to_string(),
        display_name: Some("Plan documents".to_string()),
        description: Some(
            "Session-scoped plan documents with persistent state for revision diffs".to_string(),
        ),
        agent: DirectoryAccess::ReadWrite,
        script: DirectoryAccess::ReadWrite,
        human_editable: true,
        checkpoint: DirectoryCheckpointPolicy {
            mode: DirectoryCheckpointMode::Tracked,
            ignore: vec![".state/**".to_string()],
        },
        conflict_mode: DirectoryConflictMode::RequireAck,
        naming: Some(DirectoryNamingPolicy::default()),
    }
}

/// Build the execution file-scope contribution for one resolved policy
/// binding. `allowed_write_paths` holds concrete workspace-relative paths
/// the policy grants this execution; `checkpoint_paths` holds the subset
/// tracked by file checkpoints while the rest becomes untracked writes.
pub fn synthesize_policy_scope_fragment(
    base: &ExecutionFileScope,
    write_paths: &[String],
    checkpoint_paths: &[String],
) -> ExecutionFileScope {
    let untracked: Vec<String> = write_paths
        .iter()
        .filter(|path| {
            !checkpoint_paths
                .iter()
                .any(|tracked| scope_path_contains(tracked, path))
        })
        .cloned()
        .collect();
    ExecutionFileScope {
        enabled: base.enabled.or(Some(true)),
        read_prefixes: base.read_prefixes.clone(),
        write_prefixes: Some(write_paths.to_vec()),
        checkpoint_prefixes: Some(checkpoint_paths.to_vec()),
        untracked_write_prefixes: if untracked.is_empty() {
            None
        } else {
            Some(untracked)
        },
        workdir: base.workdir.clone(),
        conflict_mode_overrides: base.conflict_mode_overrides.clone(),
        checkpoint_ignore_layers: base.checkpoint_ignore_layers.clone(),
        checkpoint_force_include_prefixes: base.checkpoint_force_include_prefixes.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_collaboration::FileConflictMode;

    #[test]
    fn builtin_plan_policy_validates() {
        let policy = builtin_plan_directory_policy();
        assert!(validate_workspace_directory_policy(
            &policy,
            &WorkspaceDirectoryHostConfig::default(),
            false,
            &[BUILTIN_PLAN_DIRECTORY_POLICY_ID]
        )
        .is_ok());
    }

    #[test]
    fn plugin_policy_rejects_reserved_id_and_outside_root() {
        let host = WorkspaceDirectoryHostConfig::default();
        let mut policy = builtin_plan_directory_policy();
        assert!(validate_workspace_directory_policy(
            &policy,
            &host,
            true,
            &[BUILTIN_PLAN_DIRECTORY_POLICY_ID]
        )
        .is_err());

        policy.id = "reports".to_string();
        policy.root = "artifacts/reports".to_string();
        let err = validate_workspace_directory_policy(
            &policy,
            &host,
            true,
            &[BUILTIN_PLAN_DIRECTORY_POLICY_ID],
        )
        .expect_err("outside allowed roots");
        assert!(err.contains("outside the allowed roots"));

        policy.root = ".wf/reports".to_string();
        assert!(validate_workspace_directory_policy(
            &policy,
            &host,
            true,
            &[BUILTIN_PLAN_DIRECTORY_POLICY_ID]
        )
        .is_ok());
    }

    #[test]
    fn plugin_policy_conflict_relaxation_needs_host_permission() {
        let mut policy = builtin_plan_directory_policy();
        policy.id = "reports".to_string();
        policy.root = ".wf/reports".to_string();
        policy.conflict_mode = DirectoryConflictMode::Notify;
        let host = WorkspaceDirectoryHostConfig::default();
        assert!(validate_workspace_directory_policy(&policy, &host, true, &["plan"]).is_err());
        let relaxed = WorkspaceDirectoryHostConfig {
            allow_conflict_relaxation: true,
            ..host
        };
        assert!(validate_workspace_directory_policy(&policy, &relaxed, true, &["plan"]).is_ok());
    }

    #[test]
    fn root_overlap_detection_covers_nesting() {
        assert!(policy_roots_overlap(".wf/plan", ".wf/plan/sub"));
        assert!(policy_roots_overlap(".wf/plan", ".wf/plan"));
        assert!(!policy_roots_overlap(".wf/plan", ".wf/reports"));
        assert!(!policy_roots_overlap(".wf/plan", ".wf/planning"));
    }

    #[test]
    fn scope_fragment_splits_tracked_and_untracked_writes() {
        let base = ExecutionFileScope {
            conflict_mode_overrides: None,
            read_prefixes: Some(vec!["/repo".to_string()]),
            workdir: Some("/repo".to_string()),
            checkpoint_ignore_layers: None,
            checkpoint_force_include_prefixes: None,
            ..ExecutionFileScope::default()
        };
        let fragment = synthesize_policy_scope_fragment(
            &base,
            &[
                ".wf/plan/doc.md".to_string(),
                ".wf/plan/.state/sessions/doc".to_string(),
            ],
            &[".wf/plan/doc.md".to_string()],
        );
        assert_eq!(
            fragment.write_prefixes,
            Some(vec![
                ".wf/plan/doc.md".to_string(),
                ".wf/plan/.state/sessions/doc".to_string()
            ])
        );
        assert_eq!(
            fragment.checkpoint_prefixes,
            Some(vec![".wf/plan/doc.md".to_string()])
        );
        assert_eq!(
            fragment.untracked_write_prefixes,
            Some(vec![".wf/plan/.state/sessions/doc".to_string()])
        );
    }

    #[test]
    fn conflict_override_maps_from_directory_mode() {
        let pairs = [
            (DirectoryConflictMode::Inherit, None),
            (DirectoryConflictMode::Off, Some(FileConflictMode::Off)),
            (
                DirectoryConflictMode::Notify,
                Some(FileConflictMode::Notify),
            ),
            (
                DirectoryConflictMode::RequireAck,
                Some(FileConflictMode::RequireAck),
            ),
        ];
        for (mode, expected) in pairs {
            assert_eq!(mode.to_file_conflict_mode(), expected);
        }
    }
}
