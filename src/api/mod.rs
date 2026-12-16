//! The CodeCommit operations rcc needs, behind a trait so tests can use an in-memory fake.

mod aws;
#[cfg(test)]
pub mod fake;

pub use aws::AwsApi;

use crate::model::*;
use anyhow::Result;
use async_trait::async_trait;

#[async_trait]
pub trait Api: Send + Sync {
    async fn list_repositories(&self) -> Result<Vec<String>>;
    /// One page of PR ids plus the token for the next page.
    async fn list_pull_requests(
        &self,
        repo: &str,
        status: ListStatus,
        token: Option<String>,
    ) -> Result<(Vec<String>, Option<String>)>;
    async fn get_pull_request(&self, id: &str) -> Result<PullRequest>;
    /// Files changed between two commits. With no `before`, everything in `after` is new.
    async fn get_differences(
        &self,
        repo: &str,
        before: Option<&str>,
        after: &str,
    ) -> Result<Vec<FileChange>>;
    async fn get_blob(&self, repo: &str, blob_id: &str) -> Result<Vec<u8>>;
    /// Every comment on the PR, across all revisions.
    async fn get_comments(&self, repo: &str, pr_id: &str) -> Result<Vec<CommentGroup>>;
    async fn get_approvals(&self, pr_id: &str, revision: &str) -> Result<Vec<Approval>>;
    async fn evaluate_rules(&self, pr_id: &str, revision: &str) -> Result<Evaluation>;

    /// A new comment on the PR; inline when `location` is given.
    async fn post_comment(&self, target: &CommentTarget, content: &str) -> Result<()>;
    async fn post_reply(&self, in_reply_to: &str, content: &str) -> Result<()>;
    async fn update_comment(&self, comment_id: &str, content: &str) -> Result<()>;
    async fn delete_comment(&self, comment_id: &str) -> Result<()>;
    /// Sets the caller's reaction (a short code like `:thumbsup:`).
    async fn put_reaction(&self, comment_id: &str, reaction: &str) -> Result<()>;

    async fn update_approval(&self, pr_id: &str, revision: &str, approve: bool) -> Result<()>;
    /// Whether `source` merges cleanly into `dest` (a branch name or commit).
    async fn merge_check(
        &self,
        repo: &str,
        source: &str,
        dest: &str,
        strategy: MergeStrategy,
    ) -> Result<MergeCheck>;
    async fn merge(
        &self,
        pr_id: &str,
        repo: &str,
        source_commit: &str,
        strategy: MergeStrategy,
        message: Option<&str>,
    ) -> Result<()>;
    async fn close(&self, pr_id: &str) -> Result<()>;
    async fn get_commit(&self, repo: &str, id: &str) -> Result<CommitInfo>;
    async fn get_events(&self, pr_id: &str) -> Result<Vec<ActivityEvent>>;
}
