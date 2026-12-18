//! Made-up CodeCommit data for `rcc --demo` (hidden; used to take the README
//! screenshots). Nothing here talks to AWS, and every name is fictional.

use crate::api::fake::FakeApi;
use crate::model::*;
use chrono::{Duration, Utc};

pub const REPO: &str = "billing-service";

const CAPTURE_OLD: &str = r#"use crate::gateway::{Gateway, GatewayError};
use crate::store::Store;

/// Captures an authorized payment.
pub async fn capture(gw: &Gateway, store: &Store, id: &str) -> Result<Receipt, Error> {
    let payment = store.load_payment(id).await?;
    if payment.status != Status::Authorized {
        return Err(Error::NotCapturable(payment.status));
    }

    let receipt = gw.capture(&payment.charge_id, payment.amount).await?;
    store.mark_captured(id, &receipt).await?;
    Ok(receipt)
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("payment is {0:?}, not authorized")]
    NotCapturable(Status),
    #[error(transparent)]
    Gateway(#[from] GatewayError),
    #[error(transparent)]
    Store(#[from] sqlx::Error),
}
"#;

const CAPTURE_NEW: &str = r#"use crate::gateway::{Gateway, GatewayError};
use crate::store::{IdempotencyKey as Key, Store};

/// Captures an authorized payment. A retry with the same key returns the first
/// receipt instead of charging the customer twice.
pub async fn capture(gw: &Gateway, store: &Store, id: &str, key: &Key) -> Result<Receipt, Error> {
    if let Some(receipt) = store.receipt_for_key(key).await? {
        return Ok(receipt);
    }
    let payment = store.load_payment(id).await?;
    if payment.status != Status::Authorized {
        return Err(Error::NotCapturable(payment.status));
    }

    let receipt = gw.capture_once(&payment.charge_id, payment.amount, key).await?;
    store.mark_captured(id, &receipt, key).await?;
    Ok(receipt)
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("payment is {0:?}, not authorized")]
    NotCapturable(Status),
    #[error(transparent)]
    Gateway(#[from] GatewayError),
    #[error(transparent)]
    Store(#[from] sqlx::Error),
}
"#;

const ROUTES_OLD: &str = r#"pub async fn capture_payment(
    State(app): State<App>,
    Path(payment_id): Path<String>,
) -> Result<Json<Receipt>, ApiError> {
    let receipt = capture::capture(&app.gateway, &app.store, &payment_id).await?;
    Ok(Json(receipt))
}
"#;

const ROUTES_NEW: &str = r#"pub async fn capture_payment(
    State(app): State<App>,
    Path(payment_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Receipt>, ApiError> {
    let key = IdempotencyKey::from_headers(&headers)?;
    let receipt = capture::capture(&app.gateway, &app.store, &payment_id, &key).await?;
    Ok(Json(receipt))
}
"#;

const MIGRATION: &str = r#"CREATE TABLE idempotency_keys (
    key         TEXT PRIMARY KEY,
    payment_id  TEXT NOT NULL REFERENCES payments (id),
    receipt     JSONB NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Keys are kept for 24 hours, matching the gateway's own window.
CREATE INDEX idempotency_keys_created_at ON idempotency_keys (created_at);
"#;

fn blob(id: &str, path: &str) -> Option<BlobRef> {
    Some(BlobRef {
        id: id.into(),
        path: path.into(),
    })
}

fn comment(id: &str, author: &str, mins_ago: i64, text: &str, reply_to: Option<&str>) -> Comment {
    Comment {
        id: id.into(),
        author: author.into(),
        content: text.into(),
        created: Utc::now() - Duration::minutes(mins_ago),
        in_reply_to: reply_to.map(String::from),
        deleted: false,
        reactions: vec![],
    }
}

pub fn api() -> FakeApi {
    let now = Utc::now();
    let pr = |id: &str, title: &str, author: &str, hours: i64, status: PrStatus, branch: &str| {
        PullRequest {
            id: id.into(),
            repo: REPO.into(),
            title: title.into(),
            description: String::new(),
            author: author.into(),
            created: now - Duration::hours(hours + 2),
            last_activity: now - Duration::hours(hours),
            status,
            source_ref: branch.into(),
            dest_ref: "main".into(),
            source_commit: Some(format!("c3{id}")),
            dest_commit: Some("d0".into()),
            merge_base: Some("d0".into()),
            revision_id: Some("rev1".into()),
        }
    };
    let mut main_pr = pr(
        "42",
        "Make payment capture idempotent",
        "nanoclaw",
        1,
        PrStatus::Open,
        "claw/idempotent-capture",
    );
    main_pr.description = "Retried capture requests could charge a customer twice. Capture now \
        takes an Idempotency-Key header; a retry with the same key returns the first receipt.\n\n\
        - New idempotency_keys table (24h retention)\n- Gateway calls pass the key through"
        .into();
    main_pr.source_commit = Some("c3a91f0".into());

    let thread_loc = Location {
        path: "src/payments/capture.rs".into(),
        line: 7,
        side: Side::After,
    };
    FakeApi {
        repos: [
            "auth-gateway",
            "billing-service",
            "data-pipeline",
            "docs-site",
            "infra-terraform",
            "mobile-app",
            "web-storefront",
        ]
        .map(String::from)
        .to_vec(),
        prs: vec![
            main_pr,
            pr(
                "41",
                "Bump aws-sdk-rust to 1.130",
                "nanoclaw",
                5,
                PrStatus::Open,
                "claw/bump-aws-sdk",
            ),
            pr(
                "40",
                "Retry webhook delivery with exponential backoff",
                "priya",
                26,
                PrStatus::Open,
                "priya/webhook-retries",
            ),
            pr(
                "39",
                "Add refunds endpoint",
                "marcus",
                50,
                PrStatus::Open,
                "marcus/refunds",
            ),
            pr(
                "37",
                "Log gateway latency per merchant",
                "nanoclaw",
                74,
                PrStatus::Merged,
                "claw/gateway-latency",
            ),
            pr(
                "36",
                "Fix currency rounding for JPY",
                "priya",
                120,
                PrStatus::Merged,
                "priya/jpy-rounding",
            ),
        ],
        files: vec![
            FileChange {
                before: blob("cap0", "src/payments/capture.rs"),
                after: blob("cap1", "src/payments/capture.rs"),
                kind: ChangeKind::Modified,
            },
            FileChange {
                before: blob("rt0", "src/api/routes.rs"),
                after: blob("rt1", "src/api/routes.rs"),
                kind: ChangeKind::Modified,
            },
            FileChange {
                before: None,
                after: blob("mig", "migrations/0042_idempotency_keys.sql"),
                kind: ChangeKind::Added,
            },
        ],
        blobs: [
            ("cap0", CAPTURE_OLD),
            ("cap1", CAPTURE_NEW),
            ("rt0", ROUTES_OLD),
            ("rt1", ROUTES_NEW),
            ("mig", MIGRATION),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.as_bytes().to_vec()))
        .collect(),
        comments: std::sync::Mutex::new(vec![
            CommentGroup {
                after_commit: Some("c3a91f0".into()),
                location: Some(thread_loc),
                comments: vec![
                    comment(
                        "t1",
                        "priya",
                        40,
                        "What happens if two retries race? Both could miss the lookup.",
                        None,
                    ),
                    comment(
                        "t2",
                        "nanoclaw",
                        25,
                        "The key is the primary key of idempotency_keys, so the second insert \
                         fails and that request returns the stored receipt.",
                        Some("t1"),
                    ),
                    comment("t3", "priya", 10, "Perfect, thanks.", Some("t2")),
                ],
            },
            CommentGroup {
                after_commit: Some("c3a91f0".into()),
                location: None,
                comments: vec![comment(
                    "g1",
                    "ci-bot",
                    50,
                    "✅ Build #318 passed: 214 tests, coverage 87%",
                    None,
                )],
            },
        ]),
        commits: vec![
            CommitInfo {
                id: "c3a91f0".into(),
                message: "Pass idempotency keys through the API".into(),
                author: "nanoclaw".into(),
                date: now - Duration::hours(1),
                parents: vec!["b7e2d14".into()],
            },
            CommitInfo {
                id: "b7e2d14".into(),
                message: "Return the stored receipt on retried captures".into(),
                author: "nanoclaw".into(),
                date: now - Duration::hours(2),
                parents: vec!["a1c09e3".into()],
            },
            CommitInfo {
                id: "a1c09e3".into(),
                message: "Add idempotency_keys table".into(),
                author: "nanoclaw".into(),
                date: now - Duration::hours(3),
                parents: vec!["d0".into()],
            },
        ],
        events: vec![
            ActivityEvent {
                date: now - Duration::hours(3),
                actor: "nanoclaw".into(),
                description: "created this PR".into(),
            },
            ActivityEvent {
                date: now - Duration::hours(1),
                actor: "nanoclaw".into(),
                description: "pushed to the source branch".into(),
            },
            ActivityEvent {
                date: now - Duration::minutes(8),
                actor: "priya".into(),
                description: "approved this PR".into(),
            },
        ],
        approvals: Some(vec![Approval {
            user: "priya".into(),
            approved: true,
        }]),
        evaluation: Some(Evaluation {
            approved: true,
            overridden: false,
            satisfied: vec!["one-reviewer".into()],
            not_satisfied: vec![],
        }),
        ..Default::default()
    }
}
