//! Repo registry (W2b) — repos become a first-class entity: a redb-backed
//! catalog keyed by repo name (the same name clients use for
//! `git clone /git/<repo>` and the REST API `/api/v1/repos/{name}`).
//!
//! Deliberate scope: metadata + discovery only. Object/ref/workspace
//! stores stay global (the `mirror/<job>` soft namespace is the storage
//! layout); per-repo store sharding is a later slice if volume demands it.
//! Mirror-job upserts auto-register the repo entry so the catalog and the
//! mirror stay in lockstep.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

use redb::{ReadableDatabase, ReadableTable, TableDefinition};

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

use crate::error::Result;
use crate::refs::REFS;
use crate::server::handlers::AppState;
use crate::server::ref_rules;
use crate::snapshot::EMPTY_SNAPSHOT;

const REPOS: TableDefinition<&str, &[u8]> = TableDefinition::new("repos");

#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/repo_entry.ts")]
pub struct RepoEntry {
    /// Repo name = clone URL segment = mirror job name.
    /// `^[a-z0-9][a-z0-9-]{0,63}$`.
    pub name: String,
    /// Human description (optional).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Default branch advertised for clones (informational; upload-pack
    /// serves whatever HEAD the scratch clone carries).
    #[serde(default = "default_branch")]
    pub default_branch: String,
    /// How this repo came to exist: `mirror` (auto-registered from a
    /// mirror job) or `manual`.
    #[serde(default = "default_origin")]
    pub origin: String,
    /// Unix microseconds at registration.
    #[ts(type = "number")]
    pub created_us: i64,
}

fn default_branch() -> String {
    default_branch_value()
}

const DEFAULT_BRANCH: &str = "master";

fn default_branch_value() -> String {
    DEFAULT_BRANCH.to_string()
}

fn default_origin() -> String {
    "manual".to_string()
}

/// Failure modes of RepoRegistry::create_empty, kept apart so the HTTP
/// layer can map them to 400 / 409 / 500 without string matching.
#[derive(Debug)]
pub(crate) enum CreateEmptyError {
    /// Payload failed validation (repo name or default branch).
    Invalid(anyhow::Error),
    /// Create-only contract violated: the repo row already exists.
    /// Nothing was written.
    ConflictRow,
    /// Create-only contract violated: the initial ref already exists.
    /// Nothing was written.
    ConflictRef,
    /// redb / storage failure. The row+ref transaction was not committed,
    /// so neither the row nor the ref exists.
    Storage(anyhow::Error),
}

impl std::fmt::Display for CreateEmptyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CreateEmptyError::Invalid(e) => write!(f, "{e}"),
            CreateEmptyError::ConflictRow => {
                write!(f, "conflict: the repo already exists")
            }
            CreateEmptyError::ConflictRef => {
                write!(f, "conflict: the initial ref already exists")
            }
            CreateEmptyError::Storage(e) => write!(f, "{e:#}"),
        }
    }
}

/// Test-only failpoint keyed by repo name (per-test arming, mirroring
/// FAIL_RESTORE_FOR / FAIL_HEAD_CAS_FOR in src/remote/noa_server.rs): when
/// armed for a repo, create_empty aborts right before committing the
/// row+ref transaction, simulating a storage failure at the commit boundary.
#[cfg(test)]
// Vec (not HashSet): HashSet::new is not const, and statics need const
// constructors — mirrors the Mutex<Vec<_>> shape of the remote failpoints.
static FAIL_CREATE_EMPTY_FOR: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Delete counterpart of the create commit failpoint: when armed for a repo,
/// abort after the row/ref removals were prepared but BEFORE their one
/// transaction commits. Production builds never arm or evaluate the set.
#[cfg(test)]
static FAIL_DELETE_FOR: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

#[derive(Clone)]
pub struct RepoRegistry {
    db: Arc<redb::Database>,
}

impl RepoRegistry {
    pub fn new(db: Arc<redb::Database>) -> Result<Self> {
        let store = RepoRegistry { db };
        {
            let txn = store.db.begin_write()?;
            txn.open_table(REPOS)?;
            txn.commit()?;
        }
        Ok(store)
    }

