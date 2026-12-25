//! PR-level review model (slice 3c): the comments, the review verdicts and
//! the inline discussion threads a pull request collects, redb-backed
//! exactly like `PrStore`, plus the ONE tally both the merge gate and the
//! console's summary read.
//!
//! Three tables:
//!
//! * `pr_comments`, key `(pr, seq)` — a per-PR sequence, so a comment list is
//!   one range read in posting order. The author is the connection
//!   identity's NAME (never a token), stamped by the caller.
//! * `pr_reviews`, key `(pr, author)` — one row per reviewer; a new verdict
//!   REPLACES the old one, so the table always holds each reviewer's LATEST
//!   verdict and "who approved" is a single read with no history walk.
//! * `pr_threads`, key `(pr, id)` — one discussion thread per row: an
//!   optional [`ThreadAnchor`] (the file and line the thread hangs on, bound
//!   to the head tree it was opened on) and its posts INLINE, oldest first,
//!   so a thread list is one range read and a reply is one read-modify-write.
//!   The id is per PR, allocated like a comment's sequence inside the write
//!   transaction. Whether a thread is outdated is DERIVED at read time by
//!   comparing its anchor's `head_tree` with the head the reader is looking
//!   at -- never stored, exactly as [`tally`] judges an approval against the
//!   head the merge is about.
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
//! The review and comment writes are also activity events (slice 6a): a
//! caller that hands `set_review` / `add_comment` an `EventHook` gets the
//! event appended in the SAME write transaction as the row --
//! `review.submitted` and `comment.created`, both on the subject
//! `merge_request:<repo>:<n>` titled with the request's own title, read
//! inside that transaction. The thread writes take one too: `thread.created`,
//! `thread.replied` and `thread.resolved` (or `thread.reopened` for an
//! unresolve) ride the same transaction as the thread row (`resolved` only
//! when the state actually changes -- an idempotent resolve appends nothing).
//!
//! A thread write states its own refusals ([`ReviewRefusal`]: a blank or
//! over-long post body, an anchor that cannot be located, or a cap reached --
//! a thread at [`MAX_THREAD_POSTS`] posts or a PR at [`MAX_THREADS_PER_PR`]
//! threads); the RPC lane maps those to INVALID_PARAMS with the message. A
//! user delete cascades here too (`clear_threads_in`): the deleted identity's
//! posts go from every thread, any thread it had resolved is reopened, and a
//! thread whose opening post is gone is deleted whole.

use serde::{Deserialize, Serialize};
use std::ops::Bound;
use std::sync::Arc;

use redb::{ReadableDatabase, ReadableTable, TableDefinition};

use crate::error::Result;

use super::{
    event_store::{merge_request_subject, EventHook, EventStore},
    pr_store::PrStore,
};

const PR_COMMENTS: TableDefinition<(u64, u64), &[u8]> = TableDefinition::new("pr_comments");
const PR_REVIEWS: TableDefinition<(u64, &str), &[u8]> = TableDefinition::new("pr_reviews");
const PR_THREADS: TableDefinition<(u64, u64), &[u8]> = TableDefinition::new("pr_threads");

/// The largest comment or thread-post body stored (UTF-8 bytes, after
/// trimming). One cap for the comment and thread lanes: a body that cannot be
/// stored is refused, never silently truncated.
pub const MAX_COMMENT_BYTES: usize = 16 * 1024;

/// The largest anchor `line_text` stored (UTF-8 bytes). A source line can be
/// arbitrarily long; the text is display-only (an anchor is identified by its
/// path, lines and head tree), so it is truncated on a char boundary rather
/// than refused.
pub const MAX_LINE_TEXT_BYTES: usize = 1024;

/// The largest number of posts one thread holds; a reply past it is refused.
/// Bounds the whole-row rewrite a reply does (the row is one value).
pub const MAX_THREAD_POSTS: usize = 200;

/// The largest number of threads one PR holds; a create past it is refused.
pub const MAX_THREADS_PER_PR: usize = 500;

/// The page size `prs.threads.list` answers when the caller names none.
/// One page is a bounded read: the store decodes at most `limit + 1` rows
/// (the probe row that proves a next page), never the whole PR.
pub const DEFAULT_THREADS_LIMIT: usize = 50;

/// The largest page `prs.threads.list` answers; a bigger (or a zero) limit
/// is refused before the store is read. A page of threads carries its posts
/// inline, so the ceiling bounds the answer: 200 threads x the recent-posts
/// window ([`THREAD_RECENT_POSTS`]) x [`MAX_COMMENT_BYTES`].
pub const MAX_THREADS_LIMIT: usize = 200;

/// How many posts a thread carries in a `prs.threads.list` answer: the
/// NEWEST posts by `seq`, oldest first within the window. A thread holds
/// at most [`MAX_THREAD_POSTS`] posts, so the list's worst case per thread
/// is this window, not the whole row; `prs.threads.get` answers the rest.
pub const THREAD_RECENT_POSTS: usize = 20;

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

/// One post inside a review thread (the opening post has `seq == 1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/pr_post.ts")]
pub struct PrPost {
    /// Per-thread sequence, from 1, in posting order.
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

/// Where a review thread hangs: a path and the 1-based line on the base side
/// (`old_line`) and/or the head side (`new_line`). The link to a head is
/// `head_tree`, the head workspace tip's SNAPSHOT TREE hash -- the same
/// identity `PrReview.head` stores. Outdated is DERIVED at read time by
/// comparing `head_tree` with the head the reader is viewing (never stored),
/// exactly as [`tally`] ignores an approval cast on another head.
///
/// Invariant: at least one line is `Some` -- a deletion names only
/// `old_line`, an addition only `new_line`, a context line both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/thread_anchor.ts")]
pub struct ThreadAnchor {
    /// The changed path, repo-relative (the diff's own path spelling).
    pub path: String,
    /// Base-side line, 1-based; `None` for an addition.
    #[serde(default)]
    pub old_line: Option<u32>,
    /// Head-side line, 1-based; `None` for a deletion.
    #[serde(default)]
    pub new_line: Option<u32>,
    /// The head workspace tip's snapshot TREE hash the thread was opened on.
    /// `serde(default)` keeps a row written before this field readable; its
    /// empty value matches no live head, so it reads as outdated (fail
    /// closed).
    #[serde(default)]
    pub head_tree: String,
    /// The commented line's text at anchor time, so an outdated thread can
    /// still show what it pointed at. Optional on the wire and display-only:
    /// DERIVED by the server from the anchor's own side of the diff pair
    /// when the thread is created (the request's own copy is ignored), and
    /// trimmed and capped by the store. Empty when the line could not be
    /// read, and on a row written before it was derived. Never verified.
    #[serde(default)]
    pub line_text: String,
}

/// One review discussion on a pull request: an optional anchor (`None` =
/// PR-level thread) and its posts, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/pr_thread.ts")]
pub struct PrThread {
    /// Per-PR id, from 1, in creation order.
    #[ts(type = "number")]
    pub id: u64,
    /// Where the thread hangs; `None` = a PR-level thread.
    #[serde(default)]
    pub anchor: Option<ThreadAnchor>,
    /// The posts, oldest first. `seq` orders them and stays monotonic across
    /// removals: a deleted post leaves a gap, never a renumber.
    #[serde(default)]
    pub posts: Vec<PrPost>,
    /// The identity name that resolved the thread; `None` = open.
    #[serde(default)]
    pub resolved_by: Option<String>,
    /// Unix microseconds of the resolve; `None` = open.
    #[serde(default)]
    #[ts(type = "number | null")]
    pub resolved_us: Option<i64>,
    /// Unix microseconds at creation.
    #[ts(type = "number")]
    pub created_us: i64,
}

/// One thread as a `prs.threads.list` answer carries it: every field of
/// the stored [`PrThread`] with the posts cut to the newest
/// [`THREAD_RECENT_POSTS`] (oldest first within the window), and
/// `posts_truncated` saying whether anything was cut. The stored row is
/// unchanged and the single-thread reads (`prs.threads.get`, reply,
/// resolve) still answer the FULL [`PrThread`]; this is the list's shape
/// only, so a 500-thread PR never serialises every post it holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_thread_summary.ts"
)]
pub struct PrThreadSummary {
    /// Per-PR id, from 1, in creation order.
    #[ts(type = "number")]
    pub id: u64,
    /// Where the thread hangs; `None` = a PR-level thread.
    #[serde(default)]
    pub anchor: Option<ThreadAnchor>,
    /// The newest [`THREAD_RECENT_POSTS`] posts at most, oldest first.
    #[serde(default)]
    pub posts: Vec<PrPost>,
    /// The identity name that resolved the thread; `None` = open.
    #[serde(default)]
    pub resolved_by: Option<String>,
    /// Unix microseconds of the resolve; `None` = open.
    #[serde(default)]
    #[ts(type = "number | null")]
    pub resolved_us: Option<i64>,
    /// Unix microseconds at creation.
    #[ts(type = "number")]
    pub created_us: i64,
    /// `true` when the thread holds more posts than the window shows:
    /// `prs.threads.get` answers all of them.
    pub posts_truncated: bool,
}

