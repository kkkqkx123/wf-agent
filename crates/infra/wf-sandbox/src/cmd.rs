//! Reusable policy-driven command hardening gateway.
//!
//! The single place that turns a [`std::process::Command`] into a
//! policy-enforced process: seccomp-bpf (with `AUDIT_ARCH` validation,
//! deny-list or allow-list semantics), rlimits, a cleared environment and
//! Landlock filesystem rules. Both the sandbox execution strategies
//! (e.g. `os-hook`) and the shell/tool executors share this code so every
//! external command runs under the same enforcement instead of each caller
//! re-implementing a weaker variant.
//!
//! All hardening is applied in `pre_exec`, i.e. in the forked child before
//! `exec`, which means the parent process is never constrained and the child
//! starts confined from its first instruction.
//!
//! Landlock rules are derived from `policy.filesystem` in the parent
//! process (see [`LandlockEnforcement`]). A confined child can only execute
//! binaries and load libraries covered by its read/execute paths, so
//! policies that confine paths must also cover the toolchain prefix —
//! including ancestor directories of the binaries, whose search
//! permission execve checks as EXECUTE access.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use wf_types::script::sandbox::SandboxPolicy;

#[cfg(target_os = "linux")]
use crate::cmd_landlock::{self, ResolvedRule};
#[cfg(target_os = "linux")]
use crate::cmd_seccomp::build_filter;
#[cfg(target_os = "linux")]
use crate::path_policy::derive_path_policy_opt;

/// How strictly Landlock filesystem enforcement is required.
///
/// The path policy itself is always derived inside the gateway from the
/// merged `SandboxPolicy.filesystem` lists; callers only choose how a
/// missing kernel capability or an uninstallable path is handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LandlockEnforcement {
    /// Never install Landlock rules. Seccomp class-level filesystem gates
    /// remain as the only kernel filesystem control.
    Off,
    /// Install Landlock rules when the kernel supports them and every path
    /// can be installed; otherwise warn in the parent and fall back to the
    /// seccomp class-level gates. This is not path-level enforcement.
    #[default]
    BestEffort,
    /// Fail closed in the parent process: refuse to spawn when Landlock is
    /// unavailable (old kernel, LSM disabled, or a non-Linux platform) or
    /// when any configured path cannot be installed.
    Required,
}

/// Landlock enforcement a policy's declared path intent requires: any
/// non-empty derived path bucket means the operator configured path
/// restrictions, so kernel enforcement is required and spawn fails
/// closed when Landlock is unavailable. An empty derivation keeps
/// best-effort: only the seccomp class-level gate was ever configured,
/// and demanding Landlock on old kernels would break every command for
/// no path-level gain. Pure function of the policy; every gateway caller
/// (shell spawn, exec strategies, CLI tools, ACP terminals) shares it.
pub fn enforcement_for_policy(policy: &SandboxPolicy) -> LandlockEnforcement {
    if crate::path_policy::derive_path_policy_opt(policy.filesystem.as_ref()).is_empty() {
        LandlockEnforcement::BestEffort
    } else {
        LandlockEnforcement::Required
    }
}

/// Options controlling how a command is hardened.
#[derive(Debug, Clone, Default)]
pub struct ApplyOptions {
    /// When `true` the child starts from a cleared environment plus a minimal
    /// default environment (PATH/HOME/TMPDIR when previously set). Explicit
    /// variables overlaid by the caller afterwards still apply. This prevents
    /// host secrets (tokens, keys, proxy config) from leaking into the
    /// sandboxed process.
    pub clear_env: bool,
    /// Landlock enforcement mode. Defaults to
    /// [`LandlockEnforcement::BestEffort`].
    pub enforcement: LandlockEnforcement,
    /// Working directory of the child, used to absolutize relative
    /// filesystem policy paths before Landlock rules are derived. `apply`
    /// prefers the command's configured cwd; `apply_tokio` cannot query it,
    /// so set this explicitly when using `apply_tokio` with a relative
    /// filesystem policy. A relative policy path without any working
    /// directory cannot be installed.
    pub cwd: Option<PathBuf>,
}

