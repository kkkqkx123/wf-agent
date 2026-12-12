//! Conversation message models, re-exported from `llm-types`, plus the
//! agent-side message collections and operations.
//!
//! The canonical message and tool-call definitions live in the shared
//! `llm-types` crate; the view/operation types below stay here because they
//! describe the agent conversation surface.

pub use llm_types::message::{
    FileContent, FileSource, ImageDetail, ImageUrlContent, InputAudioContent, LlmFunctionCall,
    LlmToolCall, Message, MessageContent, MessageContentValue, MessageRole, ToolResultContent,
    ToolUseContent,
};

/// Plain-text projection of message content for previews, summaries and
/// text-only views. Rich blocks keep a readable placeholder instead of
/// collapsing the whole message to an empty string.
pub fn text_of_content(content: &MessageContentValue) -> String {
    match content {
        MessageContentValue::Text(text) => text.clone(),
        MessageContentValue::Rich(blocks) => blocks
            .iter()
            .map(text_of_block)
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn text_of_block(block: &MessageContent) -> String {
    match block {
        MessageContent::Text { text } => text.clone(),
        MessageContent::ImageUrl { image_url } => image_block_label(image_url),
        MessageContent::InputAudio { .. } => "[audio]".to_string(),
        MessageContent::OutputAudio { audio } => audio
            .transcript
            .clone()
            .unwrap_or_else(|| "[output audio]".to_string()),
        MessageContent::FileInput { file } => {
            let name = file.filename.as_deref().unwrap_or("attachment");
            format!("[file: {name}]")
        }
        MessageContent::ToolUse { tool_use } => format!("[tool call: {}]", tool_use.name),
        MessageContent::ToolResult { tool_result } => tool_result.fallback_text(),
        MessageContent::Thinking { thinking, .. } => thinking.clone(),
        MessageContent::RedactedThinking { .. } => "[redacted thinking]".to_string(),
        MessageContent::Native { provider, kind, .. } => {
            format!("[native block: {provider}/{kind}]")
        }
    }
}

pub mod anchors;
pub mod batch_management_operation;
pub mod batch_snapshot;
pub mod compaction_state;
pub mod message_array;
pub mod message_context;
pub mod message_mark_map;
pub mod message_operations;
pub mod message_view;
pub mod named_message_context;
pub mod user_image;
pub mod user_text;

pub use anchors::*;
pub use batch_management_operation::*;
pub use batch_snapshot::*;
pub use compaction_state::*;
pub use message_array::*;
pub use message_context::*;
pub use message_mark_map::*;
pub use message_operations::*;
pub use message_view::*;
pub use named_message_context::*;
pub use user_image::*;
pub use user_text::*;
