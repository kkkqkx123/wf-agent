//! Serialized shapes of one probe run.
//!
//! Field names are the wire contract: the web client and the CLI read these
//! names directly, so renames are breaking changes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Where a probe sends its request.
///
/// Exactly one arm is meaningful: `profile_id` reuses the stored connection
/// (base URL, auth, proxy, OAuth credentials), while `endpoint` describes a
/// throwaway target that is never registered or persisted.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProbeTarget {
    #[serde(default)]
    pub profile_id: Option<String>,
    /// Overrides the profile model for the interpolated `{{model}}`.
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub endpoint: Option<EndpointTarget>,
}

/// Ad-hoc endpoint for a probe that must not touch the profile registry.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct EndpointTarget {
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    /// `native` / `bearer` / `x-api-key` / `x-goog-api-key`; defaults to
    /// `bearer` because relay and self-hosted gateways dominate this path.
    #[serde(default)]
    pub auth_type: Option<String>,
    #[serde(default)]
    pub proxy: Option<String>,
}

/// The HTTP request to send, as written by the operator.
#[derive(Debug, Clone, Deserialize)]
pub struct ProbeRequestSpec {
    #[serde(default = "default_method")]
    pub method: String,
    /// Relative path joined onto the base URL, or an absolute URL.
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub stream: bool,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// Retries are opt-in: a debug tool must not hide a one-off failure.
    /// Applies to buffered runs only; a streaming run cannot replay a body
    /// once frames have been emitted and therefore ignores this field.
    #[serde(default)]
    pub retry: Option<u32>,
}

fn default_method() -> String {
    "POST".to_string()
}

impl Default for ProbeRequestSpec {
    fn default() -> Self {
        Self {
            method: default_method(),
            path: String::new(),
            headers: BTreeMap::new(),
            body: None,
            stream: false,
            timeout_ms: None,
            retry: None,
        }
    }
}

/// One probe run: target + request + assertions + variables.
#[derive(Debug, Clone, Deserialize)]
pub struct ProbeCase {
    #[serde(default)]
    pub target: ProbeTarget,
    pub request: ProbeRequestSpec,
    /// hurl-style one-line assertions; empty means observe-only.
    #[serde(default)]
    pub asserts: Vec<String>,
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
}

/// Variable matrix expanded into one run per combination.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProbeMatrix {
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub endpoints: Vec<String>,
    #[serde(default)]
    pub vars: BTreeMap<String, Vec<String>>,
}

/// Batch envelope.
#[derive(Debug, Clone, Deserialize)]
pub struct ProbeBatchRequest {
    pub case: ProbeCase,
    #[serde(default)]
    pub matrix: ProbeMatrix,
    #[serde(default)]
    pub concurrency: Option<usize>,
}

/// The request actually sent, after interpolation and credential injection.
///
/// Secret values are replaced before this leaves the process.
#[derive(Debug, Clone, Serialize)]
pub struct RequestEcho {
    pub method: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// Names whose values were masked in this echo.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub masked_headers: Vec<String>,
}

/// One raw chunk of a streamed body.
#[derive(Debug, Clone, Serialize)]
pub struct StreamEvent {
    pub seq: usize,
    /// Milliseconds since the request was sent.
    pub at_ms: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Raw HTTP response, kept as text so non-JSON providers stay observable.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ProbeResponse {
    pub status: u16,
    pub status_text: String,
    pub headers: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    pub body: String,
    pub body_bytes: usize,
    pub body_truncated: bool,
    pub elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stream_events: Vec<StreamEvent>,
    /// Set when the request never produced an HTTP response.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_error: Option<String>,
}

/// Outcome of one assertion line.
#[derive(Debug, Clone, Serialize)]
pub struct AssertOutcome {
    pub expr: String,
    pub passed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Overall verdict of one run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeVerdict {
    /// Every assertion passed.
    Passed,
    /// At least one assertion failed, or the request failed at the network level.
    Failed,
    /// No assertion was supplied; the response is reported as-is.
    Observed,
}

/// Full result of one probe run.
#[derive(Debug, Clone, Serialize)]
pub struct ProbeRunReport {
    pub verdict: ProbeVerdict,
    pub request: RequestEcho,
    pub response: ProbeResponse,
    pub asserts: Vec<AssertOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
}

/// One row of a batch run.
#[derive(Debug, Clone, Serialize)]
pub struct BatchRow {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    pub verdict: ProbeVerdict,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_asserts: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Only retained for the first failing row; see `BatchReport::note`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response: Option<ProbeResponse>,
}

/// Batch counters.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct BatchSummary {
    pub passed: usize,
    pub failed: usize,
    pub skipped: usize,
    pub total: usize,
}

/// Batch result.
#[derive(Debug, Clone, Serialize)]
pub struct BatchReport {
    pub rows: Vec<BatchRow>,
    pub summary: BatchSummary,
    /// True when the batch stopped early because the total budget ran out.
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Model-list request: a preset case with a discovery-shaped default.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ModelsRequest {
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub auth_type: Option<String>,
    #[serde(default)]
    pub proxy: Option<String>,
    /// Defaults to `models`.
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// JSON path applied to the parsed body; auto-detected when absent.
    #[serde(default)]
    pub json_path: Option<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// Model-list result, including the raw response for diagnosis.
#[derive(Debug, Clone, Serialize)]
pub struct ModelsReport {
    pub models: Vec<String>,
    /// Which extraction rule matched, for operator trust.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detected_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    pub request: RequestEcho,
    pub response: ProbeResponse,
}

/// One frame pushed over the streaming endpoint.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
pub enum ProbeFrame {
    /// Echo of the request that will be sent.
    Meta { request: RequestEcho },
    /// One raw chunk.
    Chunk {
        seq: usize,
        at_ms: u64,
        text: String,
    },
    /// Terminal frame with the verdict.
    Done {
        verdict: ProbeVerdict,
        status: u16,
        elapsed_ms: u64,
        ttft_ms: Option<u64>,
        body_bytes: usize,
        asserts: Vec<AssertOutcome>,
    },
    /// Terminal frame when no HTTP response was produced.
    Failed { error: String },
}
