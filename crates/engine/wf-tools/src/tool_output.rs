//! Unified tool output overflow policy: bounded inline prefixes with
//! full-text spill files readable on demand.
//!
//! Executors whose output can exceed model-friendly sizes route long text
//! through [`truncate_with_spill`]: the inline result keeps a line- and
//! byte-bounded head prefix plus a pointer marker, while the complete text
//! is written to a spill file the model can read back with the file tools.
//! Spilling is best effort: an unwritable directory degrades to plain
//! truncation and never fails the tool call. Already paged tools (file
//! reads, shell session windows) stay exempt by construction: they never
//! call this module.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;
use wf_types::message::{
    FileContent, FileSource, ImageUrlContent, InputAudioContent, Message, MessageContent,
    MessageContentValue, MessageRole, ToolResultContent,
};
use wf_types::tool::ToolExecutionResult;

/// Maximum inline lines kept from an overflowing output.
pub const MAX_OUTPUT_LINES: usize = 2000;
/// Maximum inline bytes kept from an overflowing output.
pub const MAX_OUTPUT_BYTES: usize = 50 * 1024;

/// Message metadata key marking a truncated tool result.
pub const TRUNCATED_METADATA_KEY: &str = "truncated";
/// Message metadata key carrying the spilled full-output path.
pub const OUTPUT_PATH_METADATA_KEY: &str = "output_path";

/// Subdirectory (under the volatile tmp root) holding spilled outputs.
pub const SPILL_SUBDIR: &str = "tool-output";

static SPILL_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Outcome of [`truncate_with_spill`].
pub struct SpillOutcome {
    /// Inline text: the original when within limits, otherwise the bounded
    /// prefix plus a pointer marker.
    pub kept_text: String,
    /// Spill file holding the full text. `None` when within limits or when
    /// spilling failed (plain truncation).
    pub spilled_path: Option<PathBuf>,
    /// Total line count of the full text.
    pub total_lines: usize,
    /// Whether the inline text was shortened.
    pub truncated: bool,
}

/// Resolve the spill directory: the execution workdir's volatile tmp tree
/// when known (readable back through the file tools under the same scope),
/// otherwise the process temp directory.
pub fn resolve_spill_dir(workdir: Option<&str>) -> PathBuf {
    match workdir {
        Some(root) => Path::new(root).join(".wf").join("tmp").join(SPILL_SUBDIR),
        None => std::env::temp_dir().join("wf-tool-output"),
    }
}

/// Truncate `text` to the unified limits, spilling the full text to
/// `spill_dir` when over either limit.
pub fn truncate_with_spill(text: &str, spill_dir: &Path) -> SpillOutcome {
    let total_lines = text.lines().count().max(1);
    if text.lines().count() <= MAX_OUTPUT_LINES && text.len() <= MAX_OUTPUT_BYTES {
        return SpillOutcome {
            kept_text: text.to_string(),
            spilled_path: None,
            total_lines,
            truncated: false,
        };
    }

    let (kept, kept_lines) = bounded_prefix(text);
    let spilled_path = spill_full_text(text, spill_dir);
    let kept_text = format!(
        "{kept}\n{}",
        spill_marker(kept_lines, total_lines, spilled_path.as_deref())
    );
    SpillOutcome {
        kept_text,
        spilled_path,
        total_lines,
        truncated: true,
    }
}

/// Truncate to a caller-provided character budget while keeping the unified
/// line and byte limits. The complete text is spilled before truncation.
pub fn truncate_with_char_budget(
    text: &str,
    max_chars: Option<usize>,
    spill_dir: &Path,
) -> SpillOutcome {
    let Some(limit) = max_chars else {
        return truncate_with_spill(text, spill_dir);
    };
    if text.chars().count() <= limit {
        return truncate_with_spill(text, spill_dir);
    }
    // Apply the character budget first, then the shared line/byte bounds so a
    // generous character budget cannot bypass the unified overflow limits.
    let head: String = text.chars().take(limit).collect();
    let (kept, kept_lines) = bounded_prefix(&head);
    let total_lines = text.lines().count().max(1);
    let spilled_path = spill_full_text(text, spill_dir);
    let kept_text = format!(
        "{kept}\n{}",
        spill_marker(kept_lines, total_lines, spilled_path.as_deref())
    );
    SpillOutcome {
        kept_text,
        spilled_path,
        total_lines,
        truncated: true,
    }
}

