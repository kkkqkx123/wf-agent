use std::path::Path;
use std::time::Duration;

use wf_checkpoint::{
    cleanup_worktree, create_session_worktree, promote_worktree_patch, sha256_hex,
    worktree_diff_patch, worktree_status, ResourceLockRequest, WorkspaceCoordinator,
    WorkspaceLockError, WorktreeCleanupOutcome, WorktreePromoteOutcome,
};
use wf_types::workspace_collaboration::{
    FileConflictKind, FileConflictMode, SessionWorkspaceMode, WorkspaceCollaborationConfig,
    WorkspaceCoordinatorEvent,
};

fn coordinator(root: &Path, mode: FileConflictMode) -> WorkspaceCoordinator {
    let config = WorkspaceCollaborationConfig {
        file_conflict_mode: mode,
        lock_default_timeout_ms: 500,
        ..Default::default()
    };
    WorkspaceCoordinator::isolated(root, config)
}

fn register_two(coord: &WorkspaceCoordinator, root: &Path) {
    coord.register_session(
        "s1",
        Some("alpha".into()),
        Some(root),
        SessionWorkspaceMode::Shared,
        None,
    );
    coord.register_session(
        "s2",
        Some("beta".into()),
        Some(root),
        SessionWorkspaceMode::Shared,
        None,
    );
    coord.register_execution("s1", "e1", None);
    coord.register_execution("s2", "e2", None);
}

#[test]
fn notify_preflight_reports_other_session_write_and_dedups_events() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let coord = coordinator(root, FileConflictMode::Notify);
    register_two(&coord, root);
    let path = root.join("src.txt");
    std::fs::write(&path, "one").unwrap();
    coord.record_read("e1", &path, b"one");

    std::fs::write(&path, "two").unwrap();
    let epoch_after_write = coord.record_write("e2", &path, &sha256_hex(b"two"), "write_file");
    assert!(epoch_after_write > 1);

    let mut receiver = coord.subscribe();
    let outcome = coord.preflight_write("e1", &path, None, "write_file", None, false);
    assert!(!outcome.requires_ack);
    assert_eq!(outcome.notices.len(), 1);
    let notice = &outcome.notices[0];
    assert_eq!(notice.kind, FileConflictKind::OtherSessionModified);
    assert_eq!(notice.other_session_id.as_deref(), Some("s2"));
    assert_eq!(notice.other_session_title.as_deref(), Some("beta"));
    assert!(notice.other_active);
    assert_eq!(
        notice.observed_hash.as_deref(),
        Some(sha256_hex(b"one").as_str())
    );
    assert_eq!(
        notice.current_hash.as_deref(),
        Some(sha256_hex(b"two").as_str())
    );
    assert!(outcome.warning_text().contains("src.txt"));

    match receiver.try_recv().unwrap() {
        WorkspaceCoordinatorEvent::FileConflict { notice, .. } => {
            assert_eq!(notice.path, "src.txt");
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // Repeated notice still warns the caller but does not duplicate the
    // stored conflict record or the broadcast event.
    let again = coord.preflight_write("e1", &path, None, "write_file", None, false);
    assert_eq!(again.notices.len(), 1);
    assert_eq!(coord.recent_conflicts(10).len(), 1);
    assert!(receiver.try_recv().is_err());
}

#[test]
fn require_ack_blocks_until_forced_and_marks_inactive_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let coord = coordinator(root, FileConflictMode::RequireAck);
    register_two(&coord, root);
    let path = root.join("a.txt");
    std::fs::write(&path, "base").unwrap();
    coord.record_read("e1", &path, b"base");
    std::fs::write(&path, "other").unwrap();
    coord.record_write("e2", &path, &sha256_hex(b"other"), "edit_file");

    let blocked = coord.preflight_write("e1", &path, None, "edit_file", None, false);
    assert!(blocked.requires_ack);
    assert_eq!(blocked.notices.len(), 1);

    let forced = coord.preflight_write("e1", &path, None, "edit_file", None, true);
    assert!(!forced.requires_ack);
    assert_eq!(forced.notices.len(), 1);

    coord.unregister_session("s2");
    let inactive = coord.preflight_write("e1", &path, None, "edit_file", None, true);
    assert_eq!(
        inactive.notices[0].kind,
        FileConflictKind::InactiveSessionModified
    );
    assert!(!inactive.notices[0].other_active);
}

