//! HTTP handlers for the self-hosted PR API (P6#B2).

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};

use crate::{
    error::{is_snapshot_not_found, Result},
    forge::PrMetadata,
    merge::{extract_conflicts, merge_trees_recursive, ConflictResolution},
    object::{ObjectStore, TreeId},
    server::{
        policy::PushPolicy,
        pr_store::{PrRecord, PrStore},
        review_store::ReviewGate,
    },
    snapshot::{
        content_addressed_snapshot_id_with_ts, find_merge_base, RedbSnapshotStore, Snapshot,
        SnapshotId, SnapshotStore,
    },
};

use super::handlers::AppState;

#[derive(serde::Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/create_pr_body.ts")]
pub struct CreatePrBody {
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub base: String,
    pub head: String,
    pub author: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub repo: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub metadata: Option<PrMetadata>,
}

#[derive(serde::Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/merge_pr_body.ts")]
pub struct MergePrBody {
    #[serde(default)]
    pub squash: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct ConflictResponse {
    pub error: String,
    pub conflicts: Vec<String>,
}

type ApiResult<T> = Result<Json<T>, (StatusCode, Json<serde_json::Value>)>;

/// The policy governing a merge: the repo-carried `.noa/policy.toml` read
/// from the HEAD snapshot's tree, answered together with that snapshot.
///
/// ONE source for the verify-claim gate, the review gate (both in
/// [`merge_pr`]) and the console's `prs.review.summary`, so the approval
/// count the console explains is the count the gate enforces.
pub async fn load_head_policy(
    state: &AppState,
    head: &SnapshotId,
) -> anyhow::Result<(Snapshot, PushPolicy)> {
    let snap_store: RedbSnapshotStore = state.snapshot_store()?;
    let obj_store = state.object_store()?;
    let head_snap = snap_store.get(head).await?;
    let policy =
        crate::server::policy::load_policy_from_noa_tree(&obj_store, &head_snap.tree_hash).await;
    Ok((head_snap, policy))
}

fn err_json(msg: impl std::fmt::Display) -> (StatusCode, Json<serde_json::Value>) {
    tracing::error!("internal server error: {}", msg);
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({ "error": "internal server error" })),
    )
}

fn bad_request(msg: impl ToString) -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": msg.to_string() })),
    )
}

fn not_found(msg: impl ToString) -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "error": msg.to_string() })),
    )
}

fn pr_store(state: &AppState) -> &PrStore {
    &state.pr_store
}

pub async fn create_pr(
    State(state): State<AppState>,
    Json(body): Json<CreatePrBody>,
) -> Result<(StatusCode, Json<PrRecord>), (StatusCode, Json<serde_json::Value>)> {
    if body.title.trim().is_empty() {
        return Err(bad_request("title must not be empty"));
    }
    if body.base.trim().is_empty() || body.head.trim().is_empty() {
        return Err(bad_request("base and head workspace names are required"));
    }

    let mgr = state.workspace_manager().map_err(err_json)?;
    let base_ws = mgr
        .get(&body.base)
        .await
        .map_err(err_json)?
        .ok_or_else(|| not_found(format!("base workspace not found: {}", body.base)))?;
    mgr.get(&body.head)
        .await
        .map_err(err_json)?
        .ok_or_else(|| not_found(format!("head workspace not found: {}", body.head)))?;

    let store = pr_store(&state);
    let record = store
        .create(PrRecord {
            number: 0,
            repo: body.repo.clone().unwrap_or_else(|| "default".to_string()),
            title: body.title,
            body: body.body,
            state: "open".to_string(),
            base: body.base,
            head: body.head,
            base_snapshot: base_ws.head.0.clone(),
            author: body.author,
            created_at: jiff::Timestamp::now().as_second(),
            merge_snapshot: None,
            metadata: body.metadata,
        })
        .await
        .map_err(err_json)?;
    Ok((StatusCode::CREATED, Json(record)))
}

/// List filters + pagination for the PR list routes.
///
/// Pagination fields are INLINED rather than `#[serde(flatten)]`-ing
/// `PaginationParams`: `serde_urlencoded` (axum's `Query`) buffers unknown
/// values as strings, so a flattened NON-STRING scalar (`usize` here) fails
/// to deserialize — every `?limit=`/`?offset=` request was answered with 400
/// instead of being honoured (found while pinning the repo-scoped route; the
/// flat route had the same latent bug). String-only flattened fields would
/// have survived; the conclusion holds either way — inline the fields.
#[derive(serde::Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/list_prs_params.ts"
)]
pub struct ListPrsParams {
    #[serde(default = "super::handlers::default_limit")]
    pub limit: usize,
    #[serde(default)]
    pub offset: usize,
    #[ts(optional = nullable)]
    pub repo: Option<String>,
    #[ts(optional = nullable)]
    pub base: Option<String>,
    #[ts(optional = nullable)]
    pub state: Option<String>,
}

