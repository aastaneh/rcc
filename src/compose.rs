//! Writing to a PR: what a comment edit is for, the context shown in the editor, and the
//! one-key choices (delete confirmation, reactions).

use crate::app::PrState;
use crate::diff::{FileDiff, LineKind};
use crate::model::{CommentTarget, Location, MergeStrategy, PrStatus, Side};
use crate::tasks::Reload;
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
    Reply {
        comment_id: String,
    },
    Edit {
        comment_id: String,
    },
    /// The commit message of a squash or three-way merge.
    MergeMessage {
        strategy: MergeStrategy,
    },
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
    Approve {
        pr_id: String,
        revision: String,
        approve: bool,
    },
    Merge {
        pr_id: String,
        repo: String,
        source_commit: String,
        strategy: MergeStrategy,
        message: Option<String>,
    },
    Close {
        pr_id: String,
    },
}

impl WriteOp {
    pub fn from_edit(purpose: Purpose, text: String) -> Self {
        match purpose {
            Purpose::Comment(t) => WriteOp::Post(t, text),
            Purpose::Reply { comment_id } => WriteOp::Reply(comment_id, text),
            Purpose::Edit { comment_id } => WriteOp::Update(comment_id, text),
            Purpose::MergeMessage { .. } => unreachable!("merges are built by compose::merge_op"),
        }
    }

    pub fn done_message(&self) -> &'static str {
        match self {
            WriteOp::Post(..) => "Comment posted.",
            WriteOp::Reply(..) => "Reply posted.",
            WriteOp::Update(..) => "Comment updated.",
            WriteOp::Delete(..) => "Comment deleted.",
            WriteOp::React(..) => "Reaction saved.",
            WriteOp::Approve { approve: true, .. } => "Approved.",
            WriteOp::Approve { approve: false, .. } => "Approval revoked.",
            WriteOp::Merge { .. } => "Merged.",
            WriteOp::Close { .. } => "Pull request closed.",
        }
    }

    pub fn reload(&self) -> Reload {
        match self {
            WriteOp::Approve { .. } => Reload::Approvals,
            WriteOp::Merge { .. } | WriteOp::Close { .. } => Reload::Everything,
            _ => Reload::Comments,
        }
    }
}

/// A question answered with one key.
#[derive(Debug, Clone)]
pub enum Choice {
    Delete { comment_id: String, author: String },
    React { comment_id: String },
    Approve { op: WriteOp, question: String },
    Close { op: WriteOp, question: String },
    MergeStrategy { dest: String },
    FastForward { op: WriteOp, question: String },
}

