//! HTTP handlers for the self-hosted PR API (P6#B2).

use axum::{
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    Json,
};

use crate::{
    error::{is_snapshot_not_found, Result},
    forge::PrMetadata,
    merge::{extract_conflicts, merge_trees_recursive, ConflictResolution},
    object::{BufferedObjectStore, ObjectStore, RedbObjectStore, TreeEntries, TreeId},
    server::{
        event_store::{merge_request_subject, EventHook, EventKind, SYSTEM_ACTOR},
        policy::{
            merged_unreadable_reason, unreadable_reason, PolicyRead, PushPolicy, POLICY_PATH,
        },
        pr_people,
        pr_store::{PrFilters, PrRecord, PrStore},
        review_store::ReviewGate,
        user_registry::Identity,
    },
    snapshot::{
        content_addressed_snapshot_id_with_ts, find_merge_base, RedbSnapshotStore, Snapshot,
        SnapshotId, SnapshotStore,
    },
    workspace::Workspace,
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
    /// The milestone the new request belongs to: a catalog name (matched
    /// case-insensitively; stored canonical). Absent = none; a name the
    /// catalog does not hold is a 400 naming it, and nothing is created.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub milestone: Option<String>,
    /// The identity the new request is assigned to: a KNOWN user name, or
    /// `bootstrap`. Absent = unassigned; an unknown name is a 400 naming it,
    /// and nothing is created.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub assignee: Option<String>,
    /// The identities asked to review the new request: each a KNOWN user
    /// name or `bootstrap`, never the request's own author, at most 10 raw
    /// entries. Stored distinct and sorted; an unknown name is a 400 naming
    /// it, and nothing is created. Absent or `null` = no reviewers.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reviewers: Option<Vec<String>>,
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

/// One line of the merge preview `prs.mergeStatus` reports: a stable check
/// id, whether it passed, and the server's one-line explanation.
///
/// The ids are stable wire names the console maps onto its own localized
/// labels: `state_open`, `workspaces`, `snapshots`, `policy_readable`,
/// `verify_claim`, `approvals`, `conflicts` and `policy_preserved`. Only
/// the checks that apply to the request are present, in evaluation order.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/merge_check.ts")]
pub struct MergeCheck {
    /// Stable check id.
    pub id: String,
    /// Whether the check passed.
    pub ok: bool,
    /// The server's explanation (the merge gate's own wording where it has
    /// one, `no gate` when a policy gate is off).
    pub detail: String,
}

type ApiResult<T> = Result<Json<T>, (StatusCode, Json<serde_json::Value>)>;

/// The policy governing a merge: the repo-carried `.noa/policy.toml` read
/// from the BASE workspace head's snapshot tree -- the trunk the merge lands
/// on, the one side the PR author does not control -- answered together with
/// that snapshot (the merge reuses it as its "ours" side).
///
/// ONE source for the verify-claim gate, the review gate (both in
/// [`evaluate_merge`], the gate `merge_pr` and `prs.mergeStatus` share) and
/// the console's `prs.review.summary`, so the approval count the console
/// explains is the count the gate enforces. The read is
/// strict: a file that does not parse comes back as [`PolicyRead::Malformed`]
/// for the caller to fail CLOSED on, never defaulted to "no gate".
///
/// `None` pairs with the default policy when the base head is the
/// `noa_empty` sentinel -- the head a brand-new manual repo's trunk carries
/// (`repo_registry::create_empty`). No snapshot record exists behind it, so
/// there is no tree to read a policy from: the empty trunk carries the
/// default policy and contributes no entries, and the caller branches on
/// `None` instead of re-reading a snapshot that cannot exist.
pub async fn load_base_policy(
    state: &AppState,
    base: &SnapshotId,
) -> anyhow::Result<(Option<Snapshot>, PolicyRead)> {
    if base.is_empty() {
        return Ok((None, PolicyRead::Parsed(PushPolicy::default())));
    }
    let snap_store: RedbSnapshotStore = state.snapshot_store()?;
    let obj_store = state.object_store()?;
    let base_snap = snap_store.get(base).await?;
    let policy =
        crate::server::policy::load_policy_from_noa_tree(&obj_store, &base_snap.tree_hash).await?;
    Ok((Some(base_snap), policy))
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

/// A milestone-store refusal (an unknown milestone) or a people refusal
/// (an unknown user, the author as a reviewer, too many reviewers) is the
/// handler's 400 carrying the store's message; any other error is the
/// generic 500.
fn store_refusal(error: anyhow::Error, context: &str) -> (StatusCode, Json<serde_json::Value>) {
    match crate::server::milestone_store::refusal_message(&error)
        .or_else(|| pr_people::refusal_message(&error))
    {
        Some(message) => bad_request(message),
        None => err_json(format!("{context}: {error}")),
    }
}

fn pr_store(state: &AppState) -> &PrStore {
    &state.pr_store
}

/// Append one activity event AFTER a write that is not one transaction (the
/// merge lands a snapshot, a workspace and the record; the close rewrites
/// through the generic `put`). The user's action already stands, so a
/// failure here is logged and never surfaced. The actor is the identity the
/// lane resolved (`None` = no middleware on the path, recorded as
/// `system`).
async fn record_event(
    state: &AppState,
    kind: EventKind,
    identity: Option<&Extension<Identity>>,
    record: &PrRecord,
) {
    let actor = identity
        .map(|identity| identity.0.name.as_str())
        .unwrap_or(SYSTEM_ACTOR);
    let subject = merge_request_subject(&record.repo, record.number);
    if let Err(error) = state
        .event_store
        .record(
            kind,
            actor,
            &subject,
            &record.title,
            crate::now_micros() as i64,
        )
        .await
    {
        tracing::warn!("activity event not recorded ({}): {error}", kind.as_str());
    }
}

/// Create a PR record. `author` is the client's free-text display name (the
/// console sends a fixed `"noa"`); `created_by` is the RESOLVED identity the
/// auth middleware inserted into the request -- stamped by the server over
/// whatever the body carried, because the review gate excludes the creator's
/// own verdicts by that name and must never take the client's word for it.
/// The RPC lane passes the connection's identity the same way.
pub async fn create_pr(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
    Json(body): Json<CreatePrBody>,
) -> Result<(StatusCode, Json<PrRecord>), (StatusCode, Json<serde_json::Value>)> {
    // The SAME spelling rule the edit lane enforces (trimmed, 1..=200
    // characters; description trimmed and capped), so a record created here
    // can always be edited afterwards: a padded legacy title would otherwise
    // light Save on an untouched form, and an over-long one could not get a
    // description-only fix.
    let title =
        crate::server::pr_store::canonical_title(&body.title).map_err(|e| bad_request(e.0))?;
    let description =
        crate::server::pr_store::canonical_body(&body.body).map_err(|e| bad_request(e.0))?;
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

    // A milestone must exist in the catalog: the record stores its
    // canonical (lowercase) name, and an unknown one names itself in the
    // refusal. The check and the create commit in ONE transaction
    // (`MilestoneStore::create_pr`), so a milestone deleted in between can
    // never leave a record pointing past the catalog.
    let milestone = match body.milestone.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => Some(name.to_string()),
        _ => None,
    };
    // The people fields are checked against the user registry in the SAME
    // transaction as the create (`pr_people::check_in` under
    // `MilestoneStore::create_pr`), so an unknown name refuses the create
    // and nothing is written. The cap is checked here, before the create's
    // transaction: a refusal that needs no store must not take the writer
    // lock.
    let reviewers = pr_people::canonical_reviewers(body.reviewers.as_deref().unwrap_or(&[]))
        .map_err(|refusal| bad_request(refusal.to_string()))?;

    // The created event rides the create's own transaction, attributed to
    // the identity the lane resolved (never the body's `created_by`).
    let hook = EventHook::new(EventKind::MergeRequestCreated, &identity.name);
    let record = state
        .milestone_store
        .create_pr(
            PrRecord {
                number: 0,
                repo: body.repo.clone().unwrap_or_else(|| "default".to_string()),
                title,
                body: description,
                state: "open".to_string(),
                base: body.base,
                head: body.head,
                base_snapshot: base_ws.head.0.clone(),
                created_by: Some(identity.name),
                author: body.author,
                created_at: jiff::Timestamp::now().as_second(),
                milestone: None,
                assignee: body
                    .assignee
                    .map(|name| name.trim().to_string())
                    .filter(|name| !name.is_empty()),
                reviewers,
                merge_snapshot: None,
                metadata: body.metadata,
            },
            milestone.as_deref(),
            Some(hook),
        )
        .await
        .map_err(|error| store_refusal(error, "pull request create"))?;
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
    /// Exact match on the request's milestone (a catalog name); absent or
    /// empty = no filter.
    #[ts(optional = nullable)]
    pub milestone: Option<String>,
    /// Exact match on the request's assignee (an identity name); absent or
    /// empty = no filter.
    #[ts(optional = nullable)]
    pub assignee: Option<String>,
    /// Membership: the request's `reviewers` names this identity; absent or
    /// empty = no filter.
    #[ts(optional = nullable)]
    pub reviewer: Option<String>,
}

/// A text filter as the store takes it: absent, empty or blank means
/// "no filter" (the REST query string spells `?milestone=`,
/// `?assignee=` and `?reviewer=` either way); otherwise the trimmed
/// spelling, matched exactly.
fn text_filter(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|value| !value.is_empty())
}

