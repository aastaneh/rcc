//! Unified diffs in git's format, for piping to other tools.

use crate::diff::{FileDiff, LineKind};
use crate::model::{ChangeKind, FileChange};
use std::fmt::Write;

/// A `git diff`-style patch for one file. `context` is the number of unchanged lines
/// around each change.
pub fn file_patch(change: &FileChange, diff: &FileDiff, context: usize) -> String {
    let old_path = change.before.as_ref().map(|b| b.path.as_str());
    let new_path = change.after.as_ref().map(|b| b.path.as_str());
    let a = old_path.or(new_path).unwrap_or("");
    let b = new_path.or(old_path).unwrap_or("");
    let mut out = format!("diff --git a/{a} b/{b}\n");
    match change.kind {
        ChangeKind::Added => out.push_str("new file mode 100644\n"),
        ChangeKind::Deleted => out.push_str("deleted file mode 100644\n"),
        _ if a != b => {
            let _ = write!(out, "rename from {a}\nrename to {b}\n");
        }
        _ => {}
    }
    let from = old_path.map_or("/dev/null".to_string(), |p| format!("a/{p}"));
    let to = new_path.map_or("/dev/null".to_string(), |p| format!("b/{p}"));
    if diff.binary {
        let _ = writeln!(out, "Binary files {from} and {to} differ");
        return out;
    }
    if diff.additions + diff.deletions == 0 {
        return out;
    }
    let _ = write!(out, "--- {from}\n+++ {to}\n");

    // Group changes into hunks with `context` lines around them.
    let n = diff.lines.len();
    let changed: Vec<usize> = (0..n)
        .filter(|&i| diff.lines[i].kind != LineKind::Context)
        .collect();
    let mut hunks: Vec<(usize, usize)> = vec![];
    for &i in &changed {
        let start = i.saturating_sub(context);
        let end = (i + context + 1).min(n);
        match hunks.last_mut() {
            Some(h) if start <= h.1 => h.1 = end,
            _ => hunks.push((start, end)),
        }
    }
    let old_total = diff.old_lines.len();
    let new_total = diff.new_lines.len();
    for (start, end) in hunks {
        let lines = &diff.lines[start..end];
        let old_count = lines.iter().filter(|l| l.old.is_some()).count();
        let new_count = lines.iter().filter(|l| l.new.is_some()).count();
        // The first line number of each side; for an empty side, the line before.
        let first = |pick: fn(&crate::diff::DiffLine) -> Option<usize>| {
            lines
                .iter()
                .find_map(pick)
                .map(|x| x + 1)
                .unwrap_or_else(|| {
                    diff.lines[..start]
                        .iter()
                        .rev()
                        .find_map(pick)
                        .map_or(0, |x| x + 1)
                })
        };
        let old_start = first(|l| l.old);
        let new_start = first(|l| l.new);
        let _ = writeln!(
            out,
            "@@ -{} +{} @@",
            range(old_start, old_count),
            range(new_start, new_count)
        );
        for l in lines {
            let (sign, text, last) = match l.kind {
                LineKind::Context => {
                    let n = l.new.unwrap();
                    (' ', diff.new_source(n), n + 1 == new_total && !diff.new_eol)
                }
                LineKind::Add => {
                    let n = l.new.unwrap();
                    ('+', diff.new_source(n), n + 1 == new_total && !diff.new_eol)
                }
                LineKind::Delete => {
                    let o = l.old.unwrap();
                    ('-', diff.old_source(o), o + 1 == old_total && !diff.old_eol)
                }
            };
            let _ = writeln!(out, "{sign}{text}");
            if last {
                out.push_str("\\ No newline at end of file\n");
            }
        }
    }
    out
}

fn range(start: usize, count: usize) -> String {
    if count == 1 {
        start.to_string()
    } else {
        format!("{start},{count}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BlobRef;

    fn change(kind: ChangeKind, before: Option<&str>, after: Option<&str>) -> FileChange {
        let blob = |p: &str| BlobRef {
            id: "x".into(),
            path: p.into(),
        };
        FileChange {
            before: before.map(blob),
            after: after.map(blob),
            kind,
        }
    }

    #[test]
    fn matches_git_format() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let new = "a\nB\nc\nd\ne\nf\ng\nh\ni\n";
        let d = FileDiff::build("f", old.as_bytes(), new.as_bytes(), None);
        let p = file_patch(&change(ChangeKind::Modified, Some("f"), Some("f")), &d, 1);
        assert_eq!(
            p,
            "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n@@ -8 +8,2 @@\n h\n+i\n"
        );
    }

    #[test]
    fn new_file_and_missing_newline_and_tabs() {
        let d = FileDiff::build("m", b"", b"x:\n\ty", None);
        let p = file_patch(&change(ChangeKind::Added, None, Some("m")), &d, 3);
        assert_eq!(
            p,
            "diff --git a/m b/m\nnew file mode 100644\n--- /dev/null\n+++ b/m\n@@ -0,0 +1,2 @@\n+x:\n+\ty\n\\ No newline at end of file\n"
        );
    }

    #[test]
    fn patch_applies_with_git() {
        let dir = std::env::temp_dir().join(format!("rcc-patch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old = "one\n\ttwo\nthree\nfour\nfive\nsix\nseven\n";
        let new = "one\n\t2\nthree\nfour\nfive\nsix\nseven\neight";
        std::fs::write(dir.join("f.txt"), old).unwrap();
        let d = FileDiff::build("f.txt", old.as_bytes(), new.as_bytes(), None);
        let p = file_patch(
            &change(ChangeKind::Modified, Some("f.txt"), Some("f.txt")),
            &d,
            3,
        );
        std::fs::write(dir.join("p.diff"), p).unwrap();
        let ok = std::process::Command::new("git")
            .args(["apply", "p.diff"])
            .current_dir(&dir)
            .status();
        if let Ok(status) = ok {
            assert!(status.success(), "git apply failed");
            assert_eq!(std::fs::read_to_string(dir.join("f.txt")).unwrap(), new);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
