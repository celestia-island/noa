//! The relay login door — noa's host half of the family's relay login
//! contract (kirino `auth::relay` + `auth::passport::oauth`).
//!
//! noa is never an identity provider. Its login door has two shapes, both
//! driven by the environment and both published as kirino's `LoginPolicy`
//! on `GET /api/auth/methods` (unauthenticated: a browser must be able to
//! learn the door before it holds any credential):
//!
//! * **token shape** (no `AUTH_RELAY_*` configured): the console's own
//!   connect card (server address + a token minted by an administrator).
//!   The policy is `local` with a password channel, so the family UI mounts
//!   the credentials card. This is the pre-existing posture.
//! * **relay shape** (`AUTH_RELAY_*` configured): the browser is sent to the
//!   designated central login site with a return address, and the callback
//!   mints a local session. The policy is `relay` (`password: false`, no
//!   methods, `relay: { entry, return_param }`), so the family UI mounts
//!   the single "Celestia" card that hands the browser to the entry.
//!
//! # The browser leg (relay shape)
//!
//! 1. `GET /api/auth/relay/begin?<return_param>=/…` — the relay ENTRY the
//!    published policy names (noa mounts exactly this route; a published
//!    entry no route serves is a browser loop through the SPA fallback).
//!    Parks an attempt: kirino mints a one-time `state`, a PKCE S256
//!    verifier and a `nonce`; noa adds a browser binding carried in the
//!    HttpOnly `noa_oauth_flow` cookie. The browser is then redirected to
//!    the central site's authorize endpoint.
//! 2. The central site authenticates the visitor and sends the browser back
//!    to the console's SPA landing page `GET /oauth/callback?code=…&state=…`
//!    (`AUTH_RELAY_REDIRECT_URL`). The static front door answers that path
//!    with the console bundle (the console is hash-routed, so a real path
//!    never collides with a route); the page hands the pair to the API face.
//! 3. `GET /api/auth/relay/callback?code=…&state=…` — kirino's `finish`:
//!    the one-time `state` is spent, the browser binding is compared, the
//!    code is exchanged with the PKCE verifier, and the identity is read
//!    from the UserInfo endpoint (or a verified ID token when there is none).
//! 4. The provider identity maps onto a noa user row through
//!    [`RelayAccounts::provision`]: the row is keyed by the relay-vouched
//!    email's local part (sanitised to noa's user-name grammar), and the
//!    answer mints a registry token exactly as `users.create` does — so
//!    the REST middleware and the RPC auth hook keep resolving the session
//!    through `UserRegistry::resolve` unchanged. The browser lands on the
//!    return address it asked for (`safe_return_path` — same-origin only).
//!
//! Nothing in noa writes PKCE, `state`, a token exchange or a redirect
//! check by hand: every protocol step above is kirino's, and the one network
//! seam is `plana_identity_relay::ReqwestFetcher` (no redirects, bounded
//! timeout, status-only errors). This module owns only the pieces a host
//! must own — the attempt store, the cookie, the routes and the account
//! mapping.
//!
//! # Roles and the bootstrap
//!
//! The first relay identity on an EMPTY user table bootstraps as `admin`
//! (the instance's first human), mirroring arona's relay door and the
//! family's first-user rule; every later identity takes
//! `NOA_AUTH_RELAY_DEFAULT_ROLE` (`admin` | `operator` | `reader`,
//! default `reader`). An administrator can rotate a relay user's role the
//! same way as any other row (`users.create` on the same name re-applies
//! the role). `NOA_API_TOKEN` remains the machine credential.
//!
//! # Routes live OUTSIDE the bearer layer
//!
//! Discovery, the entry and the callback are mounted next to
//! `/api/health`, structurally past `auth_middleware` (see
//! `server::router`): none of the three can present a bearer token, and the
//! callback's answer IS the credential being minted.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{anyhow, Result};
use axum::{
    extract::{Query, State},
    http::{header, HeaderValue, StatusCode, Uri},
    response::{IntoResponse, Response},
    Json,
};
use kirino::auth::mode::{AuthMode, LoginPolicy, LoginPolicyViolation};
use kirino::auth::passport::oauth::{
    authorize_url, begin_with_binding, finish, Callback as KirinoCallback, CallbackProblem,
    CallbackQuery as RelayCallbackQuery, HttpFetcher, LoginAttempt,
    LoginAttemptStore as KirinoAttemptStore, ProviderIdentity, ProviderMetadata, RelayLogin,
};
use kirino::auth::relay::{safe_return_path, RelayConfig, RelayConfigError};
use plana_identity_relay::ReqwestFetcher;
use serde::Serialize;

use crate::server::handlers::AppState;
use crate::server::user_registry::{relay_join_key, validate_name, ROLES};

/// The relay ENTRY the published `LoginPolicy` names: this server's own
/// mounted start route.
///
/// kirino derives an entry by convention (the callback path minus its
/// `/callback` suffix); the directive's `entry` is the HOST's route to
/// name, and a published entry that no route serves is a browser loop.
pub const RELAY_ENTRY_PATH: &str = "/api/auth/relay/begin";

/// The relay callback's API face (see the module doc: the SPA landing page
/// fetches it; the browser never navigates to it).
pub const RELAY_CALLBACK_PATH: &str = "/api/auth/relay/callback";

/// The login-policy document route (unauthenticated discovery).
pub const METHODS_PATH: &str = "/api/auth/methods";

/// The browser-binding cookie: noa's own name.
pub const FLOW_COOKIE_NAME: &str = "noa_oauth_flow";

/// The cookie's path prefix — only the relay's two routes ever need the
/// binding, not every `/api/rpc` call or static asset.
pub const FLOW_COOKIE_PATH: &str = "/api/auth/relay";

/// How long an in-flight attempt lives; the store and the cookie share the
/// window, so a cookie can never outlive its attempt nor the reverse.
pub const ATTEMPT_TTL_SECS: i64 = 600;

/// Upper bound on concurrently parked attempts. The entry is unauthenticated,
/// so the store must not be an unbounded memory tap: past this many live
/// attempts the oldest one is evicted (its sign-in simply starts over) —
/// never rejected, so a flood cannot lock a real visitor out.
pub const MAX_ATTEMPTS: usize = 1024;

/// The role a relay identity takes when it is not the first user on the
/// instance (`admin` | `operator` | `reader`).
pub const DEFAULT_ROLE_ENV: &str = "NOA_AUTH_RELAY_DEFAULT_ROLE";

/// A bounded in-memory store of in-flight sign-ins (kirino's
/// [`KirinoAttemptStore`] contract). Nothing survives a restart — an
/// in-flight sign-in starts over — and nothing here is ever persisted.
#[derive(Debug, Default)]
pub struct AttemptStore {
    attempts: Arc<Mutex<HashMap<String, LoginAttempt>>>,
}

impl AttemptStore {
    /// How many attempts are in flight (cap diagnostics, and the test that
    /// pins the bound).
    #[must_use]
    pub fn len(&self) -> usize {
        self.attempts
            .lock()
            .map(|attempts| attempts.len())
            .unwrap_or_default()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The attempt parked under `state`, WITHOUT consuming it (a read-only
    /// peek for diagnostics and tests — the protocol path only ever uses
    /// `take`).
    #[must_use]
    pub fn peek(&self, state: &str) -> Option<LoginAttempt> {
        self.attempts
            .lock()
            .ok()
            .and_then(|attempts| attempts.get(state).cloned())
    }
}

#[async_trait::async_trait]
impl KirinoAttemptStore for AttemptStore {
    async fn put(&self, attempt: LoginAttempt) -> Result<()> {
        let mut attempts = self
            .attempts
            .lock()
            .map_err(|_| anyhow!("the in-flight sign-in store is poisoned"))?;
        // Make room BEFORE inserting so the map never exceeds the cap: first
        // whatever has already expired, then — if a flood of live attempts
        // filled it — the oldest one.
        if attempts.len() >= MAX_ATTEMPTS {
            let now = chrono::Utc::now();
            attempts.retain(|_, kept| !kept.is_expired(now));
            if attempts.len() >= MAX_ATTEMPTS {
                let oldest = attempts
                    .iter()
                    .min_by_key(|(_, kept)| kept.created_at)
                    .map(|(state, _)| state.clone());
                if let Some(oldest) = oldest {
                    attempts.remove(&oldest);
                }
            }
        }
        attempts.insert(attempt.state.clone(), attempt);
        Ok(())
    }

    async fn take(&self, state: &str) -> Result<Option<LoginAttempt>> {
        let mut attempts = self
            .attempts
            .lock()
            .map_err(|_| anyhow!("the in-flight sign-in store is poisoned"))?;
        // One lock spans lookup, expiry check and removal: a replayed
        // callback finds nothing, and an expired attempt is never handed out.
        let now = chrono::Utc::now();
        match attempts.remove(state) {
            Some(attempt) if !attempt.is_expired(now) => Ok(Some(attempt)),
            _ => {
                attempts.retain(|_, kept| !kept.is_expired(now));
                Ok(None)
            }
        }
    }
}

/// One started sign-in: the navigation target and the binding cookie value.
pub struct StartedSignin {
    /// The central site's authorize URL — `state`, the PKCE challenge and
    /// the nonce are already in its query.
    pub target: url::Url,
    /// The value of the browser-binding cookie the response must set.
    pub binding: String,
}

/// The deployment's login door, resolved once at startup from the
/// environment. [`RelayDoor::from_env`] never guesses: an incomplete relay
/// configuration is an error naming the variable (never a quiet fall back to
/// the token card), exactly as kirino's `RelayConfig::from_env` reports it.
#[derive(Clone)]
pub enum RelayDoor {
    /// No relay source: the console's own connect card.
    Token,
    /// A configured relay source (kirino's configuration plus the pieces a
    /// host must own).
    Relay(Arc<RelayService>),
}

impl std::fmt::Debug for RelayDoor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RelayDoor::Token => f.write_str("RelayDoor::Token"),
            RelayDoor::Relay(service) => f
                .debug_tuple("RelayDoor::Relay")
                .field(service.as_ref())
                .finish(),
        }
    }
}

