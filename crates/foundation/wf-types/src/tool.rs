//! Tool data models: the rich agent-side definitions and governance types
//! are owned here; only the generic parameter schemas are re-exported
//! from `llm-types`.
//!
//! The wire declaration sent to providers carries just
//! name/description/parameters (see `Tool::wire_declaration`); identity,
//! kind, metadata and execution knobs never leave the host.

pub mod acp_connection;
pub mod approval;
pub mod background;
pub mod checkpoint;
pub mod definition;
pub mod display;
pub mod execution;
pub mod exposure;
pub mod file_permission;
pub mod mcp_approval;
pub mod mcp_connection;
pub mod path_grant;
pub mod risk_level;
pub mod runtime_config;
pub mod state;
pub mod static_config;

pub use acp_connection::*;
pub use approval::*;
pub use background::*;
pub use checkpoint::*;
pub use definition::*;
pub use display::*;
pub use execution::*;
pub use exposure::*;
pub use file_permission::*;
pub use mcp_approval::*;
pub use mcp_connection::*;
pub use path_grant::*;
pub use risk_level::*;
pub use runtime_config::*;
pub use state::*;
pub use static_config::*;

pub use llm_types::tool::definition::ToolParameterSchema;
pub use llm_types::tool::schema;
pub use llm_types::tool::schema::*;
