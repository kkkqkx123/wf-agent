//! Configurable copy policy and copy-target resolution.
//!
//! [`CopyPolicy`] is the single startup-resolved fact about clipboard
//! writes, built next to [`crate::perf::TuiPerfPolicy`]: the configured
//! default target, whether OSC 52 may emit bytes, and the user-facing
//! reason when it may not. Target resolution ([`CopyTargetSpec`],
//! [`resolve_copy_text`]) is a pure function over source text, so every
//! branch is unit-testable without a terminal.

use tui_markdown::markdown::document::{parse_document, DocBlock};
use tui_terminal::capabilities::{osc52_override, TerminalCapabilities};

/// Default copy target from configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CopyDefaultTarget {
    /// The whole last assistant message.
    #[default]
    Message,
    /// The last fenced code block of the transcript.
    Code,
}

/// Why a copy request cannot emit bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyDenyReason {
    /// The channel is gated off: no emulator evidence or an explicit
    /// disable override.
    Disabled,
    /// Output is piped or redirected: emitting escape bytes would pollute
    /// the stream.
    NoTerminal,
}

impl CopyDenyReason {
    /// User-facing notice for the denial.
    pub fn notice(self) -> &'static str {
        match self {
            CopyDenyReason::Disabled => {
                "copy unavailable: terminal clipboard not supported (WF_TUI_OSC52_CLIPBOARD=1 forces it)"
            }
            CopyDenyReason::NoTerminal => "copy unavailable: not a terminal",
        }
    }
}

/// Startup-resolved copy policy: the only fact the event loop consults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyPolicy {
    /// Default target for bare copy actions.
    pub default_target: CopyDefaultTarget,
    /// Whether OSC 52 may emit bytes.
    pub allowed: bool,
    /// Why writes are denied (`None` when allowed).
    pub deny: Option<CopyDenyReason>,
}

impl CopyPolicy {
    /// Fully denied baseline: no bytes until the startup policy arrives.
    pub fn disabled() -> Self {
        Self {
            default_target: CopyDefaultTarget::Message,
            allowed: false,
            deny: Some(CopyDenyReason::Disabled),
        }
    }
    /// Resolve from the configured default, probed capabilities and the
    /// live TTY state, reading the strict environment override.
    pub fn resolve(
        default_target: CopyDefaultTarget,
        caps: &TerminalCapabilities,
        is_tty: bool,
    ) -> Self {
        Self::resolve_with_override(default_target, caps, is_tty, osc52_override())
    }

    /// Resolve with an explicit override value (test seam; production
    /// passes the environment readout).
    pub fn resolve_with_override(
        default_target: CopyDefaultTarget,
        caps: &TerminalCapabilities,
        is_tty: bool,
        override_value: Option<bool>,
    ) -> Self {
        if !is_tty {
            return Self {
                default_target,
                allowed: false,
                deny: Some(CopyDenyReason::NoTerminal),
            };
        }
        if override_value == Some(false) {
            return Self {
                default_target,
                allowed: false,
                deny: Some(CopyDenyReason::Disabled),
            };
        }
        if override_value == Some(true) {
            return Self {
                default_target,
                allowed: true,
                deny: None,
            };
        }
        if !caps.osc52_clipboard {
            return Self {
                default_target,
                allowed: false,
                deny: Some(CopyDenyReason::Disabled),
            };
        }
        Self {
            default_target,
            allowed: true,
            deny: None,
        }
    }

    /// User-facing notice when a copy cannot run.
    pub fn deny_notice(self) -> &'static str {
        self.deny.map_or("copy unavailable", CopyDenyReason::notice)
    }
}

impl Default for CopyPolicy {
    fn default() -> Self {
        Self::disabled()
    }
}

/// A copy request waiting for the post-frame flush point: the sanitized
/// payload is written after `draw` returns so the escape bytes never
/// interleave a differential frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingCopy {
    pub text: String,
    pub label: String,
}