#[test]
fn same_session_child_writes_and_full_vs_partial_reads() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let coord = coordinator(root, FileConflictMode::Notify);
    coord.register_session("s1", None, Some(root), SessionWorkspaceMode::Shared, None);
    coord.register_execution("s1", "root-exec", None);
    // Child execution inherits the parent session.
    let owner = coord
        .register_execution_fallback("child-exec", Some("root-exec"))
        .unwrap();
    assert_eq!(owner, "s1");

    let path = root.join("shared.txt");
    std::fs::write(&path, "v1").unwrap();
    coord.record_read("root-exec", &path, b"v1");
    std::fs::write(&path, "v2").unwrap();
    coord.record_write("child-exec", &path, &sha256_hex(b"v2"), "edit_file");
    let outcome = coord.preflight_write("root-exec", &path, None, "edit_file", None, false);
    assert_eq!(
        outcome.notices.len(),
        1,
        "same scheduling domain still warns when the caller's baseline is stale"
    );
    assert_eq!(outcome.notices[0].kind, FileConflictKind::BaselineChanged);

    // External modification after the session observed the file.
    std::thread::sleep(Duration::from_millis(3));
    std::fs::write(&path, "external").unwrap();
    coord.record_external_modification(&path, "human", Some(&sha256_hex(b"external")));
    let external = coord.preflight_write("root-exec", &path, None, "edit_file", None, false);
    assert_eq!(external.notices.len(), 1);
    assert_eq!(external.notices[0].kind, FileConflictKind::ExternalModified);
    assert!(external.notices[0].external);

    // Without any observation there is only attribution for known active
    // sessions, not a fabricated stale-baseline claim.
    let fresh = root.join("fresh.txt");
    std::fs::write(&fresh, "x").unwrap();
    let none = coord.preflight_write("root-exec", &fresh, None, "write_file", None, false);
    assert!(none.notices.is_empty());
}

#[test]
fn session_registration_is_idempotent_and_cleans_implicit_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let coord = coordinator(root, FileConflictMode::Notify);
    coord.register_session(
        "s1",
        Some("Session One".to_string()),
        Some(root),
        SessionWorkspaceMode::Shared,
        None,
    );
    coord.register_execution("s1", "exec-1", None);
    coord.register_session("s1", None, Some(root), SessionWorkspaceMode::Shared, None);
    let info = coord
        .list_sessions()
        .into_iter()
        .find(|s| s.session_id == "s1")
        .unwrap();
    assert_eq!(info.title.as_deref(), Some("Session One"));
    assert!(info.executions.contains(&"exec-1".to_string()));

    let implicit = coord
        .register_execution_fallback("adhoc-exec", None)
        .unwrap();
    assert!(coord
        .list_sessions()
        .iter()
        .any(|session| session.session_id == implicit));
    coord.clear_execution("adhoc-exec");
    assert!(!coord
        .list_sessions()
        .iter()
        .any(|session| session.session_id == implicit));
}

#[test]
fn observation_ledger_records_full_read_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let coord = coordinator(root, FileConflictMode::Notify);
    coord.register_session("s1", None, Some(root), SessionWorkspaceMode::Shared, None);
    coord.register_execution("s1", "e1", None);
    let path = root.join("data.txt");
    std::fs::write(&path, "hello").unwrap();
    coord.record_read("e1", &path, b"hello");
    let observations = coord.execution_observations("e1");
    assert_eq!(observations.len(), 1);
    assert_eq!(observations[0].hash, sha256_hex(b"hello"));
    assert_eq!(observations[0].size, 5);
    assert!(observations[0].mtime_ms.is_some());
    coord.clear_execution("e1");
    assert!(coord.execution_observations("e1").is_empty());
}

#[test]
fn resource_locks_serialize_exclude_and_are_reentrant() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let coord = coordinator(root, FileConflictMode::Notify);

    let request = |execution: &str, session: &str, resources: &[&str], timeout: u64| {
        ResourceLockRequest::new(
            execution,
            session,
            resources.iter().map(|item| item.to_string()).collect(),
            format!("cmd {execution}"),
            timeout,
        )
    };

    let guard = coord
        .acquire_resources_blocking(request("e1", "s1", &["build"], 100))
        .unwrap();
    assert_eq!(guard.resources(), &["build".to_string()]);
    assert_eq!(coord.list_locks().len(), 1);
    assert_eq!(coord.list_locks()[0].holders[0].execution_id, "e1");

    // Reentrant acquisition by the same execution succeeds.
    let second = coord
        .acquire_resources_blocking(request("e1", "s1", &["build"], 100))
        .unwrap();
    drop(guard);
    assert_eq!(coord.lock_status("build").unwrap().holders.len(), 1);
    drop(second);
    assert!(coord.lock_status("build").is_none());

    // Another execution on a different session times out with holder detail.
    let held = coord
        .acquire_resources_blocking(request("e1", "s1", &["build"], 100))
        .unwrap();
    let busy = coord
        .acquire_resources_blocking(request("e2", "s2", &["build"], 30))
        .unwrap_err();
    match busy {
        WorkspaceLockError::Busy {
            resources,
            holders,
            waited_ms,
        } => {
            assert_eq!(resources, vec!["build".to_string()]);
            assert_eq!(holders[0].session_id, "s1");
            assert!(waited_ms >= 20);
        }
        other => panic!("unexpected lock error: {other:?}"),
    }
    let finish = held.finish();
    assert_eq!(finish.resources, vec!["build".to_string()]);
    assert!(finish.stale_changes.is_empty());
    let guard_b = coord
        .acquire_resources_blocking(request("e2", "s2", &["build"], 100))
        .unwrap();
    drop(guard_b);
}

