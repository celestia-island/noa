//! Server-side activity log (slice 6a): ONE append-only table of what
//! happened on this noa, read newest first by the console's Activity page
//! over `activity.events` -- replacing the client-side fan-out that merged
//! `repos.list` + `prs.list` + `snapshots.list` + ten `runs.list` calls in the
//! browser.
//!
//! One table, `events`, key `(day, seq)`: `day` is Unix days and `seq` a
//! per-day monotonic counter ([`EventStore::append_in`]), so the key sorts
//! chronologically AND retention can drop whole days in one range
//! ([`EventStore::prune_before`]). The value is an [`EventRecord`]; its
//! `id` is the key spelled `<day>:<seq>`, the stable cursor the page walks
//! backwards with. There is deliberately no per-event metadata payload: the
//! `title` is the display text, and the `subject` (`merge_request:<repo>:<n>`,
//! `issue:<n>`, `label:<name>`, `milestone:<name>`, `user:<name>`) is what
//! the record happened to -- enough for the page to deep-link it.
//!
//! # What is recorded, and how atomic it is
//!
//! Every HOOKED write appends exactly one event ([`EventKind`] is the closed
//! list). NOT hooked yet (deliberately, recorded as residuals): the
//! label/milestone setters on a request or issue (`prs.labels.set`,
//! `issues.labels.set`, `prs.milestone.set`) and `repos.register`. The actor is the identity name the
//! handler already has (the connection identity on the RPC lane, the
//! middleware's identity on REST); [`SYSTEM_ACTOR`] stands in when a write
//! carries none.
//!
//! The event is written in the SAME write transaction as the mutation
//! wherever the store makes that natural -- the record insert, the review
//! set, the comment add, the state set -- through an [`EventHook`] the
//! resolver hands the store. There the pair is atomic by construction: a
//! failed event write rolls the mutation back too. A write that is NOT one
//! transaction (`merge_pr` lands a snapshot, a workspace and the record;
//! `close_pr` rewrites through the generic `put`) records immediately
//! AFTER the successful mutation, and a failure there is logged and the
//! user's action stands -- an activity row is never worth failing a merge
//! over.
//!
//! | Kind | Written by | Atomicity |
//! |---|---|---|
//! | `merge_request.created` | `MilestoneStore::create_pr` (`prs.create`) | same transaction |
//! | `merge_request.merged` | `pr_handlers::merge_pr` | after the write |
//! | `merge_request.closed` | `pr_handlers::close_pr` | after the write |
//! | `review.submitted` | `ReviewStore::set_review` | same transaction |
//! | `comment.created` | `ReviewStore::add_comment`, `IssueStore::add_comment` | same transaction |
//! | `issue.created` | `IssueStore::create` | same transaction |
//! | `issue.updated` | `IssueStore::update` | same transaction |
//! | `issue.closed` / `issue.reopened` | `IssueStore::set_state` | same transaction |
//! | `label.created` / `label.deleted` | `LabelStore::create` / `delete` | same transaction |
//! | `milestone.created` / `updated` / `deleted` | `MilestoneStore::create` / `update` / `delete` | same transaction |
//! | `assignee.set` / `reviewers.set` | `pr_people::set_assignee` / `set_reviewers` | same transaction |
//! | `user.created` / `user.deleted` | `UserRegistry::create` / `delete` (REST only) | same transaction |
//!
//! There is exactly ONE `comment.created`: a merge-request comment and an
//! issue comment are told apart by the subject (`merge_request:<repo>:<n>`
//! vs `issue:<n>`), not by the kind. A write that changes nothing (closing
//! a closed issue, re-assigning the current assignee, a token rotation of
//! an existing user) appends no event: the log is what happened, not what
//! was asked.
//!
//! Retention is MANUAL for now: [`EventStore::prune_before`] is exposed on
//! the store and tested, but no timer calls it. A cursor the prune removed
//! is refused as unknown (`-32602`); the console offers a Reload from the
//! top for it (nothing here retries on its own).
//!
//! A refusal the store states itself (a malformed or unknown cursor) is an
//! [`ActivityRefusal`]: the RPC lane maps it to INVALID_PARAMS with this
//! message, never to an opaque 500.

