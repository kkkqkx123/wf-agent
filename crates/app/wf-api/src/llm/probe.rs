//! API debug console: send a request the operator wrote, show what came
//! back, and judge it with operator-written assertions.
//!
//! The runner deliberately bypasses `LlmGateway`: the gateway resolves a
//! profile through a codec and returns a parsed `LlmResult`, which discards
//! the status line, the headers and the raw body. It also cannot express a
//! non-chat request. What a debug console needs is the opposite: an arbitrary
//! method, path and body, and the raw response.

pub mod assert;
mod batch;
mod models;
mod request;
mod response;
pub mod types;

use std::collections::BTreeMap;

use tokio::sync::mpsc::UnboundedSender;

use crate::infra::context::ApiContext;
use crate::infra::error::ApiResult;

pub use types::{
    AssertOutcome, BatchReport, BatchRow, BatchSummary, EndpointTarget, ModelsReport,
    ModelsRequest, ProbeBatchRequest, ProbeCase, ProbeFrame, ProbeMatrix, ProbeRequestSpec,
    ProbeResponse, ProbeRunReport, ProbeTarget, ProbeVerdict, RequestEcho, StreamEvent,
};

/// One run, with matrix overrides applied by the batch path.
async fn run_case(
    ctx: &ApiContext,
    case: &ProbeCase,
    model_override: Option<String>,
    endpoint_override: Option<String>,
    vars: BTreeMap<String, String>,
) -> ApiResult<ProbeRunReport> {
    let assertions = assert::parse(&case.asserts)
        .map_err(|err| crate::infra::error::ApiError::Validation(err.to_string()))?;

    let target_spec = apply_overrides(case, model_override, endpoint_override)?;
    let target = request::resolve_target(ctx, &target_spec).await?;

    let mut vars = vars;
    vars.extend(case.vars.clone());
    if let Some(model) = target.model.clone() {
        vars.insert("model".to_string(), model);
    }
    vars.insert("base_url".to_string(), target.base_url.clone());
    if let Some(api_key) = target.profile.api_key.clone() {
        vars.insert("api_key".to_string(), api_key);
    }

    let built = request::build_request(ctx, &target, &case.request, &vars).await?;
    let captured =
        response::execute(&built, case.request.stream, request::retries(&case.request)).await;
    let captured = response::mask_response(captured, &target.secrets);
    let outcomes = assert::evaluate(&assertions, &captured);

    Ok(ProbeRunReport {
        verdict: verdict_for(&outcomes, &captured),
        request: built.echo,
        response: captured,
        asserts: outcomes,
        model: target.model,
        base_url: Some(target.base_url),
    })
}

/// Apply batch overrides onto a copy of the case target.
fn apply_overrides(
    case: &ProbeCase,
    model_override: Option<String>,
    endpoint_override: Option<String>,
) -> ApiResult<ProbeTarget> {
    let mut spec = case.target.clone();
    if spec.model.is_none() {
        spec.model = model_override;
    }
    if let Some(base_url) = endpoint_override {
        if spec.profile_id.is_some() {
            return Err(crate::infra::error::ApiError::Validation(
                "an endpoint matrix needs an ad-hoc endpoint target, not a profile_id".into(),
            ));
        }
        let mut endpoint = spec.endpoint.clone().unwrap_or_default();
        endpoint.base_url = base_url;
        spec.endpoint = Some(endpoint);
    }
    Ok(spec)
}

fn verdict_for(outcomes: &[AssertOutcome], response: &ProbeResponse) -> ProbeVerdict {
    if response.network_error.is_some() {
        return ProbeVerdict::Failed;
    }
    if outcomes.is_empty() {
        return ProbeVerdict::Observed;
    }
    if assert::all_passed(outcomes) {
        ProbeVerdict::Passed
    } else {
        ProbeVerdict::Failed
    }
}

/// Run one case as written.
pub async fn run(ctx: &ApiContext, case: &ProbeCase) -> ApiResult<ProbeRunReport> {
    run_case(ctx, case, None, None, BTreeMap::new()).await
}

/// Run one case across a variable matrix.
pub async fn run_batch(ctx: &ApiContext, request: &ProbeBatchRequest) -> ApiResult<BatchReport> {
    batch::run(ctx, request).await
}

/// Fetch the model list for a target.
pub async fn list_models(ctx: &ApiContext, request: &ModelsRequest) -> ApiResult<ModelsReport> {
    models::list(ctx, request).await
}

