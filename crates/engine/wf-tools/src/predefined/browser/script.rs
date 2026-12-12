//! Pure script helpers for the browser backend.
//!
//! The adapter never interprets a model script: it wraps the script with the
//! execution's space binding, and afterwards reads machine markers and
//! screenshot paths back out of the raw stdout. Everything in this module
//! is a string transformation, so it is unit-testable without a browser.

/// Prefix reserved for adapter-injected bindings. A model script declaring
/// one of these names fails fast with a clear error instead of silently
/// rebinding the execution's space.
pub const RESERVED_PREFIX: &str = "__WF_";
/// Marker line printed by the space-creation script.
pub const SPACE_MARKER: &str = "__WF_SPACE__:";
/// Prefix of the per-execution space name.
pub const SPACE_NAME_PREFIX: &str = "wf-";
/// Image extensions harvested from script output, lowercase.
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif"];

/// Build the space-creation script for one execution. `taskSpace(name)` is
/// reuse-or-create, so retrying the creation is safe.
pub fn create_space_script(space_name: &str) -> String {
    format!(
        "const {RESERVED_PREFIX}task = await taskSpace({space_name:?});\n\
         console.log({SPACE_MARKER:?} + {RESERVED_PREFIX}task.spaceId);\n"
    )
}

/// Build the space-release script for a numeric space id.
pub fn finish_space_script(space_id: u64) -> String {
    format!(
        "const {RESERVED_PREFIX}task = await taskSpace({space_id});\n\
         await {RESERVED_PREFIX}task.finish({{ keep: [] }});\n\
         console.log(\"finish:ok\");\n"
    )
}

/// Wrap a model script with the execution's space binding. The header binds
/// `task` (and only `task`); the model script runs verbatim after it and
/// its stdout passes through untouched.
pub fn wrap_script(space_id: u64, user_script: &str) -> String {
    format!("const task = await taskSpace({space_id});\n{user_script}\n")
}

/// Derive the execution's space name from its id. Only URL-safe characters
/// survive; the result stays unique per execution.
pub fn space_name_for(execution_id: &str) -> String {
    let mut name = String::with_capacity(execution_id.len() + SPACE_NAME_PREFIX.len());
    name.push_str(SPACE_NAME_PREFIX);
    for ch in execution_id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            name.push(ch);
        }
    }
    if name.len() == SPACE_NAME_PREFIX.len() {
        name.push_str("space");
    }
    name
}

/// Extract the numeric space id from creation-script stdout. `None` means
/// the service never printed the marker, which is a backend failure rather
/// than a parse ambiguity.
pub fn parse_space_id(stdout: &str) -> Option<u64> {
    stdout
        .lines()
        .filter_map(|line| line.trim().strip_prefix(SPACE_MARKER))
        .filter_map(|tail| tail.trim().parse::<u64>().ok())
        .next()
}

/// Whether a script declares an adapter-reserved binding. Checked before
/// spawning so the failure names the collision instead of misbehaving.
/// Any mention outside a line comment is rejected; the prefix is reserved
/// in every syntactic position, not only in declarations.
pub fn declares_reserved_binding(script: &str) -> bool {
    for line in script.lines() {
        let code = line.split("//").next().unwrap_or("");
        if code.contains(RESERVED_PREFIX) {
            return true;
        }
    }
    false
}

