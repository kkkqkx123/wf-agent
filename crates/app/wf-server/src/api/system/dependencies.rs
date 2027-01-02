//! Dependency impact surface: reverse index over shared resources,
//! update impact reports and the stale (Expired lifecycle) set. Thin
//! transport adapters over `wf-api::infra::dependency` and the
//! `ApiContext` stale markers.

use axum::extract::{Query, State};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::envelope::{error_response, ok};
use crate::router::ApiState;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/dependencies/dependents", get(handle_dependents))
        .route("/dependencies/impact", get(handle_impact))
        .route("/dependencies/audit", get(handle_audit))
        .route("/system/stale", get(handle_stale))
}

/// Per-dependent revalidation result of a definition write or promotion.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct DependentImpactDoc {
    pub(crate) dependent_kind: String,
    pub(crate) workflow_id: String,
    pub(crate) workflow_name: String,
    pub(crate) node_id: String,
    pub(crate) field: String,
    pub(crate) level: String,
    pub(crate) errors: Vec<String>,
    pub(crate) warnings: Vec<String>,
}

/// One dependent reference location.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct DependentEntryDoc {
    pub(crate) dependent_kind: String,
    pub(crate) workflow_id: String,
    pub(crate) workflow_name: String,
    pub(crate) node_id: String,
    pub(crate) field: String,
}

impl From<wf_api::DependentEntry> for DependentEntryDoc {
    fn from(entry: wf_api::DependentEntry) -> Self {
        Self {
            dependent_kind: entry.dependent_kind,
            workflow_id: entry.workflow_id,
            workflow_name: entry.workflow_name,
            node_id: entry.node_id,
            field: entry.field,
        }
    }
}

/// Impact report returned when a definition is saved or a draft is promoted.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct PromoteReportDoc {
    pub(crate) resource_kind: String,
    pub(crate) resource_id: String,
    pub(crate) dependents: Vec<DependentImpactDoc>,
    pub(crate) error_count: usize,
    pub(crate) warning_count: usize,
    pub(crate) pass_count: usize,
}

