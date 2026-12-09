use wf_types::tool::{Tool, ToolParameterSchema};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DescriptionStyle {
    Brief,
    Detailed,
    Markdown,
}

impl DescriptionStyle {
    /// Parse a `description_style` config value ("brief" / "detailed" /
    /// "markdown"); unknown values fall back to `Brief`.
    pub fn from_config_str(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "detailed" => Self::Detailed,
            "markdown" => Self::Markdown,
            _ => Self::Brief,
        }
    }
}

/// Options controlling the discoverable tool metadata verbosity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiscoverableMetadataOptions {
    /// Whether parameter type/required markers (and, for the Detailed /
    /// Markdown styles, parameter descriptions) are included. When `false`,
    /// the legacy names-only parameter list is emitted.
    pub include_description: bool,
    /// Verbatim style of the parameter list (ignored when
    /// `include_description` is false).
    pub description_style: DescriptionStyle,
}

impl Default for DiscoverableMetadataOptions {
    fn default() -> Self {
        Self {
            include_description: true,
            description_style: DescriptionStyle::Brief,
        }
    }
}

/// Placeholder replaced by [`inject_tool_metadata_block`], mirroring
/// the skill metadata anchor mechanism. Canonical text lives in the
/// shared template module so every injection stage references one spelling.
pub const DISCOVERABLE_TOOLS_METADATA_PLACEHOLDER: &str =
    wf_common::template::DISCOVERABLE_TOOLS_METADATA_PLACEHOLDER;

/// Style-aware generator for the metadata prompt of discoverable tools:
/// name + one-line description + typed parameter list
/// (`query(string, required)`), so the model knows what exists (and with
/// what signatures) without any schema injection.
///
/// This is the progressive-disclosure list path, separate on purpose from
/// the gateway text-mode declarations (`wf_llm::tool::protocol`, full
/// per-turn callable declarations): add new signature-list layouts here,
/// new declaration layouts there.
pub fn generate_discoverable_tools_metadata_with_options(
    tools: &[Tool],
    options: &DiscoverableMetadataOptions,
) -> String {
    let entries = generate_discoverable_tool_entries_with_options(tools, options);
    if entries.is_empty() {
        return String::new();
    }
    let mut lines = vec!["Discoverable tools:".to_string()];
    lines.extend(entries);
    lines.push("Invoke them via the general tool.".to_string());
    lines.join("\n")
}

/// Per-tool metadata lines used as the `{tool_list}` variable of the
/// discoverable metadata template. Each line carries `name(type, required)`
/// style markers (and, for the Detailed / Markdown styles, parameter
/// descriptions).
pub fn generate_discoverable_tool_entries_with_options(
    tools: &[Tool],
    options: &DiscoverableMetadataOptions,
) -> Vec<String> {
    let mut entries = Vec::new();
    for tool in tools {
        let mut line = format!("  - {}: {}", tool.name, tool.description);
        if let Some(params) = &tool.parameters {
            if !params.properties.is_empty() {
                let rendered = render_parameter_list(params, options);
                line.push_str(&format!(" Parameters: {}", rendered));
            }
        }
        entries.push(line);
    }
    entries
}

/// Render a parameter list for one tool: names only when descriptions are
/// disabled, otherwise `name(type, required)` with optional ` - description`
/// suffixes for the Detailed / Markdown styles.
fn render_parameter_list(
    params: &ToolParameterSchema,
    options: &DiscoverableMetadataOptions,
) -> String {
    if !options.include_description {
        return params
            .properties
            .keys()
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
    }

    let with_descriptions = options.description_style != DescriptionStyle::Brief;
    let mut parts = Vec::new();
    for (name, prop) in &params.properties {
        let marker = if params.required.contains(name) {
            "required"
        } else {
            "optional"
        };
        let mut part = format!("{}({}, {})", name, prop.property_type, marker);
        if with_descriptions {
            if let Some(desc) = prop.description.as_deref() {
                if !desc.is_empty() {
                    part.push_str(&format!(" - {}", desc));
                }
            }
        }
        parts.push(part);
    }
    parts.join(", ")
}

