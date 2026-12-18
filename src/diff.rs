//! Line diffs between two versions of a file, plus syntax-highlighted line content.

use crate::highlight::{Highlighter, StyledLine};
use similar::{Algorithm, DiffOp, capture_diff_slices_deadline};
use std::collections::HashMap;
use std::ops::Range;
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
    /// For each diff line, the line it sits beside in a side-by-side view: removed and
    /// added lines in the same change block, paired in order.
    pub partner: Vec<Option<usize>>,
    /// Byte ranges of the words that changed, by diff line, for paired lines that are
    /// similar enough for word highlighting to help.
    pub words: HashMap<usize, Vec<Range<usize>>>,
    /// The original lines (tabs intact), kept only when they differ from the display text.
    pub old_raw: Option<Vec<String>>,
    pub new_raw: Option<Vec<String>>,
    /// Whether each version ends with a newline.
    pub old_eol: bool,
    pub new_eol: bool,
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
        let partner = partners(&lines, &old_lines, &new_lines);
        let mut words = HashMap::new();
        for (i, p) in partner.iter().enumerate() {
            if let Some(j) = *p
                && lines[i].kind == LineKind::Delete
                && let (Some(o), Some(n)) = (lines[i].old, lines[j].new)
                && let Some((a, b)) = word_ranges(&old_lines[o], &new_lines[n])
            {
                words.insert(i, a);
                words.insert(j, b);
            }
        }
        let raw = |bytes: &[u8]| {
            bytes.contains(&b'\t').then(|| {
                String::from_utf8_lossy(bytes)
                    .lines()
                    .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
                    .collect()
            })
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
            partner,
            words,
            old_raw: raw(old),
            new_raw: raw(new),
            old_eol: old.is_empty() || old.ends_with(b"\n"),
            new_eol: new.is_empty() || new.ends_with(b"\n"),
        }
    }

    /// Old line `i` as it is in the file (tabs intact).
    pub fn old_source(&self, i: usize) -> &str {
        self.old_raw.as_ref().map_or(&self.old_lines[i], |r| &r[i])
    }

    pub fn new_source(&self, i: usize) -> &str {
        self.new_raw.as_ref().map_or(&self.new_lines[i], |r| &r[i])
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

/// Pairs removed lines with added lines in each change block, keeping order on both
/// sides. Similar lines pair first (so an inserted line doesn't shift every pair after
/// it); the lines left between those pairs then pair up in order, as side-by-side
/// views usually show them.
fn partners(lines: &[DiffLine], old: &[String], new: &[String]) -> Vec<Option<usize>> {
    /// Past this many line comparisons a block just pairs in order.
    const MAX_COMPARISONS: usize = 10_000;
    let mut out = vec![None; lines.len()];
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind == LineKind::Context {
            i += 1;
            continue;
        }
        let del_start = i;
        while i < lines.len() && lines[i].kind == LineKind::Delete {
            i += 1;
        }
        let add_start = i;
        while i < lines.len() && lines[i].kind == LineKind::Add {
            i += 1;
        }
        let (dels, adds) = (del_start..add_start, add_start..i);
        let mut anchors = vec![];
        if dels.len() * adds.len() <= MAX_COMPARISONS {
            let mut next_add = adds.start;
            for d in dels.clone() {
                let old_text = &old[lines[d].old.unwrap()];
                let similar = (next_add..adds.end)
                    .find(|&a| word_ranges(old_text, &new[lines[a].new.unwrap()]).is_some());
                if let Some(a) = similar {
                    anchors.push((d, a));
                    next_add = a + 1;
                }
            }
        }
        // Pair what's left between anchors in order.
        let (mut d0, mut a0) = (dels.start, adds.start);
        for (d1, a1) in anchors.into_iter().chain([(dels.end, adds.end)]) {
            for k in 0..(d1 - d0).min(a1 - a0) {
                out[d0 + k] = Some(a0 + k);
                out[a0 + k] = Some(d0 + k);
            }
            if d1 < dels.end {
                out[d1] = Some(a1);
                out[a1] = Some(d1);
            }
            (d0, a0) = (d1 + 1, a1 + 1);
        }
    }
    out
}

/// The rows of a change block side by side, in order: (removed, added) line indices.
pub fn split_rows(
    lines: &[DiffLine],
    partner: &[Option<usize>],
    start: usize,
) -> Vec<(Option<usize>, Option<usize>)> {
    let mut end = start;
    while end < lines.len() && lines[end].kind == LineKind::Delete {
        end += 1;
    }
    let adds_start = end;
    while end < lines.len() && lines[end].kind == LineKind::Add {
        end += 1;
    }
    let mut rows = vec![];
    let mut next_add = adds_start;
    for (d, p) in partner.iter().enumerate().take(adds_start).skip(start) {
        match *p {
            Some(a) => {
                rows.extend((next_add..a).map(|x| (None, Some(x))));
                rows.push((Some(d), Some(a)));
                next_add = a + 1;
            }
            None => rows.push((Some(d), None)),
        }
    }
    rows.extend((next_add..end).map(|x| (None, Some(x))));
    rows
}

/// Splits a line into words, runs of spaces, and single other characters.
fn tokens(s: &str) -> Vec<(usize, &str)> {
    #[derive(PartialEq)]
    enum Class {
        Word,
        Space,
        Other,
    }
    let class = |c: char| {
        if c.is_alphanumeric() || c == '_' {
            Class::Word
        } else if c.is_whitespace() {
            Class::Space
        } else {
            Class::Other
        }
    };
    let mut out = vec![];
    let mut start = 0;
    let mut prev: Option<Class> = None;
    for (i, c) in s.char_indices() {
        let k = class(c);
        if prev.as_ref().is_some_and(|p| *p != k || k == Class::Other) {
            out.push((start, &s[start..i]));
            start = i;
        }
        prev = Some(k);
    }
    if start < s.len() {
        out.push((start, &s[start..]));
    }
    out
}

