use std::collections::HashMap;

/// One located double-brace span. Single owner for placeholder locating so
/// every renderer shares byte offsets, trimming and malformed handling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateSpan {
    /// Byte offset of the `{{` opener.
    pub start: usize,
    /// Exclusive byte offset past the `}}` closer when closed, otherwise the
    /// length of the scanned text.
    pub end: usize,
    /// Trimmed inner text when closed, trimmed remainder when malformed.
    pub name: String,
    /// False when no later `}}` exists.
    pub closed: bool,
}

/// Locate every double-brace span in left-to-right order. Closed spans carry
/// the trimmed placeholder name, malformed spans carry the trimmed remainder.
/// Single braces never produce spans. Values are never inspected here.
pub fn scan_template_spans(content: &str) -> Vec<TemplateSpan> {
    let mut out = Vec::new();
    let mut offset = 0;
    let mut rest = content;
    while let Some(start) = rest.find("{{") {
        let abs_start = offset + start;
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) => {
                let name = after[..end].trim().to_string();
                let abs_end = abs_start + 2 + end + 2;
                out.push(TemplateSpan {
                    start: abs_start,
                    end: abs_end,
                    name,
                    closed: true,
                });
                offset = abs_end;
                rest = &content[offset..];
            }
            None => {
                out.push(TemplateSpan {
                    start: abs_start,
                    end: content.len(),
                    name: after.trim().to_string(),
                    closed: false,
                });
                break;
            }
        }
    }
    out
}

/// One located dollar-brace span. Locating only; escaping and resolution
/// stay with the caller so braced interpolation shares offsets while bare
/// dollar text stays untouched for shell use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableSpan {
    /// Byte offset of the `${` opener.
    pub start: usize,
    /// Exclusive byte offset past the `}` closer when closed, otherwise the
    /// length of the scanned text.
    pub end: usize,
    /// Trimmed inner path when closed, trimmed remainder when malformed.
    pub path: String,
    /// False when no later `}` exists.
    pub closed: bool,
}

/// Locate every `${path}` span in left-to-right order. Mirrors the template
/// scan above with the assembly-layer delimiters.
pub fn scan_variable_spans(content: &str) -> Vec<VariableSpan> {
    let mut out = Vec::new();
    let mut offset = 0;
    let mut rest = content;
    while let Some(start) = rest.find("${") {
        let abs_start = offset + start;
        let after = &rest[start + 2..];
        match after.find('}') {
            Some(end) => {
                let path = after[..end].trim().to_string();
                let abs_end = abs_start + 2 + end + 1;
                out.push(VariableSpan {
                    start: abs_start,
                    end: abs_end,
                    path,
                    closed: true,
                });
                offset = abs_end;
                rest = &content[offset..];
            }
            None => {
                out.push(VariableSpan {
                    start: abs_start,
                    end: content.len(),
                    path: after.trim().to_string(),
                    closed: false,
                });
                break;
            }
        }
    }
    out
}

/// Substitute `{{name}}` placeholders in a single left-to-right pass.
/// Display-layer flat matching only: the key is the trimmed span compared
/// by exact match against the string table. Dotted paths need the
/// structured entry below, this function never splits on dots.
/// Unresolvable placeholders stay verbatim. Single braces never act as
/// placeholders, so literal JSON passes through untouched. Values insert
/// as opaque text and are never rescanned.
pub fn apply_template_variables(content: &str, variables: &HashMap<String, String>) -> String {
    if variables.is_empty() || !content.contains("{{") {
        return content.to_string();
    }
    let spans = scan_template_spans(content);
    if spans.is_empty() {
        return content.to_string();
    }
    let mut rendered = String::with_capacity(content.len());
    let mut cursor = 0;
    for span in spans {
        rendered.push_str(&content[cursor..span.start]);
        if !span.closed {
            rendered.push_str(&content[span.start..]);
            cursor = content.len();
            break;
        }
        if span.name.is_empty() {
            rendered.push_str(&content[span.start..span.end]);
        } else if let Some(value) = variables.get(&span.name) {
            rendered.push_str(value);
        } else {
            rendered.push_str(&content[span.start..span.end]);
        }
        cursor = span.end;
    }
    rendered.push_str(&content[cursor..]);
    rendered
}

