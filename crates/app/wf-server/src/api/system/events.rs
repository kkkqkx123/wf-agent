//! Events domain: event history, statistics, the SSE event stream and the
//! timeline / search / size / time-range extensions.

use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use utoipa::IntoParams;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use futures::StreamExt;
use serde::{Deserialize, Serialize};

use wf_api::EventSubscriptionOptions;

use crate::api::ticket::{self, StreamTicket, TicketScope};
use crate::envelope::{err, error_response, ok, ticket_invalid, InvalidParams};
use crate::extract::{ExecutionIdPath, IdPath, ListQuery};
use crate::paged::{fetch_size, ok_cursor_page, ok_page, resolve_cursor_page, resolve_page};
use crate::router::ApiState;
use crate::sse::sse_response;

/// Max concurrent SSE connections, default of 100.
const MAX_SSE_CLIENTS: usize = 100;
static SSE_CLIENTS: AtomicUsize = AtomicUsize::new(0);
/// Cumulative SSE rejections when the connection cap is hit. Exposed
/// through `/system/event-health` so slow-consumer pressure is observable
/// without adding new Prometheus series.
static SSE_REJECTED: AtomicUsize = AtomicUsize::new(0);
/// Cumulative slow-consumer disconnects when the per-connection queue
/// overflows. Incremented alongside rejections so operators can tell
/// admission pressure from consumption pressure.
static SSE_OVERFLOWED: AtomicUsize = AtomicUsize::new(0);

/// Snapshot of the SSE transport counters for health reporting.
pub(crate) fn sse_transport_stats() -> serde_json::Value {
    serde_json::json!({
        "live": SSE_CLIENTS.load(Ordering::SeqCst),
        "rejected": SSE_REJECTED.load(Ordering::SeqCst),
        "overflowed": SSE_OVERFLOWED.load(Ordering::SeqCst),
        "max": MAX_SSE_CLIENTS,
    })
}

/// Decrements the SSE client counter when the response body is dropped
/// (client disconnect or stream end).
pub(crate) struct SseClientGuard;

