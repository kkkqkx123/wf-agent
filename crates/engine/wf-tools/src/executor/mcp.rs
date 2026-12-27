use async_trait::async_trait;
use serde_json::Value;
use std::sync::Arc;
use std::time::Instant;

use crate::error::{ToolError, ToolResult};
use crate::executor::base::BaseExecutor;
use crate::executor::trait_def::{ToolExecutionContext, ToolExecutor};
use crate::mcp::analytics::McpUsageAnalytics;
use crate::tool_output::{apply_overflow_metadata, resolve_spill_dir, truncate_with_spill};
use wf_types::tool::execution::OverflowSpill;
use wf_types::tool::ToolExecutionOptions;
use wf_types::tool::ToolExecutionResult;
use wf_types::tool::DEFAULT_TOOL_TIMEOUT_MS;

pub const USE_MCP_TOOL_ID: &str = "use_mcp";

pub struct McpExecutor {
    server_name: String,
    connection_manager: Option<crate::mcp::connection::McpConnectionManager>,
    analytics: Option<Arc<McpUsageAnalytics>>,
}

impl McpExecutor {
    pub fn new(server_name: impl Into<String>) -> Self {
        Self {
            server_name: server_name.into(),
            connection_manager: None,
            analytics: None,
        }
    }

    pub fn with_connection_manager(
        mut self,
        manager: crate::mcp::connection::McpConnectionManager,
    ) -> Self {
        self.connection_manager = Some(manager);
        self
    }

    pub fn with_analytics(mut self, analytics: Arc<McpUsageAnalytics>) -> Self {
        self.analytics = Some(analytics);
        self
    }

    pub fn from_tool_config(tool: &wf_types::tool::Tool) -> ToolResult<Self> {
        // The server_name may be absent for the generic `use_mcp` tool: it
        // is then resolved from the call parameters at execution time.
        let server_name = tool
            .config
            .as_ref()
            .and_then(|config| config.get("server_name"))
            .and_then(|v| v.as_str())
            .unwrap_or_default();

        Ok(Self::new(server_name))
    }
}

fn file_uri_path(uri: &str) -> Option<String> {
    let stripped = uri.strip_prefix("file://")?;
    if stripped.starts_with('/') {
        Some(stripped.to_string())
    } else {
        Some(format!("/{stripped}"))
    }
}

fn ensure_mcp_uri_in_scope(
    tool_name: &str,
    uri: &str,
    context: &ToolExecutionContext,
) -> Result<(), ToolError> {
    use crate::scope_gate::{check_path_bounds, PathVerdict};
    let Some(scope) = context.file_scope.as_ref() else {
        return Ok(());
    };
    if !scope.enabled {
        return Ok(());
    }
    let Some(raw) = file_uri_path(uri) else {
        return Ok(());
    };
    let candidate = std::path::Path::new(&raw);
    let resolved = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else if let Some(workdir) = scope.workdir.as_ref() {
        std::path::Path::new(workdir).join(candidate)
    } else {
        return Err(ToolError::scope_violation(
            tool_name,
            format!(
                "resource '{uri}' outside allowed read prefixes: relative resource without base."
            ),
        ));
    };
    if !resolved.is_absolute() {
        return Err(ToolError::scope_violation(
            tool_name,
            format!(
                "resource '{uri}' outside allowed read prefixes: relative resource without base."
            ),
        ));
    }
    let bounds: Vec<String> = scope
        .read_prefixes
        .iter()
        .chain(scope.untracked_write_prefixes.iter())
        .cloned()
        .collect();
    match check_path_bounds(&resolved, &bounds) {
        PathVerdict::Inside(_) => Ok(()),
        PathVerdict::Outside(_) => Err(ToolError::scope_violation(
            tool_name,
            format!("resource '{uri}' outside allowed read prefixes."),
        )),
        PathVerdict::Escaped(_) => Err(ToolError::scope_violation(
            tool_name,
            format!("resource '{uri}' escapes allowed read prefixes through symlink."),
        )),
    }
}

