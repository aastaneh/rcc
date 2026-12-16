use super::Api;
use crate::model::*;
use anyhow::{Context, Result, anyhow};
use async_trait::async_trait;
use aws_sdk_codecommit as cc;
use aws_sdk_codecommit::error::DisplayErrorContext;
use chrono::{DateTime, Utc};

pub struct AwsApi {
    client: cc::Client,
}

impl AwsApi {
    pub async fn new(profile: Option<&str>, region: Option<&str>) -> Self {
        let mut loader = aws_config::from_env();
        if let Some(p) = profile {
            loader = loader.profile_name(p);
        }
        if let Some(r) = region {
            loader = loader.region(aws_config::Region::new(r.to_string()));
        }
        let config = loader.load().await;
        Self {
            client: cc::Client::new(&config),
        }
    }

    pub fn region(&self) -> String {
        self.client
            .config()
            .region()
            .map(|r| r.to_string())
            .unwrap_or_else(|| "no region".into())
    }
}

/// SDK errors print as just "service error"; this keeps the useful detail.
fn sdk_err<E: std::error::Error + Send + Sync + 'static>(e: E) -> anyhow::Error {
    anyhow!("{}", DisplayErrorContext(e))
}

fn to_utc(t: Option<&cc::primitives::DateTime>) -> DateTime<Utc> {
    t.and_then(|t| DateTime::from_timestamp(t.secs(), t.subsec_nanos()))
        .unwrap_or_default()
}

fn convert_pr(pr: &cc::types::PullRequest) -> Result<PullRequest> {
    let target = pr.pull_request_targets().first();
    let merged = target
        .and_then(|t| t.merge_metadata())
        .map(|m| m.is_merged())
        .unwrap_or(false);
    let status = match pr.pull_request_status() {
        Some(cc::types::PullRequestStatusEnum::Closed) if merged => PrStatus::Merged,
        Some(cc::types::PullRequestStatusEnum::Closed) => PrStatus::Closed,
        _ => PrStatus::Open,
    };
    Ok(PullRequest {
        id: pr.pull_request_id().context("PR without id")?.to_string(),
        repo: target
            .and_then(|t| t.repository_name())
            .unwrap_or_default()
            .to_string(),
        title: pr.title().unwrap_or("(no title)").to_string(),
        description: pr.description().unwrap_or_default().to_string(),
        author: author_name(pr.author_arn().unwrap_or("unknown")),
        created: to_utc(pr.creation_date()),
        last_activity: to_utc(pr.last_activity_date()),
        status,
        source_ref: short_ref(target.and_then(|t| t.source_reference()).unwrap_or("?")),
        dest_ref: short_ref(
            target
                .and_then(|t| t.destination_reference())
                .unwrap_or("?"),
        ),
        source_commit: target.and_then(|t| t.source_commit()).map(String::from),
        dest_commit: target
            .and_then(|t| t.destination_commit())
            .map(String::from),
        merge_base: target.and_then(|t| t.merge_base()).map(String::from),
        revision_id: pr.revision_id().map(String::from),
    })
}

fn convert_blob(b: Option<&cc::types::BlobMetadata>) -> Option<BlobRef> {
    let b = b?;
    Some(BlobRef {
        id: b.blob_id()?.to_string(),
        path: b.path()?.to_string(),
    })
}

fn convert_comment(c: &cc::types::Comment) -> Comment {
    let mut reactions: Vec<(String, u32)> = c
        .reaction_counts()
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), (*v).max(0) as u32))
                .collect()
        })
        .unwrap_or_default();
    reactions.retain(|(_, n)| *n > 0);
    reactions.sort();
    Comment {
        id: c.comment_id().unwrap_or_default().to_string(),
        author: author_name(c.author_arn().unwrap_or("unknown")),
        content: c.content().unwrap_or_default().to_string(),
        created: to_utc(c.creation_date()),
        in_reply_to: c.in_reply_to().map(String::from),
        deleted: c.deleted(),
        reactions,
    }
}

