//! Variable matrix and batch execution.
//!
//! One case is expanded into `models × endpoints × vars` variants. A 429 is
//! treated as "the endpoint wants less traffic": the whole batch drops to
//! serial for the rest of the run rather than retrying into a wall.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use futures::stream::StreamExt;

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};

use super::run_case;
use super::types::{
    BatchReport, BatchRow, BatchSummary, ProbeBatchRequest, ProbeCase, ProbeMatrix, ProbeVerdict,
};

/// Concurrent variants by default.
const DEFAULT_CONCURRENCY: usize = 4;
/// Hard cap, matching the design: a probe batch must not become a load test.
const MAX_CONCURRENCY: usize = 4;
/// Total wall-clock budget for one batch.
const BATCH_BUDGET_MS: u64 = 90_000;
/// Longest pause honoured from `Retry-After`.
const MAX_RETRY_AFTER_MS: u64 = 5_000;
/// Guard against a matrix that explodes into thousands of calls.
const MAX_VARIANTS: usize = 64;

/// One expanded run.
#[derive(Debug, Clone)]
pub(super) struct Variant {
    pub model: Option<String>,
    pub endpoint: Option<String>,
    pub vars: BTreeMap<String, String>,
}

/// Expand a case into variants.
pub(super) fn expand(case: &ProbeCase, matrix: &ProbeMatrix) -> ApiResult<Vec<Variant>> {
    let models = if matrix.models.is_empty() {
        vec![None]
    } else {
        matrix.models.iter().cloned().map(Some).collect()
    };
    let endpoints = if matrix.endpoints.is_empty() {
        vec![None]
    } else {
        matrix.endpoints.iter().cloned().map(Some).collect()
    };

    let mut var_sets = vec![BTreeMap::new()];
    for (name, values) in &matrix.vars {
        let mut next = Vec::new();
        for base in &var_sets {
            for value in values {
                let mut copy = base.clone();
                copy.insert(name.clone(), value.clone());
                next.push(copy);
            }
        }
        var_sets = next;
    }

    let mut out = Vec::new();
    for model in &models {
        for endpoint in &endpoints {
            for var_set in &var_sets {
                let mut vars = case.vars.clone();
                vars.extend(var_set.clone());
                if let Some(model) = model {
                    vars.insert("model".to_string(), model.clone());
                }
                if let Some(endpoint) = endpoint {
                    vars.insert("base_url".to_string(), endpoint.clone());
                }
                out.push(Variant {
                    model: model.clone(),
                    endpoint: endpoint.clone(),
                    vars,
                });
            }
        }
    }

    if out.len() > MAX_VARIANTS {
        return Err(ApiError::Validation(format!(
            "matrix expands to {} runs; the limit is {MAX_VARIANTS}",
            out.len()
        )));
    }
    if matrix.models.is_empty() && case_uses_model_placeholder(case) {
        return Err(ApiError::Validation(
            "the case references {{model}} but the matrix supplies no models".into(),
        ));
    }
    Ok(out)
}

fn case_uses_model_placeholder(case: &ProbeCase) -> bool {
    let spec = &case.request;
    spec.path.contains("{{model}}")
        || spec
            .body
            .as_deref()
            .is_some_and(|body| body.contains("{{model}}"))
        || spec
            .headers
            .values()
            .any(|value| value.contains("{{model}}"))
}

/// Run a batch.
pub(super) async fn run(ctx: &ApiContext, request: &ProbeBatchRequest) -> ApiResult<BatchReport> {
    let variants = expand(&request.case, &request.matrix)?;
    let concurrency = request
        .concurrency
        .unwrap_or(DEFAULT_CONCURRENCY)
        .clamp(1, MAX_CONCURRENCY);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(BATCH_BUDGET_MS);
    let gate = Arc::new(SerialGate::default());
    let total = variants.len();

    let rows: Vec<BatchRow> = futures::stream::iter(variants.into_iter().map(|variant| {
        let gate = Arc::clone(&gate);
        let case = request.case.clone();
        async move {
            if std::time::Instant::now() >= deadline {
                return skipped_row(&variant);
            }
            let _serial = gate.enter().await;
            let report = run_case(
                ctx,
                &case,
                variant.model.clone(),
                variant.endpoint.clone(),
                variant.vars.clone(),
            )
            .await;
            match report {
                Ok(report) => {
                    let status = report.response.status;
                    if status == 429 {
                        gate.trip();
                        let pause = retry_after_ms(&report).min(MAX_RETRY_AFTER_MS);
                        if pause > 0 {
                            tokio::time::sleep(std::time::Duration::from_millis(pause)).await;
                        }
                    }
                    BatchRow {
                        model: variant.model.clone(),
                        endpoint: variant.endpoint.clone(),
                        verdict: report.verdict,
                        status: Some(status),
                        ttft_ms: report.response.ttft_ms,
                        elapsed_ms: Some(report.response.elapsed_ms),
                        failed_asserts: super::assert::failed_expressions(&report.asserts),
                        error: report.response.network_error.clone(),
                        response: Some(report.response),
                    }
                }
                Err(err) => BatchRow {
                    model: variant.model.clone(),
                    endpoint: variant.endpoint.clone(),
                    verdict: ProbeVerdict::Failed,
                    status: None,
                    ttft_ms: None,
                    elapsed_ms: None,
                    failed_asserts: Vec::new(),
                    error: Some(err.to_string()),
                    response: None,
                },
            }
        }
    }))
    .buffered(concurrency)
    .collect()
    .await;

    Ok(finish(rows, total, concurrency))
}

