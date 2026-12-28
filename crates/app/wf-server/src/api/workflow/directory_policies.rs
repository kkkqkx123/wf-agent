//! Read-only directory policy surface: the registered persistent-directory
//! policies as the host would enforce them. No management operations —
//! policies change through plugin declarations and operations config only.

use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use utoipa::ToSchema;

use crate::envelope::ok;
use crate::router::ApiState;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new().route("/directory-policies", get(handle_list_directory_policies))
}

/// Read-only projection of one registered directory policy.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct DirectoryPolicyResponse {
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
    /// Whether human-facing file APIs may write inside the root.
    pub human_editable: bool,
    /// `tracked` / `ignored` checkpoint handling of the root.
    pub checkpoint_mode: String,
    /// Root-relative ignore patterns excluded even from a tracked root.
    pub checkpoint_ignore: Vec<String>,
    /// `inherit` / `off` / `notify` / `require_ack` conflict preflight.
    pub conflict_mode: String,
    /// Session-document naming summary; absent for plain directory scopes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub naming: Option<DirectoryNamingResponse>,
    /// Where the policy came from: the built-in registry or a plugin.
    pub source: String,
}

/// Read-only naming projection of a directory policy.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct DirectoryNamingResponse {
    pub file_template: String,
    pub session_key_input: String,
    pub path_variable: String,
    pub session_dir_variable: String,
}

#[utoipa::path(
    get,
    path = "/api/v1/directory-policies",
    operation_id = "get_directory_policies",
    tag = "workflow",
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<Vec<DirectoryPolicyResponse>>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_directory_policies(
    State(state): State<ApiState>,
) -> impl IntoResponse {
    let views = wf_api::workflow::directory_policy::directory_policy_views(&state.ctx);
    let policies: Vec<DirectoryPolicyResponse> = views
        .into_iter()
        .map(|view| DirectoryPolicyResponse {
            id: view.id,
            root: view.root,
            display_name: view.display_name,
            description: view.description,
            agent: view.agent.as_str().to_string(),
            script: view.script.as_str().to_string(),
            human_editable: view.human_editable,
            checkpoint_mode: view.checkpoint_mode.as_str().to_string(),
            checkpoint_ignore: view.checkpoint_ignore,
            conflict_mode: view.conflict_mode.as_str().to_string(),
            naming: view.naming.map(|naming| DirectoryNamingResponse {
                file_template: naming.file_template,
                session_key_input: naming.session_key_input,
                path_variable: naming.path_variable,
                session_dir_variable: naming.session_dir_variable,
            }),
            source: view.source,
        })
        .collect();
    ok(policies).into_response()
}
