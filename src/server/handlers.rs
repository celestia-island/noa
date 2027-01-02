use base64::Engine;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};

use crate::{
    error::{is_object_not_found, is_workspace_already_exists},
    object::{BlobId, ObjectStore, RedbObjectStore, TreeEntries, TreeId},
    refs::{RedbRefStore, RefStore},
    server::RateLimiter,
    snapshot::{
        content_addressed_snapshot_id_with_ts, RedbSnapshotStore, Snapshot, SnapshotId,
        SnapshotStore,
    },
    workspace::{Workspace, WorkspaceManager},
};

#[derive(Clone)]
pub struct AppState {
    pub db: Arc<redb::Database>,
    /// Filesystem path of the redb file (backup/export copies it; empty =
    /// in-memory/test constructions where backup is unavailable).
    pub db_path: String,
    pub api_token: String,
    pub rate_limiter: RateLimiter,
    /// GitHub App token broker (optional — unconfigured until the App
    /// key lands; routes answer the explicit disconnected shape).
    pub github_broker: Option<crate::server::github_broker::GithubBroker>,
    /// Mirror scheduler configuration (engine reads this for API-triggered
    /// runs; the scheduler loop itself is spawned by `bin/server.rs`).
    pub mirror_config: crate::server::mirror::MirrorConfig,
    /// Repo catalog (W2b) — one instance per server; table creation is
    /// one-time at construction, so /git read-path requests don't issue
    /// write transactions (R2 S1).
    pub repo_registry: crate::server::repo_registry::RepoRegistry,
    /// Per-user token registry (W2c) — see repo_registry for the caching
    /// rationale (ensure_table is a one-time write txn per construction).
    pub user_registry: crate::server::user_registry::UserRegistry,
    /// PR store — cached for the same reason as `repo_registry`:
    /// `PrStore::new` runs an `ensure_table` write transaction, so building
    /// one per request blocks an async worker on redb's writer lock.
    /// KNOWN GAP: the mirror-job routes still build `MirrorJobStore` (and
    /// through it a `RepoRegistry`) per request, and the ref/snapshot/
    /// workspace/object stores do the same — caching every store type is a
    /// follow-up, not a claim this field generalises.
    pub pr_store: crate::server::pr_store::PrStore,
    /// CI-run records store (W1b) — cached for the same reason as
    /// `repo_registry` (construction takes the writer lock once at startup
    /// instead of per request).
    pub run_registry: crate::server::run_registry::RunRegistry,
    /// PR comments and review verdicts (slice 3c) — cached for the same
    /// reason as `pr_store`: construction takes the writer lock once at
    /// startup instead of per request.
    pub review_store: crate::server::review_store::ReviewStore,
    /// Label catalog and per-PR label attachments (slice 4a) — cached for
    /// the same reason as `pr_store`: construction takes the writer lock
    /// once at startup instead of per request.
    pub label_store: crate::server::label_store::LabelStore,
    /// Milestone catalog (slice 4c) — cached for the same reason as
    /// `pr_store`: construction takes the writer lock once at startup
    /// instead of per request.
    pub milestone_store: crate::server::milestone_store::MilestoneStore,
    /// Issue tracker (slice 4e): issues, their comments and label
    /// attachments — cached for the same reason as `pr_store`.
    pub issue_store: crate::server::issue_store::IssueStore,
    /// Activity log (slice 6a): one append-only table every hooked write
    /// appends to, read newest first by `activity.events` — cached for the
    /// same reason as `pr_store`.
    pub event_store: crate::server::event_store::EventStore,
    /// `diff.file`'s line-diff lane: the permit pool that bounds how many
    /// line diffs run at once (see `rpc::DIFF_FILE_SLOTS`). The server
    /// binary owns ONE `AppState`, so one pool per process; tests get one
    /// per fixture, which keeps them from starving each other.
    pub diff_file_slots: Arc<tokio::sync::Semaphore>,
    /// The login door (relay or token), read once from the environment by
    /// the server binary. `None` = a construction that never consulted the
    /// environment (tests, in-memory builds): the door then reports the
    /// token posture and the relay routes answer `not_configured`.
    pub relay: Option<crate::server::auth_relay::RelayDoor>,
    /// One-time WebSocket tickets (L14663): minted by the REST route under
    /// the bearer layer, spent by the RPC auth hook. Always present; purely
    /// in-memory, so a construction that never consulted the environment
    /// still carries a working store.
    pub rpc_tickets: crate::server::rpc_tickets::Shared,
}