/// Repo-scoped PR listing (W2b): `/api/v1/repos/{name}/prs`.
///
/// Shape: a **bare `PrRecord[]`**, matching the PR resource family
/// (`GET /api/v1/prs`), NOT the wrapped catalog shape
/// (`GET /api/v1/repos` → `{"repos": …}`). Rationale: the payload is a list
/// of PRs regardless of which path reached it; one PR list, one shape.
///
/// Identity: the path segment pins `repo`. A *contradicting* `repo` query
/// parameter is rejected (400) rather than silently ignored — a filter that
/// answers 200 with another repo's rows is a lie. An equal value is
/// accepted (it agrees with the path).
///
/// 404 when the name isn't in the repo catalog. Note the deliberate
/// asymmetry: `POST /api/v1/prs` accepts any `repo` string (the catalog is
/// a discovery view, not a write gate), so PRs of an unregistered repo stay
/// reachable through `GET /api/v1/prs?repo=…` and `GET /api/v1/prs/{n}`
/// even though this view 404s. That is why the catalog must be treated as
/// the canonical registry rather than as an authorization boundary.
const PR_STATES: [&str; 3] = ["open", "closed", "merged"];

fn validate_state(
    state: Option<&str>,
) -> Result<(), (axum::http::StatusCode, Json<serde_json::Value>)> {
    if let Some(v) = state {
        if !PR_STATES.contains(&v) {
            return Err(bad_request(format!(
                "state must be one of {} (got {v:?})",
                PR_STATES.join("|")
            )));
        }
    }
    Ok(())
}

pub async fn list_repo_prs(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(params): Query<ListPrsParams>,
) -> ApiResult<Vec<PrRecord>> {
    if params.limit == 0 || params.limit > super::handlers::MAX_LIMIT {
        return Err(bad_request(format!(
            "limit must be between 1 and {}",
            super::handlers::MAX_LIMIT
        )));
    }
    validate_state(params.state.as_deref())?;
    // The path owns the repo: a contradicting query filter is a client bug.
    if let Some(query_repo) = params.repo.as_deref() {
        if query_repo != name {
            return Err(bad_request(
                "the repo is determined by the path; drop the ?repo= filter",
            ));
        }
    }
    // 404 when the repo isn't in the catalog (consistent with GET repos/{name}).
    match state.repo_registry.get(&name).await.map_err(err_json)? {
        Some(_) => {}
        None => return Err(not_found(format!("repo '{name}' not found"))),
    }
    let store = pr_store(&state);
    let mut records = store
        .list(Some(&name), params.base.as_deref(), params.state.as_deref())
        .await
        .map_err(err_json)?;
    let start = params.offset.min(records.len());
    let end = (start + params.limit).min(records.len());
    records = records.into_iter().skip(start).take(end - start).collect();
    Ok(Json(records))
}

pub async fn list_prs(
    State(state): State<AppState>,
    Query(params): Query<ListPrsParams>,
) -> ApiResult<Vec<PrRecord>> {
    if params.limit == 0 || params.limit > super::handlers::MAX_LIMIT {
        return Err(bad_request(format!(
            "limit must be between 1 and {}",
            super::handlers::MAX_LIMIT
        )));
    }
    validate_state(params.state.as_deref())?;
    let store = pr_store(&state);
    let mut records = store
        .list(
            params.repo.as_deref(),
            params.base.as_deref(),
            params.state.as_deref(),
        )
        .await
        .map_err(err_json)?;
    let start = params.offset.min(records.len());
    let end = (start + params.limit).min(records.len());
    records = records.into_iter().skip(start).take(end - start).collect();
    Ok(Json(records))
}

pub async fn get_pr(State(state): State<AppState>, Path(number): Path<u64>) -> ApiResult<PrRecord> {
    let store = pr_store(&state);
    match store.get(number).await.map_err(err_json)? {
        Some(record) => Ok(Json(record)),
        None => Err(not_found(format!("PR not found: #{number}"))),
    }
}

