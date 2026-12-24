//! Built-in sandbox profiles for language-server subprocesses.
//!
//! Language servers need what the strict shell profile denies: they
//! traverse the whole workspace, watch files, shell out to their own
//! toolchain (cargo, go tool, node), and occasionally bind loopback
//! ports. The profiles therefore use deny-list seccomp semantics
//! (default allow, dangerous syscalls killed), permit child processes
//! and loopback networking, and permit filesystem-modifying syscalls
//! so the server can maintain index caches under the workspace root.
//!
//! Two flavors share the same filesystem buckets:
//!
//! - [`LSP_PROFILE_NAME`] (`"lsp"`): best-effort Landlock enforcement.
//!   On Landlock-capable kernels the derived rules confine writes and
//!   removals to the workspace and temp directory; on other kernels the
//!   seccomp class-level gates remain.
//! - [`LSP_CONFINED_PROFILE_NAME`] (`"lsp-confined"`): required Landlock
//!   enforcement. Refuses to spawn where Landlock is unavailable instead
//!   of running unconfined.
//!
//! Both profiles carry the toolchain prefix in their read/execute
//! buckets: a confined process cannot exec its own binary or load its
//! libraries from directories the policy does not cover, so system and
//! `PATH` directories that exist at policy construction are included.
//! Only directories that exist are listed, because a required Landlock
//! rule cannot be installed for a path whose covered ancestor does not
//! exist.

use std::path::Path;

use wf_types::script::sandbox::{
    FilesystemPolicy, NetworkAccessType, NetworkPolicy, ProcessPolicy, SandboxMode, SandboxPolicy,
};

/// Profile name recognized in language-server settings
/// (`sandbox_profile` on a server entry): best-effort confinement.
pub const LSP_PROFILE_NAME: &str = "lsp";

/// Profile name for the fail-closed confined variant: spawn is refused
/// where Landlock cannot enforce the path policy.
pub const LSP_CONFINED_PROFILE_NAME: &str = "lsp-confined";

/// Existing directories a confined server needs to read and execute from:
/// fixed system locations plus every existing `PATH` entry. Missing
/// candidates are skipped so required Landlock rules stay installable.
fn existing_toolchain_dirs() -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    let mut push_existing = |candidate: &str| {
        if Path::new(candidate).is_dir() && !dirs.iter().any(|d| d == candidate) {
            dirs.push(candidate.to_string());
        }
    };
    for candidate in [
        "/usr",
        "/bin",
        "/lib",
        "/lib64",
        "/etc",
        "/usr/local",
        "/opt",
        "/System",
        "/Library",
    ] {
        push_existing(candidate);
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for entry in std::env::split_paths(&path_var) {
            if entry.is_dir() {
                let text = entry.to_string_lossy().into_owned();
                if !dirs.iter().any(|d| d == &text) {
                    dirs.push(text);
                }
            }
        }
    }
    dirs
}

/// Existing bin-style directories for the execute bucket.
fn existing_exec_dirs() -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    let mut push_existing = |candidate: &str| {
        if Path::new(candidate).is_dir() && !dirs.iter().any(|d| d == candidate) {
            dirs.push(candidate.to_string());
        }
    };
    // Ancestors of the bin directories are included because kernel path
    // traversal during execve needs EXECUTE (search) access on every
    // covered ancestor directory, not only on the binary's own directory.
    for candidate in [
        "/usr",
        "/usr/bin",
        "/bin",
        "/usr/local/bin",
        "/opt",
        "/opt/bin",
        "/usr/sbin",
    ] {
        push_existing(candidate);
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for entry in std::env::split_paths(&path_var) {
            if entry.is_dir() {
                let text = entry.to_string_lossy().into_owned();
                if !dirs.iter().any(|d| d == &text) {
                    dirs.push(text);
                }
            }
        }
    }
    dirs
}

fn lsp_filesystem_policy(root: &Path, temp_dir: Option<&Path>, confined: bool) -> FilesystemPolicy {
    let root_text = root.to_string_lossy().into_owned();
    let mut write_paths = vec![root_text.clone()];
    if let Some(tmp) = temp_dir {
        write_paths.push(tmp.to_string_lossy().into_owned());
    }
    let mut read_paths = vec![root_text.clone()];
    read_paths.extend(existing_toolchain_dirs());
    if let Some(tmp) = temp_dir {
        read_paths.push(tmp.to_string_lossy().into_owned());
    }
    let mut execute_paths = vec![root_text];
    execute_paths.extend(existing_exec_dirs());
    FilesystemPolicy {
        allowed_read_paths: Some(read_paths),
        allowed_write_paths: Some(write_paths.clone()),
        // The best-effort profile historically granted no explicit remove
        // paths; the confined profile grants removal exactly where writes
        // are granted, so editors can rename and delete workspace files
        // while Landlock still refuses removals anywhere else.
        allowed_remove_paths: Some(if confined { write_paths } else { Vec::new() }),
        allowed_execute_paths: Some(execute_paths),
        copy_on_write: None,
        max_file_size: None,
    }
}

