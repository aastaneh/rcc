//! Line diffs between two versions of a file, plus syntax-highlighted line content.

use crate::highlight::{Highlighter, StyledLine};
use similar::{Algorithm, DiffOp, capture_diff_slices_deadline};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Add,
    Delete,
}

/// One line of a unified diff. Indices are 0-based into the old/new line arrays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    pub old: Option<usize>,
    pub new: Option<usize>,
}

#[derive(Debug, Default)]
pub struct FileDiff {
    pub old_lines: Vec<String>,
    pub new_lines: Vec<String>,
    pub old_hl: Option<Vec<StyledLine>>,
    pub new_hl: Option<Vec<StyledLine>>,
    pub lines: Vec<DiffLine>,
    pub additions: usize,
    pub deletions: usize,
    pub binary: bool,
}

impl FileDiff {
    pub fn build(path: &str, old: &[u8], new: &[u8], hl: Option<&Highlighter>) -> FileDiff {
        if is_binary(old) || is_binary(new) {
            return FileDiff {
                binary: true,
                ..Default::default()
            };
        }
        let old_lines = split_lines(old);
        let new_lines = split_lines(new);
        let lines = compute(&old_lines, &new_lines);
        let additions = lines.iter().filter(|l| l.kind == LineKind::Add).count();
        let deletions = lines.iter().filter(|l| l.kind == LineKind::Delete).count();
        let (old_hl, new_hl) = match hl {
            Some(h) => (h.highlight(path, &old_lines), h.highlight(path, &new_lines)),
            None => (None, None),
        };
        FileDiff {
            old_lines,
            new_lines,
            old_hl,
            new_hl,
            lines,
            additions,
            deletions,
            binary: false,
        }
    }

    /// The source text of a diff line.
    pub fn text(&self, l: &DiffLine) -> &str {
        match (l.new, l.old) {
            (Some(n), _) => &self.new_lines[n],
            (None, Some(o)) => &self.old_lines[o],
            _ => "",
        }
    }

    pub fn styled(&self, l: &DiffLine) -> Option<&StyledLine> {
        match (l.new, l.old) {
            (Some(n), _) => self.new_hl.as_ref()?.get(n),
            (None, Some(o)) => self.old_hl.as_ref()?.get(o),
            _ => None,
        }
    }
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8000)].contains(&0)
}

/// Splits into lines, dropping CRs and expanding tabs (terminals render raw tabs badly).
pub fn split_lines(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    text.lines()
        .map(|l| l.strip_suffix('\r').unwrap_or(l).replace('\t', "    "))
        .collect()
}

pub fn compute(old: &[String], new: &[String]) -> Vec<DiffLine> {
    let deadline = Some(Instant::now() + Duration::from_secs(2));
    let ops = capture_diff_slices_deadline(Algorithm::Myers, old, new, deadline);
    let mut out = Vec::with_capacity(old.len().max(new.len()));
    let ctx = |o, n| DiffLine {
        kind: LineKind::Context,
        old: Some(o),
        new: Some(n),
    };
    let del = |o| DiffLine {
        kind: LineKind::Delete,
        old: Some(o),
        new: None,
    };
    let add = |n| DiffLine {
        kind: LineKind::Add,
        old: None,
        new: Some(n),
    };
    for op in ops {
        match op {
            DiffOp::Equal {
                old_index,
                new_index,
                len,
            } => out.extend((0..len).map(|i| ctx(old_index + i, new_index + i))),
            DiffOp::Delete {
                old_index, old_len, ..
            } => out.extend((old_index..old_index + old_len).map(del)),
            DiffOp::Insert {
                new_index, new_len, ..
            } => out.extend((new_index..new_index + new_len).map(add)),
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                out.extend((old_index..old_index + old_len).map(del));
                out.extend((new_index..new_index + new_len).map(add));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(s: &str) -> Vec<String> {
        split_lines(s.as_bytes())
    }

    #[test]
    fn simple_change() {
        let d = compute(&lines("a\nb\nc\n"), &lines("a\nB\nc\nd\n"));
        let kinds: Vec<_> = d.iter().map(|l| l.kind).collect();
        use LineKind::*;
        assert_eq!(kinds, vec![Context, Delete, Add, Context, Add]);
        assert_eq!(d[1].old, Some(1));
        assert_eq!(d[4].new, Some(3));
    }

    #[test]
    fn binary_detected() {
        let f = FileDiff::build("x.bin", b"\0\x01", b"", None);
        assert!(f.binary);
    }

    #[test]
    fn crlf_and_tabs() {
        assert_eq!(
            lines("\tx\r\ny"),
            vec!["    x".to_string(), "y".to_string()]
        );
    }

    #[test]
    fn counts() {
        let f = FileDiff::build("a.txt", b"1\n2\n", b"1\n3\n4\n", None);
        assert_eq!((f.additions, f.deletions), (2, 1));
    }
}