impl From<wf_api::infra::dependency::UpdateImpactReport> for PromoteReportDoc {
    fn from(report: wf_api::infra::dependency::UpdateImpactReport) -> Self {
        Self {
            resource_kind: report.resource_kind.as_str().to_string(),
            resource_id: report.resource_id,
            dependents: report
                .dependents
                .into_iter()
                .map(|d| DependentImpactDoc {
                    dependent_kind: d.dependent_kind,
                    workflow_id: d.workflow_id,
                    workflow_name: d.workflow_name,
                    node_id: d.node_id,
                    field: d.field,
                    level: match d.level {
                        wf_api::infra::dependency::ImpactLevel::Pass => "pass",
                        wf_api::infra::dependency::ImpactLevel::Warning => "warning",
                        wf_api::infra::dependency::ImpactLevel::Error => "error",
                    }
                    .to_string(),
                    errors: d.errors,
                    warnings: d.warnings,
                })
                .collect(),
            error_count: report.error_count,
            warning_count: report.warning_count,
            pass_count: report.pass_count,
        }
    }
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct DependencyQuery {
    kind: String,
    id: String,
}

fn parse_kind(raw: &str) -> Option<wf_api::DependencyKind> {
    match raw.to_ascii_lowercase().as_str() {
        "tool" | "tools" => Some(wf_api::DependencyKind::Tool),
        "script" | "scripts" => Some(wf_api::DependencyKind::Script),
        "profile" | "profiles" => Some(wf_api::DependencyKind::Profile),
        "subworkflow" | "sub_workflow" | "sub-workflow" | "subworkflows" => {
            Some(wf_api::DependencyKind::SubWorkflow)
        }
        "trigger" | "triggers" => Some(wf_api::DependencyKind::Trigger),
        "node" | "nodes" => Some(wf_api::DependencyKind::Node),
        _ => None,
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/dependencies/dependents",
    tag = "system",
    params(DependencyQuery),
    responses((status = 200, description = "Dependent reference locations", body = crate::envelope::ApiEnvelope<Vec<DependentEntryDoc>>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_dependents(
    State(state): State<ApiState>,
    Query(query): Query<DependencyQuery>,
) -> impl IntoResponse {
    let Some(kind) = parse_kind(&query.kind) else {
        return error_response(wf_api::ApiError::Validation(format!(
            "unknown dependency kind '{}': expected tool|script|profile|sub_workflow|trigger|node",
            query.kind
        )));
    };
    match wf_api::find_dependents(&state.ctx, kind, &query.id).await {
        Ok(dependents) => ok(dependents
            .into_iter()
            .map(DependentEntryDoc::from)
            .collect::<Vec<_>>())
        .into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/dependencies/impact",
    tag = "system",
    params(DependencyQuery),
    responses((status = 200, description = "Update impact report", body = crate::envelope::ApiEnvelope<PromoteReportDoc>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_impact(
    State(state): State<ApiState>,
    Query(query): Query<DependencyQuery>,
) -> impl IntoResponse {
    let Some(kind) = parse_kind(&query.kind) else {
        return error_response(wf_api::ApiError::Validation(format!(
            "unknown dependency kind '{}': expected tool|script|profile|sub_workflow|trigger|node",
            query.kind
        )));
    };
    match wf_api::check_update_impact(&state.ctx, kind, &query.id).await {
        Ok(report) => ok(PromoteReportDoc::from(report)).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/dependencies/audit",
    tag = "system",
    responses((status = 200, description = "Workflow audit findings", body = crate::envelope::ApiEnvelope<Vec<DependentImpactDoc>>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_audit(State(state): State<ApiState>) -> impl IntoResponse {
    match wf_api::audit_all_workflows(&state.ctx).await {
        Ok(items) => ok(items
            .into_iter()
            .map(|d| DependentImpactDoc {
                dependent_kind: d.dependent_kind,
                workflow_id: d.workflow_id,
                workflow_name: d.workflow_name,
                node_id: d.node_id,
                field: d.field,
                level: match d.level {
                    wf_api::infra::dependency::ImpactLevel::Pass => "pass",
                    wf_api::infra::dependency::ImpactLevel::Warning => "warning",
                    wf_api::infra::dependency::ImpactLevel::Error => "error",
                }
                .to_string(),
                errors: d.errors,
                warnings: d.warnings,
            })
            .collect::<Vec<_>>())
        .into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/system/stale",
    tag = "system",
    responses((status = 200, description = "Stale workflow ids", body = crate::envelope::ApiEnvelope<Vec<String>>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_stale(State(state): State<ApiState>) -> impl IntoResponse {
    ok(state.ctx.list_stale()).into_response()
}

#[cfg(test)]
mod tests {
    use axum::body::Body as AxBody;
    use axum::http::{Request, StatusCode};
    use std::sync::Arc;
    use tower::ServiceExt;
    use wf_api::ApiContext;

    fn make_ctx() -> Arc<ApiContext> {
        Arc::new(ApiContext::new(
            wf_storage::context::StorageContext::new_memory(),
            Arc::new(wf_resource::registry::ResourceRegistries::new()),
        ))
    }

    async fn get(ctx: Arc<ApiContext>, uri: &str) -> StatusCode {
        crate::router::api_router(ctx)
            .oneshot(Request::builder().uri(uri).body(AxBody::empty()).unwrap())
            .await
            .unwrap()
            .status()
    }

    #[tokio::test]
    async fn dependency_endpoints_answer_on_empty_state() {
        let ctx = make_ctx();
        for uri in [
            "/api/v1/dependencies/dependents?kind=tool&id=t-1",
            "/api/v1/dependencies/impact?kind=profile&id=p-1",
            "/api/v1/dependencies/audit",
            "/api/v1/system/stale",
        ] {
            assert_eq!(get(ctx.clone(), uri).await, StatusCode::OK, "uri: {uri}");
        }
        assert_eq!(
            get(ctx, "/api/v1/dependencies/impact?kind=bogus&id=x").await,
            StatusCode::BAD_REQUEST
        );
    }
}
