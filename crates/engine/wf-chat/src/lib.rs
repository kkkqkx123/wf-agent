//! Chat engine: the tool-free chat primitive, stream folding, the read-only
//! tool round and the conversation-tree rules.
//!
//! These pieces form one capability alongside the agent and workflow engines.
//! Transport concerns (HTTP, SSE, request validation) stay in the app facade;
//! everything that decides what a chat turn or a tree edit means lives here.

pub mod chat;
pub mod hooks;
pub mod readonly_tool_round;
pub mod tree;
pub mod turn_accumulator;

pub use chat::{tool_free_request, ChatSession, ChatTemplate};
pub use hooks::{
    after_turn_data, before_turn_data, gate_denial, generation_data, turn_state,
    validate_chat_input, ChatHost,
};
pub use readonly_tool_round::{generate_readonly_turn, ReadonlyToolExecution, ReadonlyTurnOutcome};
pub use turn_accumulator::{AccumAction, TurnAccumulator};
