//! External-integration commands: the unified status report plus the
//! code-context maintenance actions (reindex, dead letters).
//!
//! The status read is a passthrough of the aggregation endpoint so JSON
//! consumers see the server's own shape. Text mode renders one line per
//! integration, flagging hard-dependency failures so an operator can tell a
//! blocking failure from a degraded optional one at a glance.

use std::io::Write;

use crate::args::{Cli, DeadLettersSub, IntegrationSub};
use crate::cmd::render::render_envelope;
use crate::connection::ClientHandle;
use crate::error::CliResult;
use crate::output::{OutputEnvelope, OutputFormat};
use wf_client::WfClient;

pub async fn run(cli: &Cli, sub: &IntegrationSub) -> CliResult<()> {
    let handle = ClientHandle::from_cli(cli).await?;
    let client = handle.client();
    match sub {
        IntegrationSub::Status => run_status(cli, client).await,
        IntegrationSub::Reindex => run_reindex(cli, client).await,
        IntegrationSub::DeadLetters { sub } => run_dead_letters(cli, client, sub).await,
    }
}

async fn run_status(cli: &Cli, client: &WfClient) -> CliResult<()> {
    let report: serde_json::Value = client.get_json("/api/v1/system/integrations").await?;
    if cli.output == OutputFormat::Text {
        let mut stdout = std::io::stdout();
        if let Some(summary) = report.get("summary").and_then(|v| v.as_str()) {
            writeln!(stdout, "summary: {summary}")?;
        }
        for item in report
            .get("items")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default()
        {
            writeln!(stdout, "{}", render_status_line(&item))?;
        }
        // Plugin-declared backends ride in the same report; an absent or
        // empty list just prints nothing, which reads as "none declared".
        for backend in report
            .get("plugin_backends")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default()
        {
            writeln!(stdout, "{}", render_backend_line(&backend))?;
        }
        return Ok(());
    }
    render_envelope(
        cli.output,
        OutputEnvelope::success("integration-status", report),
    )
}

/// One text line per integration: marker, id, state word, verdict. A
/// blocking hard dependency prints `!` so it survives a skim; a degraded
/// optional one prints `~`; ready and disabled print ` `.
fn render_status_line(item: &serde_json::Value) -> String {
    let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("?");
    let name = item.get("name").and_then(|v| v.as_str()).unwrap_or(id);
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
    let summary = item.get("summary").and_then(|v| v.as_str()).unwrap_or("");
    let detail = item.get("detail").and_then(|v| v.as_str()).unwrap_or("");
    let state = if !enabled {
        "disabled"
    } else if ready {
        "ready"
    } else if blocking {
        "BLOCKING"
    } else if degraded {
        "degraded"
    } else {
        "unknown"
    };
    let marker = if blocking {
        '!'
    } else if degraded {
        '~'
    } else {
        ' '
    };
    if detail.is_empty() {
        format!("{marker} {name} [{state}] {summary}")
    } else {
        format!("{marker} {name} [{state}] {summary} — {detail}")
    }
}

/// One text line per plugin backend: a backend that cannot serve tools
/// prints `~` so a dead managed process survives a skim. Fields follow the
/// report's camelCase serialization (`pluginId`, `toolPrefix`).
fn render_backend_line(backend: &serde_json::Value) -> String {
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
    let detail = backend.get("detail").and_then(|v| v.as_str()).unwrap_or("");
    let marker = if running { ' ' } else { '~' };
    let state = if running { "running" } else { "not running" };
    if detail.is_empty() {
        format!("{marker} {plugin}/{name} [{transport} {state}] {endpoint}")
    } else {
        format!("{marker} {plugin}/{name} [{transport} {state}] {endpoint} — {detail}")
    }
}

async fn run_reindex(cli: &Cli, client: &WfClient) -> CliResult<()> {
    let diagnostic: serde_json::Value = client
        .post_json(
            "/api/v1/system/code-context/reindex",
            &serde_json::json!({}),
        )
        .await?;
    if cli.output == OutputFormat::Text {
        let summary = diagnostic
            .get("summary")
            .and_then(|v| v.as_str())
            .unwrap_or("reindex queued");
        let mut stdout = std::io::stdout();
        writeln!(stdout, "{summary}")?;
        return Ok(());
    }
    render_envelope(
        cli.output,
        OutputEnvelope::success("integration-reindex", diagnostic),
    )
}

