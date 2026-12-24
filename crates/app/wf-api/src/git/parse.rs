use std::collections::{HashMap, HashSet};

use super::types::{
    BranchEntry, CommitEntry, CommitFileEntry, CommitRefs, DiffFileView, DiffHunk, FileEntry,
    StashEntry, TagEntry,
};

const LOG_SEP: &str = "\u{1f}";
const LOG_END: &str = "\u{1e}";

pub fn short_commit(id: &str) -> String {
    id.chars().take(7).collect()
}

fn trim_record_end(record: &str) -> &str {
    record.trim_end_matches(['\n', '\r'])
}

/// Branch headers and file records of `git status --porcelain=v2 -z`
/// are NUL-terminated; header lines keep their `# ` prefix in each
/// record. Splitting on NUL with a line pass keeps this usable for
/// both framings.
pub fn parse_porcelain_v2_branch_info(output: &str) -> (String, Option<String>, u32, u32) {
    let mut branch = String::new();
    let mut upstream: Option<String> = None;
    let mut ahead = 0u32;
    let mut behind = 0u32;
    for chunk in output.split('\0') {
        for line in chunk.lines() {
            if let Some(rest) = line.strip_prefix("# branch.head ") {
                let name = rest.trim();
                if !name.is_empty() && name != "(unknown)" && name != "(no branch)" {
                    branch = name.to_string();
                }
            } else if let Some(rest) = line.strip_prefix("# branch.upstream ") {
                let name = rest.trim();
                if !name.is_empty() {
                    upstream = Some(name.to_string());
                }
            } else if let Some(rest) = line.strip_prefix("# branch.ab ") {
                for part in rest.split_whitespace() {
                    if let Some(n) = part.strip_prefix('+') {
                        ahead = n.parse().unwrap_or(0);
                    } else if let Some(n) = part.strip_prefix('-') {
                        behind = n.parse().unwrap_or(0);
                    }
                }
            }
        }
    }
    (branch, upstream, ahead, behind)
}

fn xy_letters(xy: &str) -> (String, String) {
    let mut chars = xy.chars();
    (
        chars.next().unwrap_or('.').to_string(),
        chars.next().unwrap_or('.').to_string(),
    )
}

