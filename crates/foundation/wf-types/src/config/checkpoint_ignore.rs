use serde::{Deserialize, Serialize};

use crate::config::file_scope::{normalize_scope_path, validate_scope_path};

/// One directory-policy ignore layer: a policy root and the root-relative
/// gitignore-style patterns that apply beneath it. Patterns are evaluated as
/// an ordered layer anchored at `root`; negation only reverses earlier
/// patterns of the same layer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct CheckpointIgnoreLayer {
    /// Workspace-relative policy root the patterns are anchored at.
    pub root: String,
    /// Root-relative patterns, including optional `!` negations.
    #[serde(default)]
    pub patterns: Vec<String>,
}

impl CheckpointIgnoreLayer {
    /// Construct a layer with its root normalized.
    pub fn new(root: impl Into<String>, patterns: Vec<String>) -> Self {
        Self {
            root: normalize_scope_path(&root.into()),
            patterns,
        }
    }
}

/// Parsed form of one checkpoint ignore pattern. The body keeps gitignore
/// escaping so it can be compiled by the scanner's glob engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCheckpointIgnorePattern {
    pub negated: bool,
    pub anchored: bool,
    pub dir_only: bool,
    pub body: String,
}

/// Parse and validate one directory-policy ignore pattern. The accepted
/// syntax is a root-relative gitignore-style pattern: optional leading `!`
/// negation, optional leading `/` root anchor, optional trailing `/`
/// directory-only marker, backslash escapes for literals, and `**` globs.
/// Comments, traversal segments, control characters, dangling escapes and
/// malformed bracket expressions are rejected instead of being ignored.
pub fn parse_checkpoint_ignore_pattern(
    raw: &str,
) -> Result<ParsedCheckpointIgnorePattern, String> {
    if raw.is_empty() {
        return Err("pattern must not be empty".to_string());
    }
    if raw.trim() != raw {
        return Err("pattern must not have leading or trailing whitespace".to_string());
    }
    if raw.contains('\0') || raw.contains('\n') || raw.contains('\r') {
        return Err("pattern must not contain control characters".to_string());
    }
    if raw.starts_with('#') {
        return Err("pattern must not start with an unescaped '#'".to_string());
    }

    let (negated, rest) = match raw.strip_prefix('!') {
        Some(rest) => {
            if rest.is_empty() {
                return Err("negation '!' must be followed by a pattern".to_string());
            }
            if rest.starts_with('!') {
                return Err("pattern must not stack negations".to_string());
            }
            (true, rest)
        }
        None => (false, raw),
    };

    let (anchored, rest) = match rest.strip_prefix('/') {
        Some(rest) => {
            if rest.is_empty() {
                return Err("pattern must not be empty after '/'".to_string());
            }
            (true, rest)
        }
        None => (false, rest),
    };

    let (rest, dir_only) = if ends_with_unescaped_slash(rest) {
        (&rest[..rest.len() - 1], true)
    } else {
        (rest, false)
    };
    if rest.is_empty() {
        return Err("pattern must not be empty after trailing '/'".to_string());
    }
    if rest.ends_with("\\/") {
        return Err("escaped path separator is not supported".to_string());
    }
    if has_dangling_escape(rest) {
        return Err("pattern must not end with a dangling escape".to_string());
    }
    validate_brackets(rest)?;

    for segment in rest.split('/') {
        if segment.is_empty() {
            return Err("pattern must not contain empty path segments".to_string());
        }
        if segment == "." || segment == ".." {
            return Err("pattern must not contain traversal segments".to_string());
        }
    }

    Ok(ParsedCheckpointIgnorePattern {
        negated,
        anchored,
        dir_only,
        body: rest.to_string(),
    })
}

fn ends_with_unescaped_slash(raw: &str) -> bool {
    if !raw.ends_with('/') {
        return false;
    }
    let backslashes = raw[..raw.len() - 1]
        .bytes()
        .rev()
        .take_while(|byte| *byte == b'\\')
        .count();
    backslashes % 2 == 0
}

