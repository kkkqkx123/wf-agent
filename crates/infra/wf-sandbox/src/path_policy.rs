//! Single-source path policy derivation and path normalization for the
//! sandbox gateway.
//!
//! The merged `SandboxPolicy.filesystem` lists are the only configured
//! filesystem policy. [`derive_path_policy`] turns them into the internal
//! four-bucket [`PathPolicy`] that Landlock, seccomp and the overlay VFS all
//! consume, so the three layers cannot drift apart.
//!
//! [`normalize_path`] is the shared interpretation of a policy or subject
//! path: relative paths are absolutized against an explicit working
//! directory, the longest existing prefix is canonicalized (resolving
//! symlinks and `.`/`..` the way the kernel does), and the remaining
//! non-existent tail is normalized lexically. Landlock grants by inode and
//! the overlay checks by canonical prefix, which makes both layers agree on
//! symlink and `..` cases instead of each applying different semantics.

use std::path::{Component, Path, PathBuf};

use wf_types::script::sandbox::{FilesystemPolicy, PathPolicy};

/// Derive the internal path policy from the filesystem lists of a merged
/// sandbox policy. Unspecified (`None`) lists count as empty.
pub fn derive_path_policy(filesystem: &FilesystemPolicy) -> PathPolicy {
    PathPolicy {
        allowed_read: filesystem.allowed_read_paths.clone().unwrap_or_default(),
        allowed_write: filesystem.allowed_write_paths.clone().unwrap_or_default(),
        allowed_remove: filesystem.allowed_remove_paths.clone().unwrap_or_default(),
        allowed_execute: filesystem.allowed_execute_paths.clone().unwrap_or_default(),
    }
}

/// Derive from an optional filesystem policy (`None` derives empty).
pub fn derive_path_policy_opt(filesystem: Option<&FilesystemPolicy>) -> PathPolicy {
    match filesystem {
        Some(filesystem) => derive_path_policy(filesystem),
        None => PathPolicy::default(),
    }
}

/// Component-wise containment: `true` when `child` is `parent` itself or
/// lies beneath it. Unlike a string prefix test, `/repo/app` does not
/// contain `/repo/application`.
pub fn path_contains(parent: &Path, child: &Path) -> bool {
    child.starts_with(parent)
}

/// Longest prefix of `path` that exists on disk (a dangling symlink counts
/// as existing). Falls back to the root for absolute paths.
pub(crate) fn existing_prefix(path: &Path) -> PathBuf {
    for ancestor in path.ancestors() {
        if ancestor.symlink_metadata().is_ok() {
            return ancestor.to_path_buf();
        }
    }
    path.to_path_buf()
}

/// Normalize `raw` into the canonical-prefix-plus-lexical-tail form shared
/// by rule installation and overlay checks.
///
/// Relative paths require `cwd`; there is deliberately no fallback to the
/// process working directory, because a silently mis-bound rule is worse
/// than an explicit error. The longest existing prefix is canonicalized so
/// symlink components resolve exactly as they do for the kernel; the
/// non-existent tail is then appended with lexical `.`/`..` handling.
pub fn normalize_path(raw: &str, cwd: Option<&Path>) -> Result<PathBuf, String> {
    if raw.contains('\0') {
        return Err(format!("path '{raw}' must not contain NUL"));
    }
    if raw.trim().is_empty() {
        return Err("path must not be empty".to_string());
    }
    let candidate = Path::new(raw);
    let absolute = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        let cwd = cwd.ok_or_else(|| {
            format!("relative path '{raw}' requires a working directory to resolve against")
        })?;
        cwd.join(candidate)
    };
    normalize_absolute(&absolute)
}