/// Parse porcelain v2 `-z` output. With `-z`, paths are verbatim (no
/// quoting of spaces or non-ASCII bytes) and a rename/copy record is
/// followed by one extra NUL record carrying the source path.
pub fn parse_porcelain_v2_files(output: &str) -> Vec<FileEntry> {
    let records: Vec<&str> = output.split('\0').collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < records.len() {
        let record = trim_record_end(records[i]);
        i += 1;
        if record.starts_with("1 ") {
            let parts: Vec<&str> = record.splitn(9, ' ').collect();
            if parts.len() < 9 {
                continue;
            }
            let (staged, unstaged) = xy_letters(parts[1]);
            out.push(FileEntry {
                path: parts[8].to_string(),
                staged,
                unstaged,
                renamed_from: None,
            });
        } else if record.starts_with("2 ") {
            let parts: Vec<&str> = record.splitn(9, ' ').collect();
            if parts.len() < 9 {
                continue;
            }
            let (staged, unstaged) = xy_letters(parts[1]);
            let mut renamed_from = None;
            if i < records.len() {
                let original = trim_record_end(records[i]).to_string();
                i += 1;
                if !original.is_empty() {
                    renamed_from = Some(original);
                }
            }
            out.push(FileEntry {
                path: parts[8].to_string(),
                staged,
                unstaged,
                renamed_from,
            });
        } else if let Some(path) = record.strip_prefix("? ") {
            out.push(FileEntry {
                path: path.to_string(),
                staged: "?".to_string(),
                unstaged: "?".to_string(),
                renamed_from: None,
            });
        } else if record.starts_with("u ") {
            let parts: Vec<&str> = record.splitn(11, ' ').collect();
            if parts.len() < 11 {
                continue;
            }
            out.push(FileEntry {
                path: parts[10].to_string(),
                staged: "U".to_string(),
                unstaged: "U".to_string(),
                renamed_from: None,
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// One `--numstat -z` row. `None` counters are git's `-` placeholders
/// for binary files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumstatEntry {
    pub path: String,
    pub renamed_from: Option<String>,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
}

fn parse_numstat_count(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    if raw == "-" {
        None
    } else {
        raw.parse().ok()
    }
}

/// Parse `git diff/show --numstat -z`. A rename row has an empty path
/// field followed by two extra NUL records (source, then target).
pub fn parse_numstat_z(output: &str) -> Vec<NumstatEntry> {
    let parts: Vec<&str> = output.split('\0').collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < parts.len() {
        let record = trim_record_end(parts[i]);
        i += 1;
        if record.is_empty() {
            continue;
        }
        let fields: Vec<&str> = record.splitn(3, '\t').collect();
        if fields.len() < 3 {
            continue;
        }
        let additions = parse_numstat_count(fields[0]);
        let deletions = parse_numstat_count(fields[1]);
        if fields[2].is_empty() {
            if i + 1 >= parts.len() {
                break;
            }
            let old_path = trim_record_end(parts[i]).to_string();
            let new_path = trim_record_end(parts[i + 1]).to_string();
            i += 2;
            out.push(NumstatEntry {
                path: new_path,
                renamed_from: Some(old_path),
                additions,
                deletions,
            });
        } else {
            out.push(NumstatEntry {
                path: fields[2].to_string(),
                renamed_from: None,
                additions,
                deletions,
            });
        }
    }
    out
}

/// Parse `git show --name-status -z`: status and path(s) alternate as
/// NUL records, renames/copies carry two path records.
pub fn parse_name_status_z(output: &str) -> Vec<CommitFileEntry> {
    let parts: Vec<&str> = output.split('\0').collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < parts.len() {
        let status = trim_record_end(parts[i]);
        i += 1;
        if status.is_empty() {
            continue;
        }
        if i >= parts.len() {
            break;
        }
        let first = trim_record_end(parts[i]).to_string();
        i += 1;
        if status.starts_with('R') || status.starts_with('C') {
            if i >= parts.len() {
                break;
            }
            let second = trim_record_end(parts[i]).to_string();
            i += 1;
            out.push(CommitFileEntry {
                path: second,
                status: status.to_string(),
                renamed_from: Some(first),
                additions: None,
                deletions: None,
                binary: false,
            });
        } else {
            out.push(CommitFileEntry {
                path: first,
                status: status.to_string(),
                renamed_from: None,
                additions: None,
                deletions: None,
                binary: false,
            });
        }
    }
    out
}

/// Merge name-status rows with numstat rows matched on
/// (path, renamed_from), filling per-file line counts.
pub fn merge_commit_files(
    statuses: Vec<CommitFileEntry>,
    numstats: &[NumstatEntry],
) -> Vec<CommitFileEntry> {
    let mut by_key: HashMap<(String, String), &NumstatEntry> = HashMap::new();
    for row in numstats {
        by_key.insert(
            (
                row.path.clone(),
                row.renamed_from.clone().unwrap_or_default(),
            ),
            row,
        );
    }
    statuses
        .into_iter()
        .map(|mut entry| {
            let key = (
                entry.path.clone(),
                entry.renamed_from.clone().unwrap_or_default(),
            );
            if let Some(row) = by_key.get(&key) {
                entry.additions = row.additions;
                entry.deletions = row.deletions;
                entry.binary = row.additions.is_none() && row.deletions.is_none();
            }
            entry
        })
        .collect()
}

pub fn parse_diff_unified(output: &str) -> Vec<DiffFileView> {
    use super::types::MAX_DIFF_LINES;
    struct Accum {
        file: DiffFileView,
        hunk: Option<DiffHunk>,
        lines: usize,
        truncated: bool,
        binary: bool,
        old_null: bool,
        new_null: bool,
    }
    impl Accum {
        fn finish(mut self, additions: usize, deletions: usize) -> DiffFileView {
            if let Some(hunk) = self.hunk.take() {
                self.file.hunks.push(hunk);
            }
            self.file.additions = additions;
            self.file.deletions = deletions;
            self.file.truncated = self.truncated;
            self.file.binary = self.binary;
            self.file.kind = if self.old_null && !self.new_null {
                "added".to_string()
            } else if self.new_null && !self.old_null {
                "deleted".to_string()
            } else {
                "modified".to_string()
            };
            self.file
        }
        fn push_line(&mut self, line: &str) {
            if self.lines >= MAX_DIFF_LINES {
                self.truncated = true;
                return;
            }
            if let Some(hunk) = self.hunk.as_mut() {
                hunk.lines.push(line.to_string());
                self.lines += 1;
            }
        }
    }
    let mut files: Vec<DiffFileView> = Vec::new();
    let mut current: Option<Accum> = None;
    let mut additions = 0usize;
    let mut deletions = 0usize;
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(accum) = current.take() {
                files.push(accum.finish(additions, deletions));
            }
            additions = 0;
            deletions = 0;
            let path = rest
                .rsplit(" b/")
                .next()
                .unwrap_or(rest)
                .trim_start_matches("a/")
                .to_string();
            current = Some(Accum {
                file: DiffFileView {
                    path,
                    kind: "modified".to_string(),
                    hunks: Vec::new(),
                    additions: 0,
                    deletions: 0,
                    binary: false,
                    truncated: false,
                },
                hunk: None,
                lines: 0,
                truncated: false,
                binary: false,
                old_null: false,
                new_null: false,
            });
        } else if line.starts_with("@@ ") {
            if let Some(accum) = current.as_mut() {
                if let Some(hunk) = accum.hunk.take() {
                    accum.file.hunks.push(hunk);
                }
                accum.hunk = Some(DiffHunk {
                    header: line.to_string(),
                    lines: Vec::new(),
                });
            }
        } else if line.starts_with("Binary files ") {
            if let Some(accum) = current.as_mut() {
                if let Some(hunk) = accum.hunk.take() {
                    accum.file.hunks.push(hunk);
                }
                accum.binary = true;
            }
        } else if line.starts_with("--- ") {
            if let Some(accum) = current.as_mut() {
                accum.old_null = line.trim_end() == "--- /dev/null";
            }
        } else if line.starts_with("+++ ") {
            if let Some(accum) = current.as_mut() {
                accum.new_null = line.trim_end() == "+++ /dev/null";
            }
        } else if line.starts_with('+') {
            additions += 1;
            if let Some(accum) = current.as_mut() {
                accum.push_line(line);
            }
        } else if line.starts_with('-') {
            deletions += 1;
            if let Some(accum) = current.as_mut() {
                accum.push_line(line);
            }
        } else if let Some(accum) = current.as_mut() {
            if accum.hunk.is_some() {
                accum.push_line(line);
            }
        }
    }
    if let Some(accum) = current.take() {
        files.push(accum.finish(additions, deletions));
    }
    files
}

/// Classify a `%D` decoration string against the repository's real ref
/// sets. Decoration text alone cannot separate a local branch with a
/// slash from a remote-tracking branch, and remote HEAD symrefs must
/// not surface as branches.
pub fn classify_refs(
    decoration: &str,
    remote_branches: &HashSet<String>,
    symbolic_remotes: &HashSet<String>,
) -> CommitRefs {
    let mut refs = CommitRefs::default();
    for token in decoration.split(", ") {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        if let Some(branch) = token.strip_prefix("HEAD -> ") {
            refs.head = true;
            refs.head_branch = Some(branch.to_string());
            refs.local_branches.push(branch.to_string());
        } else if token == "HEAD" {
            refs.head = true;
        } else if let Some(tag) = token.strip_prefix("tag: ") {
            refs.tags.push(tag.to_string());
        } else if symbolic_remotes.contains(token) {
            continue;
        } else if remote_branches.contains(token) {
            refs.remote_branches.push(token.to_string());
        } else {
            // Anything not a known remote-tracking ref is a local
            // branch (including names git decorated that the ref set
            // missed, for example just-created branches).
            refs.local_branches.push(token.to_string());
        }
    }
    refs
}

#[allow(clippy::too_many_arguments)]
pub fn parse_log_entries(
    output: &str,
    remote_branches: &HashSet<String>,
    symbolic_remotes: &HashSet<String>,
) -> Vec<CommitEntry> {
    let mut out = Vec::new();
    for record in output.split(LOG_END) {
        let record = record.trim_matches(|c| c == '\n' || c == '\r');
        if record.trim().is_empty() {
            continue;
        }
        let fields: Vec<&str> = record.split(LOG_SEP).collect();
        if fields.len() < 11 {
            continue;
        }
        let id = fields[0].trim().to_string();
        if id.is_empty() {
            continue;
        }
        let parents: Vec<String> = if fields[1].trim().is_empty() {
            Vec::new()
        } else {
            fields[1].split_whitespace().map(str::to_string).collect()
        };
        let refs = classify_refs(fields[10], remote_branches, symbolic_remotes);
        out.push(CommitEntry {
            short_id: short_commit(&id),
            id,
            author: fields[2].to_string(),
            email: fields[3].to_string(),
            author_timestamp: fields[4].trim().parse().unwrap_or(0),
            committer_name: fields[5].to_string(),
            committer_email: fields[6].to_string(),
            committer_timestamp: fields[7].trim().parse().unwrap_or(0),
            subject: fields[8].to_string(),
            body: fields[9].to_string(),
            display_parents: parents.clone(),
            parents,
            refs,
        });
    }
    out
}

pub fn log_format_args() -> Vec<String> {
    vec![format!(
        "--format=%H{LOG_SEP}%P{LOG_SEP}%an{LOG_SEP}%ae{LOG_SEP}%at{LOG_SEP}%cn{LOG_SEP}%ce{LOG_SEP}%ct{LOG_SEP}%s{LOG_SEP}%b{LOG_SEP}%D{LOG_END}"
    )]
}

/// Fill `display_parents` for a filtered history page. With `filtered`
/// false the display parents are the real parents. With a path filter,
/// each commit's display parents are the nearest ancestors present in
/// the result page, found by breadth-first search over real parents;
/// ancestors outside the page cannot be followed further.
pub fn compute_display_parents(entries: &mut [CommitEntry], filtered: bool) {
    if !filtered {
        for entry in entries.iter_mut() {
            entry.display_parents = entry.parents.clone();
        }
        return;
    }
    let ids: HashSet<String> = entries.iter().map(|entry| entry.id.clone()).collect();
    let parent_map: HashMap<String, Vec<String>> = entries
        .iter()
        .map(|entry| (entry.id.clone(), entry.parents.clone()))
        .collect();
    for entry in entries.iter_mut() {
        let mut visited: HashSet<String> = HashSet::new();
        let mut frontier: Vec<String> = entry.parents.clone();
        let mut display: Vec<String> = Vec::new();
        while !frontier.is_empty() {
            let mut next: Vec<String> = Vec::new();
            for node in frontier {
                if !visited.insert(node.clone()) {
                    continue;
                }
                if ids.contains(&node) {
                    if !display.contains(&node) {
                        display.push(node);
                    }
                } else if let Some(parents) = parent_map.get(&node) {
                    next.extend(parents.iter().cloned());
                }
            }
            if !display.is_empty() {
                break;
            }
            frontier = next;
        }
        entry.display_parents = display;
    }
}

/// Parse an `%(upstream:track)` atom: `[ahead N]`, `[behind N]`,
/// `[ahead N, behind M]`, `[gone]`, or empty when unconfigured.
fn parse_upstream_track(track: &str) -> (u32, u32, bool) {
    let gone = track.contains("gone");
    let mut ahead = 0u32;
    let mut behind = 0u32;
    for part in track.trim_matches(['[', ']']).split(',') {
        let part = part.trim();
        if let Some(n) = part.strip_prefix("ahead ") {
            ahead = n.trim().parse().unwrap_or(0);
        } else if let Some(n) = part.strip_prefix("behind ") {
            behind = n.trim().parse().unwrap_or(0);
        }
    }
    (ahead, behind, gone)
}

/// Field order from the branches formatter in queries:
/// short name, HEAD marker, upstream short, upstream track, full oid,
/// committer timestamp, subject, symref target (symbolic refs only).
pub fn parse_branches(output: &str, remote: bool) -> Vec<BranchEntry> {
    let mut out = Vec::new();
    for record in output.split(LOG_END) {
        let record = record.trim();
        if record.is_empty() {
            continue;
        }
        let fields: Vec<&str> = record.split(LOG_SEP).collect();
        if fields.len() < 7 {
            continue;
        }
        if fields.get(7).is_some_and(|s| !s.trim().is_empty()) {
            // Symbolic refs (remote HEAD) are aliases, not branches.
            continue;
        }
        let (ahead, behind, upstream_gone) = parse_upstream_track(fields[3]);
        let upstream = fields[2].trim();
        out.push(BranchEntry {
            name: fields[0].trim().to_string(),
            current: fields[1].trim() == "*",
            remote,
            upstream: if upstream.is_empty() {
                None
            } else {
                Some(upstream.to_string())
            },
            upstream_gone,
            ahead,
            behind,
            commit: fields[4].trim().to_string(),
            timestamp: fields[5].trim().parse().unwrap_or(0),
            subject: fields[6].trim().to_string(),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Field order from the tags formatter in queries: short name, full
/// oid, peeled oid, peeled committer timestamp, committer timestamp,
/// subject.
pub fn parse_tags(output: &str) -> Vec<TagEntry> {
    let mut out = Vec::new();
    for record in output.split(LOG_END) {
        let record = record.trim();
        if record.is_empty() {
            continue;
        }
        let fields: Vec<&str> = record.split(LOG_SEP).collect();
        if fields.len() < 5 {
            continue;
        }
        let peeled = fields[2].trim();
        let commit = if peeled.is_empty() {
            fields[1].trim().to_string()
        } else {
            peeled.to_string()
        };
        let peeled_ts = fields[3].trim();
        let timestamp: i64 = if peeled_ts.is_empty() {
            fields[4].trim().parse().unwrap_or(0)
        } else {
            peeled_ts.parse().unwrap_or(0)
        };
        out.push(TagEntry {
            name: fields[0].trim().to_string(),
            commit,
            timestamp,
            message: fields
                .get(5)
                .map(|s| s.trim().to_string())
                .unwrap_or_default(),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn stash_branch_of(message: &str) -> String {
    for prefix in ["WIP on ", "On "] {
        if let Some(rest) = message.strip_prefix(prefix) {
            return rest.split(':').next().unwrap_or("").trim().to_string();
        }
    }
    String::new()
}

/// Field order from the stash formatter in queries: full oid,
/// timestamp, reflog subject, reflog selector (`stash@{n}`).
pub fn parse_stash_list(output: &str) -> Vec<StashEntry> {
    let mut out = Vec::new();
    for line in output.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split(LOG_SEP).collect();
        if fields.len() < 4 {
            continue;
        }
        let selector = fields[3].trim();
        let index = selector
            .strip_prefix("stash@{")
            .and_then(|rest| rest.strip_suffix('}'))
            .and_then(|n| n.parse::<usize>().ok())
            .unwrap_or(out.len());
        let message = fields[2].trim().to_string();
        out.push(StashEntry {
            index,
            id: fields[0].trim().to_string(),
            name: if selector.is_empty() {
                format!("stash@{{{index}}}")
            } else {
                selector.to_string()
            },
            branch: stash_branch_of(&message),
            timestamp: fields[1].trim().parse().unwrap_or(0),
            message,
        });
    }
    out
}

/// Extract recently checked-out branch names from HEAD reflog subjects
/// (`checkout: moving from X to Y`), most recent first, deduplicated.
pub fn parse_recent_branch_checkouts(output: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in output.lines() {
        if let Some(rest) = line.trim().strip_prefix("checkout: moving from ") {
            if let Some((_, target)) = rest.rsplit_once(" to ") {
                let target = target.trim().to_string();
                if !target.is_empty() && !out.contains(&target) {
                    out.push(target);
                }
            }
        }
    }
    out
}

/// Escape a literal string for use as a `git log --author` pattern,
/// which git matches as a POSIX extended regular expression against
/// the author identity.
pub fn escape_ere_literal(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        if matches!(
            c,
            '.' | '[' | ']' | '*' | '^' | '$' | '(' | ')' | '|' | '{' | '}' | '+' | '?' | '\\'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain_v2_z_parses_branch_files_and_rename_pair() {
        let output = "# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0\
                      1 .M N... 100644 100644 100644 abc def dir with space/file one.txt\0\
                      2 R. N... 100644 100644 100644 abc def sub/code2.rs\0sub/code.rs\0\
                      ? ünïcode.txt\0";
        let (branch, upstream, ahead, behind) = parse_porcelain_v2_branch_info(output);
        assert_eq!(branch, "main");
        assert_eq!(upstream.as_deref(), Some("origin/main"));
        assert_eq!((ahead, behind), (2, 1));
        let files = parse_porcelain_v2_files(output);
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].path, "dir with space/file one.txt");
        assert_eq!(files[0].staged, ".");
        assert_eq!(files[0].unstaged, "M");
        assert_eq!(files[1].path, "sub/code2.rs");
        assert_eq!(files[1].renamed_from.as_deref(), Some("sub/code.rs"));
        assert_eq!(files[2].path, "ünïcode.txt");
        assert_eq!(files[2].staged, "?");
    }

    #[test]
    fn porcelain_v2_z_parses_conflict_record_with_spaced_path() {
        let output = "u UU N... 100644 100644 100644 100644 a b c dir with space/x.rs\0";
        let files = parse_porcelain_v2_files(output);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "dir with space/x.rs");
        assert_eq!(files[0].staged, "U");
    }

    #[test]
    fn numstat_z_parses_plain_rename_and_binary() {
        let output = "2\t1\tdir with space/f.txt\0-\t-\timg.png\0\
                      0\t0\t\0sub/old.rs\0sub/new.rs\0";
        let rows = parse_numstat_z(output);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].additions, Some(2));
        assert_eq!(rows[1].additions, None);
        assert_eq!(rows[2].path, "sub/new.rs");
        assert_eq!(rows[2].renamed_from.as_deref(), Some("sub/old.rs"));
    }

    #[test]
    fn name_status_z_merges_with_numstat() {
        let statuses = parse_name_status_z("R100\0src/a.rs\0src/b.rs\0M\0src/c.rs\0");
        assert_eq!(statuses.len(), 2);
        assert_eq!(statuses[0].path, "src/b.rs");
        assert_eq!(statuses[0].renamed_from.as_deref(), Some("src/a.rs"));
        let nums = parse_numstat_z("1\t2\t\0src/a.rs\0src/b.rs\0-\t-\tsrc/c.rs\0");
        let merged = merge_commit_files(statuses, &nums);
        assert_eq!(merged[0].additions, Some(1));
        assert_eq!(merged[0].deletions, Some(2));
        assert!(!merged[0].binary);
        assert!(merged[1].binary);
        assert_eq!(merged[1].additions, None);
    }

    fn commit_row(id: &str, parents: &[&str]) -> CommitEntry {
        CommitEntry {
            id: id.to_string(),
            short_id: short_commit(id),
            author: "A".to_string(),
            email: "a@x".to_string(),
            author_timestamp: 1,
            committer_name: "A".to_string(),
            committer_email: "a@x".to_string(),
            committer_timestamp: 1,
            subject: "s".to_string(),
            body: String::new(),
            parents: parents.iter().map(|s| s.to_string()).collect(),
            display_parents: parents.iter().map(|s| s.to_string()).collect(),
            refs: CommitRefs::default(),
        }
    }

    #[test]
    fn log_parses_fields_and_classifies_refs() {
        let rec = |refs: &str| {
            format!(
                "abc123{LOG_SEP}def456{LOG_SEP}Alice{LOG_SEP}a@x{LOG_SEP}1700000000{LOG_SEP}Alice{LOG_SEP}a@x{LOG_SEP}1700000500{LOG_SEP}subj{LOG_SEP}body{LOG_SEP}{refs}{LOG_END}"
            )
        };
        let local: HashSet<String> = ["main", "preview/demo"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let remote: HashSet<String> = ["origin/main"].iter().map(|s| s.to_string()).collect();
        let symbolic: HashSet<String> = ["origin/HEAD"].iter().map(|s| s.to_string()).collect();
        let entries = parse_log_entries(
            &format!(
                "{}{}{}",
                rec("HEAD -> main, origin/main, origin/HEAD, tag: v1"),
                rec("preview/demo"),
                rec("HEAD")
            ),
            &remote,
            &symbolic,
        );
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].author_timestamp, 1700000000);
        assert_eq!(entries[0].committer_timestamp, 1700000500);
        assert!(entries[0].refs.head);
        assert_eq!(entries[0].refs.head_branch.as_deref(), Some("main"));
        assert_eq!(entries[0].refs.local_branches, vec!["main".to_string()]);
        assert_eq!(
            entries[0].refs.remote_branches,
            vec!["origin/main".to_string()]
        );
        assert_eq!(entries[0].refs.tags, vec!["v1".to_string()]);
        assert_eq!(
            entries[1].refs.local_branches,
            vec!["preview/demo".to_string()]
        );
        assert!(entries[2].refs.head);
        assert_eq!(entries[2].refs.head_branch, None);
    }

    #[test]
    fn display_parents_bfs_over_filtered_history() {
        // Chain c3 -> c2 -> c1 -> c0, plus unfiltered merge parent x9.
        let mut entries = vec![
            commit_row("c3", &["c2", "x9"]),
            commit_row("c2", &["c1"]),
            commit_row("c1", &["c0"]),
            commit_row("c0", &[]),
        ];
        compute_display_parents(&mut entries, true);
        assert_eq!(entries[0].display_parents, vec!["c2".to_string()]);
        assert_eq!(entries[0].parents, vec!["c2".to_string(), "x9".to_string()]);
        assert_eq!(entries[3].display_parents, Vec::<String>::new());
        compute_display_parents(&mut entries, false);
        assert_eq!(entries[0].display_parents, entries[0].parents);
    }

    #[test]
    fn diff_parses_hunks_with_counts() {
        let output =
            "diff --git a/src/a.rs b/src/a.rs\n@@ -1,2 +1,3 @@\n-old\n+new\n+extra\n context\n";
        let files = parse_diff_unified(output);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "src/a.rs");
        assert_eq!(files[0].hunks.len(), 1);
        assert_eq!(files[0].additions, 2);
        assert_eq!(files[0].deletions, 1);
        assert_eq!(files[0].kind, "modified");
        assert!(!files[0].binary);
        assert!(!files[0].truncated);
    }

    #[test]
    fn diff_derives_kind_from_null_headers() {
        let added = "diff --git a/new.rs b/new.rs\nnew file mode 100644\n--- /dev/null\n+++ b/new.rs\n@@ -0,0 +1 @@\n+hi\n";
        let files = parse_diff_unified(added);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].kind, "added");
        let deleted = "diff --git a/old.rs b/old.rs\ndeleted file mode 100644\n--- a/old.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\n";
        let files = parse_diff_unified(deleted);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].kind, "deleted");
    }

    #[test]
    fn diff_marks_binary_and_truncates_long_hunks() {
        let binary =
            "diff --git a/img.png b/img.png\nBinary files a/img.png and b/img.png differ\n";
        let files = parse_diff_unified(binary);
        assert_eq!(files.len(), 1);
        assert!(files[0].binary);
        assert!(files[0].hunks.is_empty());
        let mut big = "diff --git a/big.rs b/big.rs\n@@ -1 +1 @@\n".to_string();
        for i in 0..(super::super::types::MAX_DIFF_LINES + 10) {
            big.push_str(&format!("+line{i}\n"));
        }
        let files = parse_diff_unified(&big);
        assert_eq!(files.len(), 1);
        assert!(files[0].truncated);
        assert_eq!(
            files[0].hunks.iter().map(|h| h.lines.len()).sum::<usize>(),
            super::super::types::MAX_DIFF_LINES
        );
    }

    #[test]
    fn branches_tags_stash_parse_new_formats() {
        let oid = "a".repeat(40);
        let branches = parse_branches(
            &format!(
                "main{LOG_SEP}*{LOG_SEP}origin/main{LOG_SEP}[ahead 2, behind 1]{LOG_SEP}{oid}{LOG_SEP}1700000000{LOG_SEP}subj{LOG_SEP}{LOG_END}"
            ),
            false,
        );
        assert_eq!(branches.len(), 1);
        assert!(branches[0].current);
        assert!(!branches[0].remote);
        assert_eq!((branches[0].ahead, branches[0].behind), (2, 1));
        assert!(!branches[0].upstream_gone);
        assert_eq!(branches[0].commit, oid);
        assert_eq!(branches[0].timestamp, 1700000000);

        let gone = parse_branches(
            &format!(
                "topic{LOG_SEP}{LOG_SEP}origin/main{LOG_SEP}[gone]{LOG_SEP}{oid}{LOG_SEP}1{LOG_SEP}s{LOG_SEP}{LOG_END}"
            ),
            false,
        );
        assert!(gone[0].upstream_gone);

        let sym = parse_branches(
            &format!(
                "origin/HEAD{LOG_SEP}{LOG_SEP}{LOG_SEP}{LOG_SEP}{oid}{LOG_SEP}1{LOG_SEP}s{LOG_SEP}refs/remotes/origin/main{LOG_END}"
            ),
            true,
        );
        assert!(sym.is_empty());

        let tags = parse_tags(&format!(
            "v1{LOG_SEP}tagobj{LOG_SEP}commit123{LOG_SEP}1700000000{LOG_SEP}1699999999{LOG_SEP}msg{LOG_END}"
        ));
        assert_eq!(tags[0].commit, "commit123");
        assert_eq!(tags[0].timestamp, 1700000000);
        let light = parse_tags(&format!(
            "v2{LOG_SEP}commit999{LOG_SEP}{LOG_SEP}{LOG_SEP}1700001111{LOG_SEP}{LOG_END}"
        ));
        assert_eq!(light[0].commit, "commit999");
        assert_eq!(light[0].timestamp, 1700001111);

        let stash = parse_stash_list(&format!(
            "{oid}{LOG_SEP}1700002222{LOG_SEP}On main: my msg{LOG_SEP}stash@{{0}}\n"
        ));
        assert_eq!(stash.len(), 1);
        assert_eq!(stash[0].id, oid);
        assert_eq!(stash[0].branch, "main");
        assert_eq!(stash[0].timestamp, 1700002222);
        let wip = parse_stash_list(&format!(
            "{oid}{LOG_SEP}1{LOG_SEP}WIP on topic: abc subject{LOG_SEP}stash@{{2}}\n"
        ));
        assert_eq!(wip[0].branch, "topic");
        assert_eq!(wip[0].index, 2);
    }

    #[test]
    fn recent_checkouts_dedupe_most_recent_first() {
        let out = parse_recent_branch_checkouts(
            "checkout: moving from feature to main\ncommit: x\ncheckout: moving from main to feature\ncheckout: moving from feature to main\n",
        );
        assert_eq!(out, vec!["main".to_string(), "feature".to_string()]);
    }

    #[test]
    fn ere_escape_covers_regex_metacharacters() {
        assert_eq!(escape_ere_literal("a.b+c@x"), "a\\.b\\+c@x");
        assert_eq!(escape_ere_literal("Plain Name"), "Plain Name");
    }
}