impl PendingCopy {
    pub fn new(text: String, label: impl Into<String>) -> Self {
        Self {
            text,
            label: label.into(),
        }
    }
}

/// Count lines and characters for the success notice, so a silently
/// truncated OSC 52 payload stays visible to the user.
pub fn count_lines_chars(text: &str) -> (usize, usize) {
    (text.lines().count().max(1), text.chars().count())
}

/// Success notice carrying the payload size.
pub fn success_notice(label: &str, text: &str) -> String {
    let (lines, chars) = count_lines_chars(text);
    format!("copied {label} ({lines} lines / {chars} chars)")
}

/// Explicit copy target: the `message` / `code` / `tool` / `user` /
/// `reasoning` family, each counting from the end of the transcript
/// (`from_end` 1 is the most recent entry), plus `all` and `id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyTargetSpec {
    /// The `from_end`-th assistant message.
    Message { from_end: u32 },
    /// The `from_end`-th fenced code block of the whole transcript.
    Code { from_end: u32 },
    /// The `from_end`-th copyable tool output.
    Tool { from_end: u32 },
    /// The `from_end`-th user prompt.
    User { from_end: u32 },
    /// The `from_end`-th contiguous reasoning segment.
    Reasoning { from_end: u32 },
    /// Every fenced code block of the whole transcript, joined by a
    /// blank line (same range as `code`, unlike the per-turn `message`).
    All,
    /// The session / execution identifier.
    Id,
}

/// Map a bare `/copy` (no argument) onto the configured default.
pub fn spec_or_default(
    arg: &str,
    default: CopyDefaultTarget,
) -> Result<CopyTargetSpec, CopyResolveError> {
    let trimmed = arg.trim();
    if trimmed.is_empty() {
        return Ok(match default {
            CopyDefaultTarget::Message => CopyTargetSpec::Message { from_end: 1 },
            CopyDefaultTarget::Code => CopyTargetSpec::Code { from_end: 1 },
        });
    }
    parse_explicit_spec(trimmed)
}

/// Parse an explicit `/copy` argument: a kind word plus an optional
/// from-end count (`message`, `code 2`, `tool`, `user`, `reasoning`,
/// `all`, `id`). A count of zero or any extra token is unknown.
pub fn parse_explicit_spec(arg: &str) -> Result<CopyTargetSpec, CopyResolveError> {
    let mut parts = arg.trim().split_whitespace();
    let Some(kind) = parts.next() else {
        return Err(CopyResolveError::UnknownTarget);
    };
    let rest: Vec<&str> = parts.collect();
    let from_end = || -> Result<u32, CopyResolveError> {
        match rest.as_slice() {
            [] => Ok(1),
            [num] => num
                .parse::<u32>()
                .ok()
                .filter(|count| *count >= 1)
                .ok_or(CopyResolveError::UnknownTarget),
            _ => Err(CopyResolveError::UnknownTarget),
        }
    };
    if kind.eq_ignore_ascii_case("message") || kind.eq_ignore_ascii_case("msg") {
        return Ok(CopyTargetSpec::Message {
            from_end: from_end()?,
        });
    }
    if kind.eq_ignore_ascii_case("code") {
        return Ok(CopyTargetSpec::Code {
            from_end: from_end()?,
        });
    }
    if kind.eq_ignore_ascii_case("tool") {
        return Ok(CopyTargetSpec::Tool {
            from_end: from_end()?,
        });
    }
    if kind.eq_ignore_ascii_case("user") {
        return Ok(CopyTargetSpec::User {
            from_end: from_end()?,
        });
    }
    if kind.eq_ignore_ascii_case("reasoning") {
        return Ok(CopyTargetSpec::Reasoning {
            from_end: from_end()?,
        });
    }
    if rest.is_empty() && kind.eq_ignore_ascii_case("all") {
        return Ok(CopyTargetSpec::All);
    }
    if rest.is_empty() && kind.eq_ignore_ascii_case("id") {
        return Ok(CopyTargetSpec::Id);
    }
    Err(CopyResolveError::UnknownTarget)
}

