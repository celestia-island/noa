//! Pull-request people (slice 4d): the ONE assignee and the reviewers of
//! a request, stored as fields of its own `PrRecord` (`assignee`,
//! `reviewers`) exactly like its milestone -- no join table, so `prs.get`
//! and `prs.list` carry them with no extra read and the merge-request list
//! reads a whole page in one pass (`PrStore::assignees_of` /
//! `reviewers_of`).
//!
//! Every name is an IDENTITY from the user registry (`users` table), never
//! free text: an assignee or a reviewer must be a KNOWN user name, or the
//! bootstrap identity `bootstrap` (the token that is not a registry row).
//! An unknown name is a refusal naming it ([`PeopleRefusal`], INVALID_PARAMS
//! on the RPC lane, 400 on REST) and nothing is written. The request's own
//! author (`created_by`, else `author`) may NOT be a reviewer: a
//! self-review is not a review, and the gate already excludes that name's
//! verdicts, so listing them would only promise a count that never comes.
//! Assigning the author is fine (self-assignment is the common case).
//!
//! Reviewers are stored DISTINCT and SORTED (input order is not preserved;
//! duplicates collapse) and capped at [`MAX_REVIEWERS`], the cap counted on
//! the RAW input like every cap in this lane.
//!
//! One-transaction writes (the milestone lane's rule): the registry check
//! and the record rewrite share ONE write transaction ([`set_assignee`],
//! [`set_reviewers`], and the create path through [`check_in`]), so a user
//! deleted concurrently cannot leave a record naming a user the registry
//! no longer holds. Deleting a user CASCADES the other way round:
//! `UserRegistry::delete` removes the registry row and clears the name from
//! every request's `assignee` / `reviewers` (`PrStore::clear_person_in`) in
//! the SAME write transaction, and the answer reports all four counts.
//!
//! A refusal this module states itself is a [`PeopleRefusal`]: the RPC lane
//! maps it to INVALID_PARAMS with this message, never to an opaque 500.
//!
//! Both writes are also activity events (slice 6a): with an `EventHook`, a
//! write that MOVES the field appends `assignee.set` / `reviewers.set` in
//! the same transaction, on the request's subject and titled with its own
//! title; setting the value it already holds appends none.

use std::sync::Arc;

use crate::error::Result;
use crate::server::{
    event_store::{merge_request_subject, EventHook, EventStore},
    handlers::AppState,
    pr_store::{PrRecord, PrStore},
    user_registry::UserRegistry,
};

/// The bootstrap identity's name: `NOA_API_TOKEN` itself, an admin that is
/// never a row in the `users` table and can therefore never be deleted.
pub const BOOTSTRAP_IDENTITY: &str = "bootstrap";

/// The most reviewers one request carries. Counted on the RAW input, before
/// duplicates collapse, like every cap in this lane.
pub const MAX_REVIEWERS: usize = 10;

/// A refusal the people lane states itself: an unknown user, the author as
/// reviewer, or too many reviewers. The message is the caller-facing
/// reason; the RPC lane turns it into INVALID_PARAMS with this text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct PeopleRefusal(pub String);

/// The caller-facing message when a store failure is a [`PeopleRefusal`];
/// `None` means a storage fault that belongs in the server log, not the wire.
pub fn refusal_message(error: &anyhow::Error) -> Option<String> {
    error
        .downcast_ref::<PeopleRefusal>()
        .map(|PeopleRefusal(message)| message.clone())
}

fn refuse(message: impl Into<String>) -> anyhow::Error {
    PeopleRefusal(message.into()).into()
}