    fn validate(name: &str) -> Result<()> {
        let mut chars = name.chars();
        let first_ok = chars
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        if !first_ok
            || name.len() > 64
            || !name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            anyhow::bail!("repo name must match ^[a-z0-9][a-z0-9-]{{0,63}}$");
        }
        Ok(())
    }

    /// `mirror/<job>/<branch>` is the replica store's reserved namespace.
    /// Manual repos cannot occupy it, but a mirror job named `mirror` MUST be
    /// able to register its own metadata row with origin=`mirror`; rejecting
    /// that origin after the job transaction commits would strand a ghost job.
    fn validate_namespace(name: &str, origin: &str) -> Result<()> {
        if name == "mirror" && origin != "mirror" {
            anyhow::bail!("invalid repo name 'mirror': reserved for mirror-job refs");
        }
        Ok(())
    }

    /// Validates the description length (cap applies regardless of whether
    /// a branch was supplied — found while threading the optional branch:
    /// mirror/clone callers pass `None` and were skipping this check).
    fn validate_description(description: Option<&str>) -> Result<()> {
        if let Some(d) = description {
            if d.len() > 512 {
                anyhow::bail!("description must be at most 512 bytes");
            }
        }
        Ok(())
    }

    /// Validates an update payload (description length + branch shape).
    fn validate_payload(name: &str, description: Option<&str>, default_branch: &str) -> Result<()> {
        Self::validate(name)?;
        Self::validate_description(description)?;
        Self::validate_default_branch(default_branch)
    }

    /// Branch shape: git ref rules (informational field) — no control
    /// chars, no leading dash, no "..", no spaces.
    fn validate_default_branch(default_branch: &str) -> Result<()> {
        // Branch shape: git ref rules (informational field) — no control
        // chars, no leading dash, no "..", no spaces.
        if default_branch.is_empty()
            || default_branch.starts_with('-')
            || default_branch.contains("..")
            || default_branch.contains('\u{0}')
            || default_branch.contains(' ')
            || default_branch.starts_with('/')
            || default_branch.ends_with('/')
        {
            anyhow::bail!("invalid default_branch {default_branch:?}");
        }
        Ok(())
    }

    /// Registers or updates a repo entry.
    ///
    /// Preserved on update: `origin`, `created_us`, and — when `description`
    /// is `None` — the existing description (a re-registration by a mirror
    /// job or clone self-heal must not wipe operator text). To CLEAR a
    /// description, pass `Some("")`. `default_branch` always overwrites (it
    /// is validated non-empty).
    pub async fn register(
        &self,
        name: &str,
        description: Option<String>,
        // `None` = the caller has no opinion: keep the existing branch on
        // update, fall back to "master" on insert. Passing a value always
        // overwrites. (A `&str` signature could not express "absent", which
        // made every re-registration silently reset an operator's branch —
        // review F1/R2.)
        default_branch: Option<&str>,
        origin: &str,
    ) -> Result<RepoEntry> {
        Self::validate(name)?;
        Self::validate_namespace(name, origin)?;
        Self::validate_description(description.as_deref())?;
        if let Some(b) = default_branch {
            // validate_payload re-checks the description (cheap) and the
            // branch shape, which only exists when a branch was supplied.
            Self::validate_payload(name, description.as_deref(), b)?;
        }
        let db = Arc::clone(&self.db);
        let name = name.to_string();
        let description = description.clone();
        let default_branch = default_branch.map(ToString::to_string);
        let origin = origin.to_string();
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let entry = {
                let mut table = txn.open_table(REPOS)?;
                let existing: Option<Vec<u8>> =
                    table.get(name.as_str())?.map(|g| g.value().to_vec());
                // origin AND created_us are preserved on update —
                // created_us means "at registration" (R2 S2).
                let (origin, created_us, description, default_branch) = match &existing {
                    Some(bytes) => {
                        let old: RepoEntry = rmp_serde::from_slice(bytes)?;
                        // A re-registration (mirror upsert, clone self-heal)
                        // must not wipe operator-authored metadata.
                        (
                            old.origin,
                            old.created_us,
                            description.or(old.description),
                            default_branch.unwrap_or(old.default_branch),
                        )
                    }
                    None => (
                        origin,
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_micros() as i64,
                        description,
                        default_branch.unwrap_or_else(default_branch_value),
                    ),
                };
                let entry = RepoEntry {
                    name: name.clone(),
                    description,
                    default_branch,
                    origin,
                    created_us,
                };
                let data = rmp_serde::to_vec_named(&entry)?;
                table.insert(name.as_str(), data.as_slice())?;
                entry
            };
            txn.commit()?;
            Ok(entry)
        })
        .await?
    }

    /// Reads one ref from the shared REFS table. A crate-local helper so
    /// callers that drive redb directly (notably the create-empty flow)
    /// do not re-implement ref access or drift from the ref-name storage
    /// format ("refs" table, key = ref name, value = snapshot id string).
    // Test-only convenience: production callers go through the RefStore
    // trait or the HTTP surface; this exists so crate tests can pin the
    // ref table through the registry that wrote it.
    #[cfg(test)]
    pub(crate) async fn get_ref(
        &self,
        ref_name: &str,
    ) -> Result<Option<crate::snapshot::SnapshotId>> {
        let db = Arc::clone(&self.db);
        let ref_name = ref_name.to_string();
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            // No refs table yet = no refs written yet (create_empty auto-
            // creates it inside its write txn); absence is not an error,
            // matching run_registry::list.
            let table = match txn.open_table(REFS) {
                Ok(t) => t,
                Err(redb::TableError::TableDoesNotExist(_)) => return Ok(None),
                Err(e) => return Err(e.into()),
            };
            match table.get(ref_name.as_str())? {
                Some(guard) => Ok(Some(crate::snapshot::SnapshotId(String::from_utf8(
                    guard.value().to_vec(),
                )?))),
                None => Ok(None),
            }
        })
        .await?
    }

    /// Create-only registration of an empty repo: inserts the catalog row
    /// AND the initial ref `<name>/<default_branch>` pointing at the
    /// `noa_empty` sentinel in ONE redb write transaction, so concurrent
    /// creations can neither double-create nor leave "row without ref" or
    /// "ref without row" behind.
    ///
    /// `noa_empty` is a real, usable empty head: the native read path
    /// short-circuits it into a freshly initialised local workspace with
    /// zero files written, and the server accepts pushes onto it without a
    /// snapshot record. It is NOT a promise of cloud content sync — there
    /// is no upstream to sync from; the ref is the server-side source of
    /// truth for the empty branch.
    ///
    /// Create-only: an existing repo row OR an existing initial ref is a
    /// conflict — neither metadata (origin, created_us, description,
    /// default_branch) nor an existing ref value is ever overwritten.
    /// Validation reuses the same rules as register (repo name regex,
    /// branch shape); an absent branch defaults to "master".
    // pub(crate): the error type is crate-internal and the only caller is
    // the register_repo handler in this module.
    pub(crate) async fn create_empty(
        &self,
        name: &str,
        description: Option<String>,
        default_branch: Option<&str>,
    ) -> std::result::Result<RepoEntry, CreateEmptyError> {
        // Validate BEFORE touching storage; the branch participates in the
        // ref name, so an invalid one must never reach the transaction.
        // Owned so it can cross into spawn_blocking (the &str borrow
        // cannot outlive the method).
        let branch = default_branch.unwrap_or(DEFAULT_BRANCH).to_string();
        if let Err(e) = Self::validate_payload(name, description.as_deref(), &branch)
            .and_then(|_| Self::validate_namespace(name, "manual"))
        {
            return Err(CreateEmptyError::Invalid(e));
        }
        // The COMPOSED ref name must satisfy the same rules `push_refs`
        // enforces (the shared server::ref_rules validator): a ref the
        // server stores but the native read path refuses, or that a later
        // push would 400 on, is a dead end for the client.
        let ref_name = format!("{name}/{branch}");
        if let Err(reason) = ref_rules::validate_ref_name(&ref_name) {
            return Err(CreateEmptyError::Invalid(anyhow::anyhow!(reason)));
        }
        let db = Arc::clone(&self.db);
        let name = name.to_string();
        let description = description.clone();
        #[cfg(test)]
        let fail_commit = FAIL_CREATE_EMPTY_FOR
            .lock()
            .expect("failpoint mutex poisoned")
            .contains(&name);
        #[cfg(not(test))]
        let fail_commit = false;
        let joined = tokio::task::spawn_blocking(move || {
            // One write transaction over both tables: the repo catalog row
            // and the initial ref are born (or refused) together.
            let txn = match db.begin_write() {
                Ok(t) => t,
                Err(e) => return Err(CreateEmptyError::Storage(e.into())),
            };
            // The closure carries CreateEmptyError directly: storage faults
            // are wrapped as Storage, the refusal arm returns Conflict
            // verbatim (no anyhow round-trip, no downcast).
            let outcome = (|| -> std::result::Result<RepoEntry, CreateEmptyError> {
                let mut repos = txn
                    .open_table(REPOS)
                    .map_err(|e| CreateEmptyError::Storage(e.into()))?;
                let mut refs = txn
                    .open_table(REFS)
                    .map_err(|e| CreateEmptyError::Storage(e.into()))?;
                let row_exists = repos
                    .get(name.as_str())
                    .map_err(|e| CreateEmptyError::Storage(e.into()))?
                    .is_some();
                let ref_exists = refs
                    .get(ref_name.as_str())
                    .map_err(|e| CreateEmptyError::Storage(e.into()))?
                    .is_some();
                let conflict = row_exists || ref_exists;
                if conflict {
                    return Err(if row_exists {
                        CreateEmptyError::ConflictRow
                    } else {
                        CreateEmptyError::ConflictRef
                    });
                }
                let created_us = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_micros() as i64;
                let entry = RepoEntry {
                    name: name.clone(),
                    description,
                    default_branch: branch.clone(),
                    origin: "manual".to_string(),
                    created_us,
                };
                let data = rmp_serde::to_vec_named(&entry)
                    .map_err(|e| CreateEmptyError::Storage(e.into()))?;
                refs.insert(ref_name.as_str(), EMPTY_SNAPSHOT.as_bytes())
                    .map_err(|e| CreateEmptyError::Storage(e.into()))?;
                repos
                    .insert(name.as_str(), data.as_slice())
                    .map_err(|e| CreateEmptyError::Storage(e.into()))?;
                Ok(entry)
            })();
            match outcome {
                Ok(entry) => {
                    if fail_commit {
                        // Test failpoint: drop the txn without committing;
                        // nothing is durable and the txn is aborted.
                        return Err(CreateEmptyError::Storage(anyhow::anyhow!(
                            "injected create-empty commit failure (test failpoint)",
                        )));
                    }
                    match txn.commit() {
                        Ok(()) => Ok(entry),
                        // redb aborts the txn on a failed commit: the row
                        // and the ref were never made visible together.
                        Err(e) => Err(CreateEmptyError::Storage(e.into())),
                    }
                }
                Err(e) => {
                    // The txn is dropped uncommitted here (redb aborts it),
                    // so a conflict or an inner storage failure leaves
                    // neither the row nor the ref behind.
                    drop(txn);
                    Err(e)
                }
            }
        })
        .await;
        // Flatten the JoinError layer: the inner result already carries the
        // typed CreateEmptyError.
        match joined {
            Ok(outcome) => outcome,
            Err(e) => Err(CreateEmptyError::Storage(anyhow::anyhow!(
                "create-empty task failed: {e}",
            ))),
        }
    }

    pub async fn get(&self, name: &str) -> Result<Option<RepoEntry>> {
        let db = Arc::clone(&self.db);
        let name = name.to_string();
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let table = txn.open_table(REPOS)?;
            match table.get(name.as_str())? {
                Some(guard) => Ok(Some(rmp_serde::from_slice(guard.value())?)),
                None => Ok(None),
            }
        })
        .await?
    }

    pub async fn list(&self) -> Result<Vec<RepoEntry>> {
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let table = txn.open_table(REPOS)?;
            let mut out: Vec<RepoEntry> = Vec::new();
            for row in table.iter()? {
                let (_, v) = row?;
                out.push(rmp_serde::from_slice(v.value())?);
            }
            out.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(out)
        })
        .await?
    }

    /// Deletes the catalog row AND every ref under the exact `<name>/`
    /// prefix in ONE redb write transaction (S2 closeout: a row-only
    /// delete used to leave `<name>/<branch>` refs orphaned, which made a
    /// recreate via create-empty conflict forever, and there is no HTTP
    /// ref-delete an operator could use to clean up). The prefix is
    /// `<name>/` — with the separator — so `repo` never touches `repo-long`
    /// refs; unrelated refs are not iterated beyond the range scan and no
    /// failure path removes the row without the refs or vice versa.
    /// `mirror` is reserved at registration; if a legacy row already exists,
    /// its delete is deliberately ROW-ONLY because `mirror/<job>/<branch>`
    /// belongs to the replica store and must never be swept here.
    /// Compatibility note: this changes legacy delete semantics (the old
    /// row-only delete left refs behind); orphan refs were not a supported
    /// operator path, so this is a lifecycle fix, not a data option.
    pub async fn delete(&self, name: &str) -> Result<bool> {
        let db = Arc::clone(&self.db);
        let name = name.to_string();
        #[cfg(test)]
        let fail_commit = FAIL_DELETE_FOR
            .lock()
            .expect("delete failpoint mutex poisoned")
            .contains(&name);
        #[cfg(not(test))]
        let fail_commit = false;
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let removed = {
                let mut table = txn.open_table(REPOS)?;
                let x = table.remove(name.as_str())?.is_some();
                x
            };
            // Same transaction: the refs born with this repo die with it.
            // The reserved legacy `mirror` row is the sole exception: its
            // prefix is the replica namespace, not an owned manual-ref space.
            let prefix = format!("{name}/");
            let mut staged_refs = 0usize;
            if name != "mirror" {
                let mut refs = txn.open_table(REFS)?;
                let doomed: Vec<String> = refs
                    .range(prefix.as_str()..)?
                    .map(|entry| entry.map(|(k, _)| k.value().to_string()))
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                let doomed: Vec<String> = doomed
                    .into_iter()
                    .take_while(|key| key.starts_with(&prefix))
                    .collect();
                staged_refs = doomed.len();
                for key in &doomed {
                    refs.remove(key.as_str())?;
                }
            }
            if fail_commit {
                // The transaction is dropped without commit: the row and all
                // of its refs must remain visible together.
                return Err(anyhow::anyhow!(
                    "injected delete commit failure (test failpoint): removed={removed}, refs={staged_refs}"
                ));
            }
            txn.commit()?;
            Ok(removed)
        })
        .await?
    }
}