use std::sync::Arc;

use redb::{ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};

use crate::error::Result;

const EVENTS: TableDefinition<(u64, u64), &[u8]> = TableDefinition::new("events");

/// One Unix day, in microseconds.
pub const DAY_US: i64 = 86_400 * 1_000_000;

/// The actor named when a write carries no identity.
pub const SYSTEM_ACTOR: &str = "system";

/// Longest event title kept, in characters (a pull-request title is not
/// capped on the way in; the log keeps its head, not a 16 KiB body).
pub const MAX_EVENT_TITLE_CHARS: usize = 200;

/// The page `activity.events` answers when `limit` is absent.
pub const DEFAULT_ACTIVITY_LIMIT: usize = 60;

/// The largest page `activity.events` answers (0 and anything above it is
/// refused).
pub const MAX_ACTIVITY_LIMIT: usize = 200;

/// Every event kind the server writes. The wire spells the string, and it
/// is stable: the console localizes on it and an unknown one is shown raw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    MergeRequestCreated,
    MergeRequestMerged,
    MergeRequestClosed,
    ReviewSubmitted,
    CommentCreated,
    IssueCreated,
    IssueUpdated,
    IssueClosed,
    IssueReopened,
    LabelCreated,
    LabelDeleted,
    MilestoneCreated,
    MilestoneUpdated,
    MilestoneDeleted,
    AssigneeSet,
    ReviewersSet,
    UserCreated,
    UserDeleted,
}

impl EventKind {
    /// The stable wire spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            EventKind::MergeRequestCreated => "merge_request.created",
            EventKind::MergeRequestMerged => "merge_request.merged",
            EventKind::MergeRequestClosed => "merge_request.closed",
            EventKind::ReviewSubmitted => "review.submitted",
            EventKind::CommentCreated => "comment.created",
            EventKind::IssueCreated => "issue.created",
            EventKind::IssueUpdated => "issue.updated",
            EventKind::IssueClosed => "issue.closed",
            EventKind::IssueReopened => "issue.reopened",
            EventKind::LabelCreated => "label.created",
            EventKind::LabelDeleted => "label.deleted",
            EventKind::MilestoneCreated => "milestone.created",
            EventKind::MilestoneUpdated => "milestone.updated",
            EventKind::MilestoneDeleted => "milestone.deleted",
            EventKind::AssigneeSet => "assignee.set",
            EventKind::ReviewersSet => "reviewers.set",
            EventKind::UserCreated => "user.created",
            EventKind::UserDeleted => "user.deleted",
        }
    }
}

/// One activity event as the console reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/event_record.ts")]
pub struct EventRecord {
    /// The stable id, `<day>:<seq>` -- the cursor `activity.events` pages
    /// with.
    pub id: String,
    /// The kind, e.g. `merge_request.created` (see [`EventKind::as_str`]).
    pub kind: String,
    /// The identity name that did it; `system` when the write carried none.
    pub actor: String,
    /// What it happened to: `merge_request:<repo>:<n>`, `issue:<n>`,
    /// `label:<name>`, `milestone:<name>` or `user:<name>`.
    pub subject: String,
    /// The display text: the record's title (or name) at the time.
    pub title: String,
    /// Unix microseconds.
    #[ts(type = "number")]
    pub created_us: i64,
}

/// The event a store write appends in its OWN transaction: the kind and the
/// actor are the caller's to state, the subject and title are named from
/// the record the store just wrote (so the number / name it assigned is in
/// them). `None` records nothing -- cascades, seeds and tests pass it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventHook {
    kind: EventKind,
    actor: String,
}

impl EventHook {
    pub fn new(kind: EventKind, actor: &str) -> Self {
        EventHook {
            kind,
            actor: actor.to_string(),
        }
    }

    /// The kind the caller named: a store that writes one of several
    /// transitions (close / reopen) appends the caller's, not a guess.
    pub fn kind(&self) -> EventKind {
        self.kind
    }
}

/// Subject spellings. ONE definition each, so the page's deep links and the
/// stores cannot drift apart on the format.
pub(crate) fn merge_request_subject(repo: &str, number: u64) -> String {
    format!("merge_request:{repo}:{number}")
}

