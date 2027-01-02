//! Single-writer editing lease per definition, held in process memory.
//!
//! The web editor claims a lease before entering edit mode, renews it with a
//! heartbeat and releases it on exit. Lease state is intentionally not
//! persisted: a restart simply frees every lease, which is safe because a
//! stale client re-acquires on its next poll.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde::Serialize;
use utoipa::ToSchema;

use crate::envelope::{conflict_with_details, err, ok, InvalidParams};
use crate::extract::IdPath;
use crate::router::ApiState;

/// Lease duration; comfortably longer than the client heartbeat interval so
/// one dropped beat does not free the lease.
pub(crate) const LEASE_MS: u64 = 90_000;

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Clone, Default)]
pub(crate) struct DefinitionLocks {
    leases: Arc<Mutex<HashMap<String, Lease>>>,
}

struct Lease {
    lease_id: String,
    owner_id: String,
    owner_name: String,
    expires_at: u64,
}

impl Lease {
    fn active(&self, now: u64) -> bool {
        self.expires_at > now
    }

    fn holder(&self) -> LockView {
        LockView {
            owner_id: self.owner_id.clone(),
            owner_name: self.owner_name.clone(),
            expires_at: self.expires_at,
            lease_id: None,
        }
    }

    fn grant(&self) -> LockView {
        LockView {
            owner_id: self.owner_id.clone(),
            owner_name: self.owner_name.clone(),
            expires_at: self.expires_at,
            lease_id: Some(self.lease_id.clone()),
        }
    }
}

pub(crate) enum ReleaseOutcome {
    Released(Option<LockView>),
    InvalidLease(Option<LockView>),
}

impl ReleaseOutcome {
    #[cfg(test)]
    fn is_released(&self) -> bool {
        matches!(self, Self::Released(None))
    }
}

impl DefinitionLocks {
    pub(crate) fn current(&self, kind: &str, id: &str, now: u64) -> Option<LockView> {
        let key = format!("{kind}:{id}");
        let leases = self.leases.lock().expect("lock map mutex");
        leases
            .get(&key)
            .filter(|lease| lease.active(now))
            .map(Lease::holder)
    }

    /// Claim the lease when free. Any active lease wins, including one held
    /// by the same client id, so two tabs sharing an owner cannot both edit.
    pub(crate) fn acquire(
        &self,
        kind: &str,
        id: &str,
        owner_id: &str,
        owner_name: &str,
    ) -> Result<LockView, LockView> {
        let now = now_ms();
        let key = format!("{kind}:{id}");
        let mut leases = self.leases.lock().expect("lock map mutex");
        if let Some(lease) = leases.get(&key) {
            if lease.active(now) {
                return Err(lease.holder());
            }
        }
        let lease = Lease {
            lease_id: format!("lease-{}", wf_common::generate_id()),
            owner_id: owner_id.to_string(),
            owner_name: owner_name.to_string(),
            expires_at: now + LEASE_MS,
        };
        let view = lease.grant();
        leases.insert(key, lease);
        Ok(view)
    }

    /// Extend a lease only when the presented lease id matches an active
    /// lease. A mismatched token never mutates or revives the lease.
    pub(crate) fn heartbeat(&self, kind: &str, id: &str, lease_id: &str) -> Option<LockView> {
        let now = now_ms();
        let key = format!("{kind}:{id}");
        let mut leases = self.leases.lock().expect("lock map mutex");
        let lease = leases.get_mut(&key)?;
        if !lease.active(now) {
            leases.remove(&key);
            return None;
        }
        if lease.lease_id != lease_id {
            return None;
        }
        lease.expires_at = now + LEASE_MS;
        Some(lease.grant())
    }

    /// Drop the lease only when the presented lease id matches an active
    /// lease. Returns whether the token was accepted plus the remaining
    /// holder for conflict reporting.
    pub(crate) fn release(&self, kind: &str, id: &str, lease_id: &str) -> ReleaseOutcome {
        let now = now_ms();
        let key = format!("{kind}:{id}");
        let mut leases = self.leases.lock().expect("lock map mutex");
        let Some(lease) = leases.get(&key) else {
            return ReleaseOutcome::Released(None);
        };
        if !lease.active(now) {
            leases.remove(&key);
            return ReleaseOutcome::Released(None);
        }
        if lease.lease_id != lease_id {
            return ReleaseOutcome::InvalidLease(Some(lease.holder()));
        }
        leases.remove(&key);
        ReleaseOutcome::Released(None)
    }

