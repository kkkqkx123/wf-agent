//! External ACP agent command handlers: list, probe, authenticate and
//! direct sessions, served through the ACP HTTP surface.

use crate::args::{AcpSub, Cli};
use crate::cmd::render::render_envelope;
use crate::connection::ClientHandle;
use crate::error::CliResult;
use crate::output::OutputEnvelope;

pub async fn run(cli: &Cli, sub: &AcpSub) -> CliResult<()> {
    let handle = ClientHandle::from_cli(cli).await?;
    let client = handle.client();

    match sub {
        AcpSub::List => {
            let data: serde_json::Value = client.get_json("/api/v1/acp/agents").await?;
            render_envelope(cli.output, OutputEnvelope::success("acp-agent-list", data))
        }
        AcpSub::Probe { id } => {
            let data: serde_json::Value = client
                .post_json(
                    &format!("/api/v1/acp/agents/{id}/probe"),
                    &serde_json::json!({}),
                )
                .await?;
            render_envelope(
                cli.output,
                OutputEnvelope::success("acp-agent-probe", data).with_entity(id.clone()),
            )
        }
        AcpSub::Authenticate { id, method } => {
            let data: serde_json::Value = client
                .post_json(
                    &format!("/api/v1/acp/agents/{id}/authenticate"),
                    &serde_json::json!({"method_id": method}),
                )
                .await?;
            render_envelope(
                cli.output,
                OutputEnvelope::success("acp-agent-authenticate", data).with_entity(id.clone()),
            )
        }
        AcpSub::SessionCreate {
            agent,
            cwd,
            acp_session,
            load,
        } => {
            let data: serde_json::Value = client
                .post_json(
                    "/api/v1/acp/sessions",
                    &serde_json::json!({
                        "agent_id": agent,
                        "cwd": cwd,
                        "session_id": acp_session,
                        "load_session": load,
                    }),
                )
                .await?;
            render_envelope(
                cli.output,
                OutputEnvelope::success("acp-session-create", data),
            )
        }
        AcpSub::SessionTurn {
            session,
            prompt,
            mode,
            timeout_ms,
        } => {
            let data: serde_json::Value = client
                .post_json(
                    &format!("/api/v1/acp/sessions/{session}/turns"),
                    &serde_json::json!({
                        "prompt": prompt,
                        "mode": mode,
                        "timeout_ms": timeout_ms,
                    }),
                )
                .await?;
            render_envelope(
                cli.output,
                OutputEnvelope::success("acp-session-turn", data).with_entity(session.clone()),
            )
        }
        AcpSub::SessionGet { session } => {
            let data: serde_json::Value = client
                .get_json(&format!("/api/v1/acp/sessions/{session}"))
                .await?;
            render_envelope(
                cli.output,
                OutputEnvelope::success("acp-session-get", data).with_entity(session.clone()),
            )
        }
        AcpSub::SessionDelete { session } => {
            let data: serde_json::Value = client
                .delete_json::<serde_json::Value>(&format!("/api/v1/acp/sessions/{session}"))
                .await?;
            render_envelope(
                cli.output,
                OutputEnvelope::success("acp-session-delete", data).with_entity(session.clone()),
            )
        }
    }
}