/// Canonicalize the longest existing prefix of an absolute path and append
/// the lexically normalized remainder.
fn normalize_absolute(absolute: &Path) -> Result<PathBuf, String> {
    let mut current = absolute.to_path_buf();
    // A dangling symlink in the existing prefix cannot be canonicalized
    // directly; resolve its target and retry. The iteration cap turns
    // symlink loops into an error instead of an infinite loop.
    for _ in 0..40 {
        let prefix = existing_prefix(&current);
        match prefix.canonicalize() {
            Ok(mut result) => {
                let tail: Vec<Component<'_>> = current
                    .strip_prefix(&prefix)
                    .map(|rest| rest.components().collect())
                    .unwrap_or_default();
                for component in &tail {
                    match component {
                        Component::CurDir => {}
                        Component::ParentDir => {
                            result.pop();
                        }
                        Component::Normal(name) => result.push(name),
                        Component::RootDir | Component::Prefix(_) => {}
                    }
                }
                return Ok(result);
            }
            Err(_) => {
                let is_symlink = prefix
                    .symlink_metadata()
                    .map(|meta| meta.file_type().is_symlink())
                    .unwrap_or(false);
                if !is_symlink {
                    // The prefix exists but cannot be canonicalized for a
                    // non-link reason (e.g. a permission error on an
                    // ancestor): keep the lexical absolute form.
                    return Ok(lexically_normalize(&current));
                }
                let target = prefix
                    .read_link()
                    .map_err(|e| format!("cannot resolve symlink '{}': {e}", prefix.display()))?;
                let resolved = if target.is_absolute() {
                    target
                } else {
                    match prefix.parent() {
                        Some(parent) => parent.join(target),
                        None => {
                            return Err(format!(
                                "cannot resolve relative symlink '{}' without a parent",
                                prefix.display()
                            ))
                        }
                    }
                };
                let suffix = current
                    .strip_prefix(&prefix)
                    .map(Path::to_path_buf)
                    .unwrap_or_default();
                current = lexically_normalize(&resolved.join(suffix));
            }
        }
    }
    Err(format!(
        "path '{}' has too many levels of symbolic links",
        absolute.display()
    ))
}

/// Lexically collapse `.` and `..` components of an absolute path without
/// touching the filesystem.
fn lexically_normalize(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::RootDir => result.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            Component::Normal(name) => result.push(name),
            Component::Prefix(prefix) => result.push(prefix.as_os_str()),
        }
    }
    if result.as_os_str().is_empty() {
        result.push("/");
    }
    result
}

