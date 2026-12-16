//! Background work. Each loader runs on tokio and reports back to the UI loop as a `Msg`,
//! so the interface never blocks on the network.

use crate::api::Api;
use crate::compose::WriteOp;
use crate::diff::FileDiff;
use crate::highlight::Highlighter;
use crate::model::*;
use anyhow::Result;
use futures::StreamExt;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;

/// How many CodeCommit requests one loader runs at once.
const CONCURRENCY: usize = 8;

pub type ScreenId = u64;

/// Which diff a file list belongs to: None for the whole PR, or a single commit id.
pub type Scope = Option<String>;

/// Most commits listed for one PR (they're fetched one at a time).
const MAX_COMMITS: usize = 100;

/// What to reload after a successful write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reload {
    Comments,
    Approvals,
    Everything,
}

pub enum Msg {
    Repos {
        screen: ScreenId,
        result: Result<Vec<String>>,
    },
    PrPage {
        screen: ScreenId,
        generation: u64,
        result: Result<(Vec<PullRequest>, Option<String>)>,
    },
    Pr {
        pr_id: String,
        generation: u64,
        result: Result<PullRequest>,
    },
    Files {
        pr_id: String,
        generation: u64,
        scope: Scope,
        result: Result<Vec<FileChange>>,
    },
    FileDiff {
        pr_id: String,
        generation: u64,
        scope: Scope,
        index: usize,
        result: Result<FileDiff, String>,
    },
    Commits {
        pr_id: String,
        generation: u64,
        result: Result<Vec<CommitInfo>>,
    },
    /// `for_merge` is set when the user asked to merge; otherwise it's the overview's check.
    MergeCheck {
        pr_id: String,
        generation: u64,
        strategy: MergeStrategy,
        for_merge: bool,
        result: Result<MergeCheck>,
    },
    Activity {
        pr_id: String,
        generation: u64,
        result: Result<Vec<ActivityEvent>>,
    },
    Comments {
        pr_id: String,
        generation: u64,
        result: Result<Vec<CommentGroup>>,
    },
    /// A write finished; Ok carries the message to show and what to reload.
    Written {
        pr_id: String,
        generation: u64,
        result: Result<(&'static str, Reload)>,
    },
    Approvals {
        pr_id: String,
        generation: u64,
        result: Result<(Vec<Approval>, Evaluation)>,
    },
}

#[derive(Clone)]
pub struct Spawner {
    pub api: Arc<dyn Api>,
    pub tx: UnboundedSender<Msg>,
    pub highlighter: Arc<Option<Highlighter>>,
}

/// Which PRs the user wants, after client-side status filtering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusFilter {
    Open,
    Closed,
    Merged,
}

impl StatusFilter {
    pub fn label(self) -> &'static str {
        match self {
            StatusFilter::Open => "open",
            StatusFilter::Closed => "closed",
            StatusFilter::Merged => "merged",
        }
    }
    fn list_status(self) -> ListStatus {
        match self {
            StatusFilter::Open => ListStatus::Open,
            _ => ListStatus::Closed,
        }
    }
    fn wants(self, s: PrStatus) -> bool {
        matches!(
            (self, s),
            (StatusFilter::Open, PrStatus::Open)
                | (StatusFilter::Closed, PrStatus::Closed)
                | (StatusFilter::Merged, PrStatus::Merged)
        )
    }
}

impl Spawner {
    pub fn load_repos(&self, screen: ScreenId) {
        let (api, tx) = (self.api.clone(), self.tx.clone());
        tokio::spawn(async move {
            let result = api.list_repositories().await;
            let _ = tx.send(Msg::Repos { screen, result });
        });
    }

    pub fn load_pr_page(
        &self,
        screen: ScreenId,
        generation: u64,
        repo: String,
        filter: StatusFilter,
        token: Option<String>,
    ) {
        let (api, tx) = (self.api.clone(), self.tx.clone());
        tokio::spawn(async move {
            let result = async {
                let (ids, next) = api
                    .list_pull_requests(&repo, filter.list_status(), token)
                    .await?;
                let prs: Vec<Result<PullRequest>> = futures::stream::iter(ids)
                    .map(|id| {
                        let api = api.clone();
                        async move { api.get_pull_request(&id).await }
                    })
                    .buffered(CONCURRENCY)
                    .collect()
                    .await;
                let prs: Vec<PullRequest> = prs
                    .into_iter()
                    .collect::<Result<Vec<_>>>()?
                    .into_iter()
                    .filter(|p| filter.wants(p.status))
                    .collect();
                Ok((prs, next))
            }
            .await;
            let _ = tx.send(Msg::PrPage {
                screen,
                generation,
                result,
            });
        });
    }