/// Render a JSON value as display text for template substitution.
/// Display use only: prompt text, approval hints, skill content and command
/// embedding. Condition literals and type-preserving passthrough use their
/// own converters and must not call this function.
/// Delegates to the leaf owner so every call site shares null handling.
pub fn value_to_display_string(value: &serde_json::Value) -> String {
    wf_types::template::template_value_to_display_string(value)
}

/// Single-brace post-render anchors resolved after double-brace rendering.
/// Single braces keep these stages disjoint from the template renderer.
pub const SKILLS_METADATA_PLACEHOLDER: &str = "{SKILLS_METADATA}";
pub const DISCOVERABLE_TOOLS_METADATA_PLACEHOLDER: &str = "{DISCOVERABLE_TOOLS_METADATA}";

/// Every registered post-render anchor. New markers must extend this list.
pub const PROMPT_ANCHORS: &[&str] = &[
    SKILLS_METADATA_PLACEHOLDER,
    DISCOVERABLE_TOOLS_METADATA_PLACEHOLDER,
];

/// Whether a placeholder text is a registered post-render anchor.
pub fn is_prompt_anchor(placeholder: &str) -> bool {
    PROMPT_ANCHORS.contains(&placeholder)
}

/// Collect single-brace uppercase markers that are not registered prompt
/// anchors. Double-brace template spans are skipped so the two stages stay
/// disjoint. Used by strict model renders to deny unknown markers instead
/// of leaking them to the model.
pub fn find_unregistered_prompt_anchors(content: &str) -> Vec<String> {
    let bytes = content.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'{' {
            i += 1;
            continue;
        }
        if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            i += 2;
            continue;
        }
        if i > 0 && bytes[i - 1] == b'{' {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < bytes.len() && bytes[j] != b'}' && bytes[j] != b'{' {
            j += 1;
        }
        if j >= bytes.len() || bytes[j] != b'}' {
            i += 1;
            continue;
        }
        if j + 1 < bytes.len() && bytes[j + 1] == b'}' {
            i = j + 1;
            continue;
        }
        let inner = &content[i + 1..j];
        let trimmed = inner.trim();
        let looks_like_anchor = !trimmed.is_empty()
            && trimmed.len() <= 64
            && trimmed
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        if looks_like_anchor {
            let placeholder = &content[i..=j];
            if !is_prompt_anchor(placeholder)
                && !out.iter().any(|existing: &String| existing == placeholder)
            {
                out.push(placeholder.to_string());
            }
        }
        i = j + 1;
    }
    out
}

/// Collect placeholder names a render pass would attempt to resolve.
/// Mirrors the substitution scan above so validation and observability
/// never drift from rendering: any trimmed non-empty span between the
/// braces counts, including dotted paths. Results are deduplicated in
/// first-seen order.
pub fn extract_placeholder_names(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    for span in scan_template_spans(content) {
        if !span.closed || span.name.is_empty() {
            continue;
        }
        if !out.iter().any(|existing: &String| existing == &span.name) {
            out.push(span.name.clone());
        }
    }
    out
}

/// Whether rendered text still carries template syntax: a closed
/// `{{name}}` placeholder, an empty `{{}}` span, or an unclosed opener.
/// Single source for residual checks so lenient and strict engines agree.
pub fn has_unresolved_placeholders(content: &str) -> bool {
    !extract_placeholder_names(content).is_empty()
        || !find_malformed_template_spans(content).is_empty()
        || has_empty_template_placeholder(content)
}

/// Whether text contains an empty `{{}}` span with only whitespace inside.
/// The placeholder extractor ignores such spans, so residual checks consult
/// this query instead of losing the failure cause.
pub fn has_empty_template_placeholder(content: &str) -> bool {
    scan_template_spans(content)
        .iter()
        .any(|span| span.closed && span.name.is_empty())
}

/// Collect trailing malformed spans: a `{{` opener without a later `}}`.
/// The placeholder extractor ignores such spans, so strict engines report
/// this query alongside the extractor instead of losing the failure cause.
/// Each entry is the trimmed remainder after the opener; an empty remainder
/// means the text ends right after the opener.
pub fn find_malformed_template_spans(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    for span in scan_template_spans(content) {
        if span.closed {
            continue;
        }
        if !out.iter().any(|existing: &String| existing == &span.name) {
            out.push(span.name.clone());
        }
    }
    out
}