/// Apply policy hardening to a `std::process::Command`. No-op on non-Linux.
///
/// Errors are reported for the caller to decide whether the command should
/// fail closed; a command that cannot be hardened must not silently run
/// unhardened.
pub fn apply(cmd: &mut Command, policy: &SandboxPolicy, opts: &ApplyOptions) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let cwd = cmd
            .get_current_dir()
            .map(Path::to_path_buf)
            .or_else(|| opts.cwd.clone());
        let prepared = prepare(policy, opts, cwd)?;
        if opts.clear_env {
            let overlay = overlay_envs_std(cmd);
            cmd.env_clear();
            apply_minimal_env(
                &mut |k, v| {
                    cmd.env(k, v);
                },
                &overlay,
            );
        }
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(move || {
                pre_exec_setup(
                    &prepared.filters,
                    prepared.memory_limit_mb,
                    prepared.max_file_size,
                    &prepared.landlock_rules,
                    prepared.landlock_handled,
                )
            });
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (cmd, policy);
        non_linux_enforcement_check(opts)
    }
}

/// Apply policy hardening to a `tokio::process::Command` (same semantics as
/// [`apply`], for async call sites using the tokio process API).
///
/// tokio tracks its explicit environment internally: `env_clear` only
/// drops the inherited environment, so variables set before or after this
/// call both survive. Relative filesystem policy paths need
/// [`ApplyOptions::cwd`].
pub fn apply_tokio(
    cmd: &mut tokio::process::Command,
    policy: &SandboxPolicy,
    opts: &ApplyOptions,
) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let cwd = opts.cwd.clone();
        let prepared = prepare(policy, opts, cwd)?;
        if opts.clear_env {
            cmd.env_clear();
            apply_minimal_env(
                &mut |k, v| {
                    cmd.env(k, v);
                },
                &[],
            );
        }
        unsafe {
            cmd.pre_exec(move || {
                pre_exec_setup(
                    &prepared.filters,
                    prepared.memory_limit_mb,
                    prepared.max_file_size,
                    &prepared.landlock_rules,
                    prepared.landlock_handled,
                )
            });
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (cmd, policy);
        non_linux_enforcement_check(opts)
    }
}

/// Required enforcement cannot be honored where Landlock does not exist:
/// the capability itself is missing, so refusing to spawn is the only
/// honest outcome. Best-effort and off modes stay no-ops here.
#[cfg(not(target_os = "linux"))]
fn non_linux_enforcement_check(opts: &ApplyOptions) -> io::Result<()> {
    if opts.enforcement == LandlockEnforcement::Required {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Landlock enforcement is required but Landlock is not available on this platform (Linux only)",
        ))
    } else {
        Ok(())
    }
}

/// Prepared state shared by the std and tokio entry points.
#[cfg(target_os = "linux")]
#[derive(Debug)]
struct Prepared {
    filters: Vec<libc::sock_filter>,
    memory_limit_mb: u64,
    max_file_size: u64,
    landlock_rules: Vec<ResolvedRule>,
    landlock_handled: u64,
    /// Whether Landlock answered for filesystem refusals during filter
    /// construction. Read by tests asserting the enforcement decision;
    /// production behavior keys off `landlock_rules` emptiness, which is
    /// equivalent by construction.
    #[allow(dead_code)]
    landlock_active: bool,
}

#[cfg(target_os = "linux")]
fn prepare(
    policy: &SandboxPolicy,
    opts: &ApplyOptions,
    cwd: Option<PathBuf>,
) -> io::Result<Prepared> {
    let abi = if cmd_landlock::landlock_available() {
        cmd_landlock::landlock_abi()
    } else {
        0
    };
    prepare_with_abi(policy, opts, cwd, abi)
}

