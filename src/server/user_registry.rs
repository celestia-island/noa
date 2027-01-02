//! User registry (W2c slice 1) — per-user tokens with roles, replacing the
//! single all-admin `NOA_API_TOKEN` as the primary identity surface.
//!
//! Design:
//! - `users` redb table: user name → { token_sha256, role, created_us }.
//!   The RAW token is returned exactly once at creation and never stored.
//! - `NOA_API_TOKEN` remains a bootstrap admin identity (the "root"
//!   operator), so an empty user table is still a working server.
//! - Roles: `admin` (everything incl. user management), `operator`
//!   (write routes: mirror jobs, PRs, repos), `reader` (read-only).
//! - Enforcement lives in the auth middleware: it resolves the bearer token
//!   to an `Identity` and inserts it into request extensions; handlers/
//!   sub-layers declare what they need. The /git routes resolve Basic
//!   passwords through the same table.
//! - kirino delegation is the planned successor: the role check stays a
//!   single choke point (`Identity::can`) so swapping the issuer later is
//!   a store change, not a route change.
//!
//! Deleting a user CASCADES to the pull requests that named them (slice
//! 4d): the registry row goes, every request whose `assignee` named them
//! loses the field and every `reviewers` list drops them, all in the SAME
//! write transaction ([`UserRegistry::delete`] opens it;
//! [`UserRegistry::remove_in`] and `PrStore::clear_person_in` write inside
//! it), so no record can name a user the registry no longer holds for
//! longer than that write. The answer reports all five counts (assignee, reviewers, verdicts, comments, threads).
//!
//! Both registry writes are also activity events (slice 6a): with an
//! `EventHook`, `create` appends `user.created` for a NEW row (a token
//! rotation of an existing name is not a create) and `delete` appends
//! `user.deleted`, each in the SAME write transaction as the registry row.
//! The two REST handlers hand the hook in with the admin identity's name;
//! the RPC twins (`users.create` / `users.delete`, slice 7a) replay the
//! same two calls with the connection identity, so the event is appended
//! exactly once, by the registry, whichever lane carried the write.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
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
use crate::server::event_store::{user_subject, EventHook, EventKind, EventStore};
use crate::server::handlers::AppState;
use crate::server::pr_store::PeopleCascade;

pub(crate) const USERS: TableDefinition<&str, &[u8]> = TableDefinition::new("users");

pub const ROLES: [&str; 3] = ["admin", "operator", "reader"];

/// The one-time warning riding every minted token (the REST route's answer
/// and the RPC `users.create` result say the same words).
pub const TOKEN_NOTE: &str = "store this token now — it is not retrievable afterwards";

/// What a token mint answers: the stored row, the ONE-TIME raw token, and
/// whether a NEW row was created -- `false` when the name already existed,
/// in which case the token was rotated and the role re-applied instead.
#[derive(Clone)]
pub struct MintedUser {
    pub entry: UserEntry,
    pub raw_token: String,
    pub created: bool,
}

impl std::fmt::Debug for MintedUser {
    /// The raw token is a LIVE credential: Debug prints it redacted so no
    /// `{:?}` (a log line, a panic message) can ever carry it.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MintedUser")
            .field("entry", &self.entry)
            .field("raw_token", &"<redacted>")
            .field("created", &self.created)
            .finish()
    }
}

/// The PUBLIC projection of a user row: what the API answers, and what the
/// generated TypeScript binding declares.
///
/// The stored row ([`UserEntry`]) also carries `token_sha256`; that field is
/// secret material and is NEVER part of this projection, so the REST handler
/// and the RPC lane cannot drift into leaking it.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/user_record.ts")]
pub struct UserRecord {
    pub name: String,
    /// `admin` | `operator` | `reader`.
    pub role: String,
    #[ts(type = "number")]
    pub created_us: i64,
}

