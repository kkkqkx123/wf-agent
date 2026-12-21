//! Project instruction file loading (`AGENTS.md` chain).
//!
//! Discovery merges the global instruction file from the user config
//! directory with every `AGENTS.md` on the path from the repository
//! root down to the execution workdir, nearest last. The chain is
//! concatenated with per-file source headings — hit-chain semantics,
//! never override merging — so a nearer file adds guidance instead of
//! silently replacing an ancestor's.
//!
//! The caller supplies only the workdir. Without one the assembly
//! skips instructions entirely instead of falling back to the process
//! cwd, matching the working-directory semantics of the environment
//! section (a server must never read its own host directory as
//! project rules).

use std::path::{Path, PathBuf};

/// Instruction file name collected at every ancestor directory.
const INSTRUCTION_FILENAME: &str = "AGENTS.md";

/// Per-file character budget, shared with the mention channel so
/// instruction files and file mentions truncate at the same bound.
const PER_FILE_CHAR_BUDGET: usize = wf_common::mention::MAX_MENTION_FILE_CHARS;

/// Total character budget across the merged chain (headings and
/// truncation markers included). Sized as a small multiple of the
/// per-file mention bound so a deep ancestor chain stays bounded.
const TOTAL_CHAR_BUDGET: usize = PER_FILE_CHAR_BUDGET * 4;

/// One instruction file selected for the chain, with its merge
/// heading label.
struct InstructionFile {
    path: PathBuf,
    heading: String,
}

/// One contributing instruction file with the hash of its full
/// on-disk content, recorded as rendering provenance. The hash
/// covers the untruncated content, so changes beyond the render
/// budget stay auditable even though they never reach the model.
pub struct InstructionFileOrigin {
    pub path: PathBuf,
    pub hash: String,
}

/// Load the merged project instructions for `workdir`, or `None` when
/// no instruction file exists in the chain. The global file (user
/// config directory) leads; ancestors follow from the repository
/// root toward the workdir, nearest last.
pub fn load_project_instructions(workdir: &Path) -> Option<String> {
    load_project_instructions_with_global(workdir, wf_config::file_layer::user_config_dir())
}

/// As [`load_project_instructions`], additionally returning the
/// contributing files with full-content hashes for provenance.
pub fn load_project_instructions_detailed(
    workdir: &Path,
) -> (Option<String>, Vec<InstructionFileOrigin>) {
    load_project_instructions_detailed_with_global(
        workdir,
        wf_config::file_layer::user_config_dir(),
    )
}

fn load_project_instructions_with_global(
    workdir: &Path,
    global_dir: Option<PathBuf>,
) -> Option<String> {
    load_project_instructions_detailed_with_global(workdir, global_dir).0
}

fn load_project_instructions_detailed_with_global(
    workdir: &Path,
    global_dir: Option<PathBuf>,
) -> (Option<String>, Vec<InstructionFileOrigin>) {
    let files = discover(workdir, global_dir.as_deref());
    if files.is_empty() {
        return (None, Vec::new());
    }
    let mut origins: Vec<InstructionFileOrigin> = Vec::new();
    let mut sections: Vec<String> = Vec::new();
    let mut used_chars = 0usize;
    let mut total_truncated = false;
    for file in &files {
        let Ok(body) = std::fs::read_to_string(&file.path) else {
            tracing::warn!(
                path = %file.path.display(),
                "project instruction file could not be read; skipping it"
            );
            continue;
        };
        let raw_hash = super::prompt_update::prompt_header_hash(&body);
        let body = body.trim();
        if body.is_empty() {
            continue;
        }
        origins.push(InstructionFileOrigin {
            path: file.path.clone(),
            hash: raw_hash,
        });
        let heading = format!("# Project instructions: {}\n", file.heading);
        let remaining = TOTAL_CHAR_BUDGET.saturating_sub(used_chars);
        if remaining == 0 {
            total_truncated = true;
            break;
        }
        let budget = remaining.min(PER_FILE_CHAR_BUDGET);
        let (kept, truncated) = truncate_chars(body, budget);
        let mut section = format!("{heading}{kept}");
        if truncated {
            section.push_str(&format!(
                "\n… truncated (showing {budget} of {} chars)",
                body.chars().count()
            ));
        }
        used_chars += section.chars().count();
        sections.push(section);
        if truncated && used_chars >= TOTAL_CHAR_BUDGET {
            total_truncated = true;
            break;
        }
    }
    if total_truncated {
        sections.push(format!(
            "… truncated (project instructions budget of {TOTAL_CHAR_BUDGET} chars reached)"
        ));
    }
    if sections.is_empty() {
        (None, Vec::new())
    } else {
        (Some(sections.join("\n\n")), origins)
    }
}

/// Lightweight signature of the instruction chain files: path,
/// length, and modification time. Loop-internal drift checks compare
/// signatures first and only re-read file contents when they change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionFileSignature {
    pub path: PathBuf,
    pub len: u64,
    pub modified_nanos: u128,
}

/// Signatures of the files the chain discovery would read for
/// `workdir`, without reading file contents. A same-length rewrite
/// inside one timestamp tick can evade this shortcut; drift notes
/// built on it are advisory only, and the task boundary always
/// re-reads the chain authoritatively.
pub fn project_instruction_signatures(workdir: &Path) -> Vec<InstructionFileSignature> {
    let global_dir = wf_config::file_layer::user_config_dir();
    discover(workdir, global_dir.as_deref())
        .iter()
        .map(|file| {
            let (len, modified_nanos) = std::fs::metadata(&file.path)
                .map(|meta| {
                    let nanos = meta
                        .modified()
                        .ok()
                        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|duration| {
                            duration.as_secs() as u128 * 1_000_000_000
                                + duration.subsec_nanos() as u128
                        })
                        .unwrap_or(0);
                    (meta.len(), nanos)
                })
                .unwrap_or((0, 0));
            InstructionFileSignature {
                path: file.path.clone(),
                len,
                modified_nanos,
            }
        })
        .collect()
}