/// Run a streaming case, forwarding raw chunks as they arrive.
///
/// The sender is unbounded so a slow consumer cannot stall the provider
/// stream; the handler that owns the channel is responsible for pacing.
pub async fn stream(
    ctx: &ApiContext,
    case: &ProbeCase,
    tx: UnboundedSender<ProbeFrame>,
) -> ApiResult<()> {
    let assertions = assert::parse(&case.asserts)
        .map_err(|err| crate::infra::error::ApiError::Validation(err.to_string()))?;
    let target = request::resolve_target(ctx, &case.target).await?;

    let mut vars = case.vars.clone();
    if let Some(model) = target.model.clone() {
        vars.insert("model".to_string(), model);
    }
    vars.insert("base_url".to_string(), target.base_url.clone());
    if let Some(api_key) = target.profile.api_key.clone() {
        vars.insert("api_key".to_string(), api_key);
    }

    let mut spec: ProbeRequestSpec = case.request.clone();
    spec.stream = true;
    let built = request::build_request(ctx, &target, &spec, &vars).await?;
    if tx
        .send(ProbeFrame::Meta {
            request: built.echo,
        })
        .is_err()
    {
        return Ok(());
    }

    let Some(request) = built.request.try_clone() else {
        let _ = tx.send(ProbeFrame::Failed {
            error: "request body cannot be replayed".to_string(),
        });
        return Ok(());
    };
    let started = std::time::Instant::now();
    let response = match built.client.execute(request).await {
        Ok(response) => response,
        Err(err) => {
            let _ = tx.send(ProbeFrame::Failed {
                error: request::mask_secrets(&err.to_string(), &target.secrets),
            });
            return Ok(());
        }
    };

    let status = response.status();
    let status_text = status.canonical_reason().unwrap_or_default().to_string();
    let headers = collect_headers(&response);
    let captured = response::read_streaming(response, started, |seq, at_ms, text| {
        let _ = tx.send(ProbeFrame::Chunk {
            seq,
            at_ms,
            text: request::mask_secrets(text, &target.secrets),
        });
    })
    .await;

    let raw = ProbeResponse {
        status: status.as_u16(),
        status_text,
        headers,
        content_type: None,
        body: captured.body,
        body_bytes: captured.body_bytes,
        body_truncated: captured.body_truncated,
        elapsed_ms: started.elapsed().as_millis() as u64,
        ttft_ms: captured.ttft_ms,
        stream_events: Vec::new(),
        network_error: captured.network_error,
    };
    let masked = response::mask_response(raw, &target.secrets);
    let outcomes = assert::evaluate(&assertions, &masked);
    let _ = tx.send(ProbeFrame::Done {
        verdict: verdict_for(&outcomes, &masked),
        status: masked.status,
        elapsed_ms: masked.elapsed_ms,
        ttft_ms: masked.ttft_ms,
        body_bytes: masked.body_bytes,
        asserts: outcomes,
    });
    Ok(())
}

fn collect_headers(response: &reqwest::Response) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (name, value) in response.headers() {
        out.insert(
            name.as_str().to_ascii_lowercase(),
            value.to_str().unwrap_or("<binary>").to_string(),
        );
    }
    out
}

/// Build an ad-hoc endpoint target, used by the CLI and the model preset.
pub fn adhoc_endpoint(base_url: impl Into<String>) -> EndpointTarget {
    EndpointTarget {
        base_url: base_url.into(),
        ..EndpointTarget::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case() -> ProbeCase {
        ProbeCase {
            target: ProbeTarget::default(),
            request: ProbeRequestSpec::default(),
            asserts: Vec::new(),
            vars: BTreeMap::new(),
        }
    }

    #[test]
    fn endpoint_override_requires_adhoc_target() {
        let mut probe = case();
        probe.target.profile_id = Some("prof-1".to_string());
        let err = apply_overrides(&probe, None, Some("http://x".to_string())).expect_err("reject");
        assert!(format!("{err}").contains("ad-hoc"));
    }

    #[test]
    fn network_failure_never_reads_as_passed() {
        let response = ProbeResponse {
            network_error: Some("connect: refused".to_string()),
            ..ProbeResponse::default()
        };
        assert_eq!(verdict_for(&[], &response), ProbeVerdict::Failed);
    }

    #[test]
    fn empty_assertions_are_observe_only() {
        let response = ProbeResponse::default();
        assert_eq!(verdict_for(&[], &response), ProbeVerdict::Observed);
    }
}