#[test]
fn multi_resource_acquisition_is_atomic_and_reports_stale_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let coord = coordinator(root, FileConflictMode::Notify);
    let request = |execution: &str, resources: &[&str], timeout: u64| {
        ResourceLockRequest::new(
            execution,
            "s",
            resources.iter().map(|item| item.to_string()).collect(),
            "cmd",
            timeout,
        )
    };

    let guard_a = coord
        .acquire_resources_blocking(request("e1", &["build.a"], 100))
        .unwrap();
    let busy = coord
        .acquire_resources_blocking(request("e2", &["build.a", "build.b"], 30))
        .unwrap_err();
    assert!(matches!(busy, WorkspaceLockError::Busy { .. }));
    // The second resource must not remain held after failed multi-resource
    // acquisition.
    let guard_b = coord
        .acquire_resources_blocking(request("e3", &["build.b"], 100))
        .unwrap();
    drop(guard_b);
    drop(guard_a);

    let guard = coord
        .acquire_resources_blocking(request("e1", &["build.a", "build.b"], 100))
        .unwrap();
    let file = root.join("input.cpp");
    std::fs::write(&file, "v1").unwrap();
    coord.record_write("e2", &file, &sha256_hex(b"v1"), "write_file");
    let finish = guard.finish();
    assert_eq!(finish.stale_changes.len(), 1);
    assert!(finish.stale_changes[0].path.ends_with("input.cpp"));
}

#[tokio::test]
async fn async_lock_wait_cancellation_removes_waiter() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let coord = coordinator(root, FileConflictMode::Notify);
    let held = coord
        .acquire_resources_blocking(ResourceLockRequest::new(
            "e1",
            "s1",
            vec!["test".to_string()],
            "cargo test",
            100,
        ))
        .unwrap();
    let token = tokio_util::sync::CancellationToken::new();
    let cancel = token.clone();
    let waiting_coord = coord.clone();
    let task = tokio::spawn(async move {
        waiting_coord
            .acquire_resources(
                ResourceLockRequest::new("e2", "s2", vec!["test".to_string()], "cargo test", 5_000)
                    .with_cancellation(Some(cancel)),
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(25)).await;
    let status = coord.lock_status("test").unwrap();
    assert_eq!(status.waiters.len(), 1);
    token.cancel();
    let result = task.await.unwrap();
    assert!(matches!(result, Err(WorkspaceLockError::Cancelled { .. })));
    assert!(coord.lock_status("test").unwrap().waiters.is_empty());
    drop(held);
}

#[test]
fn lock_owner_isolates_parallel_calls_in_same_execution() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let coord = coordinator(root, FileConflictMode::Notify);
    coord.register_session("s1", None, Some(root), SessionWorkspaceMode::Shared, None);
    coord.register_execution("s1", "e1", None);
    let held = coord
        .acquire_resources_blocking(ResourceLockRequest::new(
            "e1",
            "s1",
            vec!["build".into()],
            "cargo build",
            100,
        ))
        .unwrap();
    let parallel = ResourceLockRequest::new("e1", "s1", vec!["build".into()], "cargo build", 30)
        .with_lock_owner("e1:call-2");
    let error = coord.acquire_resources_blocking(parallel).unwrap_err();
    assert!(matches!(error, WorkspaceLockError::Busy { .. }));
    let same_owner = ResourceLockRequest::new("e1", "s1", vec!["build".into()], "cargo test", 100)
        .with_lock_owner("e1");
    let reentrant = coord.acquire_resources_blocking(same_owner).unwrap();
    reentrant.finish();
    held.finish();
}

