//! Tests for the agent loop API surface.

use std::sync::Arc;

use axum::body::Body as AxBody;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use tower::ServiceExt;
use wf_api::ApiContext;
use wf_resource::registry::{register_item_skip, ResourceRegistries};

use super::lifecycle::{params_from_body, RunAgentLoopBody};

/// The built-in main agent template has to be registered, otherwise the
/// composition boundary rejects the run as an unknown agent.
const MAIN_AGENT_ID: &str = "@standard/main";

fn registries() -> ResourceRegistries {
    let regs = ResourceRegistries::new();
    register_item_skip(
        regs.agent_templates(),
        MAIN_AGENT_ID.into(),
        wf_resource::predefined::agent_templates::main_agent_template(),
    );
    wf_resource::predefined::agent_prompts::register(
        &regs,
        &wf_resource::registry::RegisterOptions::default(),
    );
    regs
}

fn make_ctx() -> Arc<ApiContext> {
    Arc::new(ApiContext::new(
        wf_storage::context::StorageContext::new_memory(),
        Arc::new(registries()),
    ))
}

/// A request scope anchored on the OS temp directory. params_from_body
/// never touches the directory itself (file scope is only stored), so a
/// shared existing directory is enough; the point under test is that a
/// present scope passes the directory requirement.
fn test_scope() -> Option<crate::directory::DirectoryScope> {
    let directory = std::env::temp_dir()
        .canonicalize()
        .unwrap_or_else(|_| std::env::temp_dir());
    let project = wf_common::workspace::discover_project_root(&directory);
    Some(crate::directory::DirectoryScope {
        project_id: wf_common::workspace::project_id_for(&project),
        project,
        directory,
        trusted: true,
    })
}

fn test_state() -> crate::router::ApiState {
    crate::router::ApiState {
        ctx: make_ctx(),
        config: Arc::new(crate::middleware::ServerMiddlewareConfig::default()),
        dirs: Arc::new(crate::directory::DirectoryContext::new(
            crate::directory::DirectoryConfig::default(),
        )),
        locks: crate::api::workflow::locks::DefinitionLocks::default(),
        stream: Arc::new(crate::detached::StreamRuntime::default()),
        #[cfg(feature = "backends")]
        backends: None,
    }
}

async fn send(ctx: Arc<ApiContext>, uri: &str) -> Response {
    crate::router::api_router(ctx)
        .oneshot(Request::builder().uri(uri).body(AxBody::empty()).unwrap())
        .await
        .unwrap()
}

#[tokio::test]
async fn run_body_forwards_checkpoint_message_interval() {
    // REST backstop wiring: `checkpoint_message_interval` must reach
    // `AgentLoopConfig`; a zero value disables instead of passing
    // through (the engine treats `> 0` as enabled).
    // Async context required: `params_from_body` builds an `ApiContext`,
    // whose constructor spawns background tasks on the current runtime.
    let body = serde_json::from_value::<RunAgentLoopBody>(serde_json::json!({
        "agent_id": MAIN_AGENT_ID,
        "model": "mock",
        "message": "hi",
        "checkpoint_message_interval": 5,
    }))
    .unwrap();
    assert_eq!(
        params_from_body(&test_state(), &test_scope(), body)
            .await
            .expect("resolve params")
            .config
            .checkpoint_message_interval,
        Some(5)
    );

    let zero = serde_json::from_value::<RunAgentLoopBody>(serde_json::json!({
        "agent_id": MAIN_AGENT_ID,
        "model": "mock",
        "message": "hi",
        "checkpoint_message_interval": 0,
    }))
    .unwrap();
    assert_eq!(
        params_from_body(&test_state(), &test_scope(), zero)
            .await
            .expect("resolve params")
            .config
            .checkpoint_message_interval,
        None
    );

    let absent = serde_json::from_value::<RunAgentLoopBody>(serde_json::json!({
        "agent_id": MAIN_AGENT_ID,
        "model": "mock",
        "message": "hi",
    }))
    .unwrap();
    assert_eq!(
        params_from_body(&test_state(), &test_scope(), absent)
            .await
            .expect("resolve params")
            .config
            .checkpoint_message_interval,
        None
    );
}

#[tokio::test]
async fn run_body_parses_generation_override_strictly() {
    // A well-formed generation override lands on the loop config; a
    // malformed one is a hard validation error, never a silent drop.
    let body = serde_json::from_value::<RunAgentLoopBody>(serde_json::json!({
        "agent_id": MAIN_AGENT_ID,
        "model": "mock",
        "message": "hi",
        "generation": {"thinking": {"level": "high"}},
    }))
    .unwrap();
    let params = params_from_body(&test_state(), &test_scope(), body)
        .await
        .expect("resolve params");
    assert_eq!(
        params
            .config
            .generation
            .and_then(|generation| generation.thinking_level()),
        Some(wf_types::llm::generation::ThinkingLevel::High)
    );

    let malformed = serde_json::from_value::<RunAgentLoopBody>(serde_json::json!({
        "agent_id": MAIN_AGENT_ID,
        "model": "mock",
        "message": "hi",
        "generation": {"thinking": {"level": "bogus"}},
    }))
    .unwrap();
    assert!(params_from_body(&test_state(), &test_scope(), malformed)
        .await
        .is_err());
}

