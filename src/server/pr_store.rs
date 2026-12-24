//! Self-hosted pull-request store (P6#B2) — redb-backed PR records served by
//! noa-server so PRs can be created and merged on the user's own platform.
//!
//! The request's title and description are editable in place (slice 7d):
//! [`PrStore::update_fields`] applies a partial edit in ONE write
//! transaction -- read, canonicalise, rewrite, and the `merge_request.updated`
//! event appended through the hook in the same commit -- the issue lane's
//! `update` on the request side. A MERGED request is immutable history and
//! refused; an open or closed one is editable. A refusal this module states
//! itself (a blank or over-long title, an over-long body, a merged request) is
//! a [`PrRefusal`]: the RPC lane maps it to INVALID_PARAMS carrying this
//! message, never to an opaque 500.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

use redb::{ReadableDatabase, ReadableTable, TableDefinition};

use super::event_store::{merge_request_subject, EventHook, EventStore};
use crate::error::Result;
use crate::forge::PrMetadata;

const PRS: TableDefinition<u64, &[u8]> = TableDefinition::new("prs");

/// Longest pull-request title a write accepts (create and edit alike), in
/// characters (any script): the issue lane's cap.
pub const MAX_PR_TITLE_CHARS: usize = 200;

/// Longest pull-request body a write accepts (create and edit alike), in
/// UTF-8 bytes: the issue lane's cap.
pub const MAX_PR_BODY_BYTES: usize = 64 * 1024;

/// A refusal a PR write states itself: a blank or over-long title, an
/// over-long body (either lane), or an edit of a MERGED request (the edit
/// lane alone). The message is the
/// caller-facing reason; the RPC lane turns it into INVALID_PARAMS with this
/// text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct PrRefusal(pub String);

/// The caller-facing message when a store failure is a [`PrRefusal`];
/// `None` means a storage fault that belongs in the server log, not the wire.
pub fn refusal_message(error: &anyhow::Error) -> Option<String> {
    error
        .downcast_ref::<PrRefusal>()
        .map(|PrRefusal(message)| message.clone())
}

fn refuse(message: impl Into<String>) -> anyhow::Error {
    PrRefusal(message.into()).into()
}

/// The stored spelling of a request title: trimmed, 1..=200 characters.
/// BOTH write lanes go through here (`create` and `update_fields`), so a
/// record can never hold a padded or over-long title that the edit lane
/// would then refuse to put back.
pub fn canonical_title(raw: &str) -> std::result::Result<String, PrRefusal> {
    let title = raw.trim();
    if title.is_empty() {
        return Err(PrRefusal(
            "pull request title must not be empty".to_string(),
        ));
    }
    let chars = title.chars().count();
    if chars > MAX_PR_TITLE_CHARS {
        return Err(PrRefusal(format!(
            "pull request title is {chars} characters; at most {MAX_PR_TITLE_CHARS} are allowed"
        )));
    }
    Ok(title.to_string())
}