/// Bounded inline prefix shared by every overflow path. When the first line
/// alone exceeds the byte budget, keep a char-boundary prefix instead of
/// emitting an empty body.
fn bounded_prefix(text: &str) -> (String, usize) {
    let mut kept = String::new();
    let mut kept_lines = 0usize;
    for line in text.lines() {
        let separator = usize::from(kept_lines > 0);
        if kept_lines >= MAX_OUTPUT_LINES || kept.len() + separator + line.len() > MAX_OUTPUT_BYTES
        {
            break;
        }
        if kept_lines > 0 {
            kept.push('\n');
        }
        kept.push_str(line);
        kept_lines += 1;
    }
    if kept.is_empty() {
        if let Some(first) = text.lines().next() {
            let budget = MAX_OUTPUT_BYTES.saturating_sub('…'.len_utf8());
            let mut end = first.len().min(budget);
            while end > 0 && !first.is_char_boundary(end) {
                end -= 1;
            }
            if end > 0 {
                kept.push_str(&first[..end]);
                kept.push('…');
                kept_lines = 1;
            }
        }
    }
    (kept, kept_lines)
}

/// Pointer marker appended to a truncated prefix.
pub fn spill_marker(kept_lines: usize, total_lines: usize, path: Option<&Path>) -> String {
    match path {
        Some(path) => format!(
            "[showing lines 1-{kept_lines} of {total_lines}; full output saved to {}]",
            path.display()
        ),
        None => {
            format!("[showing lines 1-{kept_lines} of {total_lines}; full output not retained]")
        }
    }
}

fn spill_full_text(text: &str, spill_dir: &Path) -> Option<PathBuf> {
    if std::fs::create_dir_all(spill_dir).is_err() {
        return None;
    }
    let id = SPILL_COUNTER.fetch_add(1, Ordering::Relaxed);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let name = format!(
        "tool_{:012x}.txt",
        (stamp.wrapping_add(id as u128)) & 0xffff_ffff_ffff
    );
    let path = spill_dir.join(name);
    std::fs::write(&path, text).ok()?;
    Some(path)
}

/// Copy overflow metadata onto an execution result.
pub fn apply_overflow_metadata(
    result: &mut wf_types::tool::ToolExecutionResult,
    outcome: &SpillOutcome,
) {
    if outcome.spilled_path.is_none()
        && outcome.kept_text.len() <= MAX_OUTPUT_BYTES
        && outcome.total_lines <= MAX_OUTPUT_LINES
    {
        return;
    }
    result.spill = match outcome.spilled_path.as_ref() {
        Some(path) => wf_types::tool::execution::OverflowSpill::spilled(
            path.to_string_lossy().to_string(),
        ),
        None => wf_types::tool::execution::OverflowSpill::truncated(),
    };
}