impl RelayDoor {
    /// Read the door from the environment. `Err` names the first missing or
    /// malformed `AUTH_RELAY_*` variable — the server binary refuses to start
    /// on it rather than pretend the token card is the deployment's posture.
    pub fn from_env() -> std::result::Result<Self, RelayConfigError> {
        Self::from_env_with(&|name| std::env::var(name).ok())
    }

    /// As [`Self::from_env`], through `read` (the test seam kirino's own
    /// `RelayConfig::from_env_with` exposes): the SAME decision, the SAME
    /// refusal, for an environment the test shapes. [`Self::from_env`] IS
    /// this function — there is one decision, and a test through `read`
    /// exercises the production path.
    pub fn from_env_with(
        read: &dyn Fn(&str) -> Option<String>,
    ) -> std::result::Result<Self, RelayConfigError> {
        match RelayConfig::from_env_with(read)? {
            Some(config) => Ok(Self::Relay(Arc::new(RelayService::new(config)))),
            None => Ok(Self::Token),
        }
    }

    /// The login-method document this deployment publishes. The relay shape
    /// is validated before it is published: a document that disagrees with
    /// itself is an error, never a reply (kirino's rule).
    pub fn login_policy(&self) -> std::result::Result<LoginPolicy, LoginPolicyViolation> {
        match self {
            RelayDoor::Token => Ok(LoginPolicy::local()),
            RelayDoor::Relay(service) => service.login_policy(),
        }
    }

    /// The auth posture word `/api/health` reports.
    #[must_use]
    pub fn posture(&self) -> &'static str {
        match self {
            RelayDoor::Token => "token",
            RelayDoor::Relay(_) => "relay",
        }
    }
}

/// The configured relay door: kirino's configuration plus the host-owned
/// attempt store and the prepared protocol metadata.
pub struct RelayService {
    pub config: RelayConfig,
    /// kirino's provider metadata, prepared once (a relay source names its
    /// endpoints explicitly, so this is `Some` for every startable
    /// deployment).
    metadata: ProviderMetadata,
    attempts: AttemptStore,
    /// The network seam, built lazily on the first browser leg (building the
    /// client installs the rustls crypto provider; doing that eagerly would
    /// make pre-network unit tests depend on who ran first).
    /// The transport, as kirino's seam (`HttpFetcher`): the production
    /// door builds a `ReqwestFetcher` lazily; a test mounts a stub here
    /// before the first leg so the ROUTE can be driven end to end.
    http: OnceLock<Arc<dyn HttpFetcher>>,
}

impl std::fmt::Debug for RelayService {
    /// The client secret never reaches a log line.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayService")
            .field("issuer", &self.config.issuer.as_str())
            .field("client_id", &self.config.client_id)
            .finish_non_exhaustive()
    }
}

impl RelayService {
    /// Build the door from a validated relay configuration.
    ///
    /// # Errors
    ///
    /// [`anyhow::Error`] when the explicit authorization/token endpoint
    /// pair is incomplete — this deployment performs no OIDC discovery, so
    /// endpoints must be configured outright. A source noa cannot start a
    /// sign-in against must fail at startup, never at the first click.
    pub fn new(config: RelayConfig) -> Self {
        Self::try_new(config).expect("a validated relay configuration carries endpoints")
    }

    /// As [`Self::new`], but reports the missing-endpoint refusal instead
    /// of panicking (the server binary's startup path).
    pub fn try_new(config: RelayConfig) -> Result<Self> {
        let metadata = config
            .provider_metadata()
            .ok_or_else(|| anyhow!("AUTH_RELAY_AUTHORIZE_URL and AUTH_RELAY_TOKEN_URL are required: noa performs no OIDC discovery"))?;
        Ok(Self {
            config,
            metadata,
            attempts: AttemptStore::default(),
            http: OnceLock::new(),
        })
    }

    /// Mount a transport before the first browser leg (the test seam; the
    /// production door builds its own).
    #[cfg(test)]
    pub(crate) fn with_transport(mut self, transport: Arc<dyn HttpFetcher>) -> Self {
        let _ = self.http.set(transport);
        self
    }

    /// The login-method document this deployment publishes.
    ///
    /// # Errors
    ///
    /// [`LoginPolicyViolation`] when the document disagrees with itself (the
    /// caller refuses to publish it rather than hand a UI a policy it cannot
    /// honour).
    pub fn login_policy(&self) -> std::result::Result<LoginPolicy, LoginPolicyViolation> {
        let policy = LoginPolicy::relay(RELAY_ENTRY_PATH, self.config.return_param.clone());
        policy.validate()?;
        Ok(policy)
    }

    #[must_use]
    pub fn attempts(&self) -> &AttemptStore {
        &self.attempts
    }

    /// kirino's provider metadata (endpoints, scopes, token encoding).
    #[must_use]
    pub fn provider_metadata(&self) -> &ProviderMetadata {
        &self.metadata
    }

    /// The transport, built on first use.
    fn http(&self) -> Result<&Arc<dyn HttpFetcher>> {
        if let Some(fetcher) = self.http.get() {
            return Ok(fetcher);
        }
        let fetcher: Arc<dyn HttpFetcher> =
            Arc::new(ReqwestFetcher::new().map_err(|e| anyhow!(e))?);
        // A concurrent caller may have won the race; either client serves.
        let _ = self.http.set(fetcher);
        self.http
            .get()
            .ok_or_else(|| anyhow!("the relay transport could not be built"))
    }

    /// Start a sign-in: park the attempt behind a fresh browser binding and
    /// build the authorize target. The return address rides the ATTEMPT
    /// (never the browser) and is sanitised against this deployment's own
    /// origins before it is stored — an off-origin value is dropped here,
    /// never forwarded.
    ///
    /// # Errors
    ///
    /// Whatever the store reports (a poisoned lock under a panic).
    pub async fn begin(&self, raw_return: Option<&str>) -> Result<StartedSignin> {
        let return_to = raw_return
            .map(str::trim)
            .filter(|raw| !raw.is_empty())
            .and_then(|raw| safe_return_path(raw, &self.config.allowed_return_origins));
        let binding = new_browser_binding();
        let attempt: LoginAttempt = begin_with_binding(
            &self.attempts,
            self.metadata.provider.clone(),
            return_to,
            Some(binding.clone()),
            chrono::Duration::seconds(ATTEMPT_TTL_SECS),
        )
        .await?;
        let target = authorize_url(
            &self.metadata,
            &self.config.client_auth(),
            &self.config.redirect_url,
            &attempt,
        );
        Ok(StartedSignin { target, binding })
    }

    /// The protocol half of the callback: spend the `state`, verify the
    /// browser binding, exchange the code and read the identity (kirino's
    /// `finish`).
    ///
    /// # Errors
    ///
    /// [`CallbackProblem`] for every protocol refusal; an transport that
    /// cannot be built is reported as a `Transport` refusal.
    pub async fn finish(
        &self,
        query: &RelayCallbackQuery,
        binding: Option<&str>,
    ) -> std::result::Result<RelayLogin, CallbackProblem> {
        let http = self
            .http()
            .map_err(|e| CallbackProblem::Transport(e.to_string()))?;
        finish(
            http.as_ref(),
            &self.attempts,
            &self.metadata,
            &self.config.client_auth(),
            &self.config.redirect_url,
            KirinoCallback::new(query, binding, &[]),
        )
        .await
    }

    /// Where the browser should land after a completed sign-in: the attempt's
    /// return address, re-checked on the way out (`None` = the console root).
    #[must_use]
    pub fn landing(&self, login: &RelayLogin) -> Option<String> {
        login
            .return_to
            .as_deref()
            .and_then(|raw| safe_return_path(raw, &self.config.allowed_return_origins))
    }
}

/// Fresh browser binding: 32 bytes of OS randomness, hex. Unguessable and
/// distinct per attempt (getrandom is already in the dependency tree).
fn new_browser_binding() -> String {
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).expect("OS entropy is available on every supported platform");
    raw.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Whether the binding cookie may carry `Secure`: only over HTTPS — either