/// Substitute `{{path}}` placeholders against a structured context.
/// Exact flat matches win; otherwise the span resolves as a dotted path
/// against the structured table with display coercion. Unresolvable spans
/// stay verbatim. Single-pass and opaque like the flat entry above.
/// Model-bound rendering uses this entry so dotted variables work the same
/// as in script and hook engines.
pub fn apply_template_variables_with_structured_context(
    content: &str,
    flat: &HashMap<String, String>,
    context: &HashMap<String, serde_json::Value>,
) -> String {
    if !content.contains("{{") {
        return content.to_string();
    }
    let spans = scan_template_spans(content);
    if spans.is_empty() {
        return content.to_string();
    }
    let mut rendered = String::with_capacity(content.len());
    let mut cursor = 0;
    for span in spans {
        rendered.push_str(&content[cursor..span.start]);
        if !span.closed {
            rendered.push_str(&content[span.start..]);
            cursor = content.len();
            break;
        }
        let name = span.name.as_str();
        if let Some(value) = flat.get(name) {
            rendered.push_str(value);
        } else if !name.is_empty() && validate_template_path(name).is_none() {
            match resolve_value_path_ref(name, context) {
                Some(resolved) => {
                    rendered.push_str(&value_to_display_string(resolved));
                }
                None => {
                    rendered.push_str(&content[span.start..span.end]);
                }
            }
        } else {
            rendered.push_str(&content[span.start..span.end]);
        }
        cursor = span.end;
    }
    rendered.push_str(&content[cursor..]);
    rendered
}

/// Whether one dotted-path segment is a valid identifier or array index.
/// Delegates to the leaf owner so hook, config and runtime checks agree.
pub fn is_valid_path_segment(segment: &str) -> bool {
    wf_types::template::is_valid_template_path_segment(segment)
}

/// Validate a dotted template path. Returns the reason when invalid.
/// Delegates to the leaf owner so every engine accepts the same paths.
pub fn validate_template_path(path: &str) -> Option<String> {
    wf_types::template::validate_template_path(path)
}

/// Resolve a dotted path against a flat context map. Numeric segments index
/// into arrays, other segments index into objects. Missing keys and type
/// mismatches return `None` so callers report an unresolved placeholder.
pub fn resolve_value_path(
    path: &str,
    context: &HashMap<String, serde_json::Value>,
) -> Option<serde_json::Value> {
    resolve_value_path_ref(path, context).cloned()
}

