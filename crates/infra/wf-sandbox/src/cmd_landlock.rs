//! Landlock filesystem enforcement for the command hardening gateway.
//!
//! Applies path-beneath rules in the forked child before exec so the
//! sandboxed process can only touch the directories the policy allows.
//!
//! All probing and rule resolution happens in the parent process
//! ([`resolve_rules`]); the child-side [`apply_landlock`] only executes the
//! deterministic syscalls, because a forked child cannot log and should not
//! be the place that discovers the kernel lacks Landlock.

use std::io;
use std::path::{Path, PathBuf};

use wf_types::script::sandbox::PathPolicy;

use crate::path_policy::{normalize_path, resolve_install_path};

const SYS_LANDLOCK_CREATE_RULESET: i64 = 444;
const SYS_LANDLOCK_ADD_RULE: i64 = 445;
const SYS_LANDLOCK_RESTRICT_SELF: i64 = 446;
const LANDLOCK_RULE_PATH_BENEATH: u32 = 1;

const LANDLOCK_ACCESS_FS_EXECUTE: u64 = 1 << 0;
const LANDLOCK_ACCESS_FS_WRITE_FILE: u64 = 1 << 1;
const LANDLOCK_ACCESS_FS_READ_FILE: u64 = 1 << 2;
const LANDLOCK_ACCESS_FS_READ_DIR: u64 = 1 << 3;
const LANDLOCK_ACCESS_FS_REMOVE_DIR: u64 = 1 << 4;
const LANDLOCK_ACCESS_FS_REMOVE_FILE: u64 = 1 << 5;
const LANDLOCK_ACCESS_FS_MAKE_CHAR: u64 = 1 << 6;
const LANDLOCK_ACCESS_FS_MAKE_DIR: u64 = 1 << 7;
const LANDLOCK_ACCESS_FS_MAKE_REG: u64 = 1 << 8;
const LANDLOCK_ACCESS_FS_MAKE_SOCK: u64 = 1 << 9;
const LANDLOCK_ACCESS_FS_MAKE_FIFO: u64 = 1 << 10;
const LANDLOCK_ACCESS_FS_MAKE_BLOCK: u64 = 1 << 11;
const LANDLOCK_ACCESS_FS_MAKE_SYM: u64 = 1 << 12;
/// ABI 2 and later (kernel 5.19+).
const LANDLOCK_ACCESS_FS_TRUNCATE: u64 = 1 << 13;
/// ABI 3 and later (kernel 6.2+). Probed for availability but deliberately
/// not part of the handled set: enabling REFER changes the checks applied
/// to rename/link across directories and needs its own integration
/// validation before it can be turned on.
const LANDLOCK_ACCESS_FS_REFER: u64 = 1 << 14;

/// All ABI-v1 access rights (the fallback for kernels without probing).
const LANDLOCK_HANDLED_FS_V1: u64 = LANDLOCK_ACCESS_FS_EXECUTE
    | LANDLOCK_ACCESS_FS_WRITE_FILE
    | LANDLOCK_ACCESS_FS_READ_FILE
    | LANDLOCK_ACCESS_FS_READ_DIR
    | LANDLOCK_ACCESS_FS_REMOVE_DIR
    | LANDLOCK_ACCESS_FS_REMOVE_FILE
    | LANDLOCK_ACCESS_FS_MAKE_CHAR
    | LANDLOCK_ACCESS_FS_MAKE_DIR
    | LANDLOCK_ACCESS_FS_MAKE_REG
    | LANDLOCK_ACCESS_FS_MAKE_SOCK
    | LANDLOCK_ACCESS_FS_MAKE_FIFO
    | LANDLOCK_ACCESS_FS_MAKE_BLOCK
    | LANDLOCK_ACCESS_FS_MAKE_SYM;

/// The handled-access mask for a probed ABI version. TRUNCATE joins at ABI
/// 2 and later; REFER stays out at every ABI (see its constant).
pub(crate) fn handled_access_fs(abi: u32) -> u64 {
    let mut handled = LANDLOCK_HANDLED_FS_V1;
    if abi >= 2 {
        handled |= LANDLOCK_ACCESS_FS_TRUNCATE;
    }
    handled
}

/// Per-bucket access masks for one ABI version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AccessMasks {
    pub read: u64,
    pub write: u64,
    pub remove: u64,
    pub execute: u64,
}

