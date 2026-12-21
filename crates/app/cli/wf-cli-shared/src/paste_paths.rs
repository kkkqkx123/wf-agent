//! Pasted-path parsing shared by the interactive frontends.
//!
//! A bracketed paste or a terminal drag-drop lands as text. When the
//! whole body is image paths, the frontends stage them exactly like an
//! explicit attach; anything else stays plain text. The tokenizer is
//! quote-aware so paths with spaces survive, file:// URLs decode to
//! local paths, and remote URLs never stage implicitly: pasting a link
//! inserts the link as text, while an explicit attach command may
//! still name a remote image.

/// Upper bound on path tokens one paste may stage. Beyond it the paste
/// is treated as ordinary text rather than a file list.
pub const MAX_PASTED_PATHS: usize = 32;

/// Split pasted text into path tokens: whitespace separates tokens
/// outside quotes, single and double quotes group, backslash escapes
/// the next character outside Windows quoting rules, and file:// URLs
/// decode to local paths. Returns `None` for an unterminated quote or
/// more than the token cap, which callers treat as plain text.
pub fn tokenize_pasted_paths(text: &str) -> Option<Vec<String>> {
    let windows = cfg!(target_os = "windows");
    let trimmed = text.trim();
    // A file:// listing may carry comment lines; drop them before the
    // token scan so they never become phantom paths.
    let input_owned: String;
    let input: &str = if trimmed.contains("file://") {
        input_owned = trimmed
            .lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");
        &input_owned
    } else {
        trimmed
    };
    let mut result: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let push = |current: &mut String, result: &mut Vec<String>| -> Option<()> {
        if current.is_empty() {
            return Some(());
        }
        let token = decode_file_url(current, windows).unwrap_or_else(|| current.clone());
        result.push(token);
        current.clear();
        if result.len() > MAX_PASTED_PATHS {
            return None;
        }
        Some(())
    };
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
                continue;
            }
            if c == '\\' && !windows && q == '"' {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
                continue;
            }
            current.push(c);
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '\\' if !windows => match chars.next() {
                Some(next) => current.push(next),
                None => current.push(c),
            },
            c if c.is_whitespace() => {
                push(&mut current, &mut result)?;
            }
            c => current.push(c),
        }
    }
    if quote.is_some() {
        return None;
    }
    push(&mut current, &mut result)?;
    Some(result)
}

/// Decode a file:// token to a local path. Encoded separators, foreign
/// hosts on non-Windows targets, and malformed URLs stay undecoded so
/// the caller's existence check rejects them and the paste falls back
/// to plain text.
fn decode_file_url(token: &str, windows: bool) -> Option<String> {
    let rest = token.strip_prefix("file://")?;
    let (host, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => return None,
    };
    if path.to_ascii_lowercase().contains("%2f") || path.to_ascii_lowercase().contains("%5c") {
        return None;
    }
    let decoded = percent_decode(path)?;
    if windows {
        let local = decoded
            .strip_prefix('/')
            .map(|p| p.to_string())
            .unwrap_or_else(|| decoded.clone());
        let local = local.replace('/', "\\");
        if !host.is_empty() && host != "localhost" {
            return Some(format!("\\\\{host}{local}"));
        }
        // Strip one leading slash before a drive letter already done
        // above; remaining backslash form is the Windows path.
        return Some(local);
    }
    if !host.is_empty() && host != "localhost" {
        return None;
    }
    Some(decoded)
}

/// Minimal percent-decoding for file URL paths. Invalid escapes reject
/// the whole token so a literal `%` in a real name is not mangled.
fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = char::from(bytes[i + 1]).to_digit(16)?;
            let lo = char::from(bytes[i + 2]).to_digit(16)?;
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Normalize a paste body for insertion into a text buffer: fold CRLF
/// and lone CR to LF, strip ANSI escape sequences, and drop C0
/// control characters other than newline and tab. A paste copied from
/// styled terminal output must never carry escape bytes into the
/// buffer, where they would render as garbage or drive the terminal.
pub fn sanitize_pasted_text(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len());
    let mut chars = normalized.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    let mut prev = '\0';
                    for next in chars.by_ref() {
                        if next == '\u{7}' || (prev == '\u{1b}' && next == '\\') {
                            break;
                        }
                        prev = next;
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }
        if c == '\u{7f}' || (c.is_control() && c != '\n' && c != '\t') {
            continue;
        }
        out.push(c);
    }
    out
}

/// Preview characters sampled from each end of a collapsed paste body.
const PASTED_PREVIEW_CHARS: usize = 10;
/// Hard cap on the rendered preview so a pathological body cannot widen
/// the placeholder past a readable label.
const PASTED_PREVIEW_MAX_CHARS: usize = 64;