/// Borrowed variant of [`resolve_value_path`] for callers that only read.
pub fn resolve_value_path_ref<'a>(
    path: &str,
    context: &'a HashMap<String, serde_json::Value>,
) -> Option<&'a serde_json::Value> {
    let mut parts = path.split('.');
    let first = parts.next()?;
    if first.is_empty() {
        return None;
    }
    let mut current = context.get(first)?;
    for part in parts {
        if part.is_empty() {
            return None;
        }
        match current {
            serde_json::Value::Object(map) => {
                current = map.get(part)?;
            }
            serde_json::Value::Array(items) => {
                let index: usize = part.parse().ok()?;
                current = items.get(index)?;
            }
            _ => return None,
        }
    }
    Some(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_and_keeps_unresolved_verbatim() {
        let vars = HashMap::from([("who".to_string(), "dev".to_string())]);
        assert_eq!(apply_template_variables("Hi {{who}}!", &vars), "Hi dev!");
        assert_eq!(
            apply_template_variables("Hi {{who}}!", &HashMap::new()),
            "Hi {{who}}!"
        );
        assert_eq!(
            apply_template_variables("Hi {{unknown}}!", &vars),
            "Hi {{unknown}}!"
        );
        assert_eq!(apply_template_variables("Hi {who}!", &vars), "Hi {who}!");
    }

    #[test]
    fn values_are_opaque_and_never_rescanned() {
        let vars = HashMap::from([("a".to_string(), "{{b}}".to_string())]);
        assert_eq!(apply_template_variables("{{a}}", &vars), "{{b}}");
    }

    #[test]
    fn extraction_mirrors_render_attempts() {
        assert_eq!(
            extract_placeholder_names("Hi {{ who }} and {{input.name}}!"),
            vec!["who".to_string(), "input.name".to_string()]
        );
        assert!(extract_placeholder_names("Hi {who}!").is_empty());
        assert!(extract_placeholder_names("Hi {{}}!").is_empty());
    }

    #[test]
    fn value_coercion_matches_template_call_sites() {
        assert_eq!(
            value_to_display_string(&serde_json::Value::String("hi".into())),
            "hi"
        );
        assert_eq!(value_to_display_string(&serde_json::Value::Null), "");
        assert_eq!(value_to_display_string(&serde_json::json!(42)), "42");
    }

    #[test]
    fn prompt_anchors_are_registered() {
        assert!(is_prompt_anchor(SKILLS_METADATA_PLACEHOLDER));
        assert!(is_prompt_anchor(DISCOVERABLE_TOOLS_METADATA_PLACEHOLDER));
        assert!(!is_prompt_anchor("{UNKNOWN_ANCHOR}"));
        assert_eq!(PROMPT_ANCHORS.len(), 2);
    }

    #[test]
    fn template_path_validation_accepts_identifiers_and_indices() {
        assert!(validate_template_path("user.name").is_none());
        assert!(validate_template_path("input.0.value").is_none());
        assert!(validate_template_path("").is_some());
        assert!(validate_template_path("a..b").is_some());
        assert!(validate_template_path("9bad").is_some());
    }

    #[test]
    fn shared_path_resolution_handles_objects_and_arrays() {
        let vars = HashMap::from([
            ("user".to_string(), serde_json::json!({"name": "ada"})),
            ("items".to_string(), serde_json::json!(["a", "b"])),
        ]);
        assert_eq!(
            resolve_value_path("user.name", &vars),
            Some(serde_json::json!("ada"))
        );
        assert_eq!(
            resolve_value_path("items.1", &vars),
            Some(serde_json::json!("b"))
        );
        assert_eq!(resolve_value_path("items.9", &vars), None);
        assert_eq!(resolve_value_path("missing", &vars), None);
        assert!(has_unresolved_placeholders("Hi {{who}}!"));
        assert!(!has_unresolved_placeholders("Hi dev!"));
    }

    #[test]
    fn malformed_spans_report_unclosed_openers() {
        assert!(find_malformed_template_spans("Hi {{who}}!").is_empty());
        assert!(find_malformed_template_spans("no braces").is_empty());
        assert_eq!(
            find_malformed_template_spans("Hi {{who"),
            vec!["who".to_string()]
        );
        assert_eq!(
            find_malformed_template_spans("Hi {{!?"),
            vec!["!?".to_string()]
        );
        assert_eq!(
            find_malformed_template_spans("ok {{a}} then {{b"),
            vec!["b".to_string()]
        );
    }

    #[test]
    fn structured_context_resolves_dotted_paths() {
        let flat = HashMap::from([("who".to_string(), "dev".to_string())]);
        let context = HashMap::from([
            ("who".to_string(), serde_json::json!("dev")),
            ("user".to_string(), serde_json::json!({"name": "ada"})),
        ]);
        assert_eq!(
            apply_template_variables_with_structured_context("Hi {{who}}!", &flat, &context),
            "Hi dev!"
        );
        assert_eq!(
            apply_template_variables_with_structured_context("Hi {{user.name}}!", &flat, &context),
            "Hi ada!"
        );
        assert_eq!(
            apply_template_variables_with_structured_context("Hi {{missing}}!", &flat, &context),
            "Hi {{missing}}!"
        );
    }

    #[test]
    fn unified_scanner_shares_offsets_with_rendering() {
        let spans = scan_template_spans("Hi {{ who }} and {{}} then {{open");
        assert_eq!(spans.len(), 3);
        assert!(spans[0].closed);
        assert_eq!(spans[0].name, "who");
        assert!(spans[1].closed);
        assert_eq!(spans[1].name, "");
        assert!(!spans[2].closed);
        assert_eq!(spans[2].name, "open");
        assert_eq!(
            &"Hi {{ who }} and {{}} then {{open"[spans[0].start..spans[0].end],
            "{{ who }}"
        );

        let vars = scan_variable_spans("hello ${name} and ${open");
        assert_eq!(vars.len(), 2);
        assert!(vars[0].closed);
        assert_eq!(vars[0].path, "name");
        assert!(!vars[1].closed);
    }
}