/// Copy resolution failure, one variant per user-facing branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyResolveError {
    /// No assistant row in the scrollback.
    NoAssistantMessage,
    /// The selected entry holds only whitespace.
    EmptyReply,
    /// The transcript holds no fenced code blocks.
    NoCodeBlocks,
    /// No copyable tool output in this view.
    NoToolOutput,
    /// No user prompt in the scrollback.
    NoUserPrompt,
    /// No reasoning segment in this view.
    NoReasoning,
    /// From-end count outside `1..=total` for its kind.
    OutOfRange {
        kind: &'static str,
        requested: u32,
        total: usize,
    },
    /// Unparseable `/copy` argument.
    UnknownTarget,
    /// `id` with no session attached yet.
    NoSessionId,
}

impl CopyResolveError {
    /// User-facing notice for the failure.
    pub fn notice(&self) -> String {
        match self {
            CopyResolveError::NoAssistantMessage => "copy: no assistant message yet".to_string(),
            CopyResolveError::EmptyReply => "copy: that entry is empty".to_string(),
            CopyResolveError::NoCodeBlocks => "copy: no code blocks in the transcript".to_string(),
            CopyResolveError::NoToolOutput => {
                "copy: no tool output recorded in this view".to_string()
            }
            CopyResolveError::NoUserPrompt => "copy: no user prompt yet".to_string(),
            CopyResolveError::NoReasoning => "copy: no reasoning recorded in this view".to_string(),
            CopyResolveError::OutOfRange {
                kind,
                requested,
                total,
            } => {
                format!("copy: {kind} {requested} out of range (1..={total})")
            }
            CopyResolveError::UnknownTarget => {
                "copy: unknown target (message | code | tool | user | reasoning | all | id) [N]"
                    .to_string()
            }
            CopyResolveError::NoSessionId => "copy: no session id yet".to_string(),
        }
    }
}

/// One fenced code block plus the inclusive source-line range it spans
/// (opening fence line to closing fence line, or to the last line for an
/// unclosed trailing fence). Line indices count `markdown.lines()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeBlockSpan {
    pub text: String,
    pub start_line: usize,
    pub end_line: usize,
}

/// Extract code blocks with their source-line spans from the shared
/// document parse, so extraction agrees with rendering on fence style
/// (backtick, tilde, indented), nesting, and blank lines. A trailing
/// unclosed fence still counts so partial streams stay copyable.
pub fn extract_code_blocks_with_lines(markdown: &str) -> Vec<CodeBlockSpan> {
    let doc = parse_document(markdown);
    let mut blocks = Vec::new();
    collect_code_blocks(&doc.blocks, &mut blocks);
    blocks
}

fn collect_code_blocks(blocks: &[DocBlock], out: &mut Vec<CodeBlockSpan>) {
    for block in blocks {
        match block {
            DocBlock::Code {
                lines,
                start_line,
                end_line,
                ..
            } => out.push(CodeBlockSpan {
                text: lines.join("\n"),
                start_line: *start_line,
                end_line: *end_line,
            }),
            DocBlock::Quote(inner) => collect_code_blocks(inner, out),
            _ => {}
        }
    }
}

/// Extract fenced code blocks from markdown (texts only).
pub fn extract_code_blocks(markdown: &str) -> Vec<String> {
    extract_code_blocks_with_lines(markdown)
        .into_iter()
        .map(|span| span.text)
        .collect()
}