impl AppState {
    #[must_use]
    pub fn new(db: Arc<redb::Database>) -> Self {
        AppState {
            db_path: String::new(),
            repo_registry: crate::server::repo_registry::RepoRegistry::new(Arc::clone(&db))
                .expect("repo registry init is startup-critical"),
            user_registry: crate::server::user_registry::UserRegistry::new(Arc::clone(&db))
                .expect("user registry init is startup-critical"),
            pr_store: crate::server::pr_store::PrStore::new(Arc::clone(&db))
                .expect("PR store init is startup-critical"),
            run_registry: crate::server::run_registry::RunRegistry::new(Arc::clone(&db)),
            review_store: crate::server::review_store::ReviewStore::new(Arc::clone(&db))
                .expect("review store init is startup-critical"),
            label_store: crate::server::label_store::LabelStore::new(Arc::clone(&db))
                .expect("label store init is startup-critical"),
            milestone_store: crate::server::milestone_store::MilestoneStore::new(Arc::clone(&db))
                .expect("milestone store init is startup-critical"),
            issue_store: crate::server::issue_store::IssueStore::new(Arc::clone(&db))
                .expect("issue store init is startup-critical"),
            event_store: crate::server::event_store::EventStore::new(Arc::clone(&db))
                .expect("event store init is startup-critical"),
            diff_file_slots: Arc::new(tokio::sync::Semaphore::new(
                crate::server::rpc::DIFF_FILE_SLOTS,
            )),
            db,
            api_token: String::new(),
            rate_limiter: RateLimiter::new(1000, 60),
            github_broker: None,
            mirror_config: crate::server::mirror::MirrorConfig::default(),
            relay: None,
            rpc_tickets: crate::server::rpc_tickets::new_shared(),
        }
    }

    #[must_use]
    pub fn with_relay_door(mut self, door: Option<crate::server::auth_relay::RelayDoor>) -> Self {
        self.relay = door;
        self
    }

    #[must_use]
    pub fn with_github_broker(
        mut self,
        broker: Option<crate::server::github_broker::GithubBroker>,
    ) -> Self {
        self.github_broker = broker;
        self
    }

    #[must_use]
    pub fn with_db_path(mut self, db_path: impl Into<String>) -> Self {
        self.db_path = db_path.into();
        self
    }

    pub fn with_api_token(mut self, token: String) -> Self {
        self.api_token = token;
        self
    }

    #[must_use]
    pub fn with_rate_limit(mut self, max_requests: u32, window_secs: u64) -> Self {
        self.rate_limiter = RateLimiter::new(max_requests, window_secs);
        self
    }

    #[must_use]
    pub fn with_mirror_config(mut self, cfg: crate::server::mirror::MirrorConfig) -> Self {
        self.mirror_config = cfg;
        self
    }

    pub fn object_store(&self) -> anyhow::Result<RedbObjectStore> {
        RedbObjectStore::new(Arc::clone(&self.db))
    }

    pub fn snapshot_store(&self) -> anyhow::Result<RedbSnapshotStore> {
        RedbSnapshotStore::new(Arc::clone(&self.db))
    }

    pub fn ref_store(&self) -> anyhow::Result<RedbRefStore> {
        RedbRefStore::new(Arc::clone(&self.db))
    }

    pub fn workspace_manager(&self) -> anyhow::Result<WorkspaceManager> {
        WorkspaceManager::new(Arc::clone(&self.db))
    }
}

#[derive(Serialize)]
pub struct ApiError {
    pub error: String,
}

#[derive(Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pagination_params.ts"
)]
pub struct PaginationParams {
    #[serde(default = "default_limit")]
    pub limit: usize,
    #[serde(default)]
    pub offset: usize,
}

pub(crate) fn default_limit() -> usize {
    100
}

/// Upper bound for list pagination on the PR routes. NOTE: the snapshot and
/// workspace list handlers still hardcode their own 1000 — migrating them
/// here is a follow-up, not a claim this const already unifies everything.
pub(crate) const MAX_LIMIT: usize = 1000;

pub(crate) fn err_json(msg: impl std::fmt::Display) -> (StatusCode, Json<ApiError>) {
    tracing::error!("internal server error: {}", msg);
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(ApiError {
            error: "internal server error".to_string(),
        }),
    )
}

fn not_found_json(msg: impl ToString) -> (StatusCode, Json<ApiError>) {
    let msg = msg.to_string();
    tracing::debug!("resource not found: {}", msg);
    (
        StatusCode::NOT_FOUND,
        Json(ApiError {
            error: "resource not found".to_string(),
        }),
    )
}

