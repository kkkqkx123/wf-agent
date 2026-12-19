use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use wf_llm::ProfileManager;
use wf_types::llm::ToolCallProtocol;
use wf_types::workflow_execution::WorkflowGraphStructure;
use wf_types::ValidationError;

/// Extract the explicit tool call format from a node config:
/// - LLM nodes: top-level `tool_call_protocol` string
/// - AGENT_LOOP nodes: `inline_definition.config.tool_call_protocol` string
///
/// Returns `None` when the node declares no explicit format (the profile /
/// provider default then applies) or the value is not a canonical string.
fn node_tool_call_protocol(node: &wf_types::workflow_execution::WorkflowNode) -> Option<String> {
    let inner = match node.node_type.as_str() {
        "LLM" => node.inner.get("tool_call_protocol"),
        "AGENT_LOOP" => node
            .inner
            .get("inline_definition")
            .and_then(|v| v.get("config"))
            .and_then(|v| v.get("tool_call_protocol")),
        _ => return None,
    };
    inner
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_string())
}

/// Referenced profile id of an LLM or AGENT_LOOP node.
fn node_profile_id(node: &wf_types::workflow_execution::WorkflowNode) -> Option<String> {
    match node.node_type.as_str() {
        "LLM" => node.inner.get("profile_id").and_then(|v| v.as_str()),
        "AGENT_LOOP" => node
            .inner
            .get("inline_definition")
            .and_then(|v| v.get("config"))
            .and_then(|v| v.get("profile_id"))
            .and_then(|v| v.as_str()),
        _ => None,
    }
    .map(String::from)
}

/// Validate tool call protocol consistency across all LLM and AGENT_LOOP
/// nodes in the graph:
/// - explicit `tool_call_protocol` values must be recognized
/// - all nodes that declare a format must agree on the same protocol
pub fn validate_protocol_consistency(graph: &WorkflowGraphStructure) -> Vec<ValidationError> {
    validate_protocol_consistency_with(graph, None)
}

/// Profile-aware variant: additionally checks that every referenced
/// `profile_id` exists in the registered profile set and that a node's
/// explicit format is compatible with the referenced profile's format.
pub fn validate_protocol_consistency_with(
    graph: &WorkflowGraphStructure,
    profiles: Option<&ProfileManager>,
) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    let mut declared_formats: HashSet<ToolCallProtocol> = HashSet::new();

    for node in &graph.nodes {
        let Some(format) = node_tool_call_protocol(node) else {
            continue;
        };

        match ToolCallProtocol::from_str(&format) {
            Ok(parsed) => {
                declared_formats.insert(parsed);
            }
            Err(_) => {
                errors.push(ValidationError::new(
                    format!("nodes.{}.config.tool_call_protocol", node.id),
                    format!(
                        "Node '{}' ({}) has unsupported tool_call_protocol '{}', expected one of {}",
                        node.id,
                        node.node_type,
                        format,
                        ToolCallProtocol::ALL
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ));
            }
        }
    }

    if declared_formats.len() > 1 {
        let mut formats: Vec<String> = declared_formats.iter().map(ToString::to_string).collect();
        formats.sort();
        errors.push(ValidationError::new(
            "nodes",
            format!(
                "Inconsistent tool call protocols across workflow nodes: {}. All nodes that reference LLM profiles should use the same protocol",
                formats.join(", ")
            ),
        ));
    }

    if let Some(registry) = profiles {
        errors.extend(validate_profile_references(graph, registry));
        errors.extend(validate_node_profile_compatibility(graph, registry));
    }

    errors
}

/// Every profile_id referenced by an LLM or AGENT_LOOP node must resolve.
fn validate_profile_references(
    graph: &WorkflowGraphStructure,
    profiles: &ProfileManager,
) -> Vec<ValidationError> {
    let mut errors = Vec::new();

    for node in &graph.nodes {
        let Some(profile_id) = node_profile_id(node) else {
            continue;
        };
        if profiles.get(&profile_id).is_none() {
            errors.push(ValidationError::new(
                format!("nodes.{}.config.profile_id", node.id),
                format!(
                    "Node '{}' ({}) references profile '{}' which is not registered",
                    node.id, node.node_type, profile_id
                ),
            ));
        }
    }

    errors
}