pub(crate) fn issue_subject(number: u64) -> String {
    format!("issue:{number}")
}

pub(crate) fn label_subject(name: &str) -> String {
    format!("label:{name}")
}

pub(crate) fn milestone_subject(name: &str) -> String {
    format!("milestone:{name}")
}

pub(crate) fn user_subject(name: &str) -> String {
    format!("user:{name}")
}

/// A refusal the activity lane states itself: a cursor that is not
/// `<day>:<seq>`, or one that names no stored row (pruned, or never
/// written). The RPC lane maps it to INVALID_PARAMS with this message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ActivityRefusal {
    #[error("malformed activity cursor {0:?}: expected '<day>:<seq>'")]
    MalformedCursor(String),
    #[error("unknown activity cursor {0:?}")]
    UnknownCursor(String),
}

/// The caller-facing message when a store failure is an [`ActivityRefusal`];
/// `None` means a storage fault that belongs in the server log, not the wire.
pub fn refusal_message(error: &anyhow::Error) -> Option<String> {
    error
        .downcast_ref::<ActivityRefusal>()
        .map(|refusal| refusal.to_string())
}

fn refuse(refusal: ActivityRefusal) -> anyhow::Error {
    refusal.into()
}

/// Bound what a refusal echoes: a request may carry a very long cursor.
fn echo(raw: &str) -> String {
    raw.chars().take(64).collect()
}

/// Parse a cursor id into its key.
fn parse_cursor(raw: &str) -> Option<(u64, u64)> {
    let (day, seq) = raw.split_once(':')?;
    Some((day.parse().ok()?, seq.parse().ok()?))
}

/// The Unix day a timestamp falls in.
pub(crate) fn day_of(now_us: i64) -> u64 {
    now_us.div_euclid(DAY_US) as u64
}

#[derive(Clone)]
pub struct EventStore {
    db: Arc<redb::Database>,
}

impl EventStore {
    pub fn new(db: Arc<redb::Database>) -> Result<Self> {
        let store = EventStore { db };
        store.ensure_table()?;
        Ok(store)
    }

    fn ensure_table(&self) -> Result<()> {
        let txn = self.db.begin_write()?;
        txn.open_table(EVENTS)?;
        txn.commit()?;
        Ok(())
    }

    /// Append one event INSIDE a caller's write transaction -- the
    /// same-transaction half of the log. The caller owns the commit.
    pub(crate) fn append_in(
        txn: &redb::WriteTransaction,
        hook: &EventHook,
        subject: &str,
        title: &str,
        now_us: i64,
    ) -> Result<EventRecord> {
        let mut table = txn.open_table(EVENTS)?;
        let day = day_of(now_us);
        // The per-day counter: one past the day's last row, 1 on a new day.
        let last = table
            .range((day, 0)..=(day, u64::MAX))?
            .next_back()
            .transpose()?;
        let seq = last.map(|(key, _)| key.value().1 + 1).unwrap_or(1);
        let record = EventRecord {
            id: format!("{day}:{seq}"),
            kind: hook.kind.as_str().to_string(),
            actor: hook.actor.clone(),
            subject: subject.to_string(),
            title: title.chars().take(MAX_EVENT_TITLE_CHARS).collect(),
            created_us: now_us,
        };
        let data = rmp_serde::to_vec_named(&record)?;
        table.insert((day, seq), data.as_slice())?;
        Ok(record)
    }

