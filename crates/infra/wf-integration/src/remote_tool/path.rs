//! Lexical remote-path resolution under one proxy root.
//!
//! Pure function with no IO: every proxied path argument passes through
//! here before reaching the backend. Escapes are rejected fail-closed; the
//! backend policy is the second gate, never the first.

/// Resolve a caller-supplied path under `remote_root`.
///
/// Rules: an empty path is rejected. A `~` path passes through only when no
/// root is configured (the backend expands it); with a root configured it
/// is rejected because the home directory is outside the proxied tree. An
/// absolute path must stay under the root when one is set, otherwise it
/// passes through normalized. A relative path joins under the root when
/// one is set, otherwise it passes through normalized. `..` segments can
/// never escape the root; attempts fail with a readable reason.
pub fn resolve_remote_path(remote_root: Option<&str>, input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("remote path must not be empty".to_string());
    }
    let root = remote_root.map(str::trim).filter(|root| !root.is_empty());
    if trimmed == "~" || trimmed.starts_with("~/") {
        return match root {
            Some(_) => Err(format!(
                "remote path '{trimmed}' is outside the proxied root; use a root-relative path instead"
            )),
            None => Ok(trimmed.to_string()),
        };
    }
    if trimmed.starts_with('/') {
        let normalized = normalize_posix(trimmed);
        match root {
            Some(root) => {
                let root = normalize_posix(root);
                if normalized == root || normalized.starts_with(&format!("{root}/")) {
                    Ok(normalized)
                } else {
                    Err(format!(
                        "remote path '{trimmed}' escapes the proxied root '{root}'"
                    ))
                }
            }
            None => Ok(normalized),
        }
    } else {
        match root {
            Some(root) => {
                let root = normalize_posix(root);
                let joined = format!("{root}/{trimmed}");
                let normalized = normalize_posix(&joined);
                if normalized == root || normalized.starts_with(&format!("{root}/")) {
                    Ok(normalized)
                } else {
                    Err(format!(
                        "remote path '{trimmed}' escapes the proxied root '{root}'"
                    ))
                }
            }
            None => Ok(normalize_posix(trimmed)),
        }
    }
}

/// Lexically normalize a `/`-separated path: collapse `.`, resolve inner
/// `..`, drop duplicate separators. Leading `..` of a relative path is
/// preserved; symlinks are not resolved (no IO happens here).
fn normalize_posix(path: &str) -> String {
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_join_under_the_root() {
        assert_eq!(
            resolve_remote_path(Some("/srv/app"), "a/b.txt"),
            Ok("/srv/app/a/b.txt".to_string())
        );
        assert_eq!(
            resolve_remote_path(Some("/srv/app"), "./a/./b.txt"),
            Ok("/srv/app/a/b.txt".to_string())
        );
        assert_eq!(
            resolve_remote_path(Some("/srv/app"), "a/../b.txt"),
            Ok("/srv/app/b.txt".to_string())
        );
    }

    #[test]
    fn escapes_are_rejected_fail_closed() {
        assert!(resolve_remote_path(Some("/srv/app"), "../etc/passwd").is_err());
        assert!(resolve_remote_path(Some("/srv/app"), "a/../../etc").is_err());
        assert!(resolve_remote_path(Some("/srv/app"), "/etc/passwd").is_err());
        assert!(resolve_remote_path(Some("/srv/app"), "~/.bashrc").is_err());
        assert!(resolve_remote_path(Some("/srv/app"), "").is_err());
        assert!(resolve_remote_path(Some("/srv/app"), "   ").is_err());
    }

    #[test]
    fn absolute_paths_under_the_root_pass_through() {
        assert_eq!(
            resolve_remote_path(Some("/srv/app"), "/srv/app"),
            Ok("/srv/app".to_string())
        );
        assert_eq!(
            resolve_remote_path(Some("/srv/app"), "/srv/app/x/../y"),
            Ok("/srv/app/y".to_string())
        );
    }

    #[test]
    fn root_prefix_confusion_does_not_pass() {
        assert!(resolve_remote_path(Some("/srv/app"), "/srv/application/x").is_err());
    }

    #[test]
    fn without_root_paths_pass_through_normalized() {
        assert_eq!(
            resolve_remote_path(None, "a/./b.txt"),
            Ok("a/b.txt".to_string())
        );
        assert_eq!(resolve_remote_path(None, "/x/../y"), Ok("/y".to_string()));
        assert_eq!(
            resolve_remote_path(None, "~/.bashrc"),
            Ok("~/.bashrc".to_string())
        );
    }
}
