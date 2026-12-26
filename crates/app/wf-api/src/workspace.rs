//! Workspace collaboration API surface: session registration, overview
//! queries, worktree lifecycle and event bridge projection.

use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use wf_checkpoint::{
    cleanup_worktree, promote_worktree_patch, worktree_diff_patch, worktree_status,
    ResourceLockRequest, WorkspaceConflictRecord, WorkspaceCoordinator, WorktreeCleanupOutcome,
    WorktreeDiffSummary, WorktreePromoteOutcome,
};
use wf_core::EventBus;
use wf_storage::adapter::base::BaseStorageAdapter;
use wf_types::events::{BaseEvent, EventType};
use wf_types::workspace_collaboration::{
    LockAction, ResourceLockStatus, SessionWorkspaceBinding, SessionWorkspaceMode,
    WorkspaceCoordinatorEvent, WorkspaceSessionInfo,
};

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};

/// Aggregated workspace cooperation snapshot for API/CLI queries.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceOverview {
    pub workspace_root: String,
    pub sessions: Vec<WorkspaceSessionInfo>,
    pub locks: Vec<ResourceLockStatus>,
    pub conflicts: Vec<WorkspaceConflictRecord>,
}

/// Worktree binding plus live diff/status summary for one session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeInfo {
    pub binding: SessionWorkspaceBinding,
    pub summary: WorktreeDiffSummary,
}

