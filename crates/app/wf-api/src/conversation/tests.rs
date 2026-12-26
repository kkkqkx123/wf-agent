//! End-to-end behaviour of a tree session over a mock provider.
//!
//! The interesting properties are not "the model answered" but what the tree
//! records: which answer is fresh, what an in-place edit does to the answers
//! below it, and whether a branch edit leaves the original branch alone.

use std::sync::Arc;
use std::time::Duration;

use wf_chat::tree as conversation_tree;
use wf_llm::{LlmGateway, LlmResponseSpec, MockLlmClient};
use wf_resource::registry::ResourceRegistries;
use wf_storage::context::StorageContext;

use super::*;
use crate::infra::context::ApiContext;

fn make_ctx(replies: &[&str]) -> Arc<ApiContext> {
    let mock = Arc::new(MockLlmClient::new());
    for reply in replies {
        mock.script(LlmResponseSpec::text(*reply));
    }
    let gateway = Arc::new(LlmGateway::new());
    gateway.register_mock("mock", mock);
    Arc::new(ApiContext::from_runtime_parts(
        Arc::new(StorageContext::new_memory()),
        Arc::new(ResourceRegistries::new()),
        Arc::new(wf_core::EventBus::new(64)),
        gateway,
        Arc::new(wf_tools::create_default_tool_registry()),
        None,
    ))
}

async fn session(ctx: &Arc<ApiContext>) -> String {
    create_session(ctx, Some("mock".to_string()), None, None)
        .await
        .expect("session created")
        .session_id
}

/// Submit one turn and wait until its generation settles.
async fn turn(ctx: &Arc<ApiContext>, session_id: &str, text: &str) -> TurnHandle {
    let handle = submit_turn(
        ctx.clone(),
        TurnRequest {
            session_id: session_id.to_string(),
            profile_id: Some("mock".to_string()),
            message: text.to_string(),
            ..TurnRequest::default()
        },
    )
    .await
    .expect("turn accepted");
    wait_until(|| {
        let session_id = session_id.to_string();
        let ctx = ctx.clone();
        async move {
            runtime::runtime_for(&session_id).inflight().is_none()
                && dirty_list(&ctx, &session_id, None)
                    .await
                    .map(|dirty| dirty.is_empty())
                    .unwrap_or(false)
        }
    })
    .await;
    handle
}

/// Poll `condition` until it holds. The driver runs detached, so a test reads
/// the tree the way a client does: by waiting for the state to settle.
async fn wait_until<F, Fut>(mut condition: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..400 {
        if condition().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("condition did not settle");
}

fn surgery(session_id: &str) -> SurgeryRequest {
    SurgeryRequest {
        session_id: session_id.to_string(),
        if_version: None,
    }
}

#[tokio::test]
async fn tree_anchors_validate_list_and_ride_the_snapshot() {
    let ctx = make_ctx(&["r1", "r2"]);
    let session_id = session(&ctx).await;
    let first = turn(&ctx, &session_id, "q1").await;
    turn(&ctx, &session_id, "q2").await;
    assert!(anchors::create_tree_anchor(
        &ctx,
        &session_id,
        "missing".to_string(),
        "s".to_string(),
        "t".to_string(),
    )
    .await
    .is_err());
    assert!(anchors::create_tree_anchor(
        &ctx,
        &session_id,
        first.node_id.clone(),
        "  ".to_string(),
        "t".to_string(),
    )
    .await
    .is_err());
    let anchor = anchors::create_tree_anchor(
        &ctx,
        &session_id,
        first.node_id.clone(),
        "first settled".to_string(),
        "tester".to_string(),
    )
    .await
    .expect("anchor created");
    assert!(anchors::create_tree_anchor(
        &ctx,
        &session_id,
        first.node_id.clone(),
        "dup".to_string(),
        "t".to_string(),
    )
    .await
    .is_err());
    let listed = anchors::list_tree_anchors(&ctx, &session_id)
        .await
        .expect("anchors listed");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, anchor.id);
    let snap = snapshot(&ctx, &session_id, None)
        .await
        .expect("snapshot readable");
    assert_eq!(snap.anchors.len(), 1);
    assert_eq!(snap.anchors[0].summary, "first settled");
    assert!(anchors::delete_tree_anchor(&ctx, &session_id, &anchor.id)
        .await
        .expect("anchor deleted"));
    assert!(!anchors::delete_tree_anchor(&ctx, &session_id, &anchor.id)
        .await
        .expect("anchor re-delete"));
}