#[test]
fn cross_process_file_locks_exclude_independent_coordinators() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let coord_a = coordinator(root, FileConflictMode::Notify);
    let coord_b = coordinator(root, FileConflictMode::Notify);
    let guard = coord_a
        .acquire_resources_blocking(ResourceLockRequest::new(
            "proc-a",
            "session-a",
            vec!["cpp.build".to_string()],
            "make -j8",
            100,
        ))
        .unwrap();
    let busy = coord_b
        .acquire_resources_blocking(ResourceLockRequest::new(
            "proc-b",
            "session-b",
            vec!["cpp.build".to_string()],
            "make -j8",
            40,
        ))
        .unwrap_err();
    match busy {
        WorkspaceLockError::Busy { holders, .. } => {
            assert!(holders
                .iter()
                .any(|holder| holder.session_id == "session-a"));
        }
        other => panic!("unexpected error: {other:?}"),
    }
    drop(guard);
    let guard_b = coord_b
        .acquire_resources_blocking(ResourceLockRequest::new(
            "proc-b",
            "session-b",
            vec!["cpp.build".to_string()],
            "make -j8",
            100,
        ))
        .unwrap();
    drop(guard_b);
}

fn git(repo: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .expect("git must be installed for worktree tests");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn init_repo() -> tempfile::TempDir {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    git(repo.path(), &["config", "user.email", "test@example.com"]);
    git(repo.path(), &["config", "user.name", "Test User"]);
    std::fs::write(repo.path().join("main.txt"), "base\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-q", "-m", "init"]);
    repo
}

#[test]
fn worktree_lifecycle_status_diff_promote_and_cleanup() {
    let repo = init_repo();
    let management = tempfile::tempdir().unwrap();
    let binding =
        create_session_worktree(repo.path(), Some(management.path()), "sess-1", 42).unwrap();
    assert_eq!(binding.mode, SessionWorkspaceMode::Worktree);
    assert_eq!(binding.created_at, 42);
    let worktree = Path::new(binding.worktree_path.as_deref().unwrap());
    assert!(worktree.starts_with(management.path()));
    assert!(worktree.join("main.txt").exists());
    assert!(binding
        .baseline_commit
        .as_deref()
        .is_some_and(|commit| commit.len() >= 40));

    std::fs::write(worktree.join("main.txt"), "changed\n").unwrap();
    std::fs::write(worktree.join("added.txt"), "new file\n").unwrap();
    let summary = worktree_status(&binding).unwrap();
    assert_eq!(summary.files.len(), 2);
    let patch = worktree_diff_patch(&binding).unwrap();
    assert!(patch.contains("changed"));
    assert!(patch.contains("added.txt"));

    let retained = cleanup_worktree(&binding, false).unwrap();
    match retained {
        WorktreeCleanupOutcome::Retained { reason, .. } => {
            assert!(reason.contains("uncommitted"));
        }
        other => panic!("dirty worktree should be retained: {other:?}"),
    }

    let promoted_tree = match promote_worktree_patch(&binding, repo.path()).unwrap() {
        WorktreePromoteOutcome::Applied {
            files,
            promoted_tree,
            ..
        } => {
            assert_eq!(files, 2);
            promoted_tree
        }
        other => panic!("unexpected promote outcome: {other:?}"),
    };
    assert_eq!(
        std::fs::read_to_string(repo.path().join("main.txt")).unwrap(),
        "changed\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.path().join("added.txt")).unwrap(),
        "new file\n"
    );
    let mut updated = binding.clone();
    updated.promoted_tree = Some(promoted_tree);
    assert!(worktree_status(&updated).unwrap().files.is_empty());
    std::fs::write(worktree.join("main.txt"), "changed twice\n").unwrap();
    let incremental = worktree_diff_patch(&updated).unwrap();
    assert!(incremental.contains("changed twice"));
    assert_eq!(worktree_status(&updated).unwrap().files.len(), 1);
    match promote_worktree_patch(&updated, repo.path()).unwrap() {
        WorktreePromoteOutcome::Applied {
            files,
            promoted_tree,
            ..
        } => {
            assert_eq!(files, 1);
            updated.promoted_tree = Some(promoted_tree);
        }
        other => panic!("unexpected incremental promote outcome: {other:?}"),
    }
    assert!(matches!(
        promote_worktree_patch(&updated, repo.path()).unwrap(),
        WorktreePromoteOutcome::NothingToApply
    ));

    let removed = cleanup_worktree(&binding, true).unwrap();
    assert!(matches!(removed, WorktreeCleanupOutcome::Removed { .. }));
    assert!(!worktree.exists());
}

#[test]
fn worktree_requires_git_repository_with_head() {
    let plain = tempfile::tempdir().unwrap();
    let management = tempfile::tempdir().unwrap();
    let error =
        create_session_worktree(plain.path(), Some(management.path()), "sess", 1).unwrap_err();
    assert!(matches!(error, wf_checkpoint::WorktreeError::NotGitRepo(_)));
}
