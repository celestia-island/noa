//! PLANA service-profile RPC surface for noa-server.
//!
//! Mounts the existing axum handlers as strict JSON-RPC methods on
//! [RPC_PATH] through plana-rpc-server: the WebSocket upgrade and the HTTP
//! POST fallback share ONE method map, exactly as the service profile
//! specifies. Every method REPLAYS the pub async fn handler it shares with
//! /api/v1 (fabricating the State / Path / Query / Json extractors that
//! handler already takes), so noa's business logic keeps exactly one
//! implementation: REST stays the compatibility transport, this lane is the
//! console's.
//!
//! Method map. Params are always ONE named object, results are the handler's
//! JSON body verbatim, and the capability column is the RPC twin of the REST
//! role matrix enforced by auth_middleware in this module's parent:
//!
//! | Method | HTTP twin | Capability |
//! |---|---|---|
//! | system.health | GET /api/health | read |
//! | repos.list | GET /api/v1/repos | read |
//! | repos.get | GET /api/v1/repos/{name} | read |
//! | repos.register | POST /api/v1/repos | write |
//! | prs.list | GET /api/v1/prs | read |
//! | prs.get | GET /api/v1/prs/{number} | read |
//! | prs.create | POST /api/v1/prs | write |
//! | prs.merge | POST /api/v1/prs/{number}/merge | write |
//! | prs.close | POST /api/v1/prs/{number}/close | write |
//! | snapshots.list | GET /api/v1/snapshots | read |
//! | workspaces.list | GET /api/v1/workspaces | read |
//! | runs.list | GET /api/v1/repos/{name}/runs | read |
//! | mirror.jobs.list | GET /api/v1/mirror/jobs | read |
//! | github.config | GET /api/v1/github/config | read |
//! | github.installations | GET /api/v1/github/installations | read |
//! | users.list | GET /api/v1/users | admin |
//!
//! Deliberately NOT exposed: github.token (it mints a live GitHub
//! credential; that blast radius stays on the HTTP lane) and admin.export
//! (its deferred-op UX is undecided, and the profile forbids pretending a
//! minutes-long copy fits a dispatch window).
//!
//! Auth: the same two credentials the REST lane accepts, carried either as
//! Authorization: Bearer <token> or as the token query parameter -- a browser
//! WebSocket cannot set a header, and the fleet client appends the token to
//! the dial URL. The resolved identity rides the connection as [NoaIdentity];
//! [required_capability] decides per method, and it is deliberately total: an
//! unknown name falls back to the most restricted capability instead of
//! inheriting whatever a neighbour had.
//!
//! The generated TypeScript contract for these types lives under
//! packages/webui/src/bindings (ts-rs). That directory is a build artifact:
//! it is produced by cargo test and never hand edited.

use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, Request as HttpRequest, StatusCode, Uri},
    response::{IntoResponse, Response},
    Json,
};
use plana::jsonrpc::{error_codes, JsonRpcError};
use plana_rpc_server::{
    AuthContext, BroadcastHub, DeferredOps, PendingOps, Principal, RpcRequestCtx, RpcServer,
    RpcServerConfig, WireMetrics,
};

use super::{
    constant_time_eq, github_broker,
    handlers::{self, AppState, PaginationParams},
    health, mirror,
    pr_handlers::{self, CreatePrBody, ListPrsParams, MergePrBody},
    repo_registry::{self, RegisterRepoBody},
    run_registry::{self, ListRunsParams},
    user_registry::{self, Identity},
};

/// The path the WS upgrade and the HTTP POST fallback share. It is also the
/// default rpcPath of the fleet RPC client, so a client needs no
/// configuration.
pub const RPC_PATH: &str = "/api/rpc";

/// The largest handler body this lane will buffer before mapping it to a JSON
/// value: the profile's default `max_message_bytes` (4 MiB). A body past
/// it could never fit a reply message anyway, and control-plane JSON is far
/// smaller — bulk artifact payloads stay on /api/v1 (blobs are not RPC
/// material). A body that cannot be read whole is an ERROR, never a
/// silently truncated result.
const MAX_REPLAY_BODY: usize = 4 * 1024 * 1024;

