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
//! blocks it. It also binds an approval to the HEAD it was cast on: a push
//! that moves the head makes the earlier approval stale (ignored, and
//! reported so the console can say why the count dropped), while a change
//! request keeps its veto across heads until its author re-reviews.
//! ['ReviewGate'] turns a tally plus the policy's requirement into the
//! decision and the human-readable reasons the console shows.
//!
//! Both writes are also activity events (slice 6a): a caller that hands
//! `set_review` / `add_comment` an `EventHook` gets the event appended in
//! the SAME write transaction as the row -- `review.submitted` and
//! `comment.created`, both on the subject `merge_request:<repo>:<n>` titled
//! with the request's own title, read inside that transaction.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

use redb::{ReadableDatabase, ReadableTable, TableDefinition};

use crate::error::Result;

use super::{
    event_store::{merge_request_subject, EventHook, EventStore},
    pr_store::PrStore,
};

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
    /// The head workspace tip's SNAPSHOT TREE hash at submission time. The
    /// merge gate counts an approval only while this equals the tree hash of
    /// the head the merge is about, so a push that moves the head
    /// invalidates the approval instead of inheriting it. A
    /// `changes_requested` keeps its veto across heads: it stands until its
    /// author re-reviews (which overwrites this row).
    ///
    /// `serde(default)` keeps a row written before this field readable; its
    /// empty head matches no live head, so it is stale (fail closed).
    #[serde(default)]
    pub head: String,
    /// Unix microseconds of the latest submission.
    #[ts(type = "number")]
    pub created_us: i64,
}

/// The latest-verdict counts of one PR, the PR author excluded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReviewCounts {
    pub approvals: usize,
    pub changes_requested: usize,
    /// Approvals cast for a head the merge is no longer about: ignored by
    /// the gate and reported by the summary so the console can say why the
    /// count dropped.
    pub stale: usize,
}