#[async_trait]
impl Api for AwsApi {
    async fn list_repositories(&self) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let mut token = None;
        loop {
            let resp = self
                .client
                .list_repositories()
                .set_next_token(token)
                .send()
                .await
                .map_err(sdk_err)?;
            out.extend(
                resp.repositories()
                    .iter()
                    .filter_map(|r| r.repository_name().map(String::from)),
            );
            token = resp.next_token().map(String::from);
            if token.is_none() {
                break;
            }
        }
        out.sort_by_key(|s| s.to_lowercase());
        Ok(out)
    }

    async fn list_pull_requests(
        &self,
        repo: &str,
        status: ListStatus,
        token: Option<String>,
    ) -> Result<(Vec<String>, Option<String>)> {
        let status = match status {
            ListStatus::Open => cc::types::PullRequestStatusEnum::Open,
            ListStatus::Closed => cc::types::PullRequestStatusEnum::Closed,
        };
        let resp = self
            .client
            .list_pull_requests()
            .repository_name(repo)
            .pull_request_status(status)
            .max_results(25)
            .set_next_token(token)
            .send()
            .await
            .map_err(sdk_err)?;
        Ok((
            resp.pull_request_ids().to_vec(),
            resp.next_token().map(String::from),
        ))
    }

    async fn get_pull_request(&self, id: &str) -> Result<PullRequest> {
        let resp = self
            .client
            .get_pull_request()
            .pull_request_id(id)
            .send()
            .await
            .map_err(sdk_err)?;
        convert_pr(resp.pull_request().context("pull request not found")?)
    }

    async fn get_differences(
        &self,
        repo: &str,
        before: Option<&str>,
        after: &str,
    ) -> Result<Vec<FileChange>> {
        let mut out = Vec::new();
        let mut token = None;
        loop {
            let resp = self
                .client
                .get_differences()
                .repository_name(repo)
                .set_before_commit_specifier(before.map(String::from))
                .after_commit_specifier(after)
                .set_next_token(token)
                .send()
                .await
                .map_err(sdk_err)?;
            for d in resp.differences() {
                let before = convert_blob(d.before_blob());
                let after = convert_blob(d.after_blob());
                let kind = match (&before, &after) {
                    (None, Some(_)) => ChangeKind::Added,
                    (Some(_), None) => ChangeKind::Deleted,
                    (Some(b), Some(a)) if b.path != a.path => ChangeKind::Renamed,
                    _ => ChangeKind::Modified,
                };
                if before.is_some() || after.is_some() {
                    out.push(FileChange {
                        before,
                        after,
                        kind,
                    });
                }
            }
            token = resp.next_token().map(String::from);
            if token.is_none() {
                break;
            }
        }
        Ok(out)
    }

    async fn get_blob(&self, repo: &str, blob_id: &str) -> Result<Vec<u8>> {
        let resp = self
            .client
            .get_blob()
            .repository_name(repo)
            .blob_id(blob_id)
            .send()
            .await
            .map_err(sdk_err)?;
        Ok(resp.content().clone().into_inner())
    }

    async fn get_comments(&self, _repo: &str, pr_id: &str) -> Result<Vec<CommentGroup>> {
        let mut out = Vec::new();
        let mut token = None;
        loop {
            let resp = self
                .client
                .get_comments_for_pull_request()
                .pull_request_id(pr_id)
                .set_next_token(token)
                .send()
                .await
                .map_err(sdk_err)?;
            for g in resp.comments_for_pull_request_data() {
                let location = g.location().and_then(|l| {
                    Some(Location {
                        path: l.file_path()?.to_string(),
                        line: l.file_position().unwrap_or(0).max(0) as u32,
                        side: match l.relative_file_version() {
                            Some(cc::types::RelativeFileVersionEnum::Before) => Side::Before,
                            _ => Side::After,
                        },
                    })
                });
                out.push(CommentGroup {
                    after_commit: g.after_commit_id().map(String::from),
                    location,
                    comments: g.comments().iter().map(convert_comment).collect(),
                });
            }
            token = resp.next_token().map(String::from);
            if token.is_none() {
                break;
            }
        }
        Ok(out)
    }

    async fn get_approvals(&self, pr_id: &str, revision: &str) -> Result<Vec<Approval>> {
        let resp = self
            .client
            .get_pull_request_approval_states()
            .pull_request_id(pr_id)
            .revision_id(revision)
            .send()
            .await
            .map_err(sdk_err)?;
        Ok(resp
            .approvals()
            .iter()
            .map(|a| Approval {
                user: author_name(a.user_arn().unwrap_or("unknown")),
                approved: a.approval_state() == Some(&cc::types::ApprovalState::Approve),
            })
            .collect())
    }

    async fn evaluate_rules(&self, pr_id: &str, revision: &str) -> Result<Evaluation> {
        let resp = self
            .client
            .evaluate_pull_request_approval_rules()
            .pull_request_id(pr_id)
            .revision_id(revision)
            .send()
            .await
            .map_err(sdk_err)?;
        let e = resp.evaluation().context("no evaluation returned")?;
        Ok(Evaluation {
            approved: e.approved(),
            overridden: e.overridden(),
            satisfied: e.approval_rules_satisfied().to_vec(),
            not_satisfied: e.approval_rules_not_satisfied().to_vec(),
        })
    }

    async fn post_comment(&self, target: &CommentTarget, content: &str) -> Result<()> {
        let location = target.location.as_ref().map(|l| {
            cc::types::Location::builder()
                .file_path(&l.path)
                .file_position(l.line as i64)
                .relative_file_version(match l.side {
                    Side::Before => cc::types::RelativeFileVersionEnum::Before,
                    Side::After => cc::types::RelativeFileVersionEnum::After,
                })
                .build()
        });
        self.client
            .post_comment_for_pull_request()
            .pull_request_id(&target.pr_id)
            .repository_name(&target.repo)
            .before_commit_id(&target.before_commit)
            .after_commit_id(&target.after_commit)
            .set_location(location)
            .content(content)
            .send()
            .await
            .map_err(sdk_err)?;
        Ok(())
    }

    async fn post_reply(&self, in_reply_to: &str, content: &str) -> Result<()> {
        self.client
            .post_comment_reply()
            .in_reply_to(in_reply_to)
            .content(content)
            .send()
            .await
            .map_err(sdk_err)?;
        Ok(())
    }

    async fn update_comment(&self, comment_id: &str, content: &str) -> Result<()> {
        self.client
            .update_comment()
            .comment_id(comment_id)
            .content(content)
            .send()
            .await
            .map_err(sdk_err)?;
        Ok(())
    }

    async fn delete_comment(&self, comment_id: &str) -> Result<()> {
        self.client
            .delete_comment_content()
            .comment_id(comment_id)
            .send()
            .await
            .map_err(sdk_err)?;
        Ok(())
    }

    async fn put_reaction(&self, comment_id: &str, reaction: &str) -> Result<()> {
        self.client
            .put_comment_reaction()
            .comment_id(comment_id)
            .reaction_value(reaction)
            .send()
            .await
            .map_err(sdk_err)?;
        Ok(())
    }

    async fn update_approval(&self, pr_id: &str, revision: &str, approve: bool) -> Result<()> {
        let state = if approve {
            cc::types::ApprovalState::Approve
        } else {
            cc::types::ApprovalState::Revoke
        };
        self.client
            .update_pull_request_approval_state()
            .pull_request_id(pr_id)
            .revision_id(revision)
            .approval_state(state)
            .send()
            .await
            .map_err(sdk_err)?;
        Ok(())
    }

    async fn merge_check(
        &self,
        repo: &str,
        source: &str,
        dest: &str,
        strategy: MergeStrategy,
    ) -> Result<MergeCheck> {
        let option = match strategy {
            MergeStrategy::FastForward => cc::types::MergeOptionTypeEnum::FastForwardMerge,
            MergeStrategy::Squash => cc::types::MergeOptionTypeEnum::SquashMerge,
            MergeStrategy::ThreeWay => cc::types::MergeOptionTypeEnum::ThreeWayMerge,
        };
        let resp = self
            .client
            .get_merge_conflicts()
            .repository_name(repo)
            .source_commit_specifier(source)
            .destination_commit_specifier(dest)
            .merge_option(option)
            .send()
            .await
            .map_err(sdk_err)?;
        Ok(MergeCheck {
            mergeable: resp.mergeable(),
            conflicts: resp
                .conflict_metadata_list()
                .iter()
                .map(|c| c.file_path().unwrap_or("(unknown)").to_string())
                .collect(),
        })
    }

    async fn merge(
        &self,
        pr_id: &str,
        repo: &str,
        source_commit: &str,
        strategy: MergeStrategy,
        message: Option<&str>,
    ) -> Result<()> {
        let message = message.map(String::from);
        match strategy {
            MergeStrategy::FastForward => {
                self.client
                    .merge_pull_request_by_fast_forward()
                    .pull_request_id(pr_id)
                    .repository_name(repo)
                    .source_commit_id(source_commit)
                    .send()
                    .await
                    .map_err(sdk_err)?;
            }
            MergeStrategy::Squash => {
                self.client
                    .merge_pull_request_by_squash()
                    .pull_request_id(pr_id)
                    .repository_name(repo)
                    .source_commit_id(source_commit)
                    .set_commit_message(message)
                    .send()
                    .await
                    .map_err(sdk_err)?;
            }
            MergeStrategy::ThreeWay => {
                self.client
                    .merge_pull_request_by_three_way()
                    .pull_request_id(pr_id)
                    .repository_name(repo)
                    .source_commit_id(source_commit)
                    .set_commit_message(message)
                    .send()
                    .await
                    .map_err(sdk_err)?;
            }
        }
        Ok(())
    }

    async fn close(&self, pr_id: &str) -> Result<()> {
        self.client
            .update_pull_request_status()
            .pull_request_id(pr_id)
            .pull_request_status(cc::types::PullRequestStatusEnum::Closed)
            .send()
            .await
            .map_err(sdk_err)?;
        Ok(())
    }

    async fn get_commit(&self, repo: &str, id: &str) -> Result<CommitInfo> {
        let resp = self
            .client
            .get_commit()
            .repository_name(repo)
            .commit_id(id)
            .send()
            .await
            .map_err(sdk_err)?;
        let c = resp.commit().context("commit not found")?;
        let author = c.author();
        Ok(CommitInfo {
            id: c.commit_id().unwrap_or(id).to_string(),
            message: c.message().unwrap_or_default().to_string(),
            author: author
                .and_then(|a| a.name())
                .unwrap_or("unknown")
                .to_string(),
            date: author
                .and_then(|a| a.date())
                .and_then(parse_git_date)
                .unwrap_or_default(),
            parents: c.parents().to_vec(),
        })
    }

    async fn get_events(&self, pr_id: &str) -> Result<Vec<ActivityEvent>> {
        let mut out = Vec::new();
        let mut token = None;
        loop {
            let resp = self
                .client
                .describe_pull_request_events()
                .pull_request_id(pr_id)
                .set_next_token(token)
                .send()
                .await
                .map_err(sdk_err)?;
            for e in resp.pull_request_events() {
                out.push(ActivityEvent {
                    date: to_utc(e.event_date()),
                    actor: author_name(e.actor_arn().unwrap_or("unknown")),
                    description: describe_event(e),
                });
            }
            token = resp.next_token().map(String::from);
            if token.is_none() {
                break;
            }
        }
        out.sort_by_key(|e| e.date);
        Ok(out)
    }
}

