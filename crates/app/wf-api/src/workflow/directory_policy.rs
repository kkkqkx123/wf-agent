//! Persistent directory policies: registry, execution-time binding
//! resolution, session document naming and the atomic claim protocol.
//!
//! A workflow definition binds directory policies by id. Before an execution
//! starts, this module resolves each binding against the built-in policies
//! and plugin-declared policies, claims the session document path without
//! overwriting foreign files, injects the resolved paths into the execution
//! input and narrows the execution file scope, conflict overrides and
//! checkpoint tracking accordingly.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use wf_types::config::file_scope::{
    normalize_scope_path, ConflictModeOverride, ExecutionFileScope,
};
use wf_types::config::workspace_directories::{
    builtin_plan_directory_policy, policy_roots_overlap, validate_workspace_directory_policy,
    DirectoryAccess, DirectoryBinding, DirectoryCheckpointMode, DirectoryConflictMode,
    DirectoryNamingPolicy, WorkspaceDirectoryHostConfig, WorkspaceDirectoryPolicy,
    BUILTIN_PLAN_DIRECTORY_POLICY_ID,
};
use wf_types::config::CheckpointIgnoreLayer;
use wf_types::workflow::WorkflowDefinition;

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};
use wf_storage::adapter::BaseStorageAdapter;

/// Subdirectory under a policy root holding machine-local state.
pub const STATE_DIR_NAME: &str = ".state";

/// Entity variable set after directory bindings resolve successfully. The
/// launch guard requires it whenever a definition declares bindings, so a
/// launch path that skips binding resolution fails closed instead of running
/// with an un-narrowed file scope.
pub const BINDINGS_RESOLVED_VAR: &str = "workflow_directory_bindings_resolved";

const SESSIONS_DIR_NAME: &str = "sessions";
const CLAIMS_FILE_NAME: &str = "claims.json";
const MAX_SLUG_CHARS: usize = 48;
const MAX_NAME_PROBES: u32 = 10_000;
/// Files inside a session state directory that survive lazy recycling;
/// anything else is a stale leftover of a past run and is removed on the
/// next successful claim.
const RESERVED_STATE_FILES: &[&str] = &["claims.json", "baseline.md", "review.diff"];
const RESERVED_SLUGS: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Registry of directory policies after built-in seeding, plugin ingestion
/// and host-limit validation. Rejected plugin declarations are remembered so
/// a binding that references one fails with the rejection reason.
#[derive(Debug, Clone)]
pub struct DirectoryPolicyRegistry {
    policies: Vec<WorkspaceDirectoryPolicy>,
    rejected: Vec<(String, String)>,
}

impl DirectoryPolicyRegistry {
    /// Build the registry: built-in policies first, then plugin-declared
    /// policies (generic JSON converted to the typed contract). Invalid,
    /// duplicate-id or overlapping plugin declarations are rejected.
    pub fn load(ctx: &ApiContext) -> Self {
        Self::build(
            vec![builtin_plan_directory_policy()],
            ctx.plugin_source.workspace_directory_policies(),
            &ctx.workspace_directories,
        )
    }

    pub fn build(
        builtins: Vec<WorkspaceDirectoryPolicy>,
        plugin_values: Vec<Value>,
        host: &WorkspaceDirectoryHostConfig,
    ) -> Self {
        let builtin_ids: Vec<String> = builtins.iter().map(|policy| policy.id.clone()).collect();
        let builtin_id_refs: Vec<&str> = builtin_ids.iter().map(String::as_str).collect();
        let mut policies = Vec::new();
        let mut rejected = Vec::new();
        for policy in builtins {
            if let Err(reason) =
                validate_workspace_directory_policy(&policy, host, false, &builtin_id_refs)
            {
                tracing::error!(
                    policy_id = %policy.id,
                    %reason,
                    "built-in directory policy rejected"
                );
                rejected.push((policy.id.clone(), reason));
                continue;
            }
            if policies.iter().any(|existing: &WorkspaceDirectoryPolicy| {
                policy_roots_overlap(&existing.root, &policy.root)
            }) {
                let reason = format!("root '{}' overlaps another policy", policy.root);
                rejected.push((policy.id.clone(), reason));
                continue;
            }
            policies.push(policy);
        }
        for value in plugin_values {
            let parsed: Result<WorkspaceDirectoryPolicy, _> = serde_json::from_value(value.clone());
            let policy = match parsed {
                Ok(policy) => policy,
                Err(error) => {
                    tracing::error!(%error, "plugin workspace directory declaration rejected");
                    rejected.push((String::new(), format!("invalid declaration: {error}")));
                    continue;
                }
            };
            let policy_id = policy.id.clone();
            if let Err(reason) =
                validate_workspace_directory_policy(&policy, host, true, &builtin_id_refs)
            {
                tracing::error!(%policy_id, %reason, "plugin workspace directory rejected");
                rejected.push((policy_id, reason));
                continue;
            }
            if let Some(existing) = policies.iter().find(|p| p.id == policy.id) {
                let reason = format!("duplicate policy id conflicts with '{}'", existing.id);
                tracing::error!(%policy_id, %reason, "plugin workspace directory rejected");
                rejected.push((policy_id, reason));
                continue;
            }
            if let Some(existing) = policies
                .iter()
                .find(|existing| policy_roots_overlap(&existing.root, &policy.root))
            {
                let reason = format!(
                    "root '{}' overlaps policy '{}' root '{}'",
                    policy.root, existing.id, existing.root
                );
                tracing::error!(%policy_id, %reason, "plugin workspace directory rejected");
                rejected.push((policy_id, reason));
                continue;
            }
            policies.push(policy);
        }
        Self { policies, rejected }
    }

    pub fn get(&self, id: &str) -> Option<&WorkspaceDirectoryPolicy> {
        self.policies.iter().find(|policy| policy.id == id)
    }

    pub fn policies(&self) -> &[WorkspaceDirectoryPolicy] {
        &self.policies
    }

    pub fn rejection(&self, id: &str) -> Option<&str> {
        self.rejected
            .iter()
            .find(|(rejected_id, _)| rejected_id == id)
            .map(|(_, reason)| reason.as_str())
    }
}

