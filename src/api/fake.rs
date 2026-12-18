//! In-memory CodeCommit for tests and the demo. Write calls are recorded and applied to
//! the data.

use super::Api;
use crate::model::*;
use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use chrono::Utc;
use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    Post(CommentTarget, String),
    Reply(String, String),
    Update(String, String),
    Delete(String),
    React(String, String),
    Approve(bool),
    Merge(MergeStrategy, Option<String>),
    Close,
}

#[derive(Default)]
pub struct FakeApi {
    pub repos: Vec<String>,
    pub prs: Vec<PullRequest>,
    pub files: Vec<FileChange>,
    pub blobs: HashMap<String, Vec<u8>>,
    pub comments: Mutex<Vec<CommentGroup>>,
    pub calls: Mutex<Vec<Call>>,
    /// When set, write calls fail with this message.
    pub fail_writes: Mutex<Option<String>>,
    /// Per-commit file lists, by the "after" commit; other diffs return `files`.
    pub commit_files: HashMap<String, Vec<FileChange>>,
    pub commits: Vec<CommitInfo>,
    pub events: Vec<ActivityEvent>,
    /// What merge checks report; None means mergeable.
    pub merge_check: Mutex<Option<MergeCheck>>,
    /// Status every PR takes after a merge or close.
    pub status_override: Mutex<Option<PrStatus>>,
    /// Approvals and rule results to report; None gives the test defaults.
    pub approvals: Option<Vec<Approval>>,
    pub evaluation: Option<Evaluation>,
}

impl FakeApi {
    fn record(&self, call: Call) -> Result<()> {
        if let Some(e) = self.fail_writes.lock().unwrap().clone() {
            bail!(e);
        }
        self.calls.lock().unwrap().push(call);
        Ok(())
    }

    fn new_comment(&self, content: &str, in_reply_to: Option<&str>) -> Comment {
        let n = self.calls.lock().unwrap().len();
        Comment {
            id: format!("new{n}"),
            author: "me".into(),
            content: content.into(),
            created: Utc::now(),
            in_reply_to: in_reply_to.map(String::from),
            deleted: false,
            reactions: vec![],
        }
    }

    fn with_comment(&self, id: &str, f: impl FnOnce(&mut Comment)) -> Result<()> {
        let mut groups = self.comments.lock().unwrap();
        let c = groups
            .iter_mut()
            .flat_map(|g| g.comments.iter_mut())
            .find(|c| c.id == id)
            .ok_or_else(|| anyhow!("no comment {id}"))?;
        f(c);
        Ok(())
    }
}

#[async_trait]
impl Api for FakeApi {
    async fn list_repositories(&self) -> Result<Vec<String>> {
        Ok(self.repos.clone())
    }
    async fn list_pull_requests(
        &self,
        repo: &str,
        status: ListStatus,
        _token: Option<String>,
    ) -> Result<(Vec<String>, Option<String>)> {
        let ids = self
            .prs
            .iter()
            .filter(|p| p.repo == repo)
            .filter(|p| (p.status == PrStatus::Open) == (status == ListStatus::Open))
            .map(|p| p.id.clone())
            .collect();
        Ok((ids, None))
    }
    async fn get_pull_request(&self, id: &str) -> Result<PullRequest> {
        let mut pr = self
            .prs
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .ok_or_else(|| anyhow!("no PR {id}"))?;
        if let Some(s) = *self.status_override.lock().unwrap() {
            pr.status = s;
        }
        Ok(pr)
    }
    async fn get_differences(
        &self,
        _: &str,
        _: Option<&str>,
        after: &str,
    ) -> Result<Vec<FileChange>> {
        Ok(self
            .commit_files
            .get(after)
            .cloned()
            .unwrap_or_else(|| self.files.clone()))
    }
    async fn get_blob(&self, _: &str, blob_id: &str) -> Result<Vec<u8>> {
        self.blobs
            .get(blob_id)
            .cloned()
            .ok_or_else(|| anyhow!("no blob {blob_id}"))
    }
    async fn get_comments(&self, _: &str, _: &str) -> Result<Vec<CommentGroup>> {
        Ok(self.comments.lock().unwrap().clone())
    }
    async fn get_approvals(&self, _: &str, _: &str) -> Result<Vec<Approval>> {
        if let Some(a) = &self.approvals {
            return Ok(a.clone());
        }
        Ok(vec![Approval {
            user: "carol".into(),
            approved: true,
        }])
    }
    async fn evaluate_rules(&self, _: &str, _: &str) -> Result<Evaluation> {
        if let Some(e) = &self.evaluation {
            return Ok(e.clone());
        }
        Ok(Evaluation {
            approved: false,
            overridden: false,
            satisfied: vec![],
            not_satisfied: vec!["2-reviewers".into()],
        })
    }

