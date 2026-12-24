use axum::extract::{Extension, State};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::Router;
use serde::Deserialize;
use utoipa::ToSchema;

use crate::directory::{scope_dir, scope_dir_string, DirectoryScope};
use crate::envelope::{error_response, ok};
use crate::router::ApiState;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new().route("/git/action", post(handle_git_action))
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct GitActionBody {
    action: String,
    #[serde(default)]
    params: std::collections::HashMap<String, String>,
    #[serde(default)]
    confirm: Option<String>,
}

#[utoipa::path(post, path = "/api/v1/git/action", operation_id = "post_git_action", tag = "git", request_body = GitActionBody, responses((status = 200, description = "Action outcome with command echo", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Unknown action or missing params", body = crate::envelope::ErrorResponse), (status = 409, description = "Unavailable or confirm required", body = crate::envelope::ErrorResponse)), security(("api_key" = [])))]
pub(crate) async fn handle_git_action(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    axum::Json(body): axum::Json<GitActionBody>,
) -> impl IntoResponse {
    let request = wf_api::git::ActionRequest {
        action: body.action,
        params: body.params,
        confirm: body.confirm,
    };
    match wf_api::git::execute_action(&state.ctx, scope_dir(&scope), &request) {
        Ok(outcome) => {
            // The readonly `refresh` entry only re-reads state; every other
            // success mutated the repository and wakes fingerprint listeners.
            // The push names the affected connection directory (the
            // outcome directory wins for context-moving actions) and the
            // touched paths, so clients invalidate only that shard; an
            // empty path set means the whole repository changed.
            if request.action.trim() != "refresh" {
                let directory = outcome
                    .directory
                    .clone()
                    .or_else(|| scope_dir_string(&scope));
                publish_git_changed(
                    &state.ctx,
                    request.action.trim(),
                    directory,
                    affected_paths(&request.params),
                )
                .await;
            }
            ok(outcome).into_response()
        }
        Err(err) => error_response(err.into()),
    }
}

/// Paths an action touched, read from its parameters. Actions addressing
/// one file carry it as `path`; everything else (stage-all, commit,
/// branch work) reports no paths, which clients read as whole-repo
/// invalidation reconciled by the per-directory fingerprint.
fn affected_paths(params: &std::collections::HashMap<String, String>) -> Vec<String> {
    match params.get("path") {
        Some(path) if !path.trim().is_empty() => vec![path.trim().to_string()],
        _ => Vec::new(),
    }
}

/// Publish a repository transition on the shared event bus. Pushes carry
/// only the transition; the fingerprint stays the cheap change guard over
/// REST. Bus failures never fail the action response.
async fn publish_git_changed(
    ctx: &wf_api::ApiContext,
    action: &str,
    directory: Option<String>,
    paths: Vec<String>,
) {
    let mut metadata = std::collections::HashMap::new();
    metadata.insert("source".to_string(), serde_json::json!("action"));
    metadata.insert("action".to_string(), serde_json::json!(action));
    if let Some(directory) = directory {
        metadata.insert("directory".to_string(), serde_json::json!(directory));
    }
    metadata.insert("paths".to_string(), serde_json::json!(paths));
    let event = wf_types::events::BaseEvent {
        id: wf_common::generate_id(),
        r#type: wf_types::events::EventType::GitChanged,
        timestamp: wf_api::now(),
        workflow_id: None,
        execution_id: None,
        agent_loop_id: None,
        event_name: Some("git.changed".to_string()),
        metadata: Some(metadata),
    };
    if let Err(err) = wf_api::infra::events::dispatch(ctx, event).await {
        tracing::warn!(target: "wf_server", %action, %err, "git change event dispatch failed");
    }
}

#[cfg(test)]
mod tests {
    use super::affected_paths;
    use std::collections::HashMap;

    fn params(entries: &[(&str, &str)]) -> HashMap<String, String> {
        entries
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn affected_paths_reads_the_path_param() {
        assert_eq!(
            affected_paths(&params(&[("path", "src/main.rs")])),
            vec!["src/main.rs".to_string()]
        );
        assert_eq!(
            affected_paths(&params(&[("path", "  src/main.rs  ")])),
            vec!["src/main.rs".to_string()]
        );
    }

    #[test]
    fn affected_paths_empty_means_whole_repository() {
        assert!(affected_paths(&params(&[])).is_empty());
        assert!(affected_paths(&params(&[("message", "init")])).is_empty());
        assert!(affected_paths(&params(&[("path", "   ")])).is_empty());
    }
}
