//! PR-level review model (slice 3c): the comments and the review verdicts a
//! pull request collects, redb-backed exactly like `PrStore`, plus the ONE
//! tally both the merge gate and the console's summary read.
//!
//! Two tables:
//!
//! * `pr_comments`, key `(pr, seq)` — a per-PR sequence, so a comment list is
//!   one range read in posting order. The author is the connection
//!   identity's NAME (never a token), stamped by the caller.
//! * `pr_reviews`, key `(pr, author)` — one row per reviewer; a new verdict
//!   REPLACES the old one, so the table always holds each reviewer's LATEST
//!   verdict and "who approved" is a single read with no history walk.
//!
//! The tally ([`tally`]) excludes the PR author's own verdicts: a
//! self-approval never counts toward the gate, and a self-request never
//! blocks it. ['ReviewGate'] turns a tally plus the policy's requirement
//! into the decision and the human-readable reasons the console shows.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

use redb::{ReadableDatabase, ReadableTable, TableDefinition};

use crate::error::Result;

const PR_COMMENTS: TableDefinition<(u64, u64), &[u8]> = TableDefinition::new("pr_comments");
const PR_REVIEWS: TableDefinition<(u64, &str), &[u8]> = TableDefinition::new("pr_reviews");

/// One comment on a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/pr_comment.ts")]
pub struct PrComment {
    /// Per-PR sequence, from 1, in posting order.
    #[ts(type = "number")]
    pub seq: u64,
    /// The connection identity's name that posted it — never a token.
    pub author: String,
    /// The body, trimmed; non-empty.
    pub body: String,
    /// Unix microseconds.
    #[ts(type = "number")]
    pub created_us: i64,
}

/// A reviewer's verdict. The wire spells it lowercase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename_all = "snake_case")]
#[ts(export, export_to = "../packages/webui/src/bindings/review_verdict.ts")]
pub enum ReviewVerdict {
    Approved,
    ChangesRequested,
}

/// One reviewer's LATEST verdict on a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/pr_review.ts")]
pub struct PrReview {
    /// The connection identity's name that submitted it — never a token.
    pub author: String,
    /// `approved` | `changes_requested`.
    pub verdict: ReviewVerdict,
    /// Unix microseconds of the latest submission.
    #[ts(type = "number")]
    pub created_us: i64,
}

/// The latest-verdict counts of one PR, the PR author excluded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReviewCounts {
    pub approvals: usize,
    pub changes_requested: usize,
}

/// Count the LATEST verdicts, excluding the PR author's own rows.
///
/// The one definition of "how many approvals" — the merge gate and the
/// console's summary both read it, so the number the header explains is the
/// number the gate enforces.
pub fn tally(reviews: &[PrReview], pr_author: &str) -> ReviewCounts {
    let mut counts = ReviewCounts::default();
    for review in reviews {
        if review.author == pr_author {
            continue;
        }
        match review.verdict {
            ReviewVerdict::Approved => counts.approvals += 1,
            ReviewVerdict::ChangesRequested => counts.changes_requested += 1,
        }
    }
    counts
}

/// The review gate's verdict on one open PR against the policy's
/// `required_approvals`: the tally, the requirement, and the human-readable
/// reasons the merge is blocked (empty = mergeable on this gate).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewGate {
    pub counts: ReviewCounts,
    pub required: u32,
    pub blocking: Vec<String>,
}

impl ReviewGate {
    /// Evaluate the gate. `required == 0` is never a gate (the policy opted
    /// out), and a `changes_requested` verdict blocks however many
    /// approvals stand.
    ///
    /// `creator_recorded` is false for a record written before the server
    /// stamped `created_by`: its `author` is client-supplied text, so the
    /// exclusion cannot be trusted and a gate that pretends otherwise could
    /// be defeated by the real creator. Such a record is BLOCKED (fail
    /// closed) whenever a requirement is in force.
    pub fn evaluate(
        reviews: &[PrReview],
        pr_author: &str,
        required: u32,
        creator_recorded: bool,
    ) -> Self {
        let counts = tally(reviews, pr_author);
        let mut blocking = Vec::new();
        if required > 0 && !creator_recorded {
            blocking.push(
                "this pull request predates recorded creators; recreate it to use the gate"
                    .to_string(),
            );
        }
        if required > 0 {
            let missing = required.saturating_sub(counts.approvals as u32);
            if missing > 0 {
                blocking.push(format!(
                    "needs {missing} more approval{}",
                    if missing == 1 { "" } else { "s" }
                ));
            }
            for review in reviews {
                if review.author != pr_author && review.verdict == ReviewVerdict::ChangesRequested {
                    blocking.push(format!("{} requested changes", review.author));
                }
            }
        }
        ReviewGate {
            counts,
            required,
            blocking,
        }
    }

    pub fn can_merge(&self) -> bool {
        self.blocking.is_empty()
    }

