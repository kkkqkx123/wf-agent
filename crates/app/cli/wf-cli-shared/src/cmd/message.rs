//! Retained passthrough: message records are schemaless user content; the
//! envelope shell is unwrapped but the payload is rendered verbatim.
//!
//! The `export` subcommand renders a full execution transcript to HTML or
//! Markdown through the CLI-layer `transcript` renderer.

use serde::Deserialize;

use crate::args::{Cli, MessageSub};
use crate::cmd::render::render_envelope;
use crate::connection::ClientHandle;
use crate::error::{CliError, CliResult};
use crate::output::OutputEnvelope;
use crate::transcript::SessionExport;
use wf_types::message::Message;

/// One row of `GET /messages/by-execution`: the stored wrapper carries the
/// message body under `message`.
#[derive(Deserialize)]
struct MessageRow {
    message: Message,
}

/// The `data` of the paged `by-execution` response once the client unwraps the
/// API envelope: a page view with an `items` array.
#[derive(Deserialize)]
struct MessagePage {
    items: Vec<MessageRow>,
}

pub async fn run(cli: &Cli, sub: &MessageSub) -> CliResult<()> {
    let handle = ClientHandle::from_cli(cli).await?;
    let client = handle.client();
    match sub {
        MessageSub::List {
            execution,
            role: _,
            limit,
        } => {
            let limit = limit.unwrap_or(100);
            let data: serde_json::Value = client
                .get_json(&format!(
                    "/api/v1/messages/by-execution/{execution}?limit={limit}&offset=0"
                ))
                .await?;
            render_envelope(
                cli.output,
                OutputEnvelope::success("message-list", data).with_entity(execution.clone()),
            )
        }
        MessageSub::Search { query, limit } => {
            let mut path = format!("/api/v1/messages/search?q={query}");
            if let Some(l) = limit {
                path.push_str(&format!("&limit={l}"));
            }
            let data: serde_json::Value = client.get_json(&path).await?;
            render_envelope(cli.output, OutputEnvelope::success("message-search", data))
        }
        MessageSub::Export {
            execution,
            format,
            out,
        } => {
            let path = format!("/api/v1/messages/by-execution/{execution}?limit=100000&offset=0");
            let page: MessagePage = client.get_json(&path).await?;
            let messages: Vec<Message> = page.items.into_iter().map(|row| row.message).collect();
            let export = SessionExport::new(execution.clone(), messages);
            let rendered = match format.as_str() {
                "html" => export.to_html(),
                "markdown" | "md" => export.to_markdown(),
                other => {
                    return Err(CliError::Arguments(format!(
                        "unsupported format '{other}', expected html or markdown"
                    )));
                }
            };
            match out {
                Some(target) => {
                    std::fs::write(target, &rendered)?;
                    render_envelope(
                        cli.output,
                        OutputEnvelope::success(
                            "message-export",
                            serde_json::json!({ "path": target, "format": format }),
                        )
                        .with_entity(execution.clone()),
                    )
                }
                None => {
                    print!("{rendered}");
                    Ok(())
                }
            }
        }
    }
}
