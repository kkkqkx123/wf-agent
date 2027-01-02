//! Write guard shared by definition mutation handlers: every update, delete,
//! promote, rollback, publish, or draft write must present an active editing
//! lease, and formal replacement/deletion must also match the current
//! revision.

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;

use wf_api::ApiError;

use crate::envelope::{conflict_with_details, err, ErrorResponse, InvalidParams};
use crate::router::ApiState;

pub(crate) const LEASE_HEADER: &str = "x-wf-edit-lease";
pub(crate) const IF_MATCH_HEADER: &str = "if-match";

fn parse_revision(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(trimmed);
    unquoted.parse::<u64>().ok()
}

pub(crate) fn require_lease(
    state: &ApiState,
    headers: &HeaderMap,
    kind: &str,
    id: &str,
) -> Result<String, Response> {
    let Some(lease) = headers
        .get(LEASE_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse::new(
                "LEASE_REQUIRED",
                "missing X-WF-Edit-Lease header; acquire an editing lease before writing",
            )),
        )
            .into_response());
    };
    if !state.locks.verify(kind, id, lease) {
        return Err((
            StatusCode::CONFLICT,
            Json(conflict_with_details(
                "LEASE_INVALID",
                "editing lease is missing, expired, or does not match this definition",
                serde_json::json!({ "reason": "lease_invalid" }),
            )),
        )
            .into_response());
    }
    Ok(lease.to_string())
}

pub(crate) fn parse_if_match(headers: &HeaderMap) -> Result<u64, Response> {
    let Some(raw) = headers
        .get(IF_MATCH_HEADER)
        .and_then(|value| value.to_str().ok())
    else {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse::new(
                "REVISION_REQUIRED",
                "missing If-Match header; send the revision the edit was based on",
            )),
        )
            .into_response());
    };
    parse_revision(raw).ok_or_else(|| {
        err(InvalidParams::validation(
            "If-Match must be a numeric definition revision (optionally quoted)",
        ))
        .into_response()
    })
}

async fn current_revision(state: &ApiState, kind: &str, id: &str) -> Result<u64, ApiError> {
    match kind {
        "workflow" => match wf_api::workflow::get_workflow(&state.ctx, id).await {
            Ok(workflow) => Ok(workflow.revision),
            Err(ApiError::NotFound { .. }) => Ok(0),
            Err(err) => Err(err),
        },
        "agent" => match wf_api::template::template_library::get_agent_template(&state.ctx, id) {
            Ok(template) => Ok(template.definition.revision),
            Err(ApiError::NotFound { .. }) => Ok(0),
            Err(err) => Err(err),
        },
        "node" => match wf_api::template::node_template::get_node_template(&state.ctx.storage, id).await {
            Ok(template) => Ok(template.revision),
            Err(ApiError::NotFound { .. }) => Ok(0),
            Err(err) => Err(err),
        },
        "trigger" => match wf_api::trigger::template::get(&state.ctx, id).await {
            Ok(template) => Ok(template.revision),
            Err(ApiError::NotFound { .. }) => Ok(0),
            Err(err) => Err(err),
        },
        other => Err(ApiError::Validation(format!(
            "unsupported definition kind: {other}"
        ))),
    }
}

pub(crate) async fn revision_of(state: &ApiState, kind: &str, id: &str) -> Result<u64, Response> {
    current_revision(state, kind, id)
        .await
        .map_err(|error| crate::envelope::error_response(error))
}

/// Validate both the editing lease and an `If-Match` revision for a formal
/// definition write.
pub(crate) async fn require_write_guard(
    state: &ApiState,
    headers: &HeaderMap,
    kind: &str,
    id: &str,
) -> Result<(String, u64), Response> {
    let lease = require_lease(state, headers, kind, id)?;
    let expected = parse_if_match(headers)?;
    let current = revision_of(state, kind, id).await?;
    if expected != current {
        return Err(revision_conflict(current, expected));
    }
    Ok((lease, expected))
}

pub(crate) fn revision_conflict(current: u64, expected: u64) -> Response {
    (
        StatusCode::CONFLICT,
        Json(conflict_with_details(
            "REVISION_CONFLICT",
            format!(
                "definition was modified since it was read (expected revision {expected}, current revision {current})"
            ),
            serde_json::json!({
                "current_revision": current,
                "expected_revision": expected,
            }),
        )),
    )
        .into_response()
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_numeric_and_quoted_revisions() {
        assert_eq!(parse_revision("7"), Some(7));
        assert_eq!(parse_revision("\"7\""), Some(7));
        assert_eq!(parse_revision("W/\"7\""), None);
        assert_eq!(parse_revision("abc"), None);
    }
}
