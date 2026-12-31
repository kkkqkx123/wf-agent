use std::cell::RefCell;
use std::collections::HashSet;
use std::io::{BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::config::git_program;
use super::types::{GitError, GitResult};
use crate::infra::context::ApiContext;

/// Environment variables that relocate repository discovery or inject
/// configuration into a git process. Stripping them prevents an ambient
/// parent process from redirecting a request into another repository or
/// changing which repository config applies.
const REPO_LOCATION_ENV_VARS: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_DIR",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_GRAFT_FILE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_NAMESPACE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_OBJECT_DIRECTORY",
    "GIT_PREFIX",
    "GIT_QUARANTINE_PATH",
    "GIT_REPLACE_REF_BASE",
    "GIT_SHALLOW_FILE",
    "GIT_SUPER_PREFIX",
    "GIT_WORK_TREE",
];

/// Environment variables that can change how parsed paths or commands
/// are interpreted. Server-run commands always use explicit repository
/// and pathspec arguments.
const BEHAVIOR_ENV_VARS: &[&str] = &[
    "GIT_ASKPASS",
    "GIT_EXTERNAL_DIFF",
    "GIT_GLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
    "GIT_LITERAL_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
];

/// Global config override applied to every server-run command. Repository
/// fsmonitor hooks execute arbitrary commands, so they are never used by
/// the server even when a repository configures one.
const GLOBAL_CONFIG_OVERRIDES: &[&str] = &["-c", "core.fsmonitor=false"];

pub struct GitOutput {
    pub stdout: String,
    pub stderr: String,
}

/// Byte-preserving command output for blob reads (`git show`).
/// Text runners stay lossy; blob content must not lose NUL bytes before
/// the caller's binary probe runs.
pub struct GitBytesOutput {
    pub stdout: Vec<u8>,
}

struct RawOutput {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

thread_local! {
    static OUTPUT_CAPTURE: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

const OUTPUT_CAPTURE_LIMIT: usize = 128 * 1024;

/// Start collecting the full output of every git command executed on this
/// thread until [`end_output_capture`] is called.
pub fn begin_output_capture() {
    OUTPUT_CAPTURE.with(|capture| *capture.borrow_mut() = Some(Vec::new()));
}

/// Stop collecting command output and return the combined transcript.
pub fn end_output_capture() -> Option<String> {
    let blocks = OUTPUT_CAPTURE.with(|capture| capture.borrow_mut().take())?;
    let mut text = blocks.join("\n");
    if text.chars().count() > OUTPUT_CAPTURE_LIMIT {
        let tail: String = text
            .chars()
            .rev()
            .take(OUTPUT_CAPTURE_LIMIT)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        text = format!("...(truncated)\n{tail}");
    }
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

fn record_output(args: &[&str], stdout: &[u8], stderr: &[u8]) {
    OUTPUT_CAPTURE.with(|capture| {
        let mut guard = capture.borrow_mut();
        let Some(blocks) = guard.as_mut() else {
            return;
        };
        let mut block = format!("$ git {}", args.join(" "));
        let stdout = String::from_utf8_lossy(stdout);
        let stderr = String::from_utf8_lossy(stderr);
        if !stdout.trim().is_empty() {
            block.push('\n');
            block.push_str(stdout.trim_end());
        }
        if !stderr.trim().is_empty() {
            block.push('\n');
            block.push_str(stderr.trim_end());
        }
        blocks.push(block);
    });
}

fn needs_askpass(args: &[&str]) -> bool {
    let Some(first) = args.first() else {
        return false;
    };
    match *first {
        "push" | "pull" | "fetch" | "clone" | "ls-remote" => true,
        "submodule" => args
            .iter()
            .any(|arg| matches!(*arg, "update" | "add" | "sync")),
        _ => false,
    }
}

/// Single execution core for every runner shape. Stdout and stderr are
/// drained on scoped reader threads while the caller polls for exit,
/// so a child producing more than a pipe buffer of output cannot block
/// on a full pipe while the poll loop waits. Optional stdin bytes are
/// fed from a writer thread, and an optional callback receives stderr
/// lines as they arrive (carriage-return updates split into lines,
/// empty lines dropped), matching the streaming contract.
fn run_core(
    ctx: &ApiContext,
    root: &Path,
    args: &[&str],
    timeout_ms: u64,
    envs: &[(&str, &str)],
    stdin: Option<&[u8]>,
    on_line: Option<&dyn Fn(&str)>,
) -> GitResult<RawOutput> {
    let program = git_program(ctx);
    let mut cmd = Command::new(&program);
    cmd.args(GLOBAL_CONFIG_OVERRIDES)
        .args(args)
        .current_dir(root)
        .env("LC_ALL", "C")
        .env("GIT_PAGER", "cat")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env("GIT_MERGE_AUTOEDIT", "no")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    for key in REPO_LOCATION_ENV_VARS
        .iter()
        .chain(BEHAVIOR_ENV_VARS.iter())
    {
        cmd.env_remove(key);
    }
    for (key, value) in envs {
        cmd.env(key, value);
    }
    let askpass = if needs_askpass(args) {
        let session = super::askpass::Session::new()?;
        session.configure(&mut cmd);
        Some(session)
    } else {
        None
    };
    let mut askpass_seen: HashSet<String> = HashSet::new();
    let mut child = cmd.spawn().map_err(|e| {
        GitError::Command(format!(
            "git executable '{program}' could not be started: {e}; configure user_git.git_program or install git on PATH"
        ))
    })?;

    std::thread::scope(|scope| {
        if let Some(bytes) = stdin {
            let owned: Vec<u8> = bytes.to_vec();
            if let Some(mut pipe) = child.stdin.take() {
                scope.spawn(move || {
                    let _ = pipe.write_all(&owned);
                });
            }
        }
        let stdout_handle = child.stdout.take().map(|mut pipe| {
            scope.spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                buf
            })
        });
        let (line_tx, line_rx) = std::sync::mpsc::channel::<String>();
        let streaming = on_line.is_some();
        let stderr_handle = child.stderr.take().map(|pipe| {
            scope.spawn(move || {
                let mut buf: Vec<u8> = Vec::new();
                if streaming {
                    let mut reader = BufReader::new(pipe);
                    let mut chunk: Vec<u8> = Vec::new();
                    loop {
                        chunk.clear();
                        match std::io::BufRead::read_until(&mut reader, b'\n', &mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                buf.extend_from_slice(&chunk);
                                let text = String::from_utf8_lossy(&chunk)
                                    .replace('\r', "\n")
                                    .trim()
                                    .to_string();
                                if text.is_empty() {
                                    continue;
                                }
                                for line in text.lines() {
                                    let _ = line_tx.send(line.to_string());
                                }
                            }
                        }
                    }
                } else {
                    let mut pipe = pipe;
                    let _ = pipe.read_to_end(&mut buf);
                }
                buf
            })
        });

        let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1));
        let status = loop {
            if let Some(callback) = on_line {
                while let Ok(line) = line_rx.try_recv() {
                    callback(&line);
                }
            }
            if let Some(session) = askpass.as_ref() {
                session.poll(ctx, root, &mut askpass_seen);
            }
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        record_output(args, &[], b"timed out");
                        break Err(GitError::Timeout(timeout_ms));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => break Err(GitError::Command(format!("git wait failed: {e}"))),
            }
        };
        let status = match status {
            Ok(status) => status,
            Err(err) => return Err(err),
        };
        let stdout = stdout_handle
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        let stderr = stderr_handle
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        if let Some(callback) = on_line {
            while let Ok(line) = line_rx.try_recv() {
                callback(&line);
            }
        }
        record_output(args, &stdout, &stderr);
        if !status.success() {
            let stderr_text = String::from_utf8_lossy(&stderr).trim().to_string();
            let stdout_text = String::from_utf8_lossy(&stdout).trim().to_string();
            let detail = if stderr_text.is_empty() {
                stdout_text
            } else {
                stderr_text
            };
            return Err(GitError::Command(detail));
        }
        Ok(RawOutput { stdout, stderr })
    })
}