// --- HTTP handlers (W2b) ---

fn repo_json(entry: RepoEntry) -> Json<serde_json::Value> {
    Json(json!({
        "name": entry.name,
        "description": entry.description,
        "default_branch": entry.default_branch,
        "origin": entry.origin,
        "created_us": entry.created_us,
    }))
}

pub async fn list_repos(State(state): State<AppState>) -> Response {
    let reg = &state.repo_registry;
    match reg.list().await {
        Ok(repos) => (StatusCode::OK, Json(json!({ "repos": repos }))).into_response(),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

fn json_err(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "error": msg }))).into_response()
}

pub async fn get_repo(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    let reg = &state.repo_registry;
    match reg.get(&name).await {
        Ok(Some(e)) => repo_json(e).into_response(),
        Ok(None) => json_err(StatusCode::NOT_FOUND, &format!("repo '{name}' not found")),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// The `POST /api/v1/repos` body, written down once.
///
/// The REST handler reads these fields out of the raw JSON object because it
/// has two registration modes and reports their errors itself; this type is
/// what the RPC lane (`repos.register`) parses, and it is the single
/// written-down shape behind the generated TypeScript binding. Every field is
/// optional on the wire: an absent name fails the registry's own validation
/// (400), exactly as on the REST lane.
#[derive(Debug, Default, Serialize, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/register_repo_body.ts"
)]
pub struct RegisterRepoBody {
    /// Repo name, matching ^[a-z0-9][a-z0-9-]{0,63}$.
    #[serde(default)]
    pub name: String,
    /// Human description (at most 512 bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Branch clones advertise and create-empty points at (default master);
    /// absent means 'no opinion' and preserves the stored value on update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    /// Create the row AND its initial `<name>/<branch>` ref at the empty-head
    /// sentinel in one transaction (create-only: an existing row or ref is a
    /// 409, never an overwrite).
    #[serde(default)]
    pub initialize_empty: bool,
}