#[tokio::test]
async fn run_body_rejects_empty_message_and_defaults_empty_model() {
    // Rule A1: an empty message is a hard error on every entry path.
    let empty = serde_json::from_value::<RunAgentLoopBody>(serde_json::json!({
        "agent_id": MAIN_AGENT_ID,
        "model": "mock",
        "message": "   ",
    }))
    .unwrap();
    assert!(params_from_body(&test_state(), &test_scope(), empty)
        .await
        .is_err());

    // Rule A2: an empty or sentinel model normalizes to the server default.
    for model in ["", "default"] {
        let body = serde_json::from_value::<RunAgentLoopBody>(serde_json::json!({
            "agent_id": MAIN_AGENT_ID,
            "model": model,
            "message": "hi",
        }))
        .unwrap();
        assert_eq!(
            params_from_body(&test_state(), &test_scope(), body)
                .await
                .expect("resolve params")
                .config
                .model,
            wf_api::DEFAULT_MODEL
        );
    }
}

#[tokio::test]
async fn run_body_carries_previous_model_for_history_migration() {
    let body = serde_json::from_value::<RunAgentLoopBody>(serde_json::json!({
        "agent_id": MAIN_AGENT_ID,
        "model": "mock",
        "previous_model": "previous-profile",
        "message": "hi",
    }))
    .unwrap();
    let params = params_from_body(&test_state(), &test_scope(), body)
        .await
        .expect("resolve params");
    assert_eq!(params.previous_model.as_deref(), Some("previous-profile"));

    // Absent or blank previous models stay unset: single-shot callers
    // import their history verbatim.
    for previous_model in [None, Some("")] {
        let mut value = serde_json::json!({
            "agent_id": MAIN_AGENT_ID,
            "model": "mock",
            "message": "hi",
        });
        if let Some(previous) = previous_model {
            value["previous_model"] = serde_json::json!(previous);
        }
        let body = serde_json::from_value::<RunAgentLoopBody>(value).unwrap();
        let params = params_from_body(&test_state(), &test_scope(), body)
            .await
            .expect("resolve params");
        assert_eq!(params.previous_model, None);
    }
}

#[tokio::test]
async fn run_body_parses_temporary_mode_strictly() {
    // Absent means a full run; the two known tiers parse; unknown values
    // never silently become full runs.
    let absent = serde_json::from_value::<RunAgentLoopBody>(serde_json::json!({
        "agent_id": MAIN_AGENT_ID,
        "model": "mock",
        "message": "hi",
    }))
    .unwrap();
    assert_eq!(
        params_from_body(&test_state(), &test_scope(), absent)
            .await
            .expect("resolve params")
            .config
            .temporary_mode,
        None
    );
    for (wire, expected) in [
        (
            "restricted",
            wf_types::agent_execution::TemporaryMode::Restricted,
        ),
        (
            "ephemeral",
            wf_types::agent_execution::TemporaryMode::Ephemeral,
        ),
    ] {
        let body = serde_json::from_value::<RunAgentLoopBody>(serde_json::json!({
            "agent_id": MAIN_AGENT_ID,
            "model": "mock",
            "message": "hi",
            "temporary_mode": wire,
        }))
        .unwrap();
        assert_eq!(
            params_from_body(&test_state(), &test_scope(), body)
                .await
                .expect("resolve params")
                .config
                .temporary_mode,
            Some(expected)
        );
    }
    let unknown = serde_json::from_value::<RunAgentLoopBody>(serde_json::json!({
        "agent_id": MAIN_AGENT_ID,
        "model": "mock",
        "message": "hi",
        "temporary_mode": "full",
    }))
    .unwrap();
    assert!(params_from_body(&test_state(), &test_scope(), unknown)
        .await
        .is_err());
}

#[tokio::test]
async fn loop_registry_summaries_and_stats_are_reachable() {
    let ctx = make_ctx();
    for uri in [
        "/api/v1/agent-loops/summaries",
        "/api/v1/agent-loops/summaries?status=running",
        "/api/v1/agent-loops/summaries?profile_id=profile-1",
        "/api/v1/agent-loops/stats",
    ] {
        let response = send(ctx.clone(), uri).await;
        assert_eq!(response.status(), StatusCode::OK, "uri: {uri}");
    }
    // An unknown status is rejected.
    let invalid = send(ctx.clone(), "/api/v1/agent-loops/summaries?status=nope").await;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn run_body_checks_directory_file_scope_and_images() {
    let state = test_state();
    let base = serde_json::json!({
        "agent_id": MAIN_AGENT_ID,
        "model": "mock",
        "message": "hi"
    });

    let no_scope =
        serde_json::from_value::<RunAgentLoopBody>(base.clone()).expect("run body without scope");
    assert!(params_from_body(&state, &None, no_scope).await.is_err());

    let mut escaped = base.clone();
    escaped["file_scope"] = serde_json::json!({
        "read_prefixes": ["/outside-wf-scope"]
    });
    let escaped = serde_json::from_value::<RunAgentLoopBody>(escaped).expect("escaped scope body");
    assert!(params_from_body(&state, &test_scope(), escaped)
        .await
        .is_err());

    let mut bad_image = base;
    bad_image["images"] = serde_json::json!([{
        "data": "abcd",
        "media_type": "image/bmp"
    }]);
    let bad_image = serde_json::from_value::<RunAgentLoopBody>(bad_image).expect("image body");
    assert!(params_from_body(&state, &test_scope(), bad_image)
        .await
        .is_err());
}