/// Every filter of one list request as the store takes them; `repo` is
/// passed separately because the repo-scoped route pins it in the path.
fn store_filters<'a>(params: &'a ListPrsParams, repo: Option<&'a str>) -> PrFilters<'a> {
    PrFilters {
        repo,
        base: params.base.as_deref(),
        state: params.state.as_deref(),
        milestone: text_filter(params.milestone.as_deref()),
        assignee: text_filter(params.assignee.as_deref()),
        reviewer: text_filter(params.reviewer.as_deref()),
    }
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
        .list(store_filters(&params, Some(&name)))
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
        .list(store_filters(&params, params.repo.as_deref()))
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
/// re-issue revocations; they must converge, not 400). A real transition
/// appends `merge_request.closed` after the write; the idempotent path
/// appends nothing.
pub async fn close_pr(
    State(state): State<AppState>,
    Path(number): Path<u64>,
    identity: Option<Extension<Identity>>,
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
    record_event(
        &state,
        EventKind::MergeRequestClosed,
        identity.as_ref(),
        &updated,
    )
    .await;

    Ok(Json(updated))
}

/// The stable check ids prs.mergeStatus reports.
const CHECK_STATE_OPEN: &str = "state_open";
const CHECK_WORKSPACES: &str = "workspaces";
const CHECK_SNAPSHOTS: &str = "snapshots";
const CHECK_POLICY_READABLE: &str = "policy_readable";
const CHECK_VERIFY_CLAIM: &str = "verify_claim";
const CHECK_APPROVALS: &str = "approvals";
const CHECK_CONFLICTS: &str = "conflicts";
const CHECK_POLICY_PRESERVED: &str = "policy_preserved";

/// The merge preview a single evaluation produces: the checks in evaluation
/// order, the conflicted paths, and the human-readable reasons the merge is
/// blocked. The blocking list carries the review gate's own reasons verbatim
/// when that gate blocks (the same array merge_pr's 422 carries); every other
/// failed check contributes its detail.
#[derive(Debug, Default)]
pub(crate) struct MergeReport {
    pub(crate) checks: Vec<MergeCheck>,
    pub(crate) conflicts: Vec<String>,
    pub(crate) blocking: Vec<String>,
}

impl MergeReport {
    fn pass(&mut self, id: &str, detail: impl Into<String>) {
        self.checks.push(MergeCheck {
            id: id.to_string(),
            ok: true,
            detail: detail.into(),
        });
    }

    fn fail(&mut self, id: &str, detail: impl Into<String>) {
        let detail = detail.into();
        self.blocking.push(detail.clone());
        self.checks.push(MergeCheck {
            id: id.to_string(),
            ok: false,
            detail,
        });
    }

    fn fail_with_blocking(&mut self, id: &str, detail: impl Into<String>, blocking: Vec<String>) {
        self.blocking.extend(blocking);
        self.checks.push(MergeCheck {
            id: id.to_string(),
            ok: false,
            detail: detail.into(),
        });
    }
}

/// Why the merge gate refused: the same status / message pairs merge_pr
/// answers over HTTP, plus the report prs.mergeStatus shows instead of a
/// refusal.
#[derive(Debug)]
pub(crate) enum MergeError {
    NotFound {
        message: String,
        report: Box<MergeReport>,
    },
    BadRequest {
        message: String,
        report: Box<MergeReport>,
    },
    Unprocessable {
        message: String,
        blocking: Vec<String>,
        report: Box<MergeReport>,
    },
    Conflict {
        message: String,
        files: Vec<String>,
        report: Box<MergeReport>,
    },
    /// A store / policy-read fault: never a check verdict, always an internal
    /// error on both lanes.
    Internal(anyhow::Error),
}

/// The refusal chosen when more than one check failed, before it is paired
/// with the report.
enum MergeRefusal {
    NotFound(String),
    Unprocessable {
        message: String,
        blocking: Vec<String>,
    },
    Conflict {
        message: String,
        files: Vec<String>,
    },
}

fn refused(refusal: MergeRefusal, report: MergeReport) -> MergeError {
    let report = Box::new(report);
    match refusal {
        MergeRefusal::NotFound(message) => MergeError::NotFound { message, report },
        MergeRefusal::Unprocessable { message, blocking } => MergeError::Unprocessable {
            message,
            blocking,
            report,
        },
        MergeRefusal::Conflict { message, files } => MergeError::Conflict {
            message,
            files,
            report,
        },
    }
}

impl MergeError {
    /// Map the refusal onto the REST response merge_pr has always answered.
    fn into_http(self) -> (StatusCode, Json<serde_json::Value>) {
        match self {
            MergeError::NotFound { message, .. } => not_found(message),
            MergeError::BadRequest { message, .. } => bad_request(message),
            MergeError::Unprocessable {
                message, blocking, ..
            } => {
                let mut body = serde_json::Map::new();
                body.insert("error".to_string(), serde_json::Value::String(message));
                if !blocking.is_empty() {
                    body.insert("blocking".to_string(), serde_json::json!(blocking));
                }
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(serde_json::Value::Object(body)),
                )
            }
            MergeError::Conflict { message, files, .. } => (
                StatusCode::CONFLICT,
                Json(
                    serde_json::to_value(ConflictResponse {
                        error: message,
                        conflicts: files,
                    })
                    .unwrap(),
                ),
            ),
            MergeError::Internal(error) => err_json(error),
        }
    }

    /// The preview a refused merge leaves behind. An internal fault is not a
    /// check verdict: it stays an error so prs.mergeStatus surfaces it the
    /// same way merge_pr does.
    pub(crate) fn into_report(self) -> Result<MergeReport, anyhow::Error> {
        match self {
            MergeError::NotFound { report, .. }
            | MergeError::BadRequest { report, .. }
            | MergeError::Unprocessable { report, .. }
            | MergeError::Conflict { report, .. } => Ok(*report),
            MergeError::Internal(error) => Err(error),
        }
    }
}

/// What the merge gate produced: the preview report (every check passing),
/// the workspaces the gates read (the write phase advances the base one),
/// and the merged tree ready to pin.
pub(crate) struct MergeEvaluation {
    pub(crate) report: MergeReport,
    pub(crate) base_workspace: Workspace,
    pub(crate) head_workspace: Workspace,
    pub(crate) merged_tree_id: TreeId,
    /// Every object the evaluation wrote, buffered in memory: the preview
    /// drops it, merge_pr flushes it only after every gate passed.
    pub(crate) objects: BufferedObjectStore<RedbObjectStore>,
}