fn into_text(raw: RawOutput) -> GitOutput {
    GitOutput {
        stdout: String::from_utf8_lossy(&raw.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&raw.stderr).into_owned(),
    }
}

pub fn run_git_with_env(
    ctx: &ApiContext,
    root: &Path,
    args: &[&str],
    timeout_ms: u64,
    envs: &[(&str, &str)],
) -> GitResult<GitOutput> {
    Ok(into_text(run_core(
        ctx, root, args, timeout_ms, envs, None, None,
    )?))
}

/// Run git feeding `input` to its stdin (for example `blame --contents -`).
pub fn run_git_with_input(
    ctx: &ApiContext,
    root: &Path,
    args: &[&str],
    timeout_ms: u64,
    input: &[u8],
) -> GitResult<GitOutput> {
    Ok(into_text(run_core(
        ctx,
        root,
        args,
        timeout_ms,
        &[],
        Some(input),
        None,
    )?))
}

/// Byte-preserving variant of `run_git` for blob reads. Failure detail
/// still decodes lossy since it only feeds error messages.
pub fn run_git_bytes(
    ctx: &ApiContext,
    root: &Path,
    args: &[&str],
    timeout_ms: u64,
) -> GitResult<GitBytesOutput> {
    let raw = run_core(ctx, root, args, timeout_ms, &[], None, None)?;
    Ok(GitBytesOutput { stdout: raw.stdout })
}

/// Streaming variant of `run_git`: stderr lines are forwarded to `on_line`
/// as they arrive (carriage-return updates included) while the same
/// poll-loop timeout as the blocking runner applies. Stdout is still
/// collected at the end; the returned `stderr` holds the full text for
/// outcome tails. Used for network operations whose progress the client
/// follows over the event bus while the response is pending.
pub fn run_git_streaming(
    ctx: &ApiContext,
    root: &Path,
    args: &[&str],
    timeout_ms: u64,
    on_line: &dyn Fn(&str),
) -> GitResult<GitOutput> {
    Ok(into_text(run_core(
        ctx,
        root,
        args,
        timeout_ms,
        &[],
        None,
        Some(on_line),
    )?))
}

pub fn run_git(
    ctx: &ApiContext,
    root: &Path,
    args: &[&str],
    timeout_ms: u64,
) -> GitResult<GitOutput> {
    Ok(into_text(run_core(
        ctx,
        root,
        args,
        timeout_ms,
        &[],
        None,
        None,
    )?))
}
