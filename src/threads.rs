//! Groups flat CodeCommit comments into reply trees.

use crate::model::{Comment, CommentGroup, Location};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct ThreadItem {
    pub depth: usize,
    pub comment: Comment,
}

#[derive(Debug, Clone)]
pub struct Thread {
    pub location: Option<Location>,
    /// An inline comment made on an older revision; its line numbers may no longer match.
    pub outdated: bool,
    /// Depth-first order: root first, replies under their parents, oldest first.
    pub items: Vec<ThreadItem>,
}

impl Thread {
    pub fn root(&self) -> &Comment {
        &self.items[0].comment
    }
}

/// Threads shorter than this start unfolded.
pub const AUTO_FOLD_AT: usize = 4;

pub fn build(groups: &[CommentGroup], source_commit: Option<&str>) -> Vec<Thread> {
    let mut threads = Vec::new();
    for g in groups {
        let ids: std::collections::HashSet<&str> =
            g.comments.iter().map(|c| c.id.as_str()).collect();
        let mut children: HashMap<&str, Vec<&Comment>> = HashMap::new();
        let mut roots = Vec::new();
        for c in &g.comments {
            match c.in_reply_to.as_deref() {
                Some(p) if ids.contains(p) => children.entry(p).or_default().push(c),
                _ => roots.push(c),
            }
        }
        for list in children.values_mut() {
            list.sort_by_key(|c| c.created);
        }
        roots.sort_by_key(|c| c.created);
        let outdated = g.location.is_some()
            && source_commit.is_some()
            && g.after_commit.as_deref() != source_commit;
        for root in roots {
            let mut items = Vec::new();
            walk(root, 0, &children, &mut items);
            threads.push(Thread {
                location: g.location.clone(),
                outdated,
                items,
            });
        }
    }
    threads.sort_by_key(|t| t.root().created);
    threads
}

fn walk(
    c: &Comment,
    depth: usize,
    children: &HashMap<&str, Vec<&Comment>>,
    out: &mut Vec<ThreadItem>,
) {
    out.push(ThreadItem {
        depth,
        comment: c.clone(),
    });
    for child in children.get(c.id.as_str()).into_iter().flatten() {
        walk(child, depth + 1, children, out);
    }
}

/// Maps CodeCommit reaction short codes to emoji; unknown values are shown as-is.
pub fn reaction_emoji(code: &str) -> &str {
    match code {
        ":thumbsup:" | ":+1:" => "👍",
        ":thumbsdown:" | ":-1:" => "👎",
        ":smile:" | ":laugh:" | ":laughing:" => "😄",
        ":hooray:" | ":tada:" => "🎉",
        ":confused:" => "😕",
        ":heart:" => "❤️",
        ":rocket:" => "🚀",
        ":eyes:" => "👀",
        other => other,
    }
}

pub fn reaction_badges(c: &Comment) -> String {
    c.reactions
        .iter()
        .map(|(k, n)| format!("{}×{n}", reaction_emoji(k)))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Side;
    use chrono::{TimeZone, Utc};

    fn c(id: &str, parent: Option<&str>, t: i64) -> Comment {
        Comment {
            id: id.into(),
            author: "a".into(),
            content: id.into(),
            created: Utc.timestamp_opt(t, 0).unwrap(),
            in_reply_to: parent.map(String::from),
            deleted: false,
            reactions: vec![],
        }
    }

    #[test]
    fn builds_nested_threads() {
        let g = CommentGroup {
            after_commit: Some("s1".into()),
            location: Some(Location {
                path: "f".into(),
                line: 3,
                side: Side::After,
            }),
            comments: vec![
                c("r2", Some("r1"), 3),
                c("r1", Some("root"), 2),
                c("root", None, 1),
                c("other", None, 5),
            ],
        };
        let t = build(std::slice::from_ref(&g), Some("s1"));
        assert_eq!(t.len(), 2);
        let order: Vec<_> = t[0]
            .items
            .iter()
            .map(|i| (i.comment.id.as_str(), i.depth))
            .collect();
        assert_eq!(order, vec![("root", 0), ("r1", 1), ("r2", 2)]);
        assert!(!t[0].outdated);
        assert!(build(&[g], Some("s2"))[0].outdated);
    }
}