    /// Runs a write, then reports back so the app can reload comments.
    pub fn write(&self, op: WriteOp, pr_id: String, generation: u64) {
        let (api, tx) = (self.api.clone(), self.tx.clone());
        tokio::spawn(async move {
            let done = (op.done_message(), op.reload());
            let result = match op {
                WriteOp::Post(target, text) => api.post_comment(&target, &text).await,
                WriteOp::Reply(id, text) => api.post_reply(&id, &text).await,
                WriteOp::Update(id, text) => api.update_comment(&id, &text).await,
                WriteOp::Delete(id) => api.delete_comment(&id).await,
                WriteOp::React(id, code) => api.put_reaction(&id, &code).await,
                WriteOp::Approve {
                    pr_id,
                    revision,
                    approve,
                } => api.update_approval(&pr_id, &revision, approve).await,
                WriteOp::Merge {
                    pr_id,
                    repo,
                    source_commit,
                    strategy,
                    message,
                } => {
                    api.merge(&pr_id, &repo, &source_commit, strategy, message.as_deref())
                        .await
                }
                WriteOp::Close { pr_id } => api.close(&pr_id).await,
            }
            .map(|_| done);
            let _ = tx.send(Msg::Written {
                pr_id,
                generation,
                result,
            });
        });
    }

    pub fn load_comments(&self, repo: String, pr_id: String, generation: u64) {
        let (api, tx) = (self.api.clone(), self.tx.clone());
        tokio::spawn(async move {
            let result = api.get_comments(&repo, &pr_id).await;
            let _ = tx.send(Msg::Comments {
                pr_id,
                generation,
                result,
            });
        });
    }

    pub fn load_approvals(&self, pr: &PullRequest, generation: u64) {
        let (this, pr) = (self.clone(), pr.clone());
        tokio::spawn(async move { this.approvals(pr, generation).await });
    }

    async fn approvals(&self, pr: PullRequest, generation: u64) {
        let Some(rev) = pr.revision_id.clone() else {
            return;
        };
        let result = async {
            let (a, e) = tokio::join!(
                self.api.get_approvals(&pr.id, &rev),
                self.api.evaluate_rules(&pr.id, &rev)
            );
            Ok((a?, e?))
        }
        .await;
        let _ = self.tx.send(Msg::Approvals {
            pr_id: pr.id,
            generation,
            result,
        });
    }

    /// Checks whether the PR merges cleanly into its destination branch.
    pub fn check_merge(
        &self,
        pr: &PullRequest,
        strategy: MergeStrategy,
        generation: u64,
        for_merge: bool,
    ) {
        let (api, tx, pr) = (self.api.clone(), self.tx.clone(), pr.clone());
        tokio::spawn(async move {
            let result = match &pr.source_commit {
                Some(src) => api.merge_check(&pr.repo, src, &pr.dest_ref, strategy).await,
                None => Err(anyhow::anyhow!("this PR has no source commit")),
            };
            let _ = tx.send(Msg::MergeCheck {
                pr_id: pr.id,
                generation,
                strategy,
                for_merge,
                result,
            });
        });
    }

    pub fn load_activity(&self, pr_id: String, generation: u64) {
        let (api, tx) = (self.api.clone(), self.tx.clone());
        tokio::spawn(async move {
            let result = api.get_events(&pr_id).await;
            let _ = tx.send(Msg::Activity {
                pr_id,
                generation,
                result,
            });
        });
    }

    /// Loads the diff of one commit against its first parent.
    pub fn load_commit(&self, pr: &PullRequest, commit: &CommitInfo, generation: u64) {
        let (this, pr, commit) = (self.clone(), pr.clone(), commit.clone());
        tokio::spawn(async move {
            let before = commit.parents.first().cloned();
            this.load_files(
                &pr,
                Some(commit.id.clone()),
                before,
                commit.id.clone(),
                generation,
            )
            .await;
        });
    }

