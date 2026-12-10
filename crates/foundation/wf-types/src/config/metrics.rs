use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MetricCollectorConfig {
    /// Soft live-journal target, not a hard cap. Records stay queryable until
    /// flush; the collector derives hard memory ceilings from this value.
    pub buffer_size: Option<u32>,
    pub flush_interval: Option<i64>,
    pub enable_periodic_reporting: Option<bool>,
    pub reporting_interval: Option<i64>,
    /// Per-collector enable switch. Absent means enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Per-collector retention window in milliseconds. Absent means the
    /// global retention window applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retention_ms: Option<i64>,
    /// Reject series carrying label keys outside the allowlist instead of
    /// only warning. Defaults to permissive warning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strict_labels: Option<bool>,
    /// Explicit label key allowlist. Absent means every key is accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_label_keys: Option<Vec<String>>,
}

/// Anomaly detection thresholds consumed by the report generator.
///
/// `max_error_count` triggers an error-storm anomaly, `min_success_rate`
/// (0..=1) triggers a workflow-success-degradation anomaly,
/// `max_tool_error_rate` (0..=1) triggers a tool-error-rate anomaly and
/// `max_checkpoint_failures` triggers a checkpoint-failure anomaly. The
/// backup thresholds cap failures, verification failures, orphan files,
/// missing files and digest mismatches reported by the backup collector. All
/// are optional; missing values fall back to the defaults.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct AnomalyThresholdsConfig {
    pub max_error_count: Option<u64>,
    pub min_success_rate: Option<f64>,
    pub max_tool_error_rate: Option<f64>,
    pub max_checkpoint_failures: Option<u64>,
    pub max_backup_failures: Option<u64>,
    pub max_backup_verify_failures: Option<u64>,
    pub max_backup_orphan_files: Option<u64>,
    pub max_backup_missing_files: Option<u64>,
    pub max_backup_digest_mismatches: Option<u64>,
}

/// Global retention window (milliseconds) driving both the in-memory
/// `cleanup_expired` and the persisted `delete_old_persisted` pruning, so
/// memory and storage share a single retention source.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MetricsConfig {
    pub workflow_metrics: Option<MetricCollectorConfig>,
    pub node_metrics: Option<MetricCollectorConfig>,
    pub agent_metrics: Option<MetricCollectorConfig>,
    pub event_metrics: Option<MetricCollectorConfig>,
    pub tool_metrics: Option<MetricCollectorConfig>,
    pub token_metrics: Option<MetricCollectorConfig>,
    pub config_metrics: Option<MetricCollectorConfig>,
    pub error_metrics: Option<MetricCollectorConfig>,
    pub resource_metrics: Option<MetricCollectorConfig>,
    pub agent_loop_metrics: Option<MetricCollectorConfig>,
    pub subgraph_metrics: Option<MetricCollectorConfig>,
    pub template_metrics: Option<MetricCollectorConfig>,
    pub retry_budget_metrics: Option<MetricCollectorConfig>,
    pub timeout_metrics: Option<MetricCollectorConfig>,
    pub checkpoint_metrics: Option<MetricCollectorConfig>,
    pub compaction_metrics: Option<MetricCollectorConfig>,
    pub http_metrics: Option<MetricCollectorConfig>,
    pub enable_periodic_reporting: Option<bool>,
    pub reporting_interval: Option<i64>,
    pub enabled: Option<bool>,
    /// Optional HTTP address for the metrics export server, e.g.
    /// `127.0.0.1:9090`. Absent when no server should be started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_addr: Option<String>,
    /// Global retention window in milliseconds; drives both in-memory and
    /// persisted pruning (default 3600000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retention_ms: Option<i64>,
    /// Anomaly detection thresholds for the report generator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anomaly_thresholds: Option<AnomalyThresholdsConfig>,
}
