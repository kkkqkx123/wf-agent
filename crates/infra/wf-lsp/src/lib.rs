//! LSP client core for wf-agent.
//!
//! The crate owns exactly one language-server subprocess per
//! [`connection::LspConnection`]: environment-filtered spawn, stdio
//! `Content-Length` framing, JSON-RPC request/response correlation,
//! server-to-client request routing, document-sync state, diagnostics
//! versioning and position encoding conversion. It carries no HTTP or
//! frontend knowledge; transports live in `wf-api`/`wf-server`, and a
//! future agent-tool consumer can drive the same connection API.
//!
//! The IDE path uses the connection as a bridge: the frontend's
//! initialize parameters and requests are forwarded with URI rewriting
//! applied by the application layer, so `wf-lsp` stays protocol-generic.

pub mod capabilities;
pub mod connection;
pub mod diagnostics;
pub mod document;
pub mod error;
pub mod framing;
pub mod jsonrpc;
pub mod position;
pub mod process;
pub mod servers;
pub mod settings;

pub use capabilities::{ServerCapabilities, SyncKind};
pub use connection::{LspConnection, ServerRequestHandler};
pub use error::{LspError, LspResult};
pub use servers::{RootPick, ServerConfig};
pub use settings::LspSettings;