/// Attach overflow metadata to a tool result message.
///
/// Payload-embedded spill signals stay readable without a registry lookup.
/// A remote payload keeps its pointer inside the payload for backend fetch
/// and only promotes the truncation signal, so the structured pointer
/// never becomes a local path. A local payload promotes both.
pub fn apply_overflow_message_metadata(
    metadata: &mut Option<wf_types::Metadata>,
    result: &wf_types::tool::ToolExecutionResult,
) {
    let mut truncated = result.spill.is_truncated();
    let mut owned_path = result.spill.output_path.clone();
    if !truncated {
        if let Some(payload) = result.result.as_ref() {
            let lifted = payload_spill_signal(payload);
            if lifted.is_truncated() {
                truncated = true;
                if owned_path.is_none() {
                    owned_path = lifted.output_path;
                }
            }
        }
    }
    if !truncated {
        return;
    }
    let map = metadata.get_or_insert_with(Default::default);
    map.insert(
        TRUNCATED_METADATA_KEY.to_string(),
        serde_json::Value::Bool(true),
    );
    if let Some(path) = owned_path.as_deref() {
        map.insert(
            OUTPUT_PATH_METADATA_KEY.to_string(),
            serde_json::Value::String(path.to_string()),
        );
    }
}

/// Lift a payload-embedded overflow signal into the structured outcome.
/// Remote payloads promote only the truncation marker; their pointer stays
/// inside the payload for backend fetch and never becomes a local path.
/// Local payloads promote both marker and path.
pub fn payload_spill_signal(payload: &serde_json::Value) -> wf_types::tool::execution::OverflowSpill {
    use wf_types::tool::execution::OverflowSpill;
    let Some(object) = payload.as_object() else {
        return OverflowSpill::default();
    };
    let truncated = object
        .get("truncated")
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
        || object
            .get("content_truncated")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
    if !truncated {
        return OverflowSpill::default();
    }
    let is_remote = object
        .get("remote")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    if is_remote {
        return OverflowSpill::truncated();
    }
    let local_path = ["output_path", "outputPath", "content_path"]
        .into_iter()
        .filter_map(|key| object.get(key))
        .filter_map(|value| value.as_str())
        .find(|path| !path.is_empty())
        .map(str::to_string);
    match local_path {
        Some(path) => OverflowSpill::spilled(path),
        None => OverflowSpill::truncated(),
    }
}

/// Remove payload-embedded server pointers before a payload crosses the API
/// boundary. Truncation markers stay; only path fields are removed.
pub fn strip_payload_spill_pointers(payload: &mut serde_json::Value) {
    let Some(object) = payload.as_object_mut() else {
        return;
    };
    for key in ["output_path", "outputPath", "content_path"] {
        object.remove(key);
    }
}

/// Build the tool message for an execution result.
///
/// Text-only results stay plain text; results carrying images, audio, files,
/// resources or structured data become a rich tool result so the blocks reach
/// the model instead of being flattened or dropped.
pub fn message_from_execution(
    tool_call_id: &str,
    tool_name: &str,
    result: &ToolExecutionResult,
) -> Message {
    let mut truncated = result.spill.truncated;
    let mut owned_path = result.spill.output_path.clone();
    if truncated != Some(true) {
        if let Some(payload) = result.result.as_ref() {
            let lifted = payload_spill_signal(payload);
            if lifted.is_truncated() {
                truncated = lifted.truncated;
                if owned_path.is_none() {
                    owned_path = lifted.output_path;
                }
            }
        }
    }
    message_from_result_value_with_overflow(
        tool_call_id,
        tool_name,
        result.result.as_ref(),
        result.success,
        result.error.as_deref(),
        truncated,
        owned_path.as_deref(),
    )
}

/// Build a tool message from a raw result payload. Used by replay paths that
/// store only the value, so cached rich results keep their blocks too.
pub fn message_from_result_value(
    tool_call_id: &str,
    tool_name: &str,
    result: Option<&Value>,
    success: bool,
    error: Option<&str>,
) -> Message {
    message_from_result_value_with_overflow(
        tool_call_id,
        tool_name,
        result,
        success,
        error,
        None,
        None,
    )
}