/// The connection identity established by the auth hook.
///
/// It wraps the same Identity the REST middleware inserts into request
/// extensions, so both transports agree on names, roles and the
/// can_read / can_write / can_admin ladder.
#[derive(Clone)]
pub struct NoaIdentity(pub Arc<Identity>);

/// The capability one RPC method requires. Read is the floor for any
/// authenticated identity, Write is operator-or-admin, Admin is admin only --
/// the same three tiers the REST role matrix uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    /// Any authenticated identity (every role can read).
    Read,
    /// operator or admin.
    Write,
    /// admin only.
    Admin,
}

impl Capability {
    fn allows(self, identity: &Identity) -> bool {
        match self {
            Capability::Read => identity.can_read(),
            Capability::Write => identity.can_write(),
            Capability::Admin => identity.can_admin(),
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Capability::Read => "read",
            Capability::Write => "write",
            Capability::Admin => "admin",
        }
    }
}

/// Every method this server registers, with the capability it requires.
///
/// ONE source for both the guard and the documentation table above. The
/// dispatcher's own built-in collection methods (op.*, event.*, ops.*) are
/// not listed on purpose; see [required_capability].
pub const METHOD_TABLE: [(&str, Capability); 16] = [
    ("system.health", Capability::Read),
    ("repos.list", Capability::Read),
    ("repos.get", Capability::Read),
    ("repos.register", Capability::Write),
    ("prs.list", Capability::Read),
    ("prs.get", Capability::Read),
    ("prs.create", Capability::Write),
    ("prs.merge", Capability::Write),
    ("prs.close", Capability::Write),
    ("snapshots.list", Capability::Read),
    ("workspaces.list", Capability::Read),
    ("runs.list", Capability::Read),
    ("mirror.jobs.list", Capability::Read),
    ("github.config", Capability::Read),
    ("github.installations", Capability::Read),
    ("users.list", Capability::Admin),
];

/// The capability a method requires. TOTAL by construction: an unknown name
/// (op.status, event.subscribe, a typo, a method a later slice forgot to
/// list) requires Admin, so this table cannot leak access by omission.
pub fn required_capability(method: &str) -> Capability {
    METHOD_TABLE
        .iter()
        .find(|(name, _)| *name == method)
        .map_or(Capability::Admin, |(_, capability)| *capability)
}

/// The mounted /api/rpc router plus the server-global handles a caller may
/// need later.
pub struct RpcMount {
    /// The router to merge on the OUTSIDE of the REST bearer layer.
    pub router: axum::Router,
    /// Handles captured before mount_at consumes the server.
    pub handles: RpcHandles,
}

/// The handles every adopter of the framework collects before mounting.
pub struct RpcHandles {
    /// Dual-read wire counters: legacy_frames is the number a later switch to
    /// strict wire mode is judged by.
    pub wire_metrics: WireMetrics,
    /// The server-global deferred-operation registry (settle work started
    /// outside a dispatch once a slow method lands).
    pub deferred: DeferredOps,
    /// The authoritative op registry behind op.status / op.cancel.
    pub pending: PendingOps,
    /// The broadcast event hub; None because this slice mounts no fan-out.
    pub hub: Option<BroadcastHub>,
}

