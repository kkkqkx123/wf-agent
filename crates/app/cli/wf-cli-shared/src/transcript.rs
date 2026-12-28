//! Session transcript rendering for the CLI: turn a conversation's message
//! timeline into a self-contained HTML document or a Markdown transcript.
//!
//! This is a CLI presentation concern and lives in the CLI layer (`wf-cli-shared`,
//! the TUI-free logic shared by the headless and full-TUI targets). It is not a
//! foundation/infra utility: the renderers are pure functions over [`Message`]
//! values so they can be unit-tested and reused by the CLI/TUI frontends, and
//! callers fetch the messages from `wf-api`'s read paths (`entity::message`,
//! `agent::agent_message`, `conversation::query`) before handing them here.

use wf_types::message::{
    LlmToolCall, Message, MessageContent, MessageContentValue, MessageRole, ToolResultContent,
    ToolUseContent,
};

/// A conversation exported for human reading.
#[derive(Debug, Clone)]
pub struct SessionExport {
    /// Document title (session name, task summary, ...).
    pub title: String,
    /// Ordered message timeline.
    pub messages: Vec<Message>,
}

impl SessionExport {
    /// Build an export from a title and the message timeline.
    pub fn new(title: impl Into<String>, messages: Vec<Message>) -> Self {
        Self {
            title: title.into(),
            messages,
        }
    }

    /// Render the transcript as Markdown.
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("# {}\n\n", self.title));
        if self.messages.is_empty() {
            out.push_str("_No messages._\n");
            return out;
        }
        for message in &self.messages {
            out.push_str(&format!(
                "### {} - {}\n\n",
                role_label(&message.role),
                format_timestamp(message.timestamp)
            ));
            let body = render_message_markdown(message);
            if body.trim().is_empty() {
                out.push_str("_empty_\n");
            } else {
                out.push_str(&body);
                out.push('\n');
            }
            out.push('\n');
        }
        out
    }

    /// Render the transcript as a standalone HTML document.
    pub fn to_html(&self) -> String {
        let mut out = String::new();
        out.push_str("<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n");
        out.push_str("<meta charset=\"utf-8\">\n");
        out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
        out.push_str(&format!("<title>{}</title>\n", escape_html(&self.title)));
        out.push_str(STYLE);
        out.push_str("</head>\n<body>\n");
        out.push_str(&format!("<h1>{}</h1>\n", escape_html(&self.title)));
        if self.messages.is_empty() {
            out.push_str("<p class=\"muted\"><em>No messages.</em></p>\n");
        }
        for message in &self.messages {
            out.push_str(&format!(
                "<section class=\"msg {}\">\n<header><span class=\"role\">{}</span> \
                 <time>{}</time></header>\n",
                role_class(&message.role),
                escape_html(role_label(&message.role)),
                escape_html(&format_timestamp(message.timestamp))
            ));
            out.push_str(&render_message_html(message));
            out.push_str("</section>\n");
        }
        out.push_str("</body>\n</html>\n");
        out
    }
}

const STYLE: &str = "<style>\
body{font-family:system-ui,-apple-system,'Segoe UI',sans-serif;max-width:860px;margin:2rem auto;\
padding:0 1rem;color:#1f2328;background:#ffffff;line-height:1.55}\
h1{font-size:1.6rem;border-bottom:1px solid #d0d7de;padding-bottom:.4rem}\
.msg{border:1px solid #d0d7de;border-radius:8px;padding:.75rem 1rem;margin:1rem 0}\
.msg header{display:flex;gap:.75rem;align-items:baseline;margin-bottom:.5rem}\
.msg .role{font-weight:600;text-transform:capitalize}\
.msg time{color:#656d76;font-size:.85rem}\
.msg.user{border-left:4px solid #2f81f7}\
.msg.assistant{border-left:4px solid #2da44e}\
.msg.tool{border-left:4px solid #bf8700}\
.msg.system{border-left:4px solid #8250df}\
pre{white-space:pre-wrap;word-break:break-word;background:#f6f8fa;border-radius:6px;\
padding:.6rem;overflow:auto;font-size:.85rem;margin:.4rem 0}\
details{margin:.4rem 0}summary{cursor:pointer;font-weight:600;color:#57606a}\
.tool-result.error pre{background:#ffebe9}pre.json{background:#f6f8fa}\
.muted{color:#656d76}</style>\n";

fn role_label(role: &MessageRole) -> &'static str {
    match role {
        MessageRole::System => "system",
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::Tool => "tool",
    }
}

fn role_class(role: &MessageRole) -> &'static str {
    match role {
        MessageRole::System => "system",
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::Tool => "tool",
    }
}

fn format_timestamp(ts: i64) -> String {
    match chrono::DateTime::from_timestamp_millis(ts) {
        Some(datetime) => datetime.format("%Y-%m-%d %H:%M:%S UTC").to_string(),
        None => ts.to_string(),
    }
}

fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn pretty_json(raw: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(value) => serde_json::to_string_pretty(&value).unwrap_or_else(|_| raw.to_string()),
        Err(_) => raw.to_string(),
    }
}

fn render_message_markdown(message: &Message) -> String {
    let mut parts: Vec<String> = Vec::new();
    match &message.content {
        MessageContentValue::Text(text) => {
            if !text.trim().is_empty() {
                parts.push(text.clone());
            }
        }
        MessageContentValue::Rich(blocks) => {
            for block in blocks {
                let rendered = render_block_markdown(block);
                if !rendered.trim().is_empty() {
                    parts.push(rendered);
                }
            }
        }
    }
    if let Some(thinking) = &message.thinking {
        if !thinking.trim().is_empty() {
            parts.push(format!(
                "<details><summary>thinking</summary>\n\n{thinking}\n\n</details>"
            ));
        }
    }
    if let Some(calls) = &message.tool_calls {
        let rendered = tool_calls_markdown(calls);
        if !rendered.is_empty() {
            parts.push(rendered);
        }
    }
    parts.join("\n\n")
}

fn render_block_markdown(block: &MessageContent) -> String {
    match block {
        MessageContent::Text { text } => text.clone(),
        MessageContent::Thinking { thinking, .. } => {
            format!("<details><summary>thinking</summary>\n\n{thinking}\n\n</details>")
        }
        MessageContent::RedactedThinking { .. } => "_[redacted thinking]_".to_string(),
        MessageContent::ToolUse { tool_use } => tool_use_markdown(tool_use),
        MessageContent::ToolResult { tool_result } => tool_result_markdown(tool_result),
        MessageContent::ImageUrl { image_url } => format!("![image]({})", image_url.url),
        MessageContent::InputAudio { .. } => "_[audio input]_".to_string(),
        MessageContent::OutputAudio { audio } => audio
            .transcript
            .clone()
            .unwrap_or_else(|| "_[audio output]_".to_string()),
        MessageContent::FileInput { file } => format!(
            "_[file: {}]_",
            file.filename.as_deref().unwrap_or("attachment")
        ),
        MessageContent::Native { provider, kind, .. } => {
            format!("_[native block: {provider}/{kind}]_")
        }
    }
}

fn tool_use_markdown(tool_use: &ToolUseContent) -> String {
    format!(
        "**tool call: {}**\n\n```json\n{}\n```",
        tool_use.name,
        pretty_json(&tool_use.input.to_string())
    )
}

fn tool_result_markdown(tool_result: &ToolResultContent) -> String {
    let label = if tool_result.is_error.unwrap_or(false) {
        "tool result (error)"
    } else {
        "tool result"
    };
    format!("**{label}**\n\n```\n{}\n```", tool_result.content)
}

fn tool_calls_markdown(calls: &[LlmToolCall]) -> String {
    let mut out = String::new();
    for call in calls {
        out.push_str(&format!(
            "**tool call: {}**\n\n```json\n{}\n```\n\n",
            call.function.name,
            pretty_json(&call.function.arguments)
        ));
    }
    out.trim_end().to_string()
}

fn render_message_html(message: &Message) -> String {
    let mut body = String::new();
    match &message.content {
        MessageContentValue::Text(text) => {
            if !text.trim().is_empty() {
                body.push_str(&format!(
                    "<pre class=\"text\">{}</pre>\n",
                    escape_html(text)
                ));
            }
        }
        MessageContentValue::Rich(blocks) => {
            for block in blocks {
                body.push_str(&render_block_html(block));
                body.push('\n');
            }
        }
    }
    if let Some(thinking) = &message.thinking {
        if !thinking.trim().is_empty() {
            body.push_str(&format!(
                "<details class=\"thinking\"><summary>thinking</summary><pre>{}</pre></details>\n",
                escape_html(thinking)
            ));
        }
    }
    if let Some(calls) = &message.tool_calls {
        body.push_str(&tool_calls_html(calls));
    }
    if body.trim().is_empty() {
        body.push_str("<p class=\"muted\"><em>empty</em></p>\n");
    }
    body
}