/// Count the LATEST verdicts, excluding the PR author's own rows, against
/// the head tree hash the merge is about.
///
/// An `approved` counts only on that head: a push that moved the head makes
/// the earlier approval stale -- ignored for the gate and reported as
/// `stale` so the console can explain the shortfall. A
/// `changes_requested` counts whatever head it was written on: it is a
/// veto until its requester re-reviews (which overwrites its row).
///
/// The one definition of "how many approvals" — the merge gate and the
/// console's summary both read it, so the number the header explains is the
/// number the gate enforces.
pub fn tally(reviews: &[PrReview], pr_author: &str, head: &str) -> ReviewCounts {
    let mut counts = ReviewCounts::default();
    for review in reviews {
        if review.author == pr_author {
            continue;
        }
        match review.verdict {
            ReviewVerdict::Approved if review.head == head => counts.approvals += 1,
            ReviewVerdict::Approved => counts.stale += 1,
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
    /// out). While the gate is on (`required > 0`), a `changes_requested`
    /// verdict from an identity other than the creator blocks however many
    /// current approvals stand -- on ANY head: it is a veto until its
    /// requester re-reviews. `head` is the head tree hash the merge is
    /// about; approvals cast for another head are stale and are named in the
    /// blocking reasons when they leave the requirement unmet.
    ///
    /// `creator_recorded` is false for a record written before the server
    /// stamped `created_by`: its `author` is client-supplied text, so the
    /// exclusion cannot be trusted and a gate that pretends otherwise could
    /// be defeated by the real creator. Such a record is BLOCKED (fail
    /// closed) whenever a requirement is in force.
    pub fn evaluate(
        reviews: &[PrReview],
        pr_author: &str,
        head: &str,
        required: u32,
        creator_recorded: bool,
    ) -> Self {
        let counts = tally(reviews, pr_author, head);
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
                // The stale approvals are WHY the count is short -- name the
                // moved head FIRST, so the 422's first reason (and the
                // console's line) explain the drop instead of only the
                // missing approvals.
                if counts.stale > 0 {
                    blocking.push(format!(
                        "head has moved: {} approval{} {} for an older head",
                        counts.stale,
                        if counts.stale == 1 { "" } else { "s" },
                        if counts.stale == 1 { "is" } else { "are" },
                    ));
                }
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

    /// Append a comment with the PR's next sequence, atomically. With a
    /// hook, the `comment.created` event rides the same transaction.
    pub async fn add_comment(
        &self,
        pr: u64,
        author: &str,
        body: &str,
        now_us: i64,
        hook: Option<EventHook>,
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
            if let Some(hook) = &hook {
                Self::append_subject_event(&txn, hook, pr, now_us)?;
            }
            txn.commit()?;
            Ok(comment)
        })
        .await?
    }

    /// Append one activity event about the pull request a review write
    /// names, inside the caller's transaction: the subject is
    /// `merge_request:<repo>:<pr>` and the title the request's own, read
    /// here so the event and the row commit together.
    fn append_subject_event(
        txn: &redb::WriteTransaction,
        hook: &EventHook,
        pr: u64,
        now_us: i64,
    ) -> Result<()> {
        let (repo, title) = PrStore::read_in(txn, pr)?
            .map(|record| (record.repo, record.title))
            .unwrap_or_default();
        EventStore::append_in(txn, hook, &merge_request_subject(&repo, pr), &title, now_us)?;
        Ok(())
    }

    /// Remove every verdict the named identity cast, INSIDE a caller's write
    /// transaction -- the review half of a user delete. A deleted
    /// reviewer's approval must stop counting and their change request must
    /// stop vetoing: the tally keys rows by author and would otherwise keep
    /// a dead identity's verdict alive (and a re-created name would inherit
    /// it). Returns how many verdict rows went.
    pub(crate) fn clear_person_in(txn: &redb::WriteTransaction, name: &str) -> Result<u32> {
        let mut table = txn.open_table(PR_REVIEWS)?;
        let mut doomed: Vec<(u64, String)> = Vec::new();
        for entry in table.iter()? {
            let (key, _) = entry?;
            if key.value().1 == name {
                doomed.push((key.value().0, key.value().1.to_string()));
            }
        }
        // Collect first, remove after: a removal during an open iteration
        // would invalidate the cursor.
        for (pr, author) in &doomed {
            table.remove((*pr, author.as_str()))?;
        }
        Ok(doomed.len() as u32)
    }

    /// Remove every comment the named identity posted, inside the same
    /// transaction. Comments are history rather than verdicts, but keeping a
    /// deleted identity's posts while the registry no longer knows them is
    /// the dangling-name case this cascade exists to prevent.
    pub(crate) fn clear_comments_in(txn: &redb::WriteTransaction, name: &str) -> Result<u32> {
        let mut table = txn.open_table(PR_COMMENTS)?;
        let mut doomed: Vec<(u64, u64)> = Vec::new();
        for entry in table.iter()? {
            let (key, value) = entry?;
            let comment: PrComment = rmp_serde::from_slice(value.value())?;
            if comment.author == name {
                doomed.push((key.value().0, key.value().1));
            }
        }
        for key in &doomed {
            table.remove(*key)?;
        }
        Ok(doomed.len() as u32)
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

    /// Record a reviewer's verdict, replacing their previous one. With a
    /// hook, the `review.submitted` event rides the same transaction.
    pub async fn set_review(
        &self,
        pr: u64,
        author: &str,
        verdict: ReviewVerdict,
        head: &str,
        now_us: i64,
        hook: Option<EventHook>,
    ) -> Result<PrReview> {
        let db = self.db.clone();
        let review = PrReview {
            author: author.to_string(),
            verdict,
            head: head.to_string(),
            created_us: now_us,
        };
        let data = rmp_serde::to_vec_named(&review)?;
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            {
                let mut table = txn.open_table(PR_REVIEWS)?;
                table.insert((pr, review.author.as_str()), data.as_slice())?;
            }
            if let Some(hook) = &hook {
                Self::append_subject_event(&txn, hook, pr, now_us)?;
            }
            txn.commit()?;
            Ok(review)
        })
        .await?
    }

    /// The latest-verdict counts of one PR, the PR author excluded
    /// (see [`tally`]).
    pub async fn review_summary(
        &self,
        pr: u64,
        pr_author: &str,
        head: &str,
    ) -> Result<ReviewCounts> {
        let reviews = self.list_reviews(pr).await?;
        Ok(tally(&reviews, pr_author, head))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The head tree hash the merge is about, and the one a push moved to.
    const HEAD: &str = "tree-a";
    const NEXT: &str = "tree-b";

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
        let a1 = store
            .add_comment(1, "ada", "first", 10, None)
            .await
            .unwrap();
        let b1 = store
            .add_comment(2, "bob", "other pr", 11, None)
            .await
            .unwrap();
        let a2 = store
            .add_comment(1, "bob", "  second  ", 12, None)
            .await
            .unwrap();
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
            .set_review(1, "ada", ReviewVerdict::ChangesRequested, HEAD, 10, None)
            .await
            .unwrap();
        store
            .set_review(1, "bob", ReviewVerdict::Approved, HEAD, 11, None)
            .await
            .unwrap();
        // ada re-reviews: the new verdict replaces the old one.
        let updated = store
            .set_review(1, "ada", ReviewVerdict::Approved, HEAD, 20, None)
            .await
            .unwrap();
        assert_eq!(updated.created_us, 20);

        let reviews = store.list_reviews(1).await.unwrap();
        assert_eq!(reviews.len(), 2, "one row per author");
        let ada = reviews.iter().find(|r| r.author == "ada").unwrap();
        assert_eq!(ada.verdict, ReviewVerdict::Approved);
        assert_eq!(ada.created_us, 20);
        assert_eq!(
            ada.head, HEAD,
            "the verdict carries the head it was cast on"
        );
        assert!(store.list_reviews(2).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_summary_counts_latest_verdicts_and_excludes_the_author() {
        let (_tmp, store) = store().await;
        store
            .set_review(1, "lab", ReviewVerdict::Approved, HEAD, 1, None)
            .await
            .unwrap();
        store
            .set_review(1, "ada", ReviewVerdict::Approved, HEAD, 2, None)
            .await
            .unwrap();
        store
            .set_review(1, "bob", ReviewVerdict::ChangesRequested, HEAD, 3, None)
            .await
            .unwrap();

        // lab is the PR author: the self-approval never counts.
        let counts = store.review_summary(1, "lab", HEAD).await.unwrap();
        assert_eq!(
            counts,
            ReviewCounts {
                approvals: 1,
                changes_requested: 1,
                stale: 0,
            }
        );
        // bob changes his mind: the latest verdict is the one counted.
        store
            .set_review(1, "bob", ReviewVerdict::Approved, HEAD, 4, None)
            .await
            .unwrap();
        let counts = store.review_summary(1, "lab", HEAD).await.unwrap();
        assert_eq!(counts.approvals, 2);
        assert_eq!(counts.changes_requested, 0);
        assert_eq!(counts.stale, 0);

        // The head moved: the approvals are still stored, but they count for
        // nothing on the new head and are reported as stale.
        let counts = store.review_summary(1, "lab", NEXT).await.unwrap();
        assert_eq!(counts.approvals, 0);
        assert_eq!(counts.stale, 2);
        assert_eq!(counts.changes_requested, 0);
        // A pre-field row (no head key) is stale too -- never counted for a
        // head it cannot name.
        let legacy = rmp_serde::to_vec_named(&serde_json::json!({
            "author": "ada",
            "verdict": "approved",
            "created_us": 5,
        }))
        .unwrap();
        let legacy_review: PrReview = rmp_serde::from_slice(&legacy).unwrap();
        let reviews = [legacy_review];
        assert_eq!(tally(&reviews, "lab", HEAD).stale, 1);
    }

    fn review(author: &str, verdict: ReviewVerdict) -> PrReview {
        review_at(author, verdict, HEAD)
    }

    fn review_at(author: &str, verdict: ReviewVerdict, head: &str) -> PrReview {
        PrReview {
            author: author.to_string(),
            verdict,
            head: head.to_string(),
            created_us: 0,
        }
    }

    #[test]
    fn test_gate_blocks_and_explains() {
        // required = 0 is no gate at all, whatever the verdicts.
        let gate = ReviewGate::evaluate(
            &[review("bob", ReviewVerdict::ChangesRequested)],
            "lab",
            HEAD,
            0,
            true,
        );
        assert!(gate.can_merge());
        assert!(gate.blocking.is_empty());

        // No reviews, one required.
        let gate = ReviewGate::evaluate(&[], "lab", HEAD, 1, true);
        assert!(!gate.can_merge());
        assert_eq!(gate.blocking, ["needs 1 more approval"]);

        // Two required, one approval: one still missing.
        let gate = ReviewGate::evaluate(
            &[review("ada", ReviewVerdict::Approved)],
            "lab",
            HEAD,
            2,
            true,
        );
        assert_eq!(gate.blocking, ["needs 1 more approval"]);

        // Three required, one approval.
        let gate = ReviewGate::evaluate(
            &[review("ada", ReviewVerdict::Approved)],
            "lab",
            HEAD,
            3,
            true,
        );
        assert_eq!(gate.blocking, ["needs 2 more approvals"]);

        // Enough approvals but one change request: blocked, and the
        // requester is named.
        let gate = ReviewGate::evaluate(
            &[
                review("ada", ReviewVerdict::Approved),
                review("bob", ReviewVerdict::ChangesRequested),
            ],
            "lab",
            HEAD,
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
            HEAD,
            1,
            true,
        );
        assert_eq!(gate.counts, ReviewCounts::default());
        assert_eq!(gate.blocking, ["needs 1 more approval"]);

        // A record written before creators were stamped cannot prove who its
        // creator is: with a requirement in force it is BLOCKED, never counted
        // on a client-supplied name.
        let gate = ReviewGate::evaluate(
            &[review("ada", ReviewVerdict::Approved)],
            "lab",
            HEAD,
            1,
            false,
        );
        assert!(!gate.can_merge());
        assert_eq!(
            gate.blocking,
            ["this pull request predates recorded creators; recreate it to use the gate"]
        );

        // The same record with no requirement is not gated at all.
        let gate = ReviewGate::evaluate(
            &[review("ada", ReviewVerdict::Approved)],
            "lab",
            HEAD,
            0,
            false,
        );
        assert!(gate.can_merge());
        // The passing case: no reasons at all.
        let gate = ReviewGate::evaluate(
            &[
                review("ada", ReviewVerdict::Approved),
                review("lab", ReviewVerdict::ChangesRequested),
            ],
            "lab",
            HEAD,
            1,
            true,
        );
        assert!(gate.can_merge());
    }

    /// An approval is bound to the head it was cast for: after the head
    /// moves, the old approval no longer counts, the gate explains that the
    /// head moved (instead of only "needs one more"), and a re-review on the
    /// new head opens it again.
    #[test]
    fn test_an_approval_counts_only_for_the_head_it_was_cast_on() {
        let reviews = [
            review_at("ada", ReviewVerdict::Approved, HEAD),
            review_at("bob", ReviewVerdict::Approved, HEAD),
        ];
        let gate = ReviewGate::evaluate(&reviews, "lab", HEAD, 2, true);
        assert!(gate.can_merge());
        assert_eq!(gate.counts.stale, 0);

        let gate = ReviewGate::evaluate(&reviews, "lab", NEXT, 2, true);
        assert!(!gate.can_merge());
        assert_eq!(gate.counts.approvals, 0);
        assert_eq!(gate.counts.stale, 2);
        assert_eq!(
            gate.blocking,
            [
                "head has moved: 2 approvals are for an older head",
                "needs 2 more approvals",
            ]
        );

        // One re-review on the new head: one stale approval goes, one counts.
        let reviews = [
            review_at("ada", ReviewVerdict::Approved, NEXT),
            review_at("bob", ReviewVerdict::Approved, HEAD),
        ];
        let gate = ReviewGate::evaluate(&reviews, "lab", NEXT, 2, true);
        assert_eq!(gate.counts.approvals, 1);
        assert_eq!(gate.counts.stale, 1);
        assert_eq!(
            gate.blocking,
            [
                "head has moved: 1 approval is for an older head",
                "needs 1 more approval",
            ]
        );

        // Enough current approvals WITH a stale extra: the stale one is
        // reported (the summary says why the number moved) but it must not
        // block a gate whose requirement is met.
        let reviews = [
            review_at("ada", ReviewVerdict::Approved, NEXT),
            review_at("bob", ReviewVerdict::Approved, NEXT),
            review_at("carol", ReviewVerdict::Approved, HEAD),
        ];
        let gate = ReviewGate::evaluate(&reviews, "lab", NEXT, 2, true);
        assert!(gate.can_merge(), "{:?}", gate.blocking);
        assert_eq!(gate.counts.stale, 1);
    }

    /// A change request is a veto: it keeps blocking after the head moves,
    /// whatever current approvals stand, until its requester re-reviews.
    #[test]
    fn test_a_change_request_keeps_blocking_after_the_head_moves() {
        let reviews = [
            review_at("bob", ReviewVerdict::ChangesRequested, HEAD),
            review_at("ada", ReviewVerdict::Approved, NEXT),
        ];
        let gate = ReviewGate::evaluate(&reviews, "lab", NEXT, 1, true);
        assert!(!gate.can_merge());
        assert_eq!(gate.counts.approvals, 1, "the current approval counts");
        assert_eq!(gate.counts.changes_requested, 1);
        assert_eq!(gate.counts.stale, 0, "a veto is not ignored");
        assert_eq!(gate.blocking, ["bob requested changes"]);

        // bob re-reviews on the current head: the veto is gone.
        let reviews = [
            review_at("bob", ReviewVerdict::Approved, NEXT),
            review_at("ada", ReviewVerdict::Approved, NEXT),
        ];
        let gate = ReviewGate::evaluate(&reviews, "lab", NEXT, 1, true);
        assert!(gate.can_merge());
        assert_eq!(gate.counts.stale, 0);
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