/// The stored spelling of a request description: trimmed, at most
/// [MAX_PR_BODY_BYTES]. Shared by both write lanes (see [canonical_title]).
pub fn canonical_body(raw: &str) -> std::result::Result<String, PrRefusal> {
    let body = raw.trim();
    if body.len() > MAX_PR_BODY_BYTES {
        return Err(PrRefusal(format!(
            "pull request body is {} bytes; at most {MAX_PR_BODY_BYTES} are stored",
            body.len()
        )));
    }
    Ok(body.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/pr_record.ts")]
pub struct PrRecord {
    #[ts(type = "number")]
    pub number: u64,
    /// Repository namespace (default `"default"`).
    pub repo: String,
    pub title: String,
    pub body: String,
    /// `open` | `closed` | `merged`.
    pub state: String,
    /// Base workspace name (merge target).
    pub base: String,
    /// Head workspace name (merge source).
    pub head: String,
    /// Snapshot id of the base head at creation time (three-way merge base).
    pub base_snapshot: String,
    /// The author name the CLIENT sent at creation: free text, shown as the
    /// request's author and nothing more. It is NOT an identity.
    pub author: String,
    /// The identity NAME that created the record (the connection on either
    /// lane), stamped by the server over whatever the body carried. The review
    /// gate excludes this name's own verdicts, so a self-approval cannot
    /// count whatever `author` says. `None` only on records written before the
    /// field existed, which fall back to `author`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub created_by: Option<String>,
    /// Unix seconds.
    #[ts(type = "number")]
    pub created_at: i64,
    /// The ONE milestone the request belongs to: the catalog's canonical
    /// (lowercase) name. Absent = none. Set on create (`CreatePrBody`'s
    /// `milestone`, which must exist in the catalog) and through
    /// `prs.milestone.set`; deleting the catalog row CLEARS it on every
    /// request naming it (`milestone_store::delete`, one transaction), so
    /// a record never points past the catalog for longer than that write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub milestone: Option<String>,
    /// The ONE identity name the request is assigned to: a KNOWN user
    /// name (`users` table) or the bootstrap identity `bootstrap`. Absent =
    /// unassigned. Set on create (`CreatePrBody`'s `assignee`) and through
    /// `prs.assignee.set`, both checked against the user registry in the
    /// same write transaction as the record (`pr_people`); deleting the
    /// user CLEARS it on every request naming them (`UserRegistry::delete`,
    /// one transaction), so a record never names a user the registry no
    /// longer holds for longer than that write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub assignee: Option<String>,
    /// The identity names asked to review the request: distinct, sorted,
    /// each a KNOWN user name or `bootstrap`, and never the request's own
    /// author (`created_by`, else `author`) -- a self-review is not a
    /// review (the review gate already excludes that name). Always on the
    /// wire (empty = none); a record written before the field existed
    /// decodes with an empty list. Deleting a user drops them from every
    /// list naming them, in the same transaction as the registry delete.
    #[serde(default)]
    pub reviewers: Vec<String>,
    /// Snapshot id produced by the server-side merge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_snapshot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<PrMetadata>,
}

impl PrRecord {
    /// The identity whose own verdicts never count toward the review gate:
    /// the connection that CREATED the record when it is known (every record
    /// written since `created_by` landed), else the client-sent `author`.
    /// Both the merge gate and the console's summary exclude this one name,
    /// so the count the console explains is the count the gate enforces.
    pub fn gate_author(&self) -> &str {
        self.created_by.as_deref().unwrap_or(self.author.as_str())
    }
}

#[derive(Clone)]
pub struct PrStore {
    db: Arc<redb::Database>,
}

impl PrStore {
    pub fn new(db: Arc<redb::Database>) -> Result<Self> {
        let store = PrStore { db };
        store.ensure_table()?;
        Ok(store)
    }

    fn ensure_table(&self) -> Result<()> {
        let txn = self.db.begin_write()?;
        txn.open_table(PRS)?;
        txn.commit()?;
        Ok(())
    }

    /// Creates a PR record with the next sequential number, atomically.
    /// The next sequential record number, inside a caller's write
    /// transaction (the catalog-checked create in `milestone_store` needs it
    /// in the same transaction as its insert).
    pub(crate) fn next_number_in(txn: &redb::WriteTransaction) -> Result<u64> {
        let table = txn.open_table(PRS)?;
        let last = table.last()?;
        let next = last.map(|(k, _)| k.value() + 1).unwrap_or(1);
        drop(table);
        Ok(next)
    }

    pub async fn create(&self, mut record: PrRecord) -> Result<PrRecord> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            {
                let next = Self::next_number_in(&txn)?;
                record.number = next;
                // to_vec_named: structs with skip_serializing_if must use the
                // map representation, otherwise element-skipping breaks the
                // positional (array) layout on read-back.
                Self::write_in(&txn, &record)?;
            }
            txn.commit()?;
            Ok(record)
        })
        .await?
    }

    pub async fn get(&self, number: u64) -> Result<Option<PrRecord>> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let table = txn.open_table(PRS)?;
            match table.get(number)? {
                Some(guard) => {
                    let record: PrRecord = rmp_serde::from_slice(guard.value())?;
                    Ok(Some(record))
                }
                None => Ok(None),
            }
        })
        .await?
    }

    pub async fn put(&self, record: &PrRecord) -> Result<()> {
        let db = self.db.clone();
        let number = record.number;
        let data = rmp_serde::to_vec_named(record)?;
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            {
                let mut table = txn.open_table(PRS)?;
                table.insert(number, data.as_slice())?;
            }
            txn.commit()?;
            Ok(())
        })
        .await?
    }

    /// Read one record INSIDE a caller's write transaction: the milestone
    /// lane edits a record's `milestone` field in the same transaction that
    /// checks the catalog (`milestone_store::set_on_pr`), so a concurrent
    /// delete of that milestone cannot slip between the check and the
    /// write. The caller owns the commit.
    pub(crate) fn read_in(txn: &redb::WriteTransaction, number: u64) -> Result<Option<PrRecord>> {
        let table = txn.open_table(PRS)?;
        // Copy the bytes out so the row guard is gone before the caller
        // touches the transaction again.
        let Some(bytes) = table.get(number)?.map(|guard| guard.value().to_vec()) else {
            return Ok(None);
        };
        Ok(Some(rmp_serde::from_slice(&bytes)?))
    }

    /// Write one record INSIDE a caller's write transaction (see
    /// [`Self::read_in`]); the caller owns the commit.
    pub(crate) fn write_in(txn: &redb::WriteTransaction, record: &PrRecord) -> Result<()> {
        let mut table = txn.open_table(PRS)?;
        let data = rmp_serde::to_vec_named(record)?;
        table.insert(record.number, data.as_slice())?;
        Ok(())
    }

    /// Apply a partial edit to one request's title and description in ONE
    /// write transaction, the issue lane's `update` on the request side.
    /// Only the fields given change (absent / `None` keeps the stored one).
    /// A MERGED request is immutable history and refused naming it -- a
    /// CLOSED one is editable (a typo fix on it is legitimate and moves no
    /// state); the state is decided BEFORE any field is looked at, exactly
    /// as the review lane
    /// refuses a request that is no longer open before it reads the body.
    /// The given fields are then canonicalised BEFORE anything is written
    /// (the title trimmed, 1..=[MAX_PR_TITLE_CHARS] characters; the body
    /// trimmed, at most [MAX_PR_BODY_BYTES] UTF-8 bytes) and a bad one is
    /// refused naming it. Values equal to the stored ones, or a call with
    /// neither field, are a no-op: nothing is written, nothing is appended
    /// and the stored record is answered as it stands. A REAL change
    /// rewrites the record -- title and body only, every other field
    /// byte-identical -- and appends the hook's event (`merge_request.updated`)
    /// on the request's subject, titled with the NEW title, in the SAME
    /// transaction. The record has no `updated_at`: the event is the audit
    /// trail. `None` = no request by that number, nothing written.
    pub async fn update_fields(
        &self,
        number: u64,
        title: Option<&str>,
        body: Option<&str>,
        hook: Option<EventHook>,
    ) -> Result<Option<PrRecord>> {
        let title = title.map(str::to_string);
        let body = body.map(str::to_string);
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let updated = {
                let Some(mut record) = Self::read_in(&txn, number)? else {
                    return Ok(None);
                };
                if record.state == "merged" {
                    return Err(refuse(format!(
                        "pull request #{number} is merged — merged history is immutable and cannot be edited"
                    )));
                }
                let title = match title.as_deref() {
                    Some(raw) => Some(canonical_title(raw)?),
                    None => None,
                };
                let body = match body.as_deref() {
                    Some(raw) => Some(canonical_body(raw)?),
                    None => None,
                };
                // Supplying a field equal to the stored one is not a change:
                // only the fields that actually differ rewrite the record (the
                // no-op rule of the issue lane and of the state setters).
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
                Self::write_in(&txn, &record)?;
                if let Some(hook) = &hook {
                    EventStore::append_in(
                        &txn,
                        hook,
                        &merge_request_subject(&record.repo, record.number),
                        &record.title,
                        crate::now_micros() as i64,
                    )?;
                }
                record
            };
            txn.commit()?;
            Ok(Some(updated))
        })
        .await?
    }

    /// Clear the `milestone` field on every record naming `name`, inside
    /// the caller's write transaction -- the cascade half of
    /// `milestone_store::delete`. Returns how many records changed; a
    /// record that never named it is not rewritten.
    pub(crate) fn clear_milestone_in(txn: &redb::WriteTransaction, name: &str) -> Result<u32> {
        let mut table = txn.open_table(PRS)?;
        let mut touched: Vec<u64> = Vec::new();
        for entry in table.iter()? {
            let (key, value) = entry?;
            let record: PrRecord = rmp_serde::from_slice(value.value())?;
            if record.milestone.as_deref() == Some(name) {
                touched.push(key.value());
            }
        }
        // Collect first, mutate after: a write during an open iteration
        // would invalidate the cursor.
        for number in &touched {
            let Some(bytes) = table.get(*number)?.map(|guard| guard.value().to_vec()) else {
                continue;
            };
            let mut record: PrRecord = rmp_serde::from_slice(&bytes)?;
            record.milestone = None;
            let data = rmp_serde::to_vec_named(&record)?;
            table.insert(*number, data.as_slice())?;
        }
        Ok(touched.len() as u32)
    }

    /// Clear `name` from every record's PEOPLE fields, inside the caller's
    /// write transaction -- the cascade half of `UserRegistry::delete`.
    /// A record naming the user as assignee loses the field (counted in
    /// [`PeopleCascade::assignee`]); a record listing them as reviewer
    /// drops them from the list ([`PeopleCascade::reviewers`]); a record
    /// doing both is counted twice and rewritten once; a record that never
    /// named them is not rewritten. Deleting the bootstrap identity is
    /// impossible (it is not a registry row), so `bootstrap` never clears.
    pub(crate) fn clear_person_in(
        txn: &redb::WriteTransaction,
        name: &str,
    ) -> Result<PeopleCascade> {
        let mut table = txn.open_table(PRS)?;
        let mut touched: Vec<u64> = Vec::new();
        for entry in table.iter()? {
            let (key, value) = entry?;
            let record: PrRecord = rmp_serde::from_slice(value.value())?;
            if record.assignee.as_deref() == Some(name)
                || record.reviewers.iter().any(|r| r == name)
            {
                touched.push(key.value());
            }
        }
        let mut cascade = PeopleCascade::default();
        // Collect first, mutate after: a write during an open iteration
        // would invalidate the cursor.
        for number in &touched {
            let Some(bytes) = table.get(*number)?.map(|guard| guard.value().to_vec()) else {
                continue;
            };
            let mut record: PrRecord = rmp_serde::from_slice(&bytes)?;
            if record.assignee.as_deref() == Some(name) {
                record.assignee = None;
                cascade.assignee += 1;
            }
            let before = record.reviewers.len();
            record.reviewers.retain(|reviewer| reviewer != name);
            if record.reviewers.len() != before {
                cascade.reviewers += 1;
            }
            let data = rmp_serde::to_vec_named(&record)?;
            table.insert(*number, data.as_slice())?;
        }
        Ok(cascade)
    }

    pub async fn list(&self, filters: PrFilters<'_>) -> Result<Vec<PrRecord>> {
        let db = self.db.clone();
        let repo = filters.repo.map(str::to_string);
        let base = filters.base.map(str::to_string);
        let state = filters.state.map(str::to_string);
        let milestone = filters.milestone.map(str::to_string);
        let assignee = filters.assignee.map(str::to_string);
        let reviewer = filters.reviewer.map(str::to_string);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let table = txn.open_table(PRS)?;
            let mut records = Vec::new();
            for entry in table.iter()? {
                let (_, value) = entry?;
                let record: PrRecord = rmp_serde::from_slice(value.value())?;
                if let Some(r) = &repo {
                    if record.repo != *r {
                        continue;
                    }
                }
                if let Some(b) = &base {
                    if record.base != *b {
                        continue;
                    }
                }
                if let Some(s) = &state {
                    if record.state != *s {
                        continue;
                    }
                }
                // Exact match on the canonical name. An empty string is the
                // query string's "no filter"; the handlers normalise it
                // away, so it is never matched literally here.
                if let Some(m) = &milestone {
                    if record.milestone.as_deref() != Some(m.as_str()) {
                        continue;
                    }
                }
                // The assignee filter is an exact match on the field; the
                // reviewer filter is MEMBERSHIP in the list. Both are
                // spelled exactly like the milestone filter: the handlers
                // normalise an empty query value away, so it is never
                // matched literally here.
                if let Some(a) = &assignee {
                    if record.assignee.as_deref() != Some(a.as_str()) {
                        continue;
                    }
                }
                if let Some(r) = &reviewer {
                    if !record.reviewers.iter().any(|reviewer| reviewer == r) {
                        continue;
                    }
                }
                records.push(record);
            }
            records.sort_by_key(|r| std::cmp::Reverse(r.number));
            Ok(records)
        })
        .await?
    }

    /// The milestone of many requests in ONE read, for the merge-request
    /// list's column: one entry per stored request named (sorted by
    /// number, duplicates collapsed, unknown numbers skipped), each
    /// carrying that record's `milestone` (`None` for a request with none).
    /// A name the catalog no longer holds is passed through verbatim --
    /// the page decides how to paint it; the store never invents a record.
    pub async fn milestones_of(&self, numbers: &[u64]) -> Result<Vec<(u64, Option<String>)>> {
        self.pick_of(numbers, |record| record.milestone.clone())
            .await
    }

    /// The assignee of many requests in ONE read, for the merge-request
    /// list's column, under the `milestones_of` rules: sorted, deduped,
    /// unknown numbers skipped; `None` for an unassigned request.
    pub async fn assignees_of(&self, numbers: &[u64]) -> Result<Vec<(u64, Option<String>)>> {
        self.pick_of(numbers, |record| record.assignee.clone())
            .await
    }

    /// The reviewers of many requests in ONE read, for the merge-request
    /// list's column, under the `milestones_of` rules; the stored list
    /// (distinct, sorted; empty = none) is passed through verbatim -- a
    /// name the registry no longer holds is painted as what it is.
    pub async fn reviewers_of(&self, numbers: &[u64]) -> Result<Vec<(u64, Vec<String>)>> {
        self.pick_of(numbers, |record| record.reviewers.clone())
            .await
    }

    /// One pass over the stored records `numbers` names: numbers are
    /// sorted and deduped, a number with no stored request is skipped, and
    /// each remaining record contributes `pick(record)`. The bulk reads
    /// of the merge-request list (`milestones_of`, `assignees_of`,
    /// `reviewers_of`) are this with a different field.
    async fn pick_of<T: Send + 'static>(
        &self,
        numbers: &[u64],
        pick: fn(&PrRecord) -> T,
    ) -> Result<Vec<(u64, T)>> {
        let db = self.db.clone();
        let mut wanted = numbers.to_vec();
        wanted.sort_unstable();
        wanted.dedup();
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let table = txn.open_table(PRS)?;
            let mut out = Vec::with_capacity(wanted.len());
            for number in wanted {
                let Some(bytes) = table.get(number)?.map(|guard| guard.value().to_vec()) else {
                    continue;
                };
                let record: PrRecord = rmp_serde::from_slice(&bytes)?;
                out.push((number, pick(&record)));
            }
            Ok(out)
        })
        .await?
    }
}