fn direct_mcp_tool_name(tool: &wf_types::tool::Tool) -> ToolResult<String> {
    tool.config
        .as_ref()
        .and_then(|config| config.get("mcp_tool_name"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| {
            ToolError::McpError(format!(
                "MCP tool '{}' is missing its server-side tool name",
                tool.id
            ))
        })
}

/// Preserve the MCP result shape instead of flattening it to text.
///
/// Text-only results keep the string form so the overflow policy still
/// applies. Results carrying images, audio, resources or structured content
/// stay structured so the message builder can emit rich content blocks.
fn normalize_tool_result(result: &Value) -> Value {
    let Some(map) = result.as_object() else {
        return result.clone();
    };
    let content = map
        .get("content")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let structured = map.get("structuredContent");
    let is_error = map.get("isError");
    if map.get("content").is_none() && structured.is_none() && is_error.is_none() {
        return result.clone();
    }

    let has_rich_content = structured.is_some()
        || content
            .iter()
            .any(|item| item.get("type").and_then(Value::as_str) != Some("text"));
    if !has_rich_content {
        let text = content
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n\n");
        return Value::String(text);
    }

    let mut normalized = serde_json::Map::new();
    normalized.insert("content".into(), Value::Array(content));
    if let Some(structured) = structured {
        normalized.insert("structuredContent".into(), structured.clone());
    }
    if let Some(is_error) = is_error {
        normalized.insert("isError".into(), is_error.clone());
    }
    Value::Object(normalized)
}

/// Resource reads keep text-only payloads as strings and preserve blobs or
/// unknown variants as structured content.
fn normalize_resource_result(result: &wf_types::tool::McpResourceReadResult) -> Value {
    let has_structured = result
        .contents
        .iter()
        .any(|item| item.blob.is_some() || item.raw.is_some());
    if !has_structured {
        let text = result
            .contents
            .iter()
            .filter_map(|item| item.text.as_deref())
            .collect::<Vec<_>>()
            .join("\n\n");
        return Value::String(text);
    }
    serde_json::to_value(result).unwrap_or_else(|_| Value::String(String::new()))
}

/// Text used for a server-reported error or a text preview.
fn text_summary(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Object(map) => {
            if let Some(content) = map.get("content").and_then(Value::as_array) {
                let text = content
                    .iter()
                    .filter_map(|item| item.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                if !text.is_empty() {
                    return text;
                }
            }
            if let Some(contents) = map.get("contents").and_then(Value::as_array) {
                let text = contents
                    .iter()
                    .filter_map(|item| item.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                if !text.is_empty() {
                    return text;
                }
            }
            if map.contains_key("content") || map.contains_key("contents") {
                return "[MCP tool reported an error without text content]".to_string();
            }
            serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
        }
        _ => value.to_string(),
    }
}

#[async_trait]
impl ToolExecutor for McpExecutor {
    async fn execute(
        &self,
        tool: &wf_types::tool::Tool,
        parameters: &Value,
        options: &ToolExecutionOptions,
        context: &ToolExecutionContext,
    ) -> ToolResult<ToolExecutionResult> {
        let start = Instant::now();
        // MCP tools are validated by their server. The local schema is a
        // prompt hint only; enforcing a lossy conversion here would reject
        // arguments the server accepts.
        if let Some(uri) = parameters.get("uri").and_then(|v| v.as_str()) {
            ensure_mcp_uri_in_scope(&tool.name, uri, context)?;
        }

        let timeout_ms = options
            .timeout
            .or(tool.default_timeout_ms)
            .unwrap_or(DEFAULT_TOOL_TIMEOUT_MS);

        let is_generic = tool.id == USE_MCP_TOOL_ID;
        let uri = parameters.get("uri").and_then(|v| v.as_str());

        let server_name: String = if is_generic {
            parameters
                .get("server_name")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .ok_or_else(|| {
                    ToolError::ValidationFailed("Missing required parameter: server_name".into())
                })?
        } else {
            self.server_name.clone()
        };

        let resolved_tool_name: String = if uri.is_none() {
            if is_generic {
                parameters
                    .get("tool_name")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .ok_or_else(|| {
                        ToolError::ValidationFailed("Missing required parameter: tool_name".into())
                    })?
            } else {
                direct_mcp_tool_name(tool)?
            }
        } else {
            String::new()
        };

        let spill_dir = resolve_spill_dir(
            context
                .file_scope
                .as_ref()
                .and_then(|scope| scope.workdir.as_deref()),
        );

        // Server-reported tool errors travel as a failure result, not as a
        // successful payload with an `Error:` prefix: the success bit, the
        // breaker and the model-visible envelope must agree.
        let mut upstream_error: Option<String> = None;
        let result = if let Some(manager) = &self.connection_manager {
            if let Some(uri) = uri {
                match manager.read_resource(&server_name, uri, timeout_ms).await {
                    Ok(resource_result) => Ok(normalize_resource_result(&resource_result)),
                    Err(e) => Err(e),
                }
            } else if is_generic {
                let args = parameters.get("arguments").cloned().unwrap_or(Value::Null);
                manager
                    .call_tool_on_server(&server_name, &resolved_tool_name, &args, timeout_ms)
                    .await
                    .map(|value| {
                        if is_error_value(&value) {
                            upstream_error = Some(text_summary(&value));
                        }
                        normalize_tool_result(&value)
                    })
            } else {
                manager
                    .call_tool_on_server(&server_name, &resolved_tool_name, parameters, timeout_ms)
                    .await
                    .map(|value| {
                        if is_error_value(&value) {
                            upstream_error = Some(text_summary(&value));
                        }
                        normalize_tool_result(&value)
                    })
            }
        } else {
            Err(ToolError::McpError(format!(
                "No connection manager for MCP server '{server_name}'"
            )))
        };

        if let Some(text) = upstream_error.clone() {
            let execution_time = start.elapsed().as_millis() as i64;
            let mut built =
                BaseExecutor::build_result(false, None, Some(text.clone()), execution_time, 0);
            built.error_code = Some(
                crate::tool_failure::ToolFailureCode::UpstreamError
                    .as_str()
                    .to_string(),
            );
            // The server ran the tool and reported a domain failure: the same
            // call reproduces it, so it is not retryable.
            built.retryable = Some(false);
            if let Some(analytics) = &self.analytics {
                analytics.record_execution(
                    &server_name,
                    &resolved_tool_name,
                    execution_time.max(0) as u64,
                    false,
                    Some(text),
                    None,
                );
            }
            return Ok(built);
        }

        // Overflow policy runs after shaping: the inline result keeps a
        // bounded prefix plus a spill pointer, the full text stays readable.
        let mut spill = None;
        let mut rich_overflow = None;
        let result = result.map(|mut value| {
            match &mut value {
                Value::String(text) => {
                    let outcome = truncate_with_spill(text, &spill_dir);
                    *text = outcome.kept_text.clone();
                    spill = Some(outcome);
                }
                Value::Object(_) => {
                    rich_overflow = Some(truncate_rich_text(&mut value, &spill_dir));
                }
                _ => {}
            }
            value
        });

        let execution_time = start.elapsed().as_millis() as i64;
        if let Some(analytics) = &self.analytics {
            match &result {
                Ok(_) => {
                    analytics.record_execution(
                        &server_name,
                        &resolved_tool_name,
                        execution_time.max(0) as u64,
                        true,
                        None,
                        None,
                    );
                }
                Err(e) => analytics.record_execution(
                    &server_name,
                    &resolved_tool_name,
                    execution_time.max(0) as u64,
                    false,
                    Some(e.to_string()),
                    None,
                ),
            }
        }

        match result {
            Ok(value) => {
                let mut built =
                    BaseExecutor::build_result(true, Some(value), None, execution_time, 0);
                if let Some(outcome) = &spill {
                    apply_overflow_metadata(&mut built, outcome);
                } else if let Some((truncated, output_path)) = rich_overflow {
                    if truncated {
                        built.spill = match output_path {
                            Some(path) => OverflowSpill::spilled(path),
                            None => OverflowSpill::truncated(),
                        };
                    }
                }
                Ok(built)
            }
            Err(e) => Ok(BaseExecutor::build_result(
                false,
                None,
                Some(e.to_string()),
                execution_time,
                0,
            )),
        }
    }

    fn executor_type(&self) -> &str {
        "mcp"
    }
}

/// Apply the overflow policy to the text blocks of a rich MCP result while
/// leaving media blocks untouched. Returns whether any block was truncated and
/// the first spill path when the full text was written out.
fn truncate_rich_text(value: &mut Value, spill_dir: &std::path::Path) -> (bool, Option<String>) {
    let mut truncated = false;
    let mut output_path = None;
    let Some(map) = value.as_object_mut() else {
        return (false, None);
    };
    for key in ["content", "contents"] {
        let Some(items) = map.get_mut(key).and_then(Value::as_array_mut) else {
            continue;
        };
        for item in items {
            let Some(object) = item.as_object_mut() else {
                continue;
            };
            let Some(Value::String(text)) = object.get_mut("text") else {
                continue;
            };
            let outcome = truncate_with_spill(text, spill_dir);
            truncated |= outcome.truncated;
            if output_path.is_none() {
                output_path = outcome
                    .spilled_path
                    .as_ref()
                    .map(|path| path.to_string_lossy().into_owned());
            }
            *text = outcome.kept_text;
        }
    }
    (truncated, output_path)
}

/// Whether the server flagged the tool result as an error.
fn is_error_value(value: &Value) -> bool {
    value
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_tool_result_text() {
        let result = serde_json::json!({
            "content": [
                {"type": "text", "text": "Hello"},
                {"type": "text", "text": "World"},
            ]
        });
        assert_eq!(
            normalize_tool_result(&result),
            Value::String("Hello\n\nWorld".into())
        );
    }

    #[test]
    fn test_rich_result_text_is_truncated_without_touching_media() {
        let dir = std::env::temp_dir().join("wf-mcp-rich-overflow");
        let _ = std::fs::remove_dir_all(&dir);
        let long = "z\n".repeat(5_000);
        let mut value = serde_json::json!({
            "content": [
                {"type": "text", "text": long},
                {"type": "image", "mimeType": "image/png", "data": "aGVsbG8="}
            ]
        });
        let (truncated, output_path) = truncate_rich_text(&mut value, &dir);
        assert!(truncated);
        assert!(output_path.is_some());
        let text = value["content"][0]["text"].as_str().expect("text block");
        assert!(text.len() < 5_000 * 2);
        assert!(text.contains("full output saved to"));
        assert_eq!(value["content"][1]["data"], "aGVsbG8=");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_normalize_tool_result_empty() {
        let result = serde_json::json!({"content": []});
        assert_eq!(normalize_tool_result(&result), Value::String(String::new()));
    }

    #[test]
    fn test_long_output_spills_with_pointer() {
        use crate::tool_output::{resolve_spill_dir, truncate_with_spill};
        let dir = resolve_spill_dir(None);
        let long = "y\n".repeat(5000);
        let result = serde_json::json!({
            "content": [
                {"type": "text", "text": long},
            ]
        });
        let full = match normalize_tool_result(&result) {
            Value::String(text) => text,
            other => panic!("text-only MCP results stay strings, got {other}"),
        };
        assert_eq!(full, long);
        let outcome = truncate_with_spill(&full, &dir);
        let path = outcome.spilled_path.expect("overflow must spill");
        assert!(outcome.kept_text.contains("full output saved to"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), full);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_direct_tool_name_requires_config() {
        let tool = wf_types::tool::Tool {
            id: "mcp_db__query".into(),
            name: "mcp_db__query".into(),
            description: "direct".into(),
            tool_type: wf_types::tool::ToolType::Mcp,
            parameters: None,
            metadata: None,
            config: None,
            enabled: Some(true),
            strict: None,
            default_timeout_ms: None,
        };
        assert!(direct_mcp_tool_name(&tool).is_err());
    }

    #[test]
    fn test_normalize_tool_result_image_is_preserved() {
        let result = serde_json::json!({
            "content": [
                {"type": "image", "mimeType": "image/png", "data": "iVBORw0KGgoAAAANSUhEUgAA"}
            ]
        });
        let normalized = normalize_tool_result(&result);
        assert_eq!(normalized["content"][0]["type"], "image");
        assert_eq!(normalized["content"][0]["mimeType"], "image/png");
        assert_eq!(normalized["content"][0]["data"], "iVBORw0KGgoAAAANSUhEUgAA");
    }

    #[test]
    fn test_normalize_tool_result_preserves_structured_content() {
        let result = serde_json::json!({
            "content": [{"type": "text", "text": "ok"}],
            "structuredContent": {"rows": 3}
        });
        let normalized = normalize_tool_result(&result);
        assert_eq!(normalized["content"][0]["text"], "ok");
        assert_eq!(normalized["structuredContent"]["rows"], 3);
    }

    #[test]
    fn test_normalize_resource_result_preserves_blob() {
        let result = wf_types::tool::McpResourceReadResult {
            contents: vec![
                wf_types::tool::McpResourceContent {
                    uri: "file:///etc/hosts".into(),
                    mime_type: Some("text/plain".into()),
                    text: Some("127.0.0.1 localhost".into()),
                    blob: None,
                    raw: None,
                },
                wf_types::tool::McpResourceContent {
                    uri: "img://logo".into(),
                    mime_type: Some("image/png".into()),
                    text: None,
                    blob: Some("iVBORw0KGgoAAAANSUhEUgAA".into()),
                    raw: None,
                },
            ],
        };
        let normalized = normalize_resource_result(&result);
        assert_eq!(normalized["contents"][0]["text"], "127.0.0.1 localhost");
        assert_eq!(
            normalized["contents"][1]["blob"],
            "iVBORw0KGgoAAAANSUhEUgAA"
        );
    }

    #[test]
    fn test_normalize_resource_result_text_stays_string() {
        let result = wf_types::tool::McpResourceReadResult {
            contents: vec![wf_types::tool::McpResourceContent {
                uri: "file:///etc/hosts".into(),
                mime_type: Some("text/plain".into()),
                text: Some("127.0.0.1 localhost".into()),
                blob: None,
                raw: None,
            }],
        };
        assert_eq!(
            normalize_resource_result(&result),
            Value::String("127.0.0.1 localhost".into())
        );
    }

    #[test]
    fn test_normalize_resource_result_empty() {
        let result = wf_types::tool::McpResourceReadResult { contents: vec![] };
        assert_eq!(
            normalize_resource_result(&result),
            Value::String(String::new())
        );
    }

    #[test]
    fn test_file_uri_outside_scope_is_rejected() {
        let root = tempfile::tempdir().unwrap();
        let root_str = root.path().to_string_lossy().to_string();
        let ctx = ToolExecutionContext::new("exec-mcp".into()).with_file_scope(Some(
            wf_types::config::file_scope::ResolvedFileScope {
                conflict_mode_overrides: Vec::new(),
                enabled: true,
                read_prefixes: vec![root_str.clone()],
                write_prefixes: vec![root_str],
                checkpoint_prefixes: vec![],
                untracked_write_prefixes: Vec::new(),
                workdir: None,
                checkpoint_ignore_patterns: Vec::new(),
                checkpoint_force_include_prefixes: Vec::new(),
            },
        ));
        let inside = format!("file://{}/doc.txt", root.path().to_string_lossy());
        ensure_mcp_uri_in_scope("read_resource", &inside, &ctx).unwrap();
        let err = ensure_mcp_uri_in_scope("read_resource", "file:///etc/passwd", &ctx)
            .expect_err("outside file uri must fail");
        assert!(err.is_scope_violation());
        ensure_mcp_uri_in_scope("read_resource", "https://example.com/doc", &ctx).unwrap();
    }
}