/// Evaluate every gate merge_pr enforces without performing the merge's
/// writes. One definition shared by the REST merge and prs.mergeStatus, so
/// the preview cannot drift from the gate.
///
/// Checks are gathered in the order merge_pr checks them, and the refusal the
/// Err carries is the FIRST one in that same order (an unmet approval outranks
/// a conflict, a malformed base policy outranks both). Checks that cannot be
/// evaluated without an earlier passing check are omitted (a malformed base
/// policy stops before the gates; a conflict stops before the landed-policy
/// check), while independent gates (verify claim and approvals) both report.
pub(crate) async fn evaluate_merge(
    state: &AppState,
    record: &PrRecord,
) -> Result<MergeEvaluation, MergeError> {
    let mut report = MergeReport::default();

    if record.state != "open" {
        let message = format!(
            "PR #{} is not open (state: {})",
            record.number, record.state
        );
        report.fail(CHECK_STATE_OPEN, message.clone());
        return Err(MergeError::BadRequest {
            message,
            report: Box::new(report),
        });
    }
    report.pass(CHECK_STATE_OPEN, "open");

    let mgr = state.workspace_manager().map_err(MergeError::Internal)?;
    let base_ws = match mgr.get(&record.base).await.map_err(MergeError::Internal)? {
        Some(workspace) => workspace,
        None => {
            let message = format!("base workspace not found: {}", record.base);
            report.fail(CHECK_WORKSPACES, message.clone());
            return Err(MergeError::NotFound {
                message,
                report: Box::new(report),
            });
        }
    };
    let head_ws = match mgr.get(&record.head).await.map_err(MergeError::Internal)? {
        Some(workspace) => workspace,
        None => {
            let message = format!("head workspace not found: {}", record.head);
            report.fail(CHECK_WORKSPACES, message.clone());
            return Err(MergeError::NotFound {
                message,
                report: Box::new(report),
            });
        }
    };
    report.pass(CHECK_WORKSPACES, "base and head workspaces found");

    let snap_store: RedbSnapshotStore = state.snapshot_store().map_err(MergeError::Internal)?;
    // Everything this preview computes (merged subtrees, blobs, the merged
    // tree itself) lands in a write buffer, never in the object tables: a
    // Read RPC must not persist, and a BLOCKED merge must leave no trace.
    // merge_pr flushes the buffer after every gate passed.
    let object_store =
        BufferedObjectStore::new(state.object_store().map_err(MergeError::Internal)?);

    let head_snap = match snap_store.get(&head_ws.head).await {
        Ok(snapshot) => snapshot,
        Err(error) if is_snapshot_not_found(&error) => {
            let message = format!("head snapshot not found: {}", head_ws.head);
            report.fail(CHECK_SNAPSHOTS, message.clone());
            return Err(MergeError::NotFound {
                message,
                report: Box::new(report),
            });
        }
        Err(error) => return Err(MergeError::Internal(error)),
    };

    // The merge policy is read from the BASE workspace head's snapshot tree --
    // the trunk the merge lands on, never the PR's own head that could switch
    // the gate off. A malformed file fails closed; a snapshot either side
    // cannot produce is the typed 404 like its siblings. The `noa_empty`
    // sentinel answers the default policy with no snapshot (`None`).
    let (ours_snap, policy_read) = match load_base_policy(state, &base_ws.head).await {
        Ok(pair) => pair,
        Err(error) if is_snapshot_not_found(&error) => {
            let message = format!("base head snapshot not found: {}", base_ws.head);
            report.fail(CHECK_SNAPSHOTS, message.clone());
            return Err(MergeError::NotFound {
                message,
                report: Box::new(report),
            });
        }
        Err(error) => return Err(MergeError::Internal(error)),
    };

    // An empty baseline is that sentinel trunk: no stored snapshot, no
    // entries on the trunk side. TWO shapes share the treatment: the trunk
    // head IS the sentinel right now (no stored snapshot -- the merge
    // lands the head tree verbatim and `merge_pr` moves the workspace onto
    // the merged snapshot, healing the repo), and the STALE pin -- a PR
    // opened before the trunk healed whose `base_snapshot` still names the
    // sentinel while the workspace head has moved on (the merge then
    // three-ways against an empty base with the CURRENT trunk tree as
    // `ours`: unrelated histories, the PR lands as its own additions).
    let empty_trunk = ours_snap.is_none();

    // The merge base is the DAG common ancestor of the two current heads, not
    // the snapshot pinned when the PR was created (stale once either head
    // advances). Fall back to the pinned snapshot only when the heads share
    // no DAG ancestor, preserving the previous behavior for such histories.
    let merge_base_id = find_merge_base(&snap_store, &base_ws.head, &head_ws.head)
        .await
        .map_err(MergeError::Internal)?;
    let base_snap = if empty_trunk {
        // The sentinel trunk has no pinned base snapshot to fall back to:
        // there is nothing behind the head to look up or to refuse.
        None
    } else {
        match merge_base_id {
            Some(id) => Some(snap_store.get(&id).await.map_err(MergeError::Internal)?),
            None => match snap_store
                .get(&SnapshotId(record.base_snapshot.clone()))
                .await
            {
                Ok(snapshot) => Some(snapshot),
                Err(error) if is_snapshot_not_found(&error) => None,
                Err(error) => return Err(MergeError::Internal(error)),
            },
        }
    };
    // The stale pin: the pinned snapshot names the sentinel (an empty
    // trunk) but the workspace head has healed onto a real snapshot. The
    // merge still three-ways against the EMPTY pinned base -- the trunk's
    // current tree is `ours`, the PR's tree `theirs`.
    let empty_baseline =
        empty_trunk || base_snap.is_none() && SnapshotId(record.base_snapshot.clone()).is_empty();
    let base_snapshot_refusal = if empty_baseline {
        report.pass(
            CHECK_SNAPSHOTS,
            "empty baseline: the pinned base is the noa_empty sentinel",
        );
        None
    } else if base_snap.is_some() {
        report.pass(CHECK_SNAPSHOTS, "head, base and merge-base snapshots found");
        None
    } else {
        let message = format!("base snapshot not found: {}", record.base_snapshot);
        report.fail(CHECK_SNAPSHOTS, message.clone());
        Some(MergeRefusal::NotFound(message))
    };

    let policy = match policy_read {
        PolicyRead::Parsed(policy) => {
            report.pass(CHECK_POLICY_READABLE, "policy readable");
            policy
        }
        PolicyRead::Malformed(message) => {
            let detail = unreadable_reason(&message);
            report.fail(CHECK_POLICY_READABLE, detail.clone());
            // A malformed base policy refuses before any gate or the merge
            // base lookup in merge_pr; report the checks gathered so far.
            return Err(refused(
                MergeRefusal::Unprocessable {
                    message: format!("merge blocked: {detail}"),
                    blocking: Vec::new(),
                },
                report,
            ));
        }
    };

    let mut primary: Option<MergeRefusal> = None;

    // Slice 7 -- the merge-time verify gate: when the repo-carried policy
    // demands it, a verification claim (a kind="verify" run on the PR head's
    // tree identity) must exist server-side. Slice 3c -- the review gate
    // beside it: required_approvals OTHER identities must carry approved as
    // their LATEST verdict ON THE HEAD THE MERGE IS ABOUT, and no
    // changes_requested may stand. The PR CREATOR's own verdicts never count
    // either way -- the identity that created the record (created_by), so a
    // fixed console author or a spoofed one cannot turn the exclusion into a
    // free self-approval. 0 -- the default -- is no gate.
    if let Some(rules) = policy.merge.as_ref() {
        if rules.require_verify_claim {
            let runs = state
                .run_registry
                .list(&record.repo, 1000, 0)
                .await
                .map_err(MergeError::Internal)?;
            let claimed = runs
                .iter()
                .any(|run| run.kind == "verify" && run.head_sha == head_snap.tree_hash);
            if claimed {
                report.pass(CHECK_VERIFY_CLAIM, "verification claim present");
            } else {
                let detail = format!(
                    "no verification claim for PR #{} (a kind=verify run on head {} is required by .noa/policy.toml)",
                    record.number, head_snap.tree_hash
                );
                report.fail(CHECK_VERIFY_CLAIM, detail.clone());
                if primary.is_none() {
                    primary = Some(MergeRefusal::Unprocessable {
                        message: format!("merge blocked: {detail}"),
                        blocking: Vec::new(),
                    });
                }
            }
        } else {
            report.pass(CHECK_VERIFY_CLAIM, "no gate");
        }
        if rules.required_approvals > 0 {
            let reviews = state
                .review_store
                .list_reviews(record.number)
                .await
                .map_err(MergeError::Internal)?;
            let gate = ReviewGate::evaluate(
                &reviews,
                record.gate_author(),
                &head_snap.tree_hash,
                rules.required_approvals,
                record.created_by.is_some(),
            );
            if gate.can_merge() {
                report.pass(
                    CHECK_APPROVALS,
                    format!(
                        "{} of {} approvals, {} change request{}",
                        gate.counts.approvals,
                        rules.required_approvals,
                        gate.counts.changes_requested,
                        if gate.counts.changes_requested == 1 {
                            ""
                        } else {
                            "s"
                        }
                    ),
                );
            } else {
                let detail = gate.blocking.join("; ");
                report.fail_with_blocking(CHECK_APPROVALS, detail, gate.blocking.clone());
                if primary.is_none() {
                    primary = Some(MergeRefusal::Unprocessable {
                        message: format!(
                            "merge blocked: {} ({} of {} approvals, {} change request{})",
                            gate.blocking
                                .first()
                                .map(String::as_str)
                                .unwrap_or("review gate"),
                            gate.counts.approvals,
                            rules.required_approvals,
                            gate.counts.changes_requested,
                            if gate.counts.changes_requested == 1 {
                                ""
                            } else {
                                "s"
                            }
                        ),
                        blocking: gate.blocking,
                    });
                }
            }
        } else {
            report.pass(CHECK_APPROVALS, "no gate");
        }
    } else {
        report.pass(CHECK_VERIFY_CLAIM, "no gate");
        report.pass(CHECK_APPROVALS, "no gate");
    }

    if base_snap.is_none() && !empty_baseline {
        return Err(refused(
            primary.or(base_snapshot_refusal).unwrap_or_else(|| {
                MergeRefusal::NotFound(format!("base snapshot not found: {}", record.base_snapshot))
            }),
            report,
        ));
    };

    // Both heads were loaded by the checks above: ours_snap is the base head
    // the policy came from, head_snap the PR head the gates named.
    let theirs_snap = head_snap;
    let theirs_tree = object_store
        .get_tree(&TreeId(theirs_snap.tree_hash.clone()))
        .await
        .map_err(MergeError::Internal)?;
    // An empty baseline puts no entries on the base side: the three-way
    // merge reduces to the head tree verbatim when the trunk itself is
    // still the sentinel (ours empty too, no conflict possible), and to an
    // unrelated-histories merge when the trunk has healed since the pin
    // (ours = the CURRENT trunk tree, so the PR lands onto what master is
    // now, conflicting only where both sides grew the same path).
    let (base_tree, ours_tree) = if empty_trunk {
        (TreeEntries::default(), TreeEntries::default())
    } else if base_snap.is_none() {
        (
            TreeEntries::default(),
            object_store
                .get_tree(&TreeId(
                    ours_snap
                        .expect("a healed trunk carries its head snapshot")
                        .tree_hash
                        .clone(),
                ))
                .await
                .map_err(MergeError::Internal)?,
        )
    } else {
        let base_snap = base_snap.expect("a non-empty baseline resolved or refused above");
        let ours_snap = ours_snap.expect("a non-empty baseline carries its base snapshot");
        (
            object_store
                .get_tree(&TreeId(base_snap.tree_hash.clone()))
                .await
                .map_err(MergeError::Internal)?,
            object_store
                .get_tree(&TreeId(ours_snap.tree_hash.clone()))
                .await
                .map_err(MergeError::Internal)?,
        )
    };

    let merged = merge_trees_recursive(
        base_tree,
        ours_tree,
        theirs_tree,
        object_store.clone(),
        &ConflictResolution::Ours,
    )
    .await
    .map_err(MergeError::Internal)?;

    if merged.has_conflicts() {
        let conflicts: Vec<String> = extract_conflicts(&merged.output)
            .into_iter()
            .map(|conflict| conflict.path)
            .collect();
        let message = format!("merge conflict in PR #{}", record.number);
        report.conflicts = conflicts.clone();
        report.fail(CHECK_CONFLICTS, message.clone());
        let refusal = primary.take().unwrap_or(MergeRefusal::Conflict {
            message,
            files: conflicts,
        });
        return Err(refused(refusal, report));
    }
    report.pass(CHECK_CONFLICTS, "no conflicts");

    let entries = merged.into_tree_entries(&ConflictResolution::Ours);
    let merged_tree_id = object_store
        .put_tree(&entries)
        .await
        .map_err(MergeError::Internal)?;

    // A merge must not LAND a weaker policy than the base it replaces. Re-read
    // the policy from the tree actually about to be pinned and compare every
    // guard: an unreadable merged policy, or any guard going on -> off, is
    // 422. A base with no [merge] table grants nothing to weaken, so a PR may
    // add one freely.
    if let Some(base_rules) = policy.merge.as_ref() {
        let merged_policy =
            crate::server::policy::load_policy_from_noa_tree(&object_store, &merged_tree_id.0)
                .await
                .map_err(MergeError::Internal)?;
        // EVERY guard in [merge] is compared (MergeRules::weakening_of
        // destructures the struct exhaustively, so a guard added later cannot
        // be forgotten). A missing [merge] table and an all-default one are the
        // same gate state, so deleting a vacuous section is not a weakening --
        // only a guard going on -> off is.
        let weakened_reason = match merged_policy {
            PolicyRead::Malformed(reason) => Some(merged_unreadable_reason(&reason)),
            PolicyRead::Parsed(merged) => {
                let landed = merged.merge.clone().unwrap_or_default();
                let reasons = base_rules.weakening_of(&landed);
                if reasons.is_empty() {
                    None
                } else {
                    Some(reasons.join("; "))
                }
            }
        };
        match weakened_reason {
            Some(reason) => {
                let detail = format!("this merge would weaken {POLICY_PATH} ({reason})");
                report.fail(CHECK_POLICY_PRESERVED, detail.clone());
                if primary.is_none() {
                    primary = Some(MergeRefusal::Unprocessable {
                        message: format!("merge blocked: {detail}"),
                        blocking: Vec::new(),
                    });
                }
            }
            None => report.pass(CHECK_POLICY_PRESERVED, "no weakening"),
        }
    }

    if let Some(refusal) = primary {
        return Err(refused(refusal, report));
    }

    Ok(MergeEvaluation {
        report,
        base_workspace: base_ws,
        head_workspace: head_ws,
        merged_tree_id,
        objects: object_store,
    })
}