/// What a key press on a choice leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Write(WriteOp),
    /// Check the merge, then continue with the strategy.
    CheckMerge(MergeStrategy),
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
            Choice::Approve { question, .. }
            | Choice::Close { question, .. }
            | Choice::FastForward { question, .. } => format!("{question} (y/N) "),
            Choice::MergeStrategy { dest } => {
                let opts: Vec<String> = MergeStrategy::ALL
                    .iter()
                    .enumerate()
                    .map(|(i, s)| format!("{} {}", i + 1, s.label()))
                    .collect();
                format!(
                    "Merge into {dest}: {}   (other keys cancel) ",
                    opts.join("  ")
                )
            }
        }
    }

    /// What a key press asks for, if anything.
    pub fn answer(&self, c: char) -> Option<Answer> {
        let yes = matches!(c, 'y' | 'Y');
        let digit = || c.to_digit(10)?.checked_sub(1).map(|i| i as usize);
        match self {
            Choice::Delete { comment_id, .. } => {
                yes.then(|| Answer::Write(WriteOp::Delete(comment_id.clone())))
            }
            Choice::React { comment_id } => {
                let (code, _) = REACTIONS.get(digit()?)?;
                Some(Answer::Write(WriteOp::React(
                    comment_id.clone(),
                    code.to_string(),
                )))
            }
            Choice::Approve { op, .. }
            | Choice::Close { op, .. }
            | Choice::FastForward { op, .. } => yes.then(|| Answer::Write(op.clone())),
            Choice::MergeStrategy { .. } => MergeStrategy::ALL
                .get(digit()?)
                .map(|s| Answer::CheckMerge(*s)),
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

/// The open PR and its source commit, or why it can't be acted on.
fn open_pr(state: &PrState) -> Result<(&crate::model::PullRequest, String), String> {
    let pr = state.pr.as_ref().ok_or("The PR is still loading.")?;
    if pr.status != PrStatus::Open {
        return Err(format!("This PR is {}.", pr.status.label()));
    }
    let src = pr
        .source_commit
        .clone()
        .ok_or("This PR has no source commit.")?;
    Ok((pr, src))
}

pub fn approve(state: &PrState, approve: bool) -> Result<Choice, String> {
    let (pr, _) = open_pr(state)?;
    let revision = pr
        .revision_id
        .clone()
        .ok_or("This PR has no revision to approve.")?;
    let question = if approve {
        format!("Approve PR #{}?", pr.id)
    } else {
        format!("Revoke your approval of PR #{}?", pr.id)
    };
    Ok(Choice::Approve {
        op: WriteOp::Approve {
            pr_id: pr.id.clone(),
            revision,
            approve,
        },
        question,
    })
}

pub fn close(state: &PrState) -> Result<Choice, String> {
    let (pr, _) = open_pr(state)?;
    Ok(Choice::Close {
        op: WriteOp::Close {
            pr_id: pr.id.clone(),
        },
        question: format!("Close PR #{} without merging?", pr.id),
    })
}

pub fn merge(state: &PrState) -> Result<Choice, String> {
    let (pr, _) = open_pr(state)?;
    Ok(Choice::MergeStrategy {
        dest: pr.dest_ref.clone(),
    })
}

pub fn merge_op(
    state: &PrState,
    strategy: MergeStrategy,
    message: Option<String>,
) -> Result<WriteOp, String> {
    let (pr, source_commit) = open_pr(state)?;
    Ok(WriteOp::Merge {
        pr_id: pr.id.clone(),
        repo: pr.repo.clone(),
        source_commit,
        strategy,
        message,
    })
}

/// After a clean merge check: what to do next for this strategy.
pub enum MergeNext {
    Confirm(Choice),
    Edit(EditIntent),
}

pub fn merge_next(
    state: &PrState,
    strategy: MergeStrategy,
    check: &crate::model::MergeCheck,
) -> Result<MergeNext, String> {
    let (pr, _) = open_pr(state)?;
    if !check.mergeable {
        return Err(match (strategy, check.conflicts.len()) {
            (MergeStrategy::FastForward, 0) => format!(
                "Can't fast-forward: {} has moved on. Try squash or three-way.",
                pr.dest_ref
            ),
            (_, 0) => "CodeCommit says this PR can't be merged.".to_string(),
            (_, n) => format!(
                "Conflicts in {n} file{}: {}. Resolve them on the source branch first.",
                if n == 1 { "" } else { "s" },
                check.conflicts.join(", ")
            ),
        });
    }
    if strategy == MergeStrategy::FastForward {
        let op = merge_op(state, strategy, None)?;
        return Ok(MergeNext::Confirm(Choice::FastForward {
            op,
            question: format!("Fast-forward {} to {}?", pr.dest_ref, pr.source_ref),
        }));
    }
    let mut prefill = pr.title.clone();
    if !pr.description.trim().is_empty() {
        prefill.push_str("\n\n");
        prefill.push_str(pr.description.trim());
    }
    Ok(MergeNext::Edit(EditIntent {
        purpose: Purpose::MergeMessage { strategy },
        prefill,
        context: vec![
            format!(
                "{} merge of {} into {}",
                strategy.label(),
                pr_line(state),
                pr.dest_ref
            ),
            "This is the merge commit message. Save to merge; an empty message cancels.".into(),
        ],
    }))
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
        assert_eq!(
            d.answer('y'),
            Some(Answer::Write(WriteOp::Delete("c".into())))
        );
        assert_eq!(d.answer('n'), None);
        let r = Choice::React {
            comment_id: "c".into(),
        };
        assert_eq!(
            r.answer('1'),
            Some(Answer::Write(WriteOp::React(
                "c".into(),
                ":thumbsup:".into()
            )))
        );
        assert_eq!(
            r.answer('8'),
            Some(Answer::Write(WriteOp::React("c".into(), ":eyes:".into())))
        );
        let m = Choice::MergeStrategy {
            dest: "main".into(),
        };
        assert_eq!(
            m.answer('2'),
            Some(Answer::CheckMerge(MergeStrategy::Squash))
        );
        assert_eq!(m.answer('4'), None);
        assert!(m.label().contains("1 fast-forward  2 squash  3 three-way"));
        assert_eq!(r.answer('0'), None);
        assert_eq!(r.answer('9'), None);
        assert!(r.label().contains("1👍"));
    }
}