/// The filters [`PrStore::list`] applies, every one of them BEFORE any
/// pagination (the handlers' `limit` / `offset` act on the filtered set).
/// Each field is an exact match on the stored value; `None` is no filter,
/// and the handlers normalise an empty query value to `None`, so an empty
/// string is never matched literally.
#[derive(Debug, Clone, Copy, Default)]
pub struct PrFilters<'a> {
    /// Repository namespace.
    pub repo: Option<&'a str>,
    /// Base workspace name.
    pub base: Option<&'a str>,
    /// `open` | `closed` | `merged`.
    pub state: Option<&'a str>,
    /// The milestone's catalog name.
    pub milestone: Option<&'a str>,
    /// The assignee's identity name, exact match on the field.
    pub assignee: Option<&'a str>,
    /// A reviewer's identity name: MEMBERSHIP in the `reviewers` list.
    pub reviewer: Option<&'a str>,
}

/// What the people cascade of a user delete changed, for the answer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/people_cascade.ts")]
pub struct PeopleCascade {
    /// Requests whose `assignee` named the user and lost the field.
    pub assignee: u32,
    /// Requests whose `reviewers` named the user and dropped them.
    pub reviewers: u32,
    /// Review verdicts the user cast, removed so a deleted identity's
    /// approval stops counting (and their change request stops vetoing).
    pub verdicts: u32,
    /// Comments the user posted, removed with them.
    pub comments: u32,
    /// Thread rows changed when the user was deleted (deleted whole or
    /// rewritten): their posts were removed and any thread they resolved was
    /// reopened; a thread whose opening post was theirs is deleted whole.
    pub threads: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::PrMetadata;
    use crate::server::event_store::{EventFilter, EventKind};