fn render_block_html(block: &MessageContent) -> String {
    match block {
        MessageContent::Text { text } => {
            format!("<pre class=\"text\">{}</pre>", escape_html(text))
        }
        MessageContent::Thinking { thinking, .. } => format!(
            "<details class=\"thinking\"><summary>thinking</summary><pre>{}</pre></details>",
            escape_html(thinking)
        ),
        MessageContent::RedactedThinking { .. } => {
            "<p class=\"muted\">[redacted thinking]</p>".to_string()
        }
        MessageContent::ToolUse { tool_use } => tool_use_html(tool_use),
        MessageContent::ToolResult { tool_result } => tool_result_html(tool_result),
        MessageContent::ImageUrl { image_url } => {
            format!(
                "<p class=\"muted\">[image: {}]</p>",
                escape_html(&image_url.url)
            )
        }
        MessageContent::InputAudio { .. } => "<p class=\"muted\">[audio input]</p>".to_string(),
        MessageContent::OutputAudio { audio } => {
            let text = audio
                .transcript
                .clone()
                .unwrap_or_else(|| "[audio output]".to_string());
            format!("<p class=\"muted\">{}</p>", escape_html(&text))
        }
        MessageContent::FileInput { file } => format!(
            "<p class=\"muted\">[file: {}]</p>",
            escape_html(file.filename.as_deref().unwrap_or("attachment"))
        ),
        MessageContent::Native { provider, kind, .. } => format!(
            "<p class=\"muted\">[native block: {}/{}]</p>",
            escape_html(provider),
            escape_html(kind)
        ),
    }
}

fn tool_use_html(tool_use: &ToolUseContent) -> String {
    format!(
        "<details class=\"tool\"><summary>tool call: {}</summary><pre class=\"json\">{}</pre></details>",
        escape_html(&tool_use.name),
        escape_html(&pretty_json(&tool_use.input.to_string()))
    )
}

fn tool_result_html(tool_result: &ToolResultContent) -> String {
    let (class, label) = if tool_result.is_error.unwrap_or(false) {
        ("tool-result error", "tool result (error)")
    } else {
        ("tool-result", "tool result")
    };
    format!(
        "<details class=\"{class}\"><summary>{label}</summary><pre>{}</pre></details>",
        escape_html(&tool_result.content)
    )
}

fn tool_calls_html(calls: &[LlmToolCall]) -> String {
    let mut out = String::new();
    for call in calls {
        out.push_str(&format!(
            "<details class=\"tool\"><summary>tool call: {}</summary><pre class=\"json\">{}</pre></details>\n",
            escape_html(&call.function.name),
            escape_html(&pretty_json(&call.function.arguments))
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_message(role: MessageRole, text: &str) -> Message {
        Message {
            id: "m".to_string(),
            role,
            content: MessageContentValue::Text(text.to_string()),
            timestamp: 0,
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        }
    }

    #[test]
    fn markdown_renders_title_and_roles() {
        let export = SessionExport::new(
            "Demo",
            vec![
                text_message(MessageRole::User, "hello"),
                text_message(MessageRole::Assistant, "hi there"),
            ],
        );
        let md = export.to_markdown();
        assert!(md.starts_with("# Demo"));
        assert!(md.contains("### user"));
        assert!(md.contains("### assistant"));
        assert!(md.contains("hello"));
        assert!(md.contains("hi there"));
    }

    #[test]
    fn html_escapes_special_characters() {
        let export = SessionExport::new(
            "T",
            vec![text_message(MessageRole::User, "<script>alert(1)</script>")],
        );
        let html = export.to_html();
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(!html.contains("<script>alert(1)"));
    }

    #[test]
    fn thinking_is_rendered_as_collapsible() {
        let mut message = text_message(MessageRole::Assistant, "answer");
        message.thinking = Some("secret reasoning".to_string());
        let md = SessionExport::new("T", vec![message]).to_markdown();
        assert!(md.contains("thinking"));
        assert!(md.contains("secret reasoning"));
    }

    #[test]
    fn tool_use_block_is_rendered() {
        let message = Message {
            id: "m".to_string(),
            role: MessageRole::Assistant,
            content: MessageContentValue::Rich(vec![MessageContent::ToolUse {
                tool_use: ToolUseContent {
                    id: "c1".to_string(),
                    name: "read_file".to_string(),
                    input: serde_json::json!({"path": "src/main.rs"}),
                    thought_signature: None,
                },
            }]),
            timestamp: 0,
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        };
        let md = SessionExport::new("T", vec![message]).to_markdown();
        assert!(md.contains("tool call: read_file"));
        assert!(md.contains("src/main.rs"));
    }

    #[test]
    fn tool_result_error_is_labelled() {
        let message = Message {
            id: "m".to_string(),
            role: MessageRole::Tool,
            content: MessageContentValue::Rich(vec![MessageContent::ToolResult {
                tool_result: ToolResultContent {
                    tool_use_id: "c1".to_string(),
                    content: "boom".to_string(),
                    blocks: None,
                    is_error: Some(true),
                },
            }]),
            timestamp: 0,
            tool_call_id: Some("c1".to_string()),
            tool_name: Some("read_file".to_string()),
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        };
        let md = SessionExport::new("T", vec![message]).to_markdown();
        assert!(md.contains("tool result (error)"));
        assert!(md.contains("boom"));
    }

    #[test]
    fn empty_session_still_has_header() {
        let export = SessionExport::new("Empty", Vec::new());
        assert!(export.to_markdown().contains("# Empty"));
        assert!(export.to_html().contains("<h1>Empty</h1>"));
    }
}
