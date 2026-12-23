//! Pull-request labels (slice 4a): the server-side label catalog and the
//! labels attached to each pull request, redb-backed exactly like `PrStore`.
//!
//! Two tables:
//!
//! * `labels`, key `name` — the catalog: one row per label carrying the
//!   CANONICAL (lowercase) name, a `#rrggbb` colour and an optional
//!   description. A name is validated on the way in (1..=32 characters,
//!   `[a-z0-9][a-z0-9-]*`) and lowercased before storage, so uniqueness is
//!   case-insensitive ("Bug" and "bug" are the same label).
//! * `pr_labels`, key `(pr, name)` — the attachment, an empty value: a
//!   request's labels are one range read over its key prefix, and replacing
//!   the whole set is one write transaction (delete the old rows, insert the
//!   new ones).
//!
//! Deleting a catalog row CASCADES: every `pr_labels` row naming it is removed
//! in the SAME write transaction, so no request can be left wearing a label
//! the catalog no longer knows. `labels_of` still skips an attachment whose
//! catalog row is gone (defensive: a row written by an older build), never
//! inventing a label record.
//!
//! A refusal the lane states itself (bad name or colour, a duplicate name, an
//! attachment to an unknown label) is a [`LabelRefusal`]: the RPC lane maps it
//! to INVALID_PARAMS with this message, never to an opaque 500.
//!
//! The two catalog writes are also activity events (slice 6a): with an
//! `EventHook`, `create` and `delete` append `label.created` /
//! `label.deleted` in the SAME write transaction as the catalog row, on the
//! subject `label:<name>` titled with the (canonical) name.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

use redb::{ReadableDatabase, ReadableTable, TableDefinition};

use crate::error::Result;

use super::event_store::{label_subject, EventHook, EventStore};

/// The catalog table. `pub(crate)` so `IssueStore::labels_of` /
/// `IssueStore::set_labels` validate and resolve against the SAME catalog.
pub(crate) const LABELS: TableDefinition<&str, &[u8]> = TableDefinition::new("labels");
const PR_LABELS: TableDefinition<(u64, &str), &[u8]> = TableDefinition::new("pr_labels");

/// Longest label name accepted, in characters (the alphabet is ASCII).
pub const MAX_LABEL_NAME_CHARS: usize = 32;

/// One catalog label as the console reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/label_record.ts")]
pub struct LabelRecord {
    /// The canonical (lowercase) label name: `^[a-z0-9][a-z0-9-]{0,31}$`.
    pub name: String,
    /// The label's colour: exactly `#rrggbb`, lowercase hex.
    pub color: String,
    /// Free-text description; absent when not given (or given blank).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub description: Option<String>,
}

/// A refusal the label lane states itself: bad name or colour, a duplicate
/// catalog name, or an attachment naming a label the catalog does not have.
/// The message is the caller-facing reason; the RPC lane turns it into
/// INVALID_PARAMS with this text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct LabelRefusal(pub String);

/// The caller-facing message when a store failure is a [`LabelRefusal`];
/// `None` means a storage fault that belongs in the server log, not the wire.
pub fn refusal_message(error: &anyhow::Error) -> Option<String> {
    error
        .downcast_ref::<LabelRefusal>()
        .map(|LabelRefusal(message)| message.clone())
}

fn refuse(message: impl Into<String>) -> anyhow::Error {
    LabelRefusal(message.into()).into()
}