/// The lookup spelling of an assignee: trimmed, blank meaning none.
fn canonical_assignee(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// Canonicalise the reviewer input for storage: distinct, sorted, input
/// order not preserved; blanks are dropped. More than [`MAX_REVIEWERS`] RAW
/// entries is refused naming the cap (the cap bounds what the client sent,
/// like every cap in this lane -- duplicates do not buy room).
pub fn canonical_reviewers(raw: &[String]) -> std::result::Result<Vec<String>, PeopleRefusal> {
    if raw.len() > MAX_REVIEWERS {
        return Err(PeopleRefusal(format!(
            "a pull request takes at most {MAX_REVIEWERS} reviewers; {} were given",
            raw.len()
        )));
    }
    let mut names: Vec<String> = raw
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

/// Whether `name` is an identity a request may name: the bootstrap
/// identity, or a row the `users` table holds -- read INSIDE the caller's
/// write transaction, so the check and the write that depends on it commit
/// together.
fn known_in(txn: &redb::WriteTransaction, name: &str) -> Result<bool> {
    if name == BOOTSTRAP_IDENTITY {
        return Ok(true);
    }
    Ok(UserRegistry::get_in(txn, name)?.is_some())
}

/// Validate one record's people INSIDE a write transaction, against the
/// registry as it stands in that transaction: the assignee and every
/// reviewer must be known, and the author (`created_by`, else `author`)
/// may not be a reviewer. The create path calls this after the milestone
/// check and before the insert, so an unknown name refuses the create and
/// nothing is written (no record, no gap in the numbers).
pub(crate) fn check_in(txn: &redb::WriteTransaction, record: &PrRecord) -> Result<()> {
    if let Some(name) = &record.assignee {
        if !known_in(txn, name)? {
            return Err(refuse(format!("unknown user '{name}'")));
        }
    }
    let author = record.gate_author();
    for name in &record.reviewers {
        if name == author {
            return Err(refuse(format!(
                "'{name}' created this pull request and cannot be one of its reviewers"
            )));
        }
        if !known_in(txn, name)? {
            return Err(refuse(format!("unknown user '{name}'")));
        }
    }
    Ok(())
}

/// Set or clear the assignee on ONE pull request in one write transaction:
/// the registry check and the record rewrite commit together, so a user
/// deleted concurrently cannot leave the record naming them. An unknown
/// user is refused naming them (nothing written); an unknown request
/// answers `Ok(None)` (the lane's typed 404). `None` clears the field.
/// With a hook, a changed assignee appends the event in the same transaction.
pub async fn set_assignee(
    state: &AppState,
    pr: u64,
    assignee: Option<&str>,
    hook: Option<EventHook>,
) -> Result<Option<PrRecord>> {
    let wanted = canonical_assignee(assignee);
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || {
        let txn = db.begin_write()?;
        let updated = {
            if let Some(name) = &wanted {
                if !known_in(&txn, name)? {
                    return Err(refuse(format!("unknown user '{name}'")));
                }
            }
            let Some(mut record) = PrStore::read_in(&txn, pr)? else {
                return Ok(None);
            };
            let changed = record.assignee != wanted;
            record.assignee = wanted.clone();
            PrStore::write_in(&txn, &record)?;
            if changed {
                append_event(&txn, hook.as_ref(), &record)?;
            }
            record
        };
        txn.commit()?;
        Ok(Some(updated))
    })
    .await?
}

/// Replace the WHOLE reviewer list of ONE pull request in one write
/// transaction: the canonical set (distinct, sorted), the registry check
/// and the record rewrite all happen inside it. An unknown user or the
/// author as a reviewer is refused naming them and the stored list stands
/// untouched; an unknown request answers `Ok(None)`. With a hook, a changed
/// list appends the event in the same transaction.
pub async fn set_reviewers(
    state: &AppState,
    pr: u64,
    reviewers: &[String],
    hook: Option<EventHook>,
) -> Result<Option<PrRecord>> {
    let wanted = canonical_reviewers(reviewers)?;
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || {
        let txn = db.begin_write()?;
        let updated = {
            let Some(mut record) = PrStore::read_in(&txn, pr)? else {
                return Ok(None);
            };
            let changed = record.reviewers != wanted;
            record.reviewers = wanted.clone();
            check_in(&txn, &record)?;
            PrStore::write_in(&txn, &record)?;
            if changed {
                append_event(&txn, hook.as_ref(), &record)?;
            }
            record
        };
        txn.commit()?;
        Ok(Some(updated))
    })
    .await?
}

