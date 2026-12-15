use std::io::BufRead;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::types::{GitError, GitResult};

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

pub fn run_git_with_env(
    root: &Path,
    args: &[&str],
    timeout_ms: u64,
    envs: &[(&str, &str)],
) -> GitResult<GitOutput> {
    let mut child = Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_PAGER", "cat")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| GitError::Command(format!("failed to spawn git: {e}")))?;
    for (k, v) in envs {
        // already spawned; env must be set before spawn. Re-spawn below.
        let _ = (k, v);
    }
    // Re-spawn with env vars properly set.
    let _ = child.kill();
    let _ = child.wait();
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(root)
        .env("GIT_PAGER", "cat")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| GitError::Command(format!("failed to spawn git: {e}")))?;
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1));
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(GitError::Timeout(timeout_ms));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(GitError::Command(format!("git wait failed: {e}"))),
        }
    }
    let output = child
        .wait_with_output()
        .map_err(|e| GitError::Command(format!("git output failed: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if stderr.is_empty() { stdout } else { stderr };
        return Err(GitError::Command(detail));
    }
    Ok(GitOutput {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// Byte-preserving variant of `run_git` for blob reads. Failure detail
/// still decodes lossy since it only feeds error messages.
pub fn run_git_bytes(root: &Path, args: &[&str], timeout_ms: u64) -> GitResult<GitBytesOutput> {
    let mut child = Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_PAGER", "cat")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| GitError::Command(format!("failed to spawn git: {e}")))?;
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1));
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(GitError::Timeout(timeout_ms));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(GitError::Command(format!("git wait failed: {e}"))),
        }
    }
    let output = child
        .wait_with_output()
        .map_err(|e| GitError::Command(format!("git output failed: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if stderr.is_empty() { stdout } else { stderr };
        return Err(GitError::Command(detail));
    }
    Ok(GitBytesOutput {
        stdout: output.stdout,
    })
}

/// Streaming variant of `run_git`: stderr lines are forwarded to `on_line`
/// as they arrive (carriage-return updates included) while the same
/// poll-loop timeout as the blocking runner applies. Stdout is still
/// collected at the end; the returned `stderr` holds the full text for
/// outcome tails. Used for network operations whose progress the client
/// follows over the event bus while the response is pending.
pub fn run_git_streaming(
    root: &Path,
    args: &[&str],
    timeout_ms: u64,
    on_line: &dyn Fn(&str),
) -> GitResult<GitOutput> {
    let mut child = Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_PAGER", "cat")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| GitError::Command(format!("failed to spawn git: {e}")))?;
    let stderr = child.stderr.take();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        if let Some(pipe) = stderr {
            let reader = std::io::BufReader::new(pipe);
            for chunk in reader.split(b'\n') {
                match chunk {
                    Ok(bytes) => {
                        let text = String::from_utf8_lossy(&bytes)
                            .replace('\r', "\n")
                            .trim()
                            .to_string();
                        if text.is_empty() {
                            continue;
                        }
                        for line in text.lines() {
                            if tx.send(line.to_string()).is_err() {
                                return;
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
        }
    });
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1));
    let mut lines: Vec<String> = Vec::new();
    loop {
        for line in rx.try_iter() {
            on_line(&line);
            lines.push(line);
        }
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(GitError::Timeout(timeout_ms));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return Err(GitError::Command(format!("git wait failed: {e}"))),
        }
    }
    let output = child
        .wait_with_output()
        .map_err(|e| GitError::Command(format!("git output failed: {e}")))?;
    for line in rx.try_iter() {
        on_line(&line);
        lines.push(line);
    }
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if stderr.is_empty() { stdout } else { stderr };
        return Err(GitError::Command(detail));
    }
    Ok(GitOutput {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: lines.join("\n"),
    })
}

pub fn run_git(root: &Path, args: &[&str], timeout_ms: u64) -> GitResult<GitOutput> {
    let mut child = Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_PAGER", "cat")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| GitError::Command(format!("failed to spawn git: {e}")))?;
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1));
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(GitError::Timeout(timeout_ms));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(GitError::Command(format!("git wait failed: {e}"))),
        }
    }
    let output = child
        .wait_with_output()
        .map_err(|e| GitError::Command(format!("git output failed: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if stderr.is_empty() { stdout } else { stderr };
        return Err(GitError::Command(detail));
    }
    Ok(GitOutput {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}