/// Compute the access mask of every bucket.
///
/// Read implies execute only while the execute bucket is empty (the
/// historical two-bucket behavior). Once an execute bucket exists, read
/// loses EXECUTE and execution rights come from that bucket alone.
/// Write never implies remove; remove is the full write set plus the
/// REMOVE bits. TRUNCATE, where the ABI supports it, rides with the write
/// and remove buckets because truncation is a form of writing.
pub(crate) fn access_masks(abi: u32, execute_bucket_empty: bool) -> AccessMasks {
    let truncate = if abi >= 2 {
        LANDLOCK_ACCESS_FS_TRUNCATE
    } else {
        0
    };
    let read_base = LANDLOCK_ACCESS_FS_READ_FILE | LANDLOCK_ACCESS_FS_READ_DIR;
    let read = if execute_bucket_empty {
        read_base | LANDLOCK_ACCESS_FS_EXECUTE
    } else {
        read_base
    };
    let write = read
        | LANDLOCK_ACCESS_FS_WRITE_FILE
        | LANDLOCK_ACCESS_FS_MAKE_REG
        | LANDLOCK_ACCESS_FS_MAKE_DIR
        | LANDLOCK_ACCESS_FS_MAKE_SYM
        | LANDLOCK_ACCESS_FS_MAKE_SOCK
        | LANDLOCK_ACCESS_FS_MAKE_FIFO
        | LANDLOCK_ACCESS_FS_MAKE_CHAR
        | LANDLOCK_ACCESS_FS_MAKE_BLOCK
        | truncate;
    let remove = write | LANDLOCK_ACCESS_FS_REMOVE_FILE | LANDLOCK_ACCESS_FS_REMOVE_DIR;
    AccessMasks {
        read,
        write,
        remove,
        execute: LANDLOCK_ACCESS_FS_EXECUTE,
    }
}

#[repr(C)]
struct LandlockRulesetAttr {
    handled_access_fs: u64,
}

#[repr(C)]
struct LandlockPathBeneathAttr {
    allowed_access: u64,
    parent_fd: i32,
}

/// Create a ruleset carrying `handled` and return its fd, or `None` when the
/// kernel rejects the handled set. The size argument must be the struct
/// size; 0 is rejected with EINVAL even though the struct is small.
fn try_create_ruleset(handled: u64) -> Option<i32> {
    let attr = LandlockRulesetAttr {
        handled_access_fs: handled,
    };
    let fd = unsafe {
        libc::syscall(
            SYS_LANDLOCK_CREATE_RULESET,
            &attr as *const _,
            std::mem::size_of::<LandlockRulesetAttr>(),
            0u32,
        )
    };
    if fd < 0 {
        None
    } else {
        Some(fd as i32)
    }
}

fn close_fd(fd: i32) {
    unsafe {
        libc::close(fd);
    }
}

/// Probe the kernel Landlock ABI in the parent process (cached).
///
/// Returns 0 when Landlock is unavailable (old kernel or LSM disabled).
/// Otherwise returns the kernel ABI version: via the VERSION query on
/// kernels that support it (values above 3 on newer kernels), or by bit
/// probing on older ones (1 = base set, 2 = TRUNCATE accepted, 3 = REFER
/// accepted). REFER support is recorded in the returned ABI but never
/// enabled in the handled set.
pub(crate) fn landlock_abi() -> u32 {
    static ABI: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *ABI.get_or_init(|| {
        // Preferred query (kernel 5.19+): a NULL attr with the VERSION flag
        // returns the ABI version directly instead of an fd.
        let version = unsafe {
            libc::syscall(
                SYS_LANDLOCK_CREATE_RULESET,
                std::ptr::null::<LandlockRulesetAttr>(),
                0usize,
                1u32, // LANDLOCK_CREATE_RULESET_VERSION
            )
        };
        if version > 0 {
            return version as u32;
        }
        // Fallback for kernels without the VERSION flag: an empty handled
        // set is rejected on real kernels, so probe with concrete bits.
        // Acceptance of the ABI-v1 mask proves availability; TRUNCATE and
        // REFER acceptance then distinguish ABI 2 and 3.
        let Some(fd) = try_create_ruleset(LANDLOCK_HANDLED_FS_V1) else {
            return 0;
        };
        close_fd(fd);
        let Some(fd) = try_create_ruleset(LANDLOCK_ACCESS_FS_TRUNCATE) else {
            return 1;
        };
        close_fd(fd);
        match try_create_ruleset(LANDLOCK_ACCESS_FS_REFER) {
            Some(fd) => {
                close_fd(fd);
                3
            }
            None => 2,
        }
    })
}