/// Append one activity event about the request a people write just moved,
/// inside the caller's transaction.
fn append_event(
    txn: &redb::WriteTransaction,
    hook: Option<&EventHook>,
    record: &PrRecord,
) -> Result<()> {
    if let Some(hook) = hook {
        EventStore::append_in(
            txn,
            hook,
            &merge_request_subject(&record.repo, record.number),
            &record.title,
            crate::now_micros() as i64,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::pr_store::{PeopleCascade, PrFilters};

    /// The registry rows the fixture creates besides the author `alice`:
    /// exactly ten other KNOWN names, so a cap-sized list needs no
    /// bootstrap and the author alone is the one name refused as reviewer.
    const OTHERS: [&str; 10] = [
        "bob", "carol", "dave", "erin", "frank", "grace", "heidi", "ivan", "judy", "mallory",
    ];

    /// One temp redb behind a full `AppState`: the people helpers check the
    /// registry and rewrite the PR record in the same database.
    async fn service() -> (tempfile::TempDir, AppState, PrRecord) {
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("people.redb"))
                .unwrap(),
        );
        let state = AppState::new(db);
        for name in OTHERS {
            state
                .user_registry
                .create(name, "reader", None)
                .await
                .unwrap();
        }
        state
            .user_registry
            .create("alice", "operator", None)
            .await
            .unwrap();
        let record = state
            .pr_store
            .create(PrRecord {
                number: 0,
                repo: "default".to_string(),
                title: "Ship it".to_string(),
                body: String::new(),
                state: "open".to_string(),
                base: "master".to_string(),
                head: "feat-x".to_string(),
                base_snapshot: "noa_base".to_string(),
                author: "noa".to_string(),
                created_by: Some("alice".to_string()),
                created_at: 1,
                milestone: None,
                assignee: None,
                reviewers: Vec::new(),
                merge_snapshot: None,
                metadata: None,
            })
            .await
            .unwrap();
        (tmp, state, record)
    }

    async fn get(state: &AppState, number: u64) -> PrRecord {
        state.pr_store.get(number).await.unwrap().unwrap()
    }

    fn names(raw: &[&str]) -> Vec<String> {
        raw.iter().map(|name| name.to_string()).collect()
    }

    #[tokio::test]
    async fn set_assignee_sets_clears_and_refuses_unknown_users() {
        let (_tmp, state, record) = service().await;
        let number = record.number;
        let set = set_assignee(&state, number, Some(" bob "), None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(set.assignee.as_deref(), Some("bob"), "trimmed");
        assert_eq!(get(&state, number).await.assignee.as_deref(), Some("bob"));
        // The author may assign themselves; bootstrap is not a registry row
        // and is still assignable.
        set_assignee(&state, number, Some("alice"), None)
            .await
            .unwrap()
            .unwrap();
        set_assignee(&state, number, Some(BOOTSTRAP_IDENTITY), None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            get(&state, number).await.assignee.as_deref(),
            Some("bootstrap")
        );

        let error = set_assignee(&state, number, Some("nope"), None)
            .await
            .unwrap_err();
        assert_eq!(
            refusal_message(&error).as_deref(),
            Some("unknown user 'nope'")
        );
        assert_eq!(
            get(&state, number).await.assignee.as_deref(),
            Some("bootstrap"),
            "untouched"
        );

        assert!(set_assignee(&state, 999, Some("bob"), None)
            .await
            .unwrap()
            .is_none());

        let cleared = set_assignee(&state, number, None, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cleared.assignee, None);
        assert_eq!(get(&state, number).await.assignee, None);
        set_assignee(&state, number, Some("   "), None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(get(&state, number).await.assignee, None, "blank clears");
    }

    #[tokio::test]
    async fn set_reviewers_canonicalises_and_refuses_the_author_and_unknowns() {
        let (_tmp, state, record) = service().await;
        let number = record.number;
        let set = set_reviewers(&state, number, &names(&["carol", "bob", "bob", "  "]), None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            set.reviewers,
            names(&["bob", "carol"]),
            "distinct, sorted, blanks dropped"
        );
        assert_eq!(
            get(&state, number).await.reviewers,
            names(&["bob", "carol"])
        );

        // The author (created_by) is refused as a reviewer, named; the
        // stored list stands.
        let error = set_reviewers(&state, number, &names(&["bob", "alice"]), None)
            .await
            .unwrap_err();
        assert_eq!(
            refusal_message(&error).as_deref(),
            Some("'alice' created this pull request and cannot be one of its reviewers")
        );
        assert_eq!(
            get(&state, number).await.reviewers,
            names(&["bob", "carol"])
        );

        // An unknown user is refused naming them; bootstrap is accepted.
        let error = set_reviewers(&state, number, &names(&["nope"]), None)
            .await
            .unwrap_err();
        assert_eq!(
            refusal_message(&error).as_deref(),
            Some("unknown user 'nope'")
        );
        set_reviewers(&state, number, &names(&[BOOTSTRAP_IDENTITY, "dave"]), None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            get(&state, number).await.reviewers,
            names(&["bootstrap", "dave"]),
            "sorted, so bootstrap leads"
        );

        // An unknown request answers None (the lane's typed 404).
        assert!(set_reviewers(&state, 999, &names(&["bob"]), None)
            .await
            .unwrap()
            .is_none());

        // Clearing with an empty list.
        let cleared = set_reviewers(&state, number, &[], None)
            .await
            .unwrap()
            .unwrap();
        assert!(cleared.reviewers.is_empty());
        assert!(get(&state, number).await.reviewers.is_empty());
    }

    /// The cap counts the RAW input: eleven entries -- distinct, or eleven
    /// that collapse to ten, or twenty-one that collapse to two -- are all
    /// refused naming the cap, and exactly ten are accepted, stored sorted.
    #[tokio::test]
    async fn set_reviewers_caps_the_raw_input_at_ten() {
        let (_tmp, state, record) = service().await;
        let number = record.number;
        let pool = names(&OTHERS);
        assert_eq!(pool.len(), MAX_REVIEWERS);

        let mut over = pool.clone();
        over.push(BOOTSTRAP_IDENTITY.to_string());
        let error = set_reviewers(&state, number, &over, None)
            .await
            .unwrap_err();
        let message = refusal_message(&error).unwrap();
        assert!(
            message.contains("at most 10 reviewers") && message.contains("11 were given"),
            "{message}"
        );
        assert!(
            get(&state, number).await.reviewers.is_empty(),
            "nothing written"
        );

        let mut collapsing = pool.clone();
        collapsing.push(pool[0].clone());
        assert_eq!(
            canonical_reviewers(&collapsing).unwrap_err().0,
            "a pull request takes at most 10 reviewers; 11 were given",
            "eleven that collapse to ten are still over the cap"
        );
        let repeated: Vec<String> = (0..21).flat_map(|_| names(&["bob", "carol"])).collect();
        let error = set_reviewers(&state, number, &repeated, None)
            .await
            .unwrap_err();
        assert!(refusal_message(&error).unwrap().contains("at most 10"));

        // Exactly at the cap is accepted and stored sorted (the pool's
        // spelling already is).
        set_reviewers(&state, number, &pool, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(get(&state, number).await.reviewers.len(), MAX_REVIEWERS);
    }

    /// Deleting a user cascades in ONE transaction: the registry row goes,
    /// every request naming them as assignee loses the field, every list
    /// naming them drops them, and the answer reports all four counts. No
    /// dangling name survives anywhere the people lane can read.
    #[tokio::test]
    async fn user_delete_cascades_both_fields_in_one_transaction() {
        let (_tmp, state, first) = service().await;
        set_assignee(&state, first.number, Some("bob"), None)
            .await
            .unwrap()
            .unwrap();
        set_reviewers(&state, first.number, &names(&["bob", "carol"]), None)
            .await
            .unwrap()
            .unwrap();
        let second = state
            .pr_store
            .create(PrRecord {
                number: 0,
                title: "Second".to_string(),
                ..first.clone()
            })
            .await
            .unwrap();
        set_reviewers(&state, second.number, &names(&["carol", "dave"]), None)
            .await
            .unwrap()
            .unwrap();

        let cascade = state
            .user_registry
            .delete("bob", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            cascade,
            PeopleCascade {
                assignee: 1,
                reviewers: 1,
                verdicts: 0,
                comments: 0,
                threads: 0,
            },
            "both fields on one request"
        );
        let after = get(&state, first.number).await;
        assert_eq!(after.assignee, None);
        assert_eq!(
            after.reviewers,
            names(&["carol"]),
            "bob dropped, the rest stands"
        );
        let carol = state
            .user_registry
            .delete("carol", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            carol,
            PeopleCascade {
                assignee: 0,
                reviewers: 2,
                verdicts: 0,
                comments: 0,
                threads: 0
            }
        );
        assert!(get(&state, first.number).await.reviewers.is_empty());

        // A user one request names still deletes with that count; the same
        // name again answers None and changes nothing.
        let dave = state
            .user_registry
            .delete("dave", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            dave,
            PeopleCascade {
                assignee: 0,
                reviewers: 1,
                verdicts: 0,
                comments: 0,
                threads: 0
            }
        );
        assert!(state
            .user_registry
            .delete("dave", None)
            .await
            .unwrap()
            .is_none());
        assert!(get(&state, second.number).await.reviewers.is_empty());

        // The bootstrap identity is not a registry row: nothing cascades.
        assert!(state
            .user_registry
            .delete(BOOTSTRAP_IDENTITY, None)
            .await
            .unwrap()
            .is_none());

        // No dangling name: a later set of the SAME name is an unknown user,
        // and no record names either deleted identity.
        let error = set_assignee(&state, first.number, Some("bob"), None)
            .await
            .unwrap_err();
        assert_eq!(
            refusal_message(&error).as_deref(),
            Some("unknown user 'bob'")
        );
        assert!(state
            .pr_store
            .list(PrFilters {
                assignee: Some("bob"),
                ..PrFilters::default()
            })
            .await
            .unwrap()
            .is_empty());
        assert!(state
            .pr_store
            .list(PrFilters {
                reviewer: Some("carol"),
                ..PrFilters::default()
            })
            .await
            .unwrap()
            .is_empty());
        for record in state.pr_store.list(PrFilters::default()).await.unwrap() {
            assert_ne!(record.assignee.as_deref(), Some("bob"));
            assert!(!record.reviewers.iter().any(|name| name == "carol"));
        }

        // A user re-created under the same name must not resurrect on any
        // request that named them: the FIELDS are gone, not hidden.
        state
            .user_registry
            .create("bob", "reader", None)
            .await
            .unwrap();
        assert_eq!(get(&state, first.number).await.assignee, None);
    }

    #[test]
    fn canonical_reviewers_drops_blanks_and_sorts() {
        assert_eq!(
            canonical_reviewers(&names(&[" b ", "a", "b", ""])).unwrap(),
            names(&["a", "b"])
        );
        assert!(canonical_reviewers(&[]).unwrap().is_empty());
    }
}