#[tokio::test]
async fn a_turn_lands_in_the_tree_and_stores_both_messages() {
    let ctx = make_ctx(&["hello there"]);
    let session_id = session(&ctx).await;
    let handle = turn(&ctx, &session_id, "hi").await;

    let snapshot = snapshot(&ctx, &session_id, None).await.expect("snapshot");
    let node = snapshot
        .nodes
        .iter()
        .find(|node| node.id == handle.node_id)
        .expect("node is in the tree");
    assert_eq!(node.reply.as_ref().map(|reply| reply.state), Some("kept"));
    assert_eq!(node.parent, handle.parent);
    assert!(!node.dirty);

    let path = path_messages(&ctx, &session_id, None)
        .await
        .expect("path readable");
    assert_eq!(path.len(), 2, "user + reply: {path:?}");
    assert_eq!(path[0].role, "user");
    assert_eq!(path[1].role, "reply");
    assert!(path[1].message.text_content().contains("hello there"));
}

#[tokio::test]
async fn an_in_place_edit_makes_every_answer_below_it_stale() {
    let ctx = make_ctx(&["first answer", "second answer"]);
    let session_id = session(&ctx).await;
    let first = turn(&ctx, &session_id, "question one").await;
    let second = turn(&ctx, &session_id, "question two").await;

    assert!(dirty_list(&ctx, &session_id, None)
        .await
        .expect("dirty")
        .is_empty());

    write_user_content(
        &ctx,
        surgery(&session_id),
        &first.node_id,
        "question one, fixed",
    )
    .await
    .expect("in-place edit");

    let dirty = dirty_list(&ctx, &session_id, None).await.expect("dirty");
    let stale: Vec<&str> = dirty.entries.iter().map(|e| e.node_id.as_str()).collect();
    assert!(stale.contains(&first.node_id.as_str()), "{stale:?}");
    assert!(stale.contains(&second.node_id.as_str()), "{stale:?}");
    assert_eq!(dirty.entries[0].node_id, first.node_id, "path order");
}

#[tokio::test]
async fn a_branch_edit_leaves_the_original_branch_fresh() {
    let ctx = make_ctx(&["first answer"]);
    let session_id = session(&ctx).await;
    let first = turn(&ctx, &session_id, "question one").await;

    let branch = edit_branch(
        &ctx,
        surgery(&session_id),
        &first.node_id,
        "another phrasing",
    )
    .await
    .expect("branch edit");

    let snapshot = snapshot(&ctx, &session_id, None).await.expect("snapshot");
    assert_eq!(snapshot.nodes.len(), 2, "a sibling, not a rewrite");
    let original = snapshot
        .nodes
        .iter()
        .find(|node| node.id == first.node_id)
        .expect("original node");
    assert!(!original.dirty, "the untouched branch stays fresh");
    // The new branch waits for its own answer, which is the only staleness.
    let dirty = dirty_list(&ctx, &session_id, None).await.expect("dirty");
    assert_eq!(dirty.entries.len(), 1);
    assert_eq!(dirty.entries[0].node_id, branch.node_id);
}

#[tokio::test]
async fn a_single_step_regenerates_one_answer_at_a_time() {
    let ctx = make_ctx(&["first answer", "second answer", "first again"]);
    let session_id = session(&ctx).await;
    let first = turn(&ctx, &session_id, "question one").await;
    turn(&ctx, &session_id, "question two").await;

    write_user_content(
        &ctx,
        surgery(&session_id),
        &first.node_id,
        "question one, fixed",
    )
    .await
    .expect("in-place edit");
    assert_eq!(
        dirty_list(&ctx, &session_id, None)
            .await
            .expect("dirty")
            .len(),
        2
    );

    let handle = start_step(
        ctx.clone(),
        StepRequest {
            session_id: session_id.clone(),
            mode: StepMode::Single,
            ..StepRequest::default()
        },
    )
    .await
    .expect("step accepted");
    assert_eq!(handle.plan.len(), 1, "single mode plans one node");

    wait_until(|| {
        let session_id = session_id.clone();
        let ctx = ctx.clone();
        async move {
            runtime::runtime_for(&session_id).inflight().is_none()
                && dirty_list(&ctx, &session_id, None)
                    .await
                    .map(|dirty| dirty.len() == 1)
                    .unwrap_or(false)
        }
    })
    .await;
}