/// Persistent claim record stored next to a session document.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct SessionClaim {
    /// Full-hash of the original session key (distinguishes keys that slug
    /// to the same document name).
    session_key_hash: String,
    /// Workspace-relative document path this record claims.
    document: String,
    /// Most recent execution id owning the claim.
    active_execution_id: String,
    /// Epoch milliseconds when the record was last written. Optional so
    /// legacy records without the field still deserialize.
    #[serde(default)]
    claimed_at_ms: Option<i64>,
}

/// Result of resolving one directory binding against an execution.
#[derive(Debug, Clone)]
pub struct ResolvedDirectoryBinding {
    pub policy_id: String,
    pub document_path: Option<String>,
    pub state_dir: Option<String>,
    pub write_paths: Vec<String>,
    pub checkpoint_paths: Vec<String>,
    pub checkpoint_ignore_layer: Option<CheckpointIgnoreLayer>,
    pub conflict_override: Option<ConflictModeOverride>,
    pub variables: Vec<(String, Value)>,
}

/// Resolved directory policy output for one execution: the narrowed scope
/// plus top-level variables the bindings publish into the execution.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedBindings {
    pub scope: ExecutionFileScope,
    pub variables: std::collections::BTreeMap<String, Value>,
}

/// Resolve every directory binding of a workflow definition for one
/// execution. Returns the resolved bindings plus an updated execution scope
/// and input map.
pub(crate) async fn resolve_bindings(
    ctx: &ApiContext,
    definition: &WorkflowDefinition,
    execution_id: &str,
    workspace_root: &Path,
    input: &mut Option<Value>,
    base_scope: Option<&ExecutionFileScope>,
) -> ApiResult<Option<ResolvedBindings>> {
    let Some(bindings) = definition
        .config
        .as_ref()
        .and_then(|config| config.directories.as_ref())
    else {
        return Ok(None);
    };
    if bindings.is_empty() {
        return Ok(None);
    }
    let registry = DirectoryPolicyRegistry::load(ctx);
    let mut input_object = match input.take() {
        Some(Value::Object(map)) => map,
        Some(other) => {
            *input = Some(other);
            return Err(ApiError::Validation(
                "directory policy bindings require an object workflow input".to_string(),
            ));
        }
        None => Map::new(),
    };

    let mut resolved = Vec::new();
    for binding in bindings {
        resolved.push(
            resolve_binding(
                ctx,
                &registry,
                binding,
                execution_id,
                workspace_root,
                &mut input_object,
            )
            .await?,
        );
    }
    *input = Some(Value::Object(input_object));

    let mut variables = std::collections::BTreeMap::new();
    for binding in &resolved {
        for (name, value) in &binding.variables {
            variables.insert(name.clone(), value.clone());
        }
    }
    let scope = synthesize_scope(base_scope, workspace_root, &resolved);
    Ok(Some(ResolvedBindings { scope, variables }))
}

async fn resolve_binding(
    ctx: &ApiContext,
    registry: &DirectoryPolicyRegistry,
    binding: &DirectoryBinding,
    execution_id: &str,
    workspace_root: &Path,
    input: &mut Map<String, Value>,
) -> ApiResult<ResolvedDirectoryBinding> {
    let policy = match registry.get(&binding.policy) {
        Some(policy) => policy.clone(),
        None => {
            let detail = registry
                .rejection(&binding.policy)
                .map(|reason| format!(": {reason}"))
                .unwrap_or_default();
            return Err(ApiError::Validation(format!(
                "directory policy '{}' is not available{}",
                binding.policy, detail
            )));
        }
    };
    let root_relative = normalize_scope_path(&policy.root);
    let root_path = workspace_root.join(&root_relative);

    let Some(naming) = policy.naming.clone() else {
        let write_enabled = policy.agent.can_write() || policy.script.can_write();
        let (write_paths, checkpoint_paths) = if write_enabled {
            match policy.checkpoint.mode {
                DirectoryCheckpointMode::Tracked => {
                    (vec![root_relative.clone()], vec![root_relative.clone()])
                }
                DirectoryCheckpointMode::Ignored => (vec![root_relative.clone()], Vec::new()),
            }
        } else {
            (Vec::new(), Vec::new())
        };
        return Ok(ResolvedDirectoryBinding {
            policy_id: policy.id.clone(),
            document_path: None,
            state_dir: None,
            write_paths,
            checkpoint_paths,
            checkpoint_ignore_layer: policy_checkpoint_ignore_layer(&root_relative, &policy),
            conflict_override: conflict_override_for_policy(workspace_root, &policy),
            variables: Vec::new(),
        });
    };

    let session_key_input = binding
        .session_key_from
        .clone()
        .unwrap_or_else(|| naming.session_key_input.clone());
    let session_key = match input.get(&session_key_input).and_then(Value::as_str) {
        Some(value) if !value.trim().is_empty() => value.to_string(),
        _ => execution_id.to_string(),
    };

    let ClaimSelection {
        doc_name,
        state_dir_relative,
    } = claim_session_document(
        ctx,
        &root_path,
        &root_relative,
        &naming,
        &session_key,
        execution_id,
    )
    .await?;

    let document_relative = format!("{root_relative}/{doc_name}");
    input.insert(
        naming.path_variable.clone(),
        Value::String(document_relative.clone()),
    );
    input.insert(
        naming.session_dir_variable.clone(),
        Value::String(state_dir_relative.clone()),
    );

    let write_enabled = policy.agent.can_write() || policy.script.can_write();
    let mut write_paths = Vec::new();
    let mut checkpoint_paths = Vec::new();
    if write_enabled {
        write_paths.push(document_relative.clone());
        match policy.checkpoint.mode {
            DirectoryCheckpointMode::Tracked => checkpoint_paths.push(document_relative.clone()),
            DirectoryCheckpointMode::Ignored => {}
        }
        if policy.script.can_write() {
            write_paths.push(state_dir_relative.clone());
        }
    }

    let mut variables = vec![
        (
            naming.path_variable.clone(),
            Value::String(document_relative.clone()),
        ),
        (
            naming.session_dir_variable.clone(),
            Value::String(state_dir_relative.clone()),
        ),
    ];
    variables.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(ResolvedDirectoryBinding {
        policy_id: policy.id.clone(),
        document_path: Some(document_relative),
        state_dir: Some(state_dir_relative),
        write_paths,
        checkpoint_paths,
        checkpoint_ignore_layer: policy_checkpoint_ignore_layer(&root_relative, &policy),
        conflict_override: conflict_override_for_policy(workspace_root, &policy),
        variables,
    })
}