/// Build the /api/rpc router (WS upgrade + HTTP POST fallback).
///
/// The caller MUST merge [RpcMount::router] after the REST sub-router has
/// taken its auth_middleware layer: an axum layer only covers the routes that
/// already exist, which is what keeps this lane structurally outside the
/// bearer middleware (browser WebSockets authenticate with the token query
/// parameter, and a bearer-only middleware would 401 every one of them).
pub fn mount(state: AppState) -> anyhow::Result<RpcMount> {
    let auth_state = state.clone();
    // Startup configuration, never re-read while running: a service must not
    // change its mind about which frames it accepts mid-flight. A rejected
    // PLANA_RPC_* value FAILS the start — the framework's own rule — instead
    // of silently booting on defaults the operator never asked for.
    let config = RpcServerConfig::from_env()
        .map_err(|e| anyhow::anyhow!("PLANA_RPC_* configuration rejected: {e}"))?;

    let server = RpcServer::builder()
        .config(config)
        .auth(move |headers: &HeaderMap, uri: &Uri| {
            let state = auth_state.clone();
            // Both carriages are the same credential: the header a CLI client
            // can set, and the query parameter a browser WebSocket must use.
            // Extract owned data BEFORE the await -- this hook's future is
            // 'static.
            let presented = headers
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Bearer "))
                .map(|value| value.trim().to_owned())
                .or_else(|| query_token(uri));
            // The rate limit is NOT applied here: this hook sees neither the
            // peer address nor a trustworthy client identity, so a key
            // derived from headers alone would let a caller mint a fresh
            // budget per request (and, with no headers at all, collapse
            // everyone into one bucket). The limiter runs one layer out, on
            // the request, keyed exactly like the REST lane — see
            // `rate_limit_rpc`.
            async move {
                // Parity with the REST middleware, fail closed: an
                // instance without a configured API token accepts no
                // credential at all.
                if state.api_token.is_empty() {
                    tracing::warn!("NOA_API_TOKEN not set - refusing all RPC credentials");
                    return Err(JsonRpcError::new(
                        error_codes::AUTH_ERROR,
                        "this server has no API token configured",
                    ));
                }
                let Some(token) = presented.filter(|token| !token.is_empty()) else {
                    return Err(JsonRpcError::new(
                        error_codes::AUTH_ERROR,
                        "missing credential: send Authorization: Bearer <token> or ?token=<token>",
                    ));
                };
                // The bootstrap token is noa's machine credential; every other
                // token resolves through the user table, constant-time on the
                // hash. An EMPTY configured token must never match an empty
                // presented one -- that would hand the admin identity to an
                // anonymous caller.
                let identity = if !state.api_token.is_empty()
                    && constant_time_eq(token.as_bytes(), state.api_token.as_bytes())
                {
                    Some(Identity::bootstrap())
                } else {
                    state.user_registry.resolve(&token).await
                };
                let Some(identity) = identity else {
                    return Err(JsonRpcError::new(error_codes::AUTH_ERROR, "unknown token"));
                };
                Ok(Arc::new(NoaIdentity(Arc::new(identity))) as AuthContext)
            }
        })
        .principal(|auth: &AuthContext| {
            auth.downcast_ref::<NoaIdentity>()
                .map(|identity| Principal::new(identity.0.name.clone()))
        })
        .guard(|auth: AuthContext, method: &str, _params: &Value| {
            let method = method.to_owned();
            async move {
                let Some(identity) = auth.downcast_ref::<NoaIdentity>() else {
                    return Err(JsonRpcError::new(
                        error_codes::AUTH_ERROR,
                        "authentication required",
                    ));
                };
                let capability = required_capability(&method);
                if capability.allows(&identity.0) {
                    Ok(())
                } else {
                    Err(JsonRpcError::new(
                        error_codes::AUTH_ERROR,
                        format!(
                            "identity '{}' lacks '{}' for {method}",
                            identity.0.name,
                            capability.as_str()
                        ),
                    ))
                }
            }
        })
        .method_ctx("system.health", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    no_params(&ctx.params)?;
                    finish_response(health(State(state)).await.into_response()).await
                }
            }
        })
        .method_ctx("repos.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    no_params(&ctx.params)?;
                    finish_response(repo_registry::list_repos(State(state)).await).await
                }
            }
        })
        .method_ctx("repos.get", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: RepoNameParams = parse_params(ctx.params)?;
                    finish_response(repo_registry::get_repo(State(state), Path(params.name)).await)
                        .await
                }
            }
        })
        .method_ctx("repos.register", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let body: RegisterRepoBody = parse_params(ctx.params)?;
                    // The REST handler takes the raw object because it has two
                    // registration modes and maps their errors itself; hand it
                    // the parsed shape so both lanes validate the same fields.
                    let payload = serde_json::to_value(&body).map_err(|e| {
                        JsonRpcError::internal_error(&format!("repos.register body: {e}"))
                    })?;
                    finish_response(repo_registry::register_repo(State(state), Json(payload)).await)
                        .await
                }
            }
        })
        .method_ctx("prs.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: ListPrsParams = parse_params(ctx.params)?;
                    finish(
                        pr_handlers::list_prs(State(state), Query(params))
                            .await
                            .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        .method_ctx("prs.get", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PrNumberParams = parse_params(ctx.params)?;
                    finish(
                        pr_handlers::get_pr(State(state), Path(params.number))
                            .await
                            .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        .method_ctx("prs.create", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let body: CreatePrBody = parse_params(ctx.params)?;
                    finish(
                        pr_handlers::create_pr(State(state), Json(body))
                            .await
                            .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        .method_ctx("prs.merge", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: MergePrParams = parse_params(ctx.params)?;
                    let body = MergePrBody {
                        squash: params.squash,
                    };
                    finish(
                        pr_handlers::merge_pr(State(state), Path(params.number), Json(body))
                            .await
                            .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        .method_ctx("prs.close", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PrNumberParams = parse_params(ctx.params)?;
                    finish(
                        pr_handlers::close_pr(State(state), Path(params.number))
                            .await
                            .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        .method_ctx("snapshots.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PaginationParams = parse_params(ctx.params)?;
                    finish(
                        handlers::list_snapshots(State(state), Query(params))
                            .await
                            .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        .method_ctx("workspaces.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PaginationParams = parse_params(ctx.params)?;
                    finish(
                        handlers::list_workspaces(State(state), Query(params))
                            .await
                            .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        .method_ctx("runs.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: RunsListParams = parse_params(ctx.params)?;
                    let page = ListRunsParams {
                        limit: params.limit,
                        offset: params.offset,
                    };
                    finish(
                        run_registry::list_runs(State(state), Path(params.repo), Query(page))
                            .await
                            .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        .method_ctx("mirror.jobs.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    no_params(&ctx.params)?;
                    finish(
                        mirror::list_jobs(State(state))
                            .await
                            .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        .method_ctx("github.config", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    no_params(&ctx.params)?;
                    // Already a Json body: the handler answers the explicit
                    // disconnected shape when no broker is configured.
                    Ok(github_broker::config(State(state)).await.0)
                }
            }
        })
        .method_ctx("github.installations", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    no_params(&ctx.params)?;
                    // GitHub's own installation payload, verbatim. The REST
                    // handler answers a BARE status when it refuses (503 with
                    // no bridge configured, 502 when GitHub would not list):
                    // replayed as the same status, so the typed error carries
                    // the HTTP evidence and no fabricated message.
                    match github_broker::installations(State(state)).await {
                        Ok(body) => Ok(body.0),
                        Err(status) => finish_response(status.into_response()).await,
                    }
                }
            }
        })
        .method_ctx("users.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    no_params(&ctx.params)?;
                    // list_users re-checks admin against the identity in the
                    // request extensions (its REST lane contract); replay that
                    // extractor from the connection's identity instead of
                    // re-deriving the projection here.
                    let mut request = HttpRequest::builder()
                        .method("GET")
                        .uri("/api/v1/users")
                        .body(Body::empty())
                        .map_err(|e| {
                            JsonRpcError::internal_error(&format!("users.list request: {e}"))
                        })?;
                    if let Some(identity) = ctx.auth::<NoaIdentity>() {
                        request.extensions_mut().insert((*identity.0).clone());
                    }
                    finish_response(user_registry::list_users(State(state), request).await).await
                }
            }
        })
        .build();

    let handles = RpcHandles {
        wire_metrics: server.wire_metrics(),
        deferred: server.deferred_ops().clone(),
        pending: server.pending_ops(),
        hub: server.hub(),
    };
    Ok(RpcMount {
        // The limiter rides the request, ahead of the upgrade / POST dispatch,
        // keyed by the peer address when the server has one — the same key
        // the REST middleware derives — so both lanes share one budget and a
        // client-supplied proxy header cannot widen it.
        router: server
            .mount_at(RPC_PATH)
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                rate_limit_rpc,
            )),
        handles,
    })
}

/// Rate-limit the RPC lane exactly like the REST middleware: the same key
/// derivation (`rate_limit_key`), the same limiter, hence the same budget.
/// An authentication attempt walks the user table, so this runs before any
/// credential is looked at. A refused request answers HTTP 429 with a
/// JSON-RPC error body, the shape the profile uses for admission refusals.
pub async fn rate_limit_rpc(
    axum::extract::State(state): axum::extract::State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if state
        .rate_limiter
        .check(&crate::server::rate_limit_key(&req))
        .await
    {
        return next.run(req).await;
    }
    // A standalone error object in the legacy envelope: no dispatch has
    // happened, so there is no request id to echo. SERVICE_BUSY is the
    // profile's own code for admission refusals, so a client can tell a
    // throttle from a rejected credential.
    let error = JsonRpcError::new(
        plana_rpc_server::ext_error_codes::SERVICE_BUSY,
        "rate limited: too many requests, retry shortly",
    );
    let body = json!({ "jsonrpc": "2.0", "id": null, "error": error }).to_string();
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        body,
    )
        .into_response()
}

/// repos.get params.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/repo_name_params.ts"
)]
pub struct RepoNameParams {
    /// Repo name, matching ^[a-z0-9][a-z0-9-]{0,63}$.
    pub name: String,
}

/// prs.get / prs.close params.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_number_params.ts"
)]
pub struct PrNumberParams {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
}

/// prs.merge params: the ticket plus the REST merge body's flag.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/merge_pr_params.ts"
)]
pub struct MergePrParams {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// Squash the merge into one parent snapshot instead of two.
    #[serde(default)]
    pub squash: bool,
}