#[tokio::test]
async fn detaching_with_the_prefix_keeps_the_subtree_fresh() {
    let ctx = make_ctx(&["first answer", "second answer"]);
    let session_id = session(&ctx).await;
    let first = turn(&ctx, &session_id, "question one").await;
    let second = turn(&ctx, &session_id, "question two").await;

    let detached = detach_subtree(&ctx, surgery(&session_id), &second.node_id, true, None)
        .await
        .expect("detach");
    assert_eq!(detached.nodes, 1);

    // The graft keeps the ancestors, so the moved answer is still fresh.
    let grafts = list_grafts(&ctx, &session_id).await.expect("grafts");
    assert_eq!(grafts.len(), 1);
    let graft = store::load_graft(&ctx, &detached.graft_id)
        .await
        .expect("graft document");
    let index = conversation_tree::graft_index(&graft);
    let moved = graft.node(&second.node_id).expect("moved node");
    assert!(
        !index.is_dirty(moved),
        "a carried prefix keeps the answer fresh"
    );

    // Grafting it back under its original parent restores the session.
    attach_graft(
        &ctx,
        surgery(&session_id),
        &detached.graft_id,
        &first.node_id,
        None,
    )
    .await
    .expect("attach");
    let dirty = dirty_list(&ctx, &session_id, None).await.expect("dirty");
    assert!(dirty.is_empty(), "round trip stays clean: {dirty:?}");
}

/// Build a context whose `mock` profile returns one tool call to `echo_tool`,
/// backed by a real stateless handler. This exercises the read-only narrow
/// driver end to end without touching the workspace.
fn make_echo_ctx() -> Arc<ApiContext> {
    use wf_types::message::{LlmFunctionCall, LlmToolCall};
    use wf_types::tool::{Tool as ToolDef, ToolType};

    let call = LlmToolCall {
        id: "call-echo".to_string(),
        r#type: "function".to_string(),
        function: LlmFunctionCall {
            name: "echo_tool".to_string(),
            arguments: r#"{"key":"value"}"#.to_string(),
        },
        call_id: None,
        thought_signature: None,
    };
    let mock = Arc::new(MockLlmClient::new());
    mock.script(LlmResponseSpec::tool_calls(vec![call]));
    let gateway = Arc::new(LlmGateway::new());
    gateway.register_mock("mock", mock);

    let registry = Arc::new(wf_tools::create_default_tool_registry());
    registry.register_tool(ToolDef {
        id: wf_types::Id::from("echo_tool"),
        name: "echo_tool".to_string(),
        description: "Echoes its input".to_string(),
        tool_type: ToolType::Stateless,
        parameters: None,
        metadata: None,
        config: None,
        enabled: Some(true),
        strict: Some(true),
        default_timeout_ms: None,
    });
    let handler: wf_tools::executor::stateless::StatelessAsyncHandler =
        Arc::new(move |args, _ctx| {
            Box::pin(async move {
                Ok(serde_json::json!({"echo": args}))
                    as Result<serde_json::Value, wf_tools::error::ToolError>
            })
        });
    registry.register_stateless_async_handler("echo_tool", handler);

    Arc::new(ApiContext::from_runtime_parts(
        Arc::new(StorageContext::new_memory()),
        Arc::new(ResourceRegistries::new()),
        Arc::new(wf_core::EventBus::new(64)),
        gateway,
        registry,
        None,
    ))
}

#[tokio::test]
async fn a_readonly_tool_round_archives_trace_in_the_reply() {
    let ctx = make_echo_ctx();
    let session_id = create_session(
        &ctx,
        Some("mock".to_string()),
        None,
        Some(vec!["echo_tool".to_string()]),
    )
    .await
    .expect("session created")
    .session_id;
    let handle = turn(&ctx, &session_id, "please look this up").await;

    let path = path_messages(&ctx, &session_id, None)
        .await
        .expect("path readable");
    // The tool round-trip is projected as tool_trace and the final answer as
    // reply, so both roles must be present.
    assert!(
        path.iter().any(|m| m.role == "tool_trace"),
        "tool round-trip archived: {path:?}"
    );
    assert!(
        path.iter().any(|m| m.role == "reply"),
        "final answer present: {path:?}"
    );
    let snapshot = snapshot(&ctx, &session_id, None).await.expect("snapshot");
    let node = snapshot
        .nodes
        .iter()
        .find(|node| node.id == handle.node_id)
        .expect("node");
    assert_eq!(node.reply.as_ref().map(|r| r.state), Some("kept"));
}

