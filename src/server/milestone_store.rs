//! Pull-request milestones (slice 4c): the server-side milestone catalog
//! and the (at most one) milestone each pull request points at, redb-backed
//! exactly like `LabelStore`.
//!
//! One table of its own:
//!
//! * `milestones`, key `name` — the catalog: one row per milestone carrying
//!   the CANONICAL (lowercase) name, a title, an optional description, an
//!   optional due date (Unix microseconds) and a state (`open` | `closed`).
//!   A name is validated on the way in (1..=32 characters,
//!   `^[a-z0-9][a-z0-9-]*`) and lowercased before storage, so uniqueness is
//!   case-insensitive ("V1" and "v1" are the same milestone); the title is
//!   1..=80 characters after trimming.
//!
//! A request's milestone is NOT a join table this time: it is one field on
//! its own record (`PrRecord::milestone`), so a request's milestone is one
//! read of that record and the merge-request list reads a whole page in one
//! pass (`PrStore::milestones_of`). `set_on_pr` checks the catalog and
//! rewrites the record in ONE write transaction, so a milestone deleted
//! concurrently cannot leave a record pointing past the catalog.
//!
//! Deleting a catalog row CASCADES: every `prs` record naming it has the
//! field CLEARED in the SAME write transaction (both tables), so no request
//! can be left pointing at a milestone the catalog no longer knows, and the
//! call reports how many requests it cleared. Re-creating a milestone under
//! the same name must not resurrect it on any request (the field is gone,
//! not hidden).
//!
//! A refusal the lane states itself (a bad name or title, a duplicate name,
//! a milestone the catalog does not have) is a [`MilestoneRefusal`]: the
//! RPC lane maps it to INVALID_PARAMS with this message, never to an opaque
//! 500.
//!
//! `create_pr` is also the create path's ONE transaction for the request's
//! PEOPLE (slice 4d): after the milestone check it runs `pr_people::check_in`,
//! so the assignee and reviewers are validated against the user registry in
//! the same transaction as the catalog check and the insert -- an unknown
//! name (or the author as a reviewer) refuses the create and nothing is
//! written, exactly like an unknown milestone.
//!
//! The catalog writes are also activity events (slice 6a): with an
//! `EventHook`, `create` / `update` / `delete` append the milestone's
//! event and `create_pr` appends `merge_request.created` in the SAME write
//! transaction as the row. An update that changes nothing appends none.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

use redb::{ReadableDatabase, ReadableTable, TableDefinition};

use crate::error::Result;

use super::event_store::{merge_request_subject, milestone_subject, EventHook, EventStore};
use super::pr_store::{PrRecord, PrStore};

const MILESTONES: TableDefinition<&str, &[u8]> = TableDefinition::new("milestones");

/// Longest milestone name accepted, in characters (the alphabet is ASCII).
pub const MAX_MILESTONE_NAME_CHARS: usize = 32;

/// Longest milestone title accepted, in characters (any script).
pub const MAX_MILESTONE_TITLE_CHARS: usize = 80;

/// Longest milestone description accepted, in bytes (like a label's).
pub const MAX_MILESTONE_DESCRIPTION_BYTES: usize = 512;

/// A milestone's lifecycle state. The wire spells it lowercase.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "lowercase")]
#[ts(rename_all = "lowercase")]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/milestone_state.ts"
)]
pub enum MilestoneState {
    /// Open: the request's editor offers it to new requests.
    #[default]
    Open,
    /// Closed: kept for history, offered to no request.
    Closed,
}

/// One catalog milestone as the console reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/milestone_record.ts"
)]
pub struct MilestoneRecord {
    /// The canonical (lowercase) name: `^[a-z0-9][a-z0-9-]{0,31}$`.
    pub name: String,
    /// The display title: 1..=80 characters, trimmed.
    pub title: String,
    /// Free-text description; absent when not given (or given blank).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub description: Option<String>,
    /// Due date as Unix microseconds; absent = no due date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number", optional = nullable)]
    pub due_us: Option<i64>,
    /// `open` | `closed`.
    pub state: MilestoneState,
}

/// A refusal the milestone lane states itself: a bad name or title, a
/// duplicate catalog name, or a milestone the catalog does not have. The
/// message is the caller-facing reason; the RPC lane turns it into
/// INVALID_PARAMS with this text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct MilestoneRefusal(pub String);