/// runs.list params: which repo's run records to list, plus pagination.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/runs_list_params.ts"
)]
pub struct RunsListParams {
    /// Repo name (the REST twin pins it in the path).
    pub repo: String,
    /// Max rows (default 50, ceiling 1000).
    #[serde(default)]
    #[ts(optional = nullable)]
    pub limit: Option<usize>,
    /// Rows to skip, newest first.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub offset: Option<usize>,
}

/// The token query parameter, when present and non-empty.
fn query_token(uri: &Uri) -> Option<String> {
    uri.query()?.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == "token" && !value.is_empty()).then(|| value.to_owned())
    })
}

/// A method that takes no arguments accepts the three spellings the profile
/// treats as "no params" and refuses everything else.
fn no_params(params: &Value) -> Result<(), JsonRpcError> {
    match params {
        Value::Null => Ok(()),
        Value::Object(map) if map.is_empty() => Ok(()),
        Value::Array(items) if items.is_empty() => Ok(()),
        _ => Err(JsonRpcError::invalid_params(
            "this method takes no arguments",
        )),
    }
}

/// Deserialize the ONE named-params object a call carries.
///
/// null, {} and [] all mean "no arguments"; a non-empty array is refused
/// rather than silently read as empty -- an ignored argument would be a
/// silent wrong answer, and this profile has no positional form.
fn parse_params<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, JsonRpcError> {
    let named = match params {
        Value::Object(map) => Value::Object(map),
        Value::Array(items) if items.is_empty() => json!({}),
        Value::Null => json!({}),
        _ => {
            return Err(JsonRpcError::invalid_params(
                "params must be one named object",
            ))
        }
    };
    serde_json::from_value(named).map_err(|e| JsonRpcError::invalid_params(&e.to_string()))
}