/// Whether a tool-call format belongs to the JSON family. The two
/// JSON formats are mutually compatible for validation purposes: a
/// node pinned to one against a profile configured for the other
/// still produces parseable tool calls, so validators treat the
/// pairing as a warning (reference closure) or no issue (protocol
/// consistency), never as a hard incompatibility.
pub(crate) fn is_json_tool_call_format(format: &ToolCallProtocol) -> bool {
    matches!(
        format,
        ToolCallProtocol::JsonWrapped | ToolCallProtocol::JsonRaw
    )
}

/// A node with an explicit format must be compatible with the format the
/// referenced profile is configured for (same rule as the runtime merge).
fn validate_node_profile_compatibility(
    graph: &WorkflowGraphStructure,
    profiles: &ProfileManager,
) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    let profiles_by_id: HashMap<String, wf_types::llm::LlmProfile> = profiles
        .list()
        .into_iter()
        .map(|p| (p.id.clone(), p))
        .collect();

    for node in &graph.nodes {
        let Some(profile_id) = node_profile_id(node) else {
            continue;
        };
        let Some(node_format) =
            node_tool_call_protocol(node).and_then(|f| ToolCallProtocol::from_str(&f).ok())
        else {
            continue;
        };

        let Some(profile) = profiles_by_id.get(&profile_id) else {
            continue;
        };
        let Some(profile_format) = profile
            .tool_call_protocol
            .as_ref()
            .map(|config| config.format.clone())
        else {
            continue;
        };

        let both_json =
            is_json_tool_call_format(&node_format) && is_json_tool_call_format(&profile_format);
        if node_format != profile_format && !both_json {
            errors.push(ValidationError::new(
                format!("nodes.{}.config.tool_call_protocol", node.id),
                format!(
                    "Node '{}' tool call format \"{}\" is incompatible with profile '{}' format \"{}\"",
                    node.id, node_format, profile_id, profile_format
                ),
            ));
        }
    }

    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::workflow_execution::WorkflowNode;

    fn node(id: &str, node_type: &str, inner: serde_json::Value) -> WorkflowNode {
        WorkflowNode {
            id: id.to_string(),
            name: Some(id.to_string()),
            node_type: node_type.to_string(),
            inner,
        }
    }

    fn agent_loop_node(id: &str, format: &str) -> WorkflowNode {
        node(
            id,
            "AGENT_LOOP",
            serde_json::json!({
                "inline_definition": {
                    "id": id,
                    "name": id,
                    "config": {
                        "profile_id": "mock",
                        "tool_call_protocol": format,
                    }
                }
            }),
        )
    }

    fn graph_with(nodes: Vec<WorkflowNode>) -> WorkflowGraphStructure {
        WorkflowGraphStructure {
            nodes,
            edges: vec![],
            start_node_id: None,
            end_node_ids: vec![],
            error_default: None,
        }
    }

    fn profile(id: &str, format: Option<&str>) -> wf_types::llm::LlmProfile {
        wf_types::llm::LlmProfile {
            id: id.to_string(),
            name: id.to_string(),
            format: wf_types::llm::LlmFormat::OpenaiChat,
            provider_id: None,
            model: "mock-model".to_string(),
            supported_thinking_levels: Vec::new(),
            api_key: None,
            base_url: None,
            request_limits: None,
            generation: None,
            timeout: None,
            max_retries: None,
            retry_delay: None,
            headers: None,
            metadata: None,
            tool_call_protocol: format
                .map(|f| wf_types::llm::ToolCallProtocolConfig::from_protocol_str(f).unwrap()),
            custom_body: None,
            custom_body_enabled: None,
            query_params: None,
            stream_options: None,
            context_window_size: None,
            max_output_tokens: None,
            proxy: None,
            no_proxy: None,
            circuit_breaker: None,
            prompt_caching: None,
            token_estimation: None,
            auth: None,
            compat: None,
            identity: None,
            transport: None,
            ws: None,
            env: None,
        }
    }

    fn registry(profiles: Vec<wf_types::llm::LlmProfile>) -> ProfileManager {
        let reg = ProfileManager::new();
        for p in profiles {
            let _ = reg.register(p);
        }
        reg
    }

    #[test]
    fn consistent_formats_pass() {
        let g = graph_with(vec![
            node(
                "l1",
                "LLM",
                serde_json::json!({"tool_call_protocol": "native"}),
            ),
            agent_loop_node("a1", "native"),
        ]);
        assert!(validate_protocol_consistency(&g).is_empty());
    }

    #[test]
    fn object_tool_call_protocol_is_not_canonical() {
        let g = graph_with(vec![node(
            "l1",
            "LLM",
            serde_json::json!({"toolCallProtocol": {"format": "native"}}),
        )]);
        assert!(
            validate_protocol_consistency(&g).is_empty(),
            "non-canonical toolCallProtocol object must be ignored"
        );
    }

    #[test]
    fn agent_loop_top_level_format_is_ignored() {
        let g = graph_with(vec![node(
            "a1",
            "AGENT_LOOP",
            serde_json::json!({"tool_call_protocol": "xml"}),
        )]);
        assert!(
            validate_protocol_consistency(&g).is_empty(),
            "AGENT_LOOP tool_call_protocol lives in inline_definition.config"
        );
    }

    #[test]
    fn inconsistent_formats_are_rejected() {
        let g = graph_with(vec![
            node(
                "l1",
                "LLM",
                serde_json::json!({"tool_call_protocol": "native"}),
            ),
            agent_loop_node("a1", "xml"),
        ]);
        let errors = validate_protocol_consistency(&g);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.contains("Inconsistent"));
    }

    #[test]
    fn unknown_format_is_rejected() {
        let g = graph_with(vec![node(
            "l1",
            "LLM",
            serde_json::json!({"tool_call_protocol": "yaml"}),
        )]);
        let errors = validate_protocol_consistency(&g);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.contains("unsupported"));
    }

    #[test]
    fn nodes_without_explicit_format_are_ignored() {
        let g = graph_with(vec![
            node("l1", "LLM", serde_json::json!({"profile_id": "mock"})),
            node("v1", "VARIABLE", serde_json::json!({})),
        ]);
        assert!(validate_protocol_consistency(&g).is_empty());
    }

    #[test]
    fn unknown_agent_loop_format_is_rejected() {
        let g = graph_with(vec![agent_loop_node("a1", "yaml")]);
        let errors = validate_protocol_consistency(&g);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.contains("unsupported"));
    }

    #[test]
    fn missing_profile_reference_is_rejected() {
        let reg = registry(vec![profile("known", None)]);
        let g = graph_with(vec![node(
            "l1",
            "LLM",
            serde_json::json!({"profile_id": "ghost"}),
        )]);
        let errors = validate_protocol_consistency_with(&g, Some(&reg));
        assert_eq!(errors.len(), 1);
        assert!(errors[0]
            .message
            .contains("'ghost' which is not registered"));

        // Registered reference passes.
        let g = graph_with(vec![node(
            "l1",
            "LLM",
            serde_json::json!({"profile_id": "known"}),
        )]);
        assert!(validate_protocol_consistency_with(&g, Some(&reg)).is_empty());
    }

    #[test]
    fn agent_loop_profile_reference_checked() {
        let reg = registry(vec![profile("known", None)]);
        let g = graph_with(vec![node(
            "a1",
            "AGENT_LOOP",
            serde_json::json!({
                "inline_definition": {
                    "id": "a1",
                    "name": "a1",
                    "config": {"profile_id": "ghost"}
                }
            }),
        )]);
        let errors = validate_protocol_consistency_with(&g, Some(&reg));
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.contains("'ghost'"));
    }

    #[test]
    fn node_format_must_be_compatible_with_profile_format() {
        let reg = registry(vec![profile("xml-profile", Some("xml"))]);
        let g = graph_with(vec![node(
            "l1",
            "LLM",
            serde_json::json!({"profile_id": "xml-profile", "tool_call_protocol": "native"}),
        )]);
        let errors = validate_protocol_consistency_with(&g, Some(&reg));
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.contains("incompatible"));

        // Matching node format passes.
        let g = graph_with(vec![node(
            "l1",
            "LLM",
            serde_json::json!({"profile_id": "xml-profile", "tool_call_protocol": "xml"}),
        )]);
        assert!(validate_protocol_consistency_with(&g, Some(&reg)).is_empty());
    }

    #[test]
    fn json_formats_are_mutually_compatible() {
        let reg = registry(vec![profile("json-profile", Some("json_wrapped"))]);
        let g = graph_with(vec![node(
            "l1",
            "LLM",
            serde_json::json!({"profile_id": "json-profile", "tool_call_protocol": "json_raw"}),
        )]);
        assert!(validate_protocol_consistency_with(&g, Some(&reg)).is_empty());
    }
}
