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
        result: Result<Vec<FileChange>>,
    },
    FileDiff {
        pr_id: String,
        generation: u64,
        index: usize,
        result: Result<FileDiff, String>,
    },
    Comments {
        pr_id: String,
        generation: u64,
        result: Result<Vec<CommentGroup>>,
    },
    /// A write finished; Ok carries the message to show.
    Written {
        pr_id: String,
        generation: u64,
        result: Result<&'static str>,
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
            let done = op.done_message();
            let result = match op {
                WriteOp::Post(target, text) => api.post_comment(&target, &text).await,
                WriteOp::Reply(id, text) => api.post_reply(&id, &text).await,
                WriteOp::Update(id, text) => api.update_comment(&id, &text).await,
                WriteOp::Delete(id) => api.delete_comment(&id).await,
                WriteOp::React(id, code) => api.put_reaction(&id, &code).await,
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
            let approvals = {
                let (api, tx, pr) = (api.clone(), this.tx.clone(), pr.clone());
                async move {
                    let Some(rev) = pr.revision_id.clone() else {
                        return;
                    };
                    let result = async {
                        let (a, e) = tokio::join!(
                            api.get_approvals(&pr.id, &rev),
                            api.evaluate_rules(&pr.id, &rev)
                        );
                        Ok((a?, e?))
                    }
                    .await;
                    let _ = tx.send(Msg::Approvals {
                        pr_id: pr.id,
                        generation,
                        result,
                    });
                }
            };
            tokio::join!(comments, approvals, this.load_files(pr, generation));
        });
    }

    async fn load_files(&self, pr: PullRequest, generation: u64) {
        let pr_id = pr.id.clone();
        let (Some(after), Some(before)) = (
            pr.source_commit.clone(),
            pr.merge_base.clone().or(pr.dest_commit.clone()),
        ) else {
            let _ = self.tx.send(Msg::Files {
                pr_id,
                generation,
                result: Ok(vec![]),
            });
            return;
        };
        let files = match self.api.get_differences(&pr.repo, &before, &after).await {
            Ok(f) => f,
            Err(e) => {
                let _ = self.tx.send(Msg::Files {
                    pr_id,
                    generation,
                    result: Err(e),
                });
                return;
            }
        };
        let _ = self.tx.send(Msg::Files {
            pr_id: pr_id.clone(),
            generation,
            result: Ok(files.clone()),
        });

        futures::stream::iter(files.into_iter().enumerate())
            .for_each_concurrent(CONCURRENCY, |(index, file)| {
                let (api, tx, hl, repo, pr_id) = (
                    self.api.clone(),
                    self.tx.clone(),
                    self.highlighter.clone(),
                    pr.repo.clone(),
                    pr_id.clone(),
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
                        index,
                        result,
                    });
                }
            })
            .await;
    }
}