pub type Ranges = Vec<Range<usize>>;

/// The changed byte ranges of two similar lines, or None when they share too little
/// for word highlighting to mean anything.
pub fn word_ranges(old: &str, new: &str) -> Option<(Ranges, Ranges)> {
    const MAX_TOKENS: usize = 500;
    let a = tokens(old);
    let b = tokens(new);
    if a.len() > MAX_TOKENS || b.len() > MAX_TOKENS {
        return None;
    }
    let at: Vec<&str> = a.iter().map(|t| t.1).collect();
    let bt: Vec<&str> = b.iter().map(|t| t.1).collect();
    let deadline = Some(Instant::now() + Duration::from_millis(50));
    let mut same = 0;
    let (mut ra, mut rb) = (vec![], vec![]);
    let span = |toks: &[(usize, &str)], from: usize, len: usize| -> Option<Range<usize>> {
        (len > 0).then(|| {
            let last = toks[from + len - 1];
            toks[from].0..last.0 + last.1.len()
        })
    };
    for op in capture_diff_slices_deadline(Algorithm::Myers, &at, &bt, deadline) {
        match op {
            DiffOp::Equal { old_index, len, .. } => {
                same += at[old_index..old_index + len]
                    .iter()
                    .filter(|t| !t.trim().is_empty())
                    .map(|t| t.len())
                    .sum::<usize>();
            }
            DiffOp::Delete {
                old_index, old_len, ..
            } => ra.extend(span(&a, old_index, old_len)),
            DiffOp::Insert {
                new_index, new_len, ..
            } => rb.extend(span(&b, new_index, new_len)),
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                ra.extend(span(&a, old_index, old_len));
                rb.extend(span(&b, new_index, new_len));
            }
        }
    }
    let content = |s: &str| {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .map(char::len_utf8)
            .sum::<usize>()
    };
    let total = content(old) + content(new);
    // Less than half in common: the whole line changed, so word marks would be noise.
    if total == 0 || same * 2 * 2 < total {
        return None;
    }
    Some((ra, rb))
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
    fn pairs_and_words() {
        let f = FileDiff::build(
            "a.rs",
            b"keep\nlet x = seen(a);\ngone\n",
            b"keep\nlet x = seen_set(a, b);\n",
            None,
        );
        use LineKind::*;
        let kinds: Vec<_> = f.lines.iter().map(|l| l.kind).collect();
        assert_eq!(kinds, vec![Context, Delete, Delete, Add]);
        assert_eq!(f.partner, vec![None, Some(3), None, Some(1)]);
        let old = "let x = seen(a);";
        let new = "let x = seen_set(a, b);";
        let show = |s: &str, r: &[Range<usize>]| {
            r.iter()
                .map(|r| s[r.clone()].to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(show(old, &f.words[&1]), vec!["seen"]);
        assert_eq!(show(new, &f.words[&3]), vec!["seen_set", ", b"]);
        assert!(!f.words.contains_key(&2));
    }

    #[test]
    fn similar_lines_pair_across_an_insertion() {
        let f = FileDiff::build(
            "r.rs",
            b"fn f() {\n    let r = capture(&a, &id).await?;\n}\n",
            b"fn f() {\n    let key = Key::from(&h)?;\n    let r = capture(&a, &id, &key).await?;\n}\n",
            None,
        );
        use LineKind::*;
        let kinds: Vec<_> = f.lines.iter().map(|l| l.kind).collect();
        assert_eq!(kinds, vec![Context, Delete, Add, Add, Context]);
        assert_eq!(f.partner[1], Some(3), "the two `let r` lines pair");
        assert_eq!(f.partner[2], None);
        assert!(f.words.contains_key(&3));
        assert_eq!(
            split_rows(&f.lines, &f.partner, 1),
            vec![(None, Some(2)), (Some(1), Some(3))]
        );
    }

    #[test]
    fn leftover_lines_pair_in_order() {
        let f = FileDiff::build("t", b"x\nalpha\nbeta\n", b"x\none\ntwo\nthree\n", None);
        assert_eq!(
            f.partner,
            vec![None, Some(3), Some(4), Some(1), Some(2), None]
        );
        assert_eq!(
            split_rows(&f.lines, &f.partner, 1),
            vec![(Some(1), Some(3)), (Some(2), Some(4)), (None, Some(5))]
        );
    }

    #[test]
    fn unrelated_lines_get_no_word_marks() {
        assert!(word_ranges("fn main() {", "// totally different text here").is_none());
        assert!(word_ranges("a b c d", "a b c e").is_some());
    }

    #[test]
    fn tabs_kept_in_source() {
        let f = FileDiff::build("Makefile", b"all:\n\tcc x.c", b"all:\n\tcc y.c\n", None);
        assert_eq!(f.new_lines[1], "    cc y.c");
        assert_eq!(f.new_source(1), "\tcc y.c");
        assert!(!f.old_eol && f.new_eol);
    }

    #[test]
    fn counts() {
        let f = FileDiff::build("a.txt", b"1\n2\n", b"1\n3\n4\n", None);
        assert_eq!((f.additions, f.deletions), (2, 1));
    }
}