    /// The PR's commits, oldest first: first parents from the source tip to the merge base.
    async fn commits(&self, pr: PullRequest, generation: u64) {
        let result = async {
            let mut out = Vec::new();
            let mut next = pr.source_commit.clone();
            while let Some(id) = next {
                if Some(&id) == pr.merge_base.as_ref() || out.len() >= MAX_COMMITS {
                    break;
                }
                let c = self.api.get_commit(&pr.repo, &id).await?;
                next = c.parents.first().cloned();
                out.push(c);
            }
            out.reverse();
            Ok(out)
        }
        .await;
        let _ = self.tx.send(Msg::Commits {
            pr_id: pr.id,
            generation,
            result,
        });
    }

    /// Loads everything about one PR. Results arrive piece by piece: the PR, then
    /// comments, approvals and the file list in parallel, then each file's diff.
    pub fn load_pr(&self, pr_id: String, generation: u64) {
        let this = self.clone();
        tokio::spawn(async move {
            let api = this.api.clone();
            let result = api.get_pull_request(&pr_id).await;
            let pr = match result {
                Ok(pr) => {
                    let _ = this.tx.send(Msg::Pr {
                        pr_id: pr_id.clone(),
                        generation,
                        result: Ok(pr.clone()),
                    });
                    pr
                }
                Err(e) => {
                    let _ = this.tx.send(Msg::Pr {
                        pr_id,
                        generation,
                        result: Err(e),
                    });
                    return;
                }
            };
            let comments = {
                let (api, tx, pr) = (api.clone(), this.tx.clone(), pr.clone());
                async move {
                    let result = api.get_comments(&pr.repo, &pr.id).await;
                    let _ = tx.send(Msg::Comments {
                        pr_id: pr.id,
                        generation,
                        result,
                    });
                }
            };
            if pr.status == PrStatus::Open {
                this.check_merge(&pr, MergeStrategy::ThreeWay, generation, false);
            }
            let before = pr.merge_base.clone().or(pr.dest_commit.clone());
            let files = async {
                match pr.source_commit.clone() {
                    Some(after) => this.load_files(&pr, None, before, after, generation).await,
                    None => {
                        let _ = this.tx.send(Msg::Files {
                            pr_id: pr.id.clone(),
                            generation,
                            scope: None,
                            result: Ok(vec![]),
                        });
                    }
                }
            };
            tokio::join!(
                comments,
                this.approvals(pr.clone(), generation),
                this.commits(pr.clone(), generation),
                files
            );
        });
    }

    /// Loads a file list and then every file's diff, for the whole PR or one commit.
    async fn load_files(
        &self,
        pr: &PullRequest,
        scope: Scope,
        before: Option<String>,
        after: String,
        generation: u64,
    ) {
        let pr_id = pr.id.clone();
        let files = match self
            .api
            .get_differences(&pr.repo, before.as_deref(), &after)
            .await
        {
            Ok(f) => f,
            Err(e) => {
                let _ = self.tx.send(Msg::Files {
                    pr_id,
                    generation,
                    scope,
                    result: Err(e),
                });
                return;
            }
        };
        let _ = self.tx.send(Msg::Files {
            pr_id: pr_id.clone(),
            generation,
            scope: scope.clone(),
            result: Ok(files.clone()),
        });

        futures::stream::iter(files.into_iter().enumerate())
            .for_each_concurrent(CONCURRENCY, |(index, file)| {
                let (api, tx, hl, repo, pr_id, scope) = (
                    self.api.clone(),
                    self.tx.clone(),
                    self.highlighter.clone(),
                    pr.repo.clone(),
                    pr_id.clone(),
                    scope.clone(),
                );
                async move {
                    let fetch = |b: Option<BlobRef>| {
                        let (api, repo) = (api.clone(), repo.clone());
                        async move {
                            match b {
                                Some(b) => api.get_blob(&repo, &b.id).await,
                                None => Ok(Vec::new()),
                            }
                        }
                    };
                    let (old, new) =
                        tokio::join!(fetch(file.before.clone()), fetch(file.after.clone()));
                    let result = match (old, new) {
                        (Ok(old), Ok(new)) => {
                            let path = file.path().to_string();
                            tokio::task::spawn_blocking(move || {
                                FileDiff::build(&path, &old, &new, hl.as_ref().as_ref())
                            })
                            .await
                            .map_err(|e| e.to_string())
                        }
                        (Err(e), _) | (_, Err(e)) => Err(format!("{e:#}")),
                    };
                    let _ = tx.send(Msg::FileDiff {
                        pr_id,
                        generation,
                        scope,
                        index,
                        result,
                    });
                }
            })
            .await;
    }
}
