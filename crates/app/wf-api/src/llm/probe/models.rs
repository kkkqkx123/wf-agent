//! Model-list preset.
//!
//! This is not a separate discovery subsystem: it is one probe case
//! (`GET {base}/models`) reusing the same executor, headers, proxy and raw
//! response. The only extra work is a tolerant extraction ladder, because
//! the answer "which list shape is this?" is exactly what an operator cannot
//! guess for an unknown relay.

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};

use super::assert::extract_json_path;
use super::request::{build_request, resolve_target};
use super::response::{execute, mask_response};
use super::types::{EndpointTarget, ModelsReport, ModelsRequest, ProbeRequestSpec, ProbeTarget};

/// Extraction rules tried in order when the caller names none.
const CANDIDATES: [(&str, &str); 3] = [
    ("data[*].id", "data[*].id"),
    ("models[*].name", "models[*].name"),
    ("$[*].id", "$[*].id"),
];

/// Fetch and extract the model list for a target.
pub(super) async fn list(ctx: &ApiContext, request: &ModelsRequest) -> ApiResult<ModelsReport> {
    let target = resolve_models_target(ctx, request).await?;
    let spec = ProbeRequestSpec {
        method: "GET".to_string(),
        path: request.path.clone().unwrap_or_else(|| "models".to_string()),
        headers: request.headers.clone(),
        body: None,
        stream: false,
        timeout_ms: request.timeout_ms,
        retry: None,
    };
    let vars = std::collections::BTreeMap::new();
    let built = build_request(ctx, &target, &spec, &vars).await?;
    let response = mask_response(execute(&built, false, 0).await, &target.secrets);

    let mut hint = None;
    let (models, detected_by) = match request.json_path.as_deref() {
        Some(path) if !path.trim().is_empty() => {
            match extract_json_path(&response.body, path) {
                Ok(values) if !values.is_empty() => (values, Some(path.to_string())),
                Ok(_) => {
                    hint = Some(format!("json_path '{path}' matched nothing"));
                    (Vec::new(), Some(path.to_string()))
                }
                Err(err) => {
                    hint = Some(err);
                    (Vec::new(), None)
                }
            }
        }
        _ => extract_ladder(&response.body, &mut hint),
    };

    if response.network_error.is_some() {
        hint = Some("no HTTP response; see response.network_error".to_string());
    } else if models.is_empty() && hint.is_none() {
        hint = Some(
            "no model list recognised; inspect the raw body or supply json_path".to_string(),
        );
    }

    Ok(ModelsReport {
        models: models.into_iter().map(strip_namespace).collect(),
        detected_by,
        hint,
        request: built.echo,
        response,
    })
}

fn extract_ladder(body: &str, hint: &mut Option<String>) -> (Vec<String>, Option<String>) {
    for (path, label) in CANDIDATES {
        match extract_json_path(body, path) {
            Ok(values) if !values.is_empty() => {
                return (values, Some(label.to_string()));
            }
            Ok(_) => {}
            Err(err) => {
                // A non-JSON body is a finding, not a ladder step failure.
                *hint = Some(err);
                return (Vec::new(), None);
            }
        }
    }
    (Vec::new(), None)
}

/// Vertex-style names arrive as `models/gemini-2.5-pro`; the model binding
/// users copy needs the bare id.
fn strip_namespace(name: String) -> String {
    match name.rsplit_once('/') {
        Some(("models", tail)) => tail.to_string(),
        _ => name,
    }
}

async fn resolve_models_target(
    ctx: &ApiContext,
    request: &ModelsRequest,
) -> ApiResult<super::request::ResolvedTarget> {
    if let Some(profile_id) = request.profile_id.as_deref().filter(|id| !id.trim().is_empty()) {
        let target = ProbeTarget {
            profile_id: Some(profile_id.to_string()),
            model: None,
            endpoint: None,
        };
        return resolve_target(ctx, &target).await;
    }
    let Some(base_url) = request.base_url.as_deref().filter(|url| !url.trim().is_empty()) else {
        return Err(ApiError::Validation(
            "either profile_id or base_url is required".into(),
        ));
    };
    let target = ProbeTarget {
        profile_id: None,
        model: None,
        endpoint: Some(EndpointTarget {
            base_url: base_url.to_string(),
            api_key: request.api_key.clone(),
            auth_type: request.auth_type.clone(),
            proxy: request.proxy.clone(),
        }),
    };
    resolve_target(ctx, &target).await
}
