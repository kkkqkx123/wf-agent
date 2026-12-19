//! Line-level text diff data for viewer surfaces.
//!
//! [`diff_lines`] turns two texts into signed rows (add / remove /
//! context) so components can render unified diffs without depending
//! on a diff algorithm themselves. [`diff_stats`] derives the
//! added/removed line counts a confirmation surface shows before the
//! user opens the full diff.

/// Sign of one diff row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineSign {
    /// Present only in the new text.
    Add,
    /// Present only in the old text.
    Remove,
    /// Present in both texts.
    Context,
}

impl DiffLineSign {
    /// The unified-diff prefix character for this sign.
    pub fn prefix(self) -> char {
        match self {
            Self::Add => '+',
            Self::Remove => '-',
            Self::Context => ' ',
        }
    }
}

/// One signed diff row. `text` carries no trailing newline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub sign: DiffLineSign,
    pub text: String,
}

/// Compute the line-level diff from `old` to `new` in document order.
pub fn diff_lines(old: &str, new: &str) -> Vec<DiffLine> {
    let diff = similar::TextDiff::from_lines(old, new);
    diff.iter_all_changes()
        .map(|change| {
            let sign = match change.tag() {
                similar::ChangeTag::Insert => DiffLineSign::Add,
                similar::ChangeTag::Delete => DiffLineSign::Remove,
                similar::ChangeTag::Equal => DiffLineSign::Context,
            };
            DiffLine {
                sign,
                text: change.value().trim_end_matches(['\n', '\r']).to_string(),
            }
        })
        .collect()
}

/// Count added and removed lines between `old` and `new`.
pub fn diff_stats(old: &str, new: &str) -> (usize, usize) {
    let diff = similar::TextDiff::from_lines(old, new);
    let mut added = 0usize;
    let mut removed = 0usize;
    for change in diff.iter_all_changes() {
        match change.tag() {
            similar::ChangeTag::Insert => added += 1,
            similar::ChangeTag::Delete => removed += 1,
            similar::ChangeTag::Equal => {}
        }
    }
    (added, removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_lines_signs_changes_and_keeps_context() {
        let rows = diff_lines("one\ntwo\nthree\n", "one\n2\nthree\nfour\n");
        let signed: Vec<(DiffLineSign, &str)> = rows
            .iter()
            .map(|row| (row.sign, row.text.as_str()))
            .collect();
        assert_eq!(
            signed,
            vec![
                (DiffLineSign::Context, "one"),
                (DiffLineSign::Remove, "two"),
                (DiffLineSign::Add, "2"),
                (DiffLineSign::Context, "three"),
                (DiffLineSign::Add, "four"),
            ]
        );
        assert_eq!(diff_lines("a\n", "a\n").len(), 1);
        assert!(diff_lines("", "").is_empty());
    }

    #[test]
    fn diff_stats_counts_insertions_and_deletions() {
        assert_eq!(diff_stats("a\nb\nc\n", "a\nx\n"), (1, 2));
        assert_eq!(diff_stats("same\n", "same\n"), (0, 0));
        assert_eq!(diff_stats("", "new\n"), (1, 0));
    }

    #[test]
    fn prefixes_match_unified_diff_signs() {
        assert_eq!(DiffLineSign::Add.prefix(), '+');
        assert_eq!(DiffLineSign::Remove.prefix(), '-');
        assert_eq!(DiffLineSign::Context.prefix(), ' ');
    }
}