fn synthesize_scope(
    base: Option<&ExecutionFileScope>,
    workspace_root: &Path,
    resolved: &[ResolvedDirectoryBinding],
) -> ExecutionFileScope {
    let root_abs = normalize_scope_path(&workspace_root.to_string_lossy());
    let default_scope = ExecutionFileScope::default();
    let base = base.unwrap_or(&default_scope);
    let to_abs = |path: &str| -> String {
        if path.starts_with('/') {
            normalize_scope_path(path)
        } else {
            normalize_scope_path(&format!("{root_abs}/{path}"))
        }
    };
    let mut write_abs: Vec<String> = Vec::new();
    let mut checkpoint_abs: Vec<String> = Vec::new();
    for binding in resolved {
        write_abs.extend(binding.write_paths.iter().map(|p| to_abs(p)));
        checkpoint_abs.extend(binding.checkpoint_paths.iter().map(|p| to_abs(p)));
    }
    let mut untracked_abs: Vec<String> = Vec::new();
    for path in &write_abs {
        if !checkpoint_abs
            .iter()
            .any(|tracked| wf_types::config::file_scope::scope_path_contains(tracked, path))
        {
            untracked_abs.push(path.clone());
        }
    }
    let mut overrides = base.conflict_mode_overrides.clone().unwrap_or_default();
    let mut ignore_layers = base.checkpoint_ignore_layers.clone().unwrap_or_default();
    let mut force_include = base
        .checkpoint_force_include_prefixes
        .clone()
        .unwrap_or_default();
    for binding in resolved {
        if let Some(entry) = binding.conflict_override.clone() {
            overrides.push(entry);
        }
        if let Some(layer) = &binding.checkpoint_ignore_layer {
            if !ignore_layers.contains(layer) {
                ignore_layers.push(layer.clone());
            }
        }
        for prefix in &binding.checkpoint_paths {
            if !force_include.contains(prefix) {
                force_include.push(prefix.clone());
            }
        }
    }
    let read_prefixes = base
        .read_prefixes
        .clone()
        .or_else(|| Some(vec![root_abs.clone()]));
    let workdir = base.workdir.clone().or_else(|| Some(root_abs.clone()));
    ExecutionFileScope {
        enabled: base.enabled.or(Some(true)),
        read_prefixes,
        write_prefixes: Some(write_abs),
        checkpoint_prefixes: Some(checkpoint_abs),
        untracked_write_prefixes: if untracked_abs.is_empty() {
            None
        } else {
            Some(untracked_abs)
        },
        workdir,
        conflict_mode_overrides: if overrides.is_empty() {
            None
        } else {
            Some(overrides)
        },
        checkpoint_ignore_layers: if ignore_layers.is_empty() {
            None
        } else {
            Some(ignore_layers)
        },
        checkpoint_force_include_prefixes: if force_include.is_empty() {
            None
        } else {
            Some(force_include)
        },
    }
}

/// Build the policy's root-anchored checkpoint ignore layer. Patterns stay
/// in their root-relative gitignore form (including negation) so the scanner
/// can evaluate them as one ordered layer instead of concatenating a
/// workspace-relative prefix onto each line.
fn policy_checkpoint_ignore_layer(
    root_relative: &str,
    policy: &wf_types::config::workspace_directories::WorkspaceDirectoryPolicy,
) -> Option<CheckpointIgnoreLayer> {
    if policy.checkpoint.mode == DirectoryCheckpointMode::Ignored
        || policy.checkpoint.ignore.is_empty()
    {
        return None;
    }
    Some(CheckpointIgnoreLayer::new(
        root_relative.to_string(),
        policy.checkpoint.ignore.clone(),
    ))
}

/// Outcome of the session document claim protocol.
struct ClaimSelection {
    doc_name: String,
    state_dir_relative: String,
}

async fn claim_session_document(
    ctx: &ApiContext,
    root_path: &Path,
    root_relative: &str,
    naming: &DirectoryNamingPolicy,
    session_key: &str,
    execution_id: &str,
) -> ApiResult<ClaimSelection> {
    let slug = slugify_session_key(session_key);
    let session_hash = wf_checkpoint::sha256_hex(session_key.as_bytes());
    let hash_suffix = &session_hash[..8.min(session_hash.len())];
    let exec_suffix = &execution_id[..8.min(execution_id.len())];

    let mut candidates: Vec<String> = Vec::new();
    let primary_doc = render_file_name(&naming.file_template, &slug);
    let primary_active_same_session =
        primary_claim_is_active_same_session(ctx, root_path, &slug, &session_hash, execution_id)
            .await;
    candidates.push(primary_doc);
    if primary_active_same_session {
        // The same session already has a live execution on the primary
        // document: take the execution-scoped name before the hash name.
        candidates.push(render_file_name(
            &naming.file_template,
            &format!("{slug}-{exec_suffix}"),
        ));
    }
    candidates.push(render_file_name(
        &naming.file_template,
        &format!("{slug}-{hash_suffix}"),
    ));
    candidates.push(render_file_name(
        &naming.file_template,
        &format!("{slug}-{hash_suffix}-{exec_suffix}"),
    ));
    for index in 2..=MAX_NAME_PROBES {
        candidates.push(render_file_name(
            &naming.file_template,
            &format!("{slug}-{hash_suffix}-{index}"),
        ));
    }

    for doc_name in candidates {
        match try_claim_candidate(
            ctx,
            root_path,
            root_relative,
            &doc_name,
            &session_hash,
            execution_id,
        )
        .await?
        {
            CandidateOutcome::Claimed(state_dir_relative) => {
                return Ok(ClaimSelection {
                    doc_name,
                    state_dir_relative,
                });
            }
            CandidateOutcome::Skip => continue,
        }
    }
    Err(ApiError::Conflict(format!(
        "unable to allocate a session document name for session key '{session_key}'"
    )))
}

