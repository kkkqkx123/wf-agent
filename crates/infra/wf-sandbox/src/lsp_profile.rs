//! Built-in sandbox profile for language-server subprocesses.
//!
//! Language servers need what the strict shell profile denies: they
//! traverse the whole workspace, watch files, shell out to their own
//! toolchain (cargo, go tool, node), and occasionally bind loopback
//! ports. The profile therefore uses deny-list seccomp semantics
//! (default allow, dangerous syscalls killed), permits child processes
//! and loopback networking, and permits filesystem-modifying syscalls
//! so the server can maintain index caches under the workspace root.
//! Landlock path confinement is deliberately not applied: a server
//! binary and its runtime libraries live outside the workspace, and
//! restricting reads to the root would break exec itself.

use std::path::Path;

use wf_types::script::sandbox::{
    FilesystemPolicy, NetworkAccessType, NetworkPolicy, ProcessPolicy, SandboxMode,
    SandboxPolicy,
};

/// Profile name recognized in language-server settings
/// (`sandbox_profile` on a server entry).
pub const LSP_PROFILE_NAME: &str = "lsp";

/// Build the language-server policy for one workspace root.
pub fn lsp_server_policy(root: &Path, temp_dir: Option<&Path>) -> SandboxPolicy {
    let root_text = root.to_string_lossy().into_owned();
    let mut write_paths = vec![root_text.clone()];
    if let Some(tmp) = temp_dir {
        write_paths.push(tmp.to_string_lossy().into_owned());
    }
    SandboxPolicy {
        mode: Some(SandboxMode::Lenient),
        filesystem: Some(FilesystemPolicy {
            allowed_read_paths: Some(vec![root_text.clone()]),
            allowed_write_paths: Some(write_paths),
            allowed_remove_paths: None,
            allowed_execute_paths: Some(vec![root_text]),
            copy_on_write: None,
            max_file_size: None,
        }),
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

/// Apply the language-server profile to a tokio child command.
/// Fail-closed: an error means the caller must not spawn the server.
pub fn apply_lsp_profile(
    cmd: &mut tokio::process::Command,
    root: &Path,
) -> Result<(), String> {
    let temp_dir = std::env::temp_dir();
    let policy = lsp_server_policy(root, Some(&temp_dir));
    let opts = crate::cmd::ApplyOptions {
        clear_env: false,
        path_policy: None,
        cwd: Some(root.to_path_buf()),
    };
    crate::cmd::apply_tokio(cmd, &policy, &opts)
        .map_err(|e| format!("failed to apply LSP sandbox profile: {e}"))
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
}