fn skipped_row(variant: &Variant) -> BatchRow {
    BatchRow {
        model: variant.model.clone(),
        endpoint: variant.endpoint.clone(),
        verdict: ProbeVerdict::Failed,
        status: None,
        ttft_ms: None,
        elapsed_ms: None,
        failed_asserts: Vec::new(),
        error: Some("skipped: batch budget exhausted".to_string()),
        response: None,
    }
}

/// Summarise rows and drop every raw body except the first failure.
fn finish(mut rows: Vec<BatchRow>, total: usize, concurrency: usize) -> BatchReport {
    let mut kept = false;
    let mut skipped = 0usize;
    for row in rows.iter_mut() {
        if row
            .error
            .as_deref()
            .is_some_and(|text| text.starts_with("skipped"))
        {
            skipped += 1;
        }
        if kept {
            row.response = None;
            continue;
        }
        let failing = row.verdict == ProbeVerdict::Failed;
        if failing && row.response.is_some() {
            kept = true;
        } else {
            row.response = None;
        }
    }
    let passed = rows
        .iter()
        .filter(|row| row.verdict == ProbeVerdict::Passed)
        .count();
    let failed = rows
        .iter()
        .filter(|row| row.verdict == ProbeVerdict::Failed)
        .count();
    let summary = BatchSummary {
        passed,
        failed,
        skipped,
        total,
    };
    BatchReport {
        rows,
        summary,
        truncated: skipped > 0,
        note: Some(format!(
            "only the first failing row keeps its raw response; concurrency {concurrency}"
        )),
    }
}

fn retry_after_ms(report: &super::types::ProbeRunReport) -> u64 {
    report
        .response
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("retry-after"))
        .and_then(|(_, value)| value.trim().parse::<u64>().ok())
        .map(|secs| secs.saturating_mul(1000))
        .unwrap_or(0)
}

/// Serialise the batch once a 429 has been observed.
#[derive(Default)]
struct SerialGate {
    serial: AtomicBool,
    lock: tokio::sync::Mutex<()>,
}

impl SerialGate {
    async fn enter(&self) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        if self.serial.load(Ordering::Relaxed) {
            Some(self.lock.lock().await)
        } else {
            None
        }
    }

    fn trip(&self) {
        self.serial.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::probe::types::{ProbeMatrix, ProbeRequestSpec, ProbeTarget};

    fn case(path: &str) -> ProbeCase {
        ProbeCase {
            target: ProbeTarget::default(),
            request: ProbeRequestSpec {
                path: path.to_string(),
                ..ProbeRequestSpec::default()
            },
            asserts: Vec::new(),
            vars: BTreeMap::new(),
        }
    }

    #[test]
    fn matrix_multiplies_models_and_endpoints() {
        let matrix = ProbeMatrix {
            models: vec!["a".to_string(), "b".to_string()],
            endpoints: vec!["http://x".to_string()],
            vars: BTreeMap::new(),
        };
        let variants = expand(&case("chat"), &matrix).expect("expand");
        assert_eq!(variants.len(), 2);
        assert_eq!(variants[0].vars.get("model").map(String::as_str), Some("a"));
    }

    #[test]
    fn model_placeholder_without_matrix_models_is_rejected() {
        let err = expand(&case("models/{{model}}"), &ProbeMatrix::default()).expect_err("reject");
        assert!(format!("{err}").contains("{{model}}"));
    }

    #[test]
    fn oversized_matrix_is_rejected() {
        let matrix = ProbeMatrix {
            models: (0..9).map(|i| format!("m{i}")).collect(),
            endpoints: (0..9).map(|i| format!("http://e{i}")).collect(),
            vars: BTreeMap::new(),
        };
        let err = expand(&case("chat"), &matrix).expect_err("reject");
        assert!(format!("{err}").contains("limit"));
    }
}