/// Resolve the installable path for one normalized policy entry.
///
/// An existing entry installs on itself. A non-existent entry falls back to
/// its longest existing prefix, but only when that prefix is already covered
/// by the same bucket (some entry of the bucket contains it): the fallback
/// then merely duplicates coverage the bucket already grants, instead of
/// widening the policy to a parent directory nobody allowed. When the
/// prefix is not covered, the entry cannot be installed and an error
/// describing it is returned.
pub(crate) fn resolve_install_path(
    normalized: &Path,
    bucket_entries: &[PathBuf],
) -> Result<PathBuf, String> {
    if normalized.symlink_metadata().is_ok() {
        return Ok(normalized.to_path_buf());
    }
    let prefix = existing_prefix(normalized);
    if bucket_entries
        .iter()
        .any(|entry| path_contains(entry, &prefix))
    {
        return Ok(prefix);
    }
    Err(format!(
        "path '{}' does not exist and its existing ancestor '{}' is not covered by the same policy bucket",
        normalized.display(),
        prefix.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp root");
        dir.canonicalize().expect("canonicalize temp root")
    }

    #[test]
    fn derive_maps_all_four_buckets_and_none_is_empty() {
        let filesystem = FilesystemPolicy {
            allowed_read_paths: Some(vec!["/r".to_string()]),
            allowed_write_paths: Some(vec!["/w".to_string()]),
            allowed_remove_paths: Some(vec!["/d".to_string()]),
            allowed_execute_paths: Some(vec!["/x".to_string()]),
            copy_on_write: None,
            max_file_size: None,
        };
        let derived = derive_path_policy(&filesystem);
        assert_eq!(derived.allowed_read, vec!["/r"]);
        assert_eq!(derived.allowed_write, vec!["/w"]);
        assert_eq!(derived.allowed_remove, vec!["/d"]);
        assert_eq!(derived.allowed_execute, vec!["/x"]);
        assert!(!derived.is_empty());

        let empty = derive_path_policy(&FilesystemPolicy::default());
        assert!(empty.is_empty());
        assert!(derive_path_policy_opt(None).is_empty());
    }

    #[test]
    fn normalize_absolute_existing_path_canonicalizes() {
        let root = temp_root("wf-pathnorm-existing");
        let nested = root.join("a/b");
        std::fs::create_dir_all(&nested).expect("create nested");
        assert_eq!(
            normalize_path(nested.to_str().unwrap(), None).unwrap(),
            nested
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn normalize_relative_resolves_against_cwd() {
        let root = temp_root("wf-pathnorm-relative");
        let resolved = normalize_path("sub/file.txt", Some(&root)).unwrap();
        assert_eq!(resolved, root.join("sub/file.txt"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn normalize_relative_without_cwd_is_error() {
        let err = normalize_path("relative/path", None).unwrap_err();
        assert!(err.contains("working directory"), "error: {err}");
    }

    #[test]
    fn normalize_tail_resolves_dotdot_lexically() {
        let root = temp_root("wf-pathnorm-dotdot");
        let resolved =
            normalize_path(&format!("{}/missing/../kept/./file", root.display()), None).unwrap();
        assert_eq!(resolved, root.join("kept/file"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn normalize_dotdot_after_existing_prefix_uses_kernel_semantics() {
        let root = temp_root("wf-pathnorm-kernel-dotdot");
        let real = root.join("real");
        std::fs::create_dir_all(&real).expect("create real");
        std::fs::write(real.join("f.txt"), b"x").expect("write fixture");
        let resolved =
            normalize_path(&format!("{}/real/../real/f.txt", root.display()), None).unwrap();
        assert_eq!(resolved, real.join("f.txt"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn normalize_symlink_escape_resolves_to_target() {
        let base = temp_root("wf-pathnorm-symlink");
        let inside = base.join("ws");
        let outside = base.join("outside");
        std::fs::create_dir_all(&inside).expect("create ws");
        std::fs::create_dir_all(&outside).expect("create outside");
        std::fs::write(outside.join("secret.txt"), b"s").expect("write secret");
        std::os::unix::fs::symlink(&outside, inside.join("link")).expect("create symlink");

        let resolved =
            normalize_path(&format!("{}/link/secret.txt", inside.display()), None).unwrap();
        assert_eq!(resolved, outside.join("secret.txt"));
        assert!(
            !path_contains(&inside, &resolved),
            "symlink escape must not be contained in the workspace"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn normalize_allowed_dir_that_is_a_symlink_resolves_to_target() {
        let base = temp_root("wf-pathnorm-symlink-dir");
        let real = base.join("real");
        std::fs::create_dir_all(&real).expect("create real");
        let alias = base.join("alias");
        std::os::unix::fs::symlink(&real, &alias).expect("create alias");

        let resolved = normalize_path(alias.to_str().unwrap(), None).unwrap();
        assert_eq!(resolved, real);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn normalize_dangling_symlink_resolves_to_missing_target() {
        let base = temp_root("wf-pathnorm-dangling");
        let outside = base.join("gone");
        std::os::unix::fs::symlink(&outside, base.join("link")).expect("create dangling link");

        let resolved = normalize_path(&format!("{}/link/file", base.display()), None).unwrap();
        assert_eq!(resolved, outside.join("file"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn resolve_install_path_falls_back_only_to_covered_ancestor() {
        let root = temp_root("wf-pathnorm-install");
        let covered = root.join("data");
        std::fs::create_dir_all(&covered).expect("create covered dir");
        let bucket = vec![covered.clone()];

        // Leaf does not exist yet, but the covered ancestor may carry the
        // rule so the child can create the leaf itself.
        let leaf = covered.join("not-yet/leaf");
        assert_eq!(
            resolve_install_path(&leaf, &bucket).unwrap(),
            covered,
            "fallback to a bucket-covered ancestor is installable"
        );

        // An entry whose existing ancestor is outside the bucket cannot be
        // installed without widening the policy.
        let stray = root.join("other").join("leaf");
        let err = resolve_install_path(&stray, &bucket).unwrap_err();
        assert!(err.contains("does not exist"), "error: {err}");

        // Existing entries install on themselves.
        assert_eq!(resolve_install_path(&covered, &bucket).unwrap(), covered);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn contains_is_component_wise() {
        assert!(path_contains(
            Path::new("/repo/app"),
            Path::new("/repo/app")
        ));
        assert!(path_contains(
            Path::new("/repo/app"),
            Path::new("/repo/app/src/main.rs")
        ));
        assert!(!path_contains(
            Path::new("/repo/app"),
            Path::new("/repo/application")
        ));
    }
}