/// Close (revoke) a PR without merging: `open` → `closed`.
///
/// The DevOps plane treats an open PR as a pending approval ticket; close
/// is the withdrawal lane — the proposer (or an operator) retires the
/// proposal instead of landing it. A merged record is immutable history
/// (its `merge_snapshot` stays pinned) and refuses the close; re-closing
/// an already-closed ticket is IDEMPOTENT — it answers the unchanged
/// closed record with 200, because a revoke that already stands is the
/// desired state, not a client error (panel retries and reconcile loops
/// re-issue revocations; they must converge, not 400).
pub async fn close_pr(
    State(state): State<AppState>,
    Path(number): Path<u64>,
) -> ApiResult<PrRecord> {
    let store = pr_store(&state);
    let record = store
        .get(number)
        .await
        .map_err(err_json)?
        .ok_or_else(|| not_found(format!("PR not found: #{number}")))?;

    if record.state == "merged" {
        return Err(bad_request(format!(
            "PR #{number} is merged — merged history is immutable and cannot be closed",
        )));
    }
    if record.state == "closed" {
        // Idempotent revoke: the desired state already stands.
        return Ok(Json(record));
    }

    let mut updated = record;
    updated.state = "closed".to_string();
    store.put(&updated).await.map_err(err_json)?;

    Ok(Json(updated))
}

