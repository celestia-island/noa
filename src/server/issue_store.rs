//! Issues (slice 4e): the console's issue tracker, redb-backed exactly like
//! `ReviewStore` / `LabelStore`.
//!
//! Three tables:
//!
//! * `issues`, key `number` — one row per issue, auto-numbered like
//!   `PrStore::next_number_in`. The author is the connection identity's NAME
//!   stamped by the caller (never a token); the record carries `project`,
//!   `title`, `body`, `state` (`open` | `closed`), `created_us` and
//!   `updated_us`.
//! * `issue_comments`, key `(issue, seq)` — a per-issue sequence, so a
//!   comment list is one range read in posting order (the `ReviewStore`
//!   comment shape). The author is the connection identity's name too.
//! * `issue_labels`, key `(issue, name)` — the attachment, an empty value:
//!   an issue's labels are one range read over its key prefix, and replacing
//!   the whole set is one write transaction (delete the old rows, insert the
//!   new ones). Every name must exist in the label catalog
//!   (`LabelStore`); an unknown one refuses the write naming it.
//!
//! Deleting a catalog label CASCADES: `LabelStore::delete` removes every
//! `issue_labels` row naming it in the SAME write transaction, exactly as it
//! does for `pr_labels`, so no issue is left wearing a label the catalog no
//! longer knows.
//!
//! A refusal this module states itself (a bad project / title / body /
//! comment, an unknown label in a set, an invalid state) is an
//! [`IssueRefusal`]: the RPC lane maps it to INVALID_PARAMS carrying this
//! message, never to an opaque 500. An unknown issue is `None`, which the
//! lane maps to the typed 404.
//!
//! The four issue writes are also activity events (slice 6a): a caller that
//! hands `create` / `update` / `set_state` / `add_comment` an `EventHook`
//! gets the event appended in the SAME write transaction as the row. A write
//! that changes nothing (equal fields, the state it already has) appends
//! none -- the log is what happened, not what was asked.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

use redb::{ReadableDatabase, ReadableTable, TableDefinition};

use super::event_store::{issue_subject, EventHook, EventStore};
use super::label_store::{self, LabelRecord};
use crate::error::Result;

const ISSUES: TableDefinition<u64, &[u8]> = TableDefinition::new("issues");
const ISSUE_COMMENTS: TableDefinition<(u64, u64), &[u8]> = TableDefinition::new("issue_comments");
/// The per-issue label attachment rows. `pub(crate)` so `LabelStore::delete`
/// can cascade a catalog delete onto them in the same write transaction.
pub(crate) const ISSUE_LABELS: TableDefinition<(u64, &str), &[u8]> =
    TableDefinition::new("issue_labels");

/// Longest issue title accepted, in characters (any script).
pub const MAX_ISSUE_TITLE_CHARS: usize = 200;

/// Longest issue body accepted, in UTF-8 bytes.
pub const MAX_ISSUE_BODY_BYTES: usize = 64 * 1024;

/// Longest issue comment accepted, in UTF-8 bytes (the PR comment cap).
pub const MAX_ISSUE_COMMENT_BYTES: usize = 16 * 1024;

/// Longest issue project label accepted, in characters.
pub const MAX_ISSUE_PROJECT_CHARS: usize = 64;

/// One issue as the console reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/issue_record.ts")]
pub struct IssueRecord {
    /// Issue number, from 1, assigned by the store.
    #[ts(type = "number")]
    pub number: u64,
    /// Repository / project namespace (the console's "project").
    pub project: String,
    /// Title, trimmed; 1..=200 characters.
    pub title: String,
    /// Body, trimmed; at most [MAX_ISSUE_BODY_BYTES] UTF-8 bytes (may be empty).
    pub body: String,
    /// The connection identity's name that created it — never a token.
    pub author: String,
    /// `open` | `closed`.
    pub state: String,
    /// Unix microseconds at creation.
    #[ts(type = "number")]
    pub created_us: i64,
    /// Unix microseconds of the last update (creation, edit or state change
    /// that actually changed the record).
    #[ts(type = "number")]
    pub updated_us: i64,
}