/// The caller-facing message when a store failure is a
/// [`MilestoneRefusal`]; `None` means a storage fault that belongs in the
/// server log, not the wire.
pub fn refusal_message(error: &anyhow::Error) -> Option<String> {
    error
        .downcast_ref::<MilestoneRefusal>()
        .map(|MilestoneRefusal(message)| message.clone())
}

fn refuse(message: impl Into<String>) -> anyhow::Error {
    MilestoneRefusal(message.into()).into()
}

/// Canonicalise a milestone name: trim, lowercase, then validate
/// `^[a-z0-9][a-z0-9-]{0,31}$` (1..=32 characters). Lowercasing before
/// the check is what makes uniqueness case-insensitive.
fn canonical_name(raw: &str) -> std::result::Result<String, MilestoneRefusal> {
    let name = raw.trim().to_ascii_lowercase();
    if name.is_empty() {
        return Err(MilestoneRefusal(
            "milestone name must not be empty".to_string(),
        ));
    }
    let chars = name.chars().count();
    if chars > MAX_MILESTONE_NAME_CHARS {
        return Err(MilestoneRefusal(format!(
            "milestone name is {chars} characters; at most {MAX_MILESTONE_NAME_CHARS} are allowed"
        )));
    }
    let first_ok = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let rest_ok = name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !first_ok || !rest_ok {
        return Err(MilestoneRefusal(
            "milestone name must match ^[a-z0-9][a-z0-9-]*$ (lowercase letters, digits and dashes)"
                .to_string(),
        ));
    }
    Ok(name)
}

/// The lookup spelling of a name: trimmed and lowercased, NOT validated --
/// a name that cannot even be a catalog key simply matches nothing, which
/// the read paths report as "unknown" rather than as a malformed request.
fn lookup_name(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

/// Canonicalise a title: trimmed, 1..=80 characters (counted, not bytes).
fn canonical_title(raw: &str) -> std::result::Result<String, MilestoneRefusal> {
    let title = raw.trim();
    if title.is_empty() {
        return Err(MilestoneRefusal(
            "milestone title must not be empty".to_string(),
        ));
    }
    let chars = title.chars().count();
    if chars > MAX_MILESTONE_TITLE_CHARS {
        return Err(MilestoneRefusal(format!(
            "milestone title is {chars} characters; at most {MAX_MILESTONE_TITLE_CHARS} are allowed"
        )));
    }
    Ok(title.to_string())
}

/// Trim a description; blank means absent.
fn canonical_description(raw: Option<&str>) -> anyhow::Result<Option<String>> {
    let text = raw.map(str::trim).filter(|text| !text.is_empty());
    match text {
        None => Ok(None),
        Some(text) if text.len() > MAX_MILESTONE_DESCRIPTION_BYTES => Err(refuse(format!(
            "milestone description is {} bytes; at most {MAX_MILESTONE_DESCRIPTION_BYTES} are allowed",
            text.len()
        ))),
        Some(text) => Ok(Some(text.to_string())),
    }
}

/// A partial edit of one catalog row: a field left `None` keeps its stored
/// value. `description` and `due_us` are DOUBLE options because the wire
/// distinguishes an absent member (keep) from an explicit `null` (clear):
/// `Some(None)` clears, `None` keeps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MilestonePatch {
    pub title: Option<String>,
    pub description: Option<Option<String>>,
    pub due_us: Option<Option<i64>>,
    pub state: Option<MilestoneState>,
}

#[derive(Clone)]
pub struct MilestoneStore {
    db: Arc<redb::Database>,
}

impl MilestoneStore {
    pub fn new(db: Arc<redb::Database>) -> Result<Self> {
        let store = MilestoneStore { db };
        store.ensure_table()?;
        Ok(store)
    }

    fn ensure_table(&self) -> Result<()> {
        let txn = self.db.begin_write()?;
        txn.open_table(MILESTONES)?;
        txn.commit()?;
        Ok(())
    }

