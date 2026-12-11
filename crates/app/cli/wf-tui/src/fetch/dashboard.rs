//! List-screen fetchers: dashboard, workflows, executions, insights.

use wf_client::WfClient;

use crate::error::CliResult;
use crate::screens::{
    short_id, DashboardData, ExecRow, ExecStatusFilter, InsightTable, InsightsData, ScreenData,
    WorkflowRow,
};

use super::common::{format_ts, items_of, page_of};

pub(super) async fn fetch_dashboard(client: &WfClient) -> CliResult<ScreenData> {
    // Escape hatch: dashboard merges list payloads for counts; field shapes stay dynamic.
    let (workflows, executions, sessions, checkpoints, store) = tokio::join!(
        client.get_json::<serde_json::Value>(wf_cli_shared::paths::WORKFLOWS_SUMMARIES),
        client.get_json::<serde_json::Value>(wf_cli_shared::paths::AGENT_EXECUTIONS),
        client.get_json::<serde_json::Value>(wf_cli_shared::paths::AGENT_LOOPS_SUMMARIES),
        client.get_json::<serde_json::Value>(wf_cli_shared::paths::CHECKPOINTS),
        client.get_json::<serde_json::Value>(wf_cli_shared::paths::FILE_CHECKPOINT_GC_STATS),
    );
    let workflows = items_of(&workflows.unwrap_or_default());
    let mut executions = items_of(&executions.unwrap_or_default());
    let sessions = items_of(&sessions.unwrap_or_default());
    let checkpoints = items_of(&checkpoints.unwrap_or_default());
    let store = store.unwrap_or_default();

    let workflow_count = workflows.len();
    executions.extend(sessions.iter().cloned());
    let execution_count = executions.len();
    let running_count = executions
        .iter()
        .filter(|e| {
            e.get("status")
                .and_then(|v| v.as_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("running"))
        })
        .count();
    let checkpoint_count = checkpoints.len();

    let mut recent: Vec<String> = executions
        .iter()
        .take(5)
        .map(|e| {
            let id = e
                .get("execution_id")
                .or_else(|| e.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let status = e.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            let iteration = e
                .get("current_iteration")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            format!("exec {} · {} · iter {}", short_id(id), status, iteration)
        })
        .collect();
    recent.truncate(5);

    Ok(ScreenData::Dashboard(DashboardData {
        workflow_count,
        execution_count,
        running_count,
        checkpoint_count,
        store_bytes: store
            .get("store_bytes")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        store_objects: store
            .get("loose_objects")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        recent,
    }))
}

pub(super) async fn fetch_workflows(client: &WfClient) -> CliResult<(ScreenData, bool)> {
    // Escape hatch: workflow summaries stay dynamic for list display.
    let data: serde_json::Value = client
        .get_json(wf_cli_shared::paths::WORKFLOWS_SUMMARIES)
        .await?;
    let (items, has_more) = page_of(&data);
    let rows = items
        .into_iter()
        .filter_map(|w| {
            Some(WorkflowRow {
                id: w.get("id")?.as_str()?.to_string(),
                name: w
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                description: w
                    .get("description")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                node_count: w.get("node_count").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
            })
        })
        .collect();
    Ok((ScreenData::Workflow(rows), has_more))
}

pub(super) async fn fetch_executions(
    client: &WfClient,
    filter: ExecStatusFilter,
) -> CliResult<(ScreenData, bool)> {
    let (executions, sessions) = tokio::join!(
        client.get_json::<serde_json::Value>(wf_cli_shared::paths::AGENT_EXECUTIONS),
        client.get_json::<serde_json::Value>(wf_cli_shared::paths::AGENT_LOOPS_SUMMARIES),
    );
    let (exec_items, exec_more) = page_of(&executions.unwrap_or_default());
    let (session_items, session_more) = page_of(&sessions.unwrap_or_default());
    let mut rows: Vec<ExecRow> = exec_items
        .into_iter()
        .filter_map(|e| {
            let status = e.get("status").and_then(|v| v.as_str())?.to_string();
            if !filter.matches(&status) {
                return None;
            }
            Some(ExecRow {
                id: e
                    .get("execution_id")
                    .or_else(|| e.get("id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                status,
                iteration: e
                    .get("current_iteration")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u32,
                tool_calls: e
                    .get("tool_call_count")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u32,
                started: format_ts(e.get("start_time").and_then(|v| v.as_i64()).unwrap_or(0)),
            })
        })
        .collect();

    // Agent-loop (session) executions live in a second registry; merge them so
    // the screen shows one unified timeline.
    rows.extend(session_items.into_iter().filter_map(|s| {
        let status = s.get("status").and_then(|v| v.as_str())?.to_string();
        if !filter.matches(&status) {
            return None;
        }
        Some(ExecRow {
            id: s
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            status,
            iteration: s
                .get("current_iteration")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32,
            tool_calls: s
                .get("tool_call_count")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32,
            started: format_ts(s.get("start_time").and_then(|v| v.as_i64()).unwrap_or(0)),
        })
    }));

    Ok((ScreenData::Executions(rows), exec_more || session_more))
}

pub(super) async fn fetch_insights(client: &WfClient) -> CliResult<ScreenData> {
    // Escape hatch: insights aggregate dynamic list payloads.
    let (workflows, executions, sessions, integrations) = tokio::join!(
        client.get_json::<serde_json::Value>(wf_cli_shared::paths::WORKFLOWS_SUMMARIES),
        client.get_json::<serde_json::Value>(wf_cli_shared::paths::AGENT_EXECUTIONS),
        client.get_json::<serde_json::Value>(wf_cli_shared::paths::AGENT_LOOPS_SUMMARIES),
        client.get_json::<serde_json::Value>(INTEGRATIONS_PATH),
    );
    let workflows = items_of(&workflows.unwrap_or_default());
    let executions = items_of(&executions.unwrap_or_default());
    let sessions = items_of(&sessions.unwrap_or_default());

    // Status breakdown across both registries.
    let mut status_counts: Vec<(String, usize)> = Vec::new();
    let mut record = |status: &str| {
        if let Some(entry) = status_counts
            .iter_mut()
            .find(|(name, _)| name.eq_ignore_ascii_case(status))
        {
            entry.1 += 1;
        } else {
            status_counts.push((status.to_string(), 1));
        }
    };
    let mut total_tool_calls = 0u64;
    let mut total_iterations = 0u64;
    for e in executions.iter().chain(sessions.iter()) {
        if let Some(status) = e.get("status").and_then(|v| v.as_str()) {
            record(status);
        }
        total_tool_calls += e
            .get("tool_call_count")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        total_iterations += e
            .get("current_iteration")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
    }
    status_counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));

    let overview = InsightTable {
        title: "Overview".to_string(),
        rows: vec![
            vec!["Metric".to_string(), "Value".to_string()],
            vec!["Workflows".to_string(), workflows.len().to_string()],
            vec![
                "Executions".to_string(),
                (executions.len() + sessions.len()).to_string(),
            ],
            vec!["Iterations".to_string(), total_iterations.to_string()],
            vec!["Tool calls".to_string(), total_tool_calls.to_string()],
        ],
    };
    let statuses = InsightTable {
        title: "Executions by status".to_string(),
        rows: std::iter::once(vec!["Status".to_string(), "Count".to_string()])
            .chain(
                status_counts
                    .into_iter()
                    .map(|(status, count)| vec![status, count.to_string()]),
            )
            .collect(),
    };

    let integrations_report = integrations.unwrap_or(serde_json::Value::Null);
    let integrations = integrations_table(&integrations_report);

    Ok(ScreenData::Insights(InsightsData {
        tables: vec![overview, statuses, integrations],
    }))
}

/// Path of the unified integration status report (read-only, cached state).
const INTEGRATIONS_PATH: &str = "/api/v1/system/integrations";

/// Integration status block for the insights screen. A failed or missing
/// report degrades to one "unavailable" row so the rest of the screen keeps
/// its data; the block never panics on an empty item list.
fn integrations_table(report: &serde_json::Value) -> InsightTable {
    let mut rows = vec![vec![
        "Integration".to_string(),
        "State".to_string(),
        "Verdict".to_string(),
    ]];
    let items = report
        .get("items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if items.is_empty() {
        rows.push(vec![
            "-".to_string(),
            "unavailable".to_string(),
            "integration report not reachable".to_string(),
        ]);
        return InsightTable {
            title: "Integrations".to_string(),
            rows,
        };
    }
    for item in items {
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("?")
            .to_string();
        let enabled = item
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let ready = item.get("ready").and_then(|v| v.as_bool()).unwrap_or(false);
        let blocking = item
            .get("blocking")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let degraded = item
            .get("degraded")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let state = if blocking {
            "BLOCKING"
        } else if !enabled {
            "disabled"
        } else if ready {
            "ready"
        } else if degraded {
            "degraded"
        } else {
            "unknown"
        };
        let summary = item
            .get("summary")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        rows.push(vec![name, state.to_string(), summary]);
    }
    // Plugin-declared backends ride in the same report; each renders as one
    // row keyed by plugin/backend so operators can see a dead managed
    // process next to the host integrations.
    for backend in report
        .get("plugin_backends")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
    {
        let plugin = backend
            .get("pluginId")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let name = backend
            .get("backend")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let transport = backend
            .get("transport")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let running = backend
            .get("running")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let endpoint = backend
            .get("endpoint")
            .and_then(|v| v.as_str())
            .unwrap_or("-");
        let state = if running { "ready" } else { "degraded" };
        rows.push(vec![
            format!("{plugin}/{name}"),
            state.to_string(),
            format!("{transport} at {endpoint}"),
        ]);
    }
    InsightTable {
        title: "Integrations".to_string(),
        rows,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_renders_one_row_per_integration() {
        let report = serde_json::json!({
            "items": [
                {
                    "id": "computer",
                    "name": "Computer use",
                    "enabled": true,
                    "ready": true,
                    "degraded": false,
                    "blocking": false,
                    "summary": "8 computer tools registered"
                },
                {
                    "id": "browser",
                    "name": "Browser use",
                    "enabled": true,
                    "ready": false,
                    "degraded": true,
                    "blocking": false,
                    "summary": "enabled but degraded: continuing without browser tools"
                }
            ],
            "summary": "degraded: Browser use unavailable"
        });
        let table = integrations_table(&report);
        assert_eq!(table.title, "Integrations");
        assert_eq!(table.rows.len(), 3, "header plus two integrations");
        assert_eq!(table.rows[1][1], "ready");
        assert_eq!(table.rows[2][1], "degraded");
    }

    #[test]
    fn a_blocking_entry_is_marked_in_the_state_column() {
        let report = serde_json::json!({
            "items": [
                {
                    "id": "computer",
                    "name": "Computer use",
                    "enabled": true,
                    "ready": false,
                    "degraded": true,
                    "blocking": true,
                    "summary": "enabled and required: this failure blocks startup"
                }
            ]
        });
        let table = integrations_table(&report);
        assert_eq!(table.rows[1][1], "BLOCKING");
    }

    #[test]
    fn plugin_backends_render_as_one_row_each() {
        let report = serde_json::json!({
            "items": [
                {
                    "id": "code_context",
                    "name": "Code context",
                    "enabled": true,
                    "ready": true,
                    "degraded": false,
                    "blocking": false,
                    "summary": "service is usable"
                }
            ],
            "plugin_backends": [
                {
                    "pluginId": "p1",
                    "backend": "jira",
                    "transport": "endpoint",
                    "endpoint": "https://tools.example.com",
                    "running": true
                },
                {
                    "pluginId": "p1",
                    "backend": "bridge",
                    "transport": "subprocess",
                    "endpoint": "http://127.0.0.1:41001",
                    "running": false
                }
            ]
        });
        let table = integrations_table(&report);
        assert_eq!(table.rows.len(), 4, "header, host row, two backend rows");
        assert_eq!(table.rows[1][0], "Code context");
        assert_eq!(table.rows[2][0], "p1/jira");
        assert_eq!(table.rows[2][1], "ready");
        assert_eq!(table.rows[3][1], "degraded");
    }

    #[test]
    fn a_missing_report_degrades_to_one_unavailable_row() {
        let table = integrations_table(&serde_json::Value::Null);
        assert_eq!(table.rows.len(), 2);
        assert_eq!(table.rows[1][1], "unavailable");
    }

    #[test]
    fn an_empty_item_list_does_not_panic() {
        let table = integrations_table(&serde_json::json!({ "items": [] }));
        assert_eq!(table.rows.len(), 2);
    }
}