/// Ordered chain: global file first, then ancestors from the
/// repository root down to the workdir. Duplicates (including
/// symlinks to a file already in the chain) keep only the segment
/// nearest the workdir.
fn discover(workdir: &Path, global_dir: Option<&Path>) -> Vec<InstructionFile> {
    let mut files: Vec<InstructionFile> = Vec::new();
    if let Some(dir) = global_dir {
        let path = dir.join(INSTRUCTION_FILENAME);
        if path.is_file() {
            files.push(InstructionFile {
                heading: path.display().to_string(),
                path,
            });
        }
    }
    for dir in ancestor_chain(workdir) {
        let path = dir.join(INSTRUCTION_FILENAME);
        if path.is_file() {
            files.push(InstructionFile {
                heading: path.display().to_string(),
                path,
            });
        }
    }
    dedupe_nearest_last(files)
}

/// Directories from the repository root down to `workdir`. Ascent
/// stops after the first directory carrying a `.git` entry (file or
/// directory, covering worktrees); without one it runs to the
/// filesystem root.
fn ancestor_chain(workdir: &Path) -> Vec<PathBuf> {
    // Anchor relative workdirs at the cwd so the chain is absolute;
    // the caller already normalized the scoped workdir, this only
    // keeps direct engine callers honest.
    let start = if workdir.is_absolute() {
        workdir.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(workdir))
            .unwrap_or_else(|_| workdir.to_path_buf())
    };
    let mut chain: Vec<PathBuf> = Vec::new();
    let mut current: Option<PathBuf> = Some(start);
    while let Some(dir) = current {
        let is_root = dir.join(".git").exists();
        chain.push(dir.clone());
        if is_root {
            break;
        }
        current = dir.parent().map(Path::to_path_buf);
    }
    chain.reverse();
    chain
}

/// Drop files whose canonical path appears again nearer the workdir:
/// scan from the nearest end, keep first occurrences, restore order.
fn dedupe_nearest_last(files: Vec<InstructionFile>) -> Vec<InstructionFile> {
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut kept: Vec<InstructionFile> = Vec::new();
    for file in files.into_iter().rev() {
        let key = std::fs::canonicalize(&file.path).unwrap_or_else(|_| file.path.clone());
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        kept.push(file);
    }
    kept.reverse();
    kept
}

fn truncate_chars(body: &str, budget: usize) -> (String, bool) {
    if body.chars().count() <= budget {
        return (body.to_string(), false);
    }
    (body.chars().take(budget).collect(), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, body: &str) -> PathBuf {
        std::fs::create_dir_all(dir).expect("create dir");
        let path = dir.join(INSTRUCTION_FILENAME);
        std::fs::write(&path, body).expect("write instructions");
        path
    }

    #[test]
    fn merges_global_then_ancestors_nearest_last() {
        let root = tempfile::tempdir().expect("tempdir");
        let repo = root.path().join("repo");
        let nested = repo.join("src").join("deep");
        std::fs::create_dir_all(&nested).expect("nested dirs");
        // Repository boundary stops the ascent at `repo`.
        std::fs::create_dir_all(repo.join(".git")).expect("git dir");
        write(&repo, "repo rules");
        write(&nested, "deep rules");
        // Above the repository root: must not be discovered.
        write(root.path(), "outside rules");

        let global = root.path().join("global");
        write(&global, "global rules");

        let merged =
            load_project_instructions_with_global(&nested, Some(global)).expect("instructions");
        let global_at = merged.find("global rules").expect("global present");
        let repo_at = merged.find("repo rules").expect("repo present");
        let deep_at = merged.find("deep rules").expect("deep present");
        assert!(global_at < repo_at && repo_at < deep_at, "{merged}");
        assert!(!merged.contains("outside rules"), "{merged}");
        assert!(merged.contains("# Project instructions:"), "{merged}");
    }

    #[test]
    fn symlink_duplicate_keeps_only_nearest_segment() {
        #[cfg(unix)]
        {
            let root = tempfile::tempdir().expect("tempdir");
            let repo = root.path().join("repo");
            let nested = repo.join("inner");
            std::fs::create_dir_all(repo.join(".git")).expect("git dir");
            std::fs::create_dir_all(&nested).expect("nested");
            let target = write(&repo, "shared rules");
            std::os::unix::fs::symlink(&target, nested.join(INSTRUCTION_FILENAME))
                .expect("symlink");

            let merged =
                load_project_instructions_with_global(&nested, None).expect("instructions");
            assert_eq!(merged.matches("shared rules").count(), 1, "{merged}");
            assert!(
                merged.contains(&nested.display().to_string()),
                "nearest heading wins: {merged}"
            );
        }
    }

    #[test]
    fn per_file_truncation_leaves_a_marker() {
        let root = tempfile::tempdir().expect("tempdir");
        let repo = root.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).expect("git dir");
        let body = "x".repeat(PER_FILE_CHAR_BUDGET + 500);
        write(&repo, &body);

        let merged = load_project_instructions_with_global(&repo, None).expect("instructions");
        assert!(merged.contains("… truncated (showing"), "{merged}");
        assert!(merged.contains(&format!("of {} chars", PER_FILE_CHAR_BUDGET + 500)));
    }

    #[test]
    fn missing_chain_yields_none() {
        let root = tempfile::tempdir().expect("tempdir");
        let workdir = root.path().join("empty");
        std::fs::create_dir_all(&workdir).expect("workdir");
        assert!(load_project_instructions_with_global(&workdir, None).is_none());
    }
}