/// Collect image paths mentioned in script output. Windows-absolute and
/// Unix-absolute candidates with a supported image extension are returned;
/// existence is checked by the caller after translating to the local view.
pub fn harvest_image_paths(stdout: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for token in stdout.split(|ch: char| {
        ch.is_whitespace() || matches!(ch, '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '<' | '>')
    }) {
        let token = token.trim().trim_end_matches(['.', ',', ';', ':']);
        if token.len() < 8 || !(is_windows_absolute(token) || is_unix_absolute(token)) {
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if IMAGE_EXTENSIONS
            .iter()
            .any(|ext| lower.ends_with(&format!(".{ext}")))
            && !paths.contains(&token.to_string())
        {
            paths.push(token.to_string());
        }
    }
    paths
}

/// Whether the token is a Windows-absolute path in either separator style.
fn is_windows_absolute(token: &str) -> bool {
    let bytes = token.as_bytes();
    bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

/// Whether the token is a Unix-absolute path.
fn is_unix_absolute(token: &str) -> bool {
    token.starts_with('/') && token.len() > 1
}

/// Translate a Windows-absolute path to its WSL interop view (`C:\x` or
/// `C:/x` to `/mnt/c/x`). Backslashes become forward slashes.
pub fn translate_windows_path(raw: &str) -> Option<std::path::PathBuf> {
    if !is_windows_absolute(raw) {
        return None;
    }
    let drive = raw.as_bytes()[0].to_ascii_lowercase() as char;
    let tail = raw[2..].replace('\\', "/");
    Some(std::path::PathBuf::from(format!("/mnt/{drive}{tail}")))
}

/// Translate a harvested image path to a local path. Windows paths go
/// through the WSL interop view; Unix paths are used as reported.
pub fn translate_image_path(raw: &str) -> Option<std::path::PathBuf> {
    if is_windows_absolute(raw) {
        return translate_windows_path(raw);
    }
    if is_unix_absolute(raw) {
        return Some(std::path::PathBuf::from(raw));
    }
    None
}

/// Clip captured stdout to `max_chars` characters. Returns the text and
/// whether clipping happened, so the caller can note the truncation.
pub fn clip_stdout(text: &str, max_chars: usize) -> (String, bool) {
    if text.chars().count() <= max_chars {
        return (text.to_string(), false);
    }
    let head: String = text.chars().take(max_chars).collect();
    (
        format!("{head}\n[output truncated at {max_chars} characters]"),
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creation_script_is_reuse_or_create() {
        let script = create_space_script("wf-abc");
        assert!(script.contains("taskSpace(\"wf-abc\")"));
        assert!(script.contains(SPACE_MARKER));
    }

    #[test]
    fn space_name_keeps_only_safe_characters() {
        assert_eq!(space_name_for("exec-123_ABC"), "wf-exec-123_ABC");
        assert!(space_name_for("!!!").starts_with("wf-"));
    }

    #[test]
    fn space_id_is_read_from_the_marker_line() {
        assert_eq!(parse_space_id("noise\n__WF_SPACE__:42\n"), Some(42));
        assert_eq!(parse_space_id("no marker"), None);
        assert_eq!(parse_space_id("__WF_SPACE__:abc"), None);
    }

    #[test]
    fn reserved_bindings_are_rejected_before_spawn() {
        assert!(declares_reserved_binding("const __WF_x = 1;"));
        assert!(declares_reserved_binding("  let __WF_task;"));
        assert!(declares_reserved_binding("globalThis.__WF_x = 1;"));
        assert!(declares_reserved_binding("x = __WF_task;"));
        assert!(!declares_reserved_binding("const task = 1;"));
        assert!(!declares_reserved_binding(
            "// __WF_ mentioned in a comment"
        ));
    }

    #[test]
    fn image_paths_are_harvested_in_either_separator_style() {
        let stdout =
            "saved C:/Users/a/ego-shots/before.png and \"C:\\Users\\a\\after.JPG\" plus /tmp/x.png";
        let paths = harvest_image_paths(stdout);
        assert_eq!(paths.len(), 3);
        assert!(paths.iter().any(|path| path.ends_with("before.png")));
        assert!(paths.iter().any(|path| path.ends_with("after.JPG")));
        assert!(paths.iter().any(|path| path.ends_with("/tmp/x.png")));
    }

    #[test]
    fn non_image_paths_are_ignored() {
        assert!(harvest_image_paths("wrote C:/Users/a/report.pdf").is_empty());
        assert!(harvest_image_paths("nothing here").is_empty());
    }

    #[test]
    fn windows_paths_translate_to_the_wsl_view() {
        assert_eq!(
            translate_windows_path(r"C:\Users\a\b.png").as_deref(),
            Some(std::path::Path::new("/mnt/c/Users/a/b.png"))
        );
        assert_eq!(
            translate_windows_path("D:/shots/x.webp").as_deref(),
            Some(std::path::Path::new("/mnt/d/shots/x.webp"))
        );
        assert!(translate_windows_path("/tmp/x.png").is_none());
    }

    #[test]
    fn long_output_is_clipped_with_a_note() {
        let (text, clipped) = clip_stdout(&"y".repeat(100), 10);
        assert!(clipped);
        assert!(text.contains("truncated at 10"));
        let (text, clipped) = clip_stdout("short", 10);
        assert!(!clipped);
        assert_eq!(text, "short");
    }
}
