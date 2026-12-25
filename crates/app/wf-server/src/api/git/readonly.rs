use axum::extract::{Extension, Query, State};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};

use crate::directory::{scope_dir, DirectoryScope};
use crate::envelope::{error_response, ok};
use crate::router::ApiState;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/git/meta", get(handle_git_meta))
        .route("/git/status", get(handle_git_status))
        .route("/git/files", get(handle_git_files))
        .route("/git/ignored", get(handle_git_ignored))
        .route("/git/line-counts", get(handle_git_line_counts))
        .route("/git/refs-summary", get(handle_git_refs_summary))
        .route("/git/discover", get(handle_git_discover))
        .route("/git/push-preview", get(handle_git_push_preview))
        .route("/git/diff", get(handle_git_diff))
        .route("/git/diff/staged", get(handle_git_diff_staged))
        .route("/git/diff/range", get(handle_git_diff_range))
        .route("/git/file", get(handle_git_file))
        .route("/git/commits", get(handle_git_commits))
        .route("/git/commits/files", get(handle_git_commit_files))
        .route("/git/branches", get(handle_git_branches))
        .route("/git/remotes", get(handle_git_remotes))
        .route("/git/tags", get(handle_git_tags))
        .route("/git/stash", get(handle_git_stash))
        .route("/git/submodules", get(handle_git_submodules))
        .route("/git/worktrees", get(handle_git_worktrees))
        .route("/git/reflog", get(handle_git_reflog))
        .route("/git/blame", post(handle_git_blame))
        .route("/git/fingerprint", get(handle_git_fingerprint))
        .route("/git/registry", get(handle_git_registry))
        .route("/git/commit-message", post(handle_git_commit_message))
        .route("/git/diagnostics", get(handle_git_diagnostics))
        .route("/git/credentials/clear", post(handle_git_credentials_clear))
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct CredentialClearBody {
    host: String,
    #[serde(default)]
    username: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct DiffQuery {
    path: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct DiffRangeQuery {
    from: String,
    to: String,
    path: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct CommitsQuery {
    limit: Option<u32>,
    offset: Option<u32>,
    search: Option<String>,
    /// Newline-separated author identity substrings.
    authors: Option<String>,
    /// Newline-separated branch or remote-branch names.
    branches: Option<String>,
    /// `all`, `local`, or `remote`; applies when `branches` is empty.
    branch_scope: Option<String>,
    since_days: Option<u32>,
    /// Newline-separated pathspecs the commit must touch.
    paths: Option<String>,
    first_parent: Option<bool>,
    pin: Option<String>,
    file: Option<String>,
    line_start: Option<u32>,
    line_end: Option<u32>,
}

fn split_lines_param(value: &Option<String>) -> Vec<String> {
    value
        .as_deref()
        .map(|raw| {
            raw.split('\n')
                .map(|part| part.trim().to_string())
                .filter(|part| !part.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct CommitFilesQuery {
    commit: String,
}

#[utoipa::path(get, path = "/api/v1/git/meta", operation_id = "get_git_meta", tag = "git", responses((status = 200, description = "Repository metadata", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "No repository", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal error", body = crate::envelope::ErrorResponse)), security(("api_key" = [])))]
pub(crate) async fn handle_git_meta(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
) -> impl IntoResponse {
    match wf_api::git::meta(&state.ctx, scope_dir(&scope)) {
        Ok(meta) => ok(meta).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/git/status", operation_id = "get_git_status", tag = "git", responses((status = 200, description = "Working tree status", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "No repository", body = crate::envelope::ErrorResponse)), security(("api_key" = [])))]
pub(crate) async fn handle_git_status(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
) -> impl IntoResponse {
    match wf_api::git::status(&state.ctx, scope_dir(&scope)) {
        Ok(view) => ok(view).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct FilesQuery {
    ignore_submodules_dirty: Option<bool>,
}

#[utoipa::path(get, path = "/api/v1/git/files", operation_id = "get_git_files", tag = "git", params(FilesQuery), responses((status = 200, description = "Changed file list with nested repository roots", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_files(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<FilesQuery>,
) -> impl IntoResponse {
    match wf_api::git::file_entries(
        &state.ctx,
        scope_dir(&scope),
        query.ignore_submodules_dirty.unwrap_or(false),
    ) {
        Ok(files) => ok(files).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/git/ignored", operation_id = "get_git_ignored", tag = "git", responses((status = 200, description = "Ignored paths at directory granularity", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_ignored(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
) -> impl IntoResponse {
    match wf_api::git::ignored_paths(&state.ctx, scope_dir(&scope)) {
        Ok(paths) => ok(paths).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/git/line-counts", operation_id = "get_git_line_counts", tag = "git", responses((status = 200, description = "Per-path staged and unstaged line counts", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_line_counts(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
) -> impl IntoResponse {
    match wf_api::git::line_counts(&state.ctx, scope_dir(&scope)) {
        Ok(counts) => ok(counts).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/git/refs-summary", operation_id = "get_git_refs_summary", tag = "git", responses((status = 200, description = "Aggregated branches, tags, remotes, stash, worktrees and recent identity data", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_refs_summary(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
) -> impl IntoResponse {
    match wf_api::git::refs_summary(&state.ctx, scope_dir(&scope)) {
        Ok(summary) => ok(summary).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct DiscoverQuery {
    depth: Option<u32>,
}

#[utoipa::path(get, path = "/api/v1/git/discover", operation_id = "get_git_discover", tag = "git", params(DiscoverQuery), responses((status = 200, description = "Enclosing and nested repository roots", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_discover(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<DiscoverQuery>,
) -> impl IntoResponse {
    match wf_api::git::discover(&state.ctx, scope_dir(&scope), query.depth.unwrap_or(2)) {
        Ok(view) => ok(view).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct PushPreviewQuery {
    remote: Option<String>,
    branch: Option<String>,
}

#[utoipa::path(get, path = "/api/v1/git/push-preview", operation_id = "get_git_push_preview", tag = "git", params(PushPreviewQuery), responses((status = 200, description = "Commits a push would send", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_push_preview(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<PushPreviewQuery>,
) -> impl IntoResponse {
    match wf_api::git::push_preview(
        &state.ctx,
        scope_dir(&scope),
        query.remote.as_deref(),
        query.branch.as_deref(),
    ) {
        Ok(commits) => ok(commits).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/git/diff", operation_id = "get_git_diff", tag = "git", params(DiffQuery), responses((status = 200, description = "Unstaged diff by hunk", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_diff(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<DiffQuery>,
) -> impl IntoResponse {
    match wf_api::git::diff_unstaged(&state.ctx, scope_dir(&scope), query.path.as_deref()) {
        Ok(diff) => ok(diff).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/git/diff/staged", operation_id = "get_git_diff_staged", tag = "git", params(DiffQuery), responses((status = 200, description = "Staged diff by hunk", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_diff_staged(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<DiffQuery>,
) -> impl IntoResponse {
    match wf_api::git::diff_staged(&state.ctx, scope_dir(&scope), query.path.as_deref()) {
        Ok(diff) => ok(diff).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/git/diff/range", operation_id = "get_git_diff_range", tag = "git", params(DiffRangeQuery), responses((status = 200, description = "Ref range diff by hunk", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_diff_range(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<DiffRangeQuery>,
) -> impl IntoResponse {
    match wf_api::git::diff_refs(
        &state.ctx,
        scope_dir(&scope),
        &query.from,
        &query.to,
        query.path.as_deref(),
    ) {
        Ok(diff) => ok(diff).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct GitFileQuery {
    path: String,
    rev: Option<String>,
}

#[utoipa::path(get, path = "/api/v1/git/file", operation_id = "get_git_file", tag = "git", params(GitFileQuery), responses((status = 200, description = "File content at one revision", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "No repository", body = crate::envelope::ErrorResponse)), security(("api_key" = [])))]
pub(crate) async fn handle_git_file(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<GitFileQuery>,
) -> impl IntoResponse {
    match wf_api::git::git_file(
        &state.ctx,
        scope_dir(&scope),
        &query.path,
        query.rev.as_deref(),
    ) {
        Ok(file) => ok(file).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/git/commits", operation_id = "get_git_commits", tag = "git", params(CommitsQuery), responses((status = 200, description = "Commit list", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_commits(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<CommitsQuery>,
) -> impl IntoResponse {
    let commit_query = wf_api::git::CommitQuery {
        limit: query.limit.unwrap_or(50),
        offset: query.offset.unwrap_or(0),
        search: query.search.clone(),
        authors: split_lines_param(&query.authors),
        branches: split_lines_param(&query.branches),
        branch_scope: query.branch_scope.clone(),
        since_days: query.since_days,
        paths: split_lines_param(&query.paths),
        first_parent: query.first_parent.unwrap_or(false),
        pin: query.pin.clone(),
        file: query.file.clone(),
        line_start: query.line_start,
        line_end: query.line_end,
    };
    match wf_api::git::commits(&state.ctx, scope_dir(&scope), &commit_query) {
        Ok(commits) => ok(commits).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/git/commits/files", operation_id = "get_git_commit_files", tag = "git", params(CommitFilesQuery), responses((status = 200, description = "Commit file list", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_commit_files(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<CommitFilesQuery>,
) -> impl IntoResponse {
    match wf_api::git::commit_files(&state.ctx, scope_dir(&scope), &query.commit) {
        Ok(files) => ok(files).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/git/branches", operation_id = "get_git_branches", tag = "git", responses((status = 200, description = "Local branches", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_branches(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
) -> impl IntoResponse {
    match wf_api::git::branches(&state.ctx, scope_dir(&scope)) {
        Ok(branches) => ok(branches).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/git/remotes", operation_id = "get_git_remotes", tag = "git", responses((status = 200, description = "Remotes with branches", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_remotes(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
) -> impl IntoResponse {
    match wf_api::git::remotes(&state.ctx, scope_dir(&scope)) {
        Ok(remotes) => ok(remotes).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/git/tags", operation_id = "get_git_tags", tag = "git", responses((status = 200, description = "Tags", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_tags(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
) -> impl IntoResponse {
    match wf_api::git::tags(&state.ctx, scope_dir(&scope)) {
        Ok(tags) => ok(tags).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/git/stash", operation_id = "get_git_stash", tag = "git", responses((status = 200, description = "Stash list", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_stash(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
) -> impl IntoResponse {
    match wf_api::git::stash_list(&state.ctx, scope_dir(&scope)) {
        Ok(entries) => ok(entries).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/git/submodules", operation_id = "get_git_submodules", tag = "git", responses((status = 200, description = "Submodules read-only", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_submodules(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
) -> impl IntoResponse {
    match wf_api::git::submodule_status(&state.ctx, scope_dir(&scope)) {
        Ok(entries) => ok(entries).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/git/worktrees", operation_id = "get_git_worktrees", tag = "git", responses((status = 200, description = "Worktrees read-only", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_worktrees(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
) -> impl IntoResponse {
    match wf_api::git::worktrees(&state.ctx, scope_dir(&scope)) {
        Ok(entries) => ok(entries).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/git/reflog", operation_id = "get_git_reflog", tag = "git", responses((status = 200, description = "Reflog entries", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_reflog(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
) -> impl IntoResponse {
    match wf_api::git::reflog(&state.ctx, scope_dir(&scope), 100) {
        Ok(entries) => ok(entries).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct BlameBody {
    path: String,
    rev: Option<String>,
    /// Unsaved buffer contents to attribute instead of the on-disk file.
    contents: Option<String>,
}

#[utoipa::path(post, path = "/api/v1/git/blame", operation_id = "post_git_blame", tag = "git", request_body = BlameBody, responses((status = 200, description = "Line attribution for one file", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_blame(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    axum::Json(body): axum::Json<BlameBody>,
) -> impl IntoResponse {
    match wf_api::git::blame(
        &state.ctx,
        scope_dir(&scope),
        &body.path,
        body.rev.as_deref(),
        body.contents.as_deref(),
    ) {
        Ok(lines) => ok(lines).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/git/fingerprint", operation_id = "get_git_fingerprint", tag = "git", responses((status = 200, description = "Repository state fingerprint", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_fingerprint(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
) -> impl IntoResponse {
    match wf_api::git::fingerprint(&state.ctx, scope_dir(&scope)) {
        Ok(fp) => ok(fp).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/git/registry", operation_id = "get_git_registry", tag = "git", responses((status = 200, description = "Action registry snapshot", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_registry(State(state): State<ApiState>) -> impl IntoResponse {
    let _ = &state.ctx;
    ok(wf_api::git::registry_snapshot()).into_response()
}

#[utoipa::path(post, path = "/api/v1/git/commit-message", operation_id = "post_git_commit_message", tag = "git", responses((status = 200, description = "Suggested commit message or null when unavailable", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_commit_message(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
) -> impl IntoResponse {
    let text = wf_api::git::suggest_commit_message(&state.ctx, scope_dir(&scope)).await;
    ok(serde_json::json!({ "text": text })).into_response()
}

#[utoipa::path(get, path = "/api/v1/git/diagnostics", operation_id = "get_git_diagnostics", tag = "git", responses((status = 200, description = "Git executable, credential helper and repository diagnostics", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_diagnostics(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
) -> impl IntoResponse {
    match wf_api::git::diagnostics(&state.ctx, scope_dir(&scope)) {
        Ok(diag) => ok(diag).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(post, path = "/api/v1/git/credentials/clear", operation_id = "post_git_credentials_clear", tag = "git", request_body = CredentialClearBody, responses((status = 200, description = "Credential rejected through configured helpers", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_git_credentials_clear(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    axum::Json(body): axum::Json<CredentialClearBody>,
) -> impl IntoResponse {
    match wf_api::git::clear_saved_credential(
        &state.ctx,
        scope_dir(&scope),
        &body.host,
        body.username.as_deref(),
    ) {
        Ok(result) => ok(result).into_response(),
        Err(err) => error_response(err.into()),
    }
}