/// Map a handler's HTTP status onto the profile's error codes, keeping the
/// handler's message and the HTTP status as evidence.
fn status_rpc_error(status: StatusCode, body: Value) -> JsonRpcError {
    let code = match status.as_u16() {
        401 | 403 => error_codes::AUTH_ERROR,
        400 | 404 | 409 | 422 => error_codes::INVALID_PARAMS,
        _ => error_codes::INTERNAL_ERROR,
    };
    let message = body
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("request rejected")
        .to_owned();
    JsonRpcError::new(code, message).with_data(json!({
        "http_status": status.as_u16(),
        // A conflicted merge reports the colliding paths at the top level of
        // its REST body; carry them so an RPC client can show them too.
        "conflicts": body.get("conflicts").cloned().unwrap_or(Value::Null),
    }))
}

/// Turn an axum handler's Response into the RPC result shape: a success body
/// passes through verbatim, an error status becomes a structured JSON-RPC
/// error.
async fn finish_response(response: Response) -> Result<Value, JsonRpcError> {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), MAX_REPLAY_BODY)
        .await
        .map_err(|error| {
            JsonRpcError::new(
                error_codes::INTERNAL_ERROR,
                format!("handler body could not be read whole: {error}"),
            )
        })?;
    // A 204 (or any empty success) answers `null`; anything else must be
    // JSON, or the handler and this lane disagree about the wire and the
    // caller must hear that rather than a fabricated empty result.
    let body: Value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).map_err(|error| {
            JsonRpcError::new(
                error_codes::INTERNAL_ERROR,
                format!("handler body was not JSON: {error}"),
            )
        })?
    };
    if status.is_success() {
        Ok(body)
    } else {
        Err(status_rpc_error(status, body))
    }
}