pub async fn register_repo(
    State(state): State<AppState>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    // POST /api/v1/repos — two backward-compatible modes.
    //
    // 1. Legacy metadata registration (initialize_empty absent or false):
    //    registers or updates a repo entry (upsert semantics: origin and
    //    created_us preserved; description / default_branch per the rules
    //    above). No ref is created or touched — metadata only.
    //
    // 2. Create-empty (initialize_empty = true): create-only. The repo row
    //    AND the initial ref <name>/<default_branch> (default "master")
    //    pointing at the noa_empty sentinel are created in ONE atomic redb
    //    write transaction. noa_empty is a real, usable empty head:
    //    GET /api/v1/refs lists it, the native read path (pull_from_server)
    //    initialises a workspace from it with zero files written, and
    //    pushes onto it are accepted without a snapshot record. It is NOT a
    //    promise of cloud content sync — there is no upstream; the ref is
    //    the server-side source of truth for the empty branch. An existing
    //    repo row OR an existing initial ref is a 409: metadata, ref value,
    //    origin and created_us are never overwritten. The legacy path never
    //    auto-creates a ref when the flag is absent.
    //
    // Status codes: 201 created (both modes; legacy re-registration of an
    // existing row also answers 201 as before), 400 invalid
    // name/description/branch, 409 create-only conflict, 500 storage.
    // Error messages never carry the bearer token.
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let description = body
        .get("description")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);
    // Absent field = "no opinion" (preserve on update, "master" on insert);
    // present = explicit overwrite.
    let default_branch = body.get("default_branch").and_then(|v| v.as_str());
    let reg = &state.repo_registry;
    let initialize_empty = body
        .get("initialize_empty")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if initialize_empty {
        return match reg.create_empty(&name, description, default_branch).await {
            Ok(entry) => (StatusCode::CREATED, repo_json(entry)).into_response(),
            Err(e) => map_create_empty_error(e),
        };
    }
    match reg
        .register(&name, description, default_branch, "manual")
        .await
    {
        Ok(entry) => (StatusCode::CREATED, repo_json(entry)).into_response(),
        // Validation failures (client fault) → 400; DB/storage errors → 500.
        Err(e)
            if e.to_string().contains("must match")
                || e.to_string().contains("must be at most")
                || e.to_string().contains("invalid")
                || e.to_string().contains("at least") =>
        {
            json_err(StatusCode::BAD_REQUEST, &e.to_string())
        }
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// Maps a registry CreateEmptyError onto the register_repo status codes:
/// payload validation -> 400 (client fault), create-only conflict -> 409,
/// redb / storage failure -> 500. Messages carry no bearer: the error
/// strings are repo / branch names and redb internals only.
fn map_create_empty_error(e: CreateEmptyError) -> Response {
    match &e {
        CreateEmptyError::Invalid(_) => json_err(StatusCode::BAD_REQUEST, &e.to_string()),
        CreateEmptyError::ConflictRow | CreateEmptyError::ConflictRef => {
            json_err(StatusCode::CONFLICT, &e.to_string())
        }
        CreateEmptyError::Storage(_) => json_err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// Typed failure of [delete_repo_guarded]: one variant per guard step. The
/// REST route maps it to 404 / 409 / 500 and the RPC twin (`repos.delete`)
/// replays the SAME guard chain and messages, so the two transports cannot
/// drift apart.
#[derive(Debug)]
pub enum RepoDeleteError {
    /// No catalog row with that name (also a row that vanished between the
    /// existence read and the delete).
    NotFound,
    /// A live mirror job still owns the name; deleting the row underneath it
    /// would silently undo itself on the job's next upsert.
    HasMirrorJob,
    /// Open pull requests still reference the name; the count is the one the
    /// refusal message states.
    OpenPrs(usize),
    /// A store read or the row delete failed: the detail goes to the log /
    /// REST body, never into a structural RPC error.
    Storage(anyhow::Error),
}

impl RepoDeleteError {
    /// The HTTP status both transports map this refusal to: 404 unknown,
    /// 409 the two guarded conflicts, 500 a storage failure.
    pub fn status(&self) -> StatusCode {
        match self {
            RepoDeleteError::NotFound => StatusCode::NOT_FOUND,
            RepoDeleteError::HasMirrorJob | RepoDeleteError::OpenPrs(_) => StatusCode::CONFLICT,
            RepoDeleteError::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// The human message both transports answer. The guard outcomes carry
    /// the documented wording; a storage failure carries the store's detail
    /// for the REST body (the RPC lane logs it and answers the constant
    /// internal shape instead).
    pub fn message(&self, name: &str) -> String {
        match self {
            RepoDeleteError::NotFound => format!("repo '{name}' not found"),
            RepoDeleteError::HasMirrorJob => {
                format!("repo '{name}' still has a mirror job; delete the job first")
            }
            RepoDeleteError::OpenPrs(count) => {
                format!("repo '{name}' has {count} open PR(s); close or merge them first")
            }
            RepoDeleteError::Storage(e) => e.to_string(),
        }
    }
}

/// Delete one repository from the catalogue with the guard chain both
/// transports share. `Ok(())` = the catalog row and its `<name>/` refs were
/// removed in one transaction (the reserved `mirror` row keeps its `mirror/`
/// refs: the row goes, the replica namespace stays); `Err(RepoDeleteError)`
/// names the refusal.
/// One implementation for `DELETE /api/v1/repos/{name}` and `repos.delete`.
pub async fn delete_repo_guarded(state: &AppState, name: &str) -> Result<(), RepoDeleteError> {
    // Existence first: a ghost name answers 404 regardless of jobs (a job
    // whose lockstep catalog write failed leaves job-without-row; that must
    // read as "not found", matching the documented order).
    match state.repo_registry.get(name).await {
        Ok(Some(_)) => {}
        Ok(None) => return Err(RepoDeleteError::NotFound),
        Err(e) => return Err(RepoDeleteError::Storage(e)),
    }
    // A live mirror job re-registers the row on its next upsert and any clone
    // of the still-present scratch clone self-heals it back — deleting the
    // row underneath a job would be a 204 that silently undoes itself.
    let has_job = match crate::server::mirror_store::MirrorJobStore::new(Arc::clone(&state.db)) {
        Ok(store) => store.get(name).await.map(|job| job.is_some()),
        Err(e) => Err(e),
    };
    match has_job {
        Ok(true) => return Err(RepoDeleteError::HasMirrorJob),
        Ok(false) => {}
        Err(e) => return Err(RepoDeleteError::Storage(e)),
    }
    // Guard (W2b review). NOT ATOMIC: the open-PR listing and the row delete
    // are separate redb transactions, so a concurrent `POST /api/v1/prs`
    // can still slip an open PR in between. The guard narrows the orphan
    // path, it does not close it; the cost of an orphan is addressability
    // (the flat route keeps serving it), never data loss.
    // Deleting the catalog row orphans any open PRs —
    // merge_pr never consults the catalog, so those tickets stay merge-able
    // throughout; what the delete costs is their ADDRESSABILITY (the scoped
    // view 404s while the flat route still serves them) and it lets a
    // later re-registration of the same name silently adopt them. Refuse
    // while open PRs exist; settling them is the operator's call (close OR
    // merge every open PR, then delete — the allow path stays reachable).
    match state
        .pr_store
        .list(crate::server::pr_store::PrFilters {
            repo: Some(name),
            state: Some("open"),
            ..crate::server::pr_store::PrFilters::default()
        })
        .await
    {
        Ok(open) if !open.is_empty() => return Err(RepoDeleteError::OpenPrs(open.len())),
        Ok(_) => {}
        Err(e) => return Err(RepoDeleteError::Storage(e)),
    }
    match state.repo_registry.delete(name).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(RepoDeleteError::NotFound),
        Err(e) => Err(RepoDeleteError::Storage(e)),
    }
}

/// REST twin of `repos.delete`: one guard chain, the documented 404 / 409
/// statuses and the bare 204 on success.
pub async fn delete_repo(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    match delete_repo_guarded(&state, &name).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => json_err(error.status(), &error.message(&name)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // The cas/get/list methods live behind the RefStore trait.
    use crate::refs::RefStore;

    async fn registry() -> (tempfile::TempDir, RepoRegistry) {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(dir.path().join("t.redb"))
                .unwrap(),
        );
        (dir, RepoRegistry::new(db).unwrap())
    }

    #[tokio::test]
    async fn test_register_get_list_delete() {
        let (_d, reg) = registry().await;
        let e = reg
            .register(
                "noa",
                Some("the VCS itself".into()),
                Some("master"),
                "manual",
            )
            .await
            .unwrap();
        assert_eq!(e.name, "noa");
        assert_eq!(e.origin, "manual");
        assert!(reg.get("noa").await.unwrap().is_some());

        reg.register("devtools", None, Some("master"), "mirror")
            .await
            .unwrap();
        let all = reg.list().await.unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].name, "devtools");

        assert!(reg.delete("noa").await.unwrap());
        assert!(reg.get("noa").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn test_register_preserves_origin_on_update() {
        let (_d, reg) = registry().await;
        reg.register("x", None, Some("master"), "mirror")
            .await
            .unwrap();
        let e = reg
            .register("x", Some("updated".into()), Some("master"), "manual")
            .await
            .unwrap();
        assert_eq!(e.origin, "mirror", "origin survives an update");
        assert_eq!(e.description, Some("updated".into()));
    }

    #[tokio::test]
    async fn test_register_rejects_bad_names() {
        let (_d, reg) = registry().await;
        for bad in ["", "UPPER", "has/slash", "has dot", "-lead", "a..b"] {
            assert!(
                reg.register(bad, None, Some("master"), "manual")
                    .await
                    .is_err(),
                "expected rejection of {bad:?}"
            );
        }
    }

    // ---- create-empty (initialize_empty on POST /api/v1/repos) ----

    /// Disarms the create-empty failpoint for its repo name on drop, so a
    /// panicking assertion cannot leak the arming into a later test (the
    /// failpoint set is process-global).
    struct DisarmOnDrop(String);

    impl Drop for DisarmOnDrop {
        fn drop(&mut self) {
            FAIL_CREATE_EMPTY_FOR
                .lock()
                .expect("failpoint mutex poisoned")
                .retain(|s| s != &self.0);
        }
    }

    struct DeleteDisarmOnDrop(String);

    impl Drop for DeleteDisarmOnDrop {
        fn drop(&mut self) {
            FAIL_DELETE_FOR
                .lock()
                .expect("delete failpoint mutex poisoned")
                .retain(|s| s != &self.0);
        }
    }

    /// Pin 1: create-empty inserts the row AND the `<repo>/<branch>` ref
    /// at `noa_empty`, reusing the registry validation rules, and the
    /// branch defaults to "master" when absent.
    #[tokio::test]
    async fn test_create_empty_inserts_row_and_noa_empty_ref() {
        let (_d, reg) = registry().await;
        let entry = reg
            .create_empty("solo", Some("picker".into()), Some("trunk"))
            .await
            .unwrap();
        assert_eq!(entry.name, "solo");
        assert_eq!(entry.default_branch, "trunk");
        assert_eq!(entry.origin, "manual");
        let row = reg.get("solo").await.unwrap().expect("row exists");
        assert_eq!(row.default_branch, "trunk");
        let id = reg
            .get_ref("solo/trunk")
            .await
            .unwrap()
            .expect("ref exists");
        assert_eq!(id.0, crate::snapshot::EMPTY_SNAPSHOT);
        let e2 = reg.create_empty("defbr", None, None).await.unwrap();
        assert_eq!(e2.default_branch, "master");
        assert_eq!(
            reg.get_ref("defbr/master")
                .await
                .unwrap()
                .expect("ref exists")
                .0,
            crate::snapshot::EMPTY_SNAPSHOT
        );
    }

    /// Pin 3a: create-empty over an existing repo row is a conflict and
    /// changes nothing (create-only, never an upsert).
    #[tokio::test]
    async fn test_create_empty_conflicts_on_existing_row() {
        let (_d, reg) = registry().await;
        reg.register("dup", Some("before".into()), Some("master"), "mirror")
            .await
            .unwrap();
        let before = reg.get("dup").await.unwrap().unwrap();
        let err = reg
            .create_empty("dup", Some("after".into()), Some("trunk"))
            .await
            .unwrap_err();
        assert!(
            matches!(err, CreateEmptyError::ConflictRow),
            "expected Conflict, got {err}"
        );
        let after = reg.get("dup").await.unwrap().unwrap();
        assert_eq!(after.origin, "mirror");
        assert_eq!(after.description, Some("before".into()));
        assert_eq!(after.created_us, before.created_us);
        assert_eq!(after.default_branch, "master");
        assert!(
            reg.get_ref("dup/trunk").await.unwrap().is_none(),
            "no ref was created by the refused attempt"
        );
    }

    /// Pin 3b: create-empty over an existing ref (row absent) is also a
    /// conflict, and the existing ref value is untouched.
    #[tokio::test]
    async fn test_create_empty_conflicts_on_existing_ref() {
        let (_d, reg) = registry().await;
        let ref_store = crate::refs::RedbRefStore::new(Arc::clone(&reg.db)).unwrap();
        let real = crate::snapshot::SnapshotId(
            "noa_deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_string(),
        );
        assert!(ref_store.cas("dup/master", None, &real).await.unwrap());
        let err = reg
            .create_empty("dup", Some("after".into()), Some("master"))
            .await
            .unwrap_err();
        assert!(
            matches!(err, CreateEmptyError::ConflictRef),
            "expected Conflict, got {err}"
        );
        assert_eq!(ref_store.get("dup/master").await.unwrap().unwrap(), real);
        assert!(
            reg.get("dup").await.unwrap().is_none(),
            "the refused attempt did not insert the row"
        );
    }

    /// Pin 3c: two concurrent create-empty calls for the same name produce
    /// exactly one success and one conflict, and the winner metadata/ref
    /// are the single written pair.
    #[tokio::test]
    async fn test_create_empty_concurrent_exactly_one_success() {
        let (_d, reg) = registry().await;
        let (a, b) = tokio::join!(
            reg.create_empty("race", Some("a".into()), None),
            reg.create_empty("race", Some("b".into()), None),
        );
        // The join poll order does not pin which blocking task takes the
        // redb writer lock first, so accept either loser.
        let (winner, err) = match (a, b) {
            (Ok(w), Err(e)) => (w, e),
            (Err(e), Ok(w)) => (w, e),
            (Ok(_), Ok(_)) => panic!("both create-empty calls succeeded"),
            (Err(e1), Err(e2)) => panic!("both create-empty calls failed: {e1} / {e2}"),
        };
        assert!(
            matches!(
                err,
                CreateEmptyError::ConflictRow | CreateEmptyError::ConflictRef
            ),
            "expected Conflict, got {err}"
        );
        let row = reg.get("race").await.unwrap().unwrap();
        assert_eq!(row.description, winner.description);
        assert_eq!(row.created_us, winner.created_us);
        assert_eq!(
            reg.get_ref("race/master").await.unwrap().unwrap().0,
            crate::snapshot::EMPTY_SNAPSHOT
        );
    }

    /// Pin 4: the legacy registration path never creates a ref — the
    /// upsert semantics stay byte-compatible when `initialize_empty` is
    /// absent.
    #[tokio::test]
    async fn test_register_does_not_create_refs() {
        let (_d, reg) = registry().await;
        reg.register("plain", None, Some("master"), "manual")
            .await
            .unwrap();
        let ref_store = crate::refs::RedbRefStore::new(Arc::clone(&reg.db)).unwrap();
        assert!(
            ref_store.list().await.unwrap().is_empty(),
            "a plain registration must not create any ref"
        );
    }

    /// Pin 5: a forced commit failure leaves NEITHER the repo row NOR the
    /// ref (the row+ref transaction is all-or-nothing). Uses the per-test
    /// `#[cfg(test)]` failpoint keyed by repo name, disarmed on drop.
    #[tokio::test]
    async fn test_create_empty_commit_failure_leaves_no_row() {
        let (_d, reg) = registry().await;
        FAIL_CREATE_EMPTY_FOR
            .lock()
            .expect("failpoint mutex poisoned")
            .push("ghost-pin5".to_string());
        let _disarm = DisarmOnDrop("ghost-pin5".to_string());
        let err = reg
            .create_empty("ghost-pin5", None, None)
            .await
            .unwrap_err();
        assert!(
            matches!(err, CreateEmptyError::Storage(_)),
            "expected Storage, got {err}"
        );
        assert!(
            reg.get("ghost-pin5").await.unwrap().is_none(),
            "no repo row may survive a failed commit"
        );
        assert!(
            reg.get_ref("ghost-pin5/master").await.unwrap().is_none(),
            "no ref may survive a failed commit"
        );
    }

    /// Companion pin for the failpoint itself: after disarm the same call
    /// succeeds, proving pin 5 redness comes from the failpoint, not from
    /// a vacuously broken fixture.
    #[tokio::test]
    async fn test_create_empty_after_disarm_succeeds() {
        let (_d, reg) = registry().await;
        FAIL_CREATE_EMPTY_FOR
            .lock()
            .expect("failpoint mutex poisoned")
            .push("ghost-disarm".to_string());
        drop(DisarmOnDrop("ghost-disarm".to_string()));
        let entry = reg.create_empty("ghost", None, None).await.unwrap();
        assert_eq!(entry.name, "ghost");
        assert!(reg.get("ghost").await.unwrap().is_some());
        assert!(reg.get_ref("ghost/master").await.unwrap().is_some());
    }

    /// Pin 6: invalid name or branch leaves neither row nor ref.
    #[tokio::test]
    async fn test_create_empty_rejects_invalid_name_and_branch() {
        let (_d, reg) = registry().await;
        for (name, branch) in [
            ("Bad_Name", "master"),
            ("has space", "master"),
            ("ok-name", ""),
            ("ok-name", "-lead"),
            ("ok-name", "a..b"),
            ("ok-name", "has space"),
            ("ok-name", "a~b"),
            ("ok-name", "a^b"),
            ("ok-name", "a:b"),
            ("ok-name", "trail."),
            ("ok-name", "a//b"),
        ] {
            let err = reg
                .create_empty(name, None, Some(branch))
                .await
                .unwrap_err();
            assert!(
                matches!(err, CreateEmptyError::Invalid(_)),
                "expected Invalid for ({name:?}, {branch:?}), got {err}"
            );
        }
        let ref_store = crate::refs::RedbRefStore::new(Arc::clone(&reg.db)).unwrap();
        assert!(
            ref_store.list().await.unwrap().is_empty(),
            "no ref may be left by a refused create"
        );
        for name in ["Bad_Name", "has space", "ok-name"] {
            assert!(
                reg.get(name).await.unwrap().is_none(),
                "no row may be left for {name:?}"
            );
        }
    }
    /// Pin S1 (adv+seam): a branch whose COMPOSED ref name breaks the
    /// shared ref rules is refused before any storage is touched — a ref
    /// the server would store but the native read path refuses (`~`) or a
    /// later push_refs would 400 is a dead end for the client.
    #[tokio::test]
    async fn test_create_empty_refuses_invalid_composed_ref_names() {
        let (_d, reg) = registry().await;
        for (name, branch) in [
            ("ok-name", "a~b"),
            ("ok-name", "a^b"),
            ("ok-name", "a:b"),
            (".hidden", "master"),
            ("ok-name", "a//b"),
            ("ok-name", "a."),
            ("ok-name", "a..b"),
            ("ok-name", "a/b/"),
        ] {
            let err = reg
                .create_empty(name, None, Some(branch))
                .await
                .unwrap_err();
            assert!(
                matches!(err, CreateEmptyError::Invalid(_)),
                "expected Invalid for ({name:?}, {branch:?}), got {err}"
            );
        }
        // A 121-byte branch composed with the repo prefix (7 + 1 + 121 =
        // 129) exceeds the 128-byte ref limit only as a whole — the branch
        // alone never trips the registry rules.
        let long_branch = "b".repeat(121);
        assert_eq!(long_branch.len(), 121);
        assert_eq!("ok-name".len() + 1 + long_branch.len(), 129);
        let err = reg
            .create_empty("ok-name", None, Some(&long_branch))
            .await
            .unwrap_err();
        assert!(
            matches!(err, CreateEmptyError::Invalid(_)),
            "7 + 1 + 121 = 129 exceeds the 128-byte ref cap: got {err}"
        );
        let ref_store = crate::refs::RedbRefStore::new(Arc::clone(&reg.db)).unwrap();
        assert!(
            ref_store.list().await.unwrap().is_empty(),
            "no ref may be left by any refused create"
        );
        assert!(reg.get("ok-name").await.unwrap().is_none());
    }

    /// The mirror of the S1 pin: a long branch that stays within the
    /// composed 128-byte limit is accepted (the 128 rule applies to the
    /// whole ref, not to the branch alone).
    #[tokio::test]
    async fn test_create_empty_accepts_composed_ref_at_the_limit() {
        let (_d, reg) = registry().await;
        // repo(7) + / (1) + branch(120) = 128 exactly.
        let branch = "b".repeat(120);
        let entry = reg
            .create_empty("ok-name", None, Some(&branch))
            .await
            .unwrap();
        assert_eq!(entry.default_branch.len(), 120);
        assert!(reg
            .get_ref(&format!("ok-name/{branch}"))
            .await
            .unwrap()
            .is_some());
    }

    /// Pin S2 (seam): deleting a repo removes its row and ALL refs under
    /// the exact `<name>/` prefix in one transaction; unrelated repos and
    /// prefix-neighbours (`repo` vs `repo-long`) are untouched, and a
    /// recreate via create-empty succeeds afterwards.
    #[tokio::test]
    async fn test_delete_removes_repo_refs_and_allows_recreate() {
        let (_d, reg) = registry().await;
        let ref_store = crate::refs::RedbRefStore::new(Arc::clone(&reg.db)).unwrap();

        reg.create_empty("repo", None, None).await.unwrap();
        // Additional refs under the same repo prefix (not created by
        // create-empty; written directly like push_refs would).
        let extra = crate::snapshot::SnapshotId(
            "noa_deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_string(),
        );
        assert!(ref_store.cas("repo/feature", None, &extra).await.unwrap());
        assert!(ref_store.cas("repo/team/fix", None, &extra).await.unwrap());
        // Prefix neighbour that must NOT be touched.
        reg.create_empty("repo-long", None, None).await.unwrap();
        assert!(ref_store
            .cas("unrelated/master", None, &extra)
            .await
            .unwrap());

        assert!(reg.delete("repo").await.unwrap());

        assert!(reg.get("repo").await.unwrap().is_none());
        let left = ref_store.list().await.unwrap();
        let names: Vec<&str> = left.iter().map(|(n, _)| n.as_str()).collect();
        assert!(
            !names.iter().any(|n| n.starts_with("repo/")),
            "repo refs must be gone, left: {names:?}"
        );
        assert!(
            names.contains(&"repo-long/master") && names.contains(&"unrelated/master"),
            "prefix neighbours survive: {names:?}"
        );
        assert_eq!(
            names.len(),
            2,
            "exactly repo-long/master + unrelated/master"
        );

        // Recreate succeeds: no orphan ref can conflict anymore.
        let again = reg.create_empty("repo", None, None).await.unwrap();
        assert_eq!(again.name, "repo");
        assert_eq!(
            reg.get_ref("repo/master").await.unwrap().unwrap().0,
            crate::snapshot::EMPTY_SNAPSHOT
        );
    }

    /// A failure at the delete commit boundary must leave BOTH the row and
    /// every ref untouched. If the implementation is mutated into two
    /// transactions (row commit first, ref sweep second), this injected
    /// failure exposes the row-only intermediate state and the pin goes RED.
    #[tokio::test]
    async fn test_delete_commit_failure_leaves_row_and_refs() {
        let (_d, reg) = registry().await;
        let ref_store = crate::refs::RedbRefStore::new(Arc::clone(&reg.db)).unwrap();
        reg.create_empty("delete-ghost", None, None).await.unwrap();
        let extra = crate::snapshot::SnapshotId(
            "noa_deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_string(),
        );
        assert!(ref_store
            .cas("delete-ghost/feature", None, &extra)
            .await
            .unwrap());

        FAIL_DELETE_FOR
            .lock()
            .expect("delete failpoint mutex poisoned")
            .push("delete-ghost".to_string());
        let _disarm = DeleteDisarmOnDrop("delete-ghost".to_string());
        let err = reg.delete("delete-ghost").await.unwrap_err();
        assert!(err
            .to_string()
            .contains("injected delete commit failure (test failpoint): removed=true, refs=2"));
        assert!(
            reg.get("delete-ghost").await.unwrap().is_some(),
            "the row must survive a failed delete commit"
        );
        for name in ["delete-ghost/master", "delete-ghost/feature"] {
            assert!(
                ref_store.get(name).await.unwrap().is_some(),
                "{name} must survive the same aborted commit"
            );
        }

        drop(_disarm);
        assert!(reg.delete("delete-ghost").await.unwrap());
        assert!(reg.get("delete-ghost").await.unwrap().is_none());
        assert!(ref_store
            .get("delete-ghost/master")
            .await
            .unwrap()
            .is_none());
        assert!(ref_store
            .get("delete-ghost/feature")
            .await
            .unwrap()
            .is_none());
    }

    /// Arming one repo's delete failpoint must not abort another repo's
    /// delete. A global-failpoint mutation fails at the survivor's unwrap.
    #[tokio::test]
    async fn test_delete_failpoint_arming_is_per_repo_not_global() {
        let (_d, reg) = registry().await;
        reg.create_empty("delete-survivor", None, None)
            .await
            .unwrap();
        reg.create_empty("delete-armed", None, None).await.unwrap();
        FAIL_DELETE_FOR
            .lock()
            .expect("delete failpoint mutex poisoned")
            .push("delete-armed".to_string());
        let _disarm = DeleteDisarmOnDrop("delete-armed".to_string());

        assert!(reg.delete("delete-survivor").await.unwrap());
        let err = reg.delete("delete-armed").await.unwrap_err();
        assert!(err.to_string().contains("removed=true, refs=1"));
        drop(_disarm);
        assert!(reg.delete("delete-armed").await.unwrap());
    }

    /// The replica namespace cannot be registered as a manual repo. A legacy
    /// row is removable, but its delete never sweeps replica (or ambiguous
    /// legacy manual) refs. This is the fail-closed namespace collision pin.
    #[tokio::test]
    async fn test_mirror_namespace_is_reserved_and_legacy_delete_never_sweeps_refs() {
        let (_d, reg) = registry().await;
        assert!(reg.create_empty("mirror", None, None).await.is_err());
        assert!(reg.register("mirror", None, None, "manual").await.is_err());

        let legacy = RepoEntry {
            name: "mirror".to_string(),
            description: None,
            default_branch: "master".to_string(),
            origin: "manual".to_string(),
            created_us: 1,
        };
        let bytes = rmp_serde::to_vec_named(&legacy).unwrap();
        let txn = reg.db.begin_write().unwrap();
        txn.open_table(REPOS)
            .unwrap()
            .insert("mirror", bytes.as_slice())
            .unwrap();
        txn.commit().unwrap();
        let ref_store = crate::refs::RedbRefStore::new(Arc::clone(&reg.db)).unwrap();
        let id = crate::snapshot::SnapshotId("noa_empty".to_string());
        assert!(ref_store.cas("mirror/master", None, &id).await.unwrap());
        assert!(ref_store
            .cas("mirror/job-a/master", None, &id)
            .await
            .unwrap());

        assert!(reg.delete("mirror").await.unwrap());
        assert!(reg.get("mirror").await.unwrap().is_none());
        assert!(ref_store.get("mirror/master").await.unwrap().is_some());
        assert!(ref_store
            .get("mirror/job-a/master")
            .await
            .unwrap()
            .is_some());

        // A mirror job with the same name remains valid: origin=mirror is the
        // namespace owner, not a manual occupant. Job creation therefore does
        // not commit a job and then fail its metadata registration.
        let mirrored = reg.register("mirror", None, None, "mirror").await.unwrap();
        assert_eq!(mirrored.name, "mirror");
    }

    /// Deleting a repo that never existed still answers false; the row was
    /// never there, but the prefix sweep still reaps any orphaned refs the
    /// row-less state may carry (crash-recovery hygiene, same transaction).
    #[tokio::test]
    async fn test_delete_of_missing_repo_reaps_orphan_refs() {
        let (_d, reg) = registry().await;
        let ref_store = crate::refs::RedbRefStore::new(Arc::clone(&reg.db)).unwrap();
        let extra = crate::snapshot::SnapshotId(
            "noa_deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_string(),
        );
        assert!(ref_store.cas("repo/master", None, &extra).await.unwrap());
        assert!(!reg.delete("repo").await.unwrap());
        // No row existed, so nothing was "deleted", but the orphaned ref is
        // reaped anyway — recreate via create-empty then succeeds.
        assert!(ref_store.get("repo/master").await.unwrap().is_none());
        let entry = reg.create_empty("repo", None, None).await.unwrap();
        assert_eq!(entry.name, "repo");
    }
    /// Negative control for the pin-5 failpoint (MUT10): arming the
    /// failpoint for `other-repo` must NOT affect `ghost` — under a global
    /// (non-keyed) failpoint mutation this test fails because ghost would
    /// also be aborted. Per-key arming is what makes the pin-5 redness
    /// attributable to the exact repo under test.
    #[tokio::test]
    async fn test_failpoint_arming_is_per_repo_not_global() {
        let (_d, reg) = registry().await;
        FAIL_CREATE_EMPTY_FOR
            .lock()
            .expect("failpoint mutex poisoned")
            .push("other-repo".to_string());
        let _disarm = DisarmOnDrop("other-repo".to_string());
        // A different repo sails through.
        let entry = reg.create_empty("ghost", None, None).await.unwrap();
        assert_eq!(entry.name, "ghost");
        assert!(reg.get("ghost").await.unwrap().is_some());
        assert!(reg.get_ref("ghost/master").await.unwrap().is_some());
        // The armed repo itself still fails (the arming is real).
        let err = reg
            .create_empty("other-repo", None, None)
            .await
            .unwrap_err();
        assert!(
            matches!(err, CreateEmptyError::Storage(_)),
            "the armed key must still fail: got {err}"
        );
    }

    /// Negative control for the concurrent create: an armed (failing)
    /// other-repo does not disturb a concurrent create of an unarmed repo.
    #[tokio::test]
    async fn test_failpoint_arming_leaves_concurrent_creates_unaffected() {
        let (_d, reg) = registry().await;
        FAIL_CREATE_EMPTY_FOR
            .lock()
            .expect("failpoint mutex poisoned")
            .push("doomed".to_string());
        let _disarm = DisarmOnDrop("doomed".to_string());
        let (r1, r2) = tokio::join!(
            reg.create_empty("survivor", None, None),
            reg.create_empty("doomed", None, None),
        );
        let entry = r1.expect("unarmed repo must succeed");
        assert_eq!(entry.name, "survivor");
        assert!(
            matches!(r2, Err(CreateEmptyError::Storage(_))),
            "the armed repo must fail",
        );
    }
}