/// Build a tool message while restoring cached overflow metadata.
pub fn message_from_result_value_with_overflow(
    tool_call_id: &str,
    tool_name: &str,
    result: Option<&Value>,
    success: bool,
    error: Option<&str>,
    truncated: Option<bool>,
    output_path: Option<&str>,
) -> Message {
    let (mut blocks, mut text) = match result {
        Some(value) => content_blocks(value),
        None => (Vec::new(), String::new()),
    };
    if text.trim().is_empty() {
        if let Some(error) = error.filter(|error| !error.is_empty()) {
            blocks.push(MessageContent::Text {
                text: error.to_string(),
            });
            text = error.to_string();
        }
    }

    let has_non_text = blocks
        .iter()
        .any(|block| !matches!(block, MessageContent::Text { .. }));
    let content = if !has_non_text {
        let joined = blocks
            .iter()
            .filter_map(|block| match block {
                MessageContent::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        MessageContentValue::Text(if joined.is_empty() { text } else { joined })
    } else {
        let fallback = if text.is_empty() {
            media_label(&blocks)
        } else {
            text
        };
        MessageContentValue::Rich(vec![MessageContent::ToolResult {
            tool_result: ToolResultContent {
                tool_use_id: tool_call_id.to_string(),
                content: fallback,
                blocks: Some(blocks),
                is_error: Some(!success),
            },
        }])
    };

    let mut metadata = (!success)
        .then(|| std::collections::HashMap::from([("is_error".to_string(), Value::Bool(true))]));
    if truncated == Some(true) {
        let map = metadata.get_or_insert_with(Default::default);
        map.insert(
            TRUNCATED_METADATA_KEY.to_string(),
            serde_json::Value::Bool(true),
        );
        if let Some(path) = output_path {
            map.insert(
                OUTPUT_PATH_METADATA_KEY.to_string(),
                serde_json::Value::String(path.to_string()),
            );
        }
    }

    Message {
        id: wf_types::Id::new(),
        role: MessageRole::Tool,
        content,
        timestamp: wf_common::now(),
        tool_call_id: Some(tool_call_id.to_string()),
        tool_name: Some(tool_name.to_string()),
        tool_calls: None,
        thinking: None,
        thinking_signature: None,
        metadata,
    }
}

fn content_blocks(value: &Value) -> (Vec<MessageContent>, String) {
    match value {
        Value::String(text) => (
            vec![MessageContent::Text { text: text.clone() }],
            text.clone(),
        ),
        Value::Object(map) => {
            if let Some(items) = map.get("content").and_then(Value::as_array) {
                let (mut blocks, mut texts) = mcp_content_blocks(items);
                append_structured_content(map, &mut blocks, &mut texts);
                return (blocks, texts.join("\n"));
            }
            if let Some(items) = map.get("contents").and_then(Value::as_array) {
                return resource_content_blocks(items);
            }
            let text = pretty_json(value);
            (vec![MessageContent::Text { text: text.clone() }], text)
        }
        Value::Null => (Vec::new(), String::new()),
        other => {
            let text = other.to_string();
            (vec![MessageContent::Text { text: text.clone() }], text)
        }
    }
}

fn mcp_content_blocks(items: &[Value]) -> (Vec<MessageContent>, Vec<String>) {
    let mut blocks = Vec::new();
    let mut texts = Vec::new();
    for item in items {
        match item.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    push_text(&mut blocks, &mut texts, text.to_string());
                } else {
                    push_unknown(&mut blocks, &mut texts, item);
                }
            }
            Some("image") => match (
                item.get("mimeType").and_then(Value::as_str),
                item.get("data").and_then(Value::as_str),
            ) {
                (Some(mime), Some(data)) => blocks.push(image_block(mime, data)),
                _ => push_unknown(&mut blocks, &mut texts, item),
            },
            Some("audio") => match (
                item.get("mimeType").and_then(Value::as_str),
                item.get("data").and_then(Value::as_str),
            ) {
                (Some(mime), Some(data)) => blocks.push(audio_block(mime, data)),
                _ => push_unknown(&mut blocks, &mut texts, item),
            },
            Some("resource") => {
                let resource = item.get("resource").unwrap_or(item);
                push_resource(resource, &mut blocks, &mut texts);
            }
            Some("resource_link") => {
                let uri = item.get("uri").and_then(Value::as_str).unwrap_or("");
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("resource");
                push_text(
                    &mut blocks,
                    &mut texts,
                    format!("[resource link: {name} ({uri})]"),
                );
            }
            _ => push_unknown(&mut blocks, &mut texts, item),
        }
    }
    (blocks, texts)
}