/// One comment on an issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/issue_comment.ts")]
pub struct IssueComment {
    /// Per-issue sequence, from 1, in posting order.
    #[ts(type = "number")]
    pub seq: u64,
    /// The connection identity's name that posted it — never a token.
    pub author: String,
    /// The body, trimmed; non-empty, at most [MAX_ISSUE_COMMENT_BYTES].
    pub body: String,
    /// Unix microseconds.
    #[ts(type = "number")]
    pub created_us: i64,
}

/// A refusal the issue lane states itself: a bad project / title / body /
/// comment, an invalid state, or an attachment to a label the catalog does not
/// know. The message is the caller-facing reason; the RPC lane turns it into
/// INVALID_PARAMS with this text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct IssueRefusal(pub String);

/// The caller-facing message when a store failure is an [`IssueRefusal`];
/// `None` means a storage fault that belongs in the server log, not the wire.
pub fn refusal_message(error: &anyhow::Error) -> Option<String> {
    error
        .downcast_ref::<IssueRefusal>()
        .map(|IssueRefusal(message)| message.clone())
}

fn refuse(message: impl Into<String>) -> anyhow::Error {
    IssueRefusal(message.into()).into()
}

fn canonical_project(raw: &str) -> std::result::Result<String, IssueRefusal> {
    let project = raw.trim();
    if project.is_empty() {
        return Err(IssueRefusal("issue project must not be empty".to_string()));
    }
    let chars = project.chars().count();
    if chars > MAX_ISSUE_PROJECT_CHARS {
        return Err(IssueRefusal(format!(
            "issue project is {chars} characters; at most {MAX_ISSUE_PROJECT_CHARS} are allowed"
        )));
    }
    Ok(project.to_string())
}

fn canonical_title(raw: &str) -> std::result::Result<String, IssueRefusal> {
    let title = raw.trim();
    if title.is_empty() {
        return Err(IssueRefusal("issue title must not be empty".to_string()));
    }
    let chars = title.chars().count();
    if chars > MAX_ISSUE_TITLE_CHARS {
        return Err(IssueRefusal(format!(
            "issue title is {chars} characters; at most {MAX_ISSUE_TITLE_CHARS} are allowed"
        )));
    }
    Ok(title.to_string())
}

fn canonical_body(raw: &str) -> anyhow::Result<String> {
    let body = raw.trim();
    if body.len() > MAX_ISSUE_BODY_BYTES {
        return Err(refuse(format!(
            "issue body is {} bytes; at most {MAX_ISSUE_BODY_BYTES} are stored",
            body.len()
        )));
    }
    Ok(body.to_string())
}

fn canonical_comment_body(raw: &str) -> anyhow::Result<String> {
    let body = raw.trim();
    if body.is_empty() {
        return Err(refuse("comment body must not be empty"));
    }
    if body.len() > MAX_ISSUE_COMMENT_BYTES {
        return Err(refuse(format!(
            "comment body is {} bytes; at most {MAX_ISSUE_COMMENT_BYTES} are stored",
            body.len()
        )));
    }
    Ok(body.to_string())
}

/// Canonicalise an issue state: `open` | `closed` (trimmed, lowercased).
fn canonical_state(raw: &str) -> std::result::Result<String, IssueRefusal> {
    let state = raw.trim().to_ascii_lowercase();
    if state == "open" || state == "closed" {
        Ok(state)
    } else {
        Err(IssueRefusal(
            "issue state must be one of: open, closed".to_string(),
        ))
    }
}

#[derive(Clone)]
pub struct IssueStore {
    db: Arc<redb::Database>,
}

impl IssueStore {
    pub fn new(db: Arc<redb::Database>) -> Result<Self> {
        let store = IssueStore { db };
        store.ensure_tables()?;
        Ok(store)
    }

    fn ensure_tables(&self) -> Result<()> {
        let txn = self.db.begin_write()?;
        txn.open_table(ISSUES)?;
        txn.open_table(ISSUE_COMMENTS)?;
        txn.open_table(ISSUE_LABELS)?;
        txn.commit()?;
        Ok(())
    }