fn lsp_policy_with_filesystem(filesystem: FilesystemPolicy) -> SandboxPolicy {
    SandboxPolicy {
        mode: Some(SandboxMode::Lenient),
        filesystem: Some(filesystem),
        process: Some(ProcessPolicy {
            allowed_child_processes: None,
            denied_child_processes: None,
            max_child_processes: None,
            allow_fork: Some(true),
            allow_exec: Some(true),
            // Deny-list semantics: only the base dangerous syscalls are
            // killed; exotic but legitimate server syscalls (inotify,
            // mmap-heavy indexing) keep working.
            allowlist_syscalls: Some(false),
        }),
        network: Some(NetworkPolicy {
            access_type: Some(NetworkAccessType::Localhost),
            allowed_domains: None,
            allowed_ports: None,
            allow_dns: Some(true),
        }),
        shell: None,
        python: None,
        javascript: None,
        lua: None,
        resource: None,
    }
}

/// Build the language-server policy for one workspace root.
pub fn lsp_server_policy(root: &Path, temp_dir: Option<&Path>) -> SandboxPolicy {
    lsp_policy_with_filesystem(lsp_filesystem_policy(root, temp_dir, false))
}

/// Build the confined language-server policy for one workspace root:
/// identical process/network posture, with explicit remove grants inside
/// the writable paths. Enforcement mode lives on the apply call
/// ([`apply_lsp_confined_profile`] selects required).
pub fn lsp_confined_server_policy(root: &Path, temp_dir: Option<&Path>) -> SandboxPolicy {
    lsp_policy_with_filesystem(lsp_filesystem_policy(root, temp_dir, true))
}

/// Apply the language-server profile to a tokio child command with
/// best-effort Landlock enforcement.
/// Fail-closed: an error means the caller must not spawn the server.
pub fn apply_lsp_profile(cmd: &mut tokio::process::Command, root: &Path) -> Result<(), String> {
    let temp_dir = std::env::temp_dir();
    let policy = lsp_server_policy(root, Some(&temp_dir));
    let opts = crate::cmd::ApplyOptions {
        clear_env: false,
        enforcement: crate::cmd::LandlockEnforcement::BestEffort,
        cwd: Some(root.to_path_buf()),
    };
    crate::cmd::apply_tokio(cmd, &policy, &opts)
        .map_err(|e| format!("failed to apply LSP sandbox profile: {e}"))
}

/// Apply the confined language-server profile: required Landlock
/// enforcement, so spawn fails on kernels and platforms without Landlock
/// instead of running the server unconfined.
pub fn apply_lsp_confined_profile(
    cmd: &mut tokio::process::Command,
    root: &Path,
) -> Result<(), String> {
    let temp_dir = std::env::temp_dir();
    let policy = lsp_confined_server_policy(root, Some(&temp_dir));
    let opts = crate::cmd::ApplyOptions {
        clear_env: false,
        enforcement: crate::cmd::LandlockEnforcement::Required,
        cwd: Some(root.to_path_buf()),
    };
    crate::cmd::apply_tokio(cmd, &policy, &opts)
        .map_err(|e| format!("failed to apply confined LSP sandbox profile: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn lsp_policy_permits_workspace_writes_fork_and_loopback() {
        let root = PathBuf::from("/tmp/ws");
        let policy = lsp_server_policy(&root, Some(&PathBuf::from("/tmp")));
        assert_eq!(policy.mode, Some(SandboxMode::Lenient));
        let process = policy.process.expect("process policy");
        assert_eq!(process.allow_fork, Some(true));
        assert_eq!(process.allow_exec, Some(true));
        assert_eq!(process.allowlist_syscalls, Some(false));
        let network = policy.network.expect("network policy");
        assert_eq!(network.access_type, Some(NetworkAccessType::Localhost));
        let filesystem = policy.filesystem.expect("filesystem policy");
        let writes = filesystem.allowed_write_paths.expect("write paths");
        assert!(writes.iter().any(|p| p == "/tmp/ws"));
        assert!(writes.iter().any(|p| p == "/tmp"));
    }

    #[test]
    fn confined_policy_grants_remove_exactly_inside_writable_paths() {
        let root = PathBuf::from("/tmp/ws");
        let policy = lsp_confined_server_policy(&root, Some(&PathBuf::from("/tmp")));
        let filesystem = policy.filesystem.expect("filesystem policy");
        let writes = filesystem.allowed_write_paths.clone().expect("write paths");
        let removes = filesystem.allowed_remove_paths.expect("remove paths");
        assert_eq!(removes, writes);
        // Every read/execute entry must exist or be the workspace root:
        // required Landlock rules cannot install entries whose existing
        // ancestor is uncovered.
        for path in filesystem
            .allowed_read_paths
            .expect("read paths")
            .iter()
            .chain(
                filesystem
                    .allowed_execute_paths
                    .expect("execute paths")
                    .iter(),
            )
        {
            assert!(
                Path::new(path).exists() || path == "/tmp/ws",
                "tool-chain path '{path}' must exist at policy construction"
            );
        }
    }

    #[test]
    fn confined_profile_name_is_stable() {
        assert_eq!(LSP_CONFINED_PROFILE_NAME, "lsp-confined");
        assert_eq!(LSP_PROFILE_NAME, "lsp");
    }
}