    /// Append one event in its own write transaction -- the after-write
    /// half of the log (`merge_pr`, `close_pr`).
    pub async fn record(
        &self,
        kind: EventKind,
        actor: &str,
        subject: &str,
        title: &str,
        now_us: i64,
    ) -> Result<EventRecord> {
        let hook = EventHook::new(kind, actor);
        let db = Arc::clone(&self.db);
        let subject = subject.to_string();
        let title = title.to_string();
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let record = Self::append_in(&txn, &hook, &subject, &title, now_us)?;
            txn.commit()?;
            Ok(record)
        })
        .await?
    }

    /// The newest events, newest first, at most `limit` of them. `before`
    /// is a cursor id: the answer holds only events strictly OLDER than
    /// that row. The second element is the cursor the next page starts
    /// at -- `None` once nothing older is stored, so a caller never
    /// receives an empty trailing page.
    pub async fn list(
        &self,
        limit: usize,
        before: Option<&str>,
    ) -> Result<(Vec<EventRecord>, Option<String>)> {
        let before = before.map(str::to_string);
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let table = txn.open_table(EVENTS)?;
            // One row PAST the page is read: it says whether more is stored.
            let page = limit.saturating_add(1);
            let bytes: Vec<Vec<u8>> = match before.as_deref().map(parse_cursor) {
                // A cursor that is not `<day>:<seq>` never reaches the table.
                Some(None) => {
                    return Err(refuse(ActivityRefusal::MalformedCursor(echo(
                        before.as_deref().unwrap_or_default(),
                    ))))
                }
                // A well-formed cursor must name a stored row: one the
                // retention prune removed is unknown, not a position.
                Some(Some(key)) => {
                    if table.get(key)?.is_none() {
                        return Err(refuse(ActivityRefusal::UnknownCursor(echo(
                            before.as_deref().unwrap_or_default(),
                        ))));
                    }
                    table
                        .range(..key)?
                        .rev()
                        .take(page)
                        .map(|entry| entry.map(|(_, value)| value.value().to_vec()))
                        .collect::<std::result::Result<Vec<_>, _>>()?
                }
                None => table
                    .iter()?
                    .rev()
                    .take(page)
                    .map(|entry| entry.map(|(_, value)| value.value().to_vec()))
                    .collect::<std::result::Result<Vec<_>, _>>()?,
            };
            let mut records: Vec<EventRecord> = bytes
                .iter()
                .map(|data| rmp_serde::from_slice(data))
                .collect::<std::result::Result<_, _>>()?;
            // One row past the page says whether more is stored; that row
            // is dropped and the page's last row becomes the next cursor.
            let next = if records.len() > limit {
                records.truncate(limit);
                records.last().map(|record| record.id.clone())
            } else {
                None
            };
            Ok((records, next))
        })
        .await?
    }

    /// Drop every event of a day BEFORE `day`, in one write transaction,
    /// and answer how many rows went. Retention is manual: nothing calls
    /// this on a timer yet.
    pub async fn prune_before(&self, day: u64) -> Result<usize> {
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let doomed: Vec<(u64, u64)> = {
                let mut table = txn.open_table(EVENTS)?;
                let doomed: Vec<(u64, u64)> = table
                    .range(..(day, 0))?
                    .map(|entry| entry.map(|(key, _)| key.value()))
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                for key in &doomed {
                    table.remove(*key)?;
                }
                doomed
            };
            txn.commit()?;
            Ok(doomed.len())
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store() -> (tempfile::TempDir, EventStore) {
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("events.redb"))
                .unwrap(),
        );
        (tmp, EventStore::new(db).unwrap())
    }

    async fn record(store: &EventStore, kind: EventKind, title: &str, now_us: i64) -> EventRecord {
        store
            .record(kind, "ada", "issue:1", title, now_us)
            .await
            .unwrap()
    }

    /// Every row of a list, paging until the server says there is no more.
    async fn drain(store: &EventStore, page: usize) -> Vec<EventRecord> {
        let mut all = Vec::new();
        let mut before = None;
        loop {
            let (rows, next) = store.list(page, before.as_deref()).await.unwrap();
            all.extend(rows);
            match next {
                Some(cursor) => before = Some(cursor),
                None => return all,
            }
        }
    }

    #[tokio::test]
    async fn records_sort_newest_first_and_id_is_the_day_and_sequence() {
        let (_tmp, store) = store().await;
        let first = record(&store, EventKind::IssueCreated, "first", DAY_US * 10 + 5).await;
        let second = record(&store, EventKind::CommentCreated, "second", DAY_US * 10 + 9).await;
        let next_day = record(&store, EventKind::LabelCreated, "third", DAY_US * 11 + 1).await;
        assert_eq!(first.id, "10:1");
        assert_eq!(second.id, "10:2", "the per-day counter continues");
        assert_eq!(next_day.id, "11:1", "and restarts on a new day");
        assert_eq!(first.actor, "ada");
        assert_eq!(first.subject, "issue:1");
        assert_eq!(first.kind, "issue.created");

        let (rows, next) = store.list(10, None).await.unwrap();
        assert_eq!(next, None, "everything fit in one page");
        assert_eq!(rows, vec![next_day, second, first], "newest first");
    }

    #[tokio::test]
    async fn a_cursor_pages_backwards_without_repeating_or_skipping() {
        let (_tmp, store) = store().await;
        for index in 1..=5u64 {
            record(
                &store,
                EventKind::IssueCreated,
                &format!("issue {index}"),
                index as i64,
            )
            .await;
        }

        let (page, next) = store.list(2, None).await.unwrap();
        let titles: Vec<&str> = page.iter().map(|row| row.title.as_str()).collect();
        assert_eq!(titles, ["issue 5", "issue 4"]);
        let cursor = next.expect("three rows are still stored");
        assert_eq!(
            cursor,
            page.last().unwrap().id,
            "the cursor is the page's last row"
        );

        let (older, next) = store.list(2, Some(&cursor)).await.unwrap();
        let titles: Vec<&str> = older.iter().map(|row| row.title.as_str()).collect();
        assert_eq!(
            titles,
            ["issue 3", "issue 2"],
            "strictly older than the cursor"
        );
        let cursor = next.expect("one row is still stored");

        let (oldest, next) = store.list(2, Some(&cursor)).await.unwrap();
        assert_eq!(oldest.len(), 1, "a partial page");
        assert_eq!(oldest[0].title, "issue 1");
        assert_eq!(next, None, "nothing older is stored");

        // The whole log pages out with neither a repeat nor a gap.
        let all = drain(&store, 2).await;
        let titles: Vec<&str> = all.iter().map(|row| row.title.as_str()).collect();
        assert_eq!(
            titles,
            ["issue 5", "issue 4", "issue 3", "issue 2", "issue 1"]
        );

        // The OLDEST row as a cursor is an empty page, not an error.
        let (none, next) = store.list(2, Some("0:1")).await.unwrap();
        assert!(none.is_empty());
        assert_eq!(next, None);
    }

    #[tokio::test]
    async fn an_exact_page_says_whether_more_is_stored() {
        let (_tmp, store) = store().await;
        record(&store, EventKind::IssueCreated, "one", 1).await;
        record(&store, EventKind::IssueCreated, "two", 2).await;
        // Exactly the page size, nothing behind it: no trailing empty page.
        let (rows, next) = store.list(2, None).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(next, None);

        record(&store, EventKind::IssueCreated, "three", 3).await;
        let (rows, next) = store.list(2, None).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(next.as_deref(), Some("0:2"));
    }

    #[tokio::test]
    async fn a_malformed_or_unknown_cursor_is_refused() {
        let (_tmp, store) = store().await;
        record(&store, EventKind::IssueCreated, "one", 1).await;
        for malformed in ["", "0", "0:", ":1", "a:1", "0:b", "0:1:2", " 0:1", "-1:0"] {
            let error = store.list(10, Some(malformed)).await.unwrap_err();
            assert_eq!(
                refusal_message(&error),
                Some(ActivityRefusal::MalformedCursor(echo(malformed)).to_string()),
                "{malformed:?}",
            );
        }
        // Well-formed but never written (or pruned): unknown, not empty.
        for unknown in ["0:0", "9:9", "1:1"] {
            let error = store.list(10, Some(unknown)).await.unwrap_err();
            assert_eq!(
                refusal_message(&error),
                Some(ActivityRefusal::UnknownCursor(unknown.to_string()).to_string()),
                "{unknown}",
            );
        }
    }

    #[tokio::test]
    async fn prune_drops_whole_days_and_leaves_the_rest() {
        let (_tmp, store) = store().await;
        for day in 1..=4u64 {
            record(
                &store,
                EventKind::IssueCreated,
                &format!("day {day}"),
                DAY_US * day as i64 + 7,
            )
            .await;
        }
        assert_eq!(store.prune_before(3).await.unwrap(), 2, "days 1 and 2");
        let all = drain(&store, 10).await;
        let titles: Vec<&str> = all.iter().map(|row| row.title.as_str()).collect();
        assert_eq!(titles, ["day 4", "day 3"]);
        // The retained rows keep their ids and sequence numbers.
        assert_eq!(all[1].id, "3:1");
        // A pruned cursor is now unknown.
        let error = store.list(10, Some("1:1")).await.unwrap_err();
        assert_eq!(
            refusal_message(&error),
            Some(ActivityRefusal::UnknownCursor("1:1".to_string()).to_string())
        );
        // Pruning again removes nothing.
        assert_eq!(store.prune_before(3).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn append_in_shares_the_callers_transaction() {
        let (_tmp, store) = store().await;
        let db = Arc::clone(&store.db);
        let hook = EventHook::new(EventKind::LabelCreated, "ada");
        let committed = hook.clone();
        let rolled_back = hook.clone();
        {
            let db = Arc::clone(&db);
            tokio::task::spawn_blocking(move || {
                let txn = db.begin_write().unwrap();
                let record =
                    EventStore::append_in(&txn, &committed, "label:bug", "bug", 10).unwrap();
                txn.commit().unwrap();
                record
            })
            .await
            .unwrap();
        }
        {
            let db = Arc::clone(&db);
            tokio::task::spawn_blocking(move || {
                let txn = db.begin_write().unwrap();
                EventStore::append_in(&txn, &rolled_back, "label:wip", "wip", 20).unwrap();
                txn.abort().unwrap();
            })
            .await
            .unwrap();
        }
        let (rows, next) = store.list(10, None).await.unwrap();
        assert_eq!(next, None);
        assert_eq!(rows.len(), 1, "an aborted transaction writes no event");
        assert_eq!(rows[0].title, "bug");
        assert_eq!(rows[0].created_us, 10, "the caller stamps the time");
    }

    #[tokio::test]
    async fn a_cursor_crosses_a_day_boundary_without_gaps() {
        let (_tmp, store) = store().await;
        // Three events on day 10 and two on day 11: paging backwards one row
        // at a time walks the day boundary without repeating or skipping.
        for index in 1..=3u64 {
            record(
                &store,
                EventKind::IssueCreated,
                &format!("day10-{index}"),
                DAY_US * 10 + index as i64,
            )
            .await;
        }
        for index in 1..=2u64 {
            record(
                &store,
                EventKind::IssueCreated,
                &format!("day11-{index}"),
                DAY_US * 11 + index as i64,
            )
            .await;
        }
        let drained = drain(&store, 1).await;
        let titles: Vec<&str> = drained.iter().map(|event| event.title.as_str()).collect();
        assert_eq!(
            titles,
            vec!["day11-2", "day11-1", "day10-3", "day10-2", "day10-1"]
        );
        // A two-row page holds one row on each side of the boundary.
        let (page, next) = store.list(2, None).await.unwrap();
        assert_eq!(page[1].title, "day11-1");
        let (older, _) = store.list(2, next.as_deref()).await.unwrap();
        assert_eq!(
            older[0].title, "day10-3",
            "the day boundary is crossed cleanly"
        );
        assert_eq!(older[1].title, "day10-2");
    }

    #[tokio::test]
    async fn a_long_multibyte_title_is_cut_on_a_character() {
        let (_tmp, store) = store().await;
        let title = format!("{}{}", "é".repeat(150), "x".repeat(200));
        let stored = record(&store, EventKind::CommentCreated, &title, 1).await;
        assert_eq!(stored.title.chars().count(), MAX_EVENT_TITLE_CHARS);
        // 150 é + the first 50 x's: exactly 200 characters, never half a char.
        assert_eq!(
            stored.title,
            format!("{}{}", "é".repeat(150), "x".repeat(50))
        );
    }
    #[tokio::test]
    async fn a_long_title_keeps_its_head() {
        let (_tmp, store) = store().await;
        let record = record(&store, EventKind::CommentCreated, &"x".repeat(500), 1).await;
        assert_eq!(record.title.chars().count(), MAX_EVENT_TITLE_CHARS);
    }
}