fn resource_content_blocks(items: &[Value]) -> (Vec<MessageContent>, String) {
    let mut blocks = Vec::new();
    let mut texts = Vec::new();
    for item in items {
        push_resource(item, &mut blocks, &mut texts);
    }
    (blocks, texts.join("\n"))
}

fn push_resource(resource: &Value, blocks: &mut Vec<MessageContent>, texts: &mut Vec<String>) {
    let uri = resource.get("uri").and_then(Value::as_str).unwrap_or("");
    let mime = resource
        .get("mimeType")
        .or_else(|| resource.get("mime_type"))
        .and_then(Value::as_str);
    if let Some(text) = resource.get("text").and_then(Value::as_str) {
        push_text(blocks, texts, text.to_string());
        return;
    }
    if let Some(blob) = resource.get("blob").and_then(Value::as_str) {
        match mime {
            Some(mime) if mime.starts_with("image/") => blocks.push(image_block(mime, blob)),
            Some(mime) if mime.starts_with("audio/") => blocks.push(audio_block(mime, blob)),
            Some(mime) => blocks.push(file_block(mime, blob, resource_filename(uri))),
            None => blocks.push(file_block(
                "application/octet-stream",
                blob,
                resource_filename(uri),
            )),
        }
        return;
    }
    if let Some(raw) = resource.get("raw") {
        let text = pretty_json(raw);
        push_text(blocks, texts, text);
        return;
    }
    push_text(blocks, texts, format!("[resource: {uri}]"));
}

fn append_structured_content(
    map: &serde_json::Map<String, Value>,
    blocks: &mut Vec<MessageContent>,
    texts: &mut Vec<String>,
) {
    if let Some(structured) = map.get("structuredContent") {
        let text = format!("[structured content]\n{}", pretty_json(structured));
        push_text(blocks, texts, text);
    }
}

fn push_text(blocks: &mut Vec<MessageContent>, texts: &mut Vec<String>, text: String) {
    texts.push(text.clone());
    blocks.push(MessageContent::Text { text });
}

fn push_unknown(blocks: &mut Vec<MessageContent>, texts: &mut Vec<String>, value: &Value) {
    let raw = pretty_json(value);
    push_text(blocks, texts, format!("[unsupported MCP content]\n{raw}"));
}

fn image_block(mime: &str, data: &str) -> MessageContent {
    let url = if data.starts_with("data:") {
        data.to_string()
    } else {
        format!("data:{mime};base64,{data}")
    };
    MessageContent::ImageUrl {
        image_url: ImageUrlContent {
            url,
            detail: None,
            file_id: None,
        },
    }
}

fn audio_block(mime: &str, data: &str) -> MessageContent {
    let normalized = mime.to_ascii_lowercase();
    let format = if normalized.contains("wav") {
        Some("wav")
    } else if normalized.contains("mpeg") || normalized.contains("mp3") {
        Some("mp3")
    } else {
        None
    };
    match format {
        Some(format) => MessageContent::InputAudio {
            input_audio: InputAudioContent {
                data: data.to_string(),
                format: format.to_string(),
            },
        },
        None => file_block(mime, data, None),
    }
}

fn file_block(mime: &str, data: &str, filename: Option<String>) -> MessageContent {
    MessageContent::FileInput {
        file: FileContent {
            source: FileSource::Base64 {
                media_type: mime.to_string(),
                data: data.to_string(),
            },
            filename,
            detail: None,
            citations_enabled: None,
            context: None,
        },
    }
}