/// Project one coordinator event onto the shared event bus. Workspace-level
/// events reach every active session in the workspace; clients filter by
/// origin session and event type.
pub fn publish_coordinator_event(
    event_bus: &Arc<EventBus>,
    coordinator: Option<&WorkspaceCoordinator>,
    event: &WorkspaceCoordinatorEvent,
) {
    let mut metadata = std::collections::HashMap::new();
    metadata.insert(
        "workspace_event".to_string(),
        serde_json::to_value(event).unwrap_or(serde_json::Value::Null),
    );
    let workspace_targets = || -> Vec<String> {
        coordinator
            .map(|coordinator| {
                coordinator
                    .list_sessions()
                    .into_iter()
                    .filter(|session| session.active)
                    .map(|session| session.session_id)
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut targets: Vec<String> = workspace_targets();
    let (event_type, event_name) = match event {
        WorkspaceCoordinatorEvent::FileConflict {
            workspace_root,
            execution_id,
            session_id,
            notice,
            detected_at,
        } => {
            metadata.insert(
                "workspace_root".to_string(),
                serde_json::json!(workspace_root),
            );
            metadata.insert("path".to_string(), serde_json::json!(notice.path));
            metadata.insert(
                "conflict".to_string(),
                serde_json::to_value(notice).unwrap_or(serde_json::Value::Null),
            );
            metadata.insert("detected_at".to_string(), serde_json::json!(detected_at));
            if let Some(origin) = session_id {
                metadata.insert("origin_session_id".to_string(), serde_json::json!(origin));
                targets.push(origin.clone());
            } else {
                targets.push(execution_id.clone());
            }
            (EventType::WorkspaceFileConflict, "workspace.conflict")
        }
        WorkspaceCoordinatorEvent::LockChanged {
            workspace_root,
            action,
            resources,
            session_id,
            execution_id,
            holder,
            waited_ms,
        } => {
            metadata.insert(
                "workspace_root".to_string(),
                serde_json::json!(workspace_root),
            );
            metadata.insert("action".to_string(), serde_json::json!(action.as_str()));
            metadata.insert("resources".to_string(), serde_json::json!(resources));
            metadata.insert("session_id".to_string(), serde_json::json!(session_id));
            metadata.insert("execution_id".to_string(), serde_json::json!(execution_id));
            metadata.insert(
                "holder".to_string(),
                serde_json::to_value(holder).unwrap_or(serde_json::Value::Null),
            );
            metadata.insert("waited_ms".to_string(), serde_json::json!(waited_ms));
            targets.push(session_id.clone());
            (EventType::WorkspaceLockChanged, "workspace.lock")
        }
        WorkspaceCoordinatorEvent::SessionChanged {
            workspace_root,
            session,
        } => {
            metadata.insert(
                "workspace_root".to_string(),
                serde_json::json!(workspace_root),
            );
            metadata.insert(
                "session".to_string(),
                serde_json::to_value(session).unwrap_or(serde_json::Value::Null),
            );
            targets.push(session.session_id.clone());
            (EventType::WorkspaceSessionChanged, "workspace.session")
        }
        WorkspaceCoordinatorEvent::ChangeRecorded {
            workspace_root,
            epoch,
            change,
        } => {
            metadata.insert(
                "workspace_root".to_string(),
                serde_json::json!(workspace_root),
            );
            metadata.insert("epoch".to_string(), serde_json::json!(epoch));
            metadata.insert(
                "change".to_string(),
                serde_json::to_value(change).unwrap_or(serde_json::Value::Null),
            );
            if let Some(session_id) = &change.session_id {
                targets.push(session_id.clone());
            }
            if targets.is_empty() {
                metadata.insert("workspace_target".to_string(), serde_json::json!(true));
                targets.push(workspace_root.clone());
            }
            (EventType::WorkspaceChangeRecorded, "workspace.change")
        }
    };
    targets.sort();
    targets.dedup();
    for target in targets {
        metadata.insert("session_id".to_string(), serde_json::json!(target));
        let event = BaseEvent {
            id: wf_common::generate_id(),
            r#type: event_type.clone(),
            timestamp: wf_common::now(),
            workflow_id: None,
            execution_id: Some(wf_types::Id::from(target)),
            agent_loop_id: None,
            event_name: Some(event_name.to_string()),
            metadata: Some(metadata.clone()),
        };
        let _ = event_bus.publish(event);
    }
}

fn coordinator_for_binding(
    ctx: &ApiContext,
    directory: Option<&str>,
    binding: Option<&SessionWorkspaceBinding>,
) -> Option<WorkspaceCoordinator> {
    if let Some(binding) = binding {
        if binding.mode == SessionWorkspaceMode::Worktree {
            if let Some(path) = binding.worktree_path.as_deref() {
                return ctx.coordinator_for_directory(Path::new(path));
            }
        }
    }
    if let Some(primary) = ctx.workspace_coordinator() {
        return Some(primary.clone());
    }
    directory.and_then(|dir| ctx.coordinator_for_directory(Path::new(dir)))
}

/// Register or refresh a chat session with its effective workspace
/// coordinator.
pub fn register_chat_session(
    ctx: &ApiContext,
    session_id: &str,
    directory: Option<&str>,
    binding: Option<&SessionWorkspaceBinding>,
) {
    let Some(coordinator) = coordinator_for_binding(ctx, directory, binding) else {
        return;
    };
    let mode = binding
        .map(|binding| binding.mode)
        .unwrap_or(SessionWorkspaceMode::Shared);
    let root = binding
        .and_then(|binding| binding.worktree_path.as_deref())
        .map(std::path::PathBuf::from)
        .or_else(|| Some(coordinator.workspace_root().to_path_buf()));
    coordinator.register_session(session_id, None, root.as_deref(), mode, binding.cloned());
    coordinator.register_execution(session_id, session_id, None);
}

/// Remove a deleted session from its workspace coordinator.
pub fn unregister_chat_session(
    ctx: &ApiContext,
    session_id: &str,
    directory: Option<&str>,
    binding: Option<&SessionWorkspaceBinding>,
) {
    let Some(coordinator) = coordinator_for_binding(ctx, directory, binding) else {
        return;
    };
    coordinator.unregister_session(session_id);
}

/// Load a session's persisted workspace binding from its execution record.
pub async fn session_workspace_binding(
    ctx: &ApiContext,
    session_id: &str,
) -> ApiResult<Option<SessionWorkspaceBinding>> {
    Ok(ctx
        .storage
        .agent_execution
        .load(session_id)
        .await?
        .and_then(|record| record.context)
        .and_then(|context| context.workspace_binding))
}

/// Build the collaboration overview for the primary workspace or an explicit
/// workspace root.
pub fn workspace_overview(ctx: &ApiContext, root: Option<&str>) -> ApiResult<WorkspaceOverview> {
    let coordinator = match root {
        Some(root) => ctx.coordinator_for_directory(Path::new(root)),
        None => ctx.workspace_coordinator().cloned(),
    }
    .ok_or_else(|| {
        ApiError::Validation(
            "workspace collaboration is unavailable; attach a workspace coordinator or pass an explicit workspace root".to_string(),
        )
    })?;
    Ok(WorkspaceOverview {
        workspace_root: coordinator.workspace_root().to_string_lossy().into_owned(),
        sessions: coordinator.list_sessions(),
        locks: coordinator.list_locks(),
        conflicts: coordinator.recent_conflicts(100),
    })
}

/// Live summary of a worktree-isolated session.
pub async fn worktree_info(ctx: &ApiContext, session_id: &str) -> ApiResult<WorktreeInfo> {
    let binding = session_workspace_binding(ctx, session_id)
        .await?
        .ok_or_else(|| {
            ApiError::Validation(format!("session '{session_id}' is not workspace-isolated"))
        })?;
    if binding.mode != SessionWorkspaceMode::Worktree {
        return Err(ApiError::Validation(format!(
            "session '{session_id}' uses the shared workspace"
        )));
    }
    let binding_clone = binding.clone();
    let summary = tokio::task::spawn_blocking(move || worktree_status(&binding_clone))
        .await
        .map_err(|error| ApiError::Conflict(format!("worktree status task failed: {error}")))?
        .map_err(|error| ApiError::Conflict(format!("worktree status failed: {error}")))?;
    Ok(WorktreeInfo { binding, summary })
}

/// Remove a worktree-isolated session's worktree. Without `force`, dirty or
/// unpromoted worktrees are retained and reported.
pub async fn cleanup_session_worktree(
    ctx: &ApiContext,
    session_id: &str,
    force: bool,
) -> ApiResult<WorktreeCleanupOutcome> {
    let binding = session_workspace_binding(ctx, session_id)
        .await?
        .ok_or_else(|| {
            ApiError::Validation(format!("session '{session_id}' is not workspace-isolated"))
        })?;
    if binding.mode != SessionWorkspaceMode::Worktree {
        return Err(ApiError::Validation(format!(
            "session '{session_id}' uses the shared workspace"
        )));
    }
    tokio::task::spawn_blocking(move || cleanup_worktree(&binding, force))
        .await
        .map_err(|error| ApiError::Conflict(format!("worktree cleanup task failed: {error}")))?
        .map_err(|error| ApiError::Conflict(format!("worktree cleanup failed: {error}")))
}

/// Apply the worktree patch to the source workspace. Conflicts surface as an
/// error; nothing is auto-merged.
pub async fn promote_session_worktree(
    ctx: &ApiContext,
    session_id: &str,
) -> ApiResult<WorktreePromoteOutcome> {
    let binding = session_workspace_binding(ctx, session_id)
        .await?
        .ok_or_else(|| {
            ApiError::Validation(format!("session '{session_id}' is not workspace-isolated"))
        })?;
    if binding.mode != SessionWorkspaceMode::Worktree {
        return Err(ApiError::Validation(format!(
            "session '{session_id}' uses the shared workspace"
        )));
    }
    let source = binding.source_workspace.clone();
    let coordinator = ctx.coordinator_for_directory(Path::new(&source));
    let lock_guard = if let Some(coordinator) = coordinator.as_ref() {
        let request = ResourceLockRequest::new(
            format!("worktree-promote:{session_id}"),
            session_id.to_string(),
            vec!["git".to_string()],
            "worktree promote".to_string(),
            coordinator.config().lock_default_timeout_ms,
        );
        Some(
            coordinator
                .acquire_resources(request)
                .await
                .map_err(|error| {
                    ApiError::Conflict(format!("worktree promote lock unavailable: {error}"))
                })?,
        )
    } else {
        None
    };
    let binding_for_patch = binding.clone();
    let patch = tokio::task::spawn_blocking(move || worktree_diff_patch(&binding_for_patch))
        .await
        .map_err(|error| ApiError::Conflict(format!("worktree diff task failed: {error}")))?
        .map_err(|error| ApiError::Conflict(format!("worktree diff failed: {error}")))?;
    let target = source.clone();
    let binding_for_apply = binding.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        promote_worktree_patch(&binding_for_apply, Path::new(&target))
    })
    .await
    .map_err(|error| ApiError::Conflict(format!("worktree promote task failed: {error}")))?
    .map_err(|error| ApiError::Conflict(format!("worktree promote failed: {error}")))?;
    if let Some(guard) = lock_guard {
        let _ = guard.finish();
    }
    if let WorktreePromoteOutcome::Applied { promoted_tree, .. } = &outcome {
        let mut updated_binding = binding.clone();
        updated_binding.promoted_tree = Some(promoted_tree.clone());
        crate::conversation::store::record_session_with_binding(
            ctx,
            session_id,
            None,
            None,
            None,
            Some(updated_binding),
        )
        .await?;
        if let Some(coordinator) = coordinator {
            for line in patch.lines() {
                let Some(rest) = line.strip_prefix("diff --git ") else {
                    continue;
                };
                let Some(b_path) = rest.split_whitespace().nth(1) else {
                    continue;
                };
                let Some(rel) = b_path.strip_prefix("b/") else {
                    continue;
                };
                let absolute = Path::new(&source).join(rel);
                coordinator.record_external_modification(&absolute, "worktree-promote", None);
            }
        }
    }
    Ok(outcome)
}

/// Delete-time workspace handling: clean a worktree (refusing when retained)
/// and return the binding for post-delete unregister.
pub async fn prepare_session_delete(
    ctx: &ApiContext,
    session_id: &str,
) -> ApiResult<Option<SessionWorkspaceBinding>> {
    let binding = session_workspace_binding(ctx, session_id).await?;
    if let Some(binding) = binding.as_ref() {
        if binding.mode == SessionWorkspaceMode::Worktree {
            let binding_clone = binding.clone();
            let outcome =
                tokio::task::spawn_blocking(move || cleanup_worktree(&binding_clone, false))
                    .await
                    .map_err(|error| {
                        ApiError::Conflict(format!("worktree cleanup task failed: {error}"))
                    })?
                    .map_err(|error| {
                        ApiError::Conflict(format!("worktree cleanup failed: {error}"))
                    })?;
            match outcome {
                WorktreeCleanupOutcome::Removed { .. } => {}
                WorktreeCleanupOutcome::Retained { path, reason } => {
                    return Err(ApiError::Conflict(format!(
                        "worktree retained at {path}: {reason}; promote or explicitly clean it before deleting the session"
                    )));
                }
            }
        }
    }
    Ok(binding)
}

/// Map a lock event action for UI/debug projections.
pub fn lock_action_label(action: LockAction) -> &'static str {
    action.as_str()
}