impl From<&UserEntry> for UserRecord {
    fn from(entry: &UserEntry) -> Self {
        UserRecord {
            name: entry.name.clone(),
            role: entry.role.clone(),
            created_us: entry.created_us,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserEntry {
    pub name: String,
    /// sha256(hex) of the raw token — the raw token is never stored.
    pub token_sha256: String,
    /// `admin` | `operator` | `reader`.
    pub role: String,
    pub created_us: i64,
    /// The relay identity this row is JOINED to (kirino's `ExternalIdentity`
    /// as its canonical key, see [`relay_join_key`]), or `None` for a row
    /// an administrator minted. This — not the email — is what a relay
    /// sign-in keys on: the same subject always lands on the same row, and
    /// a different subject can never take an existing row over, however its
    /// email is spelled. Absent on every row written before the relay door
    /// existed (`default` keeps those rows readable).
    #[serde(default)]
    pub relay_subject: Option<String>,
}

/// The canonical join key of a relay identity: kirino's `ExternalIdentity`
/// in its normalised form, spelled `provider|issuer|subject` (the issuer
/// slot is empty for an opaque provider, so `None` never equals
/// `Some(anything)`).
#[must_use]
pub fn relay_join_key(identity: &kirino::auth::identity::external::ExternalIdentity) -> String {
    let n = identity.normalised();
    format!(
        "{}|{}|{}",
        n.provider,
        n.issuer.as_deref().unwrap_or(""),
        n.subject
    )
}

/// The resolved caller identity, inserted into request extensions by the
/// auth middleware.
#[derive(Debug, Clone, Serialize)]
pub struct Identity {
    pub name: String,
    pub role: String,
}

impl Identity {
    /// The bootstrap identity: `NOA_API_TOKEN` itself.
    pub fn bootstrap() -> Self {
        Identity {
            name: "bootstrap".to_string(),
            role: "admin".to_string(),
        }
    }

    pub fn is_admin(&self) -> bool {
        self.role == "admin"
    }

    /// Reader and above: every authenticated caller.
    pub fn can_read(&self) -> bool {
        true
    }

    /// Operator and above: write routes (mirror jobs, PRs, repos).
    pub fn can_write(&self) -> bool {
        self.role == "admin" || self.role == "operator"
    }

    /// Admin only: user management, destructive deletes.
    pub fn can_admin(&self) -> bool {
        self.role == "admin"
    }
}

#[derive(Clone)]
pub struct UserRegistry {
    db: Arc<redb::Database>,
}

pub fn hash_token(raw: &str) -> String {
    let digest = Sha256::digest(raw.as_bytes());
    hex::encode(digest)
}

/// The bootstrap identity's name is RESERVED: it is never a registry row
/// (the bootstrap token is the deployment's own credential, not a minted
/// user). Both lanes refuse it from this one place, so a minted token can
/// never shadow the bootstrap identity under the same name.
pub const RESERVED_USER_NAME: &str = "bootstrap";

pub fn validate_name(name: &str) -> Result<()> {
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
        anyhow::bail!("user name must match ^[a-z0-9][a-z0-9-]{{0,63}}$");
    }
    if name == RESERVED_USER_NAME {
        anyhow::bail!("'{RESERVED_USER_NAME}' is the bootstrap identity, not a user row");
    }
    Ok(())
}

pub fn validate_role(role: &str) -> Result<()> {
    if !ROLES.contains(&role) {
        anyhow::bail!("role must be one of {}", ROLES.join("|"));
    }
    Ok(())
}

impl UserRegistry {
    /// A cheap clone for tests that hand the registry out before moving
    /// the `AppState` into a router.
    #[cfg(test)]
    pub(crate) fn clone_for_tests(&self) -> Self {
        Self {
            db: Arc::clone(&self.db),
        }
    }

    pub fn new(db: Arc<redb::Database>) -> Result<Self> {
        let store = UserRegistry { db };
        {
            let txn = store.db.begin_write()?;
            txn.open_table(USERS)?;
            txn.commit()?;
        }
        Ok(store)
    }

    /// Creates a user and returns the ONE-TIME raw token. Stores only the
    /// sha256. If the user exists, both the token AND the role are
    /// overwritten (`created_us` is preserved); callers must therefore pass
    /// the intended role on every rotation.
    pub async fn create(
        &self,
        name: &str,
        role: &str,
        hook: Option<EventHook>,
    ) -> Result<(UserEntry, String)> {
        let minted = self.mint(name, role, hook).await?;
        Ok((minted.entry, minted.raw_token))
    }

    /// [`UserRegistry::create`] plus the one fact the stored row cannot
    /// tell afterwards: whether this call CREATED the name or rotated an
    /// existing one (the RPC `users.create` answer tells both apart, so a
    /// rotation is never reported as a second create).
    pub async fn mint(
        &self,
        name: &str,
        role: &str,
        hook: Option<EventHook>,
    ) -> Result<MintedUser> {
        self.mint_inner(name, role, None, false, hook).await
    }

    /// The relay door's mint: exactly [`Self::mint`], but the row is JOINED
    /// to `join_key` (see [`relay_join_key`]). A row that already exists
    /// under this name and is joined to a DIFFERENT key is refused — the
    /// same-name-different-subject case is the account take-over the relay
    /// door exists to make impossible; the caller checks it first, this is
    /// the write-side guarantee. A row joined to the SAME key is a re-login
    /// (token rotated, role kept, binding kept).
    ///
    /// # Errors
    ///
    /// As [`Self::mint`], plus `anyhow` when the name is taken by another
    /// relay identity.
    pub async fn mint_relay(
        &self,
        name: &str,
        role: &str,
        join_key: &str,
        hook: Option<EventHook>,
    ) -> Result<MintedUser> {
        self.mint_inner(name, role, Some(join_key), true, hook)
            .await
    }

    /// The row JOINED to `join_key`, or `None` when no row is.
    pub async fn find_by_join_key(&self, join_key: &str) -> Result<Option<UserEntry>> {
        Ok(self
            .list()
            .await?
            .into_iter()
            .find(|entry| entry.relay_subject.as_deref() == Some(join_key)))
    }

    /// One writer for both mints. `join_key = Some` stamps the row's relay
    /// binding (and refuses a row bound to a different one); `None` keeps
    /// whatever binding the row already had.
    async fn mint_inner(
        &self,
        name: &str,
        role: &str,
        join_key: Option<&str>,
        _relay: bool,
        hook: Option<EventHook>,
    ) -> Result<MintedUser> {
        validate_name(name)?;
        validate_role(role)?;
        let join_key = join_key.map(str::to_owned);
        // 32 random bytes → 64 hex chars. getrandom is in the dependency
        // tree via redb/rmp; use it directly to avoid a new dependency.
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("entropy unavailable: {e}"))?;
        let raw = hex::encode(bytes);
        let token_sha256 = hash_token(&raw);
        let entry_name = name.to_string();
        let role = role.to_string();
        let db = Arc::clone(&self.db);
        let (entry, created) = tokio::task::spawn_blocking(move || -> Result<(UserEntry, bool)> {
            let txn = db.begin_write()?;
            let (entry, created) = {
                let mut table = txn.open_table(USERS)?;
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_micros() as i64;
                // created_us means "when this user was first registered" —
                // a token rotation must not reset it (mirrors the repo
                // registry's created_us semantics).
                let (created_us, mut relay_subject, is_new) =
                    match table.get(entry_name.as_str())?.map(|g| g.value().to_vec()) {
                        Some(bytes) => {
                            let old: UserEntry = rmp_serde::from_slice(&bytes)?;
                            // A rotation keeps the row's relay binding: an
                            // administrator rotating a relay user's token must
                            // not unjoin their identity. A relay mint over a
                            // row joined to a DIFFERENT identity is the
                            // take-over the door refuses.
                            if let Some(new_key) = &join_key {
                                let kept = old.relay_subject.as_deref();
                                if kept.is_some_and(|kept| kept != new_key) {
                                    anyhow::bail!(
                                    "user '{entry_name}' is joined to a different relay identity"
                                );
                                }
                            }
                            (old.created_us, old.relay_subject, false)
                        }
                        None => (now, None, true),
                    };
                if join_key.is_some() {
                    relay_subject = join_key.clone();
                }
                let entry = UserEntry {
                    name: entry_name.clone(),
                    token_sha256,
                    role,
                    created_us,
                    relay_subject,
                };
                let data = rmp_serde::to_vec_named(&entry)?;
                table.insert(entry_name.as_str(), data.as_slice())?;
                if is_new {
                    if let Some(hook) = &hook {
                        EventStore::append_in(
                            &txn,
                            hook,
                            &user_subject(&entry.name),
                            &entry.name,
                            now,
                        )?;
                    }
                }
                (entry, is_new)
            };
            txn.commit()?;
            Ok((entry, created))
        })
        .await??;
        Ok(MintedUser {
            entry,
            raw_token: raw,
            created,
        })
    }

    pub async fn get(&self, name: &str) -> Result<Option<UserEntry>> {
        let db = Arc::clone(&self.db);
        let name = name.to_string();
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let table = txn.open_table(USERS)?;
            match table.get(name.as_str())? {
                Some(guard) => Ok(Some(rmp_serde::from_slice(guard.value())?)),
                None => Ok(None),
            }
        })
        .await?
    }

    pub async fn list(&self) -> Result<Vec<UserEntry>> {
        let db = Arc::clone(&self.db);
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_read()?;
            let table = txn.open_table(USERS)?;
            let mut out: Vec<UserEntry> = Vec::new();
            for row in table.iter()? {
                let (_, v) = row?;
                out.push(rmp_serde::from_slice(v.value())?);
            }
            out.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(out)
        })
        .await?
    }

    /// Delete a user AND clear them from every pull request that named them
    /// (as `assignee`, or in `reviewers`) in ONE write transaction: the
    /// registry row goes first, the PR cascade runs in the SAME transaction
    /// (both tables commit together or neither does), and the answer says
    /// how many requests lost them in each field. `None` = no registry row
    /// by that name, in which case nothing else is touched either (the
    /// bootstrap identity is never a row, so deleting it is `None`).
    pub async fn delete(
        &self,
        name: &str,
        hook: Option<EventHook>,
    ) -> Result<Option<PeopleCascade>> {
        let db = Arc::clone(&self.db);
        let name = name.to_string();
        tokio::task::spawn_blocking(move || {
            let txn = db.begin_write()?;
            let cascade = {
                if !Self::remove_in(&txn, &name)? {
                    return Ok(None);
                }
                let mut cascade = crate::server::pr_store::PrStore::clear_person_in(&txn, &name)?;
                // The identity's verdicts and comments go in the SAME
                // transaction: a deleted reviewer's approval must stop
                // counting and a re-created name must not inherit it.
                cascade.verdicts =
                    crate::server::review_store::ReviewStore::clear_person_in(&txn, &name)?;
                cascade.comments =
                    crate::server::review_store::ReviewStore::clear_comments_in(&txn, &name)?;
                // The identity's thread posts go too (a thread whose opening
                // post was theirs is deleted whole, and any thread they
                // resolved is reopened) in the same transaction.
                cascade.threads =
                    crate::server::review_store::ReviewStore::clear_threads_in(&txn, &name)?;
                if let Some(hook) = &hook {
                    EventStore::append_in(
                        &txn,
                        hook,
                        &user_subject(&name),
                        &name,
                        crate::now_micros() as i64,
                    )?;
                }
                cascade
            };
            txn.commit()?;
            Ok(Some(cascade))
        })
        .await?
    }

    /// Read one user row INSIDE a caller's write transaction (the registry's
    /// `get`, minus its own transaction): the people lane checks an assignee
    /// or a reviewer against the registry in the same transaction that
    /// writes the record, so a user deleted concurrently cannot slip between
    /// the check and the write. The caller owns the commit.
    pub(crate) fn get_in(txn: &redb::WriteTransaction, name: &str) -> Result<Option<UserEntry>> {
        let table = txn.open_table(USERS)?;
        let Some(bytes) = table.get(name)?.map(|guard| guard.value().to_vec()) else {
            return Ok(None);
        };
        Ok(Some(rmp_serde::from_slice(&bytes)?))
    }

    /// Remove one user row INSIDE a caller's write transaction; `false` when
    /// no row held that name. The caller owns the commit.
    pub(crate) fn remove_in(txn: &redb::WriteTransaction, name: &str) -> Result<bool> {
        let removed = txn.open_table(USERS)?.remove(name)?.is_some();
        Ok(removed)
    }

    /// Resolves a raw bearer token to an identity. Constant-time compare on
    /// the hash; a miss is indistinguishable from a malformed record.
    pub async fn resolve(&self, raw_token: &str) -> Option<Identity> {
        let token_sha256 = hash_token(raw_token);
        for user in self.list().await.ok()? {
            // Constant-time on the hash bytes: same primitive the middleware
            // uses for the bootstrap token.
            if constant_time_eq_hex(&user.token_sha256, &token_sha256) {
                return Some(Identity {
                    name: user.name,
                    role: user.role,
                });
            }
        }
        None
    }
}

