//! Writing to a PR: what a comment edit is for, the context shown in the editor, and the
//! one-key choices (delete confirmation, reactions).

use crate::app::PrState;
use crate::diff::{FileDiff, LineKind};
use crate::model::{CommentTarget, Location, Side};
use crate::threads::{Thread, ThreadItem};
use crate::ui;

/// The reactions offered by `+`, as CodeCommit short codes with their emoji.
pub const REACTIONS: [(&str, &str); 8] = [
    (":thumbsup:", "👍"),
    (":thumbsdown:", "👎"),
    (":laugh:", "😄"),
    (":hooray:", "🎉"),
    (":confused:", "😕"),
    (":heart:", "❤️"),
    (":rocket:", "🚀"),
    (":eyes:", "👀"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purpose {
    Comment(CommentTarget),
    Reply { comment_id: String },
    Edit { comment_id: String },
}

/// A request to open the editor, made by a screen.
#[derive(Debug, Clone)]
pub struct EditIntent {
    pub purpose: Purpose,
    /// Text the editor starts with (the existing comment, when editing).
    pub prefill: String,
    /// Shown below the scissors line.
    pub context: Vec<String>,
}

/// A write to CodeCommit, run in the background.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOp {
    Post(CommentTarget, String),
    Reply(String, String),
    Update(String, String),
    Delete(String),
    React(String, String),
}

impl WriteOp {
    pub fn from_edit(purpose: Purpose, text: String) -> Self {
        match purpose {
            Purpose::Comment(t) => WriteOp::Post(t, text),
            Purpose::Reply { comment_id } => WriteOp::Reply(comment_id, text),
            Purpose::Edit { comment_id } => WriteOp::Update(comment_id, text),
        }
    }

    pub fn done_message(&self) -> &'static str {
        match self {
            WriteOp::Post(..) => "Comment posted.",
            WriteOp::Reply(..) => "Reply posted.",
            WriteOp::Update(..) => "Comment updated.",
            WriteOp::Delete(..) => "Comment deleted.",
            WriteOp::React(..) => "Reaction saved.",
        }
    }
}

/// A question answered with one key.
#[derive(Debug, Clone)]
pub enum Choice {
    Delete { comment_id: String, author: String },
    React { comment_id: String },
}

impl Choice {
    pub fn label(&self) -> String {
        match self {
            Choice::Delete { author, .. } => format!("Delete this comment by {author}? (y/N) "),
            Choice::React { .. } => {
                let opts: Vec<String> = REACTIONS
                    .iter()
                    .enumerate()
                    .map(|(i, (_, e))| format!("{}{e}", i + 1))
                    .collect();
                format!("React: {}   (other keys cancel) ", opts.join("  "))
            }
        }
    }

    /// The write a key press asks for, if any.
    pub fn answer(&self, c: char) -> Option<WriteOp> {
        match self {
            Choice::Delete { comment_id, .. } => {
                matches!(c, 'y' | 'Y').then(|| WriteOp::Delete(comment_id.clone()))
            }
            Choice::React { comment_id } => {
                let i = c.to_digit(10)? as usize;
                let (code, _) = REACTIONS.get(i.checked_sub(1)?)?;
                Some(WriteOp::React(comment_id.clone(), code.to_string()))
            }
        }
    }
}

fn pr_line(state: &PrState) -> String {
    match &state.pr {
        Some(p) => format!(
            "PR #{} \"{}\" ({} → {})",
            p.id, p.title, p.source_ref, p.dest_ref
        ),
        None => format!("PR #{}", state.pr_id),
    }
}

/// Where a new comment goes. Errors if the PR's commits aren't known.
pub fn target(state: &PrState, location: Option<Location>) -> Result<CommentTarget, String> {
    let pr = state.pr.as_ref().ok_or("The PR is still loading.")?;
    let (Some(before), Some(after)) = (pr.dest_commit.clone(), pr.source_commit.clone()) else {
        return Err("This PR has no commits to comment on.".into());
    };
    Ok(CommentTarget {
        pr_id: pr.id.clone(),
        repo: pr.repo.clone(),
        before_commit: before,
        after_commit: after,
        location,
    })
}

pub fn general_comment(state: &PrState) -> Result<EditIntent, String> {
    Ok(EditIntent {
        purpose: Purpose::Comment(target(state, None)?),
        prefill: String::new(),
        context: vec![format!("Commenting on {}", pr_line(state))],
    })
}