/// Canonicalise a label name: trim, lowercase, then validate
/// `^[a-z0-9][a-z0-9-]{0,31}$` (1..=32 characters). Lowercasing before the
/// check is what makes uniqueness case-insensitive.
fn canonical_name(raw: &str) -> std::result::Result<String, LabelRefusal> {
    let name = raw.trim().to_ascii_lowercase();
    if name.is_empty() {
        return Err(LabelRefusal("label name must not be empty".to_string()));
    }
    let chars = name.chars().count();
    if chars > MAX_LABEL_NAME_CHARS {
        return Err(LabelRefusal(format!(
            "label name is {chars} characters; at most {MAX_LABEL_NAME_CHARS} are allowed"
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
        return Err(LabelRefusal(
            "label name must match ^[a-z0-9][a-z0-9-]*$ (lowercase letters, digits and dashes)"
                .to_string(),
        ));
    }
    Ok(name)
}

/// Canonicalise a label colour: `#rrggbb`, lowercase hex.
fn canonical_color(raw: &str) -> std::result::Result<String, LabelRefusal> {
    let color = raw.trim().to_ascii_lowercase();
    let hex_ok = color.len() == 7
        && color.starts_with('#')
        && color[1..].chars().all(|c| c.is_ascii_hexdigit());
    if !hex_ok {
        return Err(LabelRefusal(
            "label color must be a #rrggbb hex color".to_string(),
        ));
    }
    Ok(color)
}

/// Trim a description; blank means absent.
pub const MAX_LABEL_DESCRIPTION_BYTES: usize = 512;

fn canonical_description(raw: Option<&str>) -> anyhow::Result<Option<String>> {
    let text = raw.map(str::trim).filter(|text| !text.is_empty());
    match text {
        None => Ok(None),
        Some(text) if text.len() > MAX_LABEL_DESCRIPTION_BYTES => Err(refuse(format!(
            "label description is {} bytes; at most {MAX_LABEL_DESCRIPTION_BYTES} are allowed",
            text.len()
        ))),
        Some(text) => Ok(Some(text.to_string())),
    }
}

#[derive(Clone)]
pub struct LabelStore {
    db: Arc<redb::Database>,
}

impl LabelStore {
    pub fn new(db: Arc<redb::Database>) -> Result<Self> {
        let store = LabelStore { db };
        store.ensure_tables()?;
        Ok(store)
    }

    fn ensure_tables(&self) -> Result<()> {
        let txn = self.db.begin_write()?;
        txn.open_table(LABELS)?;
        txn.open_table(PR_LABELS)?;
        txn.commit()?;
        Ok(())
    }

    /// Every catalog label, sorted by name.
    pub async fn list(&self) -> Result<Vec<LabelRecord>> {
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let labels = txn.open_table(LABELS)?;
            let mut records: Vec<LabelRecord> = Vec::new();
            for entry in labels.iter()? {
                let (_, value) = entry?;
                records.push(rmp_serde::from_slice(value.value())?);
            }
            records.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(records)
        })
        .await?
    }

    /// Add one catalog label. A duplicate name (case-insensitive, because the
    /// name is canonicalised first) is refused and nothing is written. With a
    /// hook, the `label.created` event rides the same transaction.
    pub async fn create(
        &self,
        name: &str,
        color: &str,
        description: Option<&str>,
        hook: Option<EventHook>,
    ) -> Result<LabelRecord> {
        let name = canonical_name(name)?;
        let color = canonical_color(color)?;
        let description = canonical_description(description)?;
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let record = {
                let mut labels = txn.open_table(LABELS)?;
                if labels.get(name.as_str())?.is_some() {
                    return Err(refuse(format!("label '{name}' already exists")));
                }
                let record = LabelRecord {
                    name: name.clone(),
                    color,
                    description,
                };
                let data = rmp_serde::to_vec_named(&record)?;
                labels.insert(name.as_str(), data.as_slice())?;
                record
            };
            if let Some(hook) = &hook {
                EventStore::append_in(
                    &txn,
                    hook,
                    &label_subject(&record.name),
                    &record.name,
                    crate::now_micros() as i64,
                )?;
            }
            txn.commit()?;
            Ok(record)
        })
        .await?
    }

    /// Delete a catalog label AND every attachment naming it in the SAME
    /// write transaction (the cascade). Returns `false` when no catalog row
    /// held that name (a name that cannot even be a catalog key is unknown).
    /// With a hook, the `label.deleted` event rides the same transaction.
    pub async fn delete(&self, name: &str, hook: Option<EventHook>) -> Result<bool> {
        let Ok(name) = canonical_name(name) else {
            return Ok(false);
        };
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let removed = {
                let mut labels = txn.open_table(LABELS)?;
                let removed = labels.remove(name.as_str())?.is_some();
                if removed {
                    if let Some(hook) = &hook {
                        EventStore::append_in(
                            &txn,
                            hook,
                            &label_subject(&name),
                            &name,
                            crate::now_micros() as i64,
                        )?;
                    }
                }
                removed
            };
            if !removed {
                return Ok(false);
            }
            {
                let mut rows = txn.open_table(PR_LABELS)?;
                let doomed: Vec<(u64, String)> = rows
                    .iter()?
                    .map(|entry| {
                        entry.map(|(key, _)| {
                            let (pr, label) = key.value();
                            (pr, label.to_string())
                        })
                    })
                    .collect::<std::result::Result<Vec<_>, _>>()?
                    .into_iter()
                    .filter(|(_, label)| *label == name)
                    .collect();
                for (pr, label) in &doomed {
                    rows.remove((*pr, label.as_str()))?;
                }
            }
            {
                // The issue side of the cascade: every `issue_labels` row
                // naming the deleted label goes in the SAME write transaction.
                let mut rows = txn.open_table(crate::server::issue_store::ISSUE_LABELS)?;
                let doomed: Vec<(u64, String)> = rows
                    .iter()?
                    .map(|entry| {
                        entry.map(|(key, _)| {
                            let (issue, label) = key.value();
                            (issue, label.to_string())
                        })
                    })
                    .collect::<std::result::Result<Vec<_>, _>>()?
                    .into_iter()
                    .filter(|(_, label)| *label == name)
                    .collect();
                for (issue, label) in &doomed {
                    rows.remove((*issue, label.as_str()))?;
                }
            }
            txn.commit()?;
            Ok(true)
        })
        .await?
    }

    /// The labels attached to one pull request, sorted by name. An attachment
    /// whose catalog row is gone is skipped (never a phantom record).
    pub async fn labels_of(&self, pr: u64) -> Result<Vec<LabelRecord>> {
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let rows = txn.open_table(PR_LABELS)?;
            let labels = txn.open_table(LABELS)?;
            let mut names = Vec::new();
            for entry in rows.range((pr, "")..(pr.saturating_add(1), ""))? {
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

    /// Replace the whole label set of one pull request atomically: every
    /// input name must exist in the catalog (an unknown one refuses the write
    /// naming the unknown names, and the existing set is left untouched),
    /// duplicate input is collapsed, and the new set is sorted by name.
    pub async fn set_labels(&self, pr: u64, names: &[String]) -> Result<Vec<LabelRecord>> {
        // A HashSet for the dedupe (a big input must stay linear) and the
        // distinct names sorted for the canonical set.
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
                let labels = txn.open_table(LABELS)?;
                for name in &wanted {
                    match labels.get(name.as_str())? {
                        Some(value) => records.push(rmp_serde::from_slice(value.value())?),
                        None => unknown.push(name.clone()),
                    }
                }
            }
            if !unknown.is_empty() {
                // Bound what a refusal echoes: at most five names, each cut to
                // 64 characters (the request itself can carry long strings).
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
                let mut rows = txn.open_table(PR_LABELS)?;
                let existing: Vec<String> = rows
                    .range((pr, "")..(pr.saturating_add(1), ""))?
                    .map(|entry| entry.map(|(key, _)| key.value().1.to_string()))
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                for name in existing {
                    rows.remove((pr, name.as_str()))?;
                }
                for name in &wanted {
                    rows.insert((pr, name.as_str()), &[][..])?;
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

    async fn store() -> (tempfile::TempDir, LabelStore) {
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("labels.redb"))
                .unwrap(),
        );
        (tmp, LabelStore::new(db).unwrap())
    }

    #[tokio::test]
    async fn create_lists_the_catalog_sorted_by_name() {
        let (_tmp, store) = store().await;
        let zebra = store
            .create("Zebra", "#2563EB", Some("  striped  "), None)
            .await
            .unwrap();
        assert_eq!(zebra.name, "zebra", "names are stored canonical");
        assert_eq!(zebra.color, "#2563eb", "colours are stored lowercase");
        assert_eq!(zebra.description.as_deref(), Some("striped"));
        let blank = store
            .create("alpha", "#059669", Some("   "), None)
            .await
            .unwrap();
        assert_eq!(blank.description, None, "a blank description is absent");
        store.create("mid", "#dc2626", None, None).await.unwrap();

        let listed = store.list().await.unwrap();
        let names: Vec<&str> = listed.iter().map(|label| label.name.as_str()).collect();
        assert_eq!(names, ["alpha", "mid", "zebra"]);
        assert_eq!(store.list().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn duplicate_names_are_case_insensitive_and_nothing_is_written() {
        let (_tmp, store) = store().await;
        store.create("bug", "#dc2626", None, None).await.unwrap();
        let error = store
            .create("Bug", "#2563eb", None, None)
            .await
            .unwrap_err();
        assert_eq!(
            refusal_message(&error).as_deref(),
            Some("label 'bug' already exists")
        );
        let listed = store.list().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].color, "#dc2626", "the original row stands");
    }

    #[tokio::test]
    async fn name_and_color_rules_are_enforced() {
        let (_tmp, store) = store().await;
        for (name, reason) in [
            ("", "empty"),
            ("   ", "empty"),
            ("-bug", "must match"),
            ("bug_x", "must match"),
            ("bug x", "must match"),
        ] {
            let error = store.create(name, "#dc2626", None, None).await.unwrap_err();
            assert!(
                refusal_message(&error).unwrap().contains(reason),
                "name {name:?}: {error}"
            );
        }
        let too_long = "a".repeat(MAX_LABEL_NAME_CHARS + 1);
        let error = store
            .create(&too_long, "#dc2626", None, None)
            .await
            .unwrap_err();
        assert!(refusal_message(&error).unwrap().contains("33 characters"));
        // Exactly at the cap is accepted; a digit may lead and dashes may trail.
        store
            .create(&"a".repeat(MAX_LABEL_NAME_CHARS), "#dc2626", None, None)
            .await
            .unwrap();
        store.create("1-bug-", "#dc2626", None, None).await.unwrap();

        for color in ["", "dc2626", "#dc262", "#gggggg", "#dc2626ff", "red"] {
            let error = store.create("ok", color, None, None).await.unwrap_err();
            assert!(
                refusal_message(&error).unwrap().contains("#rrggbb"),
                "color {color:?}: {error}"
            );
        }
        assert!(
            store
                .list()
                .await
                .unwrap()
                .iter()
                .all(|label| label.name != "ok"),
            "no refused create wrote a row"
        );
    }

    #[tokio::test]
    async fn set_labels_replaces_the_whole_set_and_refuses_unknown_names() {
        let (_tmp, store) = store().await;
        for (name, color) in [("bug", "#dc2626"), ("docs", "#059669"), ("ui", "#7c3aed")] {
            store.create(name, color, None, None).await.unwrap();
        }

        let set = store
            .set_labels(
                7,
                &["ui".to_string(), "bug".to_string(), " bug ".to_string()],
            )
            .await
            .unwrap();
        let names: Vec<&str> = set.iter().map(|label| label.name.as_str()).collect();
        assert_eq!(names, ["bug", "ui"], "deduped, canonical, sorted");
        let read = store.labels_of(7).await.unwrap();
        assert_eq!(
            read.iter()
                .map(|label| label.name.as_str())
                .collect::<Vec<_>>(),
            ["bug", "ui"]
        );
        assert!(store.labels_of(8).await.unwrap().is_empty(), "per PR");

        // Replacing drops the labels not named this time.
        let replaced = store.set_labels(7, &["docs".to_string()]).await.unwrap();
        assert_eq!(replaced.len(), 1);
        assert_eq!(replaced[0].name, "docs");
        assert_eq!(
            store
                .labels_of(7)
                .await
                .unwrap()
                .iter()
                .map(|l| l.name.clone())
                .collect::<Vec<_>>(),
            ["docs"]
        );

        // An unknown name refuses the whole write, naming the unknown ones,
        // and the previous set stands untouched.
        let error = store
            .set_labels(
                7,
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
                .labels_of(7)
                .await
                .unwrap()
                .iter()
                .map(|l| l.name.clone())
                .collect::<Vec<_>>(),
            ["docs"]
        );

        // Clearing the set is an empty list.
        assert!(store.set_labels(7, &[]).await.unwrap().is_empty());
        assert!(store.labels_of(7).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn labels_of_skips_names_whose_catalog_row_is_gone() {
        let (_tmp, store) = store().await;
        store.create("bug", "#dc2626", None, None).await.unwrap();
        store.create("docs", "#059669", None, None).await.unwrap();
        store
            .set_labels(7, &["bug".to_string(), "docs".to_string()])
            .await
            .unwrap();
        // Simulate a catalog row removed outside the store (an older build):
        // the attachment remains but must not surface as a phantom label.
        let txn = store.db.begin_write().unwrap();
        {
            let mut labels = txn.open_table(LABELS).unwrap();
            labels.remove("bug").unwrap();
        }
        txn.commit().unwrap();
        let read = store.labels_of(7).await.unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].name, "docs");
    }

    #[tokio::test]
    async fn delete_cascades_to_every_pull_request_in_one_transaction() {
        let (_tmp, store) = store().await;
        store.create("bug", "#dc2626", None, None).await.unwrap();
        store.create("docs", "#059669", None, None).await.unwrap();
        store.set_labels(1, &["bug".to_string()]).await.unwrap();
        store
            .set_labels(2, &["bug".to_string(), "docs".to_string()])
            .await
            .unwrap();

        assert!(
            store.delete("BUG", None).await.unwrap(),
            "delete is case-insensitive"
        );
        assert!(!store.delete("bug", None).await.unwrap(), "already gone");
        assert!(
            !store.delete("not-a-name!", None).await.unwrap(),
            "not a catalog key"
        );
        // The catalog row is gone and both requests lost the attachment;
        // unrelated labels survive.
        assert_eq!(
            store
                .list()
                .await
                .unwrap()
                .iter()
                .map(|l| l.name.clone())
                .collect::<Vec<_>>(),
            ["docs"]
        );
        assert!(store.labels_of(1).await.unwrap().is_empty());
        assert_eq!(
            store
                .labels_of(2)
                .await
                .unwrap()
                .iter()
                .map(|l| l.name.clone())
                .collect::<Vec<_>>(),
            ["docs"]
        );
        // The ATTACHMENTS are gone, not merely hidden: a label re-created
        // under the same name must not resurrect on a request that had it.
        store.create("bug", "#dc2626", None, None).await.unwrap();
        assert!(
            store.labels_of(1).await.unwrap().is_empty(),
            "re-creating a deleted label must not reattach it to PR 1"
        );
        let attached: Vec<String> = store
            .labels_of(2)
            .await
            .unwrap()
            .iter()
            .map(|l| l.name.clone())
            .collect();
        assert_eq!(attached, ["docs"], "PR 2 never regains the deleted label");
    }

    /// A description is capped (512 bytes) like every other free-text field.
    #[tokio::test]
    async fn a_description_over_the_cap_is_refused_and_nothing_is_written() {
        let (_tmp, store) = store().await;
        let over = "x".repeat(MAX_LABEL_DESCRIPTION_BYTES + 1);
        let error = store
            .create("longdesc", "#dc2626", Some(&over), None)
            .await
            .expect_err("an oversize description is refused");
        assert!(
            error.to_string().contains("at most"),
            "unexpected error: {error}"
        );
        assert!(store.list().await.unwrap().is_empty());
        // Exactly at the cap is fine.
        let at_cap = "x".repeat(MAX_LABEL_DESCRIPTION_BYTES);
        let made = store
            .create("capdesc", "#dc2626", Some(&at_cap), None)
            .await
            .unwrap();
        assert_eq!(
            made.description.as_deref().map(str::len),
            Some(MAX_LABEL_DESCRIPTION_BYTES)
        );
    }
}