/// Git dates look like "1700000000 +0000".
fn parse_git_date(s: &str) -> Option<DateTime<Utc>> {
    let secs = s.split_whitespace().next()?.parse::<i64>().ok()?;
    DateTime::from_timestamp(secs, 0)
}

fn describe_event(e: &cc::types::PullRequestEvent) -> String {
    use cc::types::PullRequestEventType as T;
    let Some(kind) = e.pull_request_event_type() else {
        return "did something".into();
    };
    let rule = || {
        e.approval_rule_event_metadata()
            .and_then(|m| m.approval_rule_name())
            .unwrap_or("")
            .to_string()
    };
    match kind {
        T::PullRequestCreated => "created this PR".into(),
        T::PullRequestStatusChanged => match e
            .pull_request_status_changed_event_metadata()
            .and_then(|m| m.pull_request_status())
        {
            Some(cc::types::PullRequestStatusEnum::Closed) => "closed this PR".into(),
            Some(cc::types::PullRequestStatusEnum::Open) => "reopened this PR".into(),
            _ => "changed the PR status".into(),
        },
        T::PullRequestSourceReferenceUpdated => "pushed to the source branch".into(),
        T::PullRequestMergeStateChanged => {
            let merged = e
                .pull_request_merged_state_changed_event_metadata()
                .and_then(|m| m.merge_metadata())
                .is_some_and(|m| m.is_merged());
            if merged {
                "merged this PR".into()
            } else {
                "changed the merge state".into()
            }
        }
        T::PullRequestApprovalRuleCreated => format!("created approval rule \"{}\"", rule()),
        T::PullRequestApprovalRuleDeleted => format!("deleted approval rule \"{}\"", rule()),
        T::PullRequestApprovalRuleUpdated => format!("updated approval rule \"{}\"", rule()),
        T::PullRequestApprovalRuleOverridden => match e
            .approval_rule_overridden_event_metadata()
            .and_then(|m| m.override_status())
        {
            Some(cc::types::OverrideStatus::Override) => "overrode the approval rules".into(),
            Some(cc::types::OverrideStatus::Revoke) => "revoked the approval rule override".into(),
            _ => "changed the approval rule override".into(),
        },
        T::PullRequestApprovalStateChanged => match e
            .approval_state_changed_event_metadata()
            .and_then(|m| m.approval_status())
        {
            Some(cc::types::ApprovalState::Approve) => "approved this PR".into(),
            Some(cc::types::ApprovalState::Revoke) => "revoked their approval".into(),
            _ => "changed their approval".into(),
        },
        other => other.as_str().to_lowercase().replace('_', " "),
    }
}
