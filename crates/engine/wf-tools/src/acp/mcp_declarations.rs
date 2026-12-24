//! Shared resolution of configured MCP server names into ACP session
//! declarations, used by both the `call_external_agent` tool and the
//! workflow ACP node so unknown names degrade identically in both
//! postures: the declaration is skipped and the reason rides back to the
//! caller as a capability gap instead of failing the turn.

use std::sync::Arc;

use serde_json::Value;
use wf_types::tool::acp_connection::AcpMcpServerDecl;

/// Outcome of resolving requested MCP server names.
pub struct McpDeclarationResolution {
    pub declarations: Vec<AcpMcpServerDecl>,
    pub gaps: Vec<String>,
}

/// Resolve declarations against the runtime MCP manager when present.
pub fn resolve_mcp_declarations(
    names: &[String],
    manager: Option<&Arc<crate::mcp::connection::McpConnectionManager>>,
) -> McpDeclarationResolution {
    if names.is_empty() {
        return McpDeclarationResolution {
            declarations: Vec::new(),
            gaps: Vec::new(),
        };
    }
    let Some(manager) = manager else {
        return McpDeclarationResolution {
            declarations: Vec::new(),
            gaps: vec![format!(
                "mcp servers skipped: no MCP manager is wired (requested: {})",
                names.join(", ")
            )],
        };
    };
    let mut declarations = Vec::new();
    let mut gaps = Vec::new();
    for name in names {
        let Some(config) = manager
            .registry()
            .get(name)
            .map(|entry| entry.config.clone())
        else {
            gaps.push(format!("mcp server '{name}' skipped: unknown MCP server"));
            continue;
        };
        match config {
            wf_types::tool::mcp_connection::McpServerConfig::Stdio(stdio) => {
                declarations.push(AcpMcpServerDecl::Stdio {
                    name: name.clone(),
                    command: stdio.command,
                    args: stdio.args,
                    env: stdio.env.map(|env| {
                        env.into_iter()
                            .map(|(key, value)| {
                                let text = match value {
                                    Value::String(text) => text,
                                    other => other.to_string(),
                                };
                                (key, text)
                            })
                            .collect()
                    }),
                });
            }
            wf_types::tool::mcp_connection::McpServerConfig::StreamableHttp(http) => {
                declarations.push(AcpMcpServerDecl::Http {
                    name: name.clone(),
                    url: http.url,
                    headers: http.headers,
                });
            }
        }
    }
    McpDeclarationResolution { declarations, gaps }
}