    /// Validate that a write presents the currently active lease token.
    pub(crate) fn verify(&self, kind: &str, id: &str, lease_id: &str) -> bool {
        let now = now_ms();
        let key = format!("{kind}:{id}");
        let leases = self.leases.lock().expect("lock map mutex");
        leases
            .get(&key)
            .is_some_and(|lease| lease.active(now) && lease.lease_id == lease_id)
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct LockView {
    pub(crate) owner_id: String,
    pub(crate) owner_name: String,
    pub(crate) expires_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) lease_id: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct AcquireLockBody {
    pub(crate) owner_id: String,
    pub(crate) owner_name: String,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct OwnerBody {
    pub(crate) lease_id: String,
}

/// Publish a lease holder transition on the shared event bus. Pushes carry
/// only the transition; holders re-read the lease over REST. Bus failures
/// never fail the REST response.
pub(crate) async fn publish_lock_event(
    ctx: &wf_api::ApiContext,
    kind: &str,
    id: &str,
    action: &str,
    owner_id: &str,
    owner_name: &str,
) {
    let mut metadata = std::collections::HashMap::new();
    metadata.insert("kind".to_string(), serde_json::json!(kind));
    metadata.insert("definition_id".to_string(), serde_json::json!(id));
    metadata.insert("action".to_string(), serde_json::json!(action));
    metadata.insert("owner_id".to_string(), serde_json::json!(owner_id));
    metadata.insert("owner_name".to_string(), serde_json::json!(owner_name));
    let event = wf_types::events::BaseEvent {
        id: wf_common::generate_id(),
        r#type: wf_types::events::EventType::DefinitionLockChanged,
        timestamp: wf_api::now(),
        workflow_id: None,
        execution_id: None,
        agent_loop_id: None,
        event_name: Some("definition.lock_changed".to_string()),
        metadata: Some(metadata),
    };
    if let Err(err) = wf_api::infra::events::dispatch(ctx, event).await {
        tracing::warn!(target: "wf_server", %kind, %id, %action, %err, "lock event dispatch failed");
    }
}

fn lock_conflict(holder: &LockView) -> Response {
    let body = conflict_with_details(
        "LOCK_CONFLICT",
        format!(
            "definition is being edited by {} ({})",
            holder.owner_name, holder.owner_id
        ),
        serde_json::json!({
            "owner_id": holder.owner_id,
            "owner_name": holder.owner_name,
            "expires_at": holder.expires_at,
        }),
    );
    (StatusCode::CONFLICT, Json(body)).into_response()
}

fn invalid_lease() -> Response {
    let body = conflict_with_details(
        "LEASE_INVALID",
        "editing lease is missing, expired, or does not match this definition",
        serde_json::json!({ "reason": "lease_invalid" }),
    );
    (StatusCode::CONFLICT, Json(body)).into_response()
}

pub(crate) async fn acquire_lock_response(
    state: &ApiState,
    kind: &str,
    id: &str,
    body: AcquireLockBody,
) -> Response {
    if body.owner_id.is_empty() {
        return err(InvalidParams::validation("owner_id must not be empty")).into_response();
    }
    match state
        .locks
        .acquire(kind, id, &body.owner_id, &body.owner_name)
    {
        Ok(view) => {
            publish_lock_event(
                &state.ctx,
                kind,
                id,
                "acquired",
                &view.owner_id,
                &view.owner_name,
            )
            .await;
            ok(view).into_response()
        }
        Err(holder) => lock_conflict(&holder),
    }
}

pub(crate) async fn heartbeat_lock_response(
    state: &ApiState,
    kind: &str,
    id: &str,
    body: OwnerBody,
) -> Response {
    match state.locks.heartbeat(kind, id, &body.lease_id) {
        Some(view) => ok(view).into_response(),
        None => invalid_lease(),
    }
}

pub(crate) async fn release_lock_response(
    state: &ApiState,
    kind: &str,
    id: &str,
    body: OwnerBody,
) -> Response {
    let before = state.locks.current(kind, id, now_ms());
    match state.locks.release(kind, id, &body.lease_id) {
        ReleaseOutcome::Released(after) => {
            if let Some(prev) = before {
                publish_lock_event(
                    &state.ctx,
                    kind,
                    id,
                    "released",
                    &prev.owner_id,
                    &prev.owner_name,
                )
                .await;
            }
            ok(after).into_response()
        }
        ReleaseOutcome::InvalidLease(holder) => {
            let details = holder
                .map(|h| {
                    serde_json::json!({
                        "owner_id": h.owner_id,
                        "owner_name": h.owner_name,
                        "expires_at": h.expires_at,
                    })
                })
                .unwrap_or_else(|| serde_json::json!({ "reason": "lease_invalid" }));
            let body = conflict_with_details(
                "LEASE_INVALID",
                "editing lease is missing, expired, or does not match this definition",
                details,
            );
            (StatusCode::CONFLICT, Json(body)).into_response()
        }
    }
}

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/workflows/{id}/lock", get(handle_get_lock))
        .route("/workflows/{id}/lock/acquire", post(handle_acquire_lock))
        .route(
            "/workflows/{id}/lock/heartbeat",
            post(handle_heartbeat_lock),
        )
        .route("/workflows/{id}/lock/release", post(handle_release_lock))
}

#[utoipa::path(
    get,
    path = "/api/v1/workflows/{id}/lock",
    tag = "workflow",
    params(IdPath),
    responses((status = 200, description = "Current lease holder, null when unlocked", body = crate::envelope::ApiEnvelope<Option<crate::api::workflow::locks::LockView>>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_get_lock(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    ok(state.locks.current("workflow", &path.id, now_ms())).into_response()
}

#[utoipa::path(
    post,
    path = "/api/v1/workflows/{id}/lock/acquire",
    tag = "workflow",
    params(IdPath),
    request_body = AcquireLockBody,
    responses((status = 200, description = "Granted lease", body = crate::envelope::ApiEnvelope<crate::api::workflow::locks::LockView>), (status = 400, description = "Missing owner id", body = crate::envelope::ErrorResponse), (status = 409, description = "Lease held by another editor", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_acquire_lock(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    Json(body): Json<AcquireLockBody>,
) -> impl IntoResponse {
    acquire_lock_response(&state, "workflow", &path.id, body).await
}

#[utoipa::path(
    post,
    path = "/api/v1/workflows/{id}/lock/heartbeat",
    tag = "workflow",
    params(IdPath),
    request_body = OwnerBody,
    responses((status = 200, description = "Active lease after renewal", body = crate::envelope::ApiEnvelope<crate::api::workflow::locks::LockView>), (status = 409, description = "Lease is no longer valid", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_heartbeat_lock(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    Json(body): Json<OwnerBody>,
) -> impl IntoResponse {
    heartbeat_lock_response(&state, "workflow", &path.id, body).await
}

#[utoipa::path(
    post,
    path = "/api/v1/workflows/{id}/lock/release",
    tag = "workflow",
    params(IdPath),
    request_body = OwnerBody,
    responses((status = 200, description = "Remaining holder, null after a successful release", body = crate::envelope::ApiEnvelope<Option<crate::api::workflow::locks::LockView>>), (status = 409, description = "Lease token does not match", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_release_lock(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    Json(body): Json<OwnerBody>,
) -> impl IntoResponse {
    release_lock_response(&state, "workflow", &path.id, body).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acquire_blocks_even_the_same_owner_until_expired() {
        let locks = DefinitionLocks::default();
        let mine = locks.acquire("workflow", "wf", "a", "Alice").expect("first");
        assert_eq!(mine.owner_id, "a");
        assert!(mine.lease_id.is_some());
        let conflict = locks
            .acquire("workflow", "wf", "a", "Alice")
            .expect_err("held");
        assert_eq!(conflict.owner_id, "a");
        assert!(conflict.lease_id.is_none());
    }

    #[test]
    fn heartbeat_and_release_require_the_lease_id() {
        let locks = DefinitionLocks::default();
        let grant = locks
            .acquire("workflow", "wf", "a", "Alice")
            .expect("lease");
        let token = grant.lease_id.expect("token");
        assert!(locks.heartbeat("workflow", "wf", "wrong").is_none());
        assert!(locks.verify("workflow", "wf", &token));
        assert!(matches!(
            locks.release("workflow", "wf", "wrong"),
            ReleaseOutcome::InvalidLease(Some(_))
        ));
        assert!(locks.release("workflow", "wf", &token).is_released());
        assert!(locks.current("workflow", "wf", now_ms()).is_none());
    }
}