/// directly or behind a TLS-terminating proxy that sets
/// `X-Forwarded-Proto: https`. A Secure cookie over plain HTTP is silently
/// dropped by browsers, which would brick a local `noa-server` sign-in, so
/// the flag follows the request scheme.
#[must_use]
pub fn flow_cookie_secure(uri_scheme: Option<&str>, forwarded_proto: Option<&str>) -> bool {
    if uri_scheme.is_some_and(|s| s.eq_ignore_ascii_case("https")) {
        return true;
    }
    forwarded_proto.is_some_and(|v| {
        v.split(',')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case("https")
    })
}

/// The `Set-Cookie` value that binds the attempt to this browser.
#[must_use]
pub fn flow_cookie(value: &str, max_age_secs: u64, secure: bool) -> String {
    format!(
        "{FLOW_COOKIE_NAME}={value}; HttpOnly; SameSite=Lax; Path={FLOW_COOKIE_PATH}; Max-Age={max_age_secs}{}",
        if secure { "; Secure" } else { "" }
    )
}

/// The `Set-Cookie` value that CLEARS the binding (the callback answers with
/// it once an attempt was actually spent).
#[must_use]
pub fn clear_flow_cookie(secure: bool) -> String {
    format!(
        "{FLOW_COOKIE_NAME}=; HttpOnly; SameSite=Lax; Path={FLOW_COOKIE_PATH}; Max-Age=0{}",
        if secure { "; Secure" } else { "" }
    )
}

/// One value out of a `Cookie` header.
#[must_use]
pub fn cookie_value(header: &str, name: &str) -> Option<String> {
    header.split(';').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k.trim() == name).then(|| v.trim().to_string())
    })
}

/// Whether the callback's terminal answer should clear the binding cookie:
/// only when the request actually VERIFIED against a live attempt. Clearing
/// on a probe would let any third-party link wipe a victim's in-flight
/// binding, so an unknown, replayed or expired `state` — a request that
/// matched nothing usable — must NOT clear (its cookie is equally past its
/// Max-Age, so nothing is lost by not clearing).
#[must_use]
pub fn should_clear_flow_cookie(result: &std::result::Result<RelayLogin, CallbackProblem>) -> bool {
    !matches!(
        result,
        Err(CallbackProblem::UnknownState | CallbackProblem::MissingState)
    )
}

// ── account mapping ────────────────────────────────────────────────────────

/// What a relay identity maps onto: the user row's name and role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayAccount {
    pub name: String,
    pub role: String,
}

/// The relay-vouched identity cannot be keyed onto a noa user row.
#[derive(Debug, thiserror::Error)]
pub enum AccountError {
    /// The provider vouched for a visitor but named no address noa can
    /// derive a display name from (the join key is the subject; the name
    /// is what people see).
    #[error("the relay source named no email address for this identity")]
    NoEmail,
    /// The provider explicitly said the email is NOT verified: an address
    /// the source does not vouch for is refused, not displayed.
    #[error("the relay source reported this identity's email as unverified")]
    EmailUnverified,
    /// The address's local part cannot be made a valid user name.
    #[error("the relay identity cannot be mapped onto a user name: {0}")]
    Name(#[from] anyhow::Error),
    /// The derived name already belongs to a row joined to a DIFFERENT
    /// relay subject (or to an administrator-minted row): the account
    /// take-over the door exists to make impossible.
    #[error("the user name '{name}' is already joined to another identity")]
    NameTaken { name: String },
    /// The role the environment asked for is not one noa knows.
    #[error("{DEFAULT_ROLE_ENV} must be one of {joined}; got {got:?}")]
    Role { got: String, joined: String },
    /// The registry write failed.
    #[error("the user registry could not record the relay identity: {0}")]
    Store(String),
}

/// Derive the noa user name from a relay-vouched email: the local part,
/// lowercased, with every run of characters outside `[a-z0-9-]` folded to
/// one `-`, then trimmed of leading/trailing/double `-` and cut to 64
/// characters; a leading digit is fine, a leading `-` is not. The mapping
/// is deterministic, so the same address always lands on the same row.
///
/// # Errors
///
/// [`AccountError::NoEmail`] when the identity carries no address; the
/// derived name is validated through noa's own grammar and refused with
/// [`AccountError::Name`] when it cannot be made one.
pub fn account_name_from(profile: &ProviderIdentity) -> std::result::Result<String, AccountError> {
    let email = profile
        .email
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .or_else(|| {
            // A mail-shaped preferred_username / username stands in for a
            // missing email (arona's rule: the source's word is the
            // authority, and some providers only stamp the username).
            profile
                .username
                .as_deref()
                .map(str::trim)
                .filter(|u| u.contains('@'))
        })
        .ok_or(AccountError::NoEmail)?;
    let local = email.split('@').next().unwrap_or("").to_ascii_lowercase();
    let mut folded = String::with_capacity(local.len());
    let mut last_dash = false;
    for ch in local.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            folded.push(ch);
            last_dash = false;
        } else if !last_dash && !folded.is_empty() {
            folded.push('-');
            last_dash = true;
        }
    }
    while folded.ends_with('-') {
        folded.pop();
    }
    let name = folded.chars().take(64).collect::<String>();
    validate_name(&name).map_err(|e| AccountError::Name(anyhow!("{e} (from {email})")))?;
    Ok(name)
}

/// The role a NEW relay identity takes.
///
/// The first user on an EMPTY table bootstraps as `admin` (the instance's
/// first human — the same first-user rule arona's relay door applies); every
/// later one takes `NOA_AUTH_RELAY_DEFAULT_ROLE` (`admin` | `operator` |
/// `reader`), defaulting to `reader`. An existing row keeps its role: a
/// re-login never re-grants, and an administrator's rotation sticks.
///
/// # Errors
///
/// [`AccountError::Role`] when the environment names a role noa does not
/// know — fail-closed at sign-in time rather than guessing.
pub fn role_for_new(
    compute_default: impl FnOnce() -> String,
    table_empty: bool,
) -> std::result::Result<String, AccountError> {
    if table_empty {
        return Ok("admin".to_string());
    }
    // The environment's word is normalised here, once: trimmed,
    // case-folded, and EMPTY meaning the documented default (`reader`) —
    // an operator who never set the variable gets the default, never a
    // refusal.
    let role = compute_default();
    let role = role.trim().to_ascii_lowercase();
    let role = if role.is_empty() {
        "reader".to_string()
    } else {
        role
    };
    if ROLES.contains(&role.as_str()) {
        Ok(role)
    } else {
        Err(AccountError::Role {
            got: role,
            joined: ROLES.join("|"),
        })
    }
}

/// The account half of the callback. The JOIN KEY is kirino's
/// `ExternalIdentity` (provider + issuer + subject), exactly as the upstream
/// contract names it — never the email:
///
/// * a row already JOINED to this subject is reused (token rotated, role
///   kept) — the same person signs in to the same account every time;
/// * an unknown subject gets a NEW row whose display name is derived from
///   the email's local part; if that name is already taken by a row joined
///   to another subject (or minted by an administrator), the sign-in is
///   REFUSED rather than the row taken over — two identities whose emails
///   share a local part stay two accounts;
/// * an email the provider marks UNVERIFIED is refused outright
///   (`email_verified == Some(false)`); an absent claim is accepted because
///   the email is display-only here and joins nothing.
///
/// # Errors
///
/// [`AccountError`] for an unverified email, a name that cannot be derived
/// or is taken by another identity, a role the environment mis-names, or a
/// registry write that fails.
pub async fn provision(
    state: &AppState,
    login: &RelayLogin,
) -> std::result::Result<(String, String, String), AccountError> {
    let profile = &login.profile;
    if profile.email_verified == Some(false) {
        return Err(AccountError::EmailUnverified);
    }
    // The join key is kirino's, built by kirino's `finish` from the
    // provider metadata and the identity it read — noa spells it into its
    // canonical form and stores nothing else.
    let join_key = relay_join_key(&login.identity);
    let joined = state
        .user_registry
        .find_by_join_key(&join_key)
        .await
        .map_err(|e| AccountError::Store(e.to_string()))?;
    let (name, existing) = match joined {
        Some(entry) => (entry.name.clone(), Some(entry)),
        None => {
            let name = account_name_from(profile)?;
            // A row under this name that is NOT joined to this subject is
            // someone else's (another relay identity, or an administrator's
            // mint): refuse rather than take it over.
            if let Some(taken) = state.user_registry.get(&name).await.ok().flatten() {
                return Err(AccountError::NameTaken { name: taken.name });
            }
            (name, None)
        }
    };
    let role = match &existing {
        Some(entry) => entry.role.clone(),
        None => {
            let table_empty = state
                .user_registry
                .list()
                .await
                .map(|users| users.is_empty())
                .unwrap_or(false);
            role_for_new(
                || {
                    std::env::var(DEFAULT_ROLE_ENV)
                        .unwrap_or_default()
                        .trim()
                        .to_ascii_lowercase()
                },
                table_empty,
            )?
        }
    };
    let minted = state
        .user_registry
        .mint_relay(&name, &role, &join_key, None)
        .await
        .map_err(|e| AccountError::Store(e.to_string()))?;
    Ok((name, role, minted.raw_token))
}