    /// Every catalog milestone, sorted by name.
    pub async fn list(&self) -> Result<Vec<MilestoneRecord>> {
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let milestones = txn.open_table(MILESTONES)?;
            let mut records: Vec<MilestoneRecord> = Vec::new();
            for entry in milestones.iter()? {
                let (_, value) = entry?;
                records.push(rmp_serde::from_slice(value.value())?);
            }
            records.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(records)
        })
        .await?
    }

    /// One catalog milestone by name (matched case-insensitively); `None`
    /// when the catalog has no such row, whatever the spelling.
    pub async fn get(&self, name: &str) -> Result<Option<MilestoneRecord>> {
        let name = lookup_name(name);
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let milestones = txn.open_table(MILESTONES)?;
            decode_row(
                milestones
                    .get(name.as_str())?
                    .map(|guard| guard.value().to_vec()),
            )
        })
        .await?
    }

    /// The latest due instant the console can render: the end of year 9999
    /// (a timestamp beyond Date's range would break every page that lists
    /// the milestone). Negative values are before the epoch and refused too.
    pub const MAX_DUE_US: i64 = 253_402_300_799_999_999;

    /// Validate a due instant: absent passes through, anything outside
    /// 0..=[Self::MAX_DUE_US] is refused naming the bound.
    fn canonical_due_us(due_us: Option<i64>) -> std::result::Result<Option<i64>, anyhow::Error> {
        match due_us {
            None => Ok(None),
            Some(value) if (0..=Self::MAX_DUE_US).contains(&value) => Ok(Some(value)),
            Some(value) => Err(refuse(format!(
                "milestone due date {value} is outside 0..={MAX}",
                MAX = Self::MAX_DUE_US
            ))),
        }
    }

    /// Add one catalog milestone. A duplicate name (case-insensitive,
    /// because the name is canonicalised first) is refused and nothing is
    /// written; so are a malformed name, a blank or over-long title, an
    /// over-long description and a due instant outside the renderable range.
    /// With a hook, the `milestone.created` event rides the same transaction.
    pub async fn create(
        &self,
        name: &str,
        title: &str,
        description: Option<&str>,
        due_us: Option<i64>,
        hook: Option<EventHook>,
    ) -> Result<MilestoneRecord> {
        let name = canonical_name(name)?;
        let title = canonical_title(title)?;
        let description = canonical_description(description)?;
        let due_us = Self::canonical_due_us(due_us)?;
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let record = {
                let mut milestones = txn.open_table(MILESTONES)?;
                if milestones.get(name.as_str())?.is_some() {
                    return Err(refuse(format!("milestone '{name}' already exists")));
                }
                let record = MilestoneRecord {
                    name: name.clone(),
                    title,
                    description,
                    due_us,
                    state: MilestoneState::Open,
                };
                let data = rmp_serde::to_vec_named(&record)?;
                milestones.insert(name.as_str(), data.as_slice())?;
                record
            };
            if let Some(hook) = &hook {
                EventStore::append_in(
                    &txn,
                    hook,
                    &milestone_subject(&record.name),
                    &record.title,
                    crate::now_micros() as i64,
                )?;
            }
            txn.commit()?;
            Ok(record)
        })
        .await?
    }

    /// Apply a partial edit to one catalog row in one write transaction:
    /// every provided field is validated BEFORE anything is written (a
    /// refused title changes nothing), and `description` / `due_us` given
    /// as `Some(None)` are cleared. `None` = no catalog row by that name.
    /// With a hook, a change that moved the row appends `milestone.updated`
    /// in the same transaction; a patch that changed nothing appends none.
    pub async fn update(
        &self,
        name: &str,
        patch: MilestonePatch,
        hook: Option<EventHook>,
    ) -> Result<Option<MilestoneRecord>> {
        // Validate the incoming fields up front: a bad title must refuse
        // the whole edit, never half of it.
        let title = match patch.title.as_deref() {
            Some(raw) => Some(canonical_title(raw)?),
            None => None,
        };
        let description = match patch.description.as_ref().map(|inner| inner.as_deref()) {
            Some(raw) => Some(canonical_description(raw)?),
            None => None,
        };
        let due_us = match patch.due_us {
            Some(inner) => Some(Self::canonical_due_us(inner)?),
            None => None,
        };
        let Ok(name) = canonical_name(name) else {
            return Ok(None);
        };
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let updated = {
                let mut milestones = txn.open_table(MILESTONES)?;
                let Some(mut record) = decode_row(
                    milestones
                        .get(name.as_str())?
                        .map(|guard| guard.value().to_vec()),
                )?
                else {
                    return Ok(None);
                };
                let before = record.clone();
                if let Some(title) = title {
                    record.title = title;
                }
                if let Some(description) = description {
                    record.description = description;
                }
                if let Some(due_us) = due_us {
                    record.due_us = due_us;
                }
                if let Some(state) = patch.state {
                    record.state = state;
                }
                let data = rmp_serde::to_vec_named(&record)?;
                milestones.insert(name.as_str(), data.as_slice())?;
                if record != before {
                    if let Some(hook) = &hook {
                        EventStore::append_in(
                            &txn,
                            hook,
                            &milestone_subject(&record.name),
                            &record.title,
                            crate::now_micros() as i64,
                        )?;
                    }
                }
                record
            };
            txn.commit()?;
            Ok(Some(updated))
        })
        .await?
    }

    /// Close or reopen one milestone; `None` = no catalog row by that
    /// name. A thin case of [`Self::update`], named for the page's
    /// Close / Reopen action.
    pub async fn set_state(
        &self,
        name: &str,
        state: MilestoneState,
    ) -> Result<Option<MilestoneRecord>> {
        self.update(
            name,
            MilestonePatch {
                state: Some(state),
                ..MilestonePatch::default()
            },
            None,
        )
        .await
    }

    /// Delete a catalog milestone AND clear the `milestone` field of every
    /// request naming it, in the SAME write transaction (the cascade).
    /// Answers `None` when no catalog row held that name, else `Some(n)`
    /// with the number of requests the cascade cleared. With a hook, the
    /// `milestone.deleted` event (titled with the row as it stood) rides
    /// the same transaction.
    pub async fn delete(&self, name: &str, hook: Option<EventHook>) -> Result<Option<u32>> {
        let Ok(name) = canonical_name(name) else {
            return Ok(None);
        };
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let removed_title = {
                let mut milestones = txn.open_table(MILESTONES)?;
                let removed = milestones.remove(name.as_str())?;
                match removed {
                    Some(guard) => decode_row(Some(guard.value().to_vec()))?.map(|row| row.title),
                    None => None,
                }
            };
            let Some(title) = removed_title else {
                return Ok(None);
            };
            if let Some(hook) = &hook {
                EventStore::append_in(
                    &txn,
                    hook,
                    &milestone_subject(&name),
                    &title,
                    crate::now_micros() as i64,
                )?;
            }
            let cleared = PrStore::clear_milestone_in(&txn, &name)?;
            txn.commit()?;
            Ok(Some(cleared))
        })
        .await?
    }

    /// Point one pull request at a milestone (`Some`), or clear its
    /// milestone (`None`), in ONE write transaction: the catalog check and
    /// the record rewrite share it, so a milestone deleted concurrently
    /// cannot leave the record pointing past the catalog. An unknown
    /// milestone is a refusal naming it (nothing written); an unknown
    /// request answers `Ok(None)` (the lane's typed 404).
    /// Create a pull request record that carries a milestone, in ONE write
    /// transaction: the catalog check and the record insert commit together,
    /// so a milestone deleted in between can never leave a record pointing
    /// past the catalog (the check-then-create window this replaces). The
    /// record's `assignee` / `reviewers` are validated in the same
    /// transaction (`pr_people::check_in`), so an unknown user refuses the
    /// create the same way and nothing is written.
    /// With a hook, the `merge_request.created` event rides the same
    /// transaction, naming the number this write assigned.
    pub async fn create_pr(
        &self,
        mut record: PrRecord,
        milestone: Option<&str>,
        hook: Option<EventHook>,
    ) -> Result<PrRecord> {
        let wanted = milestone.map(lookup_name);
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let created = {
                let milestones = txn.open_table(MILESTONES)?;
                if let Some(name) = &wanted {
                    if milestones.get(name.as_str())?.is_none() {
                        return Err(refuse(format!("unknown milestone '{name}'")));
                    }
                }
                drop(milestones);
                super::pr_people::check_in(&txn, &record)?;
                record.milestone = wanted.clone();
                record.number = PrStore::next_number_in(&txn)?;
                PrStore::write_in(&txn, &record)?;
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
            Ok(created)
        })
        .await?
    }

    /// Set or clear the milestone on ONE pull request in one write
    /// transaction: the catalog check and the record rewrite commit together,
    /// an unknown milestone is refused naming it, and an unknown request
    /// answers None.
    pub async fn set_on_pr(&self, pr: u64, milestone: Option<&str>) -> Result<Option<PrRecord>> {
        let wanted = milestone.map(lookup_name);
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let updated = {
                let milestones = txn.open_table(MILESTONES)?;
                if let Some(name) = &wanted {
                    if milestones.get(name.as_str())?.is_none() {
                        return Err(refuse(format!("unknown milestone '{name}'")));
                    }
                }
                let Some(mut record) = PrStore::read_in(&txn, pr)? else {
                    return Ok(None);
                };
                record.milestone = wanted.clone();
                PrStore::write_in(&txn, &record)?;
                record
            };
            txn.commit()?;
            Ok(Some(updated))
        })
        .await?
    }
}