/// Parent-side preparation with an injectable ABI probe result (0 means
/// Landlock unavailable), so enforcement decisions are testable without
/// depending on the host kernel.
///
/// Order matters: the path policy is derived and Landlock activity is
/// decided first, then the seccomp filter is built knowing whether
/// Landlock will answer filesystem refusals with EACCES.
#[cfg(target_os = "linux")]
fn prepare_with_abi(
    policy: &SandboxPolicy,
    opts: &ApplyOptions,
    cwd: Option<PathBuf>,
    abi: u32,
) -> io::Result<Prepared> {
    let derived = derive_path_policy_opt(policy.filesystem.as_ref());
    let mut landlock_rules: Vec<ResolvedRule> = Vec::new();
    let mut landlock_handled: u64 = 0;

    if opts.enforcement != LandlockEnforcement::Off {
        if abi == 0 {
            if opts.enforcement == LandlockEnforcement::Required {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Landlock enforcement is required but Landlock is not available on this kernel \
                     (requires kernel >= 5.13 with the Landlock LSM enabled)",
                ));
            }
            if !derived.is_empty() {
                warn_landlock_unavailable(&derived);
            }
        } else if !derived.is_empty() {
            let (rules, errors) = cmd_landlock::resolve_rules(&derived, cwd.as_deref(), abi);
            if !errors.is_empty() {
                if opts.enforcement == LandlockEnforcement::Required {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!(
                            "Landlock path policy cannot be installed: {}",
                            errors.join("; ")
                        ),
                    ));
                }
                for error in &errors {
                    tracing::warn!(
                        error = %error,
                        "filesystem policy path will not be Landlock-enforced; seccomp class-level gates still apply"
                    );
                }
            }
            landlock_rules = rules;
            landlock_handled = cmd_landlock::handled_access_fs(abi);
        }
    }

    let landlock_active = !landlock_rules.is_empty();
    let filters = build_filter(policy, landlock_active)?;
    let memory_limit_mb = policy
        .resource
        .as_ref()
        .and_then(|r| r.memory_limit_mb)
        .unwrap_or(0);
    let max_file_size = policy
        .filesystem
        .as_ref()
        .and_then(|f| f.max_file_size)
        .unwrap_or(0);
    Ok(Prepared {
        filters,
        memory_limit_mb,
        max_file_size,
        landlock_rules,
        landlock_handled,
        landlock_active,
    })
}

/// Warn once per process that a configured filesystem policy will not be
/// kernel-enforced because Landlock is unavailable.
#[cfg(target_os = "linux")]
fn warn_landlock_unavailable(derived: &wf_types::script::sandbox::PathPolicy) {
    static WARNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    if WARNED.set(()).is_ok() {
        let (read, write, remove, execute) = (
            derived.allowed_read.len(),
            derived.allowed_write.len(),
            derived.allowed_remove.len(),
            derived.allowed_execute.len(),
        );
        tracing::warn!(
            read_paths = read,
            write_paths = write,
            remove_paths = remove,
            execute_paths = execute,
            "Landlock is not available on this kernel; configured filesystem paths will not be path-enforced, only seccomp class-level filesystem gates apply"
        );
    }
}

/// Parent-environment keys a confined child may keep. Everything else is
/// dropped: a third-party or model-driven process must not inherit host
/// credentials (API keys, cloud tokens, proxy secrets) by default.
/// Callers overlay explicit variables on top of this list. This is the
/// single source shared by the sandbox gateway, stdio MCP children and
/// PTY shell sessions so the lists cannot drift.
pub const MINIMAL_ENV_KEEP: &[&str] = &[
    "PATH",
    "HOME",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "SystemRoot",
    "PATHEXT",
];

/// Default PATH for Unix children when the parent environment has none.
const DEFAULT_UNIX_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// The minimal environment a confined child starts from: whitelisted
/// parent carry-overs ([`MINIMAL_ENV_KEEP`]), with a sane default PATH on
/// Unix when the parent has none. A pure function of the parent
/// environment so tests can assert the exact surface without spawning.
pub fn minimal_env_entries() -> Vec<(String, String)> {
    let mut entries: Vec<(String, String)> = MINIMAL_ENV_KEEP
        .iter()
        .filter_map(|key| {
            std::env::var(key)
                .ok()
                .map(|value| ((*key).to_string(), value))
        })
        .collect();
    #[cfg(unix)]
    if !entries.iter().any(|(key, _)| key == "PATH") {
        entries.push(("PATH".to_string(), DEFAULT_UNIX_PATH.to_string()));
    }
    entries
}