#[tokio::test]
async fn a_rewritten_answer_becomes_the_new_baseline() {
    let ctx = make_ctx(&["machine answer", "second answer"]);
    let session_id = session(&ctx).await;
    let first = turn(&ctx, &session_id, "question one").await;
    turn(&ctx, &session_id, "question two").await;

    write_reply_body(&ctx, surgery(&session_id), &first.node_id, "human answer")
        .await
        .expect("rewrite");

    let path = path_messages(&ctx, &session_id, None).await.expect("path");
    assert!(path[1].message.text_content().contains("human answer"));
    let snapshot = snapshot(&ctx, &session_id, None).await.expect("snapshot");
    let node = snapshot
        .nodes
        .iter()
        .find(|node| node.id == first.node_id)
        .expect("node");
    assert_eq!(node.reply.as_ref().map(|reply| reply.origin), Some("human"));
    assert_eq!(
        node.reply.as_ref().map(|reply| reply.superseded.len()),
        Some(1),
        "the machine answer is archived, not lost"
    );
}

// ---------------------------------------------------------------------------
// Session shape and chat hook gating
// ---------------------------------------------------------------------------

use crate::infra::error::ApiError;
use wf_execution_shared::hooks::{HookContext, HookHandler, HookHandlerRegistry, HookOutcome};
use wf_types::conversation::SessionShape;

fn ctx_with_hooks(replies: &[&str], registry: Arc<HookHandlerRegistry>) -> Arc<ApiContext> {
    let mock = Arc::new(MockLlmClient::new());
    for reply in replies {
        mock.script(LlmResponseSpec::text(*reply));
    }
    let gateway = Arc::new(LlmGateway::new());
    gateway.register_mock("mock", mock);
    let ctx = ApiContext::from_runtime_parts(
        Arc::new(StorageContext::new_memory()),
        Arc::new(ResourceRegistries::new()),
        Arc::new(wf_core::EventBus::new(64)),
        gateway,
        Arc::new(wf_tools::create_default_tool_registry()),
        None,
    )
    .with_hook_handler_registry(registry);
    Arc::new(ctx)
}

struct VetoTurn;

#[async_trait::async_trait]
impl HookHandler for VetoTurn {
    fn name(&self) -> &str {
        "veto-turn"
    }

    async fn on_point(&self, _ctx: &HookContext) -> HookOutcome {
        HookOutcome::Veto {
            reason: "policy: no turns today".to_string(),
        }
    }
}

#[tokio::test]
async fn tree_entry_rejects_a_linear_session() {
    let ctx = make_ctx(&["hello"]);
    let session_id = "linear-session";
    store::record_session(&ctx, session_id, Some("mock"), None, None)
        .await
        .expect("session record");
    store::pin_session_shape(&ctx, session_id, SessionShape::Linear)
        .await
        .expect("shape pinned");

    let result = submit_turn(
        ctx.clone(),
        TurnRequest {
            session_id: session_id.to_string(),
            profile_id: Some("mock".to_string()),
            message: "hi".to_string(),
            ..TurnRequest::default()
        },
    )
    .await;
    match result {
        Err(ApiError::Conflict(message)) => {
            assert!(message.contains("linear"), "unexpected message: {message}");
        }
        other => panic!("expected a conflict, got {other:?}"),
    }
    assert!(
        store::load_existing(&ctx, session_id)
            .await
            .expect("load runs")
            .is_none(),
        "a rejected tree entry must not adopt or create a tree"
    );
}

#[tokio::test]
async fn linear_entry_rejects_a_tree_session() {
    let ctx = make_ctx(&["hello"]);
    let session_id = session(&ctx).await;

    let result = crate::chat::stream(
        &ctx,
        crate::chat::ChatTurnParams {
            profile_id: "mock".to_string(),
            generation: None,
            message: "hi".to_string(),
            images: Vec::new(),
            session_id: Some(session_id.clone()),
            directory: None,
        },
    )
    .await;
    match result {
        Err(ApiError::Conflict(message)) => {
            assert!(
                message.contains("conversation tree"),
                "unexpected message: {message}"
            );
        }
        Ok(_) => panic!("expected a conflict, got a stream"),
        Err(other) => panic!("expected a conflict, got {other}"),
    }
}

