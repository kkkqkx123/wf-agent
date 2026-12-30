//! Statistics aggregation and export over the metrics registry.
//!
//! Pure service-layer wrappers around `wf-metrics` domain stats and report
//! capabilities (top-N, JSON/Prometheus export, report subscriptions and
//! report options), kept out of the HTTP layer so any transport
//! (server/CLI) can consume them.

use serde::Serialize;
use serde_json::Value;

use wf_metrics::collectors::tool::ToolUsageStats;
use wf_metrics::collectors::{
    AgentUsageStats, CheckpointUsageStats, ConfigStats, ErrorStats, EventStats, HttpUsageStats,
    NodeUsageStats, TemplateUsageStats, TimeoutStats, WorkflowUsageStats,
};
use wf_metrics::formatter::{format_registry_json, format_registry_prometheus};
use wf_metrics::{MetricReport, MetricsRegistry, ReportCallback, ReportOptions};

use crate::{ApiContext, ApiError, ApiResult};

/// Aggregate workflow usage statistics from the registry.
pub fn workflow_stats(registry: &MetricsRegistry) -> WorkflowUsageStats {
    registry.workflow().usage_stats()
}

/// Aggregate node usage statistics from the registry.
pub fn node_stats(registry: &MetricsRegistry) -> NodeUsageStats {
    registry.node().usage_stats()
}

/// Aggregate agent usage statistics from the registry.
pub fn agent_stats(registry: &MetricsRegistry) -> AgentUsageStats {
    registry.agent().usage_stats()
}

/// Aggregate tool call statistics from the registry.
pub fn tool_stats(registry: &MetricsRegistry) -> ToolUsageStats {
    registry.tool().usage_stats()
}

/// Aggregate error statistics from the registry.
pub fn error_stats(registry: &MetricsRegistry) -> ErrorStats {
    registry.error().stats()
}

/// Aggregate event statistics by event type.
pub fn event_stats(registry: &MetricsRegistry) -> EventStats {
    registry.event().stats()
}

/// Aggregate timeout registration/expiration statistics.
pub fn timeout_stats(registry: &MetricsRegistry) -> TimeoutStats {
    registry.timeout().stats()
}

/// Aggregate checkpoint creation/cleanup/load statistics.
pub fn checkpoint_stats(registry: &MetricsRegistry) -> CheckpointUsageStats {
    registry.checkpoint().usage_stats()
}

/// Aggregate template rendering statistics.
pub fn template_stats(registry: &MetricsRegistry) -> TemplateUsageStats {
    registry.template().usage_stats()
}

/// Aggregate configuration access/load statistics.
pub fn config_stats(registry: &MetricsRegistry) -> ConfigStats {
    registry.config().stats()
}

/// Aggregate HTTP request statistics.
pub fn http_stats(registry: &MetricsRegistry) -> HttpUsageStats {
    registry.http().usage_stats()
}

/// History-aware workflow statistics that merge persisted storage.
///
/// Use when HTTP server is absent and CLI queries local storage.
pub async fn workflow_stats_with_history(registry: &MetricsRegistry) -> WorkflowUsageStats {
    registry.workflow().usage_stats_with_history().await
}

/// History-aware node statistics.
pub async fn node_stats_with_history(registry: &MetricsRegistry) -> NodeUsageStats {
    registry.node().usage_stats_with_history().await
}

/// History-aware agent statistics.
pub async fn agent_stats_with_history(registry: &MetricsRegistry) -> AgentUsageStats {
    registry.agent().usage_stats_with_history().await
}

/// History-aware tool statistics.
pub async fn tool_stats_with_history(registry: &MetricsRegistry) -> ToolUsageStats {
    registry.tool().usage_stats_with_history().await
}

/// History-aware error statistics.
pub async fn error_stats_with_history(registry: &MetricsRegistry) -> ErrorStats {
    registry.error().stats_with_history().await
}

/// History-aware event statistics.
pub async fn event_stats_with_history(registry: &MetricsRegistry) -> EventStats {
    registry.event().stats_with_history().await
}