/// [finish_response] for handlers that answer
/// Result<_, (StatusCode, Json<E>)> -- the extractor-level error shape every
/// noa handler uses.
async fn finish<E>(outcome: Result<Response, (StatusCode, Json<E>)>) -> Result<Value, JsonRpcError>
where
    E: serde::Serialize,
{
    match outcome {
        Ok(response) => finish_response(response).await,
        Err((status, body)) => Err(status_rpc_error(
            status,
            serde_json::to_value(body.0).unwrap_or(Value::Null),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::router_with_rpc;
    use axum::extract::ConnectInfo;
    use axum::Router;
    use serde_json::Value as JsonValue;
    use std::net::SocketAddr;
    use tower::ServiceExt;

    const TOKEN: &str = "test-token-rpc";

    /// REST + /api/health + /api/rpc over one temp redb, plus a READER
    /// credential created in that same database.
    async fn service() -> (tempfile::TempDir, Router, String) {
        let _ = tracing_subscriber::fmt().try_init();
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("rpc.redb"))
                .unwrap(),
        );
        let state = AppState::new(db).with_api_token(TOKEN.to_string());
        let (_entry, reader_token) = state
            .user_registry
            .create("viewer", "reader")
            .await
            .unwrap();
        let (app, _mount) = router_with_rpc(state).unwrap();
        (tmp, app, reader_token)
    }

    fn call(method: &str, params: JsonValue) -> String {
        json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string()
    }

    /// POST one legacy-dialect call, optionally with a bearer header.
    async fn post(
        app: &Router,
        uri: &str,
        body: String,
        bearer: Option<&str>,
    ) -> (StatusCode, JsonValue) {
        let mut builder = HttpRequest::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(token) = bearer {
            builder = builder.header("authorization", format!("Bearer {token}"));
        }
        let response = app
            .clone()
            .oneshot(builder.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(JsonValue::Null),
        )
    }

    async fn get(app: &Router, uri: &str) -> StatusCode {
        app.clone()
            .oneshot(
                HttpRequest::builder()
                    .method("GET")
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
    }

    #[tokio::test]
    async fn system_health_answers_over_the_post_lane_with_a_bearer() {
        let (_tmp, app, _reader) = service().await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("system.health", json!({})),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["result"]["status"], "ok");
        assert_eq!(body["result"]["service"], "noa-server");
    }

    #[tokio::test]
    async fn a_call_without_credentials_is_http_401() {
        let (_tmp, app, _reader) = service().await;
        let (status, body) = post(&app, RPC_PATH, call("system.health", json!({})), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"]["code"], error_codes::AUTH_ERROR);
    }

    #[tokio::test]
    async fn the_query_token_is_equivalent_to_the_bearer_on_post() {
        let (_tmp, app, _reader) = service().await;
        let uri = format!("{RPC_PATH}?token={TOKEN}");
        let (status, body) = post(&app, &uri, call("system.health", json!({})), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["result"]["status"], "ok");
    }

    #[tokio::test]
    async fn prs_list_returns_the_array_shape() {
        let (_tmp, app, _reader) = service().await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.list", json!({"limit": 10})),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["result"].is_array(), "prs.list result: {body}");
    }

    #[tokio::test]
    async fn a_reader_is_refused_a_write_method_by_the_guard() {
        let (_tmp, app, reader) = service().await;
        // The reader can read...
        let (status, body) = post(&app, RPC_PATH, call("prs.list", json!({})), Some(&reader)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["result"].is_array(), "reader prs.list: {body}");
        // ...but a write is refused with the fleet auth error, before the
        // handler is reached.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("repos.register", json!({"name": "viewer-repo"})),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["error"]["code"],
            error_codes::AUTH_ERROR,
            "guard: {body}"
        );
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("lacks"),
            "message: {body}"
        );
    }

    #[tokio::test]
    async fn an_unknown_method_is_minus_32601() {
        let (_tmp, app, _reader) = service().await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("noa.does.not.exist", json!({})),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["error"]["code"], error_codes::METHOD_NOT_FOUND);
    }

    #[tokio::test]
    async fn health_and_rpc_sit_outside_the_bearer_middleware() {
        let (_tmp, app, _reader) = service().await;
        // The probe answers without a credential (load balancers have none)...
        assert_eq!(get(&app, "/api/health").await, StatusCode::OK);
        // ...while the REST surface behind the middleware still demands one.
        assert_eq!(get(&app, "/api/v1/prs").await, StatusCode::UNAUTHORIZED);
        // The RPC lane does the same, gated by its own auth hook.
        let (status, _body) = post(&app, RPC_PATH, call("prs.list", json!({})), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn the_capability_table_covers_every_method_and_fails_closed() {
        // No duplicate names: a duplicate would silently shadow a capability.
        let mut names: Vec<&str> = METHOD_TABLE.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        let unique = names.len();
        names.dedup();
        assert_eq!(names.len(), unique, "duplicate method in METHOD_TABLE");
        // The two methods with a documented blast radius stay out.
        assert!(!names.contains(&"github.token"));
        assert!(!names.contains(&"admin.export"));
        // Unknown names -- including the framework's own built-ins -- require
        // the most restricted capability.
        for method in ["op.status", "event.subscribe", "prs.lete", ""] {
            assert_eq!(required_capability(method), Capability::Admin, "{method}");
        }
        assert_eq!(required_capability("prs.list"), Capability::Read);
        assert_eq!(required_capability("prs.create"), Capability::Write);
        assert_eq!(required_capability("users.list"), Capability::Admin);
    }

    /// A caller cannot widen its budget by rotating proxy headers: the key
    /// is the peer address the server observed, exactly as the REST lane
    /// derives it, so both requests below land in ONE bucket.
    #[tokio::test]
    async fn rotating_proxy_headers_do_not_mint_fresh_rate_budgets() {
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("rpc.redb"))
                .unwrap(),
        );
        let state = AppState::new(db)
            .with_api_token(TOKEN.to_string())
            .with_rate_limit(1, 60);
        let (app, _mount) = router_with_rpc(state).unwrap();
        let peer = SocketAddr::from(([127, 0, 0, 1], 40000));
        let send = |forwarded: &'static str| {
            let mut builder = HttpRequest::builder()
                .method("POST")
                .uri(RPC_PATH)
                .header("content-type", "application/json")
                .header("x-forwarded-for", forwarded)
                .header("authorization", format!("Bearer {TOKEN}"));
            builder = builder.extension(ConnectInfo(peer));
            builder
        };
        let first = app
            .clone()
            .oneshot(
                send("203.0.113.1")
                    .body(Body::from(call("system.health", json!({}))))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        let second = app
            .clone()
            .oneshot(
                send("203.0.113.2")
                    .body(Body::from(call("system.health", json!({}))))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(second.status(), StatusCode::TOO_MANY_REQUESTS);
        let bytes = axum::body::to_bytes(second.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: JsonValue = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            body["error"]["code"],
            plana_rpc_server::ext_error_codes::SERVICE_BUSY
        );
    }

    /// A handler that rejects at the extractor level (400 from a bad limit)
    /// must surface as a TYPED RPC error carrying the HTTP status — never as
    /// a fabricated success.
    #[tokio::test]
    async fn a_replayed_extractor_error_is_a_typed_rpc_error() {
        let (_tmp, app, _reader) = service().await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("snapshots.list", json!({ "limit": 0 })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS);
        assert_eq!(body["error"]["data"]["http_status"], 400);
        assert!(body.get("result").is_none());
    }

    /// The table is not just "some" methods: it is exactly the console's
    /// surface, by name, so dropping one (fail-closed to admin) is caught.
    #[test]
    fn the_table_names_exactly_the_console_surface() {
        let mut names: Vec<&str> = METHOD_TABLE.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        let mut expected = [
            "system.health",
            "repos.list",
            "repos.get",
            "repos.register",
            "prs.list",
            "prs.get",
            "prs.create",
            "prs.merge",
            "prs.close",
            "snapshots.list",
            "workspaces.list",
            "users.list",
            "runs.list",
            "mirror.jobs.list",
            "github.config",
            "github.installations",
        ];
        expected.sort_unstable();
        assert_eq!(names, expected);
    }

    /// The console's GitHub bridge page reads the installation list over
    /// RPC; a server without a broker must hear the handler's own 503 as a
    /// typed error carrying the status, never as a success or a transport
    /// failure.
    #[tokio::test]
    async fn github_installations_without_a_bridge_is_a_typed_503() {
        let (_tmp, app, reader) = service().await;
        // Read capability: a reader reaches the handler (the REST lane lets
        // any authenticated identity list installations too).
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("github.installations", json!({})),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["error"]["code"], error_codes::INTERNAL_ERROR);
        assert_eq!(body["error"]["data"]["http_status"], 503);
        assert!(body.get("result").is_none());
    }

    /// The generated contract is whole and numeric: every binding file is
    /// re-exported by the barrel, and no i64/u64 leaked ts-rs's `bigint`
    /// default (JSON numbers are `number` on the wire).
    #[test]
    fn every_generated_binding_is_exported_and_stays_numeric() {
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/webui/src/bindings");
        let barrel = std::fs::read_to_string(dir.join("index.ts")).unwrap();
        let mut files: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .filter(|name| name.ends_with(".ts") && name != "index.ts")
            .collect();
        files.sort();
        assert!(files.len() >= 17, "bindings missing: {files:?}");
        for file in &files {
            let stem = file.trim_end_matches(".ts");
            assert!(
                barrel.contains(&format!("./{stem}")),
                "index.ts does not re-export {file}"
            );
            let source = std::fs::read_to_string(dir.join(file)).unwrap();
            assert!(!source.contains("bigint"), "{file} leaks a bigint");
        }
    }
}