async fn run_dead_letters(cli: &Cli, client: &WfClient, sub: &DeadLettersSub) -> CliResult<()> {
    match sub {
        DeadLettersSub::List => {
            let list: serde_json::Value = client
                .get_json("/api/v1/system/code-context/dead-letters")
                .await?;
            if cli.output == OutputFormat::Text {
                let mut stdout = std::io::stdout();
                for file in list
                    .get("files")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default()
                {
                    let path = file
                        .get("file_path")
                        .and_then(|v| v.as_str())
                        .unwrap_or("?");
                    let version = file.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
                    writeln!(stdout, "{path} (v{version})")?;
                    for module in file
                        .get("modules")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default()
                    {
                        writeln!(stdout, "  {}", render_dead_letter_module(&module))?;
                    }
                }
                return Ok(());
            }
            render_envelope(cli.output, OutputEnvelope::success("dead-letters", list))
        }
        DeadLettersSub::Retry { files } => {
            let body = serde_json::json!({ "files": files });
            let action: serde_json::Value = client
                .post_json("/api/v1/system/code-context/dead-letters/retry", &body)
                .await?;
            render_envelope(
                cli.output,
                OutputEnvelope::success("dead-letters-retry", action),
            )
        }
        DeadLettersSub::Acknowledge { file, module } => {
            let body = serde_json::json!({ "file_path": file, "module": module });
            let action: serde_json::Value = client
                .post_json(
                    "/api/v1/system/code-context/dead-letters/acknowledge",
                    &body,
                )
                .await?;
            render_envelope(
                cli.output,
                OutputEnvelope::success("dead-letters-acknowledge", action)
                    .with_entity(file.clone()),
            )
        }
    }
}

/// One module line: acknowledged entries stop retrying, so they say so
/// instead of looking like fresh failures.
fn render_dead_letter_module(module: &serde_json::Value) -> String {
    let name = module.get("module").and_then(|v| v.as_str()).unwrap_or("?");
    let retries = module
        .get("retry_count")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let acknowledged = module
        .get("acknowledged")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let error = module
        .get("error_message")
        .and_then(|v| v.as_str())
        .or_else(|| module.get("error_code").and_then(|v| v.as_str()))
        .unwrap_or("unknown error");
    if acknowledged {
        format!("{name}: acknowledged ({error})")
    } else {
        format!("{name}: failed after {retries} retries ({error})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_ready_backend_renders_a_plain_line() {
        let line = render_status_line(&json!({
            "id": "computer",
            "name": "Computer use",
            "enabled": true,
            "ready": true,
            "degraded": false,
            "blocking": false,
            "summary": "8 computer tools registered"
        }));
        assert!(line.starts_with(' '), "{line}");
        assert!(line.contains("Computer use [ready]"), "{line}");
    }

    #[test]
    fn a_blocking_failure_is_marked_and_names_the_detail() {
        let line = render_status_line(&json!({
            "id": "computer",
            "name": "Computer use",
            "enabled": true,
            "ready": false,
            "degraded": true,
            "blocking": true,
            "summary": "enabled and required: this failure blocks startup",
            "detail": "HandshakeFailed: timeout"
        }));
        assert!(line.starts_with('!'), "{line}");
        assert!(line.contains("[BLOCKING]"), "{line}");
        assert!(line.contains("HandshakeFailed"), "{line}");
    }

    #[test]
    fn a_disabled_section_renders_without_a_marker() {
        let line = render_status_line(&json!({
            "id": "browser",
            "name": "Browser use",
            "enabled": false,
            "ready": false,
            "degraded": false,
            "blocking": false,
            "summary": "browser tools are disabled"
        }));
        assert!(line.starts_with(' '), "{line}");
        assert!(line.contains("[disabled]"), "{line}");
    }

    #[test]
    fn a_running_plugin_backend_renders_without_a_marker() {
        let line = render_backend_line(&json!({
            "pluginId": "p1",
            "backend": "jira",
            "transport": "endpoint",
            "endpoint": "https://tools.example.com",
            "managed": false,
            "running": true
        }));
        assert!(line.starts_with(' '), "{line}");
        assert!(line.contains("p1/jira [endpoint running]"), "{line}");
    }

    #[test]
    fn a_stopped_plugin_backend_is_marked_and_names_the_detail() {
        let line = render_backend_line(&json!({
            "pluginId": "p1",
            "backend": "bridge",
            "transport": "subprocess",
            "endpoint": "http://127.0.0.1:41001",
            "managed": true,
            "running": false,
            "detail": "did not become ready within 5000 ms"
        }));
        assert!(line.starts_with('~'), "{line}");
        assert!(line.contains("[subprocess not running]"), "{line}");
        assert!(line.contains("did not become ready"), "{line}");
    }

    #[test]
    fn an_acknowledged_module_reads_as_accepted_not_fresh() {
        let line = render_dead_letter_module(&json!({
            "module": "embedding",
            "retry_count": 3,
            "acknowledged": true,
            "error_message": "embedding request timed out"
        }));
        assert!(line.contains("acknowledged"), "{line}");
        assert!(!line.contains("failed after"), "{line}");
    }
}