/// Whether Landlock is usable on this kernel.
pub(crate) fn landlock_available() -> bool {
    landlock_abi() > 0
}

/// One fully resolved ruleset entry: an existing path and the access mask
/// to grant beneath it. Resolution (normalization, existence, ancestor
/// fallback) already happened in the parent, so the child only opens the
/// path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedRule {
    pub path: PathBuf,
    pub access: u64,
}

/// Resolve every bucket entry of `path_policy` into installable rules.
///
/// Returns the rules plus one error string per entry that could not be
/// installed (relative path without a working directory, or a non-existent
/// path whose existing ancestor is not covered by its own bucket). The
/// caller decides whether those errors are fatal (required enforcement) or
/// warnings (best effort).
pub(crate) fn resolve_rules(
    path_policy: &PathPolicy,
    cwd: Option<&Path>,
    abi: u32,
) -> (Vec<ResolvedRule>, Vec<String>) {
    let masks = access_masks(abi, path_policy.allowed_execute.is_empty());
    let mut rules: Vec<ResolvedRule> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    let buckets: [(&str, &Vec<String>, u64); 4] = [
        ("allowed_read", &path_policy.allowed_read, masks.read),
        ("allowed_write", &path_policy.allowed_write, masks.write),
        ("allowed_remove", &path_policy.allowed_remove, masks.remove),
        (
            "allowed_execute",
            &path_policy.allowed_execute,
            masks.execute,
        ),
    ];

    for (label, entries, mask) in buckets {
        let mut normalized_entries: Vec<PathBuf> = Vec::with_capacity(entries.len());
        for entry in entries {
            match normalize_path(entry, cwd) {
                Ok(normalized) => normalized_entries.push(normalized),
                Err(reason) => errors.push(format!("{label} path '{entry}': {reason}")),
            }
        }
        for normalized in &normalized_entries {
            match resolve_install_path(normalized, &normalized_entries) {
                Ok(install_path) => {
                    let rule = ResolvedRule {
                        path: install_path,
                        access: mask,
                    };
                    if !rules.contains(&rule) {
                        rules.push(rule);
                    }
                }
                Err(reason) => {
                    errors.push(format!("{label} path '{}': {reason}", normalized.display()))
                }
            }
        }
    }

    (rules, errors)
}