    /// A gate that cannot be evaluated because the policy it would read is
    /// unreadable: CLOSED, with the one reason. Fail closed -- a broken
    /// policy must never read as "no gate". The requirement is unknown
    /// here, which the summary reports as `null`.
    pub fn unreadable(counts: ReviewCounts, reason: String) -> Self {
        ReviewGate {
            counts,
            required: 0,
            blocking: vec![reason],
        }
    }
}

#[derive(Clone)]
pub struct ReviewStore {
    db: Arc<redb::Database>,
}

impl ReviewStore {
    pub fn new(db: Arc<redb::Database>) -> Result<Self> {
        let store = ReviewStore { db };
        store.ensure_tables()?;
        Ok(store)
    }

    fn ensure_tables(&self) -> Result<()> {
        let txn = self.db.begin_write()?;
        txn.open_table(PR_COMMENTS)?;
        txn.open_table(PR_REVIEWS)?;
        txn.commit()?;
        Ok(())
    }

    /// Every comment of one PR, oldest first.
    pub async fn list_comments(&self, pr: u64) -> Result<Vec<PrComment>> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let table = txn.open_table(PR_COMMENTS)?;
            let mut comments = Vec::new();
            for entry in table.range((pr, 0)..=(pr, u64::MAX))? {
                let (_, value) = entry?;
                comments.push(rmp_serde::from_slice(value.value())?);
            }
            Ok(comments)
        })
        .await?
    }

    /// Append a comment with the PR's next sequence, atomically.
    pub async fn add_comment(
        &self,
        pr: u64,
        author: &str,
        body: &str,
        now_us: i64,
    ) -> Result<PrComment> {
        let db = self.db.clone();
        let author = author.to_string();
        let body = body.to_string();
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let comment = {
                let mut table = txn.open_table(PR_COMMENTS)?;
                let last = table
                    .range((pr, 0)..=(pr, u64::MAX))?
                    .next_back()
                    .transpose()?;
                let next = last.map(|(key, _)| key.value().1 + 1).unwrap_or(1);
                let comment = PrComment {
                    seq: next,
                    author,
                    body,
                    created_us: now_us,
                };
                let data = rmp_serde::to_vec_named(&comment)?;
                table.insert((pr, next), data.as_slice())?;
                comment
            };
            txn.commit()?;
            Ok(comment)
        })
        .await?
    }

    /// Every reviewer's latest verdict, sorted by author.
    pub async fn list_reviews(&self, pr: u64) -> Result<Vec<PrReview>> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let table = txn.open_table(PR_REVIEWS)?;
            let mut reviews = Vec::new();
            // Half-open on the next PR: a variable-width tuple key orders
            // by its first element, so this is exactly one PR's rows.
            for entry in table.range((pr, "")..(pr.saturating_add(1), ""))? {
                let (_, value) = entry?;
                reviews.push(rmp_serde::from_slice(value.value())?);
            }
            Ok(reviews)
        })
        .await?
    }

    /// Record a reviewer's verdict, replacing their previous one.
    pub async fn set_review(
        &self,
        pr: u64,
        author: &str,
        verdict: ReviewVerdict,
        now_us: i64,
    ) -> Result<PrReview> {
        let db = self.db.clone();
        let review = PrReview {
            author: author.to_string(),
            verdict,
            created_us: now_us,
        };
        let data = rmp_serde::to_vec_named(&review)?;
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            {
                let mut table = txn.open_table(PR_REVIEWS)?;
                table.insert((pr, review.author.as_str()), data.as_slice())?;
            }
            txn.commit()?;
            Ok(review)
        })
        .await?
    }

    /// The latest-verdict counts of one PR, the PR author excluded
    /// (see [`tally`]).
    pub async fn review_summary(&self, pr: u64, pr_author: &str) -> Result<ReviewCounts> {
        let reviews = self.list_reviews(pr).await?;
        Ok(tally(&reviews, pr_author))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store() -> (tempfile::TempDir, ReviewStore) {
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("reviews.redb"))
                .unwrap(),
        );
        let store = ReviewStore::new(db).unwrap();
        (tmp, store)
    }

    #[tokio::test]
    async fn test_comment_sequence_is_per_pr_and_lists_in_order() {
        let (_tmp, store) = store().await;
        let a1 = store.add_comment(1, "ada", "first", 10).await.unwrap();
        let b1 = store.add_comment(2, "bob", "other pr", 11).await.unwrap();
        let a2 = store.add_comment(1, "bob", "  second  ", 12).await.unwrap();
        assert_eq!((a1.seq, a2.seq), (1, 2));
        assert_eq!(b1.seq, 1, "the sequence is per PR");
        assert_eq!(a1.author, "ada");
        assert_eq!(a1.body, "first");
        assert_eq!(a1.created_us, 10);

        let listed = store.list_comments(1).await.unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].seq, 1);
        assert_eq!(listed[1].seq, 2);
        assert_eq!(listed[1].author, "bob");
        assert_eq!(store.list_comments(2).await.unwrap().len(), 1);
        assert!(store.list_comments(999).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_latest_review_wins_per_author() {
        let (_tmp, store) = store().await;
        store
            .set_review(1, "ada", ReviewVerdict::ChangesRequested, 10)
            .await
            .unwrap();
        store
            .set_review(1, "bob", ReviewVerdict::Approved, 11)
            .await
            .unwrap();
        // ada re-reviews: the new verdict replaces the old one.
        let updated = store
            .set_review(1, "ada", ReviewVerdict::Approved, 20)
            .await
            .unwrap();
        assert_eq!(updated.created_us, 20);

        let reviews = store.list_reviews(1).await.unwrap();
        assert_eq!(reviews.len(), 2, "one row per author");
        let ada = reviews.iter().find(|r| r.author == "ada").unwrap();
        assert_eq!(ada.verdict, ReviewVerdict::Approved);
        assert_eq!(ada.created_us, 20);
        assert!(store.list_reviews(2).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_summary_counts_latest_verdicts_and_excludes_the_author() {
        let (_tmp, store) = store().await;
        store
            .set_review(1, "lab", ReviewVerdict::Approved, 1)
            .await
            .unwrap();
        store
            .set_review(1, "ada", ReviewVerdict::Approved, 2)
            .await
            .unwrap();
        store
            .set_review(1, "bob", ReviewVerdict::ChangesRequested, 3)
            .await
            .unwrap();

        // lab is the PR author: the self-approval never counts.
        let counts = store.review_summary(1, "lab").await.unwrap();
        assert_eq!(
            counts,
            ReviewCounts {
                approvals: 1,
                changes_requested: 1,
            }
        );
        // bob changes his mind: the latest verdict is the one counted.
        store
            .set_review(1, "bob", ReviewVerdict::Approved, 4)
            .await
            .unwrap();
        let counts = store.review_summary(1, "lab").await.unwrap();
        assert_eq!(counts.approvals, 2);
        assert_eq!(counts.changes_requested, 0);
    }

    fn review(author: &str, verdict: ReviewVerdict) -> PrReview {
        PrReview {
            author: author.to_string(),
            verdict,
            created_us: 0,
        }
    }

    #[test]
    fn test_gate_blocks_and_explains() {
        // required = 0 is no gate at all, whatever the verdicts.
        let gate = ReviewGate::evaluate(
            &[review("bob", ReviewVerdict::ChangesRequested)],
            "lab",
            0,
            true,
        );
        assert!(gate.can_merge());
        assert!(gate.blocking.is_empty());

        // No reviews, one required.
        let gate = ReviewGate::evaluate(&[], "lab", 1, true);
        assert!(!gate.can_merge());
        assert_eq!(gate.blocking, ["needs 1 more approval"]);

        // Two required, one approval: one still missing.
        let gate = ReviewGate::evaluate(&[review("ada", ReviewVerdict::Approved)], "lab", 2, true);
        assert_eq!(gate.blocking, ["needs 1 more approval"]);

        // Three required, one approval.
        let gate = ReviewGate::evaluate(&[review("ada", ReviewVerdict::Approved)], "lab", 3, true);
        assert_eq!(gate.blocking, ["needs 2 more approvals"]);

        // Enough approvals but one change request: blocked, and the
        // requester is named.
        let gate = ReviewGate::evaluate(
            &[
                review("ada", ReviewVerdict::Approved),
                review("bob", ReviewVerdict::ChangesRequested),
            ],
            "lab",
            1,
            true,
        );
        assert!(!gate.can_merge());
        assert_eq!(gate.blocking, ["bob requested changes"]);

        // A self-approval does not count and a self-request does not block.
        let gate = ReviewGate::evaluate(
            &[
                review("lab", ReviewVerdict::Approved),
                review("lab", ReviewVerdict::ChangesRequested),
            ],
            "lab",
            1,
            true,
        );
        assert_eq!(gate.counts, ReviewCounts::default());
        assert_eq!(gate.blocking, ["needs 1 more approval"]);

        // A record written before creators were stamped cannot prove who its
        // creator is: with a requirement in force it is BLOCKED, never counted
        // on a client-supplied name.
        let gate = ReviewGate::evaluate(&[review("ada", ReviewVerdict::Approved)], "lab", 1, false);
        assert!(!gate.can_merge());
        assert_eq!(
            gate.blocking,
            ["this pull request predates recorded creators; recreate it to use the gate"]
        );

        // The same record with no requirement is not gated at all.
        let gate = ReviewGate::evaluate(&[review("ada", ReviewVerdict::Approved)], "lab", 0, false);
        assert!(gate.can_merge());
        // The passing case: no reasons at all.
        let gate = ReviewGate::evaluate(
            &[
                review("ada", ReviewVerdict::Approved),
                review("lab", ReviewVerdict::ChangesRequested),
            ],
            "lab",
            1,
            true,
        );
        assert!(gate.can_merge());
    }

    #[test]
    fn test_verdict_wire_spelling() {
        assert_eq!(
            serde_json::to_string(&ReviewVerdict::ChangesRequested).unwrap(),
            "\"changes_requested\""
        );
        assert_eq!(
            serde_json::to_string(&ReviewVerdict::Approved).unwrap(),
            "\"approved\""
        );
        assert!(serde_json::from_str::<ReviewVerdict>("\" LGTM \"").is_err());
    }
}