fn has_dangling_escape(raw: &str) -> bool {
    raw.bytes()
        .rev()
        .take_while(|byte| *byte == b'\\')
        .count()
        % 2
        == 1
}

fn validate_brackets(raw: &str) -> Result<(), String> {
    let mut escaped = false;
    let mut open = false;
    for ch in raw.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '[' if !open => open = true,
            ']' if open => open = false,
            _ => {}
        }
    }
    if open {
        return Err("pattern has an unterminated '[' glob".to_string());
    }
    Ok(())
}

/// Validate one ignore layer's root and every pattern.
pub fn validate_checkpoint_ignore_layer(layer: &CheckpointIgnoreLayer) -> Result<(), String> {
    if layer.root.is_empty() || layer.root.trim() != layer.root {
        return Err("ignore layer root must not be empty or padded".to_string());
    }
    if layer.root.starts_with('/') || layer.root.contains('\\') {
        return Err(format!(
            "ignore layer root '{}' must be workspace-relative",
            layer.root
        ));
    }
    validate_scope_path(&layer.root, "checkpoint ignore layer root")?;
    if normalize_scope_path(&layer.root) != layer.root {
        return Err(format!(
            "ignore layer root '{}' must be normalized",
            layer.root
        ));
    }
    for (index, pattern) in layer.patterns.iter().enumerate() {
        parse_checkpoint_ignore_pattern(pattern)
            .map_err(|reason| format!("ignore layer pattern #{} '{pattern}': {reason}", index + 1))?;
    }
    Ok(())
}

/// Merge two ordered layer lists, preserving order and dropping exact
/// duplicates.
pub fn merge_checkpoint_ignore_layers(
    base: &[CheckpointIgnoreLayer],
    upper: &[CheckpointIgnoreLayer],
) -> Vec<CheckpointIgnoreLayer> {
    let mut merged = base.to_vec();
    for layer in upper {
        if !merged.contains(layer) {
            merged.push(layer.clone());
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_negation_anchor_and_directory_flags() {
        let plain = parse_checkpoint_ignore_pattern("drafts/**").unwrap();
        assert!(!plain.negated && !plain.anchored && !plain.dir_only);
        assert_eq!(plain.body, "drafts/**");

        let negated = parse_checkpoint_ignore_pattern("!/drafts/keep.md").unwrap();
        assert!(negated.negated && negated.anchored && !negated.dir_only);
        assert_eq!(negated.body, "drafts/keep.md");

        let dir = parse_checkpoint_ignore_pattern("cache/").unwrap();
        assert!(dir.dir_only && !dir.negated);
        assert_eq!(dir.body, "cache");

        let escaped = parse_checkpoint_ignore_pattern("\\!literal.md").unwrap();
        assert!(!escaped.negated);
        assert_eq!(escaped.body, "\\!literal.md");
    }

    #[test]
    fn rejects_silent_ambiguity_and_traversal() {
        for bad in [
            "",
            " padded",
            "#comment",
            "!",
            "!!foo",
            "/",
            "foo//bar",
            "../escape",
            "drafts/../keep.md",
            "bad\nline",
            "dangling\\",
            "[unclosed",
            "cache\\/",
        ] {
            assert!(
                parse_checkpoint_ignore_pattern(bad).is_err(),
                "pattern must be rejected: '{bad}'"
            );
        }
    }

    #[test]
    fn layer_validation_reports_root_and_pattern_errors() {
        let ok = CheckpointIgnoreLayer::new(".wf/report", vec![
            "drafts/**".to_string(),
            "!drafts/keep.md".to_string(),
        ]);
        validate_checkpoint_ignore_layer(&ok).expect("valid layer");

        let bad_root = CheckpointIgnoreLayer {
            root: "/abs".to_string(),
            patterns: Vec::new(),
        };
        assert!(validate_checkpoint_ignore_layer(&bad_root).is_err());

        let bad_pattern = CheckpointIgnoreLayer {
            root: ".wf/report".to_string(),
            patterns: vec!["#comment".to_string()],
        };
        assert!(validate_checkpoint_ignore_layer(&bad_pattern).is_err());
    }
}