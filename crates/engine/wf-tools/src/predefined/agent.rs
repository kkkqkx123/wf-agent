//! Predefined agent tools (builtin type): definitions only. Execution is
//! handled by the BuiltinExecutor through the registered ExecutionCallback,
//! so there is no `register` function.

pub mod call_agent;
pub mod call_external_agent;
pub mod external_agent_result;

pub use call_agent::CALL_AGENT;
pub use call_external_agent::CALL_EXTERNAL_AGENT;
pub use external_agent_result::EXTERNAL_AGENT_RESULT;

use super::schema::ToolDefinition;

/// All agent tool definitions in registration order.
pub const ALL: &[&ToolDefinition] = &[&CALL_AGENT, &CALL_EXTERNAL_AGENT, &EXTERNAL_AGENT_RESULT];
