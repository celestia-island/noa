//! One-time WebSocket tickets — the credential carriage L14663 retired.
//!
//! A browser cannot set headers on a WebSocket dial, so the RPC WebSocket
//! tier used to carry the bearer in the URL (`/api/rpc?token=<bearer>`),
//! where the reverse proxy's access log would record it (ledger L14663). A
//! ticket replaces that carriage:
//!
//! 1. the browser POSTs `/api/auth/rpc-ticket` with `Authorization: Bearer`
//!    (the HTTP lane always had the header) and receives an opaque ticket;
//! 2. it dials the WebSocket with `?ticket=<ticket>` instead of the token;
//! 3. the RPC auth hook SPENDS the ticket — once, within its TTL — and the
//!    identity it was minted for becomes the connection's identity.
//!
//! The URL a proxy logs now carries a single-use, 30-second credential whose
//! replay is worthless; the bearer itself never leaves a header. Nothing is
//! persisted (a restart drops in-flight tickets: the browser simply mints a
//! new one), and the store is bounded like the relay attempt store (oldest
//! evicted past the cap, never a refusal — a flood cannot lock a visitor out).
//!
//! Compatibility: the bearer query form (`?token=`) and the header keep
//! working unchanged, so a not-yet-updated console, a CLI, and an older
//! proxy all keep connecting during the rollout; the ticket is additive.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::{extract::State, response::IntoResponse};
use serde::Serialize;

use crate::server::handlers::AppState;

use crate::server::user_registry::Identity;

/// How long a minted ticket may be spent.
pub const TICKET_TTL_SECS: u64 = 30;

/// The mint route's path, as the bearer middleware exempts it by exact
/// match (see `server::auth_middleware`): minting writes nothing and a
/// reader needs a ticket to open the RPC WebSocket at all.
pub const RPC_TICKET_PATH: &str = "/api/auth/rpc-ticket";

/// Upper bound on live (minted, unspent) tickets.
pub const MAX_TICKETS: usize = 4096;

/// One minted ticket: who it was for and until when.
#[derive(Debug)]
struct Ticket {
    identity: Identity,
    expires_at: std::time::Instant,
}

/// The in-memory ticket store. Every operation is O(1) on a HashMap behind
/// one Mutex; nothing here ever awaits.
#[derive(Debug, Default)]
pub struct RpcTickets {
    tickets: Mutex<HashMap<String, Ticket>>,
}

