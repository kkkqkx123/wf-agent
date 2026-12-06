use axum::extract::{Extension, Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::Router;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::directory::{ensure_path_owned, scope_dir, DirectoryScope};
use crate::envelope::{error_response, ok};
use crate::router::ApiState;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/fs/list", get(handle_fs_list))
        .route("/fs/tree", get(handle_fs_tree))
        .route("/fs/search", get(handle_fs_search))
        .route("/fs/replace", post(handle_fs_replace))
        .route("/fs/content", get(handle_fs_content).put(handle_fs_write))
        .route("/fs/stat", get(handle_fs_stat))
        .route("/fs/raw", get(handle_fs_raw))
        .route("/fs/upload", post(handle_fs_upload))
        .route(
            "/fs/entries",
            post(handle_fs_create).delete(handle_fs_delete),
        )
        .route("/fs/entries/move", patch(handle_fs_rename))
        .route("/fs/entries/copy", post(handle_fs_copy))
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct FsPathQuery {
    #[serde(default)]
    path: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct FsDeleteQuery {
    path: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct FsWriteBody {
    content: String,
    #[serde(default)]
    expected_hash: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct FsReplaceBody {
    query: String,
    replacement: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    include: Option<String>,
    #[serde(default)]
    case_sensitive: bool,
    #[serde(default)]
    regex: bool,
    #[serde(default)]
    whole_word: bool,
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    target_line: Option<usize>,
    #[serde(default)]
    target_column: Option<usize>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct FsCreateBody {
    path: String,
    #[serde(default)]
    is_dir: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct FsRenameBody {
    from: String,
    to: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct FsCopyBody {
    from: String,
    to: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct FsUploadBody {
    path: String,
    content_base64: String,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct FsRawView {
    pub path: String,
    pub filename: String,
    pub mime: String,
    pub size: u64,
    pub content_base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct FsEntryView {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct FsFileView {
    pub path: String,
    pub content: String,
    pub size: u64,
    pub truncated: bool,
    pub is_binary: bool,
    pub hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct FsStatView {
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_ms: Option<i64>,
    pub is_binary: Option<bool>,
    pub hash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct FsSearchMatchView {
    pub path: String,
    pub line: usize,
    pub column: Option<usize>,
    pub preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct FsSearchView {
    pub matches: Vec<FsSearchMatchView>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct FsReplaceFileView {
    pub path: String,
    pub replacements: usize,
    pub hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct FsReplaceSkippedView {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct FsReplaceView {
    pub files: Vec<FsReplaceFileView>,
    pub skipped: Vec<FsReplaceSkippedView>,
    pub total: usize,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct FsSearchQuery {
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    include: Option<String>,
    #[serde(default)]
    case_sensitive: Option<bool>,
    #[serde(default)]
    regex: Option<bool>,
    #[serde(default)]
    whole_word: Option<bool>,
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct FsTreeEntryView {
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct FsTreeView {
    pub entries: Vec<FsTreeEntryView>,
    pub truncated: bool,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct FsTreeQuery {
    #[serde(default)]
    path: Option<String>,
    depth: Option<u32>,
    limit: Option<usize>,
}

fn entry_view(entry: wf_api::fs::FsEntry) -> FsEntryView {
    FsEntryView {
        name: entry.name,
        path: entry.path,
        is_dir: entry.is_dir,
        size: entry.size,
        modified_ms: entry.modified_ms,
    }
}

fn file_view(content: wf_api::fs::FsFileContent) -> FsFileView {
    FsFileView {
        path: content.path,
        content: content.content,
        size: content.size,
        truncated: content.truncated,
        is_binary: content.is_binary,
        hash: content.hash,
    }
}

fn stat_view(stat: wf_api::fs::FsStat) -> FsStatView {
    FsStatView {
        path: stat.path,
        is_dir: stat.is_dir,
        size: stat.size,
        modified_ms: stat.modified_ms,
        is_binary: stat.is_binary,
        hash: stat.hash,
    }
}

fn query_path(value: &Option<String>) -> &str {
    value.as_deref().unwrap_or("")
}

/// Reject absolute targets outside the request scope and relative targets
/// that escape via `..`. Joins relative paths onto the scope directory so
/// equivalent spellings compare equal; failures use the location code so
/// cross-directory misuse never reads as a missing entity id.
fn check_owned(scope: &Option<DirectoryScope>, rel: &str) -> Option<Response> {
    let scope = scope.as_ref()?;
    let target = std::path::Path::new(rel);
    let joined = if target.is_absolute() {
        target.to_path_buf()
    } else {
        scope.directory.join(target)
    };
    match ensure_path_owned(scope, &joined) {
        Ok(()) => None,
        Err(_) => Some(crate::envelope::location_not_found(format!(
            "location not served: {rel}"
        ))),
    }
}

#[utoipa::path(get, path = "/api/v1/fs/list", operation_id = "get_fs_list", tag = "fs", params(FsPathQuery), responses((status = 200, description = "Directory listing", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "No workspace or no such path", body = crate::envelope::ErrorResponse)), security(("api_key" = [])))]
pub(crate) async fn handle_fs_list(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<FsPathQuery>,
) -> impl IntoResponse {
    match wf_api::fs::list_dir(&state.ctx, scope_dir(&scope), query_path(&query.path)) {
        Ok(entries) => ok(entries.into_iter().map(entry_view).collect::<Vec<_>>()).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/fs/tree", operation_id = "get_fs_tree", tag = "fs", params(FsTreeQuery), responses((status = 200, description = "Recursive file index", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "No workspace or no such path", body = crate::envelope::ErrorResponse)), security(("api_key" = [])))]
pub(crate) async fn handle_fs_tree(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<FsTreeQuery>,
) -> impl IntoResponse {
    match wf_api::fs::list_tree(
        &state.ctx,
        scope_dir(&scope),
        query_path(&query.path),
        query.depth,
        query.limit,
    ) {
        Ok(tree) => ok(FsTreeView {
            entries: tree
                .entries
                .into_iter()
                .map(|e| FsTreeEntryView {
                    path: e.path,
                    is_dir: e.is_dir,
                    size: e.size,
                })
                .collect(),
            truncated: tree.truncated,
        })
        .into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/fs/search", operation_id = "get_fs_search", tag = "fs", params(FsSearchQuery), responses((status = 200, description = "Workspace content search", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "No workspace or no such path", body = crate::envelope::ErrorResponse)), security(("api_key" = [])))]
pub(crate) async fn handle_fs_search(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<FsSearchQuery>,
) -> impl IntoResponse {
    let needle = query.query.as_deref().unwrap_or("").trim();
    if needle.is_empty() {
        return ok(FsSearchView {
            matches: Vec::new(),
            truncated: false,
        })
        .into_response();
    }
    match wf_api::fs::search_files(
        &state.ctx,
        scope_dir(&scope),
        wf_api::fs::FsSearchOptions {
            query: needle,
            base: query_path(&query.path),
            include: query.include.as_deref(),
            case_sensitive: query.case_sensitive.unwrap_or(false),
            is_regex: query.regex.unwrap_or(false),
            whole_word: query.whole_word.unwrap_or(false),
            offset: query.offset.unwrap_or(0),
            max_results: query.limit,
        },
    ) {
        Ok(result) => ok(FsSearchView {
            matches: result
                .matches
                .into_iter()
                .map(|m| FsSearchMatchView {
                    path: m.path,
                    line: m.line,
                    column: m.column,
                    preview: m.preview,
                })
                .collect(),
            truncated: result.truncated,
        })
        .into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(post, path = "/api/v1/fs/replace", operation_id = "post_fs_replace", tag = "fs", request_body = FsReplaceBody, responses((status = 200, description = "Replace result", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "No workspace or no such path", body = crate::envelope::ErrorResponse)), security(("api_key" = [])))]
pub(crate) async fn handle_fs_replace(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    axum::Json(body): axum::Json<FsReplaceBody>,
) -> impl IntoResponse {
    let base = body.path.as_deref().unwrap_or("");
    if let Some(res) = check_owned(&scope, base) {
        return res.into_response();
    }
    match wf_api::fs::replace_files(
        &state.ctx,
        scope_dir(&scope),
        wf_api::fs::FsReplaceOptions {
            query: &body.query,
            replacement: &body.replacement,
            base,
            include: body.include.as_deref(),
            case_sensitive: body.case_sensitive,
            is_regex: body.regex,
            whole_word: body.whole_word,
            dry_run: body.dry_run,
            target_line: body.target_line,
            target_column: body.target_column,
        },
    ) {
        Ok(result) => ok(FsReplaceView {
            files: result
                .files
                .into_iter()
                .map(|f| FsReplaceFileView {
                    path: f.path,
                    replacements: f.replacements,
                    hash: f.hash,
                })
                .collect(),
            skipped: result
                .skipped
                .into_iter()
                .map(|s| FsReplaceSkippedView {
                    path: s.path,
                    reason: s.reason,
                })
                .collect(),
            total: result.total,
        })
        .into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/fs/content", operation_id = "get_fs_content", tag = "fs", params(FsPathQuery), responses((status = 200, description = "Text file content", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "No such file", body = crate::envelope::ErrorResponse)), security(("api_key" = [])))]
pub(crate) async fn handle_fs_content(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<FsPathQuery>,
) -> impl IntoResponse {
    match wf_api::fs::read_file(&state.ctx, scope_dir(&scope), query_path(&query.path)) {
        Ok(content) => ok(file_view(content)).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/fs/stat", operation_id = "get_fs_stat", tag = "fs", params(FsPathQuery), responses((status = 200, description = "Path metadata", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_fs_stat(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<FsPathQuery>,
) -> impl IntoResponse {
    match wf_api::fs::stat_path(&state.ctx, scope_dir(&scope), query_path(&query.path)) {
        Ok(stat) => ok(stat_view(stat)).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(put, path = "/api/v1/fs/content", operation_id = "put_fs_content", tag = "fs", params(FsPathQuery), request_body = FsWriteBody, responses((status = 200, description = "File written", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 409, description = "Hash conflict", body = crate::envelope::ErrorResponse)), security(("api_key" = [])))]
pub(crate) async fn handle_fs_write(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<FsPathQuery>,
    axum::Json(body): axum::Json<FsWriteBody>,
) -> impl IntoResponse {
    if let Some(res) = check_owned(&scope, query_path(&query.path)) {
        return res.into_response();
    }
    match wf_api::fs::write_file(
        &state.ctx,
        scope_dir(&scope),
        query_path(&query.path),
        &body.content,
        body.expected_hash.as_deref(),
    ) {
        Ok(content) => ok(file_view(content)).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(post, path = "/api/v1/fs/entries", operation_id = "post_fs_entries", tag = "fs", request_body = FsCreateBody, responses((status = 200, description = "Entry created", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_fs_create(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    axum::Json(body): axum::Json<FsCreateBody>,
) -> impl IntoResponse {
    if let Some(res) = check_owned(&scope, &body.path) {
        return res.into_response();
    }
    match wf_api::fs::create_entry(&state.ctx, scope_dir(&scope), &body.path, body.is_dir) {
        Ok(entry) => ok(entry_view(entry)).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(delete, path = "/api/v1/fs/entries", operation_id = "delete_fs_entries", tag = "fs", params(FsDeleteQuery), responses((status = 200, description = "Entry deleted", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_fs_delete(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<FsDeleteQuery>,
) -> impl IntoResponse {
    if let Some(res) = check_owned(&scope, &query.path) {
        return res.into_response();
    }
    match wf_api::fs::delete_entry(&state.ctx, scope_dir(&scope), &query.path) {
        Ok(()) => ok(serde_json::json!({"removed": true, "path": query.path})).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(patch, path = "/api/v1/fs/entries/move", operation_id = "patch_fs_entries_move", tag = "fs", request_body = FsRenameBody, responses((status = 200, description = "Entry renamed", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_fs_rename(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    axum::Json(body): axum::Json<FsRenameBody>,
) -> impl IntoResponse {
    if let Some(res) = check_owned(&scope, &body.from).or_else(|| check_owned(&scope, &body.to)) {
        return res.into_response();
    }
    match wf_api::fs::rename_entry(&state.ctx, scope_dir(&scope), &body.from, &body.to) {
        Ok(entry) => ok(entry_view(entry)).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(post, path = "/api/v1/fs/entries/copy", operation_id = "post_fs_entries_copy", tag = "fs", request_body = FsCopyBody, responses((status = 200, description = "Entry copied", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_fs_copy(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    axum::Json(body): axum::Json<FsCopyBody>,
) -> impl IntoResponse {
    if let Some(res) = check_owned(&scope, &body.from).or_else(|| check_owned(&scope, &body.to)) {
        return res.into_response();
    }
    match wf_api::fs::copy_entry(&state.ctx, scope_dir(&scope), &body.from, &body.to) {
        Ok(entry) => ok(entry_view(entry)).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/fs/raw", operation_id = "get_fs_raw", tag = "fs", params(FsPathQuery), responses((status = 200, description = "Raw file bytes as base64", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_fs_raw(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<FsPathQuery>,
) -> impl IntoResponse {
    match wf_api::fs::read_raw(&state.ctx, scope_dir(&scope), query_path(&query.path)) {
        Ok(raw) => ok(FsRawView {
            path: raw.path,
            filename: raw.filename,
            mime: raw.mime,
            size: raw.size,
            content_base64: raw.content_base64,
        })
        .into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(post, path = "/api/v1/fs/upload", operation_id = "post_fs_upload", tag = "fs", request_body = FsUploadBody, responses((status = 200, description = "File uploaded", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_fs_upload(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    axum::Json(body): axum::Json<FsUploadBody>,
) -> impl IntoResponse {
    match wf_api::fs::upload_bytes(
        &state.ctx,
        scope_dir(&scope),
        &body.path,
        &body.content_base64,
        body.overwrite,
    ) {
        Ok(entry) => ok(entry_view(entry)).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directory::DirectoryScope;

    #[test]
    fn query_path_defaults_to_empty_string() {
        assert_eq!(query_path(&None), "");
        assert_eq!(query_path(&Some("src/lib.rs".to_string())), "src/lib.rs");
    }

    #[test]
    fn check_owned_accepts_scoped_paths_and_rejects_escapes() {
        let temp = tempfile::tempdir().expect("temp workspace");
        let scope = DirectoryScope {
            directory: temp.path().to_path_buf(),
            project: temp.path().to_path_buf(),
            project_id: "project-1".to_string(),
            trusted: true,
        };

        assert!(check_owned(&Some(scope.clone()), "src/lib.rs").is_none());
        assert!(check_owned(&Some(scope.clone()), "../outside.txt").is_some());

        let outside = temp
            .path()
            .parent()
            .expect("parent directory")
            .join("outside.txt");
        assert!(check_owned(&Some(scope), &outside.to_string_lossy()).is_some());
        assert!(
            check_owned(&None, "src/lib.rs").is_none(),
            "handlers without a workspace scope own no path"
        );
    }

    #[test]
    fn view_helpers_keep_wire_field_names() {
        let entry = wf_api::fs::FsEntry {
            name: "lib.rs".to_string(),
            path: "src/lib.rs".to_string(),
            is_dir: false,
            size: 12,
            modified_ms: Some(99),
        };
        let value = serde_json::to_value(entry_view(entry)).expect("entry json");
        assert_eq!(value["name"], "lib.rs");
        assert_eq!(value["path"], "src/lib.rs");
        assert_eq!(value["size"], 12);
        assert_eq!(value["modified_ms"], 99);

        let stat = wf_api::fs::FsStat {
            path: "src/lib.rs".to_string(),
            is_dir: false,
            size: 12,
            modified_ms: Some(99),
            is_binary: Some(false),
            hash: Some("abc".to_string()),
        };
        let value = serde_json::to_value(stat_view(stat)).expect("stat json");
        assert_eq!(value["modified_ms"], 99);
        assert_eq!(value["is_binary"], false);
        assert_eq!(value["hash"], "abc");
    }
}