pub async fn merge_pr(
    State(state): State<AppState>,
    Path(number): Path<u64>,
    identity: Option<Extension<Identity>>,
    Json(body): Json<MergePrBody>,
) -> ApiResult<PrRecord> {
    let store = pr_store(&state);
    let record = store
        .get(number)
        .await
        .map_err(err_json)?
        .ok_or_else(|| not_found(format!("PR not found: #{number}")))?;

    let evaluation = evaluate_merge(&state, &record)
        .await
        .map_err(MergeError::into_http)?;
    let MergeEvaluation {
        base_workspace: base_ws,
        head_workspace: head_ws,
        merged_tree_id,
        objects,
        ..
    } = evaluation;

    // Every gate passed: persist the buffered merged trees and blobs (the
    // merged tree itself included) before the snapshot that points at them.
    objects.flush().await.map_err(err_json)?;

    let snap_store: RedbSnapshotStore = state.snapshot_store().map_err(err_json)?;
    let mgr = state.workspace_manager().map_err(err_json)?;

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
    record_event(
        &state,
        EventKind::MergeRequestMerged,
        identity.as_ref(),
        &updated,
    )
    .await;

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
        assert_eq!(conflict.error, "merge conflict in PR #1");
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

    /// A policy demanding one approval from someone other than the creator.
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

    /// A request carrying the given bearer instead of the bootstrap token.
    fn request_as(method: Method, uri: &str, bearer: &str, body: Option<String>) -> Request<Body> {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("Authorization", format!("Bearer {bearer}"));
        if let Some(b) = body {
            builder = builder.header("content-type", "application/json");
            builder.body(Body::from(b)).unwrap()
        } else {
            builder.body(Body::empty()).unwrap()
        }
    }

    /// An operator user in the same database and their raw token: the role
    /// the REST write lane admits, and the identity a PR is `created_by`.
    async fn operator(db: &Arc<redb::Database>, name: &str) -> String {
        AppState::new(Arc::clone(db))
            .user_registry
            .create(name, "operator", None)
            .await
            .unwrap()
            .1
    }

    /// The two-workspace topology with the repo policy on the BASE side --
    /// where the gate reads it -- and on the head side (the tree the PR
    /// author controls) either the SAME policy (`None`: the branch did not
    /// touch it), a different one (`Some`), or none at all (`Some("")`:
    /// the branch deleted it). One open PR created by the operator `lab`
    /// over the REST lane with the console's fixed display author `"noa"`
    /// and a body-sent `created_by` it must lose to the identity: the shape
    /// the product produces.
    async fn seed_open_pr_with_base_policy(
        app: &Router,
        db: &Arc<redb::Database>,
        base_policy: &str,
        head_policy: Option<&str>,
    ) -> u64 {
        let base_policy_blob = upload_blob(app, base_policy).await;
        let base_tree = upload_tree(
            app,
            serde_json::json!([
                {"name": "a.txt", "id": "111", "kind": "Blob"},
                {"name": ".noa/policy.toml", "id": base_policy_blob, "kind": "Blob"},
            ]),
        )
        .await;
        let mut head_entries = vec![
            serde_json::json!({"name": "a.txt", "id": "111", "kind": "Blob"}),
            serde_json::json!({"name": "b.txt", "id": "222", "kind": "Blob"}),
        ];
        match head_policy {
            // The head did not touch the policy: carry the base blob so the
            // merge keeps it (and the landed-policy check compares equal).
            None => head_entries.push(serde_json::json!({
                "name": ".noa/policy.toml",
                "id": base_policy_blob,
                "kind": "Blob",
            })),
            // Deleted on the head: the merged tree drops it.
            Some("") => {}
            Some(head_policy) => {
                let blob = upload_blob(app, head_policy).await;
                head_entries.push(
                    serde_json::json!({"name": ".noa/policy.toml", "id": blob, "kind": "Blob"}),
                );
            }
        }
        let head_tree = upload_tree(app, serde_json::Value::Array(head_entries)).await;
        seed_workspace(app, "master", &base_tree, "lab", "base", 1000).await;
        seed_workspace(app, "feat-x", &head_tree, "lab", "head", 1000).await;

        let lab = operator(db, "lab").await;
        let create_body = serde_json::json!({
            "title": "✨ Review me.",
            "body": "",
            "base": "master",
            "head": "feat-x",
            "author": "noa",
            "created_by": "ghost",
        })
        .to_string();
        let resp = app
            .clone()
            .oneshot(request_as(
                Method::POST,
                "/api/v1/prs",
                &lab,
                Some(create_body),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let created = body_json(resp).await;
        assert_eq!(
            created["created_by"], "lab",
            "the identity wins over the body"
        );
        assert_eq!(
            created["author"], "noa",
            "the display author is the client's text"
        );
        created["number"].as_u64().unwrap()
    }

    /// Record a reviewer verdict straight in the store: which store write
    /// produces a verdict is not what these tests test (the RPC lane has
    /// its own), and going through it would only re-test that lane.
    async fn review(db: &Arc<redb::Database>, pr: u64, author: &str, verdict: ReviewVerdict) {
        let state = AppState::new(Arc::clone(db));
        let record = state.pr_store.get(pr).await.unwrap().unwrap();
        let workspace = state
            .workspace_manager()
            .unwrap()
            .get(&record.head)
            .await
            .unwrap()
            .unwrap();
        let snapshot = state
            .snapshot_store()
            .unwrap()
            .get(&workspace.head)
            .await
            .unwrap();
        state
            .review_store
            .set_review(pr, author, verdict, &snapshot.tree_hash, 1, None)
            .await
            .unwrap();
    }

    /// Push to the named workspace: advance its head to a snapshot of
    /// `tree_hash` whose parent is the current head -- the move that makes
    /// earlier verdicts stale.
    async fn push_head(db: &Arc<redb::Database>, workspace: &str, tree_hash: &str) {
        let state = AppState::new(Arc::clone(db));
        let current = state
            .workspace_manager()
            .unwrap()
            .get(workspace)
            .await
            .unwrap()
            .unwrap();
        advance_workspace_head(
            db,
            workspace,
            tree_hash,
            vec![current.head.0.as_str()],
            "push",
            3000,
        )
        .await;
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
        let (_tmp, db, app) = make_app().await;
        seed_open_pr_with_base_policy(&app, &db, GATE_POLICY, None).await;

        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            body["error"],
            "merge blocked: needs 1 more approval (0 of 1 approvals, 0 change requests)"
        );
        assert_eq!(
            body["blocking"],
            serde_json::json!(["needs 1 more approval"])
        );
        assert_pr_open(&app).await;
    }

    #[tokio::test]
    async fn test_review_gate_passes_with_one_other_approval() {
        let (_tmp, db, app) = make_app().await;
        let number = seed_open_pr_with_base_policy(&app, &db, GATE_POLICY, None).await;
        review(&db, number, "bob", ReviewVerdict::Approved).await;

        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "merged");
        assert!(body["merge_snapshot"].is_string());
    }

    /// The exclusion keys on the CREATOR, not on the display author: the
    /// console creates every PR with the fixed author `"noa"`, which is
    /// nobody's identity, so keying on `author` excluded no one. `lab`
    /// created this record and approves it -- alone, the gate still stands.
    #[tokio::test]
    async fn test_review_gate_ignores_the_creators_self_approval() {
        let (_tmp, db, app) = make_app().await;
        let number = seed_open_pr_with_base_policy(&app, &db, GATE_POLICY, None).await;
        review(&db, number, "lab", ReviewVerdict::Approved).await;

        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            body["error"],
            "merge blocked: needs 1 more approval (0 of 1 approvals, 0 change requests)",
        );
        assert_pr_open(&app).await;

        // Someone else is what the gate wants.
        review(&db, number, "bob", ReviewVerdict::Approved).await;
        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "merged");
    }

    /// The gate reads the BASE tree, not the PR's head: the author pushes
    /// `required_approvals = 0` on their own branch and the trunk's
    /// requirement still stands -- and once an approval opens the gate, the
    /// landed-policy check still refuses to LAND that weaker policy.
    #[tokio::test]
    async fn test_review_gate_reads_the_base_policy_not_the_heads() {
        let (_tmp, db, app) = make_app().await;
        let number = seed_open_pr_with_base_policy(
            &app,
            &db,
            GATE_POLICY,
            Some("[merge]\nrequired_approvals = 0\n"),
        )
        .await;

        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            body["error"],
            "merge blocked: needs 1 more approval (0 of 1 approvals, 0 change requests)",
        );
        review(&db, number, "bob", ReviewVerdict::Approved).await;
        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            body["error"],
            "merge blocked: this merge would weaken .noa/policy.toml (required_approvals 1 -> 0)"
        );
        assert_pr_open(&app).await;
    }

    /// A base policy that does not parse fails CLOSED: a broken `[merge]`
    /// section must never read as "no gate" -- not without approvals, and
    /// not with them.
    #[tokio::test]
    async fn test_review_gate_fails_closed_on_an_unreadable_base_policy() {
        let (_tmp, db, app) = make_app().await;
        let number = seed_open_pr_with_base_policy(
            &app,
            &db,
            "[merge]\nrequired_approvals = \"one\"\n",
            None,
        )
        .await;

        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let error = body["error"].as_str().unwrap();
        assert!(
            error.starts_with("merge blocked: base policy is unreadable"),
            "{error}"
        );
        assert!(error.contains(".noa/policy.toml"), "{error}");

        review(&db, number, "bob", ReviewVerdict::Approved).await;
        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_pr_open(&app).await;
    }

    #[tokio::test]
    async fn test_review_gate_blocks_on_changes_requested_however_many_approve() {
        let (_tmp, db, app) = make_app().await;
        let number = seed_open_pr_with_base_policy(&app, &db, GATE_POLICY, None).await;
        review(&db, number, "bob", ReviewVerdict::Approved).await;
        review(&db, number, "carol", ReviewVerdict::Approved).await;
        review(&db, number, "dave", ReviewVerdict::ChangesRequested).await;

        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            body["error"],
            "merge blocked: dave requested changes (2 of 1 approvals, 1 change request)",
        );

        // The LATEST verdict is the one that counts: dave approves, and the
        // gate that blocked on him opens.
        review(&db, number, "dave", ReviewVerdict::Approved).await;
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
        let number = seed_open_pr_with_base_policy(
            &app,
            &db,
            "[merge]\nrequire_verify_claim = false\n",
            None,
        )
        .await;
        review(&db, number, "bob", ReviewVerdict::ChangesRequested).await;

        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "merged");
    }

    /// `created_by` is the identity the middleware resolved, never the
    /// body: the console's fixed author stays as display text and a
    /// body-sent `created_by` is overwritten on both the operator and the
    /// admin path.
    #[tokio::test]
    async fn test_create_pr_stamps_created_by_from_the_identity() {
        let (_tmp, db, app) = make_app().await;
        let base_tree = upload_tree(&app, tree_entries("a.txt", "111")).await;
        seed_workspace(&app, "master", &base_tree, "lab", "base", 1000).await;
        let lab = operator(&db, "lab").await;

        for (bearer, expected) in [(lab.as_str(), "lab"), (TOKEN, "bootstrap")] {
            let create_body = serde_json::json!({
                "title": "✨ Mine.",
                "body": "",
                "base": "master",
                "head": "master",
                "author": "noa",
                "created_by": "ghost",
            })
            .to_string();
            let resp = app
                .clone()
                .oneshot(request_as(
                    Method::POST,
                    "/api/v1/prs",
                    bearer,
                    Some(create_body),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::CREATED);
            let created = body_json(resp).await;
            assert_eq!(created["created_by"], expected);
            assert_eq!(
                created["author"], "noa",
                "the display author is the client's text"
            );
            let number = created["number"].as_u64().unwrap();
            let resp = app
                .clone()
                .oneshot(request_as(
                    Method::GET,
                    &format!("/api/v1/prs/{number}"),
                    bearer,
                    None,
                ))
                .await
                .unwrap();
            assert_eq!(body_json(resp).await["created_by"], expected);
        }
    }

    /// A head or base snapshot the store cannot produce is a typed 404 on
    /// the merge path -- the policy load used to answer 500 -- like every
    /// other missing snapshot in the handler.
    #[tokio::test]
    async fn test_merge_answers_404_for_a_missing_head_or_base_snapshot() {
        async fn point(db: &Arc<redb::Database>, name: &str, head: &str) {
            let mgr = AppState::new(Arc::clone(db)).workspace_manager().unwrap();
            let mut ws = mgr.get(name).await.unwrap().unwrap();
            ws.head = crate::snapshot::SnapshotId(head.to_string());
            mgr.put(&ws).await.unwrap();
        }

        let (_tmp, db, app) = make_app().await;
        seed_open_pr_with_base_policy(&app, &db, GATE_POLICY, None).await;
        point(&db, "feat-x", "noa_missing_head").await;
        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["error"], "head snapshot not found: noa_missing_head");

        let (_tmp, db, app) = make_app().await;
        seed_open_pr_with_base_policy(&app, &db, GATE_POLICY, None).await;
        point(&db, "master", "noa_missing_base").await;
        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(
            body["error"],
            "base head snapshot not found: noa_missing_base"
        );
    }

    /// A brand-new manual repo's trunk head is the `noa_empty` sentinel --
    /// not a stored snapshot -- and the first PR used to be unlandable: the
    /// policy read and the merge-base fallback both answered 404 on it. The
    /// sentinel is an empty trunk: the default policy, no merge base, the
    /// head tree verbatim. The merge moves the workspace onto the merged
    /// snapshot, healing the repo, and the next PR lands the ordinary way.
    #[tokio::test]
    async fn test_a_bootstrap_pr_merges_onto_the_noa_empty_sentinel() {
        let (_tmp, db, app) = make_app().await;
        // The empty trunk: a workspace row whose head is the sentinel, with
        // no snapshot record behind it -- what `initialize_empty` mints.
        let ws_body = r#"{"workspace": {"name": "master", "head": "noa_empty", "base": "noa_empty", "agent_id": null, "last_seq": 0, "created_at": 0, "updated_at": 0}}"#.to_string();
        let resp = app
            .clone()
            .oneshot(request(Method::POST, "/api/v1/workspaces", Some(ws_body)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);

        let head_tree = upload_tree(
            &app,
            serde_json::json!([
                {"name": "scene.json", "id": "aaa", "kind": "Blob"},
                {"name": "machine.toml", "id": "bbb", "kind": "Blob"},
            ]),
        )
        .await;
        seed_workspace(&app, "import", &head_tree, "lab", "head", 1000).await;
        let lab = operator(&db, "lab").await;
        let create_body = serde_json::json!({
            "title": "✨ Import the corridor.",
            "body": "",
            "base": "master",
            "head": "import",
            "author": "noa",
            "created_by": "lab",
        })
        .to_string();
        let resp = app
            .clone()
            .oneshot(request_as(
                Method::POST,
                "/api/v1/prs",
                &lab,
                Some(create_body),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);

        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "merged");

        // The trunk healed: the master workspace head is the merged snapshot
        // -- a real record whose tree IS the head tree, the empty trunk
        // having contributed nothing.
        let state = AppState::new(Arc::clone(&db));
        let master = state
            .workspace_manager()
            .unwrap()
            .get("master")
            .await
            .unwrap()
            .unwrap();
        assert_ne!(master.head.0, "noa_empty");
        let healed = state
            .snapshot_store()
            .unwrap()
            .get(&master.head)
            .await
            .expect("the healed trunk head is a stored snapshot");
        // ...and its tree holds exactly the head's entries (the merge
        // re-serializes them, so identity is the entry SET, not the id).
        async fn entries_of(state: &AppState, tree_hash: &str) -> Vec<(String, String)> {
            let mut rows: Vec<(String, String)> = state
                .object_store()
                .unwrap()
                .get_tree(&crate::object::TreeId(tree_hash.to_string()))
                .await
                .expect("tree on file")
                .0
                .iter()
                .map(|entry| (entry.name.clone(), entry.id.clone()))
                .collect();
            rows.sort();
            rows
        }
        assert_eq!(
            entries_of(&state, &healed.tree_hash).await,
            entries_of(&state, &head_tree).await,
            "the empty trunk contributed nothing"
        );

        // The next PR on the healed repo lands through the ordinary path:
        // the pinned base snapshot now exists behind the trunk head.
        let second_tree = upload_tree(
            &app,
            serde_json::json!([
                {"name": "scene.json", "id": "aaa", "kind": "Blob"},
                {"name": "machine.toml", "id": "ccc", "kind": "Blob"},
            ]),
        )
        .await;
        seed_workspace(&app, "import-2", &second_tree, "lab", "head-2", 2000).await;
        let create_body = serde_json::json!({
            "title": "✨ Touch the machine file.",
            "body": "",
            "base": "master",
            "head": "import-2",
            "author": "noa",
            "created_by": "lab",
        })
        .to_string();
        let resp = app
            .clone()
            .oneshot(request_as(
                Method::POST,
                "/api/v1/prs",
                &lab,
                Some(create_body),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let number = body_json(resp).await["number"].as_u64().unwrap();
        let resp = app
            .clone()
            .oneshot(request(
                Method::POST,
                &format!("/api/v1/prs/{number}/merge"),
                Some(r#"{"squash": true}"#.to_string()),
            ))
            .await
            .unwrap();
        let status = resp.status();
        assert_eq!(status, StatusCode::OK, "{}", body_json(resp).await);
    }

    /// The stale pin (adv F1 on the bootstrap fix): a PR opened while the
    /// trunk was still the `noa_empty` sentinel keeps
    /// `base_snapshot: noa_empty` even after ANOTHER PR's merge healed the
    /// workspace head onto a real snapshot. That older PR must still land --
    /// as an unrelated-histories merge (empty pinned base, the CURRENT
    /// trunk tree as ours) -- not 404 on the sentinel it was pinned to.
    #[tokio::test]
    async fn test_a_pr_pinned_on_the_sentinel_merges_after_the_trunk_healed() {
        let (_tmp, db, app) = make_app().await;
        // The empty trunk, then TWO PRs pinned on it, growing disjoint files.
        let ws_body = r#"{"workspace": {"name": "master", "head": "noa_empty", "base": "noa_empty", "agent_id": null, "last_seq": 0, "created_at": 0, "updated_at": 0}}"#.to_string();
        let resp = app
            .clone()
            .oneshot(request(Method::POST, "/api/v1/workspaces", Some(ws_body)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let tree_a = upload_tree(
            &app,
            serde_json::json!([{"name": "a.txt", "id": "aaa", "kind": "Blob"}]),
        )
        .await;
        seed_workspace(&app, "pr-a", &tree_a, "lab", "head-a", 1000).await;
        let tree_b = upload_tree(
            &app,
            serde_json::json!([{"name": "b.txt", "id": "bbb", "kind": "Blob"}]),
        )
        .await;
        seed_workspace(&app, "pr-b", &tree_b, "lab", "head-b", 1000).await;
        let lab = operator(&db, "lab").await;
        for (head, title) in [("pr-a", "✨ Land A."), ("pr-b", "✨ Land B.")] {
            let create_body = serde_json::json!({
                "title": title,
                "body": "",
                "base": "master",
                "head": head,
                "author": "noa",
                "created_by": "lab",
            })
            .to_string();
            let resp = app
                .clone()
                .oneshot(request_as(
                    Method::POST,
                    "/api/v1/prs",
                    &lab,
                    Some(create_body),
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::CREATED);
        }

        // PR-A merges and heals the trunk onto a real snapshot...
        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // ...and PR-B -- still pinned on the sentinel -- merges too, as an
        // unrelated-histories merge onto the healed trunk: the union lands.
        let resp = app
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/v1/prs/2/merge",
                Some(r#"{"squash": true}"#.to_string()),
            ))
            .await
            .unwrap();
        let status = resp.status();
        assert_eq!(status, StatusCode::OK, "{}", body_json(resp).await);

        async fn entries_of(state: &AppState, tree_hash: &str) -> Vec<(String, String)> {
            let mut rows: Vec<(String, String)> = state
                .object_store()
                .unwrap()
                .get_tree(&crate::object::TreeId(tree_hash.to_string()))
                .await
                .expect("tree on file")
                .0
                .iter()
                .map(|entry| (entry.name.clone(), entry.id.clone()))
                .collect();
            rows.sort();
            rows
        }
        let state = AppState::new(Arc::clone(&db));
        let master = state
            .workspace_manager()
            .unwrap()
            .get("master")
            .await
            .unwrap()
            .unwrap();
        let healed = state
            .snapshot_store()
            .unwrap()
            .get(&master.head)
            .await
            .expect("the trunk head is a stored snapshot");
        assert_eq!(
            entries_of(&state, &healed.tree_hash).await,
            vec![
                ("a.txt".to_string(), "aaa".to_string()),
                ("b.txt".to_string(), "bbb".to_string()),
            ],
            "both PRs landed on the healed trunk"
        );
    }

    /// The refusal gate's own face (mut M4): a PR whose PINNED base snapshot
    /// does not exist and is not the sentinel -- while the trunk head is a
    /// valid snapshot -- answers the typed 404, never a silent merge against
    /// an empty base. `create_pr` always pins the live head, so the drifted
    /// record is written directly.
    #[tokio::test]
    async fn test_a_pr_pinned_on_a_missing_non_sentinel_base_refuses() {
        let (_tmp, db, app) = make_app().await;
        // A healed trunk and an unrelated head, both real snapshots.
        let base_tree = upload_tree(
            &app,
            serde_json::json!([{"name": "a.txt", "id": "111", "kind": "Blob"}]),
        )
        .await;
        seed_workspace(&app, "master", &base_tree, "lab", "base", 1000).await;
        let head_tree = upload_tree(
            &app,
            serde_json::json!([{"name": "b.txt", "id": "222", "kind": "Blob"}]),
        )
        .await;
        seed_workspace(&app, "feat", &head_tree, "lab", "head", 1000).await;
        let state = AppState::new(Arc::clone(&db));
        state
            .pr_store
            .create(PrRecord {
                number: 0,
                repo: "default".to_string(),
                title: "✨ Pinned on a ghost.".to_string(),
                body: String::new(),
                state: "open".to_string(),
                base: "master".to_string(),
                head: "feat".to_string(),
                base_snapshot: "noa_gone_base".to_string(),
                author: "lab".to_string(),
                created_by: Some("lab".to_string()),
                created_at: 1,
                milestone: None,
                assignee: None,
                reviewers: Vec::new(),
                merge_snapshot: None,
                metadata: None,
            })
            .await
            .unwrap();
        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["error"], "base snapshot not found: noa_gone_base");
    }

    /// A stale approval must not merge a moved head: the verdict is stamped
    /// with the head tree hash it was cast for, the gate counts only that
    /// head, and the 422 names the moved head (the blocking list carries it
    /// too). Re-approving on the current head opens the gate.
    #[tokio::test]
    async fn test_a_stale_approval_does_not_merge_a_moved_head() {
        let (_tmp, db, app) = make_app().await;
        let number = seed_open_pr_with_base_policy(&app, &db, GATE_POLICY, None).await;
        review(&db, number, "bob", ReviewVerdict::Approved).await;

        // The branch edits files but leaves the policy untouched: the merged
        // tree keeps it (this test is about the approval, not the policy).
        let policy_blob = upload_blob(&app, GATE_POLICY).await;
        let moved_tree = upload_tree(
            &app,
            serde_json::json!([
                {"name": "a.txt", "id": "111", "kind": "Blob"},
                {"name": "b.txt", "id": "222", "kind": "Blob"},
                {"name": "c.txt", "id": "333", "kind": "Blob"},
                {"name": ".noa/policy.toml", "id": policy_blob, "kind": "Blob"},
            ]),
        )
        .await;
        push_head(&db, "feat-x", &moved_tree).await;

        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let error = body["error"].as_str().unwrap();
        assert!(error.contains("head has moved"), "{error}");
        assert!(error.contains("1 approval is for an older head"), "{error}");
        let blocking = body["blocking"].as_array().unwrap();
        assert!(
            blocking
                .iter()
                .any(|reason| reason.as_str().unwrap().contains("head has moved")),
            "{body}"
        );
        assert_pr_open(&app).await;

        // The same reviewer re-approves the head that now exists.
        review(&db, number, "bob", ReviewVerdict::Approved).await;
        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "merged");
    }

    /// A change request is a veto across heads: bob requests changes on
    /// head A, the head moves to B, and bob's standing verdict still blocks
    /// -- even though a current approval satisfies the count -- until he
    /// re-reviews on B.
    #[tokio::test]
    async fn test_a_change_request_on_an_earlier_head_still_blocks() {
        let (_tmp, db, app) = make_app().await;
        let number = seed_open_pr_with_base_policy(&app, &db, GATE_POLICY, None).await;
        review(&db, number, "bob", ReviewVerdict::ChangesRequested).await;

        // The branch edits files but leaves the policy untouched: the merged
        // tree keeps it (this test is about the approval, not the policy).
        let policy_blob = upload_blob(&app, GATE_POLICY).await;
        let moved_tree = upload_tree(
            &app,
            serde_json::json!([
                {"name": "a.txt", "id": "111", "kind": "Blob"},
                {"name": "b.txt", "id": "222", "kind": "Blob"},
                {"name": "c.txt", "id": "333", "kind": "Blob"},
                {"name": ".noa/policy.toml", "id": policy_blob, "kind": "Blob"},
            ]),
        )
        .await;
        push_head(&db, "feat-x", &moved_tree).await;
        review(&db, number, "carol", ReviewVerdict::Approved).await;

        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let error = body["error"].as_str().unwrap();
        assert!(error.contains("bob requested changes"), "{error}");
        assert_pr_open(&app).await;

        review(&db, number, "bob", ReviewVerdict::Approved).await;
        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "merged");
    }

    /// The merge never lands a weaker policy than the base had: deleting it,
    /// lowering the requirement, or leaving an unreadable one behind is 422
    /// on the tree about to be pinned; raising it, or adding one to a base
    /// that required nothing, is fine.
    #[tokio::test]
    async fn test_a_merge_never_lands_a_weaker_policy_than_the_base() {
        // The PR deletes the policy (delete-vs-untouched drops it): the base
        // required 1, the merged tree has none.
        let (_tmp, db, app) = make_app().await;
        let number = seed_open_pr_with_base_policy(&app, &db, GATE_POLICY, Some("")).await;
        review(&db, number, "bob", ReviewVerdict::Approved).await;
        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            body["error"],
            "merge blocked: this merge would weaken .noa/policy.toml (required_approvals 1 -> 0)"
        );
        assert_pr_open(&app).await;

        // The PR lowers it from 1 to 0.
        let (_tmp, db, app) = make_app().await;
        let number = seed_open_pr_with_base_policy(
            &app,
            &db,
            GATE_POLICY,
            Some("[merge]\nrequired_approvals = 0\n"),
        )
        .await;
        review(&db, number, "bob", ReviewVerdict::Approved).await;
        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            body["error"],
            "merge blocked: this merge would weaken .noa/policy.toml (required_approvals 1 -> 0)"
        );
        assert_pr_open(&app).await;

        // The PR leaves an unreadable policy behind.
        let (_tmp, db, app) = make_app().await;
        let number = seed_open_pr_with_base_policy(
            &app,
            &db,
            GATE_POLICY,
            Some("[merge\nrequired_approvals = 1\n"),
        )
        .await;
        review(&db, number, "bob", ReviewVerdict::Approved).await;
        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            body["error"],
            "merge blocked: this merge would weaken .noa/policy.toml (the merged policy is unreadable: TOML parse error at line 1, column 7: unclosed table, expected `]` (.noa/policy.toml on the merged tree))"
        );

        // Raising the requirement is not weakening.
        let (_tmp, db, app) = make_app().await;
        let number = seed_open_pr_with_base_policy(
            &app,
            &db,
            GATE_POLICY,
            Some("[merge]\nrequired_approvals = 2\n"),
        )
        .await;
        review(&db, number, "bob", ReviewVerdict::Approved).await;
        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "merged");

        /// Record a `kind = "verify"` run for a tree hash straight in the
        /// registry: the claim the verify gate looks for. Which route records
        /// it is not what these tests test.
        /// The tree hash the head workspace currently points at.
        async fn workspaces_head_tree(app: &Router, db: &Arc<redb::Database>) -> String {
            let _ = app;
            let state = AppState::new(Arc::clone(db));
            let ws = state
                .workspace_manager()
                .unwrap()
                .get("feat-x")
                .await
                .unwrap()
                .unwrap();
            let snap = state.snapshot_store().unwrap().get(&ws.head).await.unwrap();
            snap.tree_hash
        }
        async fn claim_verify(db: &Arc<redb::Database>, pr: u64, head: &str) {
            let state = AppState::new(Arc::clone(db));
            let repo = state.pr_store.get(pr).await.unwrap().unwrap().repo;
            state
                .run_registry
                .record(crate::server::run_registry::RunRecord {
                    repo: repo.to_string(),
                    number: 0,
                    head_sha: head.to_string(),
                    kind: "verify".to_string(),
                    status: "success".to_string(),
                    actor: "verify-bot".to_string(),
                    started_us: 1,
                    finished_us: Some(2),
                    log_ref: None,
                    summary: None,
                })
                .await
                .unwrap();
        }
        // A base with no requirement grants nothing to weaken: a PR that
        // ADDS one merges (and the new one governs the next merge).
        let (_tmp, db, app) = make_app().await;
        seed_open_pr_with_base_policy(
            &app,
            &db,
            "[merge]\nrequire_verify_claim = false\n",
            Some("[merge]\nrequired_approvals = 1\n"),
        )
        .await;
        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "merged");

        // Deleting an ALL-DEFAULT [merge] section is not a weakening: a
        // missing table and a vacuous one leave the same guards off, so the
        // merge proceeds.
        let (_tmp, db, app) = make_app().await;
        seed_open_pr_with_base_policy(
            &app,
            &db,
            "[merge]\nrequired_approvals = 0\nrequire_verify_claim = false\n",
            Some(""),
        )
        .await;
        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "merged");

        // Dropping the verify-claim guard while the approval count stands is a
        // weakening all the same, and the reason names that field.
        let (_tmp, db, app) = make_app().await;
        let number = seed_open_pr_with_base_policy(
            &app,
            &db,
            "[merge]\nrequired_approvals = 1\nrequire_verify_claim = true\n",
            Some("[merge]\nrequired_approvals = 1\nrequire_verify_claim = false\n"),
        )
        .await;
        review(&db, number, "bob", ReviewVerdict::Approved).await;
        // The verify guard is ON in the base, so the claim must exist or the
        // merge stops on THAT gate before the policy comparison is reached.
        let head_tree = workspaces_head_tree(&app, &db).await;
        claim_verify(&db, number, &head_tree).await;
        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            body["error"],
            "merge blocked: this merge would weaken .noa/policy.toml (require_verify_claim true -> false)"
        );

        // The guard must run whenever the base DECLARES a [merge] table, not
        // only when an approval count is in force: a base with no review gate
        // but a verify guard still loses something when the PR drops it.
        let (_tmp, db, app) = make_app().await;
        let number = seed_open_pr_with_base_policy(
            &app,
            &db,
            "[merge]\nrequired_approvals = 0\nrequire_verify_claim = true\n",
            Some("[merge]\nrequired_approvals = 0\nrequire_verify_claim = false\n"),
        )
        .await;
        let head_tree = workspaces_head_tree(&app, &db).await;
        claim_verify(&db, number, &head_tree).await;
        let (status, body) = merge(&app).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            body["error"],
            "merge blocked: this merge would weaken .noa/policy.toml (require_verify_claim true -> false)"
        );
    }
}
