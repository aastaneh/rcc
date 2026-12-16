//! Plain data types decoupled from the AWS SDK, so the UI and tests never touch SDK types.

use chrono::{DateTime, Utc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrStatus {
    Open,
    Closed,
    Merged,
}

impl PrStatus {
    pub fn label(self) -> &'static str {
        match self {
            PrStatus::Open => "open",
            PrStatus::Closed => "closed",
            PrStatus::Merged => "merged",
        }
    }
}

/// Which PRs to ask CodeCommit for. "Merged" is a closed PR whose merge metadata says merged,
/// so it is listed as closed and filtered client-side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStatus {
    Open,
    Closed,
}

#[derive(Debug, Clone)]
pub struct PullRequest {
    pub id: String,
    pub repo: String,
    pub title: String,
    pub description: String,
    pub author: String,
    pub created: DateTime<Utc>,
    pub last_activity: DateTime<Utc>,
    pub status: PrStatus,
    pub source_ref: String,
    pub dest_ref: String,
    pub source_commit: Option<String>,
    pub dest_commit: Option<String>,
    pub merge_base: Option<String>,
    pub revision_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
}

impl ChangeKind {
    pub fn letter(self) -> &'static str {
        match self {
            ChangeKind::Added => "A",
            ChangeKind::Modified => "M",
            ChangeKind::Deleted => "D",
            ChangeKind::Renamed => "R",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobRef {
    pub id: String,
    pub path: String,
}

#[derive(Debug, Clone)]
pub struct FileChange {
    pub before: Option<BlobRef>,
    pub after: Option<BlobRef>,
    pub kind: ChangeKind,
}

impl FileChange {
    /// The path shown to the user: the new path, or the old one for deletions.
    pub fn path(&self) -> &str {
        self.after
            .as_ref()
            .or(self.before.as_ref())
            .map(|b| b.path.as_str())
            .unwrap_or("?")
    }

    /// Identifies this exact version of the file, so a "viewed" mark resets when it changes.
    pub fn version_key(&self) -> String {
        match (&self.before, &self.after) {
            (_, Some(a)) => a.id.clone(),
            (Some(b), None) => format!("deleted:{}", b.id),
            (None, None) => String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    Before,
    After,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    pub path: String,
    /// 1-based line number in the file version given by `side`.
    pub line: u32,
    pub side: Side,
}

#[derive(Debug, Clone)]
pub struct Comment {
    pub id: String,
    pub author: String,
    pub content: String,
    pub created: DateTime<Utc>,
    pub in_reply_to: Option<String>,
    pub deleted: bool,
    pub reactions: Vec<(String, u32)>,
}

/// One `CommentsForPullRequest` entry as CodeCommit returns it: comments sharing a location
/// and revision.
#[derive(Debug, Clone)]
pub struct CommentGroup {
    pub after_commit: Option<String>,
    pub location: Option<Location>,
    pub comments: Vec<Comment>,
}

/// Where a new comment goes: the PR, its commits, and optionally a file line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentTarget {
    pub pr_id: String,
    pub repo: String,
    pub before_commit: String,
    pub after_commit: String,
    pub location: Option<Location>,
}

#[derive(Debug, Clone)]
pub struct Approval {
    pub user: String,
    pub approved: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Evaluation {
    pub approved: bool,
    pub overridden: bool,
    pub satisfied: Vec<String>,
    pub not_satisfied: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeStrategy {
    FastForward,
    Squash,
    ThreeWay,
}

impl MergeStrategy {
    pub const ALL: [MergeStrategy; 3] = [Self::FastForward, Self::Squash, Self::ThreeWay];

    pub fn label(self) -> &'static str {
        match self {
            Self::FastForward => "fast-forward",
            Self::Squash => "squash",
            Self::ThreeWay => "three-way",
        }
    }
}

/// Result of a pre-merge check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeCheck {
    pub mergeable: bool,
    pub conflicts: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CommitInfo {
    pub id: String,
    /// Full message; the first line is the summary.
    pub message: String,
    pub author: String,
    pub date: DateTime<Utc>,
    pub parents: Vec<String>,
}

impl CommitInfo {
    pub fn short_id(&self) -> &str {
        &self.id[..self.id.len().min(7)]
    }
    pub fn summary(&self) -> &str {
        self.message.lines().next().unwrap_or("")
    }
}

#[derive(Debug, Clone)]
pub struct ActivityEvent {
    pub date: DateTime<Utc>,
    pub actor: String,
    pub description: String,
}

/// Turns an IAM/STS ARN into a readable name: the last path segment.
/// `arn:aws:sts::1:assumed-role/Dev/alice` → `alice`, `arn:aws:iam::1:user/bob` → `bob`.
pub fn author_name(arn: &str) -> String {
    arn.rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(arn)
        .to_string()
}

pub fn short_ref(r: &str) -> String {
    r.strip_prefix("refs/heads/").unwrap_or(r).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn author_names() {
        assert_eq!(
            author_name("arn:aws:sts::1:assumed-role/Dev/alice"),
            "alice"
        );
        assert_eq!(author_name("arn:aws:iam::1:user/bob"), "bob");
        assert_eq!(author_name("plain"), "plain");
    }

    #[test]
    fn version_key_tracks_blob() {
        let f = FileChange {
            before: Some(BlobRef {
                id: "b1".into(),
                path: "x".into(),
            }),
            after: None,
            kind: ChangeKind::Deleted,
        };
        assert_eq!(f.version_key(), "deleted:b1");
        assert_eq!(f.path(), "x");
    }
}