    fn record(number: u64) -> PrRecord {
        PrRecord {
            number,
            repo: "default".to_string(),
            title: "t".to_string(),
            body: String::new(),
            state: "open".to_string(),
            base: "master".to_string(),
            head: "feat/x".to_string(),
            base_snapshot: "noa_base".to_string(),
            author: "lab".to_string(),
            created_by: Some("lab".to_string()),
            created_at: 100,
            milestone: None,
            assignee: None,
            reviewers: Vec::new(),
            merge_snapshot: None,
            metadata: None,
        }
    }

    /// A record pointed at a milestone, for the filter and bulk tests.
    fn record_on(number: u64, milestone: &str) -> PrRecord {
        let mut r = record(number);
        r.milestone = Some(milestone.to_string());
        r
    }

    /// The milestone filter, spelled once for the filter tests.
    fn milestone(name: &str) -> PrFilters<'_> {
        PrFilters {
            milestone: Some(name),
            ..PrFilters::default()
        }
    }

    async fn store() -> (tempfile::TempDir, PrStore) {
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("prs.redb"))
                .unwrap(),
        );
        let store = PrStore::new(db).unwrap();
        (tmp, store)
    }

    #[tokio::test]
    async fn test_create_assigns_sequential_numbers() {
        let (_tmp, store) = store().await;
        let a = store.create(record(0)).await.unwrap();
        let b = store.create(record(0)).await.unwrap();
        let c = store.create(record(0)).await.unwrap();
        assert_eq!(a.number, 1);
        assert_eq!(b.number, 2);
        assert_eq!(c.number, 3);
    }

    #[tokio::test]
    async fn test_get_and_put() {
        let (_tmp, store) = store().await;
        let created = store.create(record(0)).await.unwrap();
        assert!(store.get(created.number).await.unwrap().is_some());
        assert!(store.get(999).await.unwrap().is_none());

        let mut merged = created.clone();
        merged.state = "merged".to_string();
        merged.merge_snapshot = Some("noa_merged".to_string());
        store.put(&merged).await.unwrap();
        let loaded = store.get(created.number).await.unwrap().unwrap();
        assert_eq!(loaded.state, "merged");
        assert_eq!(loaded.merge_snapshot.as_deref(), Some("noa_merged"));
    }

    #[tokio::test]
    async fn test_list_filters() {
        let (_tmp, store) = store().await;
        let mut r = record(0);
        r.state = "open".to_string();
        r.base = "master".to_string();
        store.create(r).await.unwrap();
        let mut r = record(0);
        r.state = "merged".to_string();
        r.base = "release".to_string();
        store.create(r).await.unwrap();

        let all = store.list(PrFilters::default()).await.unwrap();
        assert_eq!(all.len(), 2);
        let open = store
            .list(PrFilters {
                state: Some("open"),
                ..PrFilters::default()
            })
            .await
            .unwrap();
        assert_eq!(open.len(), 1);
        let release = store
            .list(PrFilters {
                base: Some("release"),
                ..PrFilters::default()
            })
            .await
            .unwrap();
        assert_eq!(release.len(), 1);
        let other = store
            .list(PrFilters {
                repo: Some("other"),
                ..PrFilters::default()
            })
            .await
            .unwrap();
        assert!(other.is_empty());
    }

    /// The milestone filter is an exact match on the canonical name and
    /// composes with the other filters; no filter returns everything, and
    /// the bulk read answers one entry per stored request, sorted.
    #[tokio::test]
    async fn test_milestone_filter_and_bulk_read() {
        let (_tmp, store) = store().await;
        store.create(record_on(0, "v1")).await.unwrap();
        store.create(record(0)).await.unwrap();
        store
            .create(PrRecord {
                state: "closed".to_string(),
                ..record_on(0, "v1")
            })
            .await
            .unwrap();

        let v1 = store.list(milestone("v1")).await.unwrap();
        assert_eq!(v1.iter().map(|r| r.number).collect::<Vec<_>>(), [3, 1]);
        assert!(store.list(milestone("v2")).await.unwrap().is_empty());
        // Composes with the state filter.
        let open = store
            .list(PrFilters {
                state: Some("open"),
                milestone: Some("v1"),
                ..PrFilters::default()
            })
            .await
            .unwrap();
        assert_eq!(open.iter().map(|r| r.number).collect::<Vec<_>>(), [1]);
        assert_eq!(store.list(PrFilters::default()).await.unwrap().len(), 3);

        let bulk = store.milestones_of(&[2, 999, 1, 1]).await.unwrap();
        assert_eq!(
            bulk,
            vec![(1, Some("v1".to_string())), (2, None)],
            "sorted, deduped, unknown skipped"
        );
    }

    /// `created_by` is the gate's author exclusion, so it survives the store
    /// round-trip; a record written before the field existed (no key in the
    /// bytes) decodes with `None`, which the gate reads as `author`.
    #[tokio::test]
    async fn test_created_by_roundtrips_and_absent_means_none() {
        let (_tmp, store) = store().await;
        let created = store.create(record(0)).await.unwrap();
        assert_eq!(created.created_by.as_deref(), Some("lab"));
        assert_eq!(
            store.get(created.number).await.unwrap().unwrap().created_by,
            Some("lab".to_string())
        );

        // The pre-field shape: the key is absent, exactly as an older record
        // was written.
        let mut old = record(0);
        old.created_by = None;
        let bytes = rmp_serde::to_vec_named(&old).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("created_by"));
        let loaded: PrRecord = rmp_serde::from_slice(&bytes).unwrap();
        assert_eq!(loaded.created_by, None);
    }

    #[tokio::test]
    async fn test_metadata_roundtrip() {
        let (_tmp, store) = store().await;
        let mut r = record(0);
        r.metadata = Some(PrMetadata {
            model: Some("deepseek/deepseek-chat".to_string()),
            input_tokens: Some(10),
            output_tokens: Some(20),
            cost_usd: Some(0.001),
        });
        let created = store.create(r).await.unwrap();
        let loaded = store.get(created.number).await.unwrap().unwrap();
        assert_eq!(
            loaded.metadata.unwrap().model.as_deref(),
            Some("deepseek/deepseek-chat")
        );
    }

    /// `milestone` is a plain optional on the record: it survives the
    /// round-trip, a record written before the field existed (no key in the
    /// bytes) decodes with `None`, and the cascade clears it in place.
    #[tokio::test]
    async fn test_milestone_roundtrip_and_cascade_clear() {
        let (_tmp, store) = store().await;
        let created = store.create(record_on(0, "v1")).await.unwrap();
        assert_eq!(created.milestone.as_deref(), Some("v1"));
        assert_eq!(
            store.get(created.number).await.unwrap().unwrap().milestone,
            Some("v1".to_string())
        );
        let plain = store.create(record(0)).await.unwrap();
        let bytes = rmp_serde::to_vec_named(&plain).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("milestone"));
        let loaded: PrRecord = rmp_serde::from_slice(&bytes).unwrap();
        assert_eq!(loaded.milestone, None);

        // The cascade half, as the milestone store calls it: inside one
        // write transaction only the records naming the milestone change.
        let txn = store.db.begin_write().unwrap();
        let cleared = PrStore::clear_milestone_in(&txn, "v1").unwrap();
        txn.commit().unwrap();
        assert_eq!(cleared, 1);
        assert_eq!(
            store.get(created.number).await.unwrap().unwrap().milestone,
            None
        );
    }

    /// `assignee` and `reviewers` are plain fields on the record: they
    /// survive the round-trip (`assignee` absent when unset, `reviewers`
    /// always on the wire), a record written before the fields existed
    /// decodes with none / an empty list, the list filters narrow on them
    /// before any pagination, the bulk reads answer one entry per stored
    /// request, and the user-delete cascade clears both fields in place.
    #[tokio::test]
    async fn test_people_roundtrip_filters_bulk_and_cascade() {
        let (_tmp, store) = store().await;
        let mut assigned = record(0);
        assigned.assignee = Some("alice".to_string());
        assigned.reviewers = vec!["bob".to_string(), "carol".to_string()];
        let created = store.create(assigned).await.unwrap();
        assert_eq!(created.assignee.as_deref(), Some("alice"));
        assert_eq!(created.reviewers, ["bob", "carol"]);
        let loaded = store.get(created.number).await.unwrap().unwrap();
        assert_eq!(loaded.assignee.as_deref(), Some("alice"));
        assert_eq!(loaded.reviewers, ["bob", "carol"].map(String::from));
        let plain = store.create(record(0)).await.unwrap();
        let bytes = rmp_serde::to_vec_named(&plain).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("assignee"));
        assert!(String::from_utf8_lossy(&bytes).contains("reviewers"));
        // The pre-field shape: neither key in the bytes, exactly as an older
        // record was written.
        let mut old = rmp_serde::from_slice::<serde_json::Value>(&bytes).unwrap();
        old.as_object_mut().unwrap().remove("reviewers");
        let old_bytes = rmp_serde::to_vec_named(&old).unwrap();
        let loaded: PrRecord = rmp_serde::from_slice(&old_bytes).unwrap();
        assert_eq!(loaded.assignee, None);
        assert!(loaded.reviewers.is_empty());

        let mut second = record(0);
        second.reviewers = vec!["carol".to_string(), "dave".to_string()];
        let second = store.create(second).await.unwrap();
        let numbers =
            |records: &[PrRecord]| -> Vec<u64> { records.iter().map(|r| r.number).collect() };
        let alice = store
            .list(PrFilters {
                assignee: Some("alice"),
                ..PrFilters::default()
            })
            .await
            .unwrap();
        assert_eq!(
            numbers(&alice),
            [created.number],
            "exact match on the field"
        );
        let carol = store
            .list(PrFilters {
                reviewer: Some("carol"),
                ..PrFilters::default()
            })
            .await
            .unwrap();
        assert_eq!(
            numbers(&carol),
            [second.number, created.number],
            "membership, newest first"
        );
        let nobody = store
            .list(PrFilters {
                reviewer: Some("nobody"),
                ..PrFilters::default()
            })
            .await
            .unwrap();
        assert!(nobody.is_empty());
        let composed = store
            .list(PrFilters {
                reviewer: Some("carol"),
                assignee: Some("alice"),
                ..PrFilters::default()
            })
            .await
            .unwrap();
        assert_eq!(numbers(&composed), [created.number]);
        assert_eq!(store.list(PrFilters::default()).await.unwrap().len(), 3);

        let wanted = &[plain.number, 999, created.number, created.number];
        assert_eq!(
            store.assignees_of(wanted).await.unwrap(),
            vec![
                (created.number, Some("alice".to_string())),
                (plain.number, None)
            ],
            "sorted, deduped, unknown skipped"
        );
        assert_eq!(
            store.reviewers_of(wanted).await.unwrap(),
            vec![
                (created.number, vec!["bob".to_string(), "carol".to_string()]),
                (plain.number, Vec::new()),
            ],
            "the stored list verbatim; empty for a request with none"
        );

        // The cascade half, as the registry delete calls it: inside one
        // write transaction both fields clear, each counted.
        let txn = store.db.begin_write().unwrap();
        let cascade = PrStore::clear_person_in(&txn, "alice").unwrap();
        assert_eq!(
            cascade,
            PeopleCascade {
                assignee: 1,
                reviewers: 0,
                verdicts: 0,
                comments: 0,
                threads: 0
            }
        );
        let cascade = PrStore::clear_person_in(&txn, "carol").unwrap();
        assert_eq!(
            cascade,
            PeopleCascade {
                assignee: 0,
                reviewers: 2,
                verdicts: 0,
                comments: 0,
                threads: 0
            }
        );
        txn.commit().unwrap();
        let first = store.get(created.number).await.unwrap().unwrap();
        assert_eq!(first.assignee, None);
        assert_eq!(first.reviewers, ["bob"].map(String::from));
        let second = store.get(second.number).await.unwrap().unwrap();
        assert_eq!(second.reviewers, ["dave"].map(String::from));
        // A record that names the user BOTH ways is counted twice.
        let mut both = record(0);
        both.assignee = Some("erin".to_string());
        both.reviewers = vec!["erin".to_string()];
        store.create(both).await.unwrap();
        let txn = store.db.begin_write().unwrap();
        let cascade = PrStore::clear_person_in(&txn, "erin").unwrap();
        txn.commit().unwrap();
        assert_eq!(
            cascade,
            PeopleCascade {
                assignee: 1,
                reviewers: 1,
                verdicts: 0,
                comments: 0,
                threads: 0
            }
        );
        assert_eq!(
            store.list(PrFilters::default()).await.unwrap().len(),
            4,
            "a cascade rewrites, it never drops a record"
        );
    }

    /// `update_fields` is the issue lane's `update` on the request side, in
    /// one transaction with its event: only the given fields change, and a
    /// real change rewrites the record (every other field byte-identical)
    /// and appends exactly ONE `merge_request.updated` on the request's
    /// subject, titled with the NEW title, attributed to the hook's actor.
    /// Equal fields and a no-field call write and append nothing; a blank or
    /// over-long title and an over-long body are refused naming the cap with
    /// the record untouched; a CLOSED request is editable while a MERGED one
    /// is refused naming merged history; an unknown number is `None`.
    #[tokio::test]
    async fn test_update_fields_edits_in_place_with_its_event() {
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("edit.redb"))
                .unwrap(),
        );
        let store = PrStore::new(db.clone()).unwrap();
        let events = EventStore::new(db).unwrap();
        let hook = || Some(EventHook::new(EventKind::MergeRequestUpdated, "ada"));
        /// The log, oldest first, as `(kind, actor, subject, title)`.
        async fn log(events: &EventStore) -> Vec<(String, String, String, String)> {
            let mut rows: Vec<_> = events
                .list(100, None, &EventFilter::default())
                .await
                .unwrap()
                .0
                .into_iter()
                .map(|event| (event.kind, event.actor, event.subject, event.title))
                .collect();
            rows.reverse();
            rows
        }

        let mut open = record(0);
        open.body = "Ship it".to_string();
        open.milestone = Some("v1".to_string());
        let open = store.create(open).await.unwrap();
        let subject = merge_request_subject(&open.repo, open.number);

        // The title alone, trimmed; the event rides the same transaction and
        // is titled with the title as it now stands.
        let updated = store
            .update_fields(open.number, Some("  Ship it now  "), None, hook())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated.title, "Ship it now");
        assert_eq!(updated.body, "Ship it");
        assert_eq!(updated.milestone.as_deref(), Some("v1"), "untouched");
        assert_eq!(updated.state, "open");
        assert_eq!(updated.created_at, open.created_at);
        assert_eq!(
            log(&events).await,
            [(
                "merge_request.updated".to_string(),
                "ada".to_string(),
                subject.clone(),
                "Ship it now".to_string()
            )]
        );
        // The body alone.
        let updated = store
            .update_fields(open.number, None, Some("With tests"), hook())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated.title, "Ship it now");
        assert_eq!(updated.body, "With tests");
        // Both at once.
        let updated = store
            .update_fields(open.number, Some("Both"), Some(""), hook())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (updated.title.as_str(), updated.body.as_str()),
            ("Both", "")
        );
        assert_eq!(
            log(&events)
                .await
                .iter()
                .map(|(kind, _, _, title)| (kind.clone(), title.clone()))
                .collect::<Vec<_>>(),
            [
                (
                    "merge_request.updated".to_string(),
                    "Ship it now".to_string()
                ),
                (
                    "merge_request.updated".to_string(),
                    "Ship it now".to_string()
                ),
                ("merge_request.updated".to_string(), "Both".to_string()),
            ],
            "one event per real change"
        );
        let stored = store.get(open.number).await.unwrap().unwrap();
        assert_eq!(stored.title, "Both");
        assert_eq!(stored.body, "");

        // Equal fields (even padded) and a no-field call are no-ops: the same
        // record back, nothing written, nothing appended.
        for (title, body) in [(Some(" Both "), None), (None, Some("")), (None, None)] {
            let same = store
                .update_fields(open.number, title, body, hook())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(same.title, "Both");
            assert_eq!(same.body, "");
        }
        assert_eq!(log(&events).await.len(), 3, "a no-op appends nothing");

        // Refusals name the cap and leave the record untouched, with no event.
        let over_title = "a".repeat(MAX_PR_TITLE_CHARS + 1);
        let over_body = "x".repeat(MAX_PR_BODY_BYTES + 1);
        for (title, body, needle) in [
            (Some("   "), None, "must not be empty"),
            (Some(over_title.as_str()), None, "at most 200"),
            (None, Some(over_body.as_str()), "at most 65536"),
        ] {
            let error = store
                .update_fields(open.number, title, body, hook())
                .await
                .unwrap_err();
            let message = refusal_message(&error).expect("a stated refusal");
            assert!(message.contains(needle), "{message}");
            assert_eq!(
                serde_json::to_value(store.get(open.number).await.unwrap().unwrap()).unwrap(),
                serde_json::to_value(&stored).unwrap()
            );
        }
        // Exactly at the caps is accepted.
        let at_cap = store
            .update_fields(
                open.number,
                Some(&"a".repeat(MAX_PR_TITLE_CHARS)),
                Some(&"x".repeat(MAX_PR_BODY_BYTES)),
                hook(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(at_cap.title.chars().count(), MAX_PR_TITLE_CHARS);
        assert_eq!(at_cap.body.len(), MAX_PR_BODY_BYTES);
        assert_eq!(log(&events).await.len(), 4);

        // A CLOSED request is editable (the edit moves no state); a MERGED
        // one is immutable history and refused naming it, record untouched.
        let mut closed = record(0);
        closed.state = "closed".to_string();
        let closed = store.create(closed).await.unwrap();
        let closed_edit = store
            .update_fields(closed.number, Some("A typo fixed"), None, hook())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(closed_edit.title, "A typo fixed");
        assert_eq!(closed_edit.state, "closed", "the edit moves no state");
        let mut merged = record(0);
        merged.state = "merged".to_string();
        let merged = store.create(merged).await.unwrap();
        let error = store
            .update_fields(merged.number, Some("Too late"), None, hook())
            .await
            .unwrap_err();
        assert_eq!(
            refusal_message(&error).as_deref(),
            Some(
                format!(
                    "pull request #{} is merged — merged history is immutable and cannot be edited",
                    merged.number
                )
                .as_str()
            )
        );
        assert_eq!(
            serde_json::to_value(store.get(merged.number).await.unwrap().unwrap()).unwrap(),
            serde_json::to_value(&merged).unwrap(),
            "the merged record stands untouched"
        );
        // The state is decided before any field is looked at.
        let error = store
            .update_fields(merged.number, Some("   "), None, hook())
            .await
            .unwrap_err();
        assert!(refusal_message(&error).unwrap().contains("merged history"));
        assert_eq!(log(&events).await.len(), 5);

        // An unknown number is `None`, and nothing is written for it.
        assert!(store
            .update_fields(999, Some("Nowhere"), None, hook())
            .await
            .unwrap()
            .is_none());
        assert_eq!(log(&events).await.len(), 5);
    }
}