/// Overlay entries currently set on the command (explicit `Command::env`).
#[cfg(target_os = "linux")]
fn overlay_envs_std(cmd: &Command) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    cmd.get_envs()
        .filter_map(|(k, v)| v.map(|v| (k.to_owned(), v.to_owned())))
        .collect()
}

/// Clear the inherited environment and install a minimal one (default PATH
/// plus HOME/TMPDIR carried over from the parent when set). Explicit
/// variables already set on the command are preserved and re-applied.
fn apply_minimal_env(
    set: &mut dyn FnMut(&std::ffi::OsStr, &std::ffi::OsStr),
    overlay: &[(std::ffi::OsString, std::ffi::OsString)],
) {
    #[cfg(target_os = "linux")]
    {
        for (key, value) in minimal_env_entries() {
            set(std::ffi::OsStr::new(&key), std::ffi::OsStr::new(&value));
        }
        for (key, value) in overlay {
            set(key, value);
        }
    }
}

#[cfg(target_os = "linux")]
fn pre_exec_setup(
    filters: &[libc::sock_filter],
    memory_limit_mb: u64,
    max_file_size: u64,
    landlock_rules: &[ResolvedRule],
    landlock_handled: u64,
) -> io::Result<()> {
    // Runs in the single-threaded fork child; every raw call here is safe
    // only under that contract (no locks, no allocation, no unwinding).
    unsafe {
        if memory_limit_mb > 0 {
            let bytes = memory_limit_mb * 1024 * 1024;
            let rlim = libc::rlimit {
                rlim_cur: bytes,
                rlim_max: bytes,
            };
            if libc::setrlimit(libc::RLIMIT_AS, &rlim) < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        if max_file_size > 0 {
            let rlim = libc::rlimit {
                rlim_cur: max_file_size,
                rlim_max: max_file_size,
            };
            if libc::setrlimit(libc::RLIMIT_FSIZE, &rlim) < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0 {
            return Err(io::Error::last_os_error());
        }
        if !landlock_rules.is_empty() {
            cmd_landlock::apply_landlock(landlock_rules, landlock_handled)?;
        }
        let prog = libc::sock_fprog {
            len: filters.len() as u16,
            filter: filters.as_ptr() as *mut libc::sock_filter,
        };
        if libc::syscall(
            libc::SYS_seccomp,
            libc::SECCOMP_SET_MODE_FILTER,
            0i32,
            &prog as *const libc::sock_fprog,
        ) < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use wf_types::script::sandbox::{FilesystemPolicy, SandboxPolicy};

    fn policy_with_read(read: Vec<String>) -> SandboxPolicy {
        SandboxPolicy {
            mode: None,
            shell: None,
            python: None,
            javascript: None,
            lua: None,
            filesystem: Some(FilesystemPolicy {
                allowed_read_paths: Some(read),
                ..FilesystemPolicy::default()
            }),
            process: None,
            network: None,
            resource: None,
        }
    }

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp root");
        dir.canonicalize().expect("canonicalize temp root")
    }

    #[test]
    fn minimal_env_entries_keep_whitelist_and_drop_secrets() {
        std::env::set_var("WF_MIN_ENV_SECRET", "top-secret");
        let entries = minimal_env_entries();
        std::env::remove_var("WF_MIN_ENV_SECRET");
        assert!(
            entries.iter().all(|(key, _)| key != "WF_MIN_ENV_SECRET"),
            "secret must not be carried over: {entries:?}"
        );
        assert!(
            entries.iter().any(|(key, _)| key == "PATH"),
            "PATH (parent or default) must be present: {entries:?}"
        );
        for (key, _) in &entries {
            assert!(
                MINIMAL_ENV_KEEP.contains(&key.as_str()),
                "unexpected key carried over: {key}"
            );
        }
    }

    #[test]
    fn required_fails_closed_when_kernel_has_no_landlock() {
        let policy = policy_with_read(vec!["/tmp".to_string()]);
        let opts = ApplyOptions {
            enforcement: LandlockEnforcement::Required,
            ..ApplyOptions::default()
        };
        let err = prepare_with_abi(&policy, &opts, None, 0).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
        assert!(err.to_string().contains("Landlock"), "error: {err}");
    }

    #[test]
    fn best_effort_without_landlock_keeps_seccomp_fallback() {
        let policy = policy_with_read(vec!["/tmp".to_string()]);
        let prepared = prepare_with_abi(&policy, &ApplyOptions::default(), None, 0)
            .expect("best effort prepares");
        assert!(!prepared.landlock_active);
        assert!(prepared.landlock_rules.is_empty());
        assert!(
            !prepared.filters.is_empty(),
            "seccomp fallback filter must exist"
        );
    }

    #[test]
    fn off_never_activates_landlock() {
        let root = temp_root("wf-cmd-off");
        let policy = policy_with_read(vec![root.to_string_lossy().into_owned()]);
        let opts = ApplyOptions {
            enforcement: LandlockEnforcement::Off,
            ..ApplyOptions::default()
        };
        let prepared = prepare_with_abi(&policy, &opts, None, 2).expect("off prepares");
        assert!(!prepared.landlock_active);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn active_landlock_installs_rules_for_derived_paths() {
        let root = temp_root("wf-cmd-active");
        let policy = policy_with_read(vec![root.to_string_lossy().into_owned()]);
        let prepared =
            prepare_with_abi(&policy, &ApplyOptions::default(), None, 2).expect("active prepares");
        assert!(prepared.landlock_active);
        assert!(prepared.landlock_rules.iter().any(|r| r.path == root));
        // ABI 2 handled set must include TRUNCATE.
        assert_ne!(
            prepared.landlock_handled & cmd_landlock::handled_access_fs(2),
            0
        );
        assert_eq!(
            prepared.landlock_handled,
            cmd_landlock::handled_access_fs(2)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn required_rejects_uninstallable_paths_before_spawn() {
        let root = temp_root("wf-cmd-required-err");
        let policy = policy_with_read(vec![root
            .join("missing/leaf")
            .to_string_lossy()
            .into_owned()]);
        let opts = ApplyOptions {
            enforcement: LandlockEnforcement::Required,
            ..ApplyOptions::default()
        };
        let err = prepare_with_abi(&policy, &opts, None, 1).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(
            err.to_string().contains("cannot be installed"),
            "error: {err}"
        );

        // The same policy under best effort prepares with no active rules.
        let prepared = prepare_with_abi(&policy, &ApplyOptions::default(), None, 1)
            .expect("best effort tolerates the uninstallable path");
        assert!(!prepared.landlock_active);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn required_rejects_relative_paths_without_cwd() {
        let policy = policy_with_read(vec!["relative/dir".to_string()]);
        let opts = ApplyOptions {
            enforcement: LandlockEnforcement::Required,
            ..ApplyOptions::default()
        };
        let err = prepare_with_abi(&policy, &opts, None, 1).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn empty_derived_policy_never_activates_landlock() {
        let policy = policy_with_read(vec![]);
        let prepared = prepare_with_abi(&policy, &ApplyOptions::default(), None, 2)
            .expect("empty policy prepares");
        assert!(!prepared.landlock_active);
        assert!(
            !prepared.filters.is_empty(),
            "strict seccomp fallback stays"
        );
        // Required with an empty policy still demands a capable kernel.
        let opts = ApplyOptions {
            enforcement: LandlockEnforcement::Required,
            ..ApplyOptions::default()
        };
        assert!(prepare_with_abi(&policy, &opts, None, 0).is_err());
        let prepared = prepare_with_abi(&policy, &opts, None, 1).expect("required empty prepares");
        assert!(!prepared.landlock_active);
    }
}