pub async fn merge_pr(
    State(state): State<AppState>,
    Path(number): Path<u64>,
    Json(body): Json<MergePrBody>,
) -> ApiResult<PrRecord> {
    let store = pr_store(&state);
    let record = store
        .get(number)
        .await
        .map_err(err_json)?
        .ok_or_else(|| not_found(format!("PR not found: #{number}")))?;

    if record.state != "open" {
        return Err(bad_request(format!(
            "PR #{number} is not open (state: {})",
            record.state
        )));
    }

    let mgr = state.workspace_manager().map_err(err_json)?;
    let base_ws = mgr
        .get(&record.base)
        .await
        .map_err(err_json)?
        .ok_or_else(|| not_found(format!("base workspace not found: {}", record.base)))?;

    let head_ws = mgr
        .get(&record.head)
        .await
        .map_err(err_json)?
        .ok_or_else(|| not_found(format!("head workspace not found: {}", record.head)))?;

    let snap_store: RedbSnapshotStore = state.snapshot_store().map_err(err_json)?;
    let object_store = state.object_store().map_err(err_json)?;

    // The merge base is the DAG common ancestor of the two current heads, not
    // the snapshot pinned when the PR was created (stale once either head
    // advances). Fall back to the pinned snapshot only when the heads share
    // no DAG ancestor, preserving the previous behavior for such histories.
    // Slice 7 — the merge-time verify gate (the strong form of "declare
    // on merge"): when the repo-carried policy demands it, a verification
    // claim (a kind="verify" run on the PR head's tree identity) must
    // exist server-side before the merge proceeds. Slice 3c adds the review
    // gate beside it. Both read ONE policy: the repo-carried
    // `.noa/policy.toml` resolved from the HEAD snapshot's tree, the same
    // source `prs.review.summary` reads, so the gate the console states is
    // the gate the merge enforces.
    let (head_snap, policy) = load_head_policy(&state, &head_ws.head)
        .await
        .map_err(err_json)?;
    if let Some(rules) = policy.merge.as_ref() {
        if rules.require_verify_claim {
            let runs = state
                .run_registry
                .list(&record.repo, 1000, 0)
                .await
                .map_err(err_json)?;
            let claimed = runs
                .iter()
                .any(|r| r.kind == "verify" && r.head_sha == head_snap.tree_hash);
            if !claimed {
                return Err((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(serde_json::json!({
                        "error": format!(
                            "merge blocked: no verification claim for PR #{} (a kind=verify run on head {} is required by .noa/policy.toml)",
                            number, head_snap.tree_hash
                        )
                    })),
                ));
            }
        }
        // Slice 3c — the review gate: `required_approvals` OTHER identities
        // must carry `approved` as their LATEST verdict, and no latest
        // `changes_requested` may stand, however many approvals do. The PR
        // author's own verdicts never count either way. `0` — the default —
        // is no gate, so a policy file that predates the key parses and
        // behaves unchanged.
        if rules.required_approvals > 0 {
            let reviews = state
                .review_store
                .list_reviews(number)
                .await
                .map_err(err_json)?;
            let gate = ReviewGate::evaluate(&reviews, &record.author, rules.required_approvals);
            if !gate.can_merge() {
                return Err((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(serde_json::json!({
                        "error": format!(
                            "merge blocked: {} of {} approvals ({} change requests)",
                            gate.counts.approvals, rules.required_approvals, gate.counts.changes_requested
                        )
                    })),
                ));
            }
        }
    }

    let merge_base_id = find_merge_base(&snap_store, &base_ws.head, &head_ws.head)
        .await
        .map_err(err_json)?;
    let base_snap = match merge_base_id {
        Some(id) => snap_store.get(&id).await.map_err(err_json)?,
        None => match snap_store
            .get(&SnapshotId(record.base_snapshot.clone()))
            .await
        {
            Ok(s) => s,
            Err(e) if is_snapshot_not_found(&e) => {
                return Err(not_found(format!(
                    "base snapshot not found: {}",
                    record.base_snapshot
                )))
            }
            Err(e) => return Err(err_json(e)),
        },
    };
    let ours_snap = match snap_store.get(&base_ws.head).await {
        Ok(s) => s,
        Err(e) if is_snapshot_not_found(&e) => {
            return Err(not_found(format!(
                "base head snapshot not found: {}",
                base_ws.head
            )))
        }
        Err(e) => return Err(err_json(e)),
    };
    let theirs_snap = match snap_store.get(&head_ws.head).await {
        Ok(s) => s,
        Err(e) if is_snapshot_not_found(&e) => {
            return Err(not_found(format!(
                "head snapshot not found: {}",
                head_ws.head
            )))
        }
        Err(e) => return Err(err_json(e)),
    };

    let base_tree = object_store
        .get_tree(&TreeId(base_snap.tree_hash.clone()))
        .await
        .map_err(err_json)?;
    let ours_tree = object_store
        .get_tree(&TreeId(ours_snap.tree_hash.clone()))
        .await
        .map_err(err_json)?;
    let theirs_tree = object_store
        .get_tree(&TreeId(theirs_snap.tree_hash.clone()))
        .await
        .map_err(err_json)?;

    let merged = merge_trees_recursive(
        base_tree,
        ours_tree,
        theirs_tree,
        object_store.clone(),
        &ConflictResolution::Ours,
    )
    .await
    .map_err(err_json)?;

    if merged.has_conflicts() {
        let conflicts: Vec<String> = extract_conflicts(&merged.output)
            .into_iter()
            .map(|c| c.path)
            .collect();
        return Err((
            StatusCode::CONFLICT,
            Json(
                serde_json::to_value(ConflictResponse {
                    error: format!("merge conflict in PR #{number}"),
                    conflicts,
                })
                .unwrap(),
            ),
        ));
    }

    let entries = merged.into_tree_entries(&ConflictResolution::Ours);
    let merged_tree_id = object_store.put_tree(&entries).await.map_err(err_json)?;

    let parents = if body.squash {
        vec![base_ws.head.clone()]
    } else {
        vec![base_ws.head.clone(), head_ws.head.clone()]
    };
    let timestamp = crate::now_micros();
    let message = format!("Merge PR #{number}: {}", record.title);
    let id = content_addressed_snapshot_id_with_ts(
        &merged_tree_id.0,
        &parents,
        &base_ws.name,
        &record.author,
        &message,
        timestamp,
    );
    let merged_snapshot = Snapshot {
        id: id.clone(),
        tree_hash: merged_tree_id.0,
        parents,
        workspace: base_ws.name.clone(),
        author: record.author.clone(),
        timestamp,
        message,
    };
    snap_store.store(&merged_snapshot).await.map_err(err_json)?;

    let mut updated_ws = base_ws.clone();
    updated_ws.head = merged_snapshot.id.clone();
    updated_ws.updated_at = timestamp;
    mgr.put(&updated_ws).await.map_err(err_json)?;

    let mut updated = record;
    updated.state = "merged".to_string();
    updated.merge_snapshot = Some(id.0);
    store.put(&updated).await.map_err(err_json)?;

    Ok(Json(updated))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use axum::{
        body::Body,
        http::{Method, Request},
        Router,
    };
    use tower::ServiceExt;

    use crate::server::{router, AppState};
    use crate::snapshot::content_addressed_snapshot_id_with_ts;

    const TOKEN: &str = "test-token-pr";

    async fn make_app() -> (tempfile::TempDir, Arc<redb::Database>, Router) {
        let _ = tracing_subscriber::fmt().try_init();
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("pr-test.redb"))
                .unwrap(),
        );
        let state = AppState::new(Arc::clone(&db)).with_api_token(TOKEN.to_string());
        let app = router(state);
        (tmp, db, app)
    }

    fn request(method: Method, uri: &str, body: Option<String>) -> Request<Body> {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("Authorization", format!("Bearer {TOKEN}"));
        if let Some(b) = body {
            builder = builder.header("content-type", "application/json");
            builder.body(Body::from(b)).unwrap()
        } else {
            builder.body(Body::empty()).unwrap()
        }
    }

    fn tree_entries(path: &str, id: &str) -> serde_json::Value {
        serde_json::json!([{"name": path, "id": id, "kind": "Blob"}])
    }

    async fn upload_tree(app: &Router, entries: serde_json::Value) -> String {
        let body = format!(r#"{{"trees": [{{"entries": {}}}]}}"#, entries);
        let resp = app
            .clone()
            .oneshot(request(Method::POST, "/api/v1/trees", Some(body)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        json["ids"][0].as_str().unwrap().to_string()
    }

    /// Stores a snapshot + creates a workspace at it, both via the HTTP API.
    async fn seed_workspace(
        app: &Router,
        name: &str,
        tree_hash: &str,
        author: &str,
        msg: &str,
        timestamp: u64,
    ) -> String {
        let snap_id =
            content_addressed_snapshot_id_with_ts(tree_hash, &[], name, author, msg, timestamp);
        let snap_body = format!(
            r#"{{"snapshot": {{"id": "{}", "tree_hash": "{}", "parents": [], "workspace": "{}", "author": "{}", "timestamp": {}, "message": "{}"}}}}"#,
            snap_id, tree_hash, name, author, timestamp, msg
        );
        let resp = app
            .clone()
            .oneshot(request(Method::POST, "/api/v1/snapshots", Some(snap_body)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);

        let ws_body = format!(
            r#"{{"workspace": {{"name": "{}", "head": "{}", "base": "{}", "agent_id": null, "last_seq": 0, "created_at": {}, "updated_at": {}}}}}"#,
            name, snap_id, snap_id, timestamp, timestamp
        );
        let resp = app
            .clone()
            .oneshot(request(Method::POST, "/api/v1/workspaces", Some(ws_body)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        snap_id.0
    }

    async fn advance_workspace_head(
        db: &Arc<redb::Database>,
        name: &str,
        tree_hash: &str,
        parents: Vec<&str>,
        msg: &str,
        timestamp: u64,
    ) {
        let snap_store = AppState::new(Arc::clone(db)).snapshot_store().unwrap();
        let snap_id = content_addressed_snapshot_id_with_ts(
            tree_hash,
            &parents
                .iter()
                .map(|p| crate::snapshot::SnapshotId(p.to_string()))
                .collect::<Vec<_>>(),
            name,
            "lab",
            msg,
            timestamp,
        );
        snap_store
            .store(&crate::snapshot::Snapshot {
                id: snap_id.clone(),
                tree_hash: tree_hash.to_string(),
                parents: parents
                    .iter()
                    .map(|p| crate::snapshot::SnapshotId(p.to_string()))
                    .collect(),
                workspace: name.to_string(),
                author: "lab".to_string(),
                timestamp,
                message: msg.to_string(),
            })
            .await
            .unwrap();

        let mgr = AppState::new(Arc::clone(db)).workspace_manager().unwrap();
        let mut ws = mgr.get(name).await.unwrap().unwrap();
        ws.head = snap_id.clone();
        ws.updated_at = timestamp;
        mgr.put(&ws).await.unwrap();
    }

    #[tokio::test]
    async fn test_pr_crud_and_merge() {
        let (_tmp, _db, app) = make_app().await;

        let base_tree = upload_tree(&app, tree_entries("a.txt", "111")).await;
        let head_tree = upload_tree(
            &app,
            serde_json::json!([
                {"name": "a.txt", "id": "111", "kind": "Blob"},
                {"name": "b.txt", "id": "222", "kind": "Blob"}
            ]),
        )
        .await;
        seed_workspace(&app, "master", &base_tree, "lab", "base", 1000).await;
        seed_workspace(&app, "feat-x", &head_tree, "lab", "head", 1000).await;

        // create PR
        let create_body = serde_json::json!({
            "title": "✨ Add b.txt.",
            "body": "desc",
            "base": "master",
            "head": "feat-x",
            "author": "lab",
            "metadata": {"model": "deepseek/deepseek-chat", "input_tokens": 5}
        })
        .to_string();
        let resp = app
            .clone()
            .oneshot(request(Method::POST, "/api/v1/prs", Some(create_body)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let created: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(created["number"], 1);
        assert_eq!(created["state"], "open");
        assert_eq!(created["metadata"]["model"], "deepseek/deepseek-chat");

        // list
        let resp = app
            .clone()
            .oneshot(request(Method::GET, "/api/v1/prs?state=open", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let listed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(listed.as_array().unwrap().len(), 1);

        // merge (squash)
        let resp = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/v1/prs/1/merge",
                Some(r#"{"squash": true}"#.to_string()),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let merged: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(merged["state"], "merged");
        let merge_snapshot = merged["merge_snapshot"].as_str().unwrap().to_string();

        // base workspace advanced to the merged snapshot
        let resp = app
            .clone()
            .oneshot(request(Method::GET, "/api/v1/workspaces", None))
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let workspaces: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let master = workspaces
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["name"] == "master")
            .unwrap();
        assert_eq!(master["head"], merge_snapshot);

        // merged tree contains b.txt
        let db_handle = AppState::new(Arc::clone(&_db));
        let snap = db_handle
            .snapshot_store()
            .unwrap()
            .get(&crate::snapshot::SnapshotId(merge_snapshot))
            .await
            .unwrap();
        let tree = db_handle
            .object_store()
            .unwrap()
            .get_tree(&TreeId(snap.tree_hash))
            .await
            .unwrap();
        let names: Vec<&str> = tree.0.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"a.txt"));
        assert!(names.contains(&"b.txt"));

        // re-merge must fail (not open)
        let resp = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/v1/prs/1/merge",
                Some(r#"{"squash": false}"#.to_string()),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn test_merge_conflict_returns_409() {
        let (_tmp, db, app) = make_app().await;

        // common ancestor: a.txt=111; both sides modify it differently after the PR
        let base_tree = upload_tree(&app, tree_entries("a.txt", "111")).await;
        let base_snap = seed_workspace(&app, "master", &base_tree, "lab", "base", 1000).await;
        seed_workspace(&app, "feat-x", &base_tree, "lab", "head-base", 1000).await;

        let create_body = serde_json::json!({
            "title": "✏️ Change a.txt.",
            "body": "",
            "base": "master",
            "head": "feat-x",
            "author": "lab"
        })
        .to_string();
        let resp = app
            .clone()
            .oneshot(request(Method::POST, "/api/v1/prs", Some(create_body)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);

        // advance both workspaces in conflicting directions
        let ours_tree = upload_tree(&app, tree_entries("a.txt", "333")).await;
        let theirs_tree = upload_tree(&app, tree_entries("a.txt", "444")).await;
        advance_workspace_head(&db, "master", &ours_tree, vec![&base_snap], "ours", 2000).await;
        advance_workspace_head(
            &db,
            "feat-x",
            &theirs_tree,
            vec![&base_snap],
            "theirs",
            2000,
        )
        .await;

        let resp = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/v1/prs/1/merge",
                Some(r#"{"squash": true}"#.to_string()),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let conflict: ConflictResponse = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(conflict.conflicts, vec!["a.txt"]);

        // PR stays open
        let resp = app
            .clone()
            .oneshot(request(Method::GET, "/api/v1/prs/1", None))
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(record["state"], "open");
    }

    #[tokio::test]
    async fn test_pr_requires_existing_workspaces() {
        let (_tmp, _db, app) = make_app().await;
        let create_body = serde_json::json!({
            "title": "t",
            "base": "missing",
            "head": "also-missing",
            "author": "lab"
        })
        .to_string();
        let resp = app
            .clone()
            .oneshot(request(Method::POST, "/api/v1/prs", Some(create_body)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    /// Seeds the minimal two-workspace topology and creates one open PR,
    /// returning its number — the fixture every close test starts from.
    async fn seed_open_pr(app: &Router) -> u64 {
        let base_tree = upload_tree(app, tree_entries("a.txt", "111")).await;
        let head_tree = upload_tree(
            app,
            serde_json::json!([
                {"name": "a.txt", "id": "111", "kind": "Blob"},
                {"name": "b.txt", "id": "222", "kind": "Blob"}
            ]),
        )
        .await;
        seed_workspace(app, "master", &base_tree, "lab", "base", 1000).await;
        seed_workspace(app, "feat-x", &head_tree, "lab", "head", 1000).await;

        let create_body = serde_json::json!({
            "title": "✨ Withdraw me.",
            "body": "",
            "base": "master",
            "head": "feat-x",
            "author": "lab"
        })
        .to_string();
        let resp = app
            .clone()
            .oneshot(request(Method::POST, "/api/v1/prs", Some(create_body)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let created: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        created["number"].as_u64().unwrap()
    }

    async fn body_json(resp: axum::response::Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn test_close_pr_open_to_closed_and_visible_in_list() {
        let (_tmp, _db, app) = make_app().await;
        let number = seed_open_pr(&app).await;

        // Positive: close answers the updated record, state now closed…
        let resp = app
            .clone()
            .oneshot(request(Method::POST, "/api/v1/prs/1/close", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let closed = body_json(resp).await;
        assert_eq!(closed["number"], number);
        assert_eq!(closed["state"], "closed");
        // …nothing merged: the merge lane stays untouched.
        assert!(closed["merge_snapshot"].is_null());

        // The store agrees (get), and the state filter finds it.
        let resp = app
            .clone()
            .oneshot(request(Method::GET, "/api/v1/prs/1", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(body_json(resp).await["state"], "closed");

        let resp = app
            .clone()
            .oneshot(request(Method::GET, "/api/v1/prs?state=closed", None))
            .await
            .unwrap();
        let listed = body_json(resp).await;
        assert_eq!(listed.as_array().unwrap().len(), 1);
        assert_eq!(listed[0]["state"], "closed");
    }

    #[tokio::test]
    async fn test_close_pr_negative_shapes() {
        let (_tmp, _db, app) = make_app().await;
        // Unknown ticket: 404, never a silent create.
        let resp = app
            .clone()
            .oneshot(request(Method::POST, "/api/v1/prs/99/close", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);

        let number = seed_open_pr(&app).await;
        // Close is idempotent for closed tickets: a revoke that
        // already stands is the desired state, so a re-close answers
        // 200 with the UNCHANGED record — panel retries and reconcile
        // loops converge instead of surfacing 400s.
        let resp = app
            .clone()
            .oneshot(request(Method::POST, "/api/v1/prs/1/close", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let first_close = body_json(resp).await;
        let resp = app
            .clone()
            .oneshot(request(Method::POST, "/api/v1/prs/1/close", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(body_json(resp).await, first_close);

        // A closed ticket can no longer be merged.
        let resp = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/v1/prs/1/merge",
                Some(r#"{"squash": true}"#.to_string()),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(number, 1);
    }

    #[tokio::test]
    async fn test_close_pr_refuses_unauthenticated_callers() {
        // The bearer-token gate fronts the whole router; the close
        // lane inherits it. A request without credentials — or with
        // the wrong ones — must never reach the handler: 401 for
        // both, and the ticket stays open.
        let (_tmp, _db, app) = make_app().await;
        let number = seed_open_pr(&app).await;

        for header in [None, Some("Bearer wrong-token"), Some("Basic dXNlcjpwYXNz")] {
            let mut builder = Request::builder()
                .method(Method::POST)
                .uri("/api/v1/prs/1/close");
            if let Some(value) = header {
                builder = builder.header("Authorization", value);
            }
            let req = builder.body(Body::empty()).unwrap();
            let resp = app.clone().oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "header={header:?}");
        }

        let resp = app
            .clone()
            .oneshot(request(Method::GET, "/api/v1/prs/1", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(body_json(resp).await["state"], "open");
        assert_eq!(number, 1);
    }

    #[tokio::test]
    async fn test_close_pr_refuses_merged_ticket() {
        let (_tmp, _db, app) = make_app().await;
        let number = seed_open_pr(&app).await;
        let resp = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/v1/prs/1/merge",
                Some(r#"{"squash": true}"#.to_string()),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Merged is immutable history: close must not rewrite it.
        let resp = app
            .clone()
            .oneshot(request(Method::POST, "/api/v1/prs/1/close", None))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let resp = app
            .clone()
            .oneshot(request(Method::GET, "/api/v1/prs/1", None))
            .await
            .unwrap();
        let record = body_json(resp).await;
        assert_eq!(record["state"], "merged");
        assert!(record["merge_snapshot"].is_string());
        assert_eq!(number, 1);
    }

    // ── slice 3c: the review gate ───────────────────────────────────

    use crate::server::review_store::ReviewVerdict;

    /// A policy demanding one approval from someone other than the author.
    const GATE_POLICY: &str = "[merge]\nrequired_approvals = 1\n";

    async fn upload_blob(app: &Router, content: &str) -> String {
        use base64::Engine;
        let body = serde_json::json!({
            "blobs": [{"content": base64::engine::general_purpose::STANDARD.encode(content)}]
        })
        .to_string();
        let resp = app
            .clone()
            .oneshot(request(Method::POST, "/api/v1/blobs", Some(body)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        body_json(resp).await["ids"][0]
            .as_str()
            .unwrap()
            .to_string()
    }

    /// The two-workspace topology with a repo policy committed on the head
    /// side, exactly where the gate reads it from (the HEAD snapshot's
    /// tree), and one open PR authored by `lab`.
    async fn seed_open_pr_with_policy(app: &Router, policy: &str) -> u64 {
        let base_tree = upload_tree(app, tree_entries("a.txt", "111")).await;
        let policy_blob = upload_blob(app, policy).await;
        let head_tree = upload_tree(
            app,
            serde_json::json!([
                {"name": "a.txt", "id": "111", "kind": "Blob"},
                {"name": "b.txt", "id": "222", "kind": "Blob"},
                {"name": ".noa/policy.toml", "id": policy_blob, "kind": "Blob"},
            ]),
        )
        .await;
        seed_workspace(app, "master", &base_tree, "lab", "base", 1000).await;
        seed_workspace(app, "feat-x", &head_tree, "lab", "head", 1000).await;

        let create_body = serde_json::json!({
            "title": "✨ Review me.",
            "body": "",
            "base": "master",
            "head": "feat-x",
            "author": "lab"
        })
        .to_string();
        let resp = app
            .clone()
            .oneshot(request(Method::POST, "/api/v1/prs", Some(create_body)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        body_json(resp).await["number"].as_u64().unwrap()
    }

    /// Record a reviewer verdict straight in the store: which store write
    /// produces a verdict is not what these tests test (the RPC lane has
    /// its own), and going through it would only re-test that lane.
    async fn review(db: &Arc<redb::Database>, pr: u64, author: &str, verdict: ReviewVerdict) {
        AppState::new(Arc::clone(db))
            .review_store
            .set_review(pr, author, verdict, 1)
            .await
            .unwrap();
    }

    async fn merge(app: &Router) -> (StatusCode, serde_json::Value) {
        let resp = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/v1/prs/1/merge",
                Some(r#"{"squash": true}"#.to_string()),
            ))
            .await
            .unwrap();
        let status = resp.status();
        (status, body_json(resp).await)
    }

    async fn assert_pr_open(app: &Router) {
        let resp = app
            .clone()
            .oneshot(request(Method::GET, "/api/v1/prs/1", None))
            .await
            .unwrap();
        assert_eq!(body_json(resp).await["state"], "open");
    }

    #[tokio::test]
    async fn test_review_gate_blocks_without_approvals() {
        let (_tmp, _db, app) = make_app().await;
        seed_open_pr_with_policy(&app, GATE_POLICY).await;

        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            body["error"],
            "merge blocked: 0 of 1 approvals (0 change requests)"
        );
        assert_pr_open(&app).await;
    }

    #[tokio::test]
    async fn test_review_gate_passes_with_one_other_approval() {
        let (_tmp, db, app) = make_app().await;
        seed_open_pr_with_policy(&app, GATE_POLICY).await;
        review(&db, 1, "bob", ReviewVerdict::Approved).await;

        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "merged");
        assert!(body["merge_snapshot"].is_string());
    }

    #[tokio::test]
    async fn test_review_gate_ignores_a_self_approval() {
        let (_tmp, db, app) = make_app().await;
        seed_open_pr_with_policy(&app, GATE_POLICY).await;
        // The author approving their own request changes nothing.
        review(&db, 1, "lab", ReviewVerdict::Approved).await;

        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            body["error"],
            "merge blocked: 0 of 1 approvals (0 change requests)",
        );
        assert_pr_open(&app).await;
    }

    #[tokio::test]
    async fn test_review_gate_blocks_on_changes_requested_however_many_approve() {
        let (_tmp, db, app) = make_app().await;
        seed_open_pr_with_policy(&app, GATE_POLICY).await;
        review(&db, 1, "bob", ReviewVerdict::Approved).await;
        review(&db, 1, "carol", ReviewVerdict::Approved).await;
        review(&db, 1, "dave", ReviewVerdict::ChangesRequested).await;

        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            body["error"],
            "merge blocked: 2 of 1 approvals (1 change requests)",
        );

        // The LATEST verdict is the one that counts: dave approves, and the
        // gate that blocked on him opens.
        review(&db, 1, "dave", ReviewVerdict::Approved).await;
        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "merged");
    }

    #[tokio::test]
    async fn test_review_gate_is_off_by_default() {
        let (_tmp, db, app) = make_app().await;
        // A policy file written before the key existed: it parses unchanged
        // and gates nothing, so even a standing change request does not
        // block the merge.
        seed_open_pr_with_policy(&app, "[merge]\nrequire_verify_claim = false\n").await;
        review(&db, 1, "bob", ReviewVerdict::ChangesRequested).await;

        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "merged");
    }
}