fn constant_time_eq_hex(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

// --- HTTP handlers (W2c slice 1) — all admin-only ---

fn user_json(entry: UserEntry) -> Response {
    (StatusCode::OK, Json(UserRecord::from(&entry))).into_response()
}

fn json_err(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "error": msg }))).into_response()
}

fn require_admin(req: &axum::http::Request<axum::body::Body>) -> Result<Identity, Box<Response>> {
    let identity = req.extensions().get::<Identity>().cloned().ok_or_else(|| {
        json_err(
            StatusCode::UNAUTHORIZED,
            "identity not resolved by middleware",
        )
    })?;
    if !identity.can_admin() {
        return Err(Box::new(json_err(
            StatusCode::FORBIDDEN,
            &format!("role '{}' may not manage users", identity.role),
        )));
    }
    Ok(identity)
}

pub async fn list_users(
    State(state): State<AppState>,
    req: axum::http::Request<axum::body::Body>,
) -> Response {
    if let Err(resp) = require_admin(&req) {
        return *resp;
    }
    match state.user_registry.list().await {
        Ok(users) => {
            let rows: Vec<UserRecord> = users.iter().map(UserRecord::from).collect();
            (StatusCode::OK, Json(json!({ "users": rows }))).into_response()
        }
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// Creates a user. The raw token is returned EXACTLY ONCE in this response;
/// only its sha256 is stored.
pub async fn create_user(
    State(state): State<AppState>,
    req: axum::http::Request<axum::body::Body>,
) -> Response {
    let identity = match require_admin(&req) {
        Ok(identity) => identity,
        Err(resp) => return *resp,
    };
    let body = match axum::body::to_bytes(req.into_body(), 64 * 1024).await {
        Ok(b) => b,
        Err(_) => return json_err(StatusCode::BAD_REQUEST, "body read failed"),
    };
    let parsed: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, &format!("bad JSON: {e}")),
    };
    let name = parsed.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let role = parsed
        .get("role")
        .and_then(|v| v.as_str())
        .unwrap_or("reader");
    let hook = EventHook::new(EventKind::UserCreated, &identity.name);
    match state.user_registry.create(name, role, Some(hook)).await {
        Ok((entry, raw_token)) => (
            StatusCode::CREATED,
            Json(json!({
                "name": entry.name,
                "role": entry.role,
                "created_us": entry.created_us,
                "token": raw_token,
                "note": TOKEN_NOTE,
            })),
        )
            .into_response(),
        Err(e) => json_err(StatusCode::BAD_REQUEST, &e.to_string()),
    }
}