// ── the exchange REPLY ─────────────────────────────────────────────────────

/// The callback's success body: the session credential (a registry token,
/// carried to the console exactly as the connect card would have stored it)
/// plus the server's landing decision. [`LoginSession`] is the wire
/// contract; the TypeScript binding is generated from it (never hand-written).
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/login_session.ts")]
pub struct LoginSession {
    /// The registry token to present as `Authorization: Bearer …`.
    pub token: String,
    /// The user name it resolves to.
    pub name: String,
    /// `admin` | `operator` | `reader`.
    pub role: String,
    /// Where the SERVER decided this sign-in lands (a same-origin path, or
    /// absent when it named no address — the console then lands on its root).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub landing: Option<String>,
}

/// The callback's refusal body: the family's `{error, error_description}`
/// envelope, with a category word (never a secret, never a URL).
#[derive(Debug, Clone, Serialize)]
pub struct RelayRefusal {
    pub error: String,
    pub error_description: String,
}

/// A provider-side error code (kirino forwards the RFC codes verbatim) or
/// the relay's own category word for the `error` field.
#[must_use]
pub fn refusal_code(problem: &CallbackProblem) -> String {
    use CallbackProblem as P;
    match problem {
        // The provider's own RFC 6749 code travels verbatim so hikari's
        // shared table reads it as the same sentence everywhere.
        P::ProviderDenied { error, .. } => error.clone(),
        P::UnknownState | P::MissingState => "state".to_string(),
        P::BindingMismatch => "binding".to_string(),
        P::Transport(_) => "unreachable".to_string(),
        _ => "relay_failed".to_string(),
    }
}

/// The HTTP status of a refusal.
#[must_use]
pub fn refusal_status(problem: &CallbackProblem) -> StatusCode {
    use CallbackProblem as P;
    match problem {
        // The browser's own inputs are unusable: a replayed/expired state,
        // a missing pair, a binding that does not match. Not retryable
        // with the same URL; the recovery is the sign-in card.
        P::UnknownState | P::MissingState | P::BindingMismatch | P::MissingCode => {
            StatusCode::BAD_REQUEST
        }
        // The provider refused the visitor (denied consent, bad client…).
        P::ProviderDenied { .. } => StatusCode::UNAUTHORIZED,
        // Everything else is the source's or the network's fault.
        _ => StatusCode::BAD_GATEWAY,
    }
}

/// The one-line human description of a refusal (a category, never the
/// transport's error text — which can carry a URL or a response body).
#[must_use]
pub fn refusal_description(problem: &CallbackProblem) -> String {
    use CallbackProblem as P;
    match problem {
        P::ProviderDenied { description, .. } => description
            .clone()
            .filter(|d| !d.trim().is_empty())
            .unwrap_or_else(|| "the login source refused the sign-in".to_string()),
        P::UnknownState | P::MissingState => {
            "this sign-in link has already been used or has expired; start again".to_string()
        }
        P::BindingMismatch => {
            "this sign-in was started in a different browser; start again here".to_string()
        }
        P::MissingCode => "the login source returned without a code; start again".to_string(),
        P::Transport(_) => "the login source could not be reached; retry shortly".to_string(),
        _ => "the sign-in could not be completed; start again".to_string(),
    }
}

// ── HTTP handlers ───────────────────────────────────────────────────────────

/// `GET /api/auth/methods` — the login-policy document (kirino's
/// `LoginPolicy`, the family's discovery contract). Unauthenticated by
/// design: the browser must learn the door before it holds a credential.
///
/// A relay-shaped document that fails validation is never published — the
/// route answers 500 with the violation's category (the server refuses to
/// hand a UI a policy it cannot honour).
pub async fn methods(State(state): State<AppState>) -> Response {
    let Some(door) = &state.relay else {
        return Json(LoginPolicy::local()).into_response();
    };
    match door.login_policy() {
        Ok(policy) => Json(policy).into_response(),
        Err(violation) => {
            tracing::error!(error = %violation, "the login policy disagrees with itself");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(RelayRefusal {
                    error: "policy_invalid".to_string(),
                    error_description: violation.to_string(),
                }),
            )
                .into_response()
        }
    }
}

/// `GET /api/auth/relay/begin?<return_param>=/…` — the relay ENTRY.
/// Redirects the browser to the central login site's authorize endpoint
/// with `state` + a PKCE(S256) challenge + a nonce parked server-side
/// (kirino's protocol core), plus the HttpOnly binding cookie that ties the
/// parked attempt to THIS browser. The return address rides the parked
/// attempt, never the browser, and is sanitised on the way in.
pub async fn begin(
    State(state): State<AppState>,
    uri: Uri,
    headers: axum::http::HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let Some(RelayDoor::Relay(service)) = &state.relay else {
        return unconfigured();
    };
    // The return address is read under the source's own parameter name
    // (`AUTH_RELAY_RETURN_PARAM`, default `return_to`); a request may also
    // spell it `return` (the family's short form).
    let raw_return = params
        .get(&service.config.return_param)
        .or_else(|| params.get("return"));
    let started = match service.begin(raw_return.map(String::as_str)).await {
        Ok(started) => started,
        Err(error) => {
            tracing::warn!(error = %error, "relay sign-in could not start");
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(RelayRefusal {
                    error: "temporarily_unavailable".to_string(),
                    error_description: "the sign-in could not be started; retry shortly"
                        .to_string(),
                }),
            )
                .into_response();
        }
    };
    let Ok(location) = HeaderValue::from_str(started.target.as_str()) else {
        // A target that cannot be a header value answers an error instead of
        // panicking; the attempt expires unused.
        tracing::error!("relay authorize target is not a valid Location value");
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(RelayRefusal {
                error: "temporarily_unavailable".to_string(),
                error_description: "the sign-in target is misconfigured".to_string(),
            }),
        )
            .into_response();
    };
    let secure = flow_cookie_secure(uri.scheme_str(), forwarded_proto(&headers));
    let mut response = Response::new(axum::body::Body::empty());
    *response.status_mut() = StatusCode::FOUND;
    response.headers_mut().insert(header::LOCATION, location);
    if let Ok(value) = HeaderValue::from_str(&flow_cookie(
        &started.binding,
        u64::try_from(ATTEMPT_TTL_SECS).unwrap_or(0),
        secure,
    )) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

/// `GET /api/auth/relay/callback?code=…&state=…` — spend the one-time
/// attempt, verify the binding, exchange the code, read the identity and
/// mint the local session; answers [`LoginSession`].
///
/// This is the API face of the callback: the browser never navigates here.
/// The console's SPA landing page (`/oauth/callback`) receives the redirect,
/// fetches this route with `Accept: application/json` (the binding cookie
/// rides along — its Path covers both relay routes), stores the token and
/// continues to the landing path.
pub async fn callback(
    State(state): State<AppState>,
    uri: Uri,
    headers: axum::http::HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let Some(RelayDoor::Relay(service)) = &state.relay else {
        return unconfigured();
    };
    let secure = flow_cookie_secure(uri.scheme_str(), forwarded_proto(&headers));
    let query = RelayCallbackQuery {
        code: params.get("code").cloned(),
        state: params.get("state").cloned(),
        error: params.get("error").cloned(),
        error_description: params.get("error_description").cloned(),
    };
    let binding = headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|header| cookie_value(header, FLOW_COOKIE_NAME));
    let result = service.finish(&query, binding.as_deref()).await;
    answer(&state, result, secure).await
}

fn forwarded_proto(headers: &axum::http::HeaderMap) -> Option<&str> {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
}

/// Render the callback's terminal answer.
///
/// * A flow was evaluated (success or refusal): the binding cookie is
///   cleared — the attempt is spent, and no stale binding may survive it. A
///   request that never touched a live attempt clears NOTHING (see
///   [`should_clear_flow_cookie`]).
/// * The success body is [`LoginSession`]; a refusal is the
///   `{error, error_description}` envelope with a category word.
async fn answer(
    state: &AppState,
    result: std::result::Result<RelayLogin, CallbackProblem>,
    secure: bool,
) -> Response {
    let clear = should_clear_flow_cookie(&result);
    let (status, body) = match &result {
        Ok(login) => match provision(state, login).await {
            Ok((name, role, token)) => {
                let session = LoginSession {
                    token,
                    name,
                    role,
                    landing: None,
                };
                let mut session = session;
                // The landing verdict is the SERVICE's (the attempt's return
                // address re-checked on the way out).
                if let Some(RelayDoor::Relay(service)) = &state.relay {
                    session.landing = service.landing(login);
                }
                (
                    StatusCode::OK,
                    serde_json::to_value(session).unwrap_or_default(),
                )
            }
            Err(error) => {
                tracing::warn!(error = %error, "relay identity could not be mapped onto an account");
                (
                    StatusCode::FORBIDDEN,
                    serde_json::json!({
                        "error": "unlinked",
                        "error_description": error.to_string(),
                    }),
                )
            }
        },
        Err(problem) => {
            tracing::info!(code = %refusal_code(problem), "relay sign-in refused");
            (
                refusal_status(problem),
                serde_json::to_value(RelayRefusal {
                    error: refusal_code(problem),
                    error_description: refusal_description(problem),
                })
                .unwrap_or_default(),
            )
        }
    };
    let mut response = (status, Json(body)).into_response();
    if clear {
        let value = HeaderValue::from_str(&clear_flow_cookie(secure));
        if let Ok(value) = value {
            response.headers_mut().insert(header::SET_COOKIE, value);
        }
    }
    response
}