fn validate_object_hash_id(id: &str) -> Result<(), (StatusCode, Json<ApiError>)> {
    if id.len() != 64 {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ApiError {
                error: "invalid hash id: must be exactly 64 hex characters".to_string(),
            }),
        ));
    }
    if !id.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ApiError {
                error: "invalid hash id format".to_string(),
            }),
        ));
    }
    if id != id.to_ascii_lowercase() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ApiError {
                error: "invalid hash id: must be lowercase".to_string(),
            }),
        ));
    }
    Ok(())
}

// The single ref-name validator lives in server::ref_rules; both write
// paths (push_refs here and repo create-empty) call it, so a ref one path
// accepts can never be refused by the other.
fn validate_ref_name(name: &str) -> Result<(), (StatusCode, Json<ApiError>)> {
    crate::server::ref_rules::validate_ref_name(name)
        .map_err(|reason| (StatusCode::BAD_REQUEST, Json(ApiError { error: reason })))
}

pub async fn list_refs(
    State(state): State<AppState>,
) -> Result<Json<Vec<serde_json::Value>>, (StatusCode, Json<ApiError>)> {
    let ref_store = state.ref_store().map_err(err_json)?;
    let refs = ref_store.list().await.map_err(err_json)?;
    let result: Vec<serde_json::Value> = refs
        .into_iter()
        .map(|(n, id)| serde_json::json!({"name": n, "id": id.0}))
        .collect();
    Ok(Json(result))
}

#[derive(Deserialize)]
pub struct PushRefsRequest {
    pub name: String,
    pub id: String,
    #[serde(default)]
    pub expected_id: Option<String>,
}

pub async fn push_refs(
    State(state): State<AppState>,
    Json(body): Json<PushRefsRequest>,
) -> Result<StatusCode, (StatusCode, Json<ApiError>)> {
    validate_ref_name(&body.name)?;
    let ref_store = state.ref_store().map_err(err_json)?;
    let id = SnapshotId(body.id);
    if !id.is_empty() {
        let snap_store = state.snapshot_store().map_err(err_json)?;
        if snap_store.get(&id).await.is_err() {
            return Err(not_found_json("snapshot not found"));
        }
    }
    let old = body.expected_id.as_ref().map(|s| SnapshotId(s.clone()));
    let ok = ref_store
        .cas(&body.name, old.as_ref(), &id)
        .await
        .map_err(err_json)?;
    if ok {
        Ok(StatusCode::CREATED)
    } else {
        Err((
            StatusCode::CONFLICT,
            Json(ApiError {
                error: "CAS conflict: ref value has changed".to_string(),
            }),
        ))
    }
}

#[derive(Deserialize)]
pub struct UploadBlobsRequest {
    pub blobs: Vec<BlobUpload>,
}

#[derive(Deserialize)]
pub struct BlobUpload {
    pub content: String,
}

#[derive(Serialize)]
pub struct UploadResult {
    pub ids: Vec<String>,
}

pub async fn upload_blobs(
    State(state): State<AppState>,
    Json(body): Json<UploadBlobsRequest>,
) -> Result<Json<UploadResult>, (StatusCode, Json<ApiError>)> {
    if body.blobs.len() > 1000 {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ApiError {
                error: "too many blobs in single request (max 1000)".to_string(),
            }),
        ));
    }
    let store = state.object_store().map_err(err_json)?;
    let mut ids = Vec::new();
    for blob in &body.blobs {
        let content = base64::engine::general_purpose::STANDARD
            .decode(&blob.content)
            .map_err(err_json)?;
        let id = store.put_blob_owned(content).await.map_err(err_json)?;
        ids.push(id.0);
    }
    Ok(Json(UploadResult { ids }))
}

pub async fn get_blob(
    State(state): State<AppState>,
    Path(hash): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<ApiError>)> {
    validate_object_hash_id(&hash)?;
    let store = state.object_store().map_err(err_json)?;
    match store.get_blob(&BlobId(hash)).await {
        Ok(data) => {
            let encoded = base64::engine::general_purpose::STANDARD.encode(&data);
            Ok(Json(serde_json::json!({ "content": encoded })))
        }
        Err(e) if is_object_not_found(&e) => Err(not_found_json("blob not found")),
        Err(e) => Err(err_json(e)),
    }
}

#[derive(Deserialize)]
pub struct UploadTreesRequest {
    pub trees: Vec<TreeUpload>,
}

#[derive(Deserialize)]
pub struct TreeUpload {
    pub entries: serde_json::Value,
}