/// Single-line, bracket-safe preview for a folded paste body. Long bodies
/// show both ends separated by ellipses so the user can confirm the copied
/// span without expanding; short bodies show their collapsed text once.
pub fn pasted_preview(body: &str) -> Option<String> {
    let normalized: String = body
        .chars()
        .map(|c| match c {
            '[' => '(',
            ']' => ')',
            c if c.is_control() => ' ',
            _ => c,
        })
        .collect();
    let collapsed = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let chars: Vec<char> = collapsed.chars().collect();
    let preview = if chars.len() <= PASTED_PREVIEW_CHARS * 2 {
        collapsed
    } else {
        let head: String = chars[..PASTED_PREVIEW_CHARS].iter().collect();
        let tail: String = chars[chars.len() - PASTED_PREVIEW_CHARS..]
            .iter()
            .collect();
        format!("{head}… …{tail}")
    };
    Some(preview.chars().take(PASTED_PREVIEW_MAX_CHARS).collect())
}

/// Placeholder label for a collapsed paste body: carries the unique index
/// frontends key their side table by, the line count and a head/tail
/// preview so the folded content is recognizable without expanding.
pub fn pasted_label(index: usize, body: &str) -> String {
    let lines = body.matches('\n').count() + 1;
    match pasted_preview(body) {
        Some(preview) => format!("[Pasted {index} ~{lines} lines | {preview}]"),
        None => format!("[Pasted {index} ~{lines} lines]"),
    }
}

/// Whether a paste body is large enough to fold behind a placeholder:
/// three or more lines of content, or more than 150 characters.
/// Frontends that cannot present multi-line input share this rule so
/// the same paste folds everywhere.
pub fn paste_should_collapse(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.matches('\n').count() + 1 >= 3 || trimmed.chars().count() > 150
}

/// One token classified from a pasted path list, preserving paste order so
/// the frontend can insert placeholders in the same sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PastedPathSpec {
    Image(String),
    File(String),
}

/// Whether a token looks like a filesystem path rather than a bare word, so
/// pasting ordinary prose that happens to name an existing file never stages.
fn has_path_shape(token: &str) -> bool {
    token.starts_with('/')
        || token.starts_with('~')
        || token.starts_with("./")
        || token.starts_with("../")
        || token.contains('/')
        || token.contains('\\')
}

/// Expand a leading `~/` against `HOME` so pasted home-relative paths stage.
fn expand_tilde(token: &str) -> Option<String> {
    if token == "~" {
        return std::env::var("HOME").ok();
    }
    let rest = token.strip_prefix("~/")?;
    let home = std::env::var("HOME").ok()?;
    Some(format!("{home}/{rest}"))
}

/// Classify a pasted path body into ordered image and text-file specs.
/// Returns `None` when any token is remote, malformed, missing or lacks a
/// path shape, so the caller falls back to inserting plain text.
pub fn paste_path_specs(text: &str) -> Option<Vec<PastedPathSpec>> {
    let tokens = tokenize_pasted_paths(text)?;
    if tokens.is_empty() {
        return None;
    }
    let mut specs = Vec::with_capacity(tokens.len());
    for token in tokens {
        if token.starts_with("http://") || token.starts_with("https://") {
            return None;
        }
        if let Some(rest) = token.strip_prefix("data:") {
            let mime = rest.split(';').next().unwrap_or("");
            let served = matches!(
                mime,
                "image/png" | "image/jpeg" | "image/gif" | "image/webp"
            );
            if !served {
                return None;
            }
            specs.push(PastedPathSpec::Image(token));
            continue;
        }
        if !has_path_shape(&token) {
            return None;
        }
        let resolved = expand_tilde(&token).unwrap_or_else(|| token.clone());
        let path = std::path::Path::new(&resolved);
        if !path.is_file() {
            return None;
        }
        if wf_types::message::media_type_for_image_path(&resolved).is_some() {
            specs.push(PastedPathSpec::Image(resolved));
        } else {
            specs.push(PastedPathSpec::File(resolved));
        }
    }
    Some(specs)
}