/// An inline comment on diff line `idx` of file `file`.
pub fn inline_comment(state: &PrState, file: usize, idx: usize) -> Result<EditIntent, String> {
    let entry = state
        .files
        .as_ref()
        .and_then(|f| f.get(file))
        .ok_or("No such file.")?;
    let diff = match &entry.diff {
        Some(Ok(d)) => d,
        _ => return Err("This file hasn't loaded.".into()),
    };
    let line = diff.lines.get(idx).ok_or("No such line.")?;
    let location = match (line.kind, line.old, line.new) {
        (LineKind::Delete, Some(o), _) => Location {
            path: entry
                .change
                .before
                .as_ref()
                .ok_or("No old version.")?
                .path
                .clone(),
            line: o as u32 + 1,
            side: Side::Before,
        },
        (_, _, Some(n)) => Location {
            path: entry
                .change
                .after
                .as_ref()
                .ok_or("No new version.")?
                .path
                .clone(),
            line: n as u32 + 1,
            side: Side::After,
        },
        _ => return Err("Can't comment on this line.".into()),
    };
    let side = match location.side {
        Side::Before => "old",
        Side::After => "new",
    };
    let mut context = vec![
        format!(
            "Commenting on {} line {} ({side} version)",
            location.path, location.line
        ),
        format!("in {}", pr_line(state)),
        String::new(),
    ];
    context.extend(snippet(diff, idx));
    Ok(EditIntent {
        purpose: Purpose::Comment(target(state, Some(location))?),
        prefill: String::new(),
        context,
    })
}

/// A few diff lines around `idx`, the target marked with `>`.
fn snippet(diff: &FileDiff, idx: usize) -> Vec<String> {
    let start = idx.saturating_sub(3);
    let end = (idx + 4).min(diff.lines.len());
    (start..end)
        .map(|i| {
            let l = &diff.lines[i];
            let num = |n: Option<usize>| {
                n.map(|n| format!("{:>4}", n + 1))
                    .unwrap_or_else(|| "    ".into())
            };
            let sign = match l.kind {
                LineKind::Add => '+',
                LineKind::Delete => '-',
                LineKind::Context => ' ',
            };
            let mark = if i == idx { '>' } else { ' ' };
            format!(
                "{mark} {} {} {sign} {}",
                num(l.old),
                num(l.new),
                diff.text(l)
            )
        })
        .collect()
}

fn quote(item: &ThreadItem) -> Vec<String> {
    let c = &item.comment;
    let mut out = vec![format!("{} wrote ({}):", c.author, ui::ago(c.created))];
    if c.deleted {
        out.push("    (deleted)".into());
    } else {
        out.extend(c.content.lines().map(|l| format!("    {l}")));
    }
    out
}

pub fn reply(state: &PrState, thread: &Thread, item: usize) -> EditIntent {
    let target = &thread.items[item].comment;
    let mut context = vec![format!(
        "Replying to {} in {}",
        target.author,
        pr_line(state)
    )];
    if let Some(loc) = &thread.location {
        context.push(format!("on {} line {}", loc.path, loc.line));
    }
    for it in &thread.items {
        context.push(String::new());
        context.extend(quote(it));
    }
    EditIntent {
        purpose: Purpose::Reply {
            comment_id: target.id.clone(),
        },
        prefill: String::new(),
        context,
    }
}

pub fn edit(state: &PrState, item: &ThreadItem) -> Result<EditIntent, String> {
    if item.comment.deleted {
        return Err("That comment was deleted.".into());
    }
    Ok(EditIntent {
        purpose: Purpose::Edit {
            comment_id: item.comment.id.clone(),
        },
        prefill: item.comment.content.clone(),
        context: vec![
            format!(
                "Editing a comment by {} in {}",
                item.comment.author,
                pr_line(state)
            ),
            "CodeCommit only lets you edit your own comments.".into(),
        ],
    })
}

pub fn delete(item: &ThreadItem) -> Result<Choice, String> {
    if item.comment.deleted {
        return Err("That comment is already deleted.".into());
    }
    Ok(Choice::Delete {
        comment_id: item.comment.id.clone(),
        author: item.comment.author.clone(),
    })
}

pub fn react(item: &ThreadItem) -> Choice {
    Choice::React {
        comment_id: item.comment.id.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices() {
        let d = Choice::Delete {
            comment_id: "c".into(),
            author: "bob".into(),
        };
        assert_eq!(d.answer('y'), Some(WriteOp::Delete("c".into())));
        assert_eq!(d.answer('n'), None);
        let r = Choice::React {
            comment_id: "c".into(),
        };
        assert_eq!(
            r.answer('1'),
            Some(WriteOp::React("c".into(), ":thumbsup:".into()))
        );
        assert_eq!(
            r.answer('8'),
            Some(WriteOp::React("c".into(), ":eyes:".into()))
        );
        assert_eq!(r.answer('0'), None);
        assert_eq!(r.answer('9'), None);
        assert!(r.label().contains("1👍"));
    }
}
