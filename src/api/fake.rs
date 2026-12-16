//! In-memory CodeCommit for tests.

use super::Api;
use crate::model::*;
use anyhow::{Result, anyhow};
use async_trait::async_trait;
use std::collections::HashMap;

#[derive(Default)]
pub struct FakeApi {
    pub repos: Vec<String>,
    pub prs: Vec<PullRequest>,
    pub files: Vec<FileChange>,
    pub blobs: HashMap<String, Vec<u8>>,
    pub comments: Vec<CommentGroup>,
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
        self.prs
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .ok_or_else(|| anyhow!("no PR {id}"))
    }
    async fn get_differences(&self, _: &str, _: &str, _: &str) -> Result<Vec<FileChange>> {
        Ok(self.files.clone())
    }
    async fn get_blob(&self, _: &str, blob_id: &str) -> Result<Vec<u8>> {
        self.blobs
            .get(blob_id)
            .cloned()
            .ok_or_else(|| anyhow!("no blob {blob_id}"))
    }
    async fn get_comments(&self, _: &str, _: &str) -> Result<Vec<CommentGroup>> {
        Ok(self.comments.clone())
    }
    async fn get_approvals(&self, _: &str, _: &str) -> Result<Vec<Approval>> {
        Ok(vec![Approval {
            user: "carol".into(),
            approved: true,
        }])
    }
    async fn evaluate_rules(&self, _: &str, _: &str) -> Result<Evaluation> {
        Ok(Evaluation {
            approved: false,
            overridden: false,
            satisfied: vec![],
            not_satisfied: vec!["2-reviewers".into()],
        })
    }
}