/// Everything a copy resolution needs, extracted once from the
/// transcript by the caller. Lists are oldest first; `tool_count`
/// counts the copyable tool outputs in the same order the caller keeps
/// their identities for server-side full-text fetches.
#[derive(Debug, Default)]
pub struct CopySources {
    pub messages: Vec<String>,
    pub code_blocks: Vec<String>,
    pub tool_count: usize,
    pub users: Vec<String>,
    pub reasoning: Vec<String>,
    pub session_id: Option<String>,
}

/// Outcome of resolving a target: ready clipboard text, or a tool
/// output the caller must fetch in full before copying. `position` in
/// the fetch variant indexes the caller's copyable-tool list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyResolution {
    Ready { text: String, label: String },
    ToolFetch { position: usize, label: String },
}

fn pick_from_end<'a>(
    items: &'a [String],
    from_end: u32,
    kind: &'static str,
    empty: CopyResolveError,
) -> Result<(&'a String, usize), CopyResolveError> {
    if items.is_empty() {
        return Err(empty);
    }
    let total = items.len();
    let requested = usize::try_from(from_end).unwrap_or(usize::MAX);
    if requested == 0 || requested > total {
        return Err(CopyResolveError::OutOfRange {
            kind,
            requested: from_end,
            total,
        });
    }
    let index = total - requested;
    Ok((&items[index], index))
}

fn ready_entry(
    items: &[String],
    from_end: u32,
    kind: &'static str,
    label: &str,
    empty: CopyResolveError,
) -> Result<CopyResolution, CopyResolveError> {
    let (text, _) = pick_from_end(items, from_end, kind, empty)?;
    if text.trim().is_empty() {
        return Err(CopyResolveError::EmptyReply);
    }
    Ok(CopyResolution::Ready {
        text: text.clone(),
        label: label.to_string(),
    })
}

/// Resolve a target against extracted transcript sources. Pure: the
/// caller owns scrollback extraction and any server fetches.
pub fn resolve_copy(
    spec: CopyTargetSpec,
    sources: &CopySources,
) -> Result<CopyResolution, CopyResolveError> {
    match spec {
        CopyTargetSpec::Id => {
            let id = sources.session_id.as_deref().unwrap_or("").trim();
            if id.is_empty() {
                return Err(CopyResolveError::NoSessionId);
            }
            Ok(CopyResolution::Ready {
                text: id.to_string(),
                label: "session id".to_string(),
            })
        }
        CopyTargetSpec::Message { from_end } => ready_entry(
            &sources.messages,
            from_end,
            "message",
            "message",
            CopyResolveError::NoAssistantMessage,
        ),
        CopyTargetSpec::Code { from_end } => {
            let (text, index) = pick_from_end(
                &sources.code_blocks,
                from_end,
                "code block",
                CopyResolveError::NoCodeBlocks,
            )?;
            Ok(CopyResolution::Ready {
                text: text.clone(),
                label: format!("code block {}/{}", index + 1, sources.code_blocks.len()),
            })
        }
        CopyTargetSpec::Tool { from_end } => {
            let total = sources.tool_count;
            if total == 0 {
                return Err(CopyResolveError::NoToolOutput);
            }
            let requested = usize::try_from(from_end).unwrap_or(usize::MAX);
            if requested == 0 || requested > total {
                return Err(CopyResolveError::OutOfRange {
                    kind: "tool output",
                    requested: from_end,
                    total,
                });
            }
            Ok(CopyResolution::ToolFetch {
                position: total - requested,
                label: "tool output".to_string(),
            })
        }
        CopyTargetSpec::User { from_end } => ready_entry(
            &sources.users,
            from_end,
            "user prompt",
            "user prompt",
            CopyResolveError::NoUserPrompt,
        ),
        CopyTargetSpec::Reasoning { from_end } => ready_entry(
            &sources.reasoning,
            from_end,
            "reasoning",
            "reasoning",
            CopyResolveError::NoReasoning,
        ),
        CopyTargetSpec::All => {
            if sources.code_blocks.is_empty() {
                return Err(CopyResolveError::NoCodeBlocks);
            }
            let total = sources.code_blocks.len();
            Ok(CopyResolution::Ready {
                text: sources.code_blocks.join("\n\n"),
                label: format!("{total} code blocks"),
            })
        }
    }
}