/// Top workflows by execution count (needs the known workflow ids so the
/// collector can be queried per workflow). Sorted descending, truncated to
/// `limit`. Workflows without recorded executions are omitted.
pub fn top_workflows(
    registry: &MetricsRegistry,
    workflow_ids: &[String],
    limit: usize,
) -> Vec<(String, WorkflowUsageStats)> {
    rank_by_total(
        workflow_ids
            .iter()
            .map(|id| (id.clone(), registry.workflow().usage_stats_for(id)))
            .filter(|(_, stats)| stats.total > 0),
        limit,
    )
}

/// Performance profile of one node type served by the top-node-types
/// endpoint.
#[derive(Debug, Clone, Serialize)]
pub struct NodeTypePerformance {
    pub node_type: String,
    /// Completed executions recorded for this node type (failures included,
    /// they also observe a duration).
    pub calls: u64,
    pub avg_ms: f64,
    pub p95_ms: f64,
    /// Fraction of all recorded node executions attributed to this type,
    /// computed against the total across every type before truncation.
    pub share: f64,
}

/// Top node types by recorded call count with their duration profile.
/// Sorted by call count descending (ties broken by type name), truncated
/// to `limit`.
pub fn top_node_types(registry: &MetricsRegistry, limit: usize) -> Vec<NodeTypePerformance> {
    let mut stats = registry.node().node_type_performance();
    let total_calls: u64 = stats.iter().map(|s| s.calls).sum();
    stats.sort_by(|a, b| {
        b.calls
            .cmp(&a.calls)
            .then_with(|| a.node_type.cmp(&b.node_type))
    });
    stats.truncate(limit);
    stats
        .into_iter()
        .map(|s| NodeTypePerformance {
            share: if total_calls > 0 {
                s.calls as f64 / total_calls as f64
            } else {
                0.0
            },
            node_type: s.node_type,
            calls: s.calls,
            avg_ms: s.avg_duration_ms,
            p95_ms: s.p95_duration_ms,
        })
        .collect()
}

/// Per-profile agent usage statistics, sorted by execution count descending
/// and truncated to `limit`. Profiles without recorded executions are omitted.
pub fn agent_stats_by_profile(
    registry: &MetricsRegistry,
    profile_ids: &[String],
    limit: usize,
) -> Vec<(String, AgentUsageStats)> {
    rank_by_total(
        profile_ids
            .iter()
            .map(|id| (id.clone(), registry.agent().usage_stats_for(id)))
            .filter(|(_, stats)| stats.total > 0),
        limit,
    )
}

/// Export the full registry state as a JSON document.
pub fn export_json(registry: &MetricsRegistry) -> Value {
    format_registry_json(registry)
}

/// Export the full registry state in Prometheus text format.
pub fn export_prometheus(registry: &MetricsRegistry) -> String {
    format_registry_prometheus(registry)
}

/// Subscribe to periodic reports; returns a subscription id for `unsubscribe`.
pub fn subscribe(registry: &MetricsRegistry, callback: ReportCallback) -> usize {
    registry.on_report(callback)
}

/// Cancel a report subscription previously created with `subscribe`.
pub fn unsubscribe(registry: &MetricsRegistry, subscription_id: usize) {
    registry.unsubscribe(subscription_id);
}

/// Generate the full registry report with the given options (time range and
/// trend inclusion).
pub async fn generate_report(registry: &MetricsRegistry, options: &ReportOptions) -> MetricReport {
    wf_metrics::generate_report(registry, options).await
}

/// Resolve the metrics registry carried by an `ApiContext`, if configured.
pub fn registry(ctx: &ApiContext) -> ApiResult<&MetricsRegistry> {
    ctx.metrics.as_deref().ok_or_else(|| {
        ApiError::execution("metrics registry is not configured for this context".to_string())
    })
}

/// Sort `(id, stats)` pairs by the stats' `total` field descending with a
/// stable id tie-break, truncated to `limit`. Shared by the top-N helpers.
fn rank_by_total<T: UsageTotal>(
    entries: impl Iterator<Item = (String, T)>,
    limit: usize,
) -> Vec<(String, T)> {
    let mut ranked: Vec<(String, T)> = entries.collect();
    ranked.sort_by(|a, b| b.1.total().cmp(&a.1.total()).then_with(|| a.0.cmp(&b.0)));
    ranked.truncate(limit);
    ranked
}

/// Minimal `total` accessor shared by the usage stat structs.
trait UsageTotal {
    fn total(&self) -> u64;
}