impl From<&PrThread> for PrThreadSummary {
    /// The recent-posts window: the newest [`THREAD_RECENT_POSTS`] posts
    /// by position, oldest first, and whether the row held more.
    fn from(thread: &PrThread) -> Self {
        let skip = thread.posts.len().saturating_sub(THREAD_RECENT_POSTS);
        PrThreadSummary {
            id: thread.id,
            anchor: thread.anchor.clone(),
            posts: thread.posts[skip..].to_vec(),
            resolved_by: thread.resolved_by.clone(),
            resolved_us: thread.resolved_us,
            created_us: thread.created_us,
            posts_truncated: skip > 0,
        }
    }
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

/// A refusal a thread write states itself: a blank or over-long post body, an
/// anchor that cannot be located (empty path, no line, a 0 line), or a cap
/// reached (a thread at [`MAX_THREAD_POSTS`] posts, a PR at
/// [`MAX_THREADS_PER_PR`] threads). The message is the caller-facing reason;
/// the RPC lane turns it into INVALID_PARAMS with this text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ReviewRefusal(pub String);

/// The caller-facing message when a store failure is a [`ReviewRefusal`];
/// `None` means a storage fault that belongs in the server log, not the wire.
pub fn refusal_message(error: &anyhow::Error) -> Option<String> {
    error
        .downcast_ref::<ReviewRefusal>()
        .map(|ReviewRefusal(message)| message.clone())
}

/// The stored spelling of a thread post body: trimmed, non-empty, at most
/// [`MAX_COMMENT_BYTES`] -- the comment rule exactly.
fn canonical_post_body(raw: &str) -> std::result::Result<String, ReviewRefusal> {
    let body = raw.trim();
    if body.is_empty() {
        return Err(ReviewRefusal("post body must not be empty".to_string()));
    }
    if body.len() > MAX_COMMENT_BYTES {
        return Err(ReviewRefusal(format!(
            "post body is {} bytes; at most {MAX_COMMENT_BYTES} are stored",
            body.len()
        )));
    }
    Ok(body.to_string())
}

/// Canonicalise a thread anchor: the trimmed path must be non-empty (a
/// thread with no path can never be located), the 1-based lines must not be
/// zero, and at least one of `old_line` / `new_line` must name a line.
fn canonical_anchor(anchor: ThreadAnchor) -> std::result::Result<ThreadAnchor, ReviewRefusal> {
    let path = anchor.path.trim();
    if path.is_empty() {
        return Err(ReviewRefusal(
            "thread anchor path must not be empty".to_string(),
        ));
    }
    if anchor.old_line.is_none() && anchor.new_line.is_none() {
        return Err(ReviewRefusal(
            "thread anchor must name at least one line".to_string(),
        ));
    }
    if anchor.old_line == Some(0) || anchor.new_line == Some(0) {
        return Err(ReviewRefusal(
            "thread anchor line numbers start at 1".to_string(),
        ));
    }
    let line_text = cap_line_text(&anchor.line_text);
    Ok(ThreadAnchor {
        path: path.to_string(),
        line_text,
        ..anchor
    })
}

/// The stored form of `line_text`: trimmed, at most [`MAX_LINE_TEXT_BYTES`]
/// bytes, cut on a char boundary. Display-only. The ONE rule for the text:
/// the server applies it to the line it derives for a new anchor
/// (`prs.threads.create`) and the store applies it again when the row is
/// written; the second pass changes nothing on an already-capped text.
pub(crate) fn cap_line_text(raw: &str) -> String {
    let text = raw.trim();
    if text.len() <= MAX_LINE_TEXT_BYTES {
        return text.to_string();
    }
    let mut end = MAX_LINE_TEXT_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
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
        txn.open_table(PR_THREADS)?;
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

    /// Remove every trace of the named identity from every thread, inside the
    /// same caller's write transaction -- the thread half of a user delete:
    /// its posts go from every thread, and any thread it had RESOLVED is
    /// reopened (`resolved_by` / `resolved_us` cleared; a deleted identity's
    /// name must not linger as a resolver). A thread whose OPENING post
    /// (`seq` 1) is gone is deleted whole; any other thread keeps its
    /// remaining posts with their `seq` gaps (`seq` orders the posts, it is
    /// not a counter). Returns how many thread rows changed: one per thread
    /// deleted whole or rewritten.
    pub(crate) fn clear_threads_in(txn: &redb::WriteTransaction, name: &str) -> Result<u32> {
        let mut table = txn.open_table(PR_THREADS)?;
        let mut doomed: Vec<(u64, u64)> = Vec::new();
        let mut rewritten: Vec<(u64, u64, Vec<u8>)> = Vec::new();
        for entry in table.iter()? {
            let (key, value) = entry?;
            let (pr, id) = key.value();
            let mut thread: PrThread = rmp_serde::from_slice(value.value())?;
            let authored = thread.posts.iter().any(|post| post.author == name);
            let resolved = thread.resolved_by.as_deref() == Some(name);
            if !authored && !resolved {
                continue;
            }
            if thread
                .posts
                .iter()
                .any(|post| post.seq == 1 && post.author == name)
            {
                doomed.push((pr, id));
            } else {
                if authored {
                    thread.posts.retain(|post| post.author != name);
                }
                if resolved {
                    thread.resolved_by = None;
                    thread.resolved_us = None;
                }
                let data = rmp_serde::to_vec_named(&thread)?;
                rewritten.push((pr, id, data));
            }
        }
        let changed = doomed.len() + rewritten.len();
        // Collect first, mutate after: a removal or write during an open
        // iteration would invalidate the cursor.
        for (pr, id) in &doomed {
            table.remove((*pr, *id))?;
        }
        for (pr, id, data) in &rewritten {
            table.insert((*pr, *id), data.as_slice())?;
        }
        Ok(changed as u32)
    }

    /// Every thread of one PR, ordered by id (creation order): one range read
    /// over the PR's key prefix. The store's whole-list read (its tests and
    /// the cascade); the RPC lane reads through [`Self::list_threads_page`]
    /// so a 500-thread PR is never decoded for one answer.
    pub async fn list_threads(&self, pr: u64) -> Result<Vec<PrThread>> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let table = txn.open_table(PR_THREADS)?;
            let mut threads = Vec::new();
            for entry in table.range((pr, 0)..=(pr, u64::MAX))? {
                let (_, value) = entry?;
                threads.push(rmp_serde::from_slice(value.value())?);
            }
            Ok(threads)
        })
        .await?
    }

    /// One page of a PR's threads, ordered by id: at most `limit` rows
    /// with `id > after` (`None` = from the first), plus the cursor the next
    /// page starts at -- the page's last id when more rows follow, `None`
    /// at the end. ONE range read that touches at most `limit + 1` rows and
    /// decodes at most `limit`: the row past the page only proves the next
    /// cursor; its value is never decoded. `limit` must be at least 1 (the
    /// RPC lane validates it).
    pub async fn list_threads_page(
        &self,
        pr: u64,
        after: Option<u64>,
        limit: usize,
    ) -> Result<(Vec<PrThread>, Option<u64>)> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let table = txn.open_table(PR_THREADS)?;
            // Exclusive start: the cursor names the last row the previous
            // page returned, so the scan opens on the first id past it
            // (ids start at 1, so an absent cursor opens on the first row).
            let mut threads: Vec<PrThread> = Vec::with_capacity(limit);
            let mut more = false;
            let range = (
                Bound::Excluded((pr, after.unwrap_or(0))),
                Bound::Included((pr, u64::MAX)),
            );
            for entry in table.range(range)? {
                let (_, value) = entry?;
                if threads.len() == limit {
                    // The probe row: one past the page proves more exist.
                    // Its guard is held, its value is never decoded.
                    more = true;
                    break;
                }
                threads.push(rmp_serde::from_slice(value.value())?);
            }
            let next = if more {
                threads.last().map(|thread| thread.id)
            } else {
                None
            };
            Ok((threads, next))
        })
        .await?
    }

    /// One thread of a PR by id, with ALL its posts; `None` = no such
    /// thread. One key read, so the single-thread lane answers the whole
    /// row (bounded by [`MAX_THREAD_POSTS`]) whatever the list windowed.
    pub async fn get_thread(&self, pr: u64, id: u64) -> Result<Option<PrThread>> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let table = txn.open_table(PR_THREADS)?;
            match table.get((pr, id))? {
                Some(guard) => Ok(Some(rmp_serde::from_slice(guard.value())?)),
                None => Ok(None),
            }
        })
        .await?
    }

    /// Open a review thread on a PR: the opening post is `seq` 1 and the
    /// thread id is the PR's next sequential id, allocated INSIDE the write
    /// transaction so concurrent creates cannot collide. `anchor` is `None`
    /// for a PR-level thread; a given anchor is validated and its path
    /// trimmed (see [`ThreadAnchor`]). The body follows the comment rule
    /// exactly: trimmed, non-empty, at most [`MAX_COMMENT_BYTES`]. Refused
    /// once the PR holds [`MAX_THREADS_PER_PR`] threads (nothing written, no
    /// id consumed). With a hook, the `thread.created` event rides the same
    /// transaction.
    pub async fn create_thread(
        &self,
        pr: u64,
        author: &str,
        anchor: Option<ThreadAnchor>,
        body: &str,
        now_us: i64,
        hook: Option<EventHook>,
    ) -> Result<PrThread> {
        let anchor = match anchor {
            Some(anchor) => Some(canonical_anchor(anchor)?),
            None => None,
        };
        let body = canonical_post_body(body)?;
        let author = author.to_string();
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let thread = {
                let mut table = txn.open_table(PR_THREADS)?;
                // One pass over the PR's rows: the last id is the next one, and
                // the row count is the per-PR cap check.
                let mut last_id: Option<u64> = None;
                let mut count: usize = 0;
                for entry in table.range((pr, 0)..=(pr, u64::MAX))? {
                    let (key, _) = entry?;
                    last_id = Some(key.value().1);
                    count += 1;
                }
                if count >= MAX_THREADS_PER_PR {
                    return Err(ReviewRefusal(format!(
                        "this pull request already has {count} threads; at most {MAX_THREADS_PER_PR} are stored"
                    ))
                    .into());
                }
                let next = last_id.map(|id| id + 1).unwrap_or(1);
                let thread = PrThread {
                    id: next,
                    anchor,
                    posts: vec![PrPost {
                        seq: 1,
                        author,
                        body,
                        created_us: now_us,
                    }],
                    resolved_by: None,
                    resolved_us: None,
                    created_us: now_us,
                };
                let data = rmp_serde::to_vec_named(&thread)?;
                table.insert((pr, next), data.as_slice())?;
                thread
            };
            if let Some(hook) = &hook {
                Self::append_subject_event(&txn, hook, pr, now_us)?;
            }
            txn.commit()?;
            Ok(thread)
        })
        .await?
    }

    /// Append a post to a thread, allocating the thread's next sequence
    /// INSIDE the write transaction (the highest stored `seq` + 1, so a gap
    /// left by a removal is never reused). The body follows the same rule as
    /// [`create_thread`]. `None` = no thread by that id on the PR, in which
    /// case nothing is written. A reply never auto-unresolves the thread, and
    /// is refused once the thread holds [`MAX_THREAD_POSTS`] posts (nothing
    /// written, no seq consumed). With a hook, the `thread.replied` event
    /// rides the same transaction.
    pub async fn reply(
        &self,
        pr: u64,
        id: u64,
        author: &str,
        body: &str,
        now_us: i64,
        hook: Option<EventHook>,
    ) -> Result<Option<PrThread>> {
        let body = canonical_post_body(body)?;
        let author = author.to_string();
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let updated = {
                let mut table = txn.open_table(PR_THREADS)?;
                let Some(guard) = table.get((pr, id))? else {
                    return Ok(None);
                };
                let mut thread: PrThread = rmp_serde::from_slice(guard.value())?;
                drop(guard);
                if thread.posts.len() >= MAX_THREAD_POSTS {
                    return Err(ReviewRefusal(format!(
                        "this thread already has {} posts; at most {MAX_THREAD_POSTS} are stored",
                        thread.posts.len()
                    ))
                    .into());
                }
                let seq = thread.posts.iter().map(|post| post.seq).max().unwrap_or(0) + 1;
                thread.posts.push(PrPost {
                    seq,
                    author,
                    body,
                    created_us: now_us,
                });
                let data = rmp_serde::to_vec_named(&thread)?;
                table.insert((pr, id), data.as_slice())?;
                thread
            };
            if let Some(hook) = &hook {
                Self::append_subject_event(&txn, hook, pr, now_us)?;
            }
            txn.commit()?;
            Ok(Some(updated))
        })
        .await?
    }

    /// Resolve or unresolve a thread: resolving records `resolved_by` = the
    /// identity name `by` and `resolved_us`; unresolving clears both. The
    /// call is idempotent: a thread already in the requested state keeps its
    /// stored resolver and timestamp. `None` = no thread by that id on the
    /// PR, nothing written. With a hook, the `thread.resolved` (or, for
    /// `resolved == false`, `thread.reopened`) event rides the same
    /// transaction -- only when the state actually changed; an
    /// idempotent resolve writes no row and appends no event.
    pub async fn resolve_thread(
        &self,
        pr: u64,
        id: u64,
        resolved: bool,
        by: &str,
        now_us: i64,
        hook: Option<EventHook>,
    ) -> Result<Option<PrThread>> {
        let by = by.to_string();
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let (updated, changed) = {
                let mut table = txn.open_table(PR_THREADS)?;
                let Some(guard) = table.get((pr, id))? else {
                    return Ok(None);
                };
                let mut thread: PrThread = rmp_serde::from_slice(guard.value())?;
                drop(guard);
                let is_resolved = thread.resolved_by.is_some() || thread.resolved_us.is_some();
                if resolved == is_resolved {
                    (thread, false)
                } else {
                    if resolved {
                        thread.resolved_by = Some(by);
                        thread.resolved_us = Some(now_us);
                    } else {
                        thread.resolved_by = None;
                        thread.resolved_us = None;
                    }
                    let data = rmp_serde::to_vec_named(&thread)?;
                    table.insert((pr, id), data.as_slice())?;
                    (thread, true)
                }
            };
            if let Some(hook) = hook.as_ref().filter(|_| changed) {
                Self::append_subject_event(&txn, hook, pr, now_us)?;
            }
            txn.commit()?;
            Ok(Some(updated))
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

    fn line_anchor(path: &str, old_line: Option<u32>, new_line: Option<u32>) -> ThreadAnchor {
        ThreadAnchor {
            path: path.to_string(),
            old_line,
            new_line,
            head_tree: HEAD.to_string(),
            line_text: "let x = 1;".to_string(),
        }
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

    #[tokio::test]
    async fn test_thread_roundtrip_lists_anchor_and_posts_in_order() {
        let (_tmp, store) = store().await;
        let context = line_anchor("src/lib.rs", Some(3), Some(4));
        let t1 = store
            .create_thread(1, "ada", Some(context.clone()), "  first look  ", 10, None)
            .await
            .unwrap();
        assert_eq!(t1.id, 1);
        assert_eq!(t1.anchor.as_ref(), Some(&context));
        assert_eq!(t1.posts.len(), 1);
        assert_eq!(t1.posts[0].seq, 1);
        assert_eq!(t1.posts[0].author, "ada");
        assert_eq!(t1.posts[0].body, "first look", "the body is trimmed");
        assert_eq!(t1.posts[0].created_us, 10);
        assert_eq!(t1.created_us, 10);
        assert_eq!((t1.resolved_by.as_deref(), t1.resolved_us), (None, None));

        let t2 = store
            .create_thread(1, "bob", None, "pr-level question", 11, None)
            .await
            .unwrap();
        assert_eq!(t2.id, 2);
        assert_eq!(t2.anchor, None, "no anchor = a PR-level thread");
        let other = store
            .create_thread(
                2,
                "carol",
                Some(line_anchor("src/a.rs", None, Some(1))),
                "other pr",
                12,
                None,
            )
            .await
            .unwrap();
        assert_eq!(other.id, 1, "thread ids are per PR");

        let r1 = store
            .reply(1, 1, "bob", "  reply one  ", 20, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(r1.posts.len(), 2);
        assert_eq!(
            r1.posts[1],
            PrPost {
                seq: 2,
                author: "bob".to_string(),
                body: "reply one".to_string(),
                created_us: 20,
            }
        );
        let r2 = store
            .reply(1, 1, "ada", "reply two", 30, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            r2.posts
                .iter()
                .map(|p| (p.seq, p.author.as_str(), p.body.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (1, "ada", "first look"),
                (2, "bob", "reply one"),
                (3, "ada", "reply two"),
            ]
        );

        let listed = store.list_threads(1).await.unwrap();
        assert_eq!(listed, vec![r2, t2], "ordered by id; replies persisted");
        assert_eq!(store.list_threads(2).await.unwrap(), vec![other.clone()]);
        assert!(store.list_threads(999).await.unwrap().is_empty());

        // An unknown thread id (on this or another PR) is None and writes
        // nothing.
        assert!(store
            .reply(1, 999, "bob", "nowhere", 40, None)
            .await
            .unwrap()
            .is_none());
        assert!(store
            .reply(2, 2, "bob", "nowhere", 41, None)
            .await
            .unwrap()
            .is_none());
        assert_eq!(store.list_threads(2).await.unwrap(), vec![other]);
    }

    #[tokio::test]
    async fn test_thread_rows_without_optional_fields_still_decode_and_list() {
        let (_tmp, store) = store().await;
        let fresh = store
            .create_thread(1, "ada", None, "fresh", 1, None)
            .await
            .unwrap();
        assert_eq!(fresh.id, 1);

        // A row in the shape an older build would have written: no posts, no
        // resolution fields, and an anchor without head_tree / line_text.
        let legacy = rmp_serde::to_vec_named(&serde_json::json!({
            "id": 7,
            "anchor": { "path": "src/lib.rs", "new_line": 9 },
            "created_us": 5,
        }))
        .unwrap();
        {
            let txn = store.db.begin_write().unwrap();
            {
                let mut table = txn.open_table(PR_THREADS).unwrap();
                table.insert((1, 7), legacy.as_slice()).unwrap();
            }
            txn.commit().unwrap();
        }

        let listed = store.list_threads(1).await.unwrap();
        assert_eq!(listed.len(), 2, "the old-shape row must not break the list");
        assert_eq!(listed[0], fresh);
        let old = &listed[1];
        assert_eq!(old.id, 7);
        assert_eq!(
            old.anchor,
            Some(ThreadAnchor {
                path: "src/lib.rs".to_string(),
                old_line: None,
                new_line: Some(9),
                head_tree: String::new(),
                line_text: String::new(),
            }),
            "serde defaults fill the absent anchor fields (empty head_tree = outdated)"
        );
        assert!(old.posts.is_empty());
        assert_eq!((old.resolved_by.as_deref(), old.resolved_us), (None, None));
        assert_eq!(old.created_us, 5);
        // The next id allocates past the stored max, legacy row included.
        let next = store
            .create_thread(1, "bob", None, "next", 2, None)
            .await
            .unwrap();
        assert_eq!(next.id, 8);
    }

    #[tokio::test]
    async fn test_thread_ids_and_post_seqs_allocate_inside_the_write_transaction() {
        let (_tmp, store) = store().await;
        let a = store
            .create_thread(1, "ada", None, "one", 1, None)
            .await
            .unwrap();
        let b = store
            .create_thread(1, "bob", None, "two", 2, None)
            .await
            .unwrap();
        assert_eq!((a.id, b.id), (1, 2));

        // Two creates racing on the same PR: redb serialises the write
        // transactions, so both ids are distinct and consecutive.
        let (c, d) = tokio::join!(
            store.create_thread(1, "carol", None, "three", 3, None),
            store.create_thread(1, "dave", None, "four", 4, None),
        );
        let mut ids = vec![a.id, b.id, c.unwrap().id, d.unwrap().id];
        ids.sort_unstable();
        assert_eq!(ids, vec![1, 2, 3, 4]);

        let replied = store
            .reply(1, 2, "carol", "first reply", 5, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            replied.posts.iter().map(|p| p.seq).collect::<Vec<_>>(),
            vec![1, 2]
        );
        let replied = store
            .reply(1, 2, "dave", "second reply", 6, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            replied.posts.iter().map(|p| p.seq).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        // Each thread's sequence is its own: thread 1 still has only seq 1.
        assert_eq!(store.list_threads(1).await.unwrap()[0].posts.len(), 1);
    }

    #[tokio::test]
    async fn test_resolve_records_resolver_is_idempotent_and_reply_does_not_unresolve() {
        let (_tmp, store) = store().await;
        let thread = store
            .create_thread(
                1,
                "ada",
                Some(line_anchor("src/lib.rs", Some(1), Some(1))),
                "question",
                1,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            (thread.resolved_by.as_deref(), thread.resolved_us),
            (None, None)
        );

        let resolved = store
            .resolve_thread(1, thread.id, true, "bob", 5, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(resolved.resolved_by.as_deref(), Some("bob"));
        assert_eq!(resolved.resolved_us, Some(5));

        // Already resolved: a no-op -- the first resolver and timestamp stand.
        let again = store
            .resolve_thread(1, thread.id, true, "carol", 6, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(again.resolved_by.as_deref(), Some("bob"));
        assert_eq!(again.resolved_us, Some(5));

        // A reply never auto-unresolves.
        let replied = store
            .reply(1, thread.id, "ada", "follow-up", 7, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(replied.posts.len(), 2);
        assert_eq!(replied.resolved_by.as_deref(), Some("bob"));
        assert_eq!(replied.resolved_us, Some(5));

        // Unresolve clears both; unresolving an open thread is a no-op too.
        let open = store
            .resolve_thread(1, thread.id, false, "carol", 8, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (open.resolved_by.as_deref(), open.resolved_us),
            (None, None)
        );
        let still_open = store
            .resolve_thread(1, thread.id, false, "dave", 9, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (still_open.resolved_by.as_deref(), still_open.resolved_us),
            (None, None)
        );

        // Unknown thread / unknown PR writes nothing.
        assert!(store
            .resolve_thread(1, 99, true, "bob", 10, None)
            .await
            .unwrap()
            .is_none());
        assert!(store
            .resolve_thread(2, thread.id, true, "bob", 11, None)
            .await
            .unwrap()
            .is_none());
        assert!(store.list_threads(2).await.unwrap().is_empty());
        let stored = store.list_threads(1).await.unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].posts.len(), 2);
        assert_eq!(stored[0].resolved_by, None);
    }

    #[tokio::test]
    async fn test_anchor_invariant_and_path_are_validated() {
        let (_tmp, store) = store().await;
        let context = store
            .create_thread(
                1,
                "ada",
                Some(line_anchor("src/lib.rs", Some(3), Some(4))),
                "context",
                1,
                None,
            )
            .await
            .unwrap();
        let deletion = store
            .create_thread(
                1,
                "ada",
                Some(line_anchor("src/lib.rs", Some(5), None)),
                "deletion",
                2,
                None,
            )
            .await
            .unwrap();
        let addition = store
            .create_thread(
                1,
                "ada",
                Some(line_anchor("src/lib.rs", None, Some(6))),
                "addition",
                3,
                None,
            )
            .await
            .unwrap();
        let context = context.anchor.unwrap();
        assert_eq!((context.old_line, context.new_line), (Some(3), Some(4)));
        let deletion = deletion.anchor.unwrap();
        assert_eq!((deletion.old_line, deletion.new_line), (Some(5), None));
        let addition = addition.anchor.unwrap();
        assert_eq!((addition.old_line, addition.new_line), (None, Some(6)));

        // Neither line: refused.
        let error = store
            .create_thread(
                1,
                "ada",
                Some(line_anchor("src/lib.rs", None, None)),
                "no line",
                4,
                None,
            )
            .await
            .unwrap_err();
        assert!(refusal_message(&error)
            .unwrap()
            .contains("at least one line"));

        // Empty / blank path: refused -- a thread with no path can never be
        // located.
        for path in ["", "  \t"] {
            let error = store
                .create_thread(
                    1,
                    "ada",
                    Some(line_anchor(path, Some(1), None)),
                    "no path",
                    5,
                    None,
                )
                .await
                .unwrap_err();
            assert!(
                refusal_message(&error).unwrap().contains("path"),
                "{path:?}"
            );
        }

        // Zero is not a 1-based line.
        let error = store
            .create_thread(
                1,
                "ada",
                Some(line_anchor("src/lib.rs", Some(0), None)),
                "zero",
                6,
                None,
            )
            .await
            .unwrap_err();
        assert!(refusal_message(&error).unwrap().contains("start at 1"));
        let error = store
            .create_thread(
                1,
                "ada",
                Some(line_anchor("src/lib.rs", None, Some(0))),
                "zero on the new side",
                6,
                None,
            )
            .await
            .unwrap_err();
        assert!(refusal_message(&error).unwrap().contains("start at 1"));

        // The path is stored trimmed.
        let trimmed = store
            .create_thread(
                1,
                "ada",
                Some(line_anchor("  src/trimmed.rs  ", None, Some(2))),
                "trimmed path",
                7,
                None,
            )
            .await
            .unwrap();
        assert_eq!(trimmed.anchor.as_ref().unwrap().path, "src/trimmed.rs");

        // PR-level thread (no anchor) is allowed.
        let root = store
            .create_thread(1, "ada", None, "pr-level", 8, None)
            .await
            .unwrap();
        assert_eq!(root.anchor, None);

        // The refused writes neither stored rows nor consumed ids.
        let listed = store.list_threads(1).await.unwrap();
        assert_eq!(listed.len(), 5);
        assert_eq!(
            listed.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![1, 2, 3, 4, 5]
        );
    }

    #[tokio::test]
    async fn test_thread_body_follows_the_comment_rule_exactly() {
        let (_tmp, store) = store().await;
        let thread = store
            .create_thread(1, "ada", None, "opening", 1, None)
            .await
            .unwrap();
        for text in ["", "   \n\t"] {
            let error = store
                .create_thread(1, "ada", None, text, 2, None)
                .await
                .unwrap_err();
            assert!(refusal_message(&error)
                .unwrap()
                .contains("must not be empty"));
            let error = store
                .reply(1, thread.id, "bob", text, 3, None)
                .await
                .unwrap_err();
            assert!(refusal_message(&error)
                .unwrap()
                .contains("must not be empty"));
        }
        let over = "x".repeat(MAX_COMMENT_BYTES + 1);
        for error in [
            store
                .create_thread(1, "ada", None, &over, 4, None)
                .await
                .unwrap_err(),
            store
                .reply(1, thread.id, "bob", &over, 5, None)
                .await
                .unwrap_err(),
        ] {
            let message = refusal_message(&error).unwrap();
            assert!(message.contains("at most"), "{message}");
            assert!(message.contains("16384"), "{message}");
        }
        // Exactly at the cap is accepted whole, for both create and reply.
        let at_cap = "y".repeat(MAX_COMMENT_BYTES);
        let at_cap_thread = store
            .create_thread(1, "ada", None, &at_cap, 6, None)
            .await
            .unwrap();
        assert_eq!(at_cap_thread.posts[0].body.len(), MAX_COMMENT_BYTES);
        let replied = store
            .reply(1, thread.id, "bob", &at_cap, 7, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(replied.posts.last().unwrap().body.len(), MAX_COMMENT_BYTES);
        // No refused body was stored.
        let listed = store.list_threads(1).await.unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].posts.len(), 2);
    }

    #[tokio::test]
    async fn test_clear_threads_in_removes_posts_and_deletes_whole_threads() {
        let (_tmp, store) = store().await;
        // Thread 1: ada opens, bob replies, ada replies again -> ada's root
        // removal deletes the whole thread (bob's post goes with it).
        let t1 = store
            .create_thread(
                1,
                "ada",
                Some(line_anchor("src/a.rs", Some(1), Some(1))),
                "root",
                1,
                None,
            )
            .await
            .unwrap();
        store
            .reply(1, t1.id, "bob", "bob post", 2, None)
            .await
            .unwrap();
        store
            .reply(1, t1.id, "ada", "ada again", 3, None)
            .await
            .unwrap();
        // Thread 2: bob opens, ada replies -> keeps bob's root.
        let t2 = store
            .create_thread(1, "bob", None, "bob root", 4, None)
            .await
            .unwrap();
        store
            .reply(1, t2.id, "ada", "ada reply", 5, None)
            .await
            .unwrap();
        // Thread 3: carol only -> untouched.
        let t3 = store
            .create_thread(1, "carol", None, "carol root", 6, None)
            .await
            .unwrap();
        let t3 = store
            .reply(1, t3.id, "carol", "carol reply", 7, None)
            .await
            .unwrap()
            .unwrap();
        // PR 2 thread: bob opens, ada replies -> rewritten too.
        let other = store
            .create_thread(2, "bob", None, "other root", 8, None)
            .await
            .unwrap();
        store
            .reply(2, other.id, "ada", "ada on pr 2", 9, None)
            .await
            .unwrap();

        let txn = store.db.begin_write().unwrap();
        let changed = ReviewStore::clear_threads_in(&txn, "ada").unwrap();
        txn.commit().unwrap();

        // One return per affected THREAD row (deleted or rewritten), not per
        // removed post: thread 1 deleted, thread 2 and the PR 2 thread
        // rewritten; thread 3 untouched.
        assert_eq!(changed, 3);

        let listed = store.list_threads(1).await.unwrap();
        assert_eq!(
            listed.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![2, 3],
            "the rootless thread 1 is gone"
        );
        assert_eq!(
            listed[0]
                .posts
                .iter()
                .map(|p| (p.seq, p.author.as_str()))
                .collect::<Vec<_>>(),
            vec![(1, "bob")],
            "ada's reply was removed from bob's thread"
        );
        assert_eq!(listed[1], t3, "a thread with no posts by ada is untouched");
        let pr2 = store.list_threads(2).await.unwrap();
        assert_eq!(pr2.len(), 1);
        assert_eq!(
            pr2[0]
                .posts
                .iter()
                .map(|p| p.author.as_str())
                .collect::<Vec<_>>(),
            vec!["bob"]
        );

        // A new thread after the cascade allocates max-live-id + 1. The
        // deleted thread 1 was not the highest live id, so this proves the
        // allocator reads stored ids rather than a counter; a deleted HIGHEST
        // id would let the next create reuse it (a known residual).
        let fresh = store
            .create_thread(1, "ada", None, "new after cascade", 10, None)
            .await
            .unwrap();
        assert_eq!(fresh.id, 4);

        // An identity that never posted leaves every row alone.
        let txn = store.db.begin_write().unwrap();
        assert_eq!(ReviewStore::clear_threads_in(&txn, "nobody").unwrap(), 0);
        txn.commit().unwrap();
    }

    #[tokio::test]
    async fn test_clear_threads_in_leaves_seq_gaps_and_a_reply_does_not_reuse_the_gap() {
        let (_tmp, store) = store().await;
        let thread = store
            .create_thread(1, "dave", None, "root", 1, None)
            .await
            .unwrap();
        store
            .reply(1, thread.id, "erin", "middle", 2, None)
            .await
            .unwrap();
        store
            .reply(1, thread.id, "dave", "last", 3, None)
            .await
            .unwrap();

        let txn = store.db.begin_write().unwrap();
        assert_eq!(ReviewStore::clear_threads_in(&txn, "erin").unwrap(), 1);
        txn.commit().unwrap();

        let listed = store.list_threads(1).await.unwrap();
        assert_eq!(listed.len(), 1, "only the post went, never the thread");
        assert_eq!(
            listed[0]
                .posts
                .iter()
                .map(|p| (p.seq, p.author.as_str()))
                .collect::<Vec<_>>(),
            vec![(1, "dave"), (3, "dave")],
            "seq orders the posts; a removed post leaves a gap, no renumber"
        );
        let replied = store
            .reply(1, thread.id, "dave", "after", 4, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            replied.posts.iter().map(|p| p.seq).collect::<Vec<_>>(),
            vec![1, 3, 4],
            "the next reply takes highest + 1, never the removed seq 2"
        );
    }

    #[tokio::test]
    async fn test_a_fresh_store_reads_and_writes_before_any_prior_write() {
        // A fresh store must have its thread table open: every other thread
        // test writes before it reads (and a write transaction opens the
        // table), so only a read-first test pins `ensure_tables`.
        let (_tmp, store) = store().await;
        assert!(store.list_threads(1).await.unwrap().is_empty());
        assert!(store
            .reply(1, 1, "bob", "nowhere", 1, None)
            .await
            .unwrap()
            .is_none());
        assert!(store
            .resolve_thread(1, 1, true, "bob", 2, None)
            .await
            .unwrap()
            .is_none());
        let thread = store
            .create_thread(1, "ada", None, "first", 3, None)
            .await
            .unwrap();
        assert_eq!(thread.id, 1);
    }

    #[tokio::test]
    async fn test_thread_and_post_caps_are_enforced() {
        let (_tmp, store) = store().await;
        // One thread holds at most MAX_THREAD_POSTS posts, opening post
        // included; a refusal stores nothing and consumes no seq.
        let thread = store
            .create_thread(1, "ada", None, "root", 1, None)
            .await
            .unwrap();
        for i in 2..=(MAX_THREAD_POSTS as i64) {
            store
                .reply(1, thread.id, "bob", "post", i, None)
                .await
                .unwrap()
                .unwrap();
        }
        let error = store
            .reply(
                1,
                thread.id,
                "bob",
                "one too many",
                MAX_THREAD_POSTS as i64 + 2,
                None,
            )
            .await
            .unwrap_err();
        let message = refusal_message(&error).unwrap();
        assert!(message.contains("at most"), "{message}");
        assert!(message.contains("200"), "{message}");
        let listed = store.list_threads(1).await.unwrap();
        assert_eq!(listed[0].posts.len(), MAX_THREAD_POSTS);

        // A PR holds at most MAX_THREADS_PER_PR threads.
        for i in 0..(MAX_THREADS_PER_PR - 1) {
            store
                .create_thread(2, "ada", None, "t", i as i64, None)
                .await
                .unwrap();
        }
        store
            .create_thread(2, "ada", None, "the last allowed", 0, None)
            .await
            .unwrap();
        let error = store
            .create_thread(2, "ada", None, "one too many", 1, None)
            .await
            .unwrap_err();
        let message = refusal_message(&error).unwrap();
        assert!(message.contains("at most"), "{message}");
        assert!(message.contains("500"), "{message}");
        assert_eq!(
            store.list_threads(2).await.unwrap().len(),
            MAX_THREADS_PER_PR
        );
    }

    /// A page is at most `limit` threads in id order, the cursor skips
    /// everything up to and including itself, and `next` is the page's last
    /// id only while more rows follow: three threads, two per page, walk to
    /// the end in two pages. The scan reads the PR's rows only, and a
    /// cursor past the last row (or a deleted id) is an empty final page,
    /// never an error.
    #[tokio::test]
    async fn test_list_threads_page_walks_in_id_order_behind_its_cursor() {
        let (_tmp, store) = store().await;
        for id in 1..=3u64 {
            store
                .create_thread(1, "ada", None, &format!("thread {id}"), id as i64, None)
                .await
                .unwrap();
        }
        let other = store
            .create_thread(2, "ada", None, "other pr", 9, None)
            .await
            .unwrap();
        assert_eq!(other.id, 1, "thread ids are per PR");
        let ids = |threads: &[PrThread]| threads.iter().map(|thread| thread.id).collect::<Vec<_>>();

        // Page one of two: [1, 2] with the cursor on its last row...
        let (page, next) = store.list_threads_page(1, None, 2).await.unwrap();
        assert_eq!(ids(&page), [1, 2]);
        assert_eq!(next, Some(2));
        // ...and the page behind the cursor holds the rest and ends the walk.
        let (page, next) = store.list_threads_page(1, Some(2), 2).await.unwrap();
        assert_eq!(ids(&page), [3]);
        assert_eq!(next, None);

        // The cursor is exclusive: one naming thread 1 opens on thread 2.
        let (page, next) = store.list_threads_page(1, Some(1), 5).await.unwrap();
        assert_eq!(ids(&page), [2, 3]);
        assert_eq!(next, None, "a page that reached the end has no cursor");
        // A limit past the row count is one page; a cursor past the last row
        // (or a PR with no threads) is an empty page with no cursor.
        let (page, next) = store
            .list_threads_page(1, None, MAX_THREADS_LIMIT)
            .await
            .unwrap();
        assert_eq!(ids(&page), [1, 2, 3]);
        assert_eq!(next, None);
        // A page that is exactly as long as the remaining rows is the LAST:
        // the probe row does not exist, so no cursor comes back (a next bound
        // to the page's fullness alone would loop forever here).
        let (page, next) = store.list_threads_page(1, None, 3).await.unwrap();
        assert_eq!(ids(&page), [1, 2, 3]);
        assert_eq!(next, None, "a full page that reached the end has no cursor");
        assert_eq!(
            store.list_threads_page(1, Some(3), 2).await.unwrap(),
            (Vec::new(), None)
        );
        assert_eq!(
            store.list_threads_page(1, Some(999), 2).await.unwrap(),
            (Vec::new(), None)
        );
        assert_eq!(
            store.list_threads_page(2, None, 2).await.unwrap(),
            (vec![other], None),
            "the scan reads one PR's rows only"
        );
        assert_eq!(
            store.list_threads_page(999, None, 2).await.unwrap(),
            (Vec::new(), None)
        );

        // A full walk agrees with the whole-list read.
        let mut walked = Vec::new();
        let mut after = None;
        loop {
            let (page, next) = store.list_threads_page(1, after, 2).await.unwrap();
            walked.extend(page);
            match next {
                Some(cursor) => after = Some(cursor),
                None => break,
            }
        }
        assert_eq!(walked, store.list_threads(1).await.unwrap());
    }

    /// The row past the page is never decoded: a page of two over three
    /// rows answers and names its cursor even when the third row is not a
    /// thread at all; only the page that reaches the corrupt row fails.
    #[tokio::test]
    async fn test_list_threads_page_never_decodes_the_row_past_the_page() {
        let (_tmp, store) = store().await;
        for id in 1..=2u64 {
            store
                .create_thread(1, "ada", None, &format!("thread {id}"), id as i64, None)
                .await
                .unwrap();
        }
        // A row no thread decodes from, at the id a page of two would only
        // probe (directly in the table: the store never writes one).
        let txn = store.db.begin_write().unwrap();
        let mut table = txn.open_table(PR_THREADS).unwrap();
        table.insert((1, 3), b"not-a-thread".as_slice()).unwrap();
        drop(table);
        txn.commit().unwrap();

        let (page, next) = store.list_threads_page(1, None, 2).await.unwrap();
        assert_eq!(
            page.iter().map(|thread| thread.id).collect::<Vec<_>>(),
            [1, 2]
        );
        assert_eq!(next, Some(2), "the probe row still proves the cursor");
        // The page behind the cursor is the one that must decode it.
        assert!(store.list_threads_page(1, Some(2), 2).await.is_err());
        // The probe row is not decoded even when it is the ONLY row past a
        // page of one.
        let (page, next) = store.list_threads_page(1, None, 1).await.unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(next, Some(1));
    }

    /// A list answer carries at most the NEWEST [`THREAD_RECENT_POSTS`]
    /// posts, oldest first within the window, and says so; a thread at or
    /// under the window is carried whole. Every other field rides unchanged,
    /// and `get_thread` answers the full row whatever the window cut.
    #[tokio::test]
    async fn test_thread_summary_windows_the_newest_posts_and_get_reads_them_all() {
        let (_tmp, store) = store().await;
        let anchor = line_anchor("src/lib.rs", Some(3), Some(4));
        let long = store
            .create_thread(1, "ada", Some(anchor.clone()), "root", 1, None)
            .await
            .unwrap();
        for seq in 2..=25i64 {
            store
                .reply(1, long.id, "bob", &format!("post {seq}"), seq, None)
                .await
                .unwrap()
                .unwrap();
        }
        let resolved = store
            .resolve_thread(1, long.id, true, "carol", 30, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(resolved.posts.len(), 25);

        let summary = PrThreadSummary::from(&resolved);
        assert!(summary.posts_truncated, "25 posts do not fit the window");
        assert_eq!(summary.posts.len(), THREAD_RECENT_POSTS);
        assert_eq!(
            summary.posts.first().map(|post| post.seq),
            Some(25 - THREAD_RECENT_POSTS as u64 + 1),
            "the window is the NEWEST posts"
        );
        assert_eq!(summary.posts.last().map(|post| post.seq), Some(25));
        assert_eq!(
            summary
                .posts
                .iter()
                .map(|post| post.seq)
                .collect::<Vec<_>>(),
            (25 - THREAD_RECENT_POSTS as u64 + 1..=25).collect::<Vec<_>>(),
            "oldest first within the window"
        );
        assert_eq!(summary.id, resolved.id);
        assert_eq!(summary.anchor, resolved.anchor);
        assert_eq!(summary.resolved_by.as_deref(), Some("carol"));
        assert_eq!(summary.resolved_us, Some(30));
        assert_eq!(summary.created_us, resolved.created_us);

        // A thread at exactly the window is not truncated, and a short one
        // is carried whole.
        let at_window = store
            .create_thread(1, "ada", None, "root", 2, None)
            .await
            .unwrap();
        for seq in 2..=(THREAD_RECENT_POSTS as i64) {
            store
                .reply(1, at_window.id, "bob", "post", seq, None)
                .await
                .unwrap()
                .unwrap();
        }
        let at_window = store.get_thread(1, at_window.id).await.unwrap().unwrap();
        assert_eq!(at_window.posts.len(), THREAD_RECENT_POSTS);
        let summary = PrThreadSummary::from(&at_window);
        assert!(!summary.posts_truncated, "exactly the window is the window");
        assert_eq!(summary.posts, at_window.posts);
        let short = store
            .create_thread(1, "ada", None, "root", 3, None)
            .await
            .unwrap();
        let short = store
            .reply(1, short.id, "bob", "post", 4, None)
            .await
            .unwrap()
            .unwrap();
        let other = store
            .create_thread(2, "ada", None, "other pr", 5, None)
            .await
            .unwrap();
        let summary = PrThreadSummary::from(&short);
        assert!(!summary.posts_truncated);
        assert_eq!(summary.posts.len(), 2);
        assert_eq!(summary.posts[0].seq, 1);

        // The single-thread read answers every post of the long thread, and
        // only the PR's own ids: PR 2 has a thread 1 and no thread 3.
        let full = store.get_thread(1, long.id).await.unwrap().unwrap();
        assert_eq!(full, resolved, "all 25 posts, the stored row whole");
        assert_eq!(
            store.get_thread(2, other.id).await.unwrap(),
            Some(other),
            "PR 2's own thread 1 is found on PR 2"
        );
        assert_eq!(
            store.get_thread(2, short.id).await.unwrap(),
            None,
            "thread ids are per PR: PR 2 holds no thread 3"
        );
        assert_eq!(store.get_thread(1, 999).await.unwrap(), None);
        assert_eq!(store.get_thread(999, 1).await.unwrap(), None);
    }

    #[tokio::test]
    async fn test_line_text_is_capped_on_a_char_boundary_and_trimmed() {
        let (_tmp, store) = store().await;
        // 2 bytes per char against an even cap: 1024 is exactly 512 chars,
        // so this lands ON a boundary (the back-off is exercised by the CJK
        // case below).
        let long = "é".repeat(MAX_LINE_TEXT_BYTES);
        let mut anchor = line_anchor("src/a.rs", Some(1), None);
        anchor.line_text = long;
        let thread = store
            .create_thread(1, "ada", Some(anchor), "t", 1, None)
            .await
            .unwrap();
        let text = thread.anchor.unwrap().line_text;
        assert!(text.len() <= MAX_LINE_TEXT_BYTES, "{}", text.len());
        assert_eq!(text.len() % 2, 0, "cut on a char boundary");
        assert!(text.chars().all(|c| c == 'é'));
        assert!(!text.is_empty());
        // A 3-byte char: 1024 is NOT a boundary (1024 % 3 == 1), so the cut
        // must back off to 1023. A naive `text[..1024]` would panic here --
        // the case the back-off loop exists for (CJK sources).
        let mut anchor = line_anchor("src/a.rs", Some(1), None);
        anchor.line_text = "字".repeat(MAX_LINE_TEXT_BYTES);
        let thread = store
            .create_thread(1, "ada", Some(anchor), "cjk", 3, None)
            .await
            .unwrap();
        let text = thread.anchor.unwrap().line_text;
        assert_eq!(text.len(), MAX_LINE_TEXT_BYTES - 1, "backed off to 1023");
        assert!(text.chars().all(|c| c == '字'));
        // A non-refusal error carries no wire message.
        assert!(refusal_message(&anyhow::anyhow!("storage fault")).is_none());
        // A short line text is trimmed, not lost.
        let mut anchor = line_anchor("src/a.rs", Some(2), None);
        anchor.line_text = "  let y = 2;  ".to_string();
        let thread = store
            .create_thread(1, "ada", Some(anchor), "t2", 2, None)
            .await
            .unwrap();
        assert_eq!(thread.anchor.unwrap().line_text, "let y = 2;");
    }

    #[tokio::test]
    async fn test_clear_threads_in_reopens_threads_the_deleted_identity_resolved() {
        let (_tmp, store) = store().await;
        // bob opens; ada resolves it without posting anywhere.
        let resolved_only = store
            .create_thread(1, "bob", None, "root", 1, None)
            .await
            .unwrap();
        store
            .resolve_thread(1, resolved_only.id, true, "ada", 2, None)
            .await
            .unwrap()
            .unwrap();
        // A thread ada resolved and posted in: her post goes, it reopens.
        let posted = store
            .create_thread(1, "bob", None, "root2", 3, None)
            .await
            .unwrap();
        store
            .reply(1, posted.id, "ada", "ada's", 4, None)
            .await
            .unwrap();
        store
            .resolve_thread(1, posted.id, true, "ada", 5, None)
            .await
            .unwrap()
            .unwrap();
        // carol resolved a thread: untouched.
        let carols = store
            .create_thread(1, "bob", None, "root3", 6, None)
            .await
            .unwrap();
        store
            .resolve_thread(1, carols.id, true, "carol", 7, None)
            .await
            .unwrap()
            .unwrap();

        let txn = store.db.begin_write().unwrap();
        let changed = ReviewStore::clear_threads_in(&txn, "ada").unwrap();
        txn.commit().unwrap();
        assert_eq!(
            changed, 2,
            "the resolved-only thread + the one she posted in"
        );

        let listed = store.list_threads(1).await.unwrap();
        assert_eq!(
            (listed[0].resolved_by.as_deref(), listed[0].resolved_us),
            (None, None)
        );
        assert_eq!(
            listed[0].posts.len(),
            1,
            "the resolved-only thread keeps its one opening post"
        );
        assert_eq!(
            (listed[1].resolved_by.as_deref(), listed[1].resolved_us),
            (None, None)
        );
        assert_eq!(
            listed[1].posts.len(),
            1,
            "only bob's opening post remains after ada's reply went"
        );
        assert_eq!(
            (listed[2].resolved_by.as_deref(), listed[2].resolved_us),
            (Some("carol"), Some(7))
        );
    }

    #[tokio::test]
    async fn test_an_explicit_null_anchor_decodes_like_an_absent_one() {
        let (_tmp, store) = store().await;
        let txn = store.db.begin_write().unwrap();
        {
            let mut table = txn.open_table(PR_THREADS).unwrap();
            let row = rmp_serde::to_vec_named(&serde_json::json!({
                "id": 3u64,
                "anchor": serde_json::Value::Null,
                "posts": [],
                "resolved_by": null,
                "resolved_us": null,
                "created_us": 9i64
            }))
            .unwrap();
            table.insert((1u64, 3u64), row.as_slice()).unwrap();
        }
        txn.commit().unwrap();
        let listed = store.list_threads(1).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].anchor, None, "null and absent both mean PR-level");
        assert_eq!(listed[0].id, 3);
    }
}