/// Replace-or-append a pre-rendered block at a single-brace post-render
/// anchor. Shared by the skill and discoverable-tools injection paths so the
/// two can never drift apart: an empty block strips the anchor, a present
/// anchor is replaced, and a missing anchor appends the block under an
/// explicit separator with a structured error log. Only registered anchors
/// may use this helper.
pub(crate) fn inject_placeholder_block(
    system_prompt: &str,
    placeholder: &str,
    block: &str,
) -> String {
    if !wf_common::template::is_prompt_anchor(placeholder) {
        tracing::error!("unregistered prompt anchor '{placeholder}'; left untouched");
        return system_prompt.to_string();
    }
    if block.is_empty() {
        return system_prompt.replace(placeholder, "");
    }
    if system_prompt.contains(placeholder) {
        return system_prompt.replace(placeholder, block);
    }
    tracing::error!(
        placeholder = %placeholder,
        "system prompt lacks registered anchor; block appended under explicit separator"
    );
    format!("{system_prompt}\n\n[appended {placeholder} — system prompt lacks anchor]\n{block}")
}

/// Inject a pre-rendered discoverable metadata block into a system prompt:
/// replaces the `{DISCOVERABLE_TOOLS_METADATA}` placeholder when present,
/// otherwise appends the block at the end. Returns the (possibly unchanged)
/// prompt.
pub fn inject_tool_metadata_block(system_prompt: &str, block: &str) -> String {
    inject_placeholder_block(
        system_prompt,
        DISCOVERABLE_TOOLS_METADATA_PLACEHOLDER,
        block,
    )
}