/// Decode one catalog row's bytes (copied out, so no row guard outlives the
/// read); `None` when the key was absent.
fn decode_row(bytes: Option<Vec<u8>>) -> Result<Option<MilestoneRecord>> {
    Ok(bytes.map(|data| rmp_serde::from_slice(&data)).transpose()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A milestone store and a PR store over ONE temp redb: the cascade
    /// and `set_on_pr` write both tables.
    async fn store() -> (tempfile::TempDir, MilestoneStore, PrStore) {
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("milestones.redb"))
                .unwrap(),
        );
        let prs = PrStore::new(Arc::clone(&db)).unwrap();
        let store = MilestoneStore::new(db).unwrap();
        (tmp, store, prs)
    }

    async fn pr(prs: &PrStore, number: u64, milestone: Option<&str>) -> PrRecord {
        prs.create(PrRecord {
            number: 0,
            repo: "default".to_string(),
            title: format!("request {number}"),
            body: String::new(),
            state: "open".to_string(),
            base: "master".to_string(),
            head: "feat/x".to_string(),
            base_snapshot: "noa_base".to_string(),
            author: "lab".to_string(),
            created_by: Some("lab".to_string()),
            created_at: 100,
            milestone: milestone.map(str::to_string),
            assignee: None,
            reviewers: Vec::new(),
            merge_snapshot: None,
            metadata: None,
        })
        .await
        .unwrap()
    }

    fn patch(
        title: Option<&str>,
        description: Option<Option<&str>>,
        due_us: Option<Option<i64>>,
        state: Option<MilestoneState>,
    ) -> MilestonePatch {
        MilestonePatch {
            title: title.map(str::to_string),
            description: description.map(|inner| inner.map(str::to_string)),
            due_us,
            state,
        }
    }

    #[tokio::test]
    async fn create_lists_the_catalog_sorted_by_name() {
        let (_tmp, store, _prs) = store().await;
        let zebra = store
            .create(
                "Zebra",
                "  Zebra release  ",
                Some("  ships the stripes  "),
                Some(1_800_000_000_000_000),
                None,
            )
            .await
            .unwrap();
        assert_eq!(zebra.name, "zebra", "names are stored canonical");
        assert_eq!(zebra.title, "Zebra release", "titles are trimmed");
        assert_eq!(zebra.description.as_deref(), Some("ships the stripes"));
        assert_eq!(zebra.due_us, Some(1_800_000_000_000_000));
        assert_eq!(zebra.state, MilestoneState::Open, "a new milestone is open");
        let blank = store
            .create("alpha", "Alpha", Some("   "), None, None)
            .await
            .unwrap();
        assert_eq!(blank.description, None, "a blank description is absent");
        assert_eq!(blank.due_us, None);
        store.create("mid", "Mid", None, None, None).await.unwrap();

        let listed = store.list().await.unwrap();
        let names: Vec<&str> = listed.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["alpha", "mid", "zebra"]);
        // get is a case-insensitive lookup and says None for an unknown one.
        assert_eq!(
            store.get("ZEBRA").await.unwrap().unwrap().title,
            "Zebra release"
        );
        assert!(store.get("nope").await.unwrap().is_none());
        assert!(store.get("not a name!").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn duplicate_names_are_case_insensitive_and_nothing_is_written() {
        let (_tmp, store, _prs) = store().await;
        store
            .create("v1", "Version 1", None, None, None)
            .await
            .unwrap();
        let error = store
            .create("V1", "Another", None, None, None)
            .await
            .unwrap_err();
        assert_eq!(
            refusal_message(&error).as_deref(),
            Some("milestone 'v1' already exists")
        );
        let listed = store.list().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].title, "Version 1", "the original row stands");
    }

    #[tokio::test]
    async fn name_title_and_description_rules_are_enforced() {
        let (_tmp, store, _prs) = store().await;
        for (name, reason) in [
            ("", "empty"),
            ("   ", "empty"),
            ("-v1", "must match"),
            ("v_1", "must match"),
            ("v 1", "must match"),
        ] {
            let error = store
                .create(name, "Title", None, None, None)
                .await
                .unwrap_err();
            assert!(
                refusal_message(&error).unwrap().contains(reason),
                "name {name:?}: {error}"
            );
        }
        let too_long = "a".repeat(MAX_MILESTONE_NAME_CHARS + 1);
        let error = store
            .create(&too_long, "Title", None, None, None)
            .await
            .unwrap_err();
        assert!(refusal_message(&error).unwrap().contains("33 characters"));
        // Exactly at the cap is accepted; a digit may lead and dashes may trail.
        store
            .create(
                &"a".repeat(MAX_MILESTONE_NAME_CHARS),
                "Title",
                None,
                None,
                None,
            )
            .await
            .unwrap();
        store
            .create("1-v1-", "Title", None, None, None)
            .await
            .unwrap();

        for title in ["", "   "] {
            let error = store
                .create("t", title, None, None, None)
                .await
                .unwrap_err();
            assert!(
                refusal_message(&error)
                    .unwrap()
                    .contains("title must not be empty"),
                "title {title:?}: {error}"
            );
        }
        let error = store
            .create(
                "t",
                &"é".repeat(MAX_MILESTONE_TITLE_CHARS + 1),
                None,
                None,
                None,
            )
            .await
            .unwrap_err();
        assert!(
            refusal_message(&error).unwrap().contains("81 characters"),
            "counted in characters, not bytes: {error}"
        );
        store
            .create(
                "t",
                &"é".repeat(MAX_MILESTONE_TITLE_CHARS),
                None,
                None,
                None,
            )
            .await
            .unwrap();

        let over = "x".repeat(MAX_MILESTONE_DESCRIPTION_BYTES + 1);
        let error = store
            .create("d", "Title", Some(&over), None, None)
            .await
            .unwrap_err();
        assert!(refusal_message(&error).unwrap().contains("at most"));
        // The three accepted creates (cap-length name, dashed name, cap-length
        // title) stand; none of the refused ones wrote a row.
        assert_eq!(
            store.list().await.unwrap().len(),
            3,
            "no refused create wrote a row"
        );
    }

    #[tokio::test]
    async fn update_changes_only_the_provided_fields_and_null_clears() {
        let (_tmp, store, _prs) = store().await;
        store
            .create("v1", "Version 1", Some("first cut"), Some(10), None)
            .await
            .unwrap();

        // Only the title: everything else stands.
        let updated = store
            .update("V1", patch(Some("Version one"), None, None, None), None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated.title, "Version one");
        assert_eq!(updated.description.as_deref(), Some("first cut"));
        assert_eq!(updated.due_us, Some(10));
        assert_eq!(updated.state, MilestoneState::Open);

        // An empty patch is a no-op that still answers the row.
        let same = store
            .update("v1", MilestonePatch::default(), None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(same, updated);

        // Explicit nulls clear the optional fields; the state moves.
        let cleared = store
            .update(
                "v1",
                patch(None, Some(None), Some(None), Some(MilestoneState::Closed)),
                None,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cleared.description, None);
        assert_eq!(cleared.due_us, None);
        assert_eq!(cleared.state, MilestoneState::Closed);
        assert_eq!(cleared.title, "Version one", "untouched fields stand");

        // A blank description on update means absent, like on create.
        let blank = store
            .update("v1", patch(None, Some(Some("  ")), None, None), None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(blank.description, None);

        // A refused title changes nothing.
        let error = store
            .update(
                "v1",
                patch(Some("  "), Some(Some("kept out")), None, None),
                None,
            )
            .await
            .unwrap_err();
        assert!(refusal_message(&error)
            .unwrap()
            .contains("title must not be empty"));
        assert_eq!(store.get("v1").await.unwrap().unwrap(), blank);

        // Unknown name: None, and not even a catalog key: None too.
        assert!(store
            .update("nope", patch(Some("x"), None, None, None), None)
            .await
            .unwrap()
            .is_none());
        assert!(store
            .update("bad name!", MilestonePatch::default(), None)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn set_state_closes_and_reopens() {
        let (_tmp, store, _prs) = store().await;
        store
            .create("v1", "Version 1", None, None, None)
            .await
            .unwrap();
        assert_eq!(
            store
                .set_state("V1", MilestoneState::Closed)
                .await
                .unwrap()
                .unwrap()
                .state,
            MilestoneState::Closed
        );
        assert_eq!(
            store.get("v1").await.unwrap().unwrap().state,
            MilestoneState::Closed
        );
        assert_eq!(
            store
                .set_state("v1", MilestoneState::Open)
                .await
                .unwrap()
                .unwrap()
                .state,
            MilestoneState::Open
        );
        assert!(store
            .set_state("nope", MilestoneState::Closed)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn set_on_pr_points_clears_and_refuses_unknown_milestones() {
        let (_tmp, store, prs) = store().await;
        store
            .create("v1", "Version 1", None, None, None)
            .await
            .unwrap();
        let one = pr(&prs, 1, None).await;
        let two = pr(&prs, 2, None).await;

        let set = store
            .set_on_pr(one.number, Some(" V1 "))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(set.number, one.number);
        assert_eq!(set.milestone.as_deref(), Some("v1"), "stored canonical");
        assert_eq!(
            prs.get(one.number)
                .await
                .unwrap()
                .unwrap()
                .milestone
                .as_deref(),
            Some("v1")
        );
        assert_eq!(
            prs.get(two.number).await.unwrap().unwrap().milestone,
            None,
            "per PR"
        );

        // An unknown milestone is refused, named, and nothing is written.
        let error = store.set_on_pr(two.number, Some("nope")).await.unwrap_err();
        assert_eq!(
            refusal_message(&error).as_deref(),
            Some("unknown milestone 'nope'")
        );
        let error = store
            .set_on_pr(two.number, Some("Not A Name"))
            .await
            .unwrap_err();
        assert_eq!(
            refusal_message(&error).as_deref(),
            Some("unknown milestone 'not a name'"),
            "a malformed name is unknown, not a 500"
        );
        assert_eq!(prs.get(two.number).await.unwrap().unwrap().milestone, None);

        // An unknown request answers None (the lane's typed 404).
        assert!(store.set_on_pr(999, Some("v1")).await.unwrap().is_none());

        // Clearing.
        let cleared = store.set_on_pr(one.number, None).await.unwrap().unwrap();
        assert_eq!(cleared.milestone, None);
        assert_eq!(prs.get(one.number).await.unwrap().unwrap().milestone, None);
    }

    #[tokio::test]
    async fn delete_cascades_by_clearing_every_request_in_one_transaction() {
        let (_tmp, store, prs) = store().await;
        store
            .create("v1", "Version 1", None, None, None)
            .await
            .unwrap();
        store
            .create("v2", "Version 2", None, None, None)
            .await
            .unwrap();
        let a = pr(&prs, 1, Some("v1")).await;
        let b = pr(&prs, 2, Some("v1")).await;
        let c = pr(&prs, 3, Some("v2")).await;
        let d = pr(&prs, 4, None).await;

        assert_eq!(
            store.delete("V1", None,).await.unwrap(),
            Some(2),
            "case-insensitive; two requests named it"
        );
        assert_eq!(
            store.delete("v1", None,).await.unwrap(),
            None,
            "already gone"
        );
        assert_eq!(
            store.delete("not-a-name!", None,).await.unwrap(),
            None,
            "not a catalog key"
        );
        // The catalog row is gone; both requests lost the field; the other
        // milestone and the untouched request stand.
        let names: Vec<String> = store
            .list()
            .await
            .unwrap()
            .into_iter()
            .map(|m| m.name)
            .collect();
        assert_eq!(names, ["v2"]);
        for number in [a.number, b.number] {
            assert_eq!(prs.get(number).await.unwrap().unwrap().milestone, None);
        }
        assert_eq!(
            prs.get(c.number)
                .await
                .unwrap()
                .unwrap()
                .milestone
                .as_deref(),
            Some("v2")
        );
        assert_eq!(prs.get(d.number).await.unwrap().unwrap().milestone, None);

        // The FIELDS are gone, not merely hidden: a milestone re-created
        // under the same name must not resurrect on a request that had it.
        store
            .create("v1", "Version one again", None, None, None)
            .await
            .unwrap();
        assert_eq!(prs.get(a.number).await.unwrap().unwrap().milestone, None);

        // A milestone no request names deletes with a zero count.
        assert_eq!(store.delete("v1", None,).await.unwrap(), Some(0));
    }

    /// A pull request created WITH a milestone checks the catalog and inserts
    /// the record in ONE transaction: an unknown milestone refuses the create
    /// and nothing is written (no record without a number, no gap), and a
    /// record can never come to point past the catalog through this path.
    #[tokio::test]
    async fn create_pr_checks_the_catalog_and_inserts_in_one_transaction() {
        let (_tmp, store, prs) = store().await;
        store
            .create("v1", "Version one", None, None, None)
            .await
            .unwrap();
        let record = store
            .create_pr(sample_pr(None), Some("V1"), None)
            .await
            .expect("a catalog milestone is accepted");
        assert_eq!(record.number, 1, "the first record takes number 1");
        assert_eq!(record.milestone.as_deref(), Some("v1"), "canonical name");
        assert_eq!(
            prs.get(1).await.unwrap().unwrap().milestone.as_deref(),
            Some("v1")
        );

        let refused = store
            .create_pr(sample_pr(None), Some("nope"), None)
            .await
            .expect_err("an unknown milestone refuses the create");
        assert!(
            refused.to_string().contains("unknown milestone"),
            "{refused}"
        );
        // Nothing was written: the next create still takes number 2.
        assert!(
            prs.get(2).await.unwrap().is_none(),
            "no half-written record"
        );
        let next = store.create_pr(sample_pr(None), None, None).await.unwrap();
        assert_eq!(next.number, 2, "the refused create left no gap");
        assert!(next.milestone.is_none());
    }

    /// A due instant is bounded to what the console can render (0..=end of
    /// year 9999); beyond it nothing is written, on create or on update.
    #[tokio::test]
    async fn a_due_date_outside_the_renderable_range_is_refused() {
        let (_tmp, store, _prs) = store().await;
        let over = MilestoneStore::MAX_DUE_US + 1;
        let error = store
            .create("far", "Too far", None, Some(over), None)
            .await
            .expect_err("a due instant beyond year 9999 is refused");
        assert!(error.to_string().contains("outside"), "{error}");
        assert!(store.get("far").await.unwrap().is_none(), "nothing written");
        let negative = store
            .create("past", "Before the epoch", None, Some(-1), None)
            .await
            .expect_err("a negative due instant is refused");
        assert!(negative.to_string().contains("outside"), "{negative}");

        store
            .create("ok", "Fine", None, Some(MilestoneStore::MAX_DUE_US), None)
            .await
            .unwrap();
        let error = store
            .update(
                "ok",
                MilestonePatch {
                    title: None,
                    description: None,
                    due_us: Some(Some(over)),
                    state: None,
                },
                None,
            )
            .await
            .expect_err("an update beyond the range is refused too");
        assert!(error.to_string().contains("outside"), "{error}");
        assert_eq!(
            store.get("ok").await.unwrap().unwrap().due_us,
            Some(MilestoneStore::MAX_DUE_US),
            "the refused update changed nothing"
        );
    }

    /// A minimal record for the create tests: every field the store needs,
    /// nothing the test does not set.
    fn sample_pr(milestone: Option<&str>) -> PrRecord {
        PrRecord {
            number: 0,
            repo: "default".to_string(),
            title: "Ship it".to_string(),
            body: String::new(),
            state: "open".to_string(),
            base: "master".to_string(),
            head: "feat-x".to_string(),
            base_snapshot: "noa_base".to_string(),
            author: "lab".to_string(),
            created_by: Some("lab".to_string()),
            created_at: 1,
            milestone: milestone.map(str::to_string),
            assignee: None,
            reviewers: Vec::new(),
            merge_snapshot: None,
            metadata: None,
        }
    }
}