enum CandidateOutcome {
    Claimed(String),
    Skip,
}

async fn primary_claim_is_active_same_session(
    ctx: &ApiContext,
    root_path: &Path,
    doc_name: &str,
    session_hash: &str,
    execution_id: &str,
) -> bool {
    let doc_stem = doc_name.strip_suffix(".md").unwrap_or(doc_name);
    let claims_path = root_path
        .join(STATE_DIR_NAME)
        .join(SESSIONS_DIR_NAME)
        .join(doc_stem)
        .join(CLAIMS_FILE_NAME);
    let raw = match fs::read_to_string(&claims_path) {
        Ok(raw) => raw,
        Err(_) => return false,
    };
    let claim: SessionClaim = match serde_json::from_str(&raw) {
        Ok(claim) => claim,
        Err(_) => return false,
    };
    claim.session_key_hash == session_hash
        && claim.active_execution_id != execution_id
        && execution_is_active(ctx, &claim.active_execution_id).await
}

async fn try_claim_candidate(
    ctx: &ApiContext,
    root_path: &Path,
    root_relative: &str,
    doc_name: &str,
    session_hash: &str,
    execution_id: &str,
) -> ApiResult<CandidateOutcome> {
    let doc_stem = doc_name.strip_suffix(".md").unwrap_or(doc_name);
    let state_dir_relative =
        format!("{root_relative}/{STATE_DIR_NAME}/{SESSIONS_DIR_NAME}/{doc_stem}");
    let state_dir = root_path
        .join(STATE_DIR_NAME)
        .join(SESSIONS_DIR_NAME)
        .join(doc_stem);
    let claims_path = state_dir.join(CLAIMS_FILE_NAME);
    let doc_path = root_path.join(doc_name);

    if claims_path.exists() {
        let raw = match fs::read_to_string(&claims_path) {
            Ok(raw) => raw,
            Err(_) => return Ok(CandidateOutcome::Skip),
        };
        let claim: SessionClaim = match serde_json::from_str(&raw) {
            Ok(claim) => claim,
            Err(_) => return Ok(CandidateOutcome::Skip),
        };
        if claim.session_key_hash != session_hash {
            return Ok(CandidateOutcome::Skip);
        }
        if claim.active_execution_id != execution_id {
            match claim_owner_state(ctx, &claim.active_execution_id).await {
                ClaimOwnerState::Active => return Ok(CandidateOutcome::Skip),
                ClaimOwnerState::Finished => {}
                ClaimOwnerState::Unknown => {
                    // A claim owned by an execution this runtime knows
                    // nothing about (another process or a lost record):
                    // treat it as occupied instead of recycling blindly.
                    tracing::warn!(
                        claim = %claims_path.display(),
                        owner = %claim.active_execution_id,
                        "session document claim references an execution unknown to this runtime; treating it as occupied"
                    );
                    return Ok(CandidateOutcome::Skip);
                }
            }
        }
        // Same session, no other live owner: reuse the existing document.
        let updated = SessionClaim {
            session_key_hash: session_hash.to_string(),
            document: doc_name.to_string(),
            active_execution_id: execution_id.to_string(),
            claimed_at_ms: Some(wf_common::epoch_ms()),
        };
        write_claim_atomic(&claims_path, &updated)?;
        recycle_state_dir(&state_dir);
        return Ok(CandidateOutcome::Claimed(state_dir_relative));
    }

    if doc_path.exists() {
        // A document on disk that no claim record owns is foreign: never
        // overwrite it, move on to the next candidate name.
        return Ok(CandidateOutcome::Skip);
    }

    ensure_plan_dirs(root_path, &state_dir)?;
    let claim = SessionClaim {
        session_key_hash: session_hash.to_string(),
        document: doc_name.to_string(),
        active_execution_id: execution_id.to_string(),
        claimed_at_ms: Some(wf_common::epoch_ms()),
    };
    match create_claim_exclusive(&claims_path, &claim) {
        Ok(()) => {
            recycle_state_dir(&state_dir);
            Ok(CandidateOutcome::Claimed(state_dir_relative))
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            // Lost the race: another resolver created the claim first.
            Ok(CandidateOutcome::Skip)
        }
        Err(error) => Err(ApiError::execution(format!(
            "failed to claim session document '{}': {error}",
            doc_path.display()
        ))),
    }
}

fn ensure_plan_dirs(root_path: &Path, state_dir: &Path) -> ApiResult<()> {
    fs::create_dir_all(state_dir).map_err(|error| {
        ApiError::execution(format!(
            "failed to create plan state directory '{}': {error}",
            state_dir.display()
        ))
    })?;
    // Exclude the machine-local state tree from git while keeping the
    // document itself versionable.
    let gitignore_path = root_path.join(".gitignore");
    if !gitignore_path.exists() {
        let _ = fs::write(&gitignore_path, format!("{STATE_DIR_NAME}/\n"));
    }
    Ok(())
}

fn create_claim_exclusive(claims_path: &Path, claim: &SessionClaim) -> std::io::Result<()> {
    if let Some(parent) = claims_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(claims_path)?;
    let payload = serde_json::to_vec_pretty(claim).unwrap_or_else(|_| b"{}".to_vec());
    file.write_all(&payload)?;
    file.sync_all()?;
    Ok(())
}