impl Drop for SseClientGuard {
    fn drop(&mut self) {
        SSE_CLIENTS.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route(
            "/events",
            get(handle_list_events).delete(handle_clear_events),
        )
        .route("/events/stats", get(handle_event_stats))
        .route("/events/stream", get(handle_event_stream))
        .route("/events/stream-ticket", post(handle_events_stream_ticket))
        .route("/events/search", get(handle_search_events))
        .route("/events/size", get(handle_event_size))
        .route("/events/time-range", get(handle_event_time_range))
        .route(
            "/events/timeline/{executionId}",
            get(handle_execution_timeline),
        )
        .route("/events/agent-timeline/{id}", get(handle_agent_timeline))
        .route(
            "/events/execution-timeline/{executionId}",
            get(handle_execution_timeline_view),
        )
        .route(
            "/events/execution-timeline/{executionId}/summary",
            get(handle_execution_timeline_summary),
        )
        .route(
            "/events/listener-stats/{executionId}",
            get(handle_listener_stats),
        )
        .route("/events/agent/stats", get(handle_agent_loop_statistics))
        .route("/events/agent/{agentLoopId}", get(handle_agent_events))
        .route(
            "/events/agent/{agentLoopId}/turns",
            get(handle_agent_turn_events),
        )
        .route(
            "/events/agent/{agentLoopId}/tool-executions",
            get(handle_agent_tool_execution_events),
        )
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ListEventsQuery {
    /// Page limit
    limit: Option<u64>,
    /// Opaque cursor from a previous page
    cursor: Option<String>,
    execution_id: Option<String>,
    agent_loop_id: Option<String>,
    workflow_id: Option<String>,
    /// Comma-separated event type names (for example `HOOK_TRIGGERED`)
    event_types: Option<String>,
}

#[utoipa::path(
    get,
    path = "/api/v1/events",
    tag = "system",
    params(ListEventsQuery),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<crate::paged::CursorPageView<serde_json::Value>>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_events(
    State(state): State<ApiState>,
    Query(query): Query<ListEventsQuery>,
) -> impl IntoResponse {
    let (limit, offset) = match resolve_cursor_page(query.limit, query.cursor.as_deref()) {
        Ok(page) => page,
        Err(message) => return err(InvalidParams::validation(message)).into_response(),
    };
    let event_types = match query.event_types.as_deref().map(parse_event_types) {
        Some(Ok(types)) => Some(types),
        Some(Err(message)) => return err(InvalidParams::validation(message)).into_response(),
        None => None,
    };
    // `history` truncates to `limit` from the start, so deep pages
    // over-fetch past the offset. The fetch grows with the offset instead
    // of stopping at a cap, so deep pages stay correct.
    let fetch = offset.saturating_add(limit).saturating_add(1) as usize;
    let options = wf_api::EventQueryOptions {
        execution_id: query.execution_id,
        agent_loop_id: query.agent_loop_id,
        workflow_id: query.workflow_id,
        limit: Some(fetch),
        event_types,
    };
    match wf_api::infra::events::history(&state.ctx, &options).await {
        Ok(events) => {
            let window = events
                .into_iter()
                .skip(offset as usize)
                .take(fetch_size(limit) as usize)
                .collect();
            ok_cursor_page(window, limit, offset).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ClearEventsQuery {
    force: Option<bool>,
}

#[utoipa::path(
    delete,
    path = "/api/v1/events",
    tag = "system",
    params(ClearEventsQuery),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_clear_events(
    State(state): State<ApiState>,
    Query(query): Query<ClearEventsQuery>,
) -> impl IntoResponse {
    if !query.force.unwrap_or(false) {
        return err(InvalidParams::validation(
            "clearing the event history requires ?force=true",
        ))
        .into_response();
    }
    match wf_api::infra::events::clear_event_history(&state.ctx).await {
        Ok(count) => ok(count).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/events/stats",
    tag = "system",
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_event_stats(State(state): State<ApiState>) -> impl IntoResponse {
    match wf_api::infra::events::get_event_stats(&state.ctx, &wf_api::EventQueryOptions::default())
        .await
    {
        Ok(stats) => ok(stats).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct SearchEventsQuery {
    q: String,
    execution_id: Option<String>,
    agent_loop_id: Option<String>,
    workflow_id: Option<String>,
    /// Page limit
    limit: Option<u64>,
    /// Opaque cursor from a previous page
    cursor: Option<String>,
}

#[utoipa::path(
    get,
    path = "/api/v1/events/search",
    tag = "system",
    params(SearchEventsQuery),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<crate::paged::CursorPageView<serde_json::Value>>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_search_events(
    State(state): State<ApiState>,
    Query(query): Query<SearchEventsQuery>,
) -> impl IntoResponse {
    let (limit, offset) = match resolve_cursor_page(query.limit, query.cursor.as_deref()) {
        Ok(page) => page,
        Err(message) => return err(InvalidParams::validation(message)).into_response(),
    };
    let fetch = offset.saturating_add(limit).saturating_add(1) as usize;
    let options = wf_api::EventQueryOptions {
        execution_id: query.execution_id,
        agent_loop_id: query.agent_loop_id,
        workflow_id: query.workflow_id,
        limit: Some(fetch),
        event_types: None,
    };
    match wf_api::infra::events::search_events(&state.ctx, &query.q, &options).await {
        Ok(events) => {
            let window = events
                .into_iter()
                .skip(offset as usize)
                .take(fetch_size(limit) as usize)
                .collect();
            ok_cursor_page(window, limit, offset).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/events/size",
    tag = "system",
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_event_size(State(state): State<ApiState>) -> impl IntoResponse {
    match wf_api::infra::events::event_history_size(&state.ctx).await {
        Ok(size) => ok(size).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/events/time-range",
    tag = "system",
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_event_time_range(State(state): State<ApiState>) -> impl IntoResponse {
    match wf_api::infra::events::event_time_range(&state.ctx).await {
        Ok(range) => ok(range).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/events/timeline/{executionId}",
    tag = "system",
    params(ExecutionIdPath, crate::extract::CursorQuery),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<crate::paged::CursorPageView<serde_json::Value>>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_execution_timeline(
    State(state): State<ApiState>,
    Path(path): Path<ExecutionIdPath>,
    Query(query): Query<crate::extract::CursorQuery>,
) -> impl IntoResponse {
    let (limit, offset) = match resolve_cursor_page(query.limit, query.cursor.as_deref()) {
        Ok(page) => page,
        Err(message) => return err(InvalidParams::validation(message)).into_response(),
    };
    match wf_api::infra::events::timeline(&state.ctx, &path.execution_id).await {
        Ok(events) => {
            let window = events
                .into_iter()
                .skip(offset as usize)
                .take(fetch_size(limit) as usize)
                .collect();
            ok_cursor_page(window, limit, offset).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/events/agent-timeline/{id}",
    tag = "system",
    params(IdPath, crate::extract::CursorQuery),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<crate::paged::CursorPageView<serde_json::Value>>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_agent_timeline(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    Query(query): Query<crate::extract::CursorQuery>,
) -> impl IntoResponse {
    let (limit, offset) = match resolve_cursor_page(query.limit, query.cursor.as_deref()) {
        Ok(page) => page,
        Err(message) => return err(InvalidParams::validation(message)).into_response(),
    };
    match wf_api::infra::events::agent_timeline(&state.ctx, &path.id).await {
        Ok(events) => {
            let window = events
                .into_iter()
                .skip(offset as usize)
                .take(fetch_size(limit) as usize)
                .collect();
            ok_cursor_page(window, limit, offset).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/events/execution-timeline/{executionId}",
    tag = "system",
    params(ExecutionIdPath, crate::extract::CursorQuery),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_execution_timeline_view(
    State(state): State<ApiState>,
    Path(path): Path<ExecutionIdPath>,
    Query(query): Query<crate::extract::CursorQuery>,
) -> impl IntoResponse {
    let (limit, offset) = match resolve_cursor_page(query.limit, query.cursor.as_deref()) {
        Ok(page) => page,
        Err(message) => return err(InvalidParams::validation(message)).into_response(),
    };
    match wf_api::infra::events::get_execution_timeline(&state.ctx, &path.execution_id).await {
        Ok(Some(timeline)) => ok(page_execution_timeline(timeline, limit, offset)).into_response(),
        Ok(None) => ok(serde_json::Value::Null).into_response(),
        Err(e) => error_response(e),
    }
}

/// Paged execution timeline view: lifecycle phases stay whole while the
/// flat event list pages with an explicit continuation, so no event is
/// silently dropped past a cap.
#[derive(Serialize)]
pub(crate) struct PagedExecutionTimelineView {
    execution_id: String,
    workflow_id: Option<String>,
    status: String,
    start_time: i64,
    end_time: i64,
    total_elapsed: i64,
    phases: Vec<wf_api::infra::events::ExecutionTimelinePhase>,
    events: Vec<wf_types::events::BaseEvent>,
    limit: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
    has_more: bool,
    total: usize,
}

fn page_execution_timeline(
    timeline: wf_api::infra::events::ExecutionTimeline,
    limit: u64,
    offset: u64,
) -> PagedExecutionTimelineView {
    let total = timeline.events.len();
    let window: Vec<wf_types::events::BaseEvent> = timeline
        .events
        .into_iter()
        .skip(offset as usize)
        .take(fetch_size(limit) as usize)
        .collect();
    let has_more = window.len() as u64 > limit;
    let next_cursor = has_more.then(|| crate::paged::encode_cursor(offset.saturating_add(limit)));
    let mut events = window;
    events.truncate(limit as usize);
    PagedExecutionTimelineView {
        execution_id: timeline.execution_id,
        workflow_id: timeline.workflow_id,
        status: timeline.status,
        start_time: timeline.start_time,
        end_time: timeline.end_time,
        total_elapsed: timeline.total_elapsed,
        phases: timeline.phases,
        events,
        limit,
        next_cursor,
        has_more,
        total,
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/events/execution-timeline/{executionId}/summary",
    tag = "system",
    params(ExecutionIdPath),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_execution_timeline_summary(
    State(state): State<ApiState>,
    Path(path): Path<ExecutionIdPath>,
) -> impl IntoResponse {
    // Compact counts-only digest with no event dump; retained as a single
    // object with no pagination or cap.
    match wf_api::infra::events::execution_timeline_summary(&state.ctx, &path.execution_id).await {
        Ok(summary) => ok(summary).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/events/listener-stats/{executionId}",
    tag = "system",
    params(ExecutionIdPath),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_listener_stats(
    State(state): State<ApiState>,
    Path(path): Path<ExecutionIdPath>,
) -> impl IntoResponse {
    match wf_api::infra::events::execution_listener_stats(&state.ctx, &path.execution_id).await {
        Ok(stats) => ok(stats).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/events/agent/stats",
    tag = "system",
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_agent_loop_statistics(
    State(state): State<ApiState>,
) -> impl IntoResponse {
    match wf_api::infra::events::get_agent_loop_statistics(&state.ctx).await {
        Ok(stats) => ok(stats).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Path)]
pub(crate) struct AgentLoopPath {
    agent_loop_id: String,
}

#[utoipa::path(
    get,
    path = "/api/v1/events/agent/{agentLoopId}",
    tag = "system",
    params(AgentLoopPath, ListQuery),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<crate::paged::PageView<serde_json::Value>>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_agent_events(
    State(state): State<ApiState>,
    Path(path): Path<AgentLoopPath>,
    Query(query): Query<ListQuery>,
) -> impl IntoResponse {
    match wf_api::infra::events::get_agent_events(&state.ctx, &path.agent_loop_id).await {
        Ok(events) => {
            let (limit, offset) = resolve_page(&query);
            let window = events
                .into_iter()
                .skip(offset as usize)
                .take(fetch_size(limit) as usize)
                .collect();
            ok_page(window, limit, offset).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/events/agent/{agentLoopId}/turns",
    tag = "system",
    params(AgentLoopPath, ListQuery),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<crate::paged::PageView<serde_json::Value>>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_agent_turn_events(
    State(state): State<ApiState>,
    Path(path): Path<AgentLoopPath>,
    Query(query): Query<ListQuery>,
) -> impl IntoResponse {
    match wf_api::infra::events::get_agent_turn_events(&state.ctx, &path.agent_loop_id).await {
        Ok(events) => {
            let (limit, offset) = resolve_page(&query);
            let window = events
                .into_iter()
                .skip(offset as usize)
                .take(fetch_size(limit) as usize)
                .collect();
            ok_page(window, limit, offset).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/events/agent/{agentLoopId}/tool-executions",
    tag = "system",
    params(AgentLoopPath, ListQuery),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<crate::paged::PageView<serde_json::Value>>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_agent_tool_execution_events(
    State(state): State<ApiState>,
    Path(path): Path<AgentLoopPath>,
    Query(query): Query<ListQuery>,
) -> impl IntoResponse {
    match wf_api::infra::events::get_agent_tool_execution_events(&state.ctx, &path.agent_loop_id)
        .await
    {
        Ok(events) => {
            let (limit, offset) = resolve_page(&query);
            let window = events
                .into_iter()
                .skip(offset as usize)
                .take(fetch_size(limit) as usize)
                .collect();
            ok_page(window, limit, offset).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct StreamEventsQuery {
    execution_id: Option<String>,
    agent_loop_id: Option<String>,
    workflow_id: Option<String>,
    /// Only checkpoint-domain events when true (independent subscription
    /// dimension for the checkpoint page; excludes execution noise).
    checkpoint_only: Option<bool>,
    /// Narrow checkpoint events to one file path.
    file_path: Option<String>,
    /// Only these event types (comma-separated canonical SCREAMING names);
    /// unknown names are rejected so a typo never silently matches nothing.
    event_types: Option<String>,
    /// Reference-compatible alias for `event_types` with the same semantics.
    types: Option<String>,
    /// Narrow checkpoint events to one snapshot or commit id.
    snapshot_id: Option<String>,
    /// Opaque reconnect cursor (same hex token as the websocket `cursor`);
    /// raw timestamps stay accepted for compat but are not documented.
    since: Option<String>,
    /// Single-use stream ticket; when present the stream authenticates with it
    /// instead of the API key.
    ticket: Option<String>,
}

#[utoipa::path(
    post,
    path = "/api/v1/events/stream-ticket",
    operation_id = "post_events_stream_ticket",
    tag = "system",
    responses(
        (status = 200, description = "SSE stream ticket", body = crate::envelope::ApiEnvelope<StreamTicket>),
        (status = 403, description = "Origin or marker check failed", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_events_stream_ticket(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Response {
    if !ticket::ticket_request_authorized(&headers, &state.config.cors) {
        return ticket_invalid("invalid event stream ticket request");
    }
    let issued = ticket::issue(TicketScope::Events);
    ok(StreamTicket {
        ticket: issued,
        expires_in: ticket::TICKET_TTL_SECS,
    })
    .into_response()
}

/// Parse a comma-separated canonical event type list for stream
/// filtering; unknown names are rejected so a typo never silently matches
/// nothing.
fn parse_event_types(raw: &str) -> Result<Vec<wf_types::events::EventType>, String> {
    use std::str::FromStr;
    raw.split(',')
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .map(|name| {
            wf_types::events::EventType::from_str(&name.to_ascii_uppercase())
                .map_err(|_| format!("unknown event type: {name}"))
        })
        .collect()
}

#[utoipa::path(
    get,
    path = "/api/v1/events/stream",
    tag = "system",
    description = "Volatile SSE stream: slow consumers disconnect on overflow, disconnect gaps are lost, reconnect with the opaque since cursor for a bounded replay.",
    params(StreamEventsQuery),
    responses(
        (status = 200, description = "Server-sent events stream", content_type = "text/event-stream"),
        (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_event_stream(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Query(query): Query<StreamEventsQuery>,
) -> Response {
    // A ticket (when present) is the credential: consume it and require an
    // allowed origin. Otherwise the global API-key middleware already ran.
    if let Some(presented) = query.ticket.as_deref() {
        let origin = headers
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok());
        // Same-origin EventSource requests may omit the Origin header, so a
        // missing origin is treated as same-origin here; a present origin is
        // still checked against the CORS policy.
        let origin_ok = origin
            .map(|value| crate::middleware::origin_allowed(Some(value), &state.config.cors))
            .unwrap_or(true);
        if !origin_ok || !ticket::consume(presented, &TicketScope::Events) {
            return ticket_invalid("invalid event stream ticket");
        }
    }
    if SSE_CLIENTS.fetch_add(1, Ordering::SeqCst) >= MAX_SSE_CLIENTS {
        SSE_CLIENTS.fetch_sub(1, Ordering::SeqCst);
        SSE_REJECTED.fetch_add(1, Ordering::SeqCst);
        tracing::warn!(target: "wf_server", "SSE connection rejected: max connections ({MAX_SSE_CLIENTS}) reached");
        return crate::envelope::service_unavailable("Too many SSE connections");
    }
    // The guard is moved into the response stream below, so the admission
    // counter follows the connection lifetime instead of the handler future.
    // Client disconnect drops both the stream and the subscription.
    // The stream is volatile by contract: a slow consumer overflows and
    // the connection is dropped, and events during disconnection are
    // missed. Reconnect with the opaque `since` cursor to replay the
    // bounded retained window.
    let guard = SseClientGuard;

    let execution_id = query.execution_id.clone();
    let type_filter = query.event_types.as_deref().or(query.types.as_deref());
    let event_types = match type_filter.map(parse_event_types) {
        Some(Ok(types)) => Some(types),
        Some(Err(message)) => return err(InvalidParams::validation(message)).into_response(),
        None => None,
    };
    let options = EventSubscriptionOptions {
        execution_id: query.execution_id.clone(),
        agent_loop_id: query.agent_loop_id.clone(),
        workflow_id: query.workflow_id.clone(),
        event_types: event_types.clone(),
        checkpoint_only: query.checkpoint_only.unwrap_or(false),
        file_path: query.file_path.clone(),
        snapshot_id: query.snapshot_id.clone(),
    };
    let replay_query = wf_api::EventQueryOptions {
        execution_id: query.execution_id,
        agent_loop_id: query.agent_loop_id,
        workflow_id: query.workflow_id,
        event_types,
        limit: Some(500),
    };
    let since = query.since.as_deref().and_then(crate::ws::decode_sse_since);
    let ctx = state.ctx.clone();
    // Bounded replay of the retained window for reconnects.
    let backlog: Vec<wf_types::events::BaseEvent> =
        match wf_api::infra::events::history(&ctx, &replay_query).await {
            Ok(mut events) => {
                events.sort_by_key(|e| e.timestamp);
                events
                    .into_iter()
                    .filter(|e| since.map(|after| e.timestamp > after).unwrap_or(false))
                    .take(200)
                    .collect()
            }
            Err(_) => Vec::new(),
        };
    let sub = wf_api::infra::events::subscribe(&state.ctx, options);
    // Per-connection bounded queue: a slow consumer that falls 256 events
    // behind is disconnected and counted, keeping one stuck connection
    // from growing memory without bound. Reconnect with the opaque `since`
    // cursor to replay the bounded retained window.
    let (mut overflow_tx, overflow_rx) =
        futures::channel::mpsc::channel::<wf_types::events::BaseEvent>(256);
    tokio::spawn(async move {
        let mut sub = sub;
        while let Some(event) = sub.next().await {
            if overflow_tx.try_send(event).is_err() {
                SSE_OVERFLOWED.fetch_add(1, Ordering::SeqCst);
                break;
            }
        }
    });
    let sub = overflow_rx;
    // Initial handshake plus the bounded reconnect backlog. The handshake
    // type matches the reference `server.connected` event.
    let connected = futures::stream::once(async move {
        let payload = serde_json::json!({
            "type": "server.connected",
            "data": { "executionId": execution_id }
        });
        let frame = format!("data: {payload}\n\n");
        Ok::<_, Infallible>(axum::body::Bytes::from(frame))
    });
    let backlog_stream = futures::stream::iter(backlog.into_iter().map(|event| {
        let payload = serde_json::to_string(&event).unwrap_or_else(|_| "{}".to_string());
        let frame = format!("data: {payload}\n\n");
        Ok::<_, Infallible>(axum::body::Bytes::from(frame))
    }));
    let events = futures::stream::unfold(sub, |mut sub| async move {
        match sub.next().await {
            Some(event) => {
                let payload = serde_json::to_string(&event).unwrap_or_else(|_| "{}".to_string());
                let frame = format!("data: {payload}\n\n");
                Some((Ok::<_, Infallible>(axum::body::Bytes::from(frame)), sub))
            }
            None => None,
        }
    });
    // Comment-frame keepalive every 30s.
    let keepalive = futures::stream::unfold(
        tokio::time::interval(Duration::from_secs(30)),
        |mut interval| async move {
            interval.tick().await;
            Some((
                Ok::<_, Infallible>(axum::body::Bytes::from_static(b":keepalive\n\n")),
                interval,
            ))
        },
    );
    let stream = Box::pin(futures::stream::select(
        connected.chain(backlog_stream).chain(events),
        keepalive,
    ));
    // Keep the admission guard in the stream state: it is released when the
    // client disconnects, the stream ends, or the response is dropped.
    let guarded = futures::stream::unfold((stream, guard), |(mut stream, guard)| async move {
        stream.next().await.map(|item| (item, (stream, guard)))
    });
    sse_response(guarded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::events::EventType;

    #[test]
    fn stream_event_types_accept_canonical_names_case_insensitively() {
        let parsed = parse_event_types("WORKFLOW_EXECUTION_COMPLETED, git_changed").unwrap();
        assert_eq!(
            parsed,
            vec![EventType::WorkflowExecutionCompleted, EventType::GitChanged,]
        );
        assert!(parse_event_types(" , ").unwrap().is_empty());
    }

    #[test]
    fn stream_event_types_reject_unknown_names() {
        assert!(parse_event_types("NOPE_NOT_A_TYPE").is_err());
        assert!(parse_event_types("WORKFLOW_EXECUTION_COMPLETED, BOGUS").is_err());
    }

    use axum::body::Body as AxBody;
    use axum::http::Request;
    use axum::response::Response;
    use futures::StreamExt;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use tower::ServiceExt;
    use wf_api::ApiContext;

    use super::MAX_SSE_CLIENTS;

    /// Give each locked test a clean process-wide state. Both the SSE
    /// admission counter and the shutdown drain flag reject new streams, and
    /// either can leak from an unrelated test.
    fn reset_process_test_state() {
        super::SSE_CLIENTS.store(0, Ordering::SeqCst);
        crate::api::system::server::reset_server_stopping_for_test();
    }

    fn make_ctx() -> Arc<ApiContext> {
        Arc::new(ApiContext::new(
            wf_storage::context::StorageContext::new_memory(),
            Arc::new(wf_resource::registry::ResourceRegistries::new()),
        ))
    }

    async fn get(ctx: Arc<ApiContext>, uri: &str) -> Response {
        crate::router::api_router(ctx)
            .oneshot(Request::builder().uri(uri).body(AxBody::empty()).unwrap())
            .await
            .unwrap()
    }

    async fn json_body(response: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn require_stream_ok(response: Response) -> Response {
        let status = response.status();
        if status != axum::http::StatusCode::OK {
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            panic!(
                "unexpected stream response {status}: {}",
                String::from_utf8_lossy(&bytes)
            );
        }
        response
    }

    #[tokio::test]
    async fn events_endpoints_work() {
        let ctx = make_ctx();
        wf_api::infra::events::dispatch(
            &ctx,
            wf_types::events::BaseEvent {
                id: wf_common::generate_id(),
                r#type: wf_types::events::EventType::Heartbeat,
                timestamp: 1,
                workflow_id: None,
                execution_id: Some("exec-events".into()),
                agent_loop_id: None,

                event_name: None,
                metadata: None,
            },
        )
        .await
        .unwrap();

        let events = get(ctx.clone(), "/api/v1/events").await;
        assert_eq!(events.status(), axum::http::StatusCode::OK);
        let body = json_body(events).await;
        assert_eq!(body["data"]["items"].as_array().unwrap().len(), 1);
        assert_eq!(body["data"]["has_more"], false);

        let stats = get(ctx.clone(), "/api/v1/events/stats").await;
        assert_eq!(stats.status(), axum::http::StatusCode::OK);

        for uri in [
            "/api/v1/events/size",
            "/api/v1/events/time-range",
            "/api/v1/events/search?q=heartbeat",
            "/api/v1/events/timeline/exec-events",
            "/api/v1/events/agent-timeline/loop-1",
            "/api/v1/events/execution-timeline/exec-events",
            "/api/v1/events/execution-timeline/exec-events/summary",
            "/api/v1/events/listener-stats/exec-events",
            "/api/v1/events/agent/stats",
            "/api/v1/events/agent/loop-1",
            "/api/v1/events/agent/loop-1/turns",
            "/api/v1/events/agent/loop-1/tool-executions",
        ] {
            let response = get(ctx.clone(), uri).await;
            assert_eq!(response.status(), axum::http::StatusCode::OK, "uri: {uri}");
        }
    }

    #[tokio::test]
    async fn clear_events_requires_force() {
        let ctx = make_ctx();
        let without_force = crate::router::api_router(ctx.clone())
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/v1/events")
                    .body(AxBody::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(without_force.status(), axum::http::StatusCode::BAD_REQUEST);

        let with_force = crate::router::api_router(ctx.clone())
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/v1/events?force=true")
                    .body(AxBody::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(with_force.status(), axum::http::StatusCode::OK);
        let body = json_body(with_force).await;
        assert_eq!(body["success"], true);
    }

    #[tokio::test]
    async fn event_stream_emits_sse_frames() {
        let _lock = crate::PROCESS_STATE_TEST_LOCK.lock().await;
        reset_process_test_state();
        let ctx = make_ctx();

        let client = tokio::spawn({
            let ctx = ctx.clone();
            async move {
                let response = require_stream_ok(get(ctx, "/api/v1/events/stream").await).await;
                assert_eq!(
                    response.headers().get("content-type").unwrap(),
                    "text/event-stream"
                );
                let mut stream = response.into_body().into_data_stream();
                let mut frames: Vec<String> = Vec::new();
                for _ in 0..8 {
                    match tokio::time::timeout(std::time::Duration::from_millis(500), stream.next())
                        .await
                    {
                        Ok(Some(Ok(bytes))) => {
                            frames.push(String::from_utf8(bytes.to_vec()).unwrap())
                        }
                        _ => break,
                    }
                }
                frames
            }
        });

        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        wf_api::infra::events::dispatch(
            &ctx,
            wf_types::events::BaseEvent {
                id: wf_common::generate_id(),
                r#type: wf_types::events::EventType::NodeStarted,
                timestamp: 1,
                workflow_id: None,
                execution_id: Some("exec-stream".into()),
                agent_loop_id: None,

                event_name: None,
                metadata: None,
            },
        )
        .await
        .unwrap();

        let frames = client.await.unwrap();
        assert!(
            frames
                .iter()
                .any(|f| f.contains("\"type\":\"server.connected\"")),
            "expected connected frame, got: {frames:?}"
        );
        assert!(
            frames.iter().any(|f| f.contains("NODE_STARTED")),
            "expected event frame, got: {frames:?}"
        );
    }

    #[tokio::test]
    async fn sse_stream_holds_the_admission_guard_until_response_drops() {
        let _lock = crate::PROCESS_STATE_TEST_LOCK.lock().await;
        reset_process_test_state();
        let ctx = make_ctx();
        let before = super::SSE_CLIENTS.load(Ordering::SeqCst);

        let response = require_stream_ok(get(ctx, "/api/v1/events/stream").await).await;
        assert_eq!(super::SSE_CLIENTS.load(Ordering::SeqCst), before + 1);

        drop(response);
        assert_eq!(super::SSE_CLIENTS.load(Ordering::SeqCst), before);
    }

    #[tokio::test]
    async fn event_stream_rejects_when_limit_reached() {
        let _lock = crate::PROCESS_STATE_TEST_LOCK.lock().await;
        reset_process_test_state();
        let ctx = make_ctx();
        // Saturate the client counter (with margin so concurrent tests
        // releasing their connections cannot drop it below the limit).
        super::SSE_CLIENTS.store(MAX_SSE_CLIENTS + 16, Ordering::SeqCst);
        let rejected = get(ctx, "/api/v1/events/stream").await;
        assert_eq!(
            rejected.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
        super::SSE_CLIENTS.store(0, Ordering::SeqCst);
    }

    #[tokio::test]
    async fn sse_guard_decrements_on_drop() {
        let _lock = crate::PROCESS_STATE_TEST_LOCK.lock().await;
        reset_process_test_state();
        let before = super::SSE_CLIENTS.load(Ordering::SeqCst);
        super::SSE_CLIENTS.fetch_add(1, Ordering::SeqCst);
        {
            let _guard = super::SseClientGuard;
            assert_eq!(super::SSE_CLIENTS.load(Ordering::SeqCst), before + 1);
        }
        assert_eq!(super::SSE_CLIENTS.load(Ordering::SeqCst), before);
    }
}