/// Apply a resolved ruleset to the current process (must be called from the
/// single-threaded child before exec, after `PR_SET_NO_NEW_PRIVS`).
///
/// Fail-closed: any error while creating the ruleset, adding a rule or
/// restricting aborts the spawn. The caller only invokes this when the
/// parent-side probe found Landlock usable and at least one rule resolved.
pub(crate) fn apply_landlock(rules: &[ResolvedRule], handled: u64) -> io::Result<()> {
    let attr = LandlockRulesetAttr {
        handled_access_fs: handled,
    };
    let ruleset_fd = unsafe {
        libc::syscall(
            SYS_LANDLOCK_CREATE_RULESET,
            &attr as *const _,
            std::mem::size_of::<LandlockRulesetAttr>(),
            0u32,
        )
    };
    if ruleset_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let ruleset_fd = ruleset_fd as i32;

    let result = (|| {
        for rule in rules {
            let path_c = std::ffi::CString::new(rule.path.to_string_lossy().as_bytes())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid path"))?;
            let object_fd = unsafe { libc::open(path_c.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
            if object_fd < 0 {
                return Err(io::Error::last_os_error());
            }
            let beneath = LandlockPathBeneathAttr {
                allowed_access: rule.access,
                parent_fd: object_fd,
            };
            let ret = unsafe {
                libc::syscall(
                    SYS_LANDLOCK_ADD_RULE,
                    ruleset_fd,
                    LANDLOCK_RULE_PATH_BENEATH,
                    &beneath as *const _,
                    0usize,
                )
            };
            let add_result = if ret < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            };
            close_fd(object_fd);
            add_result?;
        }
        let ret = unsafe { libc::syscall(SYS_LANDLOCK_RESTRICT_SELF, ruleset_fd, 0usize) };
        if ret < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })();

    close_fd(ruleset_fd);
    result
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
    fn handled_set_grows_with_abi_but_never_includes_refer() {
        assert_eq!(handled_access_fs(0), LANDLOCK_HANDLED_FS_V1);
        assert_eq!(handled_access_fs(1), LANDLOCK_HANDLED_FS_V1);
        assert_eq!(
            handled_access_fs(2),
            LANDLOCK_HANDLED_FS_V1 | LANDLOCK_ACCESS_FS_TRUNCATE
        );
        assert_eq!(handled_access_fs(3), handled_access_fs(2));
        assert_eq!(handled_access_fs(4), handled_access_fs(2));
        assert_eq!(handled_access_fs(3) & LANDLOCK_ACCESS_FS_REFER, 0);
    }

    #[test]
    fn read_bucket_includes_execute_only_without_execute_bucket() {
        let legacy = access_masks(1, true);
        assert_ne!(legacy.read & LANDLOCK_ACCESS_FS_EXECUTE, 0);
        let split = access_masks(1, false);
        assert_eq!(split.read & LANDLOCK_ACCESS_FS_EXECUTE, 0);
        assert_eq!(split.execute, LANDLOCK_ACCESS_FS_EXECUTE);
        assert_ne!(split.read & LANDLOCK_ACCESS_FS_READ_FILE, 0);
        assert_ne!(split.read & LANDLOCK_ACCESS_FS_READ_DIR, 0);
    }

    #[test]
    fn write_never_implies_remove_and_remove_is_superset() {
        let masks = access_masks(1, true);
        assert_eq!(masks.write & LANDLOCK_ACCESS_FS_REMOVE_FILE, 0);
        assert_eq!(masks.write & LANDLOCK_ACCESS_FS_REMOVE_DIR, 0);
        assert_ne!(masks.remove & LANDLOCK_ACCESS_FS_REMOVE_FILE, 0);
        assert_ne!(masks.remove & LANDLOCK_ACCESS_FS_REMOVE_DIR, 0);
        assert_eq!(masks.remove & masks.write, masks.write);
        assert_ne!(masks.write & LANDLOCK_ACCESS_FS_WRITE_FILE, 0);
        assert_ne!(masks.write & LANDLOCK_ACCESS_FS_MAKE_DIR, 0);
    }

    #[test]
    fn truncate_rides_with_write_and_remove_from_abi2() {
        let v1 = access_masks(1, true);
        let v2 = access_masks(2, true);
        assert_eq!(v1.write & LANDLOCK_ACCESS_FS_TRUNCATE, 0);
        assert_eq!(v1.remove & LANDLOCK_ACCESS_FS_TRUNCATE, 0);
        assert_ne!(v2.write & LANDLOCK_ACCESS_FS_TRUNCATE, 0);
        assert_ne!(v2.remove & LANDLOCK_ACCESS_FS_TRUNCATE, 0);
        assert_eq!(v2.read & LANDLOCK_ACCESS_FS_TRUNCATE, 0);
    }

    #[test]
    fn resolve_rules_installs_existing_and_covered_fallback_paths() {
        let root = temp_root("wf-landlock-resolve-ok");
        let data = root.join("data");
        std::fs::create_dir_all(&data).expect("create data dir");

        let policy = PathPolicy {
            allowed_read: vec![data.to_string_lossy().into_owned()],
            allowed_write: vec![
                data.to_string_lossy().into_owned(),
                data.join("not-yet/leaf").to_string_lossy().into_owned(),
            ],
            allowed_remove: vec![data.to_string_lossy().into_owned()],
            allowed_execute: vec![],
        };
        let (rules, errors) = resolve_rules(&policy, None, 1);
        assert!(errors.is_empty(), "errors: {errors:?}");
        let masks = access_masks(1, true);
        assert!(rules.contains(&ResolvedRule {
            path: data.clone(),
            access: masks.read
        }));
        assert!(rules.contains(&ResolvedRule {
            path: data.clone(),
            access: masks.write
        }));
        assert!(rules.contains(&ResolvedRule {
            path: data.clone(),
            access: masks.remove
        }));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_rules_reports_uninstallable_entries() {
        let root = temp_root("wf-landlock-resolve-err");
        // 'missing/leaf' does not exist and its covered ancestor is only the
        // temp root itself, which no bucket entry covers.
        let policy = PathPolicy {
            allowed_read: vec![root.join("missing/leaf").to_string_lossy().into_owned()],
            allowed_write: vec![],
            allowed_remove: vec![],
            allowed_execute: vec![],
        };
        let (rules, errors) = resolve_rules(&policy, None, 1);
        assert!(rules.is_empty());
        assert_eq!(errors.len(), 1, "errors: {errors:?}");
        assert!(errors[0].contains("allowed_read"), "error: {}", errors[0]);

        // Relative entries without a working directory are uninstallable.
        let policy = PathPolicy {
            allowed_read: vec!["relative/dir".to_string()],
            ..PathPolicy::default()
        };
        let (rules, errors) = resolve_rules(&policy, None, 1);
        assert!(rules.is_empty());
        assert!(
            errors.iter().any(|e| e.contains("working directory")),
            "errors: {errors:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// End-to-end Landlock check in a real child process, gated on kernel
    /// support: kernels without Landlock (or with the LSM disabled) skip
    /// explicitly instead of passing silently.
    #[test]
    fn landlock_kernel_enforcement_end_to_end() {
        if landlock_abi() == 0 {
            eprintln!(
                "SKIP landlock_kernel_enforcement_end_to_end: Landlock unavailable on this kernel \
                 (probe ABI 0; requires kernel >= 5.13 with the Landlock LSM enabled)"
            );
            return;
        }
        use wf_types::script::sandbox::{FilesystemPolicy, SandboxPolicy};

        let root = temp_root("wf-landlock-kernel-e2e");
        let inside = root.join("ws");
        let outside = root.join("outside");
        std::fs::create_dir_all(&inside).expect("create ws");
        std::fs::create_dir_all(&outside).expect("create outside");
        std::fs::write(outside.join("keep.txt"), b"keep").expect("outside fixture");

        let existing = |dirs: &[&str]| -> Vec<String> {
            dirs.iter()
                .filter(|d| Path::new(**d).is_dir())
                .map(|d| d.to_string())
                .collect()
        };
        let mut read_paths = vec![inside.to_string_lossy().into_owned()];
        read_paths.extend(existing(&["/usr", "/bin", "/lib", "/lib64", "/etc"]));
        let policy = SandboxPolicy {
            mode: None,
            shell: None,
            python: None,
            javascript: None,
            lua: None,
            filesystem: Some(FilesystemPolicy {
                allowed_read_paths: Some(read_paths),
                allowed_write_paths: Some(vec![inside.to_string_lossy().into_owned()]),
                allowed_remove_paths: Some(vec![inside.to_string_lossy().into_owned()]),
                // Ancestor directories of the executables belong here too:
                // kernel path traversal during execve needs EXECUTE (search)
                // access on every covered ancestor directory.
                allowed_execute_paths: Some(existing(&[
                    "/usr",
                    "/usr/bin",
                    "/bin",
                    "/usr/local/bin",
                ])),
                copy_on_write: None,
                max_file_size: None,
            }),
            process: None,
            network: None,
            resource: None,
        };
        let sh = if Path::new("/bin/sh").exists() {
            "/bin/sh"
        } else {
            "sh"
        };
        let run = |script: &str| -> std::process::Output {
            let mut cmd = std::process::Command::new(sh);
            cmd.args(["-c", script]);
            crate::cmd::apply(&mut cmd, &policy, &crate::cmd::ApplyOptions::default())
                .expect("apply hardening");
            cmd.output().expect("run confined shell")
        };

        let target = inside.join("f.txt");
        let out = run(&format!(
            "echo hi > {} && cat {}",
            target.display(),
            target.display()
        ));
        assert!(
            out.status.success(),
            "inside write/read must succeed: {:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8_lossy(&out.stdout).contains("hi"));

        let evil = outside.join("evil.txt");
        let out = run(&format!("echo x > {}", evil.display()));
        assert!(!out.status.success(), "outside write must be refused");
        assert!(!evil.exists(), "outside file must not be created");

        let out = run(&format!("rm {}", target.display()));
        assert!(
            out.status.success(),
            "inside delete must succeed: {:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!target.exists());

        let keep = outside.join("keep.txt");
        let out = run(&format!("rm {}", keep.display()));
        assert!(!out.status.success(), "outside delete must be refused");
        assert!(keep.exists(), "outside file must survive");

        let _ = std::fs::remove_dir_all(&root);
    }
}