impl UsageTotal for WorkflowUsageStats {
    fn total(&self) -> u64 {
        self.total
    }
}

impl UsageTotal for AgentUsageStats {
    fn total(&self) -> u64 {
        self.total
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use wf_metrics::collectors::node::NodeExecutionRecord;
    use wf_metrics::metric::TimeRange;

    fn seeded_registry() -> MetricsRegistry {
        let registry = MetricsRegistry::new();
        registry.workflow().record_execution_start("wf-1");
        registry
            .workflow()
            .record_execution_complete("wf-1", None, true, 10.0, None);
        registry.workflow().record_execution_start("wf-2");
        registry
            .workflow()
            .record_execution_complete("wf-2", None, false, 20.0, None);
        registry.node().record_execution(NodeExecutionRecord {
            node_id: "n1",
            node_type: "Llm",
            execution_id: "e1",
            success: true,
            duration_ms: 5.0,
            input_size: 1,
            output_size: 1,
            error_type: None,
        });
        registry.node().record_execution(NodeExecutionRecord {
            node_id: "n2",
            node_type: "Script",
            execution_id: "e2",
            success: true,
            duration_ms: 3.0,
            input_size: 1,
            output_size: 1,
            error_type: None,
        });
        registry.agent().record_execution_start("profile-a");
        registry
            .agent()
            .record_execution_complete("profile-a", true, 10.0);
        registry.agent().record_execution_start("profile-b");
        registry
            .agent()
            .record_execution_complete("profile-b", true, 10.0);
        registry.tool().record_tool_call_start("http", "e1");
        registry
            .tool()
            .record_tool_call_complete("http", "e1", true, 2.0, 10, 20);
        registry.error().record_error("llm", "agent", Some("e1"));
        registry
            .event()
            .record_event("NodeStarted", Some("e1"), Some("wf-1"));
        registry
            .event()
            .record_event("NodeCompleted", Some("e1"), Some("wf-1"));
        registry
    }

    #[test]
    fn stats_wrap_registry_collectors() {
        let registry = seeded_registry();
        assert_eq!(workflow_stats(&registry).total, 2);
        assert_eq!(node_stats(&registry).total, 2);
        assert_eq!(agent_stats(&registry).total, 2);
        assert_eq!(tool_stats(&registry).total, 1);
        assert_eq!(error_stats(&registry).total, 1);
        assert_eq!(event_stats(&registry).total, 2);
    }

    #[test]
    fn top_workflows_ranks_by_execution_count() {
        let registry = seeded_registry();
        let ranked = top_workflows(
            &registry,
            &[
                "wf-1".to_string(),
                "wf-2".to_string(),
                "wf-none".to_string(),
            ],
            10,
        );
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].0, "wf-1");
        assert_eq!(ranked[0].1.total, 1);
        assert_eq!(ranked[0].1.success, 1);
        assert_eq!(ranked[1].0, "wf-2");
        assert_eq!(ranked[1].1.failure, 1);
    }

    #[test]
    fn top_node_types_ranks_descending() {
        let registry = seeded_registry();
        let top = top_node_types(&registry, 10);
        assert_eq!(top.len(), 2);
        assert!(top[0].calls >= top[1].calls);
        let total_share: f64 = top.iter().map(|p| p.share).sum();
        assert!((total_share - 1.0).abs() < 1e-9);
        let llm = top
            .iter()
            .find(|p| p.node_type == "Llm")
            .expect("llm stats");
        assert_eq!(llm.calls, 1);
        assert!((llm.avg_ms - 5.0).abs() < 1e-9);
        // p95 is a bucket-interpolated estimate, not the raw observation.
        assert!(llm.p95_ms > 0.0 && llm.p95_ms <= 5.0);
    }

    #[test]
    fn top_node_types_truncates_to_limit() {
        let registry = seeded_registry();
        assert_eq!(top_node_types(&registry, 1).len(), 1);
    }

    #[test]
    fn agent_stats_by_profile_ranks_by_execution_count() {
        let registry = seeded_registry();
        let ranked = agent_stats_by_profile(
            &registry,
            &[
                "profile-a".to_string(),
                "profile-b".to_string(),
                "none".to_string(),
            ],
            10,
        );
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].0, "profile-a");
        assert_eq!(ranked[0].1.total, 1);
    }

    #[test]
    fn export_json_and_prometheus() {
        let registry = seeded_registry();
        let json = export_json(&registry);
        assert!(json.is_array());
        let prometheus = export_prometheus(&registry);
        assert!(prometheus.contains("workflow.execution.count"));
        assert!(prometheus.contains("# HELP"));
    }

    #[tokio::test]
    async fn subscribe_delivers_reports() {
        let registry = seeded_registry();
        let delivered = Arc::new(AtomicUsize::new(0));
        let counter = delivered.clone();
        let id = subscribe(
            &registry,
            Arc::new(move |_| {
                counter.fetch_add(1, Ordering::Relaxed);
            }),
        );
        let report = wf_metrics::generate_report(&registry, &ReportOptions::default()).await;
        registry.publish_report(&report);
        assert_eq!(delivered.load(Ordering::Relaxed), 1);

        unsubscribe(&registry, id);
        registry.publish_report(&report);
        assert_eq!(delivered.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn report_respects_time_range_and_trends() {
        let registry = seeded_registry();
        let report = generate_report(
            &registry,
            &ReportOptions {
                time_range: Some(TimeRange {
                    from: wf_common::now() - 10_000,
                    to: wf_common::now() + 10_000,
                }),
                include_trends: true,
            },
        )
        .await;
        assert!(report.timestamp > 0);
        assert!(report.summary.total_metrics > 0);
    }

    #[tokio::test]
    async fn workflow_stats_with_history_merges_persisted() {
        use std::sync::Mutex;
        use wf_metrics::{MetricPoint, MetricType, MetricsError, MetricsSink};

        struct MockSink {
            points: Mutex<Vec<MetricPoint>>,
        }

        #[async_trait::async_trait]
        impl MetricsSink for MockSink {
            async fn save_batch(&self, _points: &[MetricPoint]) -> Result<(), MetricsError> {
                Ok(())
            }
            async fn query(
                &self,
                name: &str,
                start_time: i64,
                end_time: i64,
            ) -> Result<Vec<MetricPoint>, MetricsError> {
                Ok(self
                    .points
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|p| {
                        p.name == name && p.timestamp >= start_time && p.timestamp <= end_time
                    })
                    .cloned()
                    .collect())
            }
            async fn delete_old(&self, _older_than: i64) -> Result<u64, MetricsError> {
                Ok(0)
            }
        }

        let registry = wf_metrics::MetricsRegistry::new();
        registry.workflow().record_execution_start("wf-1");
        registry
            .workflow()
            .record_execution_complete("wf-1", None, true, 10.0, None);
        // memory only
        assert_eq!(workflow_stats(&registry).total, 1);
        assert_eq!(workflow_stats_with_history(&registry).await.total, 1);

        let sink = Arc::new(MockSink {
            points: Mutex::new(vec![
                MetricPoint {
                    name: wf_metrics::constants::workflow_metrics::EXECUTION_COUNT.to_string(),
                    metric_type: MetricType::Counter,
                    value: 1.0,
                    timestamp: 1000,
                    labels: wf_metrics::labels(&[("workflow_id", "wf-1")]),
                    source: String::new(),
                    buckets: Vec::new(),
                    sum: 0.0,
                    count: 0,
                },
                MetricPoint {
                    name: wf_metrics::constants::workflow_metrics::SUCCESS_COUNT.to_string(),
                    metric_type: MetricType::Counter,
                    value: 1.0,
                    timestamp: 1000,
                    labels: wf_metrics::labels(&[("workflow_id", "wf-1"), ("success", "true")]),
                    source: String::new(),
                    buckets: Vec::new(),
                    sum: 0.0,
                    count: 0,
                },
            ]),
        });
        let registry = wf_metrics::MetricsRegistry::new().with_sink(sink);
        registry.workflow().record_execution_start("wf-1");
        // with history should see persisted + memory
        let stats = workflow_stats_with_history(&registry).await;
        // memory 1 + persisted 1 = 2? Actually registry has no memory execution complete, just start.
        // We recorded 1 start in memory, persisted has 1 count, so total 2.
        assert_eq!(stats.total, 2);
    }
}