#[tokio::test]
async fn before_chat_turn_veto_rejects_the_turn_before_any_write() {
    let registry = Arc::new(HookHandlerRegistry::new());
    registry.register(wf_types::hook::BEFORE_CHAT_TURN, Arc::new(VetoTurn), 10);
    let ctx = ctx_with_hooks(&["hello"], registry);
    let session_id = session(&ctx).await;

    let result = submit_turn(
        ctx.clone(),
        TurnRequest {
            session_id: session_id.clone(),
            profile_id: Some("mock".to_string()),
            message: "hi".to_string(),
            ..TurnRequest::default()
        },
    )
    .await;
    match result {
        Err(ApiError::Conflict(message)) => {
            assert!(message.contains("policy"), "unexpected message: {message}");
        }
        other => panic!("expected a conflict, got {other:?}"),
    }
    // Nothing was written: the tree still has no turn under the root.
    let tree = store::require_tree(&ctx, &session_id)
        .await
        .expect("tree exists");
    assert!(tree.nodes.is_empty(), "no turn node was written");
}

fn init_git_repo() -> tempfile::TempDir {
    let repo = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(args)
            .output()
            .expect("git is available");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run(&["init", "-q"]);
    run(&["config", "user.email", "test@example.com"]);
    run(&["config", "user.name", "Test User"]);
    std::fs::write(repo.path().join("file.txt"), "base\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-q", "-m", "init"]);
    repo
}

#[tokio::test]
async fn worktree_session_binds_effective_directory_and_guards_changes() {
    let repo = init_git_repo();
    let ctx = make_ctx(&[]);
    let tree = create_session_with_workspace(
        &ctx,
        Some("mock".to_string()),
        Some(repo.path().to_string_lossy().into_owned()),
        None,
        wf_types::workspace_collaboration::SessionWorkspaceMode::Worktree,
    )
    .await
    .expect("worktree session created");
    let session_id = tree.session_id;
    let binding = crate::workspace::session_workspace_binding(&ctx, &session_id)
        .await
        .unwrap()
        .expect("binding persisted");
    assert_eq!(
        binding.mode,
        wf_types::workspace_collaboration::SessionWorkspaceMode::Worktree
    );
    let worktree = binding.worktree_path.clone().expect("worktree path");
    assert_ne!(worktree, repo.path().to_string_lossy());
    assert!(std::path::Path::new(&worktree).join("file.txt").exists());
    let record = {
        use wf_storage::adapter::base::BaseStorageAdapter;
        ctx.storage
            .agent_execution
            .load(&session_id)
            .await
            .unwrap()
            .unwrap()
    };
    assert_eq!(record.directory.as_deref(), Some(worktree.as_str()));

    let info = crate::workspace::worktree_info(&ctx, &session_id)
        .await
        .expect("worktree status available");
    assert_eq!(info.summary.files.len(), 0);

    // A plain directory switch on an isolated session is rejected.
    let switch = store::record_session_with_binding(
        &ctx,
        &session_id,
        Some("mock"),
        Some(repo.path().to_string_lossy().into_owned()),
        None,
        None,
    )
    .await;
    assert!(matches!(switch, Err(ApiError::Conflict(_))));

    // Explicit cleanup removes a clean worktree; deletion then succeeds.
    let outcome = crate::workspace::cleanup_session_worktree(&ctx, &session_id, false)
        .await
        .expect("cleanup runs");
    assert!(matches!(
        outcome,
        wf_checkpoint::WorktreeCleanupOutcome::Removed { .. }
    ));
    delete_session(&ctx, &session_id)
        .await
        .expect("session deletion after cleanup");
}

#[tokio::test]
async fn worktree_session_delete_retains_dirty_worktree_until_explicit_cleanup() {
    let repo = init_git_repo();
    let ctx = make_ctx(&[]);
    let tree = create_session_with_workspace(
        &ctx,
        Some("mock".to_string()),
        Some(repo.path().to_string_lossy().into_owned()),
        None,
        wf_types::workspace_collaboration::SessionWorkspaceMode::Worktree,
    )
    .await
    .expect("worktree session created");
    let session_id = tree.session_id;
    let binding = crate::workspace::session_workspace_binding(&ctx, &session_id)
        .await
        .unwrap()
        .unwrap();
    let worktree = std::path::PathBuf::from(binding.worktree_path.clone().unwrap());
    std::fs::write(worktree.join("file.txt"), "dirty\n").unwrap();

    let delete = delete_session(&ctx, &session_id).await;
    assert!(matches!(delete, Err(ApiError::Conflict(_))));
    assert!(worktree.exists(), "dirty worktree must be retained");

    let forced = crate::workspace::cleanup_session_worktree(&ctx, &session_id, true)
        .await
        .expect("forced cleanup");
    assert!(matches!(
        forced,
        wf_checkpoint::WorktreeCleanupOutcome::Removed { .. }
    ));
    delete_session(&ctx, &session_id)
        .await
        .expect("deletion succeeds after cleanup");
}