    async fn post_comment(&self, target: &CommentTarget, content: &str) -> Result<()> {
        self.record(Call::Post(target.clone(), content.into()))?;
        let c = self.new_comment(content, None);
        self.comments.lock().unwrap().push(CommentGroup {
            after_commit: Some(target.after_commit.clone()),
            location: target.location.clone(),
            comments: vec![c],
        });
        Ok(())
    }
    async fn post_reply(&self, in_reply_to: &str, content: &str) -> Result<()> {
        self.record(Call::Reply(in_reply_to.into(), content.into()))?;
        let c = self.new_comment(content, Some(in_reply_to));
        let mut groups = self.comments.lock().unwrap();
        let g = groups
            .iter_mut()
            .find(|g| g.comments.iter().any(|x| x.id == in_reply_to))
            .ok_or_else(|| anyhow!("no comment {in_reply_to}"))?;
        g.comments.push(c);
        Ok(())
    }
    async fn update_comment(&self, id: &str, content: &str) -> Result<()> {
        self.record(Call::Update(id.into(), content.into()))?;
        self.with_comment(id, |c| c.content = content.into())
    }
    async fn delete_comment(&self, id: &str) -> Result<()> {
        self.record(Call::Delete(id.into()))?;
        self.with_comment(id, |c| {
            c.deleted = true;
            c.content.clear();
        })
    }
    async fn put_reaction(&self, id: &str, reaction: &str) -> Result<()> {
        self.record(Call::React(id.into(), reaction.into()))?;
        self.with_comment(id, |c| c.reactions = vec![(reaction.into(), 1)])
    }
    async fn update_approval(&self, _: &str, _: &str, approve: bool) -> Result<()> {
        self.record(Call::Approve(approve))
    }
    async fn merge_check(&self, _: &str, _: &str, _: &str, _: MergeStrategy) -> Result<MergeCheck> {
        Ok(self
            .merge_check
            .lock()
            .unwrap()
            .clone()
            .unwrap_or(MergeCheck {
                mergeable: true,
                conflicts: vec![],
            }))
    }
    async fn merge(
        &self,
        _: &str,
        _: &str,
        _: &str,
        strategy: MergeStrategy,
        message: Option<&str>,
    ) -> Result<()> {
        self.record(Call::Merge(strategy, message.map(String::from)))?;
        *self.status_override.lock().unwrap() = Some(PrStatus::Merged);
        Ok(())
    }
    async fn close(&self, _: &str) -> Result<()> {
        self.record(Call::Close)?;
        *self.status_override.lock().unwrap() = Some(PrStatus::Closed);
        Ok(())
    }
    async fn get_commit(&self, _: &str, id: &str) -> Result<CommitInfo> {
        self.commits
            .iter()
            .find(|c| c.id == id)
            .cloned()
            .ok_or_else(|| anyhow!("no commit {id}"))
    }
    async fn get_events(&self, _: &str) -> Result<Vec<ActivityEvent>> {
        Ok(self.events.clone())
    }
}