impl RpcTickets {
    /// Mint a ticket for `identity`, valid for [`TICKET_TTL_SECS`].
    ///
    /// # Errors
    ///
    /// Only when OS entropy is unavailable (then no ticket can be unguessable).
    pub fn mint(&self, identity: Identity) -> anyhow::Result<String> {
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).map_err(|e| anyhow::anyhow!("entropy unavailable: {e}"))?;
        let ticket = hex::encode(raw);
        let mut map = self.lock();
        // Make room before inserting so the map never exceeds the cap: drop
        // whatever already expired, then — if a flood of live tickets filled
        // it — the one that expires soonest.
        if map.len() >= MAX_TICKETS {
            let now = std::time::Instant::now();
            map.retain(|_, t| t.expires_at > now);
            if map.len() >= MAX_TICKETS {
                let oldest = map
                    .iter()
                    .min_by_key(|(_, t)| t.expires_at)
                    .map(|(k, _)| k.clone());
                if let Some(oldest) = oldest {
                    map.remove(&oldest);
                }
            }
        }
        map.insert(
            ticket.clone(),
            Ticket {
                identity,
                expires_at: std::time::Instant::now()
                    + std::time::Duration::from_secs(TICKET_TTL_SECS),
            },
        );
        Ok(ticket)
    }

    /// Spend `ticket`: the identity it was minted for, or `None` when the
    /// ticket is unknown, already spent, or past its TTL. A spent ticket is
    /// removed under the same lock, so two concurrent dials with one ticket
    /// resolve to at most ONE identity.
    pub fn spend(&self, ticket: &str) -> Option<Identity> {
        if ticket.is_empty() {
            return None;
        }
        let mut map = self.lock();
        let now = std::time::Instant::now();
        match map.remove(ticket) {
            Some(t) if t.expires_at > now => Some(t.identity),
            _ => {
                map.retain(|_, t| t.expires_at > now);
                None
            }
        }
    }

    /// How many tickets are live (cap diagnostics and the test that pins it).
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock()
            .values()
            .filter(|t| t.expires_at > std::time::Instant::now())
            .count()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Ticket>> {
        // A poisoned lock is a dead store, replaced rather than propagated:
        // a lost in-flight ticket costs the browser one re-mint, nothing else.
        self.tickets.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The mint route's reply.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/rpc_ticket.ts")]
pub struct RpcTicket {
    /// The opaque ticket to dial the WebSocket with (`?ticket=`).
    pub ticket: String,
    /// Seconds the ticket stays spendable — a JSON number on the wire, as
    /// every integer in the family's generated bindings is.
    #[ts(type = "number")]
    pub expires_in: u64,
}

/// The ticket query parameter, read ONLY on a WebSocket upgrade (the same
/// gate as the bearer query form — a plain POST never carries one).
pub fn upgrade_ticket(headers: &axum::http::HeaderMap, uri: &axum::http::Uri) -> Option<String> {
    if !crate::server::rpc::is_websocket_upgrade_public(headers) {
        return None;
    }
    uri.query()?.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == "ticket" && !value.is_empty()).then(|| value.to_owned())
    })
}

/// A shared handle, as `AppState` carries it.
pub type Shared = Arc<RpcTickets>;

/// A fresh empty store.
#[must_use]
pub fn new_shared() -> Shared {
    Arc::new(RpcTickets::default())
}