pub async fn get_user(
    State(state): State<AppState>,
    Path(name): Path<String>,
    req: axum::http::Request<axum::body::Body>,
) -> Response {
    if let Err(resp) = require_admin(&req) {
        return *resp;
    }
    match state.user_registry.get(&name).await {
        Ok(Some(entry)) => user_json(entry),
        Ok(None) => json_err(StatusCode::NOT_FOUND, &format!("user '{name}' not found")),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// Deleting the bootstrap identity is impossible (it is not in the table);
/// deleting yourself IS allowed but the response says so loudly.
pub async fn delete_user(
    State(state): State<AppState>,
    Path(name): Path<String>,
    req: axum::http::Request<axum::body::Body>,
) -> Response {
    let identity = match require_admin(&req) {
        Ok(id) => id,
        Err(resp) => return *resp,
    };
    let hook = EventHook::new(EventKind::UserDeleted, &identity.name);
    match state.user_registry.delete(&name, Some(hook)).await {
        // The cascade's counts are the registry call's answer. They do not
        // ride this response: a 204 carries no body (the transport drops
        // it), and the delete's contract stays a bare 204.
        Ok(Some(_)) => {
            let note = if identity.name == name {
                " you deleted your own identity — your token stops working immediately"
            } else {
                ""
            };
            (StatusCode::NO_CONTENT, Json(json!({ "note": note.trim() }))).into_response()
        }
        Ok(None) => json_err(StatusCode::NOT_FOUND, &format!("user '{name}' not found")),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn registry() -> (tempfile::TempDir, UserRegistry) {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(dir.path().join("t.redb"))
                .unwrap(),
        );
        (dir, UserRegistry::new(db).unwrap())
    }

    #[tokio::test]
    async fn test_create_resolve_roundtrip() {
        let (_d, reg) = registry().await;
        let (entry, raw) = reg.create("alice", "operator", None).await.unwrap();
        assert_eq!(entry.name, "alice");
        assert_eq!(entry.role, "operator");
        assert_ne!(raw, entry.token_sha256, "raw token must not be stored");
        assert_eq!(entry.token_sha256, hash_token(&raw));

        let id = reg.resolve(&raw).await.unwrap();
        assert_eq!(id.name, "alice");
        assert_eq!(id.role, "operator");
        assert!(id.can_write());
        assert!(!id.can_admin());
    }

    #[tokio::test]
    async fn test_resolve_rejects_wrong_token() {
        let (_d, reg) = registry().await;
        let (_e, raw) = reg.create("bob", "reader", None).await.unwrap();
        assert!(reg.resolve(&raw).await.is_some());
        assert!(reg.resolve("wrong-token").await.is_none());
        assert!(reg.resolve("").await.is_none());
    }

    #[tokio::test]
    async fn test_create_overwrites_token_keeps_created() {
        let (_d, reg) = registry().await;
        let (first, raw1) = reg.create("carol", "reader", None).await.unwrap();
        let (second, raw2) = reg.create("carol", "admin", None).await.unwrap();
        assert_ne!(raw1, raw2);
        assert_eq!(second.role, "admin");
        assert_eq!(second.created_us, first.created_us);
        // old token dead
        assert!(reg.resolve(&raw1).await.is_none());
        assert!(reg.resolve(&raw2).await.is_some());
    }

    #[tokio::test]
    async fn test_list_delete() {
        let (_d, reg) = registry().await;
        reg.create("a", "reader", None).await.unwrap();
        reg.create("b", "admin", None).await.unwrap();
        let all = reg.list().await.unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].name, "a");
        let cascade = reg.delete("a", None).await.unwrap().expect("a was a row");
        assert_eq!(cascade, PeopleCascade::default(), "no request named a");
        assert!(reg.get("a").await.unwrap().is_none());
        assert!(reg.list().await.unwrap().len() == 1);
        assert!(
            reg.delete("a", None).await.unwrap().is_none(),
            "already gone"
        );
    }

    #[tokio::test]
    async fn test_validation() {
        let (_d, reg) = registry().await;
        assert!(reg.create("UPPER", "reader", None).await.is_err());
        assert!(reg.create("has space", "reader", None).await.is_err());
        assert!(reg.create("ok-name", "superuser", None).await.is_err());
    }

    #[test]
    fn test_roles_hierarchy() {
        let bootstrap = Identity::bootstrap();
        assert!(bootstrap.is_admin() && bootstrap.can_write() && bootstrap.can_admin());
        let operator = Identity {
            name: "o".into(),
            role: "operator".into(),
        };
        assert!(!operator.is_admin() && operator.can_write() && !operator.can_admin());
        let reader = Identity {
            name: "r".into(),
            role: "reader".into(),
        };
        assert!(reader.can_read() && !reader.can_write() && !reader.can_admin());
    }
}