    /// The next sequential issue number, inside a caller's write transaction.
    pub(crate) fn next_number_in(txn: &redb::WriteTransaction) -> Result<u64> {
        let table = txn.open_table(ISSUES)?;
        let last = table.last()?;
        let next = last.map(|(key, _)| key.value() + 1).unwrap_or(1);
        drop(table);
        Ok(next)
    }

    /// Create one issue with the next sequential number. The title and body
    /// are trimmed (title 1..=200 characters, body at most 64 KiB); the author
    /// is the connection identity the caller stamps. With a hook, the
    /// `issue.created` event rides the same transaction (the number it
    /// names is the one this write assigned).
    pub async fn create(
        &self,
        project: &str,
        title: &str,
        body: &str,
        author: &str,
        now_us: i64,
        hook: Option<EventHook>,
    ) -> Result<IssueRecord> {
        let project = canonical_project(project)?;
        let title = canonical_title(title)?;
        let body = canonical_body(body)?;
        let author = author.to_string();
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let record = {
                let number = Self::next_number_in(&txn)?;
                let record = IssueRecord {
                    number,
                    project,
                    title,
                    body,
                    author,
                    state: "open".to_string(),
                    created_us: now_us,
                    updated_us: now_us,
                };
                let data = rmp_serde::to_vec_named(&record)?;
                let mut table = txn.open_table(ISSUES)?;
                table.insert(number, data.as_slice())?;
                record
            };
            if let Some(hook) = &hook {
                Self::append_event(&txn, hook, &record, now_us)?;
            }
            txn.commit()?;
            Ok(record)
        })
        .await?
    }

    /// Append one activity event about an issue inside the caller's
    /// transaction: the subject is `issue:<number>`, the title the
    /// issue's own.
    fn append_event(
        txn: &redb::WriteTransaction,
        hook: &EventHook,
        issue: &IssueRecord,
        now_us: i64,
    ) -> Result<()> {
        EventStore::append_in(
            txn,
            hook,
            &issue_subject(issue.number),
            &issue.title,
            now_us,
        )?;
        Ok(())
    }

    /// One issue by number; `None` when no row holds it.
    pub async fn get(&self, number: u64) -> Result<Option<IssueRecord>> {
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let table = txn.open_table(ISSUES)?;
            let Some(guard) = table.get(number)? else {
                return Ok(None);
            };
            let record: IssueRecord = rmp_serde::from_slice(guard.value())?;
            Ok(Some(record))
        })
        .await?
    }

    /// Every issue matching the filters, sorted by number ascending. Both
    /// filters are exact matches on the stored values; `None` = no filter
    /// (the RPC lane normalises an empty string to `None`).
    pub async fn list(
        &self,
        project: Option<&str>,
        state: Option<&str>,
    ) -> Result<Vec<IssueRecord>> {
        let db = Arc::clone(&self.db);
        let project = project.map(str::to_string);
        let state = state.map(str::to_string);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let table = txn.open_table(ISSUES)?;
            let mut records = Vec::new();
            for entry in table.iter()? {
                let (_, value) = entry?;
                let record: IssueRecord = rmp_serde::from_slice(value.value())?;
                if let Some(project) = &project {
                    if record.project != *project {
                        continue;
                    }
                }
                if let Some(state) = &state {
                    if record.state != *state {
                        continue;
                    }
                }
                records.push(record);
            }
            records.sort_by_key(|record| record.number);
            Ok(records)
        })
        .await?
    }

    /// Apply a partial edit to one issue: only the fields given change, all
    /// given fields are validated BEFORE anything is written, and a REAL
    /// change bumps `updated_us`. Calling it with neither field, or with
    /// values equal to the stored ones, returns the stored record unchanged
    /// and leaves `updated_us` alone (and appends no event). `None` = no
    /// issue by that number.
    pub async fn update(
        &self,
        number: u64,
        title: Option<&str>,
        body: Option<&str>,
        now_us: i64,
        hook: Option<EventHook>,
    ) -> Result<Option<IssueRecord>> {
        let title = match title {
            Some(raw) => Some(canonical_title(raw)?),
            None => None,
        };
        let body = match body {
            Some(raw) => Some(canonical_body(raw)?),
            None => None,
        };
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let updated = {
                let mut table = txn.open_table(ISSUES)?;
                let Some(guard) = table.get(number)? else {
                    return Ok(None);
                };
                let mut record: IssueRecord = rmp_serde::from_slice(guard.value())?;
                drop(guard);
                if title.is_none() && body.is_none() {
                    return Ok(Some(record));
                }
                // Supplying a field equal to the stored one is not a change:
                // only the fields that actually differ rewrite the record and
                // bump updated_us (the same no-op rule as a state set).
                let mut changed = false;
                if let Some(title) = title {
                    if record.title != title {
                        record.title = title;
                        changed = true;
                    }
                }
                if let Some(body) = body {
                    if record.body != body {
                        record.body = body;
                        changed = true;
                    }
                }
                if !changed {
                    return Ok(Some(record));
                }
                record.updated_us = now_us;
                let data = rmp_serde::to_vec_named(&record)?;
                table.insert(number, data.as_slice())?;
                if let Some(hook) = &hook {
                    Self::append_event(&txn, hook, &record, now_us)?;
                }
                record
            };
            txn.commit()?;
            Ok(Some(updated))
        })
        .await?
    }

    /// Set one issue's state (`open` | `closed`). Setting the state it
    /// already has is a no-op that leaves `updated_us` alone; a real
    /// transition bumps it and, with a hook, appends that hook's event
    /// (`issue.closed` or `issue.reopened`, the caller's to name) in the
    /// same transaction. An unknown state is refused; `None` = no issue.
    pub async fn set_state(
        &self,
        number: u64,
        state: &str,
        now_us: i64,
        hook: Option<EventHook>,
    ) -> Result<Option<IssueRecord>> {
        let state = canonical_state(state)?;
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let updated = {
                let mut table = txn.open_table(ISSUES)?;
                let Some(guard) = table.get(number)? else {
                    return Ok(None);
                };
                let mut record: IssueRecord = rmp_serde::from_slice(guard.value())?;
                drop(guard);
                if record.state == state {
                    return Ok(Some(record));
                }
                record.state = state;
                record.updated_us = now_us;
                let data = rmp_serde::to_vec_named(&record)?;
                table.insert(number, data.as_slice())?;
                if let Some(hook) = &hook {
                    Self::append_event(&txn, hook, &record, now_us)?;
                }
                record
            };
            txn.commit()?;
            Ok(Some(updated))
        })
        .await?
    }

    /// Append a comment to an issue with the issue's next sequence (trimmed,
    /// non-empty, at most [MAX_ISSUE_COMMENT_BYTES]), atomically. `None` =
    /// no issue by that number, in which case nothing is written. With a
    /// hook, the `comment.created` event rides the same transaction,
    /// titled with the issue's title.
    pub async fn add_comment(
        &self,
        issue: u64,
        author: &str,
        body: &str,
        now_us: i64,
        hook: Option<EventHook>,
    ) -> Result<Option<IssueComment>> {
        let body = canonical_comment_body(body)?;
        let author = author.to_string();
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let comment = {
                let issue_record = {
                    let issues = txn.open_table(ISSUES)?;
                    let stored = issues.get(issue)?.map(|guard| guard.value().to_vec());
                    match stored {
                        Some(data) => rmp_serde::from_slice::<IssueRecord>(&data)?,
                        None => return Ok(None),
                    }
                };
                let mut table = txn.open_table(ISSUE_COMMENTS)?;
                let last = table
                    .range((issue, 0)..=(issue, u64::MAX))?
                    .next_back()
                    .transpose()?;
                let next = last.map(|(key, _)| key.value().1 + 1).unwrap_or(1);
                let comment = IssueComment {
                    seq: next,
                    author,
                    body,
                    created_us: now_us,
                };
                let data = rmp_serde::to_vec_named(&comment)?;
                table.insert((issue, next), data.as_slice())?;
                if let Some(hook) = &hook {
                    Self::append_event(&txn, hook, &issue_record, now_us)?;
                }
                comment
            };
            txn.commit()?;
            Ok(Some(comment))
        })
        .await?
    }

    /// Every comment of one issue, oldest first (per-issue sequence order).
    pub async fn list_comments(&self, issue: u64) -> Result<Vec<IssueComment>> {
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let table = txn.open_table(ISSUE_COMMENTS)?;
            let mut comments = Vec::new();
            for entry in table.range((issue, 0)..=(issue, u64::MAX))? {
                let (_, value) = entry?;
                comments.push(rmp_serde::from_slice(value.value())?);
            }
            Ok(comments)
        })
        .await?
    }

    /// The labels attached to one issue, sorted by name. An attachment whose
    /// catalog row is gone is skipped (never a phantom record).
    pub async fn labels_of(&self, issue: u64) -> Result<Vec<LabelRecord>> {
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let rows = txn.open_table(ISSUE_LABELS)?;
            let labels = txn.open_table(label_store::LABELS)?;
            let mut names = Vec::new();
            for entry in rows.range((issue, "")..(issue.saturating_add(1), ""))? {
                let (key, _) = entry?;
                names.push(key.value().1.to_string());
            }
            let mut records: Vec<LabelRecord> = Vec::new();
            for name in names {
                if let Some(value) = labels.get(name.as_str())? {
                    records.push(rmp_serde::from_slice(value.value())?);
                }
            }
            records.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(records)
        })
        .await?
    }

    /// Replace the whole label set of one issue atomically: every input name
    /// must exist in the catalog (an unknown one refuses the write naming the
    /// unknown names, and the existing set is left untouched), duplicate input
    /// is collapsed, and the new set is sorted by name.
    pub async fn set_labels(&self, issue: u64, names: &[String]) -> Result<Vec<LabelRecord>> {
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        for raw in names {
            seen.insert(raw.trim().to_ascii_lowercase());
        }
        let mut wanted: Vec<String> = seen.into_iter().collect();
        wanted.sort();
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let mut records: Vec<LabelRecord> = Vec::with_capacity(wanted.len());
            let mut unknown: Vec<String> = Vec::new();
            {
                let labels = txn.open_table(label_store::LABELS)?;
                for name in &wanted {
                    match labels.get(name.as_str())? {
                        Some(value) => records.push(rmp_serde::from_slice(value.value())?),
                        None => unknown.push(name.clone()),
                    }
                }
            }
            if !unknown.is_empty() {
                let named: Vec<String> = unknown
                    .iter()
                    .take(5)
                    .map(|name| format!("'{}'", name.chars().take(64).collect::<String>()))
                    .collect();
                let more = if unknown.len() > 5 {
                    format!(" (+{} more)", unknown.len() - 5)
                } else {
                    String::new()
                };
                return Err(refuse(format!(
                    "unknown label(s): {}{more}",
                    named.join(", ")
                )));
            }
            {
                let mut rows = txn.open_table(ISSUE_LABELS)?;
                let existing: Vec<String> = rows
                    .range((issue, "")..(issue.saturating_add(1), ""))?
                    .map(|entry| entry.map(|(key, _)| key.value().1.to_string()))
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                for name in existing {
                    rows.remove((issue, name.as_str()))?;
                }
                for name in &wanted {
                    rows.insert((issue, name.as_str()), &[][..])?;
                }
            }
            txn.commit()?;
            records.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(records)
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store() -> (
        tempfile::TempDir,
        Arc<redb::Database>,
        IssueStore,
        label_store::LabelStore,
    ) {
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("issues.redb"))
                .unwrap(),
        );
        let labels = label_store::LabelStore::new(Arc::clone(&db)).unwrap();
        let issues = IssueStore::new(Arc::clone(&db)).unwrap();
        (tmp, db, issues, labels)
    }

    #[tokio::test]
    async fn create_numbers_sequentially_and_trims_title_and_body() {
        let (_tmp, _db, store, _labels) = store().await;
        let first = store
            .create(
                " demo ",
                "  First issue  ",
                "  body text  ",
                "ada",
                100,
                None,
            )
            .await
            .unwrap();
        assert_eq!(first.number, 1);
        assert_eq!(first.project, "demo");
        assert_eq!(first.title, "First issue");
        assert_eq!(first.body, "body text");
        assert_eq!(first.author, "ada");
        assert_eq!(first.state, "open");
        assert_eq!((first.created_us, first.updated_us), (100, 100));

        let second = store
            .create("other", "Second", "", "bob", 200, None)
            .await
            .unwrap();
        assert_eq!(second.number, 2);
        assert_eq!(second.body, "");
        assert_eq!(store.get(1).await.unwrap().unwrap(), first);
        assert!(store.get(999).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn list_filters_by_project_and_state_and_sorts_by_number() {
        let (_tmp, _db, store, _labels) = store().await;
        let a = store.create("demo", "a", "", "ada", 1, None).await.unwrap();
        let b = store
            .create("other", "b", "", "ada", 2, None)
            .await
            .unwrap();
        let c = store.create("demo", "c", "", "ada", 3, None).await.unwrap();
        store.set_state(c.number, "closed", 4, None).await.unwrap();
        store.set_state(b.number, "closed", 5, None).await.unwrap();

        let all = store.list(None, None).await.unwrap();
        assert_eq!(
            all.iter().map(|i| i.number).collect::<Vec<_>>(),
            [a.number, b.number, c.number]
        );
        let demo = store.list(Some("demo"), None).await.unwrap();
        assert_eq!(
            demo.iter().map(|i| i.number).collect::<Vec<_>>(),
            [a.number, c.number]
        );
        let closed = store.list(None, Some("closed")).await.unwrap();
        assert_eq!(
            closed.iter().map(|i| i.number).collect::<Vec<_>>(),
            [b.number, c.number]
        );
        let both = store.list(Some("demo"), Some("closed")).await.unwrap();
        assert_eq!(
            both.iter().map(|i| i.number).collect::<Vec<_>>(),
            [c.number]
        );
        assert!(store.list(Some("missing"), None).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn update_changes_only_given_fields_and_bumps_updated_us() {
        let (_tmp, _db, store, _labels) = store().await;
        let created = store
            .create("demo", "Title", "Body", "ada", 100, None)
            .await
            .unwrap();
        let updated = store
            .update(created.number, Some("  New title  "), None, 200, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated.title, "New title");
        assert_eq!(updated.body, "Body");
        assert_eq!(updated.created_us, 100);
        assert_eq!(updated.updated_us, 200);

        let updated = store
            .update(created.number, None, Some("New body"), 300, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated.title, "New title");
        assert_eq!(updated.body, "New body");
        assert_eq!(updated.updated_us, 300);

        // Neither field named: the stored record is returned unchanged.
        let same = store
            .update(created.number, None, None, 400, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(same, updated);
        // A supplied field equal to the stored value is not a change either:
        // the record comes back with its updated_us untouched.
        let same = store
            .update(
                created.number,
                Some("  New title "),
                Some("New body"),
                500,
                None,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(same, updated, "identical values are a no-op");
        assert_eq!(same.updated_us, 300);

        assert!(store
            .update(999, Some("x"), None, 500, None)
            .await
            .unwrap()
            .is_none());
        // A refused field writes nothing.
        let error = store
            .update(created.number, Some("   "), Some("never"), 600, None)
            .await
            .unwrap_err();
        assert!(refusal_message(&error).unwrap().contains("title"));
        assert_eq!(
            store.get(created.number).await.unwrap().unwrap(),
            updated,
            "a refused update changed nothing"
        );
    }

    #[tokio::test]
    async fn state_transitions_are_idempotent_and_validate_the_spelling() {
        let (_tmp, _db, store, _labels) = store().await;
        let created = store
            .create("demo", "Title", "", "ada", 100, None)
            .await
            .unwrap();

        let closed = store
            .set_state(created.number, "closed", 200, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(closed.state, "closed");
        assert_eq!(closed.updated_us, 200);

        // Closing an already-closed issue returns the same record.
        let same = store
            .set_state(created.number, " CLOSED ", 300, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(same, closed);

        let reopened = store
            .set_state(created.number, "open", 400, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reopened.state, "open");
        assert_eq!(reopened.updated_us, 400);

        let error = store
            .set_state(created.number, "merged", 500, None)
            .await
            .unwrap_err();
        assert!(refusal_message(&error).unwrap().contains("state"));
        assert!(store
            .set_state(999, "closed", 600, None)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn comments_have_a_per_issue_sequence_and_validate_the_body() {
        let (_tmp, _db, store, _labels) = store().await;
        let first = store.create("demo", "a", "", "ada", 1, None).await.unwrap();
        let second = store.create("demo", "b", "", "ada", 2, None).await.unwrap();
        assert!(store
            .add_comment(999, "ada", "ghost", 3, None)
            .await
            .unwrap()
            .is_none());

        let a1 = store
            .add_comment(first.number, "ada", "  first  ", 10, None)
            .await
            .unwrap()
            .unwrap();
        let b1 = store
            .add_comment(second.number, "bob", "other issue", 11, None)
            .await
            .unwrap()
            .unwrap();
        let a2 = store
            .add_comment(first.number, "bob", "second", 12, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((a1.seq, a2.seq), (1, 2));
        assert_eq!(b1.seq, 1, "the sequence is per issue");
        assert_eq!(a1.author, "ada");
        assert_eq!(a1.body, "first");
        assert_eq!(a1.created_us, 10);

        let listed = store.list_comments(first.number).await.unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].seq, 1);
        assert_eq!(listed[1].seq, 2);
        assert!(store.list_comments(999).await.unwrap().is_empty());

        let empty = store
            .add_comment(first.number, "ada", "   ", 13, None)
            .await
            .unwrap_err();
        assert!(refusal_message(&empty)
            .unwrap()
            .contains("must not be empty"));
        let over = "x".repeat(MAX_ISSUE_COMMENT_BYTES + 1);
        let error = store
            .add_comment(first.number, "ada", &over, 14, None)
            .await
            .unwrap_err();
        assert!(refusal_message(&error).unwrap().contains("at most"));
        assert_eq!(store.list_comments(first.number).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn create_and_update_validate_their_caps() {
        let (_tmp, _db, store, _labels) = store().await;
        for (project, title, needle) in [
            ("   ", "t", "project"),
            ("demo", "   ", "title"),
            ("demo", &"a".repeat(MAX_ISSUE_TITLE_CHARS + 1), "title"),
        ] {
            let error = store
                .create(project, title, "", "ada", 1, None)
                .await
                .unwrap_err();
            assert!(
                refusal_message(&error).unwrap().contains(needle),
                "{project:?} / {title:?}: {error}"
            );
        }
        let over = "x".repeat(MAX_ISSUE_BODY_BYTES + 1);
        let error = store
            .create("demo", "ok", &over, "ada", 1, None)
            .await
            .unwrap_err();
        assert!(refusal_message(&error).unwrap().contains("at most"));
        assert!(
            store.list(None, None).await.unwrap().is_empty(),
            "nothing written"
        );

        // Exactly at the caps are accepted.
        let at_title = "a".repeat(MAX_ISSUE_TITLE_CHARS);
        let at_body = "b".repeat(MAX_ISSUE_BODY_BYTES);
        let created = store
            .create("demo", &at_title, &at_body, "ada", 1, None)
            .await
            .unwrap();
        assert_eq!(created.title.len(), MAX_ISSUE_TITLE_CHARS);
        assert_eq!(created.body.len(), MAX_ISSUE_BODY_BYTES);
    }

    #[tokio::test]
    async fn labels_set_validate_against_the_catalog_and_replace_the_whole_set() {
        let (_tmp, _db, store, labels) = store().await;
        for (name, color) in [("bug", "#dc2626"), ("docs", "#059669"), ("ui", "#7c3aed")] {
            labels.create(name, color, None, None).await.unwrap();
        }
        let issue = store.create("demo", "t", "", "ada", 1, None).await.unwrap();
        let other = store.create("demo", "u", "", "ada", 2, None).await.unwrap();

        let set = store
            .set_labels(
                issue.number,
                &["ui".to_string(), "bug".to_string(), " bug ".to_string()],
            )
            .await
            .unwrap();
        let names: Vec<&str> = set.iter().map(|label| label.name.as_str()).collect();
        assert_eq!(names, ["bug", "ui"], "deduped, canonical, sorted");
        let read = store.labels_of(issue.number).await.unwrap();
        assert_eq!(
            read.iter()
                .map(|label| label.name.as_str())
                .collect::<Vec<_>>(),
            ["bug", "ui"]
        );
        assert!(store.labels_of(other.number).await.unwrap().is_empty());

        let replaced = store
            .set_labels(issue.number, &["docs".to_string()])
            .await
            .unwrap();
        assert_eq!(replaced.len(), 1);
        assert_eq!(replaced[0].name, "docs");
        assert_eq!(
            store
                .labels_of(issue.number)
                .await
                .unwrap()
                .iter()
                .map(|label| label.name.clone())
                .collect::<Vec<_>>(),
            ["docs"]
        );

        let error = store
            .set_labels(
                issue.number,
                &[
                    "docs".to_string(),
                    "nope".to_string(),
                    "missing".to_string(),
                ],
            )
            .await
            .unwrap_err();
        let message = refusal_message(&error).unwrap();
        assert!(message.contains("'nope'"), "{message}");
        assert!(message.contains("'missing'"), "{message}");
        assert_eq!(
            store
                .labels_of(issue.number)
                .await
                .unwrap()
                .iter()
                .map(|label| label.name.clone())
                .collect::<Vec<_>>(),
            ["docs"],
            "an unknown label leaves the previous set untouched"
        );

        assert!(store
            .set_labels(issue.number, &[])
            .await
            .unwrap()
            .is_empty());
        assert!(store.labels_of(issue.number).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn deleting_a_catalog_label_cascades_to_issue_labels_in_one_transaction() {
        let (_tmp, _db, store, labels) = store().await;
        labels.create("bug", "#dc2626", None, None).await.unwrap();
        labels.create("docs", "#059669", None, None).await.unwrap();
        let one = store
            .create("demo", "one", "", "ada", 1, None)
            .await
            .unwrap();
        let two = store
            .create("demo", "two", "", "ada", 2, None)
            .await
            .unwrap();
        store
            .set_labels(one.number, &["bug".to_string()])
            .await
            .unwrap();
        store
            .set_labels(two.number, &["bug".to_string(), "docs".to_string()])
            .await
            .unwrap();

        assert!(
            labels.delete("BUG", None).await.unwrap(),
            "case-insensitive delete"
        );
        assert!(store.labels_of(one.number).await.unwrap().is_empty());
        assert_eq!(
            store
                .labels_of(two.number)
                .await
                .unwrap()
                .iter()
                .map(|label| label.name.clone())
                .collect::<Vec<_>>(),
            ["docs"]
        );

        // The attachment rows are GONE, not merely hidden: re-creating the
        // label under the same name must not resurrect it on either issue.
        labels.create("bug", "#dc2626", None, None).await.unwrap();
        assert!(store.labels_of(one.number).await.unwrap().is_empty());
        assert_eq!(
            store
                .labels_of(two.number)
                .await
                .unwrap()
                .iter()
                .map(|label| label.name.clone())
                .collect::<Vec<_>>(),
            ["docs"]
        );
    }

    #[tokio::test]
    async fn labels_of_skips_names_whose_catalog_row_is_gone() {
        let (_tmp, _db, store, labels) = store().await;
        labels.create("bug", "#dc2626", None, None).await.unwrap();
        labels.create("docs", "#059669", None, None).await.unwrap();
        let issue = store.create("demo", "t", "", "ada", 1, None).await.unwrap();
        store
            .set_labels(issue.number, &["bug".to_string(), "docs".to_string()])
            .await
            .unwrap();
        // Simulate a catalog row removed outside the store (an older build):
        // the attachment remains but must not surface as a phantom label.
        let txn = _db.begin_write().unwrap();
        {
            let mut catalog = txn.open_table(label_store::LABELS).unwrap();
            catalog.remove("bug").unwrap();
        }
        txn.commit().unwrap();
        let read = store.labels_of(issue.number).await.unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].name, "docs");
    }
}