pub async fn upload_trees(
    State(state): State<AppState>,
    Json(body): Json<UploadTreesRequest>,
) -> Result<Json<UploadResult>, (StatusCode, Json<ApiError>)> {
    if body.trees.len() > 1000 {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ApiError {
                error: "too many trees in single request (max 1000)".to_string(),
            }),
        ));
    }
    let store = state.object_store().map_err(err_json)?;
    let mut ids = Vec::new();
    for tree in &body.trees {
        let entries: TreeEntries =
            serde_json::from_value(tree.entries.clone()).map_err(err_json)?;
        let id = store.put_tree(&entries).await.map_err(err_json)?;
        ids.push(id.0);
    }
    Ok(Json(UploadResult { ids }))
}

pub async fn get_tree(
    State(state): State<AppState>,
    Path(hash): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<ApiError>)> {
    validate_object_hash_id(&hash)?;
    let store = state.object_store().map_err(err_json)?;
    match store.get_tree(&TreeId(hash)).await {
        Ok(entries) => match serde_json::to_value(&entries) {
            Ok(v) => Ok(Json(v)),
            Err(e) => Err(err_json(format!("TreeEntries serialization failed: {e}"))),
        },
        Err(e) if is_object_not_found(&e) => Err(not_found_json("tree not found")),
        Err(e) => Err(err_json(e)),
    }
}

pub async fn list_snapshots(
    State(state): State<AppState>,
    Query(page): Query<PaginationParams>,
) -> Result<Json<Vec<Snapshot>>, (StatusCode, Json<ApiError>)> {
    if page.limit == 0 || page.limit > 1000 {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ApiError {
                error: "limit must be between 1 and 1000".to_string(),
            }),
        ));
    }
    let store = state.snapshot_store().map_err(err_json)?;
    let mut snapshots = store.list_all().await.map_err(err_json)?;
    snapshots.sort_by_key(|b| std::cmp::Reverse(b.timestamp));
    let total = snapshots.len();
    let start = page.offset.min(total);
    let end = (start + page.limit).min(total);
    let page_data: Vec<Snapshot> = snapshots
        .into_iter()
        .skip(start)
        .take(end - start)
        .collect();
    Ok(Json(page_data))
}

#[derive(Deserialize)]
pub struct CreateSnapshotRequest {
    pub snapshot: Snapshot,
}

pub async fn create_snapshot(
    State(state): State<AppState>,
    Json(body): Json<CreateSnapshotRequest>,
) -> Result<StatusCode, (StatusCode, Json<ApiError>)> {
    let expected_id = content_addressed_snapshot_id_with_ts(
        &body.snapshot.tree_hash,
        &body.snapshot.parents,
        &body.snapshot.workspace,
        &body.snapshot.author,
        &body.snapshot.message,
        body.snapshot.timestamp,
    );
    if body.snapshot.id != expected_id {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ApiError {
                error: format!(
                    "snapshot id mismatch: expected {expected_id}, got {}",
                    body.snapshot.id
                ),
            }),
        ));
    }
    let store = state.snapshot_store().map_err(err_json)?;
    for parent in &body.snapshot.parents {
        if store.get(parent).await.is_err() {
            return Err(not_found_json(format!(
                "parent snapshot not found: {parent}"
            )));
        }
    }
    store.store(&body.snapshot).await.map_err(err_json)?;
    Ok(StatusCode::CREATED)
}

pub async fn list_workspaces(
    State(state): State<AppState>,
    Query(page): Query<PaginationParams>,
) -> Result<Json<Vec<Workspace>>, (StatusCode, Json<ApiError>)> {
    if page.limit == 0 || page.limit > 1000 {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ApiError {
                error: "limit must be between 1 and 1000".to_string(),
            }),
        ));
    }
    let mgr = state.workspace_manager().map_err(err_json)?;
    let mut workspaces = mgr.list().await.map_err(err_json)?;
    workspaces.sort_by_key(|b| std::cmp::Reverse(b.updated_at));
    let start = page.offset.min(workspaces.len());
    let end = (start + page.limit).min(workspaces.len());
    let page_data: Vec<Workspace> = workspaces
        .into_iter()
        .skip(start)
        .take(end - start)
        .collect();
    Ok(Json(page_data))
}

#[derive(Deserialize)]
pub struct CreateWorkspaceRequest {
    pub workspace: Workspace,
}

pub async fn create_workspace(
    State(state): State<AppState>,
    Json(body): Json<CreateWorkspaceRequest>,
) -> Result<StatusCode, (StatusCode, Json<ApiError>)> {
    let mgr = state.workspace_manager().map_err(err_json)?;
    match mgr.create(&body.workspace).await {
        Ok(()) => Ok(StatusCode::CREATED),
        Err(e) if is_workspace_already_exists(&e) => Err((
            StatusCode::CONFLICT,
            Json(ApiError {
                error: "workspace already exists".to_string(),
            }),
        )),
        Err(e) => Err(err_json(e)),
    }
}