/// Copy a visual wrapped-row range back to source text.
///
/// `intervals` maps each wrapped row to its `(logical, col_start, col_end)`
/// source interval (see [`crate::wrap_map::WrappedColumnMap`]);
/// `source_lines` holds the logical source rows. Rows between the endpoints
/// copy whole; the endpoint rows clip to their covered columns so a
/// cross-row selection aligns exactly instead of duplicating wrapped text.
pub fn copy_wrapped_range(
    intervals: &[(usize, usize, usize)],
    source_lines: &[String],
    anchor: usize,
    focus: usize,
) -> Option<String> {
    let (from, to) = if anchor <= focus {
        (anchor, focus)
    } else {
        (focus, anchor)
    };
    let (first_logical, first_start, _) = *intervals.get(from)?;
    let (last_logical, _, last_end) = *intervals.get(to)?;
    if first_logical == last_logical {
        let text = source_lines.get(first_logical)?;
        return Some(crate::wrap_map::WrappedColumnMap::slice_columns(
            text,
            first_start,
            last_end,
        ));
    }
    let mut out = Vec::new();
    let first_text = source_lines.get(first_logical)?;
    out.push(crate::wrap_map::WrappedColumnMap::slice_columns(
        first_text,
        first_start,
        usize::MAX,
    ));
    let mut logical = first_logical + 1;
    while logical < last_logical {
        out.push(source_lines.get(logical)?.clone());
        logical += 1;
    }
    let last_text = source_lines.get(last_logical)?;
    out.push(crate::wrap_map::WrappedColumnMap::slice_columns(
        last_text, 0, last_end,
    ));
    Some(out.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps_with(osc52: bool) -> TerminalCapabilities {
        TerminalCapabilities {
            osc52_clipboard: osc52,
            ..TerminalCapabilities::default()
        }
    }

    #[test]
    fn policy_truth_table() {
        let capable = caps_with(true);
        let incapable = caps_with(false);
        let allowed =
            CopyPolicy::resolve_with_override(CopyDefaultTarget::Message, &capable, true, None);
        assert!(allowed.allowed);
        assert_eq!(allowed.deny, None);
        let denied =
            CopyPolicy::resolve_with_override(CopyDefaultTarget::Message, &incapable, true, None);
        assert!(!denied.allowed);
        assert_eq!(denied.deny, Some(CopyDenyReason::Disabled));
        let piped =
            CopyPolicy::resolve_with_override(CopyDefaultTarget::Message, &capable, false, None);
        assert!(!piped.allowed);
        assert_eq!(piped.deny, Some(CopyDenyReason::NoTerminal));
        let forced = CopyPolicy::resolve_with_override(
            CopyDefaultTarget::Code,
            &incapable,
            true,
            Some(true),
        );
        assert!(forced.allowed);
        assert_eq!(forced.default_target, CopyDefaultTarget::Code);
        let killed = CopyPolicy::resolve_with_override(
            CopyDefaultTarget::Message,
            &capable,
            true,
            Some(false),
        );
        assert!(!killed.allowed);
        assert_eq!(killed.deny, Some(CopyDenyReason::Disabled));
    }

    #[test]
    fn deny_and_success_notices() {
        assert!(CopyDenyReason::Disabled
            .notice()
            .contains("WF_TUI_OSC52_CLIPBOARD"));
        assert_eq!(
            success_notice("message", "a\nb\nc"),
            "copied message (3 lines / 5 chars)"
        );
    }

    #[test]
    fn spec_parsing_covers_the_family() {
        assert_eq!(
            spec_or_default("", CopyDefaultTarget::Message),
            Ok(CopyTargetSpec::Message { from_end: 1 })
        );
        assert_eq!(
            spec_or_default("", CopyDefaultTarget::Code),
            Ok(CopyTargetSpec::Code { from_end: 1 })
        );
        assert_eq!(
            parse_explicit_spec("message"),
            Ok(CopyTargetSpec::Message { from_end: 1 })
        );
        assert_eq!(
            parse_explicit_spec("msg 2"),
            Ok(CopyTargetSpec::Message { from_end: 2 })
        );
        assert_eq!(
            parse_explicit_spec("code"),
            Ok(CopyTargetSpec::Code { from_end: 1 })
        );
        assert_eq!(
            parse_explicit_spec("code 2"),
            Ok(CopyTargetSpec::Code { from_end: 2 })
        );
        assert_eq!(
            parse_explicit_spec("tool"),
            Ok(CopyTargetSpec::Tool { from_end: 1 })
        );
        assert_eq!(
            parse_explicit_spec("USER 3"),
            Ok(CopyTargetSpec::User { from_end: 3 })
        );
        assert_eq!(
            parse_explicit_spec("reasoning"),
            Ok(CopyTargetSpec::Reasoning { from_end: 1 })
        );
        assert_eq!(parse_explicit_spec("all"), Ok(CopyTargetSpec::All));
        assert_eq!(parse_explicit_spec("id"), Ok(CopyTargetSpec::Id));
        assert_eq!(
            parse_explicit_spec("bogus"),
            Err(CopyResolveError::UnknownTarget)
        );
        assert_eq!(
            parse_explicit_spec("code nope"),
            Err(CopyResolveError::UnknownTarget)
        );
        assert_eq!(
            parse_explicit_spec("code 0"),
            Err(CopyResolveError::UnknownTarget)
        );
        assert_eq!(
            parse_explicit_spec("code 1 extra"),
            Err(CopyResolveError::UnknownTarget)
        );
        assert_eq!(
            parse_explicit_spec("all 2"),
            Err(CopyResolveError::UnknownTarget)
        );
    }

    #[test]
    fn code_extraction_handles_fences() {
        let text = "intro\n```rust\nlet x = 1;\n```\nmiddle\n```\nplain\n```\n";
        let blocks = extract_code_blocks(text);
        assert_eq!(blocks, vec!["let x = 1;".to_string(), "plain".to_string()]);
        let unclosed = "hi\n```py\nprint(1)\n";
        assert_eq!(extract_code_blocks(unclosed), vec!["print(1)".to_string()]);
        assert!(extract_code_blocks("no fences").is_empty());
    }

    #[test]
    fn code_extraction_covers_tilde_and_indented_blocks() {
        let text = "intro\n~~~rust\nlet a = 1;\n~~~\n\n    indented();\n    more();\n";
        assert_eq!(
            extract_code_blocks(text),
            vec!["let a = 1;".to_string(), "indented();\nmore();".to_string()]
        );
    }

    fn ready(resolution: CopyResolution) -> (String, String) {
        match resolution {
            CopyResolution::Ready { text, label } => (text, label),
            CopyResolution::ToolFetch { .. } => panic!("expected ready text"),
        }
    }

    #[test]
    fn resolve_enumerates_targets_and_failures() {
        let first = "see:\n```rust\nlet a = 1;\n```\nand:\n```\nb\n```\n";
        let sources = CopySources {
            messages: vec![first.to_string(), "latest".to_string()],
            code_blocks: vec!["let a = 1;".to_string(), "b".to_string()],
            tool_count: 3,
            users: vec!["first prompt".to_string(), "second prompt".to_string()],
            reasoning: vec!["think one".to_string(), "think two".to_string()],
            session_id: Some("sess-9".to_string()),
        };
        let (body, label) =
            ready(resolve_copy(CopyTargetSpec::Message { from_end: 2 }, &sources).expect("msg 2"));
        assert_eq!(body, first);
        assert_eq!(label, "message");
        let (body, label) =
            ready(resolve_copy(CopyTargetSpec::Code { from_end: 1 }, &sources).expect("last"));
        assert_eq!(body, "b");
        assert_eq!(label, "code block 2/2");
        let (body, _) =
            ready(resolve_copy(CopyTargetSpec::Code { from_end: 2 }, &sources).expect("prev"));
        assert_eq!(body, "let a = 1;");
        // `all` spans the whole transcript, like `code`: it reads the
        // transcript-wide block list, not the last message's contents.
        let (body, label) = ready(resolve_copy(CopyTargetSpec::All, &sources).expect("all"));
        assert_eq!(body, "let a = 1;\n\nb");
        assert_eq!(label, "2 code blocks");
        let (body, label) =
            ready(resolve_copy(CopyTargetSpec::User { from_end: 1 }, &sources).expect("user"));
        assert_eq!(body, "second prompt");
        assert_eq!(label, "user prompt");
        let (body, _) = ready(
            resolve_copy(CopyTargetSpec::Reasoning { from_end: 2 }, &sources).expect("reason"),
        );
        assert_eq!(body, "think one");
        assert_eq!(
            resolve_copy(CopyTargetSpec::Tool { from_end: 1 }, &sources),
            Ok(CopyResolution::ToolFetch {
                position: 2,
                label: "tool output".to_string()
            })
        );
        let (body, label) = ready(resolve_copy(CopyTargetSpec::Id, &sources).expect("id"));
        assert_eq!(body, "sess-9");
        assert_eq!(label, "session id");

        let empty = CopySources::default();
        assert_eq!(
            resolve_copy(CopyTargetSpec::Message { from_end: 1 }, &empty),
            Err(CopyResolveError::NoAssistantMessage)
        );
        assert_eq!(
            resolve_copy(CopyTargetSpec::Tool { from_end: 1 }, &empty),
            Err(CopyResolveError::NoToolOutput)
        );
        assert_eq!(
            resolve_copy(CopyTargetSpec::User { from_end: 1 }, &empty),
            Err(CopyResolveError::NoUserPrompt)
        );
        assert_eq!(
            resolve_copy(CopyTargetSpec::Reasoning { from_end: 1 }, &empty),
            Err(CopyResolveError::NoReasoning)
        );
        assert_eq!(
            resolve_copy(CopyTargetSpec::Code { from_end: 5 }, &sources),
            Err(CopyResolveError::OutOfRange {
                kind: "code block",
                requested: 5,
                total: 2
            })
        );
        assert_eq!(
            resolve_copy(CopyTargetSpec::Id, &empty),
            Err(CopyResolveError::NoSessionId)
        );
    }

    #[test]
    fn resolve_all_uses_the_whole_transcript() {
        let sources = CopySources {
            messages: vec!["latest reply without fences".to_string()],
            code_blocks: vec!["old".to_string(), "let a = 1;".to_string(), "b".to_string()],
            ..CopySources::default()
        };
        let (body, label) = ready(resolve_copy(CopyTargetSpec::All, &sources).expect("all"));
        assert_eq!(body, "old\n\nlet a = 1;\n\nb");
        assert_eq!(label, "3 code blocks");
        assert_eq!(
            resolve_copy(CopyTargetSpec::All, &CopySources::default()),
            Err(CopyResolveError::NoCodeBlocks)
        );
    }

    #[test]
    fn code_block_spans_track_source_lines() {
        let text = "intro\n```rust\nlet x = 1;\n```\nmiddle\n```\nplain\n";
        let spans = extract_code_blocks_with_lines(text);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].text, "let x = 1;");
        assert_eq!((spans[0].start_line, spans[0].end_line), (1, 3));
        assert_eq!(spans[1].text, "plain");
        assert_eq!((spans[1].start_line, spans[1].end_line), (5, 6));
    }
}