/// `POST /api/auth/rpc-ticket` — mint a ticket for the identity the bearer
/// layer resolved. Mounted INSIDE the bearer layer on purpose: the ticket
/// carries exactly the identity the middleware authenticated, so a ticket
/// can never be minted for someone else. Any authenticated role may mint
/// one (reading over the WebSocket needs one too).
///
/// Answers [`RpcTicket`]; the one failure is entropy, which is a 500.
pub async fn mint_route(
    State(state): axum::extract::State<AppState>,
    req: axum::extract::Request,
) -> axum::response::Response {
    let Some(identity) = req.extensions().get::<Identity>().cloned() else {
        // Unreachable under the bearer layer (the middleware inserts the
        // identity or answers 401 first); kept fail-closed regardless.
        return axum::http::StatusCode::UNAUTHORIZED.into_response();
    };
    match state.rpc_tickets.mint(identity) {
        Ok(ticket) => axum::Json(RpcTicket {
            ticket,
            expires_in: TICKET_TTL_SECS,
        })
        .into_response(),
        Err(error) => {
            tracing::error!(error = %error, "rpc ticket could not be minted");
            axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::extract::Request;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use tower::ServiceExt;

    /// The state behind `app()`, for tests that mount their own routes.
    fn app_state() -> (tempfile::TempDir, AppState) {
        let tmp = tempfile::TempDir::new().expect("tmp");
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("t.redb"))
                .expect("db"),
        );
        let state = AppState::new(db).with_api_token("bootstrap-token".to_string());
        (tmp, state)
    }

    /// The mounted routes with a scratch redb (a TempDir file — redb has no
    /// in-memory builder) and the bootstrap token.
    fn app() -> (tempfile::TempDir, axum::Router) {
        let (tmp, state) = app_state();
        let router = crate::server::router(state);
        (tmp, router)
    }

    #[tokio::test]
    async fn the_mint_route_answers_a_ticket_under_the_bearer_layer() {
        let (_tmp, app) = app();
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/auth/rpc-ticket")
                    .header("Authorization", "Bearer bootstrap-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(doc["ticket"].as_str().map(str::len), Some(64));
        assert_eq!(doc["expires_in"], TICKET_TTL_SECS);
    }

    /// A READER may mint (the WebSocket is how a reader reads at all): the
    /// route is exempt from the write gate by exact path, while the
    /// unauthenticated 401 and the reader's 403 on a real write both stand.
    #[tokio::test]
    async fn a_reader_mints_a_ticket_but_still_cannot_write() {
        let (_tmp, app) = app();
        // Register a reader through the admin surface (the bootstrap token
        // is admin), keep its one-time token.
        let minted = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/users")
                    .header("Authorization", "Bearer bootstrap-token")
                    .header("Content-Type", "application/json")
                    .body(Body::from(r#"{"name":"reader-one","role":"reader"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(minted.status(), StatusCode::CREATED);
        let bytes = axum::body::to_bytes(minted.into_body(), usize::MAX)
            .await
            .unwrap();
        let reader_token = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["token"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(!reader_token.is_empty());

        // The reader mints a ticket: 200 with a ticket for THAT identity.
        let mint = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(RPC_TICKET_PATH)
                    .header("Authorization", format!("Bearer {reader_token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(mint.status(), StatusCode::OK, "a reader may mint a ticket");
        let bytes = axum::body::to_bytes(mint.into_body(), usize::MAX)
            .await
            .unwrap();
        let ticket = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["ticket"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(ticket.len(), 64);

        // The SAME reader on a real write (another user row) is still 403.
        let forbidden = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/users")
                    .header("Authorization", format!("Bearer {reader_token}"))
                    .header("Content-Type", "application/json")
                    .body(Body::from(r#"{"name":"reader-two","role":"reader"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        // MUT:w935-reader-mint-only — widening the exemption to a prefix
        // (`/api/auth/`) or dropping the `!identity.can_write()` arm turns
        // this 403 into a 201 and goes red.
        assert_eq!(
            forbidden.status(),
            StatusCode::FORBIDDEN,
            "the reader still cannot write"
        );
    }

    /// The write gate's ticket-mint exemption is by EXACT path. Built as a
    /// bare router (the middleware over two POST routes under `/api/auth/`)
    /// so a reader's verdict is read per route: 200 on the mint, 403 on the
    /// sibling — a prefix exemption would turn the sibling into a 200.
    #[tokio::test]
    async fn the_write_gate_exempts_only_the_exact_mint_path() {
        use axum::{routing::post, Router};
        let (_tmp, state) = app_state();
        let registry = state.user_registry.clone_for_tests();
        let router: Router = Router::new()
            .route(RPC_TICKET_PATH, post(|| async { StatusCode::OK }))
            .route("/api/auth/other", post(|| async { StatusCode::OK }))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                crate::server::auth_middleware_for_tests,
            ))
            .with_state(state);
        // Register a reader (admin bootstrap mints it).
        let row = registry.mint("reader-gate", "reader", None).await.unwrap();
        let reader = row.raw_token;
        let call = |path: &'static str, token: String| {
            let router = router.clone();
            async move {
                router
                    .oneshot(
                        Request::builder()
                            .method("POST")
                            .uri(path)
                            .header("Authorization", format!("Bearer {token}"))
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap()
                    .status()
            }
        };
        assert_eq!(
            call(RPC_TICKET_PATH, reader.clone()).await,
            StatusCode::OK,
            "the reader mints"
        );
        // MUT:w935-exact-mint-path — a prefix exemption (`/api/auth/`)
        // makes this sibling 200 and goes red.
        assert_eq!(
            call("/api/auth/other", reader).await,
            StatusCode::FORBIDDEN,
            "the sibling POST under /api/auth/ is an ordinary write for a reader"
        );
    }
    /// The exemption is by EXACT path: a POST one segment off the mint
    /// route is no route at all (404) and is never treated as the mint —
    /// the ordinary write gate still applies to every real write route (the
    /// reader's 403 is pinned by `a_reader_mints_a_ticket_but_still_cannot_write`).
    #[tokio::test]
    async fn the_ticket_mint_exemption_is_by_exact_path() {
        let (_tmp, app) = app();
        let near_miss = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/auth/rpc-ticket/extra")
                    .header("Authorization", "Bearer bootstrap-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        // Even as admin: the sibling path is not the mint route (no ticket).
        // MUT:w935-exact-path — a prefix match (`/api/auth/`) would still
        // be no route, so this pins the ROUTE, while the reader test above
        // pins that the GATE did not widen.
        assert_eq!(
            near_miss.status(),
            StatusCode::NOT_FOUND,
            "{:?}",
            near_miss.status()
        );
    }

    #[tokio::test]
    async fn the_mint_route_is_behind_the_bearer_layer() {
        let (_tmp, app) = app();
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/auth/rpc-ticket")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "no credential, no ticket"
        );
    }

    fn id(name: &str) -> Identity {
        Identity {
            name: name.into(),
            role: "operator".into(),
        }
    }

    #[test]
    fn a_ticket_spends_exactly_once_for_its_identity() {
        let s = RpcTickets::default();
        let t = s.mint(id("ada")).unwrap();
        assert_eq!(t.len(), 64, "256 bits of hex, like a registry token");
        assert_eq!(s.spend(&t).map(|i| i.name), Some("ada".into()));
        assert_eq!(
            s.spend(&t).map(|i| i.name),
            None,
            "spent: a replay resolves to nobody"
        );
        assert!(s.is_empty());
    }

    #[test]
    fn an_unknown_or_blank_ticket_is_nobody() {
        let s = RpcTickets::default();
        assert_eq!(s.spend("never-minted").map(|i| i.name), None);
        assert_eq!(s.spend("").map(|i| i.name), None);
    }

    #[test]
    fn tickets_are_independent_and_the_cap_evicts_oldest_not_newest() {
        let s = RpcTickets::default();
        let first = s.mint(id("first")).unwrap();
        for i in 0..MAX_TICKETS {
            s.mint(id(&format!("u{i}"))).unwrap();
        }
        assert!(s.len() <= MAX_TICKETS);
        // The flood evicted the OLDEST (first); a fresh mint still spends.
        assert_eq!(s.spend(&first).map(|i| i.name), None);
        let fresh = s.mint(id("fresh")).unwrap();
        assert_eq!(s.spend(&fresh).map(|i| i.name), Some("fresh".into()));
    }

    #[test]
    fn an_expired_ticket_is_nobody() {
        let s = RpcTickets::default();
        let t = s.mint(id("ada")).unwrap();
        // Force the expiry into the past.
        {
            let mut map = s.lock();
            map.get_mut(&t).unwrap().expires_at =
                std::time::Instant::now() - std::time::Duration::from_secs(1);
        }
        assert_eq!(s.spend(&t).map(|i| i.name), None);
        assert!(s.is_empty(), "the sweep drops it");
    }

    #[test]
    fn the_upgrade_ticket_is_read_only_on_a_websocket_upgrade() {
        use axum::http::{header, HeaderMap, Uri};
        let uri: Uri = "/api/rpc?ticket=abc&x=1".parse().unwrap();
        let mut plain = HeaderMap::new();
        assert_eq!(
            upgrade_ticket(&plain, &uri),
            None,
            "a plain GET carries no ticket"
        );
        plain.insert(header::UPGRADE, "websocket".parse().unwrap());
        assert_eq!(upgrade_ticket(&plain, &uri).as_deref(), Some("abc"));
        let no_ticket: Uri = "/api/rpc?token=abc".parse().unwrap();
        assert_eq!(upgrade_ticket(&plain, &no_ticket), None);
    }
}