/// Whether pasted text is solely stageable image references: existing
/// local image files or inline `data:image/...` URLs, one per token.
/// Remote URLs deliberately return `None` so a pasted link stays text.
/// Any token that fails the check rejects the whole paste.
pub fn paste_image_specs(text: &str) -> Option<Vec<String>> {
    let specs = paste_path_specs(text)?;
    let mut images = Vec::with_capacity(specs.len());
    for spec in specs {
        match spec {
            PastedPathSpec::Image(spec) => images.push(spec),
            PastedPathSpec::File(_) => return None,
        }
    }
    (!images.is_empty()).then_some(images)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_image(name: &str) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("wf-paste-paths-{}-{name}", std::process::id()));
        std::fs::write(&path, b"png-bytes").expect("write temp image");
        path
    }

    #[test]
    fn quoted_and_escaped_paths_tokenize_as_one() {
        let tokens = tokenize_pasted_paths("\"/tmp/my shots/a.png\" '/tmp/b.png'").expect("tokens");
        assert_eq!(tokens, vec!["/tmp/my shots/a.png", "/tmp/b.png"]);
        if !cfg!(target_os = "windows") {
            let tokens = tokenize_pasted_paths("/tmp/my\\ shots/a.png").expect("tokens");
            assert_eq!(tokens, vec!["/tmp/my shots/a.png"]);
        }
    }

    #[test]
    fn unterminated_quote_and_overcap_lists_are_rejected() {
        assert_eq!(tokenize_pasted_paths("\"/tmp/a.png"), None);
        let many = (0..MAX_PASTED_PATHS + 1)
            .map(|i| format!("/tmp/{i}.png"))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(tokenize_pasted_paths(&many), None);
    }

    #[test]
    fn file_url_decodes_but_encoded_separator_stays_text() {
        if cfg!(target_os = "windows") {
            return;
        }
        let tokens = tokenize_pasted_paths("file:///tmp/a%20b.png").expect("tokens");
        assert_eq!(tokens, vec!["/tmp/a b.png"]);
        // An encoded slash is ambiguous; the token stays encoded, so
        // the existence check rejects the whole paste as plain text.
        assert_eq!(paste_image_specs("file:///tmp/a%2fb.png"), None);
        assert_eq!(paste_image_specs("file://remotehost/tmp/a.png"), None);
    }

    #[test]
    fn specs_require_every_token_to_be_a_local_image_or_data_url() {
        let path = temp_image("shot.png");
        let quoted = format!("\"{}\"", path.display());
        let specs = paste_image_specs(&quoted).expect("specs");
        assert_eq!(specs, vec![path.to_string_lossy().into_owned()]);
        let _ = std::fs::remove_file(&path);

        assert_eq!(paste_image_specs("https://example.com/a.png"), None);
        assert_eq!(paste_image_specs("/definitely/missing/a.png"), None);
        assert_eq!(
            paste_image_specs("data:image/png;base64,AA=="),
            Some(vec!["data:image/png;base64,AA==".to_string()])
        );
        assert_eq!(paste_image_specs("data:text/plain;base64,AA=="), None);
        // Mixed prose never stages, even beside a real image path.
        assert_eq!(paste_image_specs(&format!("look {quoted}")), None);
    }

    #[test]
    fn path_specs_classify_images_and_text_files_in_order() {
        let image = temp_image("mixed.png");
        let text = std::env::temp_dir().join(format!(
            "wf-paste-paths-{}-note.txt",
            std::process::id()
        ));
        std::fs::write(&text, b"hello").expect("write temp text");
        let quoted = format!(
            "\"{}\" \"{}\"",
            image.display(),
            text.display()
        );
        let specs = paste_path_specs(&quoted).expect("specs");
        assert_eq!(
            specs,
            vec![
                PastedPathSpec::Image(image.to_string_lossy().into_owned()),
                PastedPathSpec::File(text.to_string_lossy().into_owned()),
            ]
        );
        assert_eq!(paste_image_specs(&quoted), None);
        let _ = std::fs::remove_file(&image);
        let _ = std::fs::remove_file(&text);
        // A bare word naming an existing file must not stage.
        let bare = "README";
        assert_eq!(paste_path_specs(bare), None);
    }

    #[test]
    fn sanitize_strips_ansi_and_controls_but_keeps_newlines_and_tabs() {
        assert_eq!(
            sanitize_pasted_text("\u{1b}[31mred\u{1b}[0m\r\nplain\ttab"),
            "red\nplain\ttab"
        );
        assert_eq!(
            sanitize_pasted_text("a\u{1b}]8;;https://example.com\u{1b}\\link\u{1b}]8;;\u{1b}\\b"),
            "alinkb"
        );
        assert_eq!(sanitize_pasted_text("a\u{0}b\u{7f}c\u{1}d"), "abcd");
        assert_eq!(sanitize_pasted_text("\u{1b}[31"), "");
    }

    #[test]
    fn pasted_label_carries_index_count_and_preview() {
        assert_eq!(
            pasted_label(2, "one\ntwo\nthree"),
            "[Pasted 2 ~3 lines | one two three]"
        );
        assert_eq!(pasted_label(1, "single"), "[Pasted 1 ~1 lines | single]");
    }

    #[test]
    fn pasted_preview_shows_both_ends_and_sanitizes_brackets() {
        let body = "const alpha = 1;\nreturn alpha;";
        let preview = pasted_preview(body).expect("preview");
        assert!(preview.contains('…'));
        assert_eq!(
            pasted_preview("has [bracket]"),
            Some("has (bracket)".to_string())
        );
        assert_eq!(pasted_preview(" \n\t "), None);
        let label = pasted_label(3, body);
        assert!(label.starts_with("[Pasted 3 ~2 lines | "));
        let preview = label
            .strip_prefix("[Pasted 3 ~2 lines | ")
            .and_then(|rest| rest.strip_suffix(']'))
            .expect("preview suffix");
        assert!(!preview.contains('['));
    }
}
