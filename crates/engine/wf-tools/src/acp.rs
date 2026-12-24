//! ACP integration inside the tool layer: the canonical host adapter
//! (permission translation, scoped filesystem, managed terminals) and
//! the `call_external_agent` builtin tool handler.

pub mod builtin_handler;
pub mod host;
pub mod mcp_declarations;

pub use builtin_handler::{CallExternalAgentHandler, CallExternalAgentParams};
pub use host::{synthetic_approval_request, ToolAcpHost};
pub use mcp_declarations::{resolve_mcp_declarations, McpDeclarationResolution};