/// The relay routes on a token-shaped deployment: the door does not exist.
fn unconfigured() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(RelayRefusal {
            error: "not_configured".to_string(),
            error_description: "this server has no relay login source configured".to_string(),
        }),
    )
        .into_response()
}

/// The auth posture word `/api/health` reports for a door.
#[must_use]
pub fn posture(door: Option<&RelayDoor>) -> &'static str {
    door.map_or("token", RelayDoor::posture)
}

/// Re-exported so the server binary's startup names the mode through this
/// module.
pub use kirino::auth::relay::mode_from_env as relay_mode_from_env;

/// A convenience for callers that only need "is this a relay deployment".
#[must_use]
pub fn is_relay(door: Option<&RelayDoor>) -> bool {
    matches!(door, Some(RelayDoor::Relay(_)))
}

/// Keep [`AuthMode`] in this module's vocabulary (the policy's mode word).
#[must_use]
pub fn mode_word(door: Option<&RelayDoor>) -> AuthMode {
    match door {
        Some(RelayDoor::Relay(_)) => AuthMode::Relay,
        _ => AuthMode::Local,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    // ── the policy document ──────────────────────────────────────────────

    fn relay_config() -> RelayConfig {
        RelayConfig::from_env_with(|name| match name {
            kirino::auth::relay::RELAY_ISSUER_ENV => Some("https://auth.example".into()),
            kirino::auth::relay::RELAY_CLIENT_ID_ENV => Some("noa".into()),
            kirino::auth::relay::RELAY_REDIRECT_URL_ENV => {
                Some("https://noa.example/oauth/callback".into())
            }
            kirino::auth::relay::RELAY_AUTHORIZE_URL_ENV => {
                Some("https://auth.example/oauth/authorize".into())
            }
            kirino::auth::relay::RELAY_TOKEN_URL_ENV => {
                Some("https://auth.example/oauth/token".into())
            }
            kirino::auth::relay::RELAY_USERINFO_URL_ENV => {
                Some("https://auth.example/api/oauth/userinfo".into())
            }
            kirino::auth::relay::RELAY_RETURN_ORIGINS_ENV => Some("https://noa.example".into()),
            _ => None,
        })
        .expect("valid relay env")
        .expect("configured")
    }

    fn relay_service() -> RelayService {
        RelayService::new(relay_config())
    }

    #[test]
    fn the_published_entry_is_the_mounted_begin_route() {
        // The policy must name the route this server actually mounts, or the
        // hand-off loops through the SPA fallback forever.
        let directive = relay_service()
            .login_policy()
            .expect("valid")
            .relay
            .expect("directive");
        assert_eq!(directive.entry, RELAY_ENTRY_PATH);
        assert_eq!(directive.entry, "/api/auth/relay/begin");
        assert!(!directive.entry.ends_with("/callback"));
    }

    #[test]
    fn the_published_policy_is_relay_shaped_and_validates() {
        let policy = relay_service().login_policy().expect("policy validates");
        assert_eq!(policy.mode, AuthMode::Relay);
        assert!(!policy.password, "relay mode offers no password card");
        assert!(policy.methods.is_empty(), "the source is the only entrance");
        let wire = serde_json::to_value(&policy).expect("serialises");
        assert_eq!(wire["version"], 1);
        assert_eq!(wire["mode"], "relay");
        assert_eq!(wire["password"], false);
        assert_eq!(wire["relay"]["entry"], RELAY_ENTRY_PATH);
        assert_eq!(wire["relay"]["return_param"], "return_to");
    }

    #[test]
    fn a_source_without_endpoints_refuses_to_start() {
        let cfg = RelayConfig::from_env_with(|name| match name {
            kirino::auth::relay::RELAY_ISSUER_ENV => Some("https://auth.example".into()),
            kirino::auth::relay::RELAY_CLIENT_ID_ENV => Some("noa".into()),
            kirino::auth::relay::RELAY_REDIRECT_URL_ENV => {
                Some("https://noa.example/oauth/callback".into())
            }
            kirino::auth::relay::RELAY_RETURN_ORIGINS_ENV => Some("https://noa.example".into()),
            _ => None,
        })
        .expect("valid env")
        .expect("configured");
        assert!(RelayService::try_new(cfg).is_err());
    }

    #[test]
    fn the_token_door_publishes_the_local_policy() {
        let door = RelayDoor::Token;
        let policy = door.login_policy().expect("valid");
        assert_eq!(policy.mode, AuthMode::Local);
        assert!(policy.password, "the token card is a password channel");
        assert!(policy.relay.is_none());
        assert_eq!(door.posture(), "token");
        assert_eq!(posture(None), "token");
        assert_eq!(
            posture(Some(&RelayDoor::Relay(Arc::new(relay_service())))),
            "relay"
        );
    }

    #[tokio::test]
    async fn begin_parks_a_bound_attempt_and_carries_pkce_and_state() {
        let svc = relay_service();
        let started = svc
            .begin(Some("/merge-requests?repo=demo"))
            .await
            .expect("begin");
        let pairs: HashMap<String, String> = started
            .target
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(
            started.target.as_str().split('?').next(),
            Some("https://auth.example/oauth/authorize")
        );
        assert_eq!(pairs.get("response_type").map(String::as_str), Some("code"));
        assert_eq!(pairs.get("client_id").map(String::as_str), Some("noa"));
        assert_eq!(
            pairs.get("redirect_uri").map(String::as_str),
            Some("https://noa.example/oauth/callback")
        );
        // PKCE S256 is always on; the nonce rides the request too.
        assert_eq!(
            pairs.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        assert!(pairs.get("code_challenge").is_some_and(|v| v.len() == 43));
        assert!(pairs.get("nonce").is_some_and(|v| !v.is_empty()));
        let state = pairs.get("state").cloned().expect("state");
        let parked = svc.attempts().peek(&state).expect("attempt parked");
        assert_eq!(
            parked.return_to.as_deref(),
            Some("/merge-requests?repo=demo")
        );
        assert_eq!(
            parked.browser_binding.as_deref(),
            Some(started.binding.as_str())
        );
    }

    #[tokio::test]
    async fn begin_drops_an_off_origin_return_address() {
        let svc = relay_service();
        let started = svc
            .begin(Some("https://evil.example/"))
            .await
            .expect("begin");
        let state = started
            .target
            .query_pairs()
            .find(|(k, _)| k == "state")
            .map(|(_, v)| v.into_owned())
            .expect("state");
        let parked = svc.attempts().peek(&state).expect("attempt parked");
        assert_eq!(parked.return_to, None, "never forwarded, never stored");
    }

    #[tokio::test]
    async fn an_unknown_state_is_refused_and_clears_nothing() {
        let svc = relay_service();
        let query = RelayCallbackQuery {
            code: Some("c".into()),
            state: Some("never-issued".into()),
            error: None,
            error_description: None,
        };
        let result = svc.finish(&query, Some("binding")).await;
        assert!(matches!(result, Err(CallbackProblem::UnknownState)));
        assert!(!should_clear_flow_cookie(&result));
    }

    // ── the cookies ──────────────────────────────────────────────────────

    #[test]
    fn the_binding_cookie_is_httponly_lax_and_scoped_to_the_relay_routes() {
        let value = flow_cookie("abc", 600, true);
        assert!(value.starts_with(
            "noa_oauth_flow=abc; HttpOnly; SameSite=Lax; Path=/api/auth/relay; Max-Age=600; Secure"
        ));
        let cleared = clear_flow_cookie(true);
        assert!(cleared.starts_with(
            "noa_oauth_flow=; HttpOnly; SameSite=Lax; Path=/api/auth/relay; Max-Age=0; Secure"
        ));
        assert_eq!(
            cookie_value("a=1; noa_oauth_flow=xyz; b=2", FLOW_COOKIE_NAME).as_deref(),
            Some("xyz")
        );
        assert_eq!(cookie_value("a=1; b=2", FLOW_COOKIE_NAME), None);
    }

    #[test]
    fn secure_follows_the_request_scheme_or_the_proxy_header() {
        assert!(flow_cookie_secure(Some("https"), None));
        assert!(!flow_cookie_secure(Some("http"), None));
        assert!(flow_cookie_secure(None, Some("https")));
        assert!(flow_cookie_secure(Some("http"), Some("https, http")));
        assert!(!flow_cookie_secure(Some("http"), Some("http")));
    }

    // ── account mapping ──────────────────────────────────────────────────

    fn profile(email: Option<&str>, username: Option<&str>) -> ProviderIdentity {
        ProviderIdentity {
            subject: "sub-1".into(),
            username: username.map(Into::into),
            email: email.map(Into::into),
            email_verified: None,
            display_name: None,
            issuer: None,
            claims: serde_json::Value::Null,
        }
    }

    /// A completed relay sign-in as kirino's `finish` hands it to the host:
    /// the `ExternalIdentity` (the JOIN KEY, built by kirino from the provider
    /// metadata) beside the profile it read.
    fn login(subject: &str, profile: ProviderIdentity) -> RelayLogin {
        RelayLogin {
            identity: kirino::auth::identity::external::ExternalIdentity {
                provider: "relay".into(),
                issuer: Some("https://auth.example".into()),
                subject: subject.into(),
            },
            profile,
            return_to: None,
        }
    }

    #[test]
    fn the_account_name_is_the_email_local_part_in_noa_grammar() {
        assert_eq!(
            account_name_from(&profile(Some("Ada.Lovelace@Example.com"), None)).unwrap(),
            "ada.lovelace".replace('.', "-")
        );
        assert_eq!(
            account_name_from(&profile(Some("ops+noa@x.io"), None)).unwrap(),
            "ops-noa"
        );
        assert_eq!(
            account_name_from(&profile(Some("7lead@x.io"), None)).unwrap(),
            "7lead"
        );
        assert_eq!(
            account_name_from(&profile(Some("-trim-@x.io"), None)).unwrap(),
            "trim"
        );
        assert_eq!(
            account_name_from(&profile(Some("a@x.io"), Some("ignored"))).unwrap(),
            "a"
        );
    }

    #[test]
    fn a_mail_shaped_username_stands_in_for_a_missing_email() {
        assert_eq!(
            account_name_from(&profile(None, Some("Someone@x.io"))).unwrap(),
            "someone"
        );
    }

    #[test]
    fn an_identity_without_an_address_or_an_unusable_one_is_refused() {
        assert!(matches!(
            account_name_from(&profile(None, None)),
            Err(AccountError::NoEmail)
        ));
        assert!(matches!(
            account_name_from(&profile(None, Some("not-an-address"))),
            Err(AccountError::NoEmail)
        ));
        assert!(matches!(
            account_name_from(&profile(Some("   ",), None)),
            Err(AccountError::NoEmail)
        ));
        assert!(matches!(
            account_name_from(&profile(Some("@x.io"), None)),
            Err(AccountError::Name(_))
        ));
        assert!(matches!(
            account_name_from(&profile(Some("!!@x.io"), None)),
            Err(AccountError::Name(_))
        ));
    }

    #[test]
    fn the_first_relay_user_bootstraps_admin_and_later_ones_take_the_default_role() {
        assert_eq!(role_for_new(|| "reader".into(), true).unwrap(), "admin");
        assert_eq!(
            role_for_new(|| "operator".into(), false).unwrap(),
            "operator"
        );
        assert_eq!(role_for_new(|| "READER".into(), false).unwrap(), "reader");
        // An operator who never set NOA_AUTH_RELAY_DEFAULT_ROLE gets the
        // documented default — an empty or blank variable is never a refusal.
        assert_eq!(role_for_new(|| String::new(), false).unwrap(), "reader");
        assert_eq!(role_for_new(|| "   ".into(), false).unwrap(), "reader");
        assert_eq!(role_for_new(|| " Admin ".into(), false).unwrap(), "admin");
        assert!(matches!(
            role_for_new(|| "root".into(), false),
            Err(AccountError::Role { .. })
        ));
    }

    // ── the refusal envelope ─────────────────────────────────────────────

    #[test]
    fn a_provider_denial_maps_to_unauthorized_with_the_code_verbatim() {
        let problem = CallbackProblem::ProviderDenied {
            error: "access_denied".into(),
            description: Some("the user said no".into()),
        };
        assert_eq!(refusal_status(&problem), StatusCode::UNAUTHORIZED);
        assert_eq!(refusal_code(&problem), "access_denied");
        assert_eq!(refusal_description(&problem), "the user said no");
    }

    #[test]
    fn protocol_refusals_map_to_bad_request_and_the_network_to_bad_gateway() {
        assert_eq!(
            refusal_status(&CallbackProblem::UnknownState),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            refusal_status(&CallbackProblem::BindingMismatch),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            refusal_status(&CallbackProblem::MissingCode),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            refusal_status(&CallbackProblem::Transport("e".into())),
            StatusCode::BAD_GATEWAY
        );
        assert_eq!(refusal_code(&CallbackProblem::BindingMismatch), "binding");
        assert_eq!(
            refusal_code(&CallbackProblem::Transport("e".into())),
            "unreachable"
        );
        // The transport's error text never reaches the description (it can
        // carry a URL or a response body).
        assert_eq!(
            refusal_description(&CallbackProblem::Transport(
                "https://secret.example/ token=abc".into()
            )),
            "the login source could not be reached; retry shortly"
        );
    }

    // ── the routes ───────────────────────────────────────────────────────

    /// redb is file-backed; the tests give it a scratch file that dies with
    ///  the TempDir (the same fixture rpc.rs's tests use).
    fn scratch_db() -> (tempfile::TempDir, Arc<redb::Database>) {
        let tmp = tempfile::TempDir::new().expect("tmp");
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("relay.redb"))
                .expect("db"),
        );
        (tmp, db)
    }

    fn app(door: Option<RelayDoor>) -> axum::Router {
        app_with_state(door).0
    }

    /// The mounted routes AND the state behind them (the route tests read
    /// the registry back through the SAME state the handlers wrote to).
    fn app_with_state(door: Option<RelayDoor>) -> (axum::Router, AppState) {
        let (_tmp, db) = scratch_db();
        let state = AppState::new(db)
            .with_api_token("bootstrap-token".to_string())
            .with_relay_door(door);
        let router = crate::server::router(state.clone());
        (router, state)
    }

    #[tokio::test]
    async fn discovery_is_unauthenticated_and_answers_the_relay_document() {
        let door = RelayDoor::Relay(Arc::new(relay_service()));
        let response = app(Some(door))
            .oneshot(
                Request::builder()
                    .uri(METHODS_PATH)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(doc["mode"], "relay");
        assert_eq!(doc["relay"]["entry"], RELAY_ENTRY_PATH);
    }

    #[tokio::test]
    async fn discovery_on_a_token_door_answers_the_local_document() {
        let response = app(None)
            .oneshot(
                Request::builder()
                    .uri(METHODS_PATH)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(doc["mode"], "local");
        assert_eq!(doc["password"], true);
    }

    #[tokio::test]
    async fn the_entry_redirects_with_the_binding_cookie() {
        let door = RelayDoor::Relay(Arc::new(relay_service()));
        let response = app(Some(door))
            .oneshot(
                Request::builder()
                    .uri(format!("{RELAY_ENTRY_PATH}?return_to=%2Fmerge-requests"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FOUND);
        let location = response
            .headers()
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(location.starts_with("https://auth.example/oauth/authorize?"));
        assert!(location.contains("redirect_uri=https%3A%2F%2Fnoa.example%2Foauth%2Fcallback"));
        let cookie = response
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(cookie.starts_with("noa_oauth_flow="));
        assert!(cookie.contains("HttpOnly"));
        assert!(cookie.contains("Path=/api/auth/relay"));
        // Plain HTTP in the test: no Secure flag, or the browser would drop it.
        assert!(!cookie.contains("; Secure"));
    }

    #[tokio::test]
    async fn the_relay_routes_answer_not_configured_on_a_token_door() {
        for path in [RELAY_ENTRY_PATH, RELAY_CALLBACK_PATH] {
            let response = app(None)
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let doc: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(doc["error"], "not_configured");
        }
    }

    #[tokio::test]
    async fn the_callback_refuses_a_missing_state_without_touching_the_network() {
        let door = RelayDoor::Relay(Arc::new(relay_service()));
        let response = app(Some(door))
            .oneshot(
                Request::builder()
                    .uri(format!("{RELAY_CALLBACK_PATH}?code=c"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let clears_nothing = response.headers().get(header::SET_COOKIE).is_none();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(doc["error"], "state");
        // An unknown/missing state clears nothing: a third-party link must not
        // wipe a victim's in-flight binding.
        assert!(clears_nothing);
    }

    #[tokio::test]
    async fn the_bearer_wall_still_covers_the_api_on_a_relay_door() {
        // Mounting the door OUTSIDE the bearer layer must not open a hole
        // into it: a credential-less API call still answers 401.
        let door = RelayDoor::Relay(Arc::new(relay_service()));
        let response = app(Some(door))
            .oneshot(
                Request::builder()
                    .uri("/api/v1/repos")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn health_reports_the_relay_posture() {
        let door = RelayDoor::Relay(Arc::new(relay_service()));
        let response = app(Some(door))
            .oneshot(
                Request::builder()
                    .uri("/api/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(doc["auth"], "relay");
    }

    #[tokio::test]
    async fn a_relay_identity_provisions_a_user_row_and_mints_a_registry_token() {
        let (_tmp, db) = scratch_db();
        let state = AppState::new(db).with_api_token("bootstrap-token".to_string());
        let first = provision(
            &state,
            &login("sub-1", profile(Some("First.Human@x.io"), None)),
        )
        .await
        .unwrap();
        assert_eq!(first.0, "first-human");
        assert_eq!(first.1, "admin", "the first user bootstraps admin");
        assert!(!first.2.is_empty());
        // The minted token resolves through the SAME middleware path.
        let identity = state
            .user_registry
            .resolve(&first.2)
            .await
            .expect("resolves");
        assert_eq!(identity.name, "first-human");
        assert_eq!(identity.role, "admin");
        // The row is JOINED to the subject, not the email.
        let row = state
            .user_registry
            .get("first-human")
            .await
            .unwrap()
            .unwrap();
        assert!(row
            .relay_subject
            .as_deref()
            .is_some_and(|k| k.ends_with("|sub-1")));
        // A second identity takes the default role.
        let second = provision(&state, &login("sub-2", profile(Some("second@x.io"), None)))
            .await
            .unwrap();
        assert_eq!(second.1, "reader");
        // A re-login of the first keeps its role and rotates the token.
        let again = provision(
            &state,
            &login("sub-1", profile(Some("First.Human@x.io"), None)),
        )
        .await
        .unwrap();
        assert_eq!(again.1, "admin");
        assert_ne!(again.2, first.2);
        assert!(
            state.user_registry.resolve(&first.2).await.is_none(),
            "the old token is spent"
        );
        assert!(state.user_registry.resolve(&again.2).await.is_some());
    }

    #[tokio::test]
    async fn provisioning_an_addressless_identity_is_refused() {
        let (_tmp, db) = scratch_db();
        let state = AppState::new(db).with_api_token("bootstrap-token".to_string());
        assert!(matches!(
            provision(&state, &login("sub-1", profile(None, None))).await,
            Err(AccountError::NoEmail)
        ));
    }

    // ── adv S2-1: the subject is the join key ────────────────────────────

    #[tokio::test]
    async fn the_same_subject_rejoins_the_same_row_however_its_email_is_respelled() {
        let (_tmp, db) = scratch_db();
        let state = AppState::new(db).with_api_token("bootstrap-token".to_string());
        let first = provision(&state, &login("sub-1", profile(Some("ada@x.io"), None)))
            .await
            .unwrap();
        // A later login of the SAME subject under a differently spelled
        // address is the same person: same row, same role, token rotated —
        // and no second row is created.
        let again = provision(
            &state,
            &login("sub-1", profile(Some("Ada.Lovelace@y.io"), None)),
        )
        .await
        .unwrap();
        assert_eq!(again.0, first.0);
        assert_eq!(again.0, "ada");
        assert_eq!(again.1, "admin");
        assert_ne!(again.2, first.2);
        assert_eq!(state.user_registry.list().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_different_subject_cannot_take_over_a_row_with_the_same_email_local_part() {
        let (_tmp, db) = scratch_db();
        let state = AppState::new(db).with_api_token("bootstrap-token".to_string());
        let first = provision(
            &state,
            &login("sub-admin", profile(Some("owner@x.io"), None)),
        )
        .await
        .unwrap();
        assert_eq!(first.1, "admin");
        // Another identity whose email shares the local part ("owner") but
        // is a DIFFERENT subject: refused — the admin row is not taken over,
        // and its token is not rotated.
        let takeover = provision(
            &state,
            &login("sub-attacker", profile(Some("owner@evil.example"), None)),
        )
        .await;
        assert!(
            matches!(takeover, Err(AccountError::NameTaken { ref name }) if name == "owner"),
            "{takeover:?}"
        );
        let row = state.user_registry.get("owner").await.unwrap().unwrap();
        assert_eq!(row.role, "admin");
        assert!(row
            .relay_subject
            .as_deref()
            .is_some_and(|k| k.ends_with("|sub-admin")));
        assert!(
            state.user_registry.resolve(&first.2).await.is_some(),
            "token untouched"
        );
        assert_eq!(state.user_registry.list().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_different_subject_cannot_take_over_an_administrator_minted_row_either() {
        let (_tmp, db) = scratch_db();
        let state = AppState::new(db).with_api_token("bootstrap-token".to_string());
        // An administrator minted "ops" by hand (no relay binding at all).
        state
            .user_registry
            .mint("ops", "operator", None)
            .await
            .unwrap();
        let takeover = provision(&state, &login("sub-x", profile(Some("ops@x.io"), None))).await;
        assert!(
            matches!(takeover, Err(AccountError::NameTaken { .. })),
            "{takeover:?}"
        );
        let row = state.user_registry.get("ops").await.unwrap().unwrap();
        assert_eq!(row.role, "operator");
        assert_eq!(row.relay_subject, None, "still not joined to anything");
    }

    #[tokio::test]
    async fn an_unverified_email_is_refused_and_maps_nothing() {
        let (_tmp, db) = scratch_db();
        let state = AppState::new(db).with_api_token("bootstrap-token".to_string());
        let mut unverified = profile(Some("who@x.io"), None);
        unverified.email_verified = Some(false);
        assert!(matches!(
            provision(&state, &login("sub-u", unverified)).await,
            Err(AccountError::EmailUnverified)
        ));
        assert!(state.user_registry.list().await.unwrap().is_empty());
        // An ABSENT claim is accepted: the email is display-only here, the
        // subject joins, so the source's silence about verification gives
        // the identity nothing it could abuse.
        let silent = profile(Some("who@x.io"), None);
        assert!(provision(&state, &login("sub-s", silent)).await.is_ok());
    }

    #[tokio::test]
    async fn an_administrator_rotation_keeps_the_relay_binding() {
        let (_tmp, db) = scratch_db();
        let state = AppState::new(db).with_api_token("bootstrap-token".to_string());
        provision(&state, &login("sub-1", profile(Some("ada@x.io"), None)))
            .await
            .unwrap();
        // users.create on the same name (an administrator's rotation) must
        // not unjoin the identity.
        state
            .user_registry
            .mint("ada", "reader", None)
            .await
            .unwrap();
        let row = state.user_registry.get("ada").await.unwrap().unwrap();
        assert!(row
            .relay_subject
            .as_deref()
            .is_some_and(|k| k.ends_with("|sub-1")));
        assert_eq!(row.role, "reader", "the rotation re-applied the role");
    }

    #[tokio::test]
    async fn a_pre_relay_row_without_the_binding_field_still_reads() {
        let (_tmp, db) = scratch_db();
        let state = AppState::new(db).with_api_token("bootstrap-token".to_string());
        state
            .user_registry
            .mint("legacy", "reader", None)
            .await
            .unwrap();
        // Write the row the way a pre-relay binary would have: the same
        // named map, minus the relay_subject member.
        let legacy = serde_json::json!({
            "name": "legacy",
            "token_sha256": "0".repeat(64),
            "role": "reader",
            "created_us": 1i64,
        });
        let bytes = rmp_serde::to_vec_named(&legacy).unwrap();
        let db2 = Arc::clone(&state.db);
        tokio::task::spawn_blocking(move || -> Result<()> {
            let txn = db2.begin_write()?;
            {
                use redb::ReadableTable;
                let mut table = txn.open_table(crate::server::user_registry::USERS)?;
                table.insert("legacy", bytes.as_slice())?;
            }
            txn.commit()?;
            Ok(())
        })
        .await
        .unwrap()
        .unwrap();
        let row = state.user_registry.get("legacy").await.unwrap().unwrap();
        assert_eq!(row.relay_subject, None, "the missing member reads as None");
        assert_eq!(row.role, "reader");
        assert_eq!(row.created_us, 1);
    }

    // ── mut S2-1: an incomplete relay env is an error naming the variable ──

    #[test]
    fn an_incomplete_relay_env_is_an_error_naming_the_missing_variable() {
        // A relay variable IS present, so this is a relay deployment whose
        // configuration is incomplete — it must not fall back to the token
        // door, and the refusal must name what is missing.
        let read = |name: &str| match name {
            kirino::auth::relay::RELAY_ISSUER_ENV => Some("https://auth.example".into()),
            _ => None,
        };
        let err = RelayConfig::from_env_with(read)
            .err()
            .expect("incomplete env refuses");
        let text = err.to_string();
        assert!(
            text.contains(kirino::auth::relay::RELAY_CLIENT_ID_ENV),
            "names the first missing variable: {text}"
        );
        // And the door itself, read through the same environment shape,
        // surfaces that refusal rather than Token.
        let door = RelayDoor::from_env_with(&read);
        assert!(door.is_err(), "{door:?}");
        assert!(door.unwrap_err().to_string().contains("AUTH_RELAY_"));
    }

    #[test]
    fn no_relay_variable_at_all_is_the_token_door_not_an_error() {
        // The opposite shape: nothing set is a legitimate token deployment.
        let door = RelayDoor::from_env_with(&|_| None).unwrap();
        assert!(matches!(door, RelayDoor::Token));
    }

    // ── mut S2-2: finish() with the binding, end to end on a stub transport ──

    /// kirino's one network seam, as a test double: a token endpoint that
    /// answers a bearer access token and a UserInfo endpoint that answers
    /// the identity. Nothing here opens a socket.
    struct StubSource {
        token_calls: std::sync::atomic::AtomicUsize,
        userinfo_calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl HttpFetcher for StubSource {
        async fn post_form(
            &self,
            _url: &url::Url,
            _params: &[(&str, &str)],
        ) -> Result<serde_json::Value> {
            self.token_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(serde_json::json!({
                "access_token": "at-1",
                "token_type": "Bearer",
                "expires_in": 3600,
            }))
        }
        async fn post_json(
            &self,
            _url: &url::Url,
            _body: &serde_json::Value,
        ) -> Result<serde_json::Value> {
            unreachable!("the relay source speaks form at the token endpoint")
        }
        async fn get_bearer(
            &self,
            _url: &url::Url,
            access_token: &str,
        ) -> Result<serde_json::Value> {
            assert_eq!(
                access_token, "at-1",
                "UserInfo is fetched with the minted token"
            );
            self.userinfo_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(serde_json::json!({
                "sub": "sub-ada",
                "email": "ada@x.io",
                "email_verified": true,
            }))
        }
    }

    async fn started_attempt(svc: &RelayService) -> (String, String, RelayCallbackQuery) {
        // Park an attempt the way the entry route does, and read its state
        // and binding back out of the store.
        let started = svc.begin(Some("/")).await.unwrap();
        let state = started
            .target
            .query_pairs()
            .find(|(k, _)| k == "state")
            .map(|(_, v)| v.into_owned())
            .unwrap();
        let binding = started.binding;
        let query = RelayCallbackQuery {
            code: Some("c-1".into()),
            state: Some(state.clone()),
            error: None,
            error_description: None,
        };
        (state, binding, query)
    }

    #[tokio::test]
    async fn finish_completes_with_the_browsers_own_binding_and_reads_the_identity() {
        let svc = relay_service();
        let (_state, binding, query) = started_attempt(&svc).await;
        let source = StubSource {
            token_calls: 0.into(),
            userinfo_calls: 0.into(),
        };
        // The host hands the binding the CALLBACK COOKIE carried — the one
        // the entry set on THIS browser — and kirino accepts it.
        let login = finish(
            &source,
            svc.attempts(),
            svc.provider_metadata(),
            &svc.config.client_auth(),
            &svc.config.redirect_url,
            KirinoCallback::new(&query, Some(binding.as_str()), &[]),
        )
        .await
        .expect("the browser that started the attempt completes it");
        assert_eq!(login.identity.subject, "sub-ada");
        assert_eq!(login.profile.email.as_deref(), Some("ada@x.io"));
        assert_eq!(login.profile.email_verified, Some(true));
        assert_eq!(
            source.token_calls.load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert_eq!(
            source
                .userinfo_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        // The state is spent: a replay finds nothing.
        assert!(svc.attempts().peek(&_state).is_none());
    }

    #[tokio::test]
    async fn finish_refuses_another_browsers_binding_before_any_network_call() {
        let svc = relay_service();
        let (_state, _binding, query) = started_attempt(&svc).await;
        let source = StubSource {
            token_calls: 0.into(),
            userinfo_calls: 0.into(),
        };
        let refused = finish(
            &source,
            svc.attempts(),
            svc.provider_metadata(),
            &svc.config.client_auth(),
            &svc.config.redirect_url,
            KirinoCallback::new(&query, Some("0000-not-the-binding"), &[]),
        )
        .await;
        assert!(
            matches!(refused, Err(CallbackProblem::BindingMismatch)),
            "{refused:?}"
        );
        assert_eq!(
            source.token_calls.load(std::sync::atomic::Ordering::SeqCst),
            0
        );
        // And the ABSENT binding (no cookie at all) is refused the same way.
        let (_state2, _b2, query2) = started_attempt(&svc).await;
        let refused2 = finish(
            &source,
            svc.attempts(),
            svc.provider_metadata(),
            &svc.config.client_auth(),
            &svc.config.redirect_url,
            KirinoCallback::new(&query2, None, &[]),
        )
        .await;
        assert!(
            matches!(refused2, Err(CallbackProblem::BindingMismatch)),
            "{refused2:?}"
        );
    }

    /// A door whose service carries the stub transport, so the ROUTES can
    /// be driven end to end without a socket.
    fn stubbed_door() -> RelayDoor {
        RelayDoor::Relay(Arc::new(RelayService::new(relay_config()).with_transport(
            Arc::new(StubSource {
                token_calls: 0.into(),
                userinfo_calls: 0.into(),
            }),
        )))
    }

    fn cookie_from(response: &axum::response::Response) -> String {
        response
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .and_then(|h| cookie_value(h, FLOW_COOKIE_NAME))
            .expect("the entry sets the binding cookie")
    }

    async fn body_json(response: axum::response::Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn the_callback_route_completes_end_to_end_with_the_cookie_the_entry_set() {
        // mut S2-2: the whole door through the MOUNTED routes. The entry sets
        // the binding cookie; the callback route reads THAT cookie off the
        // request and hands it to kirino, which accepts it — the reply is a
        // LoginSession whose token resolves to a row joined to the subject.
        let (app, db) = app_with_state(Some(stubbed_door()));
        let begun = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("{RELAY_ENTRY_PATH}?return_to=%2Fmerge-requests"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(begun.status(), StatusCode::FOUND);
        let binding = cookie_from(&begun);
        let location = begun
            .headers()
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap();
        let state = location
            .split('?')
            .nth(1)
            .unwrap()
            .split('&')
            .find(|kv| kv.starts_with("state="))
            .map(|kv| kv.split('=').nth(1).unwrap())
            .unwrap();
        let done = app
            .oneshot(
                Request::builder()
                    .uri(format!("{RELAY_CALLBACK_PATH}?code=c-1&state={state}"))
                    .header(header::COOKIE, format!("{FLOW_COOKIE_NAME}={binding}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(done.status(), StatusCode::OK, "{:?}", done.status());
        // The spent attempt clears the binding cookie.
        let cleared = done
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(cleared.contains("Max-Age=0"));
        let doc = body_json(done).await;
        assert_eq!(doc["name"], "ada");
        assert_eq!(doc["role"], "admin", "first user on an empty table");
        assert_eq!(doc["landing"], "/merge-requests");
        let token = doc["token"].as_str().unwrap();
        let identity = db.user_registry.resolve(token).await.expect("resolves");
        assert_eq!(identity.name, "ada");
        let row = db.user_registry.get("ada").await.unwrap().unwrap();
        assert!(row
            .relay_subject
            .as_deref()
            .is_some_and(|k| k.ends_with("|sub-ada")));
    }

    async fn start_state(app: &axum::Router) -> String {
        let begun = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(RELAY_ENTRY_PATH)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let location = begun
            .headers()
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap();
        location
            .split('?')
            .nth(1)
            .unwrap()
            .split('&')
            .find(|kv| kv.starts_with("state="))
            .map(|kv| kv.split('=').nth(1).unwrap().to_string())
            .unwrap()
    }

    #[tokio::test]
    async fn the_callback_route_refuses_another_browsers_cookie() {
        // mut S2-2: the route passes the cookie it was GIVEN to kirino, which
        // refuses with BindingMismatch before any network call. The state was
        // a live attempt and is now spent, so the stale binding IS cleared —
        // exactly arona's rule (only an unknown/missing state clears nothing).
        let app = app(Some(stubbed_door()));
        let state = start_state(&app).await;
        let refused = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("{RELAY_CALLBACK_PATH}?code=c-1&state={state}"))
                    .header(
                        header::COOKIE,
                        format!("{FLOW_COOKIE_NAME}=0000-not-the-binding"),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        let cleared = refused
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(
            cleared.contains("Max-Age=0"),
            "a spent attempt clears its binding: {cleared}"
        );
        let doc = body_json(refused).await;
        assert_eq!(doc["error"], "binding");
        // And the same attempt cannot be replayed, with or without a cookie.
        let replay = app
            .oneshot(
                Request::builder()
                    .uri(format!("{RELAY_CALLBACK_PATH}?code=c-1&state={state}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(replay.status(), StatusCode::BAD_REQUEST);
        assert!(
            replay.headers().get(header::SET_COOKIE).is_none(),
            "unknown state clears nothing"
        );
        assert_eq!(body_json(replay).await["error"], "state");
    }

    #[tokio::test]
    async fn the_callback_route_refuses_a_request_with_no_cookie() {
        // No cookie at all is the same as the wrong one: kirino compares
        // None against the binding the attempt parked and refuses.
        let app = app(Some(stubbed_door()));
        let state = start_state(&app).await;
        let refused = app
            .oneshot(
                Request::builder()
                    .uri(format!("{RELAY_CALLBACK_PATH}?code=c-1&state={state}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body_json(refused).await["error"], "binding");
    }

    fn door_relay(door: &RelayDoor) -> &RelayService {
        match door {
            RelayDoor::Relay(svc) => svc,
            RelayDoor::Token => panic!("not a relay door"),
        }
    }
}
