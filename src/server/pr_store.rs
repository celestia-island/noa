//! Self-hosted pull-request store (P6#B2) — redb-backed PR records served by
//! noa-server so PRs can be created and merged on the user's own platform.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

use redb::{ReadableDatabase, ReadableTable, TableDefinition};

use crate::error::Result;
use crate::forge::PrMetadata;

const PRS: TableDefinition<u64, &[u8]> = TableDefinition::new("prs");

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

    pub async fn list(
        &self,
        repo: Option<&str>,
        base: Option<&str>,
        state: Option<&str>,
        milestone: Option<&str>,
    ) -> Result<Vec<PrRecord>> {
        let db = self.db.clone();
        let repo = repo.map(str::to_string);
        let base = base.map(str::to_string);
        let state = state.map(str::to_string);
        let milestone = milestone.map(str::to_string);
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
                out.push((number, record.milestone));
            }
            Ok(out)
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::PrMetadata;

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

        assert_eq!(store.list(None, None, None, None).await.unwrap().len(), 2);
        assert_eq!(
            store
                .list(None, None, Some("open"), None)
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            store
                .list(None, Some("release"), None, None)
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            store
                .list(Some("other"), None, None, None)
                .await
                .unwrap()
                .len(),
            0
        );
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

        let v1 = store.list(None, None, None, Some("v1")).await.unwrap();
        assert_eq!(v1.iter().map(|r| r.number).collect::<Vec<_>>(), [3, 1]);
        assert!(store
            .list(None, None, None, Some("v2"))
            .await
            .unwrap()
            .is_empty());
        // Composes with the state filter.
        let open = store
            .list(None, None, Some("open"), Some("v1"))
            .await
            .unwrap();
        assert_eq!(open.iter().map(|r| r.number).collect::<Vec<_>>(), [1]);
        assert_eq!(store.list(None, None, None, None).await.unwrap().len(), 3);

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
}