/// Lazily recycle the session state directory: drop stale leftovers (temp
/// files, extra snapshots) so repeated runs converge to the claim record
/// plus the latest baseline and diff. Called only after a successful claim.
fn recycle_state_dir(state_dir: &Path) {
    let entries = match fs::read_dir(state_dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(CLAIMS_FILE_NAME) || RESERVED_STATE_FILES.contains(&name.as_str()) {
            continue;
        }
        if entry.path().is_dir() {
            let _ = fs::remove_dir_all(entry.path());
        } else {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn write_claim_atomic(claims_path: &Path, claim: &SessionClaim) -> ApiResult<()> {
    let payload = serde_json::to_vec_pretty(claim).unwrap_or_else(|_| b"{}".to_vec());
    let temp_path = claims_path.with_extension("json.tmp");
    fs::write(&temp_path, &payload).map_err(|error| {
        ApiError::execution(format!(
            "failed to write claim record '{}': {error}",
            claims_path.display()
        ))
    })?;
    fs::rename(&temp_path, claims_path).map_err(|error| {
        ApiError::execution(format!(
            "failed to update claim record '{}': {error}",
            claims_path.display()
        ))
    })?;
    Ok(())
}

/// Judgement of the claim's owning execution, from every available evidence
/// source: the in-memory entity registry first, then the persisted execution
/// record (which also covers another runtime process sharing the workspace
/// storage). `Unknown` means no evidence anywhere: fail-safe treated as
/// still occupied, with a warning so cross-process leftovers stay visible.
enum ClaimOwnerState {
    Active,
    Finished,
    Unknown,
}

async fn claim_owner_state(ctx: &ApiContext, execution_id: &str) -> ClaimOwnerState {
    if let Some(entity) = ctx.workflow_execution(execution_id) {
        return if entity.state.read().await.status().is_terminal() {
            ClaimOwnerState::Finished
        } else {
            ClaimOwnerState::Active
        };
    }
    match ctx.storage.workflow_execution.load(execution_id).await {
        Ok(Some(record)) => {
            // Terminal wire statuses of a persisted execution record.
            match record.status {
                wf_types::ExecutionStatus::Completed
                | wf_types::ExecutionStatus::Failed
                | wf_types::ExecutionStatus::Cancelled
                | wf_types::ExecutionStatus::Stopped
                | wf_types::ExecutionStatus::Timeout => ClaimOwnerState::Finished,
                _ => ClaimOwnerState::Active,
            }
        }
        Ok(None) => ClaimOwnerState::Unknown,
        Err(error) => {
            tracing::warn!(
                %execution_id,
                %error,
                "failed to load the persisted execution record for a claim ownership check"
            );
            ClaimOwnerState::Unknown
        }
    }
}

async fn execution_is_active(ctx: &ApiContext, execution_id: &str) -> bool {
    matches!(
        claim_owner_state(ctx, execution_id).await,
        ClaimOwnerState::Active
    )
}

/// Convert a raw session key into a deterministic file-name slug.
pub fn slugify_session_key(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() || lower == '_' || lower == '.' {
            if out.len() < MAX_SLUG_CHARS {
                out.push(lower);
            }
            last_dash = false;
        } else if !last_dash && !out.is_empty() && out.len() < MAX_SLUG_CHARS {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches(|ch| ch == '-' || ch == '.').to_string();
    if trimmed.is_empty() {
        return "session".to_string();
    }
    if trimmed == "." || trimmed == ".." || RESERVED_SLUGS.contains(&trimmed.as_str()) {
        return format!("s-{trimmed}");
    }
    trimmed
}

fn render_file_name(template: &str, slug: &str) -> String {
    template.replace("<session>", slug)
}

/// Resolve the workspace root for directory binding resolution: the
/// execution directory wins, then the scope workdir, then the first read
/// prefix (absolute only).
pub fn workspace_root_from_execution(
    _ctx: &ApiContext,
    directory: Option<&str>,
    scope: Option<&ExecutionFileScope>,
) -> Option<PathBuf> {
    if let Some(directory) = directory.filter(|dir| !dir.trim().is_empty()) {
        return Some(PathBuf::from(directory));
    }
    if let Some(scope) = scope {
        if let Some(workdir) = scope
            .workdir
            .as_deref()
            .filter(|dir| !dir.trim().is_empty())
        {
            return Some(PathBuf::from(workdir));
        }
        if let Some(read) = scope
            .read_prefixes
            .as_ref()
            .and_then(|prefixes| prefixes.first())
        {
            if read.starts_with('/') {
                return Some(PathBuf::from(read));
            }
        }
    }
    None
}

/// Ensure the `.wf/plan` root and its `.gitignore` exist for the built-in
/// plan policy. Called when the built-in policy directory is first needed.
pub fn builtin_plan_root(workspace_root: &Path) -> PathBuf {
    workspace_root.join(".wf").join("plan")
}

/// True when the policy id refers to the built-in plan policy.
pub fn is_builtin_plan_policy(id: &str) -> bool {
    id == BUILTIN_PLAN_DIRECTORY_POLICY_ID
}

/// Convert a resolved binding's policy into the file-scope conflict
/// override (if the policy declares a concrete mode).
pub fn conflict_override_for_policy(
    workspace_root: &Path,
    policy: &WorkspaceDirectoryPolicy,
) -> Option<ConflictModeOverride> {
    let mode = policy.conflict_mode.to_file_conflict_mode()?;
    let prefix = normalize_scope_path(
        &workspace_root
            .join(normalize_scope_path(&policy.root))
            .to_string_lossy(),
    );
    Some(ConflictModeOverride { prefix, mode })
}

/// Default agent/script write check used by tests and callers.
pub fn policy_allows_machine_write(policy: &WorkspaceDirectoryPolicy) -> bool {
    policy.agent == DirectoryAccess::ReadWrite || policy.script == DirectoryAccess::ReadWrite
}

/// Read-only projection of one registered directory policy for the API
/// surface: exactly what a policy declares, no runtime state.
#[derive(Debug, Clone, Serialize)]
pub struct DirectoryPolicyView {
    pub id: String,
    pub root: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `none` / `read` / `read_write` access of agent file tools.
    pub agent: String,
    /// `none` / `read` / `read_write` access of script nodes and sandboxes.
    pub script: String,
    pub human_editable: bool,
    /// `tracked` / `ignored` checkpoint handling of the root.
    pub checkpoint_mode: String,
    /// Root-relative ignore patterns that stay excluded even in a tracked
    /// root.
    pub checkpoint_ignore: Vec<String>,
    /// `inherit` / `off` / `notify` / `require_ack` write-conflict preflight.
    pub conflict_mode: String,
    /// Session-document naming summary; absent for plain directory scopes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub naming: Option<DirectoryNamingView>,
    /// Where the policy came from: the built-in registry or a plugin id.
    pub source: String,
}

fn access_as_str(access: DirectoryAccess) -> &'static str {
    match access {
        DirectoryAccess::None => "none",
        DirectoryAccess::Read => "read",
        DirectoryAccess::ReadWrite => "read_write",
    }
}

fn checkpoint_mode_as_str(mode: DirectoryCheckpointMode) -> &'static str {
    match mode {
        DirectoryCheckpointMode::Tracked => "tracked",
        DirectoryCheckpointMode::Ignored => "ignored",
    }
}

fn conflict_mode_as_str(mode: DirectoryConflictMode) -> &'static str {
    match mode {
        DirectoryConflictMode::Inherit => "inherit",
        DirectoryConflictMode::Off => "off",
        DirectoryConflictMode::Notify => "notify",
        DirectoryConflictMode::RequireAck => "require_ack",
    }
}

/// Read-only naming projection of a directory policy.
#[derive(Debug, Clone, Serialize)]
pub struct DirectoryNamingView {
    pub file_template: String,
    pub session_key_input: String,
    pub path_variable: String,
    pub session_dir_variable: String,
}

/// Project every registered directory policy into its read-only API form.
/// Registry construction performs the admission validation, so the view is
/// just a serialization of what the host would enforce.
pub fn directory_policy_views(ctx: &ApiContext) -> Vec<DirectoryPolicyView> {
    let registry = DirectoryPolicyRegistry::load(ctx);
    registry
        .policies()
        .iter()
        .map(|policy| DirectoryPolicyView {
            id: policy.id.clone(),
            root: policy.root.clone(),
            display_name: policy.display_name.clone(),
            description: policy.description.clone(),
            agent: access_as_str(policy.agent).to_string(),
            script: access_as_str(policy.script).to_string(),
            human_editable: policy.human_editable,
            checkpoint_mode: checkpoint_mode_as_str(policy.checkpoint.mode).to_string(),
            checkpoint_ignore: policy.checkpoint.ignore.clone(),
            conflict_mode: conflict_mode_as_str(policy.conflict_mode).to_string(),
            naming: policy.naming.as_ref().map(|naming| DirectoryNamingView {
                file_template: naming.file_template.clone(),
                session_key_input: naming.session_key_input.clone(),
                path_variable: naming.path_variable.clone(),
                session_dir_variable: naming.session_dir_variable.clone(),
            }),
            source: if is_builtin_plan_policy(&policy.id) {
                "builtin".to_string()
            } else {
                "plugin".to_string()
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::config::workspace_directories::WorkspaceDirectoryPolicy;

    fn policy(id: &str, root: &str) -> WorkspaceDirectoryPolicy {
        WorkspaceDirectoryPolicy {
            id: id.to_string(),
            root: root.to_string(),
            display_name: None,
            description: None,
            agent: DirectoryAccess::ReadWrite,
            script: DirectoryAccess::ReadWrite,
            human_editable: true,
            checkpoint: Default::default(),
            conflict_mode: Default::default(),
            naming: Some(DirectoryNamingPolicy::default()),
        }
    }

    #[test]
    fn slugify_is_deterministic_and_safe() {
        assert_eq!(
            slugify_session_key("Fix Login Timeout!"),
            "fix-login-timeout"
        );
        assert_eq!(slugify_session_key("  ../..  "), "session");
        assert_eq!(slugify_session_key("CON"), "s-con");
        assert_eq!(slugify_session_key("a/b\\c"), "a-b-c");
        assert!(slugify_session_key(&"x".repeat(120)).len() <= 48);
    }

    #[test]
    fn registry_rejects_duplicate_and_overlapping_plugin_policies() {
        let host = WorkspaceDirectoryHostConfig::default();
        let mut plan_override = policy("plan", ".wf/plan");
        plan_override.conflict_mode = Default::default();
        let overlap = policy("nested", ".wf/plan/sub");
        let registry = DirectoryPolicyRegistry::build(
            vec![builtin_plan_directory_policy()],
            vec![
                serde_json::to_value(&plan_override).expect("serialize"),
                serde_json::to_value(&overlap).expect("serialize"),
            ],
            &host,
        );
        assert!(registry.get("plan").is_some());
        assert!(registry.get("nested").is_none());
        assert!(registry
            .rejection("nested")
            .unwrap_or_default()
            .contains("overlaps"));
    }

    #[test]
    fn registry_accepts_valid_plugin_policy() {
        let host = WorkspaceDirectoryHostConfig::default();
        let mut reports = policy("reports", ".wf/reports");
        reports.conflict_mode =
            wf_types::config::workspace_directories::DirectoryConflictMode::RequireAck;
        let registry = DirectoryPolicyRegistry::build(
            vec![builtin_plan_directory_policy()],
            vec![serde_json::to_value(&reports).expect("serialize")],
            &host,
        );
        assert!(registry.get("reports").is_some());
    }
    fn test_ctx() -> ApiContext {
        ApiContext::new(
            wf_storage::context::StorageContext::new_memory(),
            std::sync::Arc::new(wf_resource::registry::ResourceRegistries::new()),
        )
    }

    async fn resolve_plan_binding(
        ctx: &ApiContext,
        root: &Path,
        session_key: &str,
        execution_id: &str,
    ) -> ApiResult<ResolvedDirectoryBinding> {
        let registry = DirectoryPolicyRegistry::load(ctx);
        let binding = DirectoryBinding {
            policy: "plan".to_string(),
            session_key_from: None,
        };
        let mut input = Map::new();
        input.insert(
            "session_key".to_string(),
            Value::String(session_key.to_string()),
        );
        resolve_binding(ctx, &registry, &binding, execution_id, root, &mut input).await
    }

    /// Seed a persisted terminal execution record, mirroring production
    /// where every claim owner has a persisted record before a later
    /// execution re-claims the same session document.
    async fn seed_terminal_execution(ctx: &ApiContext, execution_id: &str) {
        let record: wf_types::workflow_execution::WorkflowExecution =
            serde_json::from_value(serde_json::json!({
                "id": execution_id,
                "workflow_id": "wf-test",
                "status": "completed",
                "started_at": 0
            }))
            .expect("terminal execution record");
        ctx.storage
            .workflow_execution
            .save(&record)
            .await
            .expect("seed execution record");
    }

    #[tokio::test]
    async fn claim_creates_plan_document_and_reuses_for_same_session() {
        let ctx = test_ctx();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let first = resolve_plan_binding(&ctx, root, "Fix Login Timeout", "exec-1")
            .await
            .expect("first claim");
        assert_eq!(
            first.state_dir.as_deref(),
            Some(".wf/plan/.state/sessions/fix-login-timeout")
        );
        assert!(root.join(".wf/plan/.gitignore").exists());
        let claims = root.join(".wf/plan/.state/sessions/fix-login-timeout/claims.json");
        assert!(claims.exists());

        // A second execution for the same session reuses the same document
        // once the earlier execution is not live.
        seed_terminal_execution(&ctx, "exec-1").await;
        let second = resolve_plan_binding(&ctx, root, "Fix Login Timeout", "exec-2")
            .await
            .expect("second claim");
        assert_eq!(second.document_path, first.document_path);
    }

    #[tokio::test]
    async fn claim_disambiguates_sessions_and_never_overwrites_foreign_files() {
        let ctx = test_ctx();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // Two different session keys that slugify to the same name.
        let first = resolve_plan_binding(&ctx, root, "Fix Login", "exec-a")
            .await
            .expect("first");
        let second = resolve_plan_binding(&ctx, root, "fix-login!", "exec-b")
            .await
            .expect("second");
        assert_ne!(first.document_path, second.document_path);
        assert!(second
            .document_path
            .as_deref()
            .unwrap_or_default()
            .contains("-"));

        // A foreign file at the primary name is never claimed or overwritten.
        std::fs::create_dir_all(root.join(".wf/plan")).unwrap();
        std::fs::write(root.join(".wf/plan/manual.md"), "hand written").unwrap();
        let foreign = resolve_plan_binding(&ctx, root, "manual", "exec-c")
            .await
            .expect("foreign");
        let path = foreign.document_path.unwrap_or_default();
        assert_ne!(path, ".wf/plan/manual.md");
        assert_eq!(
            std::fs::read_to_string(root.join(".wf/plan/manual.md")).unwrap(),
            "hand written"
        );
    }

    #[tokio::test]
    async fn concurrent_same_session_execution_uses_execution_suffix() {
        let ctx = test_ctx();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let first = resolve_plan_binding(&ctx, root, "same-session", "exec-live-1")
            .await
            .expect("first");
        let entity = std::sync::Arc::new(
            wf_workflow::WorkflowExecutionEntity::new(
                wf_types::Id::from("exec-live-1"),
                wf_types::Id::from("wf"),
            )
            .with_directory(Some(root.to_string_lossy().to_string())),
        );
        {
            use wf_core::MutableRegistry;
            let _ = ctx
                .workflow_executions
                .register("exec-live-1".to_string(), entity);
        }
        let second = resolve_plan_binding(&ctx, root, "same-session", "exec-live-2")
            .await
            .expect("second");
        assert_ne!(first.document_path, second.document_path);
        assert!(second
            .document_path
            .as_deref()
            .unwrap_or_default()
            .contains("-exec-liv"));
    }

    #[tokio::test]
    async fn claim_recycles_stale_state_files_and_keeps_reserved_ones() {
        let ctx = test_ctx();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let first = resolve_plan_binding(&ctx, root, "recycle-session", "exec-r1")
            .await
            .expect("first claim");
        let state_dir = root.join(".wf/plan/.state/sessions/recycle-session");
        assert!(state_dir.join("claims.json").exists());

        // Stale leftovers of past runs plus the reserved snapshots.
        std::fs::write(state_dir.join("baseline.md"), "baseline").unwrap();
        std::fs::write(state_dir.join("review.diff"), "diff").unwrap();
        std::fs::write(state_dir.join("claims.json.tmp"), "stale").unwrap();
        std::fs::write(state_dir.join("old-snapshot.md"), "stale").unwrap();
        std::fs::create_dir(state_dir.join("old-subdir")).unwrap();

        // A re-claim of the same session (previous execution terminal) runs
        // the lazy recycle.
        seed_terminal_execution(&ctx, "exec-r1").await;
        let _second = resolve_plan_binding(&ctx, root, "recycle-session", "exec-r2")
            .await
            .expect("second claim");
        assert!(state_dir.join("claims.json").exists());
        assert!(state_dir.join("baseline.md").exists());
        assert!(state_dir.join("review.diff").exists());
        assert!(!state_dir.join("claims.json.tmp").exists());
        assert!(!state_dir.join("old-snapshot.md").exists());
        assert!(!state_dir.join("old-subdir").exists());
        let _ = first;
    }

    #[test]
    fn legacy_claim_record_without_timestamp_parses() {
        let legacy = serde_json::json!({
            "session_key_hash": "abc",
            "document": "doc.md",
            "active_execution_id": "exec-1",
        });
        let claim: SessionClaim = serde_json::from_value(legacy).expect("legacy record parses");
        assert_eq!(claim.claimed_at_ms, None);
        assert_eq!(claim.document, "doc.md");
    }

    #[tokio::test]
    async fn claim_skips_corrupt_claim_record_and_uses_next_candidate() {
        let ctx = test_ctx();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // A corrupted claim record at the primary document name must not
        // fail the resolution nor be trusted; the resolver moves on to the
        // next candidate name.
        let state_dir = root.join(".wf/plan/.state/sessions/corrupt-session");
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::write(state_dir.join("claims.json"), "not json at all").unwrap();

        let resolved = resolve_plan_binding(&ctx, root, "corrupt-session", "exec-c1")
            .await
            .expect("claim despite corrupt record");
        let path = resolved.document_path.unwrap_or_default();
        assert_ne!(path, ".wf/plan/corrupt-session.md");
        assert!(
            path.starts_with(".wf/plan/corrupt-session-"),
            "expected a suffixed candidate, got {path}"
        );
    }

    #[tokio::test]
    async fn slug_truncation_collision_maps_deterministically_to_hash_suffixes() {
        let ctx = test_ctx();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // Two long keys that truncate to the same 48-char slug.
        let key_a = format!("{}-alpha", "a".repeat(60));
        let key_b = format!("{}-beta", "a".repeat(60));
        assert_eq!(slugify_session_key(&key_a), slugify_session_key(&key_b));

        let a1 = resolve_plan_binding(&ctx, root, &key_a, "exec-a1")
            .await
            .expect("first key claim");
        let b1 = resolve_plan_binding(&ctx, root, &key_b, "exec-b1")
            .await
            .expect("second key claim");
        assert_ne!(a1.document_path, b1.document_path);
        // The first key claims the primary name; the second, whose claim
        // hashes differently, falls through to the deterministic hash
        // suffix.
        let slug = slugify_session_key(&key_a);
        let hash_a = &wf_checkpoint::sha256_hex(key_a.as_bytes())[..8];
        let hash_b = &wf_checkpoint::sha256_hex(key_b.as_bytes())[..8];
        assert_eq!(
            a1.document_path.as_deref(),
            Some(format!(".wf/plan/{slug}.md").as_str())
        );
        assert_eq!(
            b1.document_path.as_deref(),
            Some(format!(".wf/plan/{slug}-{hash_b}.md").as_str())
        );
        assert_ne!(hash_a, hash_b);

        // Re-resolving the same keys maps to the same documents.
        seed_terminal_execution(&ctx, "exec-a1").await;
        let a2 = resolve_plan_binding(&ctx, root, &key_a, "exec-a2")
            .await
            .expect("first key re-claim");
        assert_eq!(a1.document_path, a2.document_path);
    }

    #[tokio::test]
    async fn foreign_file_falls_through_to_deterministic_hash_suffix_name() {
        let ctx = test_ctx();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join(".wf/plan")).unwrap();
        std::fs::write(root.join(".wf/plan/foreign.md"), "foreign").unwrap();

        let resolved = resolve_plan_binding(&ctx, root, "foreign", "exec-f1")
            .await
            .expect("claim next to a foreign file");
        let hash = &wf_checkpoint::sha256_hex("foreign".as_bytes())[..8];
        assert_eq!(
            resolved.document_path.as_deref(),
            Some(format!(".wf/plan/foreign-{hash}.md").as_str())
        );
        // The foreign file is untouched.
        assert_eq!(
            std::fs::read_to_string(root.join(".wf/plan/foreign.md")).unwrap(),
            "foreign"
        );
    }

    #[tokio::test]
    async fn claim_owned_by_unknown_execution_is_occupied_fail_safe() {
        let ctx = test_ctx();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // A claim record whose owning execution exists neither in the
        // runtime registry nor in persisted storage (another process or a
        // lost record) is treated as occupied: the resolver falls through
        // to the hash-suffixed candidate instead of reusing the primary
        // document.
        let state_dir = root.join(".wf/plan/.state/sessions/lost-session");
        std::fs::create_dir_all(&state_dir).unwrap();
        let legacy = serde_json::json!({
            "session_key_hash": wf_checkpoint::sha256_hex("lost-session".as_bytes()),
            "document": "lost-session.md",
            "active_execution_id": "exec-from-another-runtime",
        });
        std::fs::write(
            state_dir.join("claims.json"),
            serde_json::to_vec_pretty(&legacy).unwrap(),
        )
        .unwrap();

        let resolved = resolve_plan_binding(&ctx, root, "lost-session", "exec-local")
            .await
            .expect("claim falls through to a suffixed name");
        assert_ne!(
            resolved.document_path.as_deref(),
            Some(".wf/plan/lost-session.md")
        );
        assert!(resolved
            .document_path
            .as_deref()
            .unwrap_or_default()
            .starts_with(".wf/plan/lost-session-"));
        // The unknown claim record is left untouched (fail-safe, not recycled).
        let raw = std::fs::read_to_string(state_dir.join("claims.json")).unwrap();
        assert!(raw.contains("exec-from-another-runtime"));
    }

    #[test]
    fn synthesize_scope_narrows_writes_and_tracks_document_only() {
        let dir = tempfile::tempdir().unwrap();
        let resolved = vec![ResolvedDirectoryBinding {
            policy_id: "plan".to_string(),
            document_path: Some(".wf/plan/doc.md".to_string()),
            state_dir: Some(".wf/plan/.state/sessions/doc".to_string()),
            write_paths: vec![
                ".wf/plan/doc.md".to_string(),
                ".wf/plan/.state/sessions/doc".to_string(),
            ],
            checkpoint_paths: vec![".wf/plan/doc.md".to_string()],
            checkpoint_ignore_layer: Some(CheckpointIgnoreLayer::new(
                ".wf/plan",
                vec!["drafts/**".to_string()],
            )),
            conflict_override: conflicts_requiring_ack(dir.path()),
            variables: vec![
                (
                    "plan_path".to_string(),
                    Value::String(".wf/plan/doc.md".to_string()),
                ),
                (
                    "plan_session_dir".to_string(),
                    Value::String(".wf/plan/.state/sessions/doc".to_string()),
                ),
            ],
        }];
        let scope = synthesize_scope(None, dir.path(), &resolved);
        let root = normalize_scope_path(&dir.path().to_string_lossy());
        let doc = format!("{root}/.wf/plan/doc.md");
        let state = format!("{root}/.wf/plan/.state/sessions/doc");
        assert_eq!(scope.write_prefixes, Some(vec![doc.clone(), state.clone()]));
        assert_eq!(scope.checkpoint_prefixes, Some(vec![doc.clone()]));
        assert_eq!(scope.untracked_write_prefixes, Some(vec![state.clone()]));
        assert_eq!(
            scope.checkpoint_ignore_layers,
            Some(vec![CheckpointIgnoreLayer::new(
                ".wf/plan",
                vec!["drafts/**".to_string()]
            )])
        );
        assert_eq!(
            scope.checkpoint_force_include_prefixes,
            Some(vec![".wf/plan/doc.md".to_string()])
        );
        assert_eq!(scope.workdir.as_deref(), Some(root.as_str()));
        assert_eq!(
            scope.conflict_mode_overrides.as_deref().map(|v| v.len()),
            Some(1)
        );
    }

    fn conflicts_requiring_ack(root: &Path) -> Option<ConflictModeOverride> {
        conflict_override_for_policy(
            root,
            &wf_types::config::workspace_directories::builtin_plan_directory_policy(),
        )
    }
}