fn resource_filename(uri: &str) -> Option<String> {
    uri.rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

fn media_label(blocks: &[MessageContent]) -> String {
    let images = blocks
        .iter()
        .filter(|block| matches!(block, MessageContent::ImageUrl { .. }))
        .count();
    let files = blocks
        .iter()
        .filter(|block| matches!(block, MessageContent::FileInput { .. }))
        .count();
    let audio = blocks
        .iter()
        .filter(|block| matches!(block, MessageContent::InputAudio { .. }))
        .count();
    let mut parts = Vec::new();
    if images > 0 {
        parts.push(format!("{images} image(s)"));
    }
    if audio > 0 {
        parts.push(format!("{audio} audio block(s)"));
    }
    if files > 0 {
        parts.push(format!("{files} file(s)"));
    }
    if parts.is_empty() {
        "[tool returned no content]".to_string()
    } else {
        format!("[tool returned {}]", parts.join(", "))
    }
}

fn pretty_json(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_text_passes_through_without_spill() {
        let dir = std::env::temp_dir().join("wf-spill-test-passthrough");
        let outcome = truncate_with_spill("hello\nworld", &dir);
        assert_eq!(outcome.kept_text, "hello\nworld");
        assert!(outcome.spilled_path.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn long_text_spills_and_keeps_pointer() {
        let dir = std::env::temp_dir().join("wf-spill-test-overflow");
        let _ = std::fs::remove_dir_all(&dir);
        let text = "line\n".repeat(5000);
        let outcome = truncate_with_spill(&text, &dir);
        let path = outcome.spilled_path.expect("overflow must spill");
        assert!(outcome.kept_text.contains("full output saved to"));
        assert!(outcome.kept_text.contains(&path.display().to_string()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn execution(result: Value) -> ToolExecutionResult {
        ToolExecutionResult {
            success: true,
            result: Some(result),
            error: None,
            error_code: None,
            execution_time: 0,
            retry_count: 0,
            retryable: None,
            spill: Default::default(),
        }
    }

    #[test]
    fn text_results_stay_plain_text() {
        let message = message_from_execution(
            "call_1",
            "mcp_demo__echo",
            &execution(Value::String("hello".into())),
        );
        assert_eq!(
            message.content,
            MessageContentValue::Text("hello".to_string())
        );
    }

    #[test]
    fn image_results_become_rich_tool_messages() {
        let message = message_from_execution(
            "call_1",
            "mcp_demo__screenshot",
            &execution(serde_json::json!({
                "content": [
                    {"type": "image", "mimeType": "image/png", "data": "aGVsbG8="}
                ]
            })),
        );
        let MessageContentValue::Rich(blocks) = message.content else {
            panic!("an image result must stay rich");
        };
        let MessageContent::ToolResult { tool_result } = &blocks[0] else {
            panic!("expected a tool result block");
        };
        assert_eq!(tool_result.tool_use_id, "call_1");
        assert!(tool_result.content.contains("image"));
        let rich = tool_result.blocks.as_ref().expect("rich blocks");
        assert!(matches!(
            &rich[0],
            MessageContent::ImageUrl { image_url }
                if image_url.url == "data:image/png;base64,aGVsbG8="
        ));
    }

    #[test]
    fn failed_text_results_keep_the_error_flag() {
        let mut result = execution(Value::String("boom".into()));
        result.success = false;
        let message = message_from_execution("call_1", "mcp_demo__fail", &result);
        assert_eq!(
            message
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.get("is_error")),
            Some(&Value::Bool(true))
        );
    }

    #[test]
    fn byte_limit_triggers_before_line_limit() {
        let dir = std::env::temp_dir().join("wf-spill-test-bytes");
        let _ = std::fs::remove_dir_all(&dir);
        let text = "x".repeat(MAX_OUTPUT_BYTES + 100);
        let outcome = truncate_with_spill(&text, &dir);
        assert!(outcome.spilled_path.is_some());
        assert!(outcome.kept_text.len() < text.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn single_long_line_keeps_a_prefix_instead_of_nothing() {
        let dir = std::env::temp_dir().join("wf-spill-test-single-line");
        let _ = std::fs::remove_dir_all(&dir);
        let text = "x".repeat(MAX_OUTPUT_BYTES + 100);
        let outcome = truncate_with_spill(&text, &dir);
        assert!(outcome.kept_text.starts_with('x'));
        assert!(outcome.kept_text.contains('…'));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn char_budget_still_respects_line_and_byte_limits() {
        let dir = std::env::temp_dir().join("wf-spill-test-char-budget");
        let _ = std::fs::remove_dir_all(&dir);
        let text = "line\n".repeat(MAX_OUTPUT_LINES * 2);
        let outcome = truncate_with_char_budget(&text, Some(5_000), &dir);
        let inline = outcome
            .kept_text
            .split("\n[showing")
            .next()
            .expect("inline prefix");
        assert!(inline.lines().count() <= MAX_OUTPUT_LINES);
        assert!(outcome.kept_text.len() <= MAX_OUTPUT_BYTES + 256);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn message_from_execution_carries_overflow_metadata() {
        let mut result = execution(Value::String("truncated body".into()));
        result.spill =
            wf_types::tool::execution::OverflowSpill::spilled("/tmp/spill.txt".into());
        let message = message_from_execution("call_1", "demo", &result);
        let metadata = message.metadata.expect("overflow metadata");
        assert_eq!(
            metadata.get(TRUNCATED_METADATA_KEY),
            Some(&Value::Bool(true))
        );
        assert_eq!(
            metadata.get(OUTPUT_PATH_METADATA_KEY),
            Some(&Value::String("/tmp/spill.txt".into()))
        );
    }

    #[test]
    fn cached_overflow_metadata_round_trips_through_replay_message() {
        let message = message_from_result_value_with_overflow(
            "call_1",
            "demo",
            Some(&Value::String("body".into())),
            true,
            None,
            Some(true),
            Some("/tmp/spill.txt"),
        );
        let metadata = message.metadata.expect("overflow metadata");
        assert_eq!(
            metadata.get(TRUNCATED_METADATA_KEY),
            Some(&Value::Bool(true))
        );
        assert_eq!(
            metadata.get(OUTPUT_PATH_METADATA_KEY),
            Some(&Value::String("/tmp/spill.txt".into()))
        );
    }

    #[test]
    fn payload_signal_promotes_local_paths() {
        let signal = payload_spill_signal(&serde_json::json!({
            "remote": false,
            "truncated": true,
            "content_path": "/tmp/local-spill.txt",
        }));
        assert!(signal.is_truncated());
        assert_eq!(signal.output_path.as_deref(), Some("/tmp/local-spill.txt"));
    }

    #[test]
    fn payload_signal_keeps_remote_pointer_in_payload() {
        let signal = payload_spill_signal(&serde_json::json!({
            "remote": true,
            "truncated": true,
            "output_path": "/remote/spill.txt",
        }));
        assert!(signal.is_truncated());
        assert!(signal.output_path.is_none());
    }

    #[test]
    fn payload_strip_keeps_markers_removes_paths() {
        let mut payload = serde_json::json!({
            "remote": true,
            "truncated": true,
            "content_truncated": true,
            "output_path": "/remote/spill.txt",
            "outputPath": "/remote/spill.txt",
            "content_path": "/tmp/local.txt",
        });
        strip_payload_spill_pointers(&mut payload);
        assert_eq!(payload["truncated"], serde_json::Value::Bool(true));
        assert!(payload.get("output_path").is_none());
        assert!(payload.get("outputPath").is_none());
        assert!(payload.get("content_path").is_none());
    }
}