/// Derive the discoverable-metadata verbosity options from the effective
/// tool call format config. `description_style` ("brief" / "detailed" /
/// "markdown") selects the shape; `include_description=false` reverts to
/// the legacy names-only parameter list. Single source for both the
/// agent-loop schema assembly and the workflow template rendering.
pub fn discoverable_metadata_options(
    tool_call_protocol: Option<&wf_types::llm::ToolCallProtocolConfig>,
) -> DiscoverableMetadataOptions {
    DiscoverableMetadataOptions {
        include_description: tool_call_protocol
            .and_then(|c| c.include_description)
            .unwrap_or(true),
        description_style: tool_call_protocol
            .and_then(|c| c.description_style.as_deref())
            .map(DescriptionStyle::from_config_str)
            .unwrap_or(DescriptionStyle::Brief),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_tool() -> Tool {
        use std::collections::BTreeMap;
        use wf_types::tool::{ToolParameterSchema, ToolPropertySchema};

        let mut properties = BTreeMap::new();
        properties.insert(
            "query".to_string(),
            ToolPropertySchema {
                r#ref: None,
                property_type: "string".to_string(),
                description: Some("Search query".to_string()),
                r#enum: None,
                items: None,
                properties: None,
                required: None,
                additional_properties: None,
                default: None,
                pattern: None,
                min_length: None,
                max_length: None,
                minimum: None,
                maximum: None,
                exclusive_minimum: None,
                exclusive_maximum: None,
                min_items: None,
                max_items: None,
                min_properties: None,
                format: None,
            },
        );

        Tool {
            id: wf_types::Id::new(),
            name: "search".to_string(),
            description: "Search for information".to_string(),
            tool_type: wf_types::tool::ToolType::Stateless,
            parameters: Some(ToolParameterSchema {
                r#type: "object".to_string(),
                properties,
                required: vec!["query".to_string()],
                additional_properties: None,
            }),
            metadata: None,
            config: None,
            enabled: None,
            strict: None,
            default_timeout_ms: None,
        }
    }

    #[test]
    fn discoverable_metadata_lists_names_parameters_and_injects() {
        let tool = make_tool();
        let options = DiscoverableMetadataOptions::default();
        let metadata = generate_discoverable_tools_metadata_with_options(
            std::slice::from_ref(&tool),
            &options,
        );
        assert!(metadata.contains("search: Search for information"));
        assert!(metadata.contains("Parameters: query(string, required)"));
        assert!(
            !metadata.contains("once activated"),
            "misleading direct-call claim must be gone"
        );

        let injected = inject_tool_metadata_block(
            "You are a coder.\n{DISCOVERABLE_TOOLS_METADATA}",
            &metadata,
        );
        assert!(!injected.contains("{DISCOVERABLE_TOOLS_METADATA}"));
        assert!(injected.contains("Discoverable tools"));

        let appended = inject_tool_metadata_block("You are a coder.", &metadata);
        assert!(appended.contains("Discoverable tools"));

        // Empty set removes the placeholder without adding content.
        let empty = inject_tool_metadata_block("Hi {DISCOVERABLE_TOOLS_METADATA}", "");
        assert_eq!(empty, "Hi ");
    }

    #[test]
    fn reserved_markers_stay_invisible_to_double_brace_scan() {
        // Both registered single-brace anchors must never read as template
        // placeholders: the double-brace renderer runs earlier and the
        // injection stages own these markers.
        let anchored = format!(
            "Base.\n{}\n{}",
            crate::skill::SKILLS_METADATA_PLACEHOLDER,
            DISCOVERABLE_TOOLS_METADATA_PLACEHOLDER
        );
        assert!(wf_common::template::extract_placeholder_names(&anchored).is_empty());
    }

    #[test]
    fn discoverable_entries_include_types_and_required_markers() {
        let tool = make_tool();
        let entries = generate_discoverable_tool_entries_with_options(
            std::slice::from_ref(&tool),
            &DiscoverableMetadataOptions::default(),
        );
        assert_eq!(entries.len(), 1);
        assert!(
            entries[0].contains("query(string, required)"),
            "type + required marker must be present: {}",
            entries[0]
        );
    }

    #[test]
    fn discoverable_entries_respect_include_description_off() {
        let tool = make_tool();
        let options = DiscoverableMetadataOptions {
            include_description: false,
            ..Default::default()
        };
        let entries =
            generate_discoverable_tool_entries_with_options(std::slice::from_ref(&tool), &options);
        assert_eq!(entries.len(), 1);
        assert!(
            entries[0].ends_with("Parameters: query"),
            "legacy names-only shape expected: {}",
            entries[0]
        );
        assert!(
            !entries[0].contains("required"),
            "no type markers when descriptions are off"
        );
    }

    #[test]
    fn discoverable_entries_detailed_appends_parameter_descriptions() {
        let tool = make_tool();
        let options = DiscoverableMetadataOptions {
            include_description: true,
            description_style: DescriptionStyle::Detailed,
        };
        let entries =
            generate_discoverable_tool_entries_with_options(std::slice::from_ref(&tool), &options);
        assert_eq!(entries.len(), 1);
        assert!(
            entries[0].contains("query(string, required) - Search query"),
            "Detailed style must attach parameter descriptions: {}",
            entries[0]
        );

        // Brief keeps the enhanced shape without descriptions.
        let brief = DiscoverableMetadataOptions {
            include_description: true,
            description_style: DescriptionStyle::Brief,
        };
        let brief_entries =
            generate_discoverable_tool_entries_with_options(std::slice::from_ref(&tool), &brief);
        assert!(!brief_entries[0].contains("- Search query"));
        assert!(brief_entries[0].contains("query(string, required)"));
    }

    #[test]
    fn description_style_parses_config_strings() {
        assert_eq!(
            DescriptionStyle::from_config_str("detailed"),
            DescriptionStyle::Detailed
        );
        assert_eq!(
            DescriptionStyle::from_config_str("markdown"),
            DescriptionStyle::Markdown
        );
        assert_eq!(
            DescriptionStyle::from_config_str("brief"),
            DescriptionStyle::Brief
        );
        assert_eq!(
            DescriptionStyle::from_config_str("unknown"),
            DescriptionStyle::Brief
        );
    }

    #[test]
    fn discoverable_metadata_options_follow_tool_call_protocol_config() {
        // No config: enhanced default (types on, Brief).
        let defaults = discoverable_metadata_options(None);
        assert!(defaults.include_description);
        assert_eq!(defaults.description_style, DescriptionStyle::Brief);

        // include_description=false reverts to the legacy names-only shape.
        let legacy = discoverable_metadata_options(Some(&wf_types::llm::ToolCallProtocolConfig {
            format: wf_types::llm::ToolCallProtocol::Xml,
            markers: None,
            xml_tags: None,
            include_description: Some(false),
            description_style: Some("detailed".to_string()),
            include_examples: None,
            include_rules: None,
            additional_config: None,
        }));
        assert!(!legacy.include_description);
        assert_eq!(
            legacy.description_style,
            DescriptionStyle::Detailed,
            "style is derived but unused when descriptions are off"
        );

        // Detailed style is forwarded for parameter descriptions.
        let detailed =
            discoverable_metadata_options(Some(&wf_types::llm::ToolCallProtocolConfig {
                format: wf_types::llm::ToolCallProtocol::Xml,
                markers: None,
                xml_tags: None,
                include_description: None,
                description_style: Some("detailed".to_string()),
                include_examples: None,
                include_rules: None,
                additional_config: None,
            }));
        assert!(detailed.include_description);
        assert_eq!(detailed.description_style, DescriptionStyle::Detailed);
    }
}
