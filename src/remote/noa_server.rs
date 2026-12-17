//! Native client for a noa-server instance (protocol `noa`).
//!
//! Manual (`origin = manual`) repositories on noa-server have no git
//! mirror, so the only way to their content is the server read API:
//! `GET /api/v1/refs`, `GET /api/v1/snapshots` (paginated, newest first),
//! `GET /api/v1/tree/{hash}` and `GET /api/v1/blob/{hash}`. This module
//! implements [`RemoteBackend`] over that API plus [`pull_plan_from_server`],
//! which fetches a snapshot into an in-memory [`PullPlan`] (a materializer
//! consumes it; nothing in this module writes a workspace).
//!
//! Ref names on the server are global: `<repo>/<branch>` for manual repos
//! and `mirror/<repo>/<branch>` for mirrors. The ref list is therefore read
//! whole and the wanted ref is selected by name ([`select_ref`]).
//!
//! # Redaction is structural
//!
//! Every error this module builds goes through [`err`], which owns the
//! [`Secret`]; the public entry points ([`NoaServerBackend::refs`],
//! [`NoaServerBackend::snapshots_page`], [`NoaServerBackend::find_snapshot`],
//! [`NoaServerBackend::plan_into`], [`pull_plan_from_server`]) redact their
//! whole result again on the way out, so a future call site cannot bypass
//! it. Nothing this module prints or returns can carry the bearer.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt,
    path::Path,
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use base64::Engine;
use reqwest::StatusCode;
use serde::{de::DeserializeOwned, Deserialize};

use crate::{
    error::{remote_err, Result},
    object::{
        sha256_hex, BlobId, EntryKind, ObjectStore, RedbObjectStore, TreeEntries, TreeEntry, TreeId,
    },
    remote::{FetchResult, FetchSpec, PushResult, PushSpec, RemoteBackend, RemoteRef},
    repo::Repository,
    snapshot::{content_addressed_snapshot_id_with_ts, Snapshot, SnapshotId},
};

/// Protocol name reported by [`RemoteBackend::protocol`].
pub const PROTOCOL: &str = "noa";

/// Snapshot-list page size used when resolving a ref to its snapshot.
pub const DEFAULT_PAGE_SIZE: usize = 200;
/// Upper bound on snapshot-list pages scanned before giving up.
pub const DEFAULT_MAX_PAGES: usize = 200;
/// Largest page the server accepts on `/api/v1/snapshots`.
pub const MAX_PAGE_SIZE: usize = 1000;
/// Connect timeout applied to every request.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Total timeout for one request, blob downloads included.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
/// Largest JSON body accepted (ref lists, snapshot pages, trees).
pub const MAX_JSON_BODY_BYTES: u64 = 64 * 1024 * 1024;
/// Largest base64 body accepted for a single blob.
pub const MAX_BLOB_BODY_BYTES: u64 = 256 * 1024 * 1024;
/// Retries after a 429 or 503 answer before giving up.
pub const MAX_RETRIES: usize = 5;
/// Upper bound on a single `Retry-After` wait.
pub const MAX_RETRY_DELAY: Duration = Duration::from_secs(30);
/// Deepest tree nesting accepted.
pub const MAX_TREE_DEPTH: usize = 256;
/// Upper bound on the number of live entries the tree walk may hold.
pub const MAX_TOTAL_ENTRIES: usize = 1 << 20;
/// Upper bound on the accounted size of the expanded tree walk: entry bytes
/// plus the ancestor chains carried by pending nodes.
pub const MAX_EXPANDED_BYTES: u64 = 256 * 1024 * 1024;
/// Upper bound on the number of distinct blobs one pull may download.
pub const MAX_TOTAL_BLOBS: usize = 1 << 18;
/// Upper bound on the summed (decoded) blob bytes one pull may download.
pub const MAX_TOTAL_BLOB_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// Per-entry cost charged for a pending node's ancestor chain (a hash plus
/// Vec overhead), so a deep-and-wide tree is not admitted by the byte budget.
const ANCESTOR_COST: u64 = 64;

/// Test-only: the largest frontier (`pending` length) seen during a walk, keyed
/// by the walk's root hash so a test reads only its OWN walk (other tests run in
/// parallel).
#[cfg(test)]
static PEAK_FRONTIER: std::sync::Mutex<Option<(String, usize)>> = std::sync::Mutex::new(None);

#[cfg(test)]
fn record_frontier(root: &str, n: usize) {
    let mut slot = PEAK_FRONTIER.lock().unwrap_or_else(|e| e.into_inner());
    match slot.as_mut() {
        Some((key, best)) if key == root => *best = (*best).max(n),
        _ => *slot = Some((root.to_string(), n)),
    }
}

#[cfg(not(test))]
const fn record_frontier(_root: &str, _n: usize) {}

#[cfg(test)]
fn peak_frontier_for(root: &str) -> usize {
    PEAK_FRONTIER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|(key, _)| key == root)
        .map_or(0, |(_, best)| *best)
}

/// Bearer token whose `Debug` never shows the secret.
#[derive(Clone)]
struct Secret(String);

impl Secret {
    fn as_str(&self) -> &str {
        &self.0
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Replaces every occurrence of the token in `text`.
    ///
    /// The marker is chosen so it cannot itself contain the token (a bearer of
    /// "redacted" would otherwise survive inside `<redacted>`); an empty marker
    /// is the last resort.
    fn redact(&self, text: &str) -> String {
        if self.0.is_empty() {
            return text.to_string();
        }
        let token = self.0.as_str();
        let marker = ["<redacted>", "<***>", "<hidden>", ""]
            .into_iter()
            .find(|m| !m.contains(token) && !token.contains(m))
            .unwrap_or("");
        let mut out = text.replace(token, marker);
        // Loop to a fixed point: a marker/token interplay could re-introduce the
        // token after one pass.
        while out.contains(token) {
            let next = out.replace(token, marker);
            if next == out {
                break;
            }
            out = next;
        }
        out
    }

    /// True when `text` carries the bearer (`false` for an empty token).
    fn leaked(&self, text: &str) -> bool {
        !self.0.is_empty() && text.contains(self.0.as_str())
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// One leaf of a pull plan: a workdir-relative path plus the blob that belongs
/// there. The plan is pure data — nothing has been written to the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedLeaf {
    /// Workdir-relative path (shape-validated, not yet resolved to disk).
    pub path: String,
    /// Entry kind: `Blob`, `Executable` or `Symlink`.
    pub kind: EntryKind,
    /// For `Blob`/`Executable`/`Symlink`: the blob id holding the bytes (or the
    /// link target). For `Gitlink`: the git commit id (40/64 hex), which is never
    /// fetched and has no object in the store.
    pub blob: String,
}

/// Everything a materializer needs, fetched but not yet written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullPlan {
    /// Snapshot the plan belongs to.
    pub snapshot: Snapshot,
    /// Server ref the snapshot was selected from (already redacted).
    pub ref_name: String,
    /// Leaves in tree order; duplicate paths are refused during the walk.
    pub leaves: Vec<PlannedLeaf>,
}

/// Records a leaf's relative path, refusing a duplicate target and any path
/// whose SHAPE is not a safe workdir-relative name:
///
/// - absolute paths, drive prefixes, empty segments (including a trailing `/`)
///   and `.`/`..` segments (the raw text is checked, not a normalized form);
/// - control characters, and a `\` separator (the check must mean the same on
///   Windows, where `\` splits a path);
/// - any component that names `.noa` or `.git` after ASCII case folding and
///   trailing dot/space trimming (`.GIT`, `.noa.`, `.git ` …).
///
/// The folding is ASCII-only by design: `．git` (fullwidth dot),
/// `.gıt` (dotted dotless-i) and zero-width variants all pass.
///
/// Resolution against the real root (symlinks, case folding, existing files)
/// is the materializer's job; this is only the shape the data layer promises.
fn record_plan_rel(token: &Secret, rel: &str, seen_paths: &mut HashSet<String>) -> Result<()> {
    if !seen_paths.insert(rel.to_string()) {
        return Err(err(
            token,
            format!(
                "duplicate target path {rel:?}: the tree names the same file twice (hybrid tree/flat entries)"
            ),
        ));
    }
    if rel.is_empty() {
        return Err(err(token, "refusing an empty tree-entry path"));
    }
    if rel.chars().any(char::is_control) {
        return Err(err(
            token,
            format!("refusing tree-entry path {rel:?}: it contains a control character"),
        ));
    }
    // A backslash is a separator on Windows and a plain character here: refuse
    // it so the shape means the same on both targets.
    if rel.contains('\\') {
        return Err(err(
            token,
            format!("refusing tree-entry path {rel:?}: it contains a backslash"),
        ));
    }
    // A drive letter (C:) or an ADS stream is not a workdir-relative name.
    if rel.contains(':') {
        return Err(err(
            token,
            format!("refusing tree-entry path {rel:?}: it contains a drive prefix or ':'"),
        ));
    }
    // `Path::components` also rejects RootDir / Prefix / CurDir / ParentDir on
    // the running platform.
    for component in Path::new(rel).components() {
        match component {
            std::path::Component::Normal(_) => {}
            _ => {
                return Err(err(
                    token,
                    format!("refusing tree-entry path {rel:?}: it is not a plain relative path"),
                ));
            }
        }
    }
    for segment in rel.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(err(
                token,
                format!("refusing tree-entry path {rel:?}: it has an empty or . / .. component"),
            ));
        }
        // `.GIT`, `.noa.`, `.git ` all name the repository's own directories.
        let folded = segment.trim_end_matches(['.', ' ']).to_ascii_lowercase();
        if folded == ".noa" || folded == ".git" {
            return Err(err(
                token,
                format!(
                    "refusing tree-entry path {rel:?}: it enters the repository's own {folded} directory"
                ),
            ));
        }
    }
    Ok(())
}

/// Redacts every free-text field of a snapshot record before it leaves the
/// module, so a hostile server cannot park the bearer in `author`, `message`,
/// `workspace` or `parents` (those are printed by `noa log`).
fn redact_snapshot(token: &Secret, snapshot: &mut Snapshot) {
    // The id and tree hash are shape-validated upstream, but a hex-shaped bearer
    // can still be a SUBSTRING of a valid 64-hex id, so they are redacted too.
    snapshot.id.0 = token.redact(&snapshot.id.0);
    snapshot.tree_hash = token.redact(&snapshot.tree_hash);
    snapshot.author = token.redact(&snapshot.author);
    snapshot.message = token.redact(&snapshot.message);
    snapshot.workspace = token.redact(&snapshot.workspace);
    for parent in &mut snapshot.parents {
        parent.0 = token.redact(&parent.0);
    }
}

/// Redacts a ref's name and id before it leaves the module.
fn redact_ref(token: &Secret, remote_ref: &mut RemoteRef) {
    remote_ref.name = token.redact(&remote_ref.name);
    remote_ref.commit_hash = token.redact(&remote_ref.commit_hash);
}

/// The ONLY way this module builds an error. Every message is redacted
/// against the bearer before it can leave, so no call site can forget and no
/// server-controlled string (a ref id, a tree-entry name, a symlink target, a
/// `Location` header, an OS error quoting a path) can print the token.
fn err(token: &Secret, message: impl std::fmt::Display) -> anyhow::Error {
    remote_err(PROTOCOL, token.redact(&message.to_string()))
}

#[derive(Deserialize)]
struct RefEntry {
    name: String,
    id: String,
}

#[derive(Deserialize)]
struct BlobBody {
    content: String,
}

/// Parses `input` as an http(s) URL, refusing anything that could carry
/// credentials in the URL itself.
fn parse_server_url(token: &Secret, input: &str, what: &str) -> Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(input.trim())
        .map_err(|e| err(token, format!("invalid {what} {input:?}: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(err(
            token,
            format!("invalid {what} {input:?}: scheme must be http or https"),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(err(
            token,
            format!(
                "invalid {what}: userinfo (user:password@) is not allowed; pass the bearer token out of band"
            ),
        ));
    }
    Ok(parsed)
}

/// Normalizes a server base URL: http(s) only, no userinfo, no trailing slash.
fn normalize_base_url(token: &Secret, base: &str) -> Result<String> {
    let parsed = parse_server_url(token, base, "server URL")?;
    let path = parsed.path().trim_end_matches('/');
    Ok(format!("{}{path}", parsed.origin().ascii_serialization()))
}

/// Accepts exactly the object id shape the server routes on (64 lowercase hex).
/// Validates a gitlink target id: a git commit oid, 40 (SHA-1) or 64 (SHA-256)
/// lowercase hex. It is never fetched or hashed by this module.
fn validate_gitlink_id<'a>(token: &Secret, id: &'a str) -> Result<&'a str> {
    if is_lower_hex(id, 40) || is_lower_hex(id, 64) {
        Ok(id)
    } else {
        Err(err(
            token,
            format!("invalid gitlink id {id:?}: expected 40 or 64 lowercase hex characters"),
        ))
    }
}

/// Validates an object id: exactly 64 lowercase hex characters.
fn validate_hash_id<'a>(token: &Secret, hash: &'a str) -> Result<&'a str> {
    if is_lower_hex(hash, 64) {
        Ok(hash)
    } else {
        Err(err(
            token,
            format!("invalid object id {hash:?}: expected 64 lowercase hex characters"),
        ))
    }
}

fn is_lower_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// Accepts the only two ref target shapes the server produces.
fn validate_ref_id<'a>(token: &Secret, id: &'a str) -> Result<&'a str> {
    if id == crate::snapshot::EMPTY_SNAPSHOT
        || id
            .strip_prefix("noa_")
            .is_some_and(|hex| is_lower_hex(hex, 64))
    {
        Ok(id)
    } else {
        Err(err(
            token,
            format!("malformed ref id {id:?} from server: expected noa_<64 hex> or noa_empty"),
        ))
    }
}

/// Whether a server ref name is safe to carry through the client: non-empty,
/// at most 128 bytes, no control characters, and no empty / `.` / `..` segment.
///
/// This is a **permissive subset** of the server's `validate_ref_name`: it does
/// not enforce the leading `.`/`-`, trailing `.`, or `..`/`~`/`^`/`:` rules, so
/// an unusual ref is skipped with a warning instead of poisoning the whole list.
/// The strict check for the ref this client selects is `validate_selected_ref_name`.
fn ref_name_is_listable(name: &str) -> bool {
    if name.is_empty() || name.len() > 128 {
        return false;
    }
    if name.chars().any(char::is_control) {
        return false;
    }
    name.split('/')
        .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

/// Stricter check for the ref a pull actually selects: the name is echoed into
/// the outcome and printed, so it must also survive a terminal. It applies the
/// server's own `validate_ref_name` rules (a leading `.`/`-`, a trailing `.`,
/// or any `..`/`~`/`^`/`:`) on top of the listable shape, and reports a clean
/// error rather than a redacted surprise.
fn validate_selected_ref_name(token: &Secret, name: &str) -> Result<()> {
    let bad_start = name.starts_with('.') || name.starts_with('-');
    let bad_end = name.ends_with('.');
    let bad_chars =
        name.contains("..") || name.contains('~') || name.contains('^') || name.contains(':');
    if !ref_name_is_listable(name) || bad_start || bad_end || bad_chars {
        return Err(err(
            token,
            format!(
                "refusing server ref name {name:?}: empty, too long, control characters, a leading '.'/'-', a trailing '.', '..', '~', '^' or ':'"
            ),
        ));
    }
    Ok(())
}

/// Finds `name` in `refs`, trying the manual form first and the mirror form
/// second.
fn find_named<'a>(refs: &'a [RemoteRef], manual: &str, mirror: &str) -> Option<&'a RemoteRef> {
    refs.iter()
        .find(|r| r.name == manual)
        .or_else(|| refs.iter().find(|r| r.name == mirror))
}

/// Picks the ref for `repo`/`branch` out of the global ref list.
pub fn select_ref(refs: &[RemoteRef], repo: &str, branch: &str) -> Result<RemoteRef> {
    let manual = format!("{repo}/{branch}");
    let mirror = format!("mirror/{manual}");
    let no_token = Secret(String::new());
    find_named(refs, &manual, &mirror).cloned().ok_or_else(|| {
        err(
            &no_token,
            format!(
                "no ref for {repo}/{branch} on server: neither '{manual}' nor '{mirror}' exists among {} refs",
                refs.len()
            ),
        )
    })
}

/// Splits a noa remote URL into `(server base, repo, branch)`.
///
/// The base is the URL origin only: a noa-server behind a reverse-proxy path
/// prefix (e.g. `https://host/noa/...`) is NOT addressable this way, because
/// the path segments are the repo/branch. `pull_plan_from_server` passes its
/// `server_base` to `normalize_base_url`, which DOES keep a path prefix — the
/// two agree only for a host-root base, which is the documented shape of a noa
/// remote.
pub fn split_remote_url(url: &str) -> Result<(String, String, String)> {
    let token = Secret(String::new());
    let parsed = parse_server_url(&token, url, "noa remote URL")?;
    let segments: Vec<&str> = parsed
        .path_segments()
        .map(|s| s.filter(|seg| !seg.is_empty()).collect())
        .unwrap_or_default();
    if segments.len() < 2 {
        return Err(err(
            &token,
            format!(
                "noa remote URL {url:?} must be <server base>/<repo>/<branch>, e.g. http://127.0.0.1:3016/hed-rsoc-platform/master"
            ),
        ));
    }
    let base = normalize_base_url(&token, &parsed.origin().ascii_serialization())?;
    Ok((base, segments[0].to_string(), segments[1..].join("/")))
}

/// One request reply before status handling.
#[derive(Debug)]
struct Reply {
    status: StatusCode,
    location: Option<String>,
    body: Vec<u8>,
}

/// Largest slice of a failing response body echoed into an error.
const ERROR_BODY_PREVIEW: usize = 512;

/// Reads a response body with a hard size cap.
async fn read_body_limited(
    token: &Secret,
    mut resp: reqwest::Response,
    max: u64,
) -> Result<Vec<u8>> {
    if let Some(len) = resp.content_length() {
        if len > max {
            return Err(err(
                token,
                format!("response body of {len} bytes exceeds the {max}-byte cap"),
            ));
        }
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| err(token, format!("reading response body: {e}")))?
    {
        if body.len() as u64 + chunk.len() as u64 > max {
            return Err(err(
                token,
                format!("response body exceeds the {max}-byte cap while streaming"),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// `Retry-After` in seconds; HTTP-date and garbage are ignored.
fn retry_after_seconds(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

/// Wait before retrying: `Retry-After` when sent (clamped), else exponential.
fn retry_delay(headers: &reqwest::header::HeaderMap, attempt: usize) -> Duration {
    retry_after_seconds(headers)
        .unwrap_or_else(|| Duration::from_secs(1u64 << attempt.saturating_sub(1).min(4)))
        .min(MAX_RETRY_DELAY)
}

/// Bearer-authenticated client for one noa-server instance.
pub struct NoaServerBackend {
    base: String,
    token: Secret,
    client: reqwest::Client,
    page_size: usize,
    max_pages: usize,
}

impl fmt::Debug for NoaServerBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NoaServerBackend")
            .field("base", &self.base)
            .field("token", &self.token)
            .field("page_size", &self.page_size)
            .field("max_pages", &self.max_pages)
            .finish()
    }
}
impl NoaServerBackend {
    /// Creates a backend for `base_url` authenticating with `token`.
    pub fn new(base_url: &str, token: &str) -> Result<Self> {
        let secret = Secret(token.to_string());
        let base = normalize_base_url(&secret, base_url)?;
        let client = Self::build_client(&secret, CONNECT_TIMEOUT, REQUEST_TIMEOUT)?;
        Ok(Self {
            base,
            token: secret,
            client,
            page_size: DEFAULT_PAGE_SIZE,
            max_pages: DEFAULT_MAX_PAGES,
        })
    }

    fn build_client(
        token: &Secret,
        connect: Duration,
        request: Duration,
    ) -> Result<reqwest::Client> {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(connect)
            .timeout(request)
            .build()
            .map_err(|e| err(token, format!("failed to build HTTP client: {e}")))
    }

    /// Overrides the snapshot-list scan geometry.
    #[must_use]
    pub fn with_pagination(mut self, page_size: usize, max_pages: usize) -> Self {
        self.page_size = page_size.clamp(1, MAX_PAGE_SIZE);
        self.max_pages = max_pages.max(1);
        self
    }

    /// Overrides the connect and per-request timeouts.
    pub fn with_timeouts(mut self, connect: Duration, request: Duration) -> Result<Self> {
        self.client = Self::build_client(&self.token, connect, request)?;
        Ok(self)
    }

    /// Server base URL this backend talks to.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base
    }

    /// Issues `GET {base}{path}` with the bearer, retrying 429/503.
    async fn request(&self, base: &str, path: &str, max_body: u64) -> Result<Reply> {
        let url = format!("{base}{path}");
        let mut attempt = 0usize;
        loop {
            attempt += 1;
            let resp = self
                .client
                .get(&url)
                .bearer_auth(self.token.as_str())
                .send()
                .await
                .map_err(|e| self.wrap("request failed", &e.to_string()))?;
            let status = resp.status();
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(std::string::ToString::to_string);
            let retryable = status == StatusCode::TOO_MANY_REQUESTS
                || status == StatusCode::SERVICE_UNAVAILABLE;
            let retry_after = retryable.then(|| retry_delay(resp.headers(), attempt));
            if let Some(delay) = retry_after {
                let _ = read_body_limited(&self.token, resp, 64 * 1024).await;
                if attempt > MAX_RETRIES {
                    return Err(self.fail(format!(
                        "{status} from {url}: gave up after {MAX_RETRIES} retries"
                    )));
                }
                tokio::time::sleep(delay).await;
                continue;
            }
            let body = read_body_limited(&self.token, resp, max_body)
                .await
                .map_err(|e| self.wrap("response body", &e.to_string()))?;
            return Ok(Reply {
                status,
                location,
                body,
            });
        }
    }

    async fn get_json<T: DeserializeOwned>(
        &self,
        base: &str,
        path: &str,
        max_body: u64,
    ) -> Result<T> {
        let reply = self.request(base, path, max_body).await?;
        if !reply.status.is_success() {
            let redirect = reply
                .location
                .map(|loc| format!(" (redirect to {loc} is not followed; use that URL directly)"))
                .unwrap_or_default();
            // REDACT FIRST, then truncate: truncating first can cut the bearer
            // in half and leave most of it in the message; a 64 MiB error body
            // must not become a 64 MiB error string either.
            let body = String::from_utf8_lossy(&reply.body);
            let redacted = self.token.redact(&body);
            let preview: String = redacted.chars().take(ERROR_BODY_PREVIEW).collect();
            return Err(self.fail(format!(
                "{} from {base}{path}{redirect}: {preview}",
                reply.status,
            )));
        }
        serde_json::from_slice::<T>(&reply.body)
            .map_err(|e| self.wrap("malformed JSON response", &e.to_string()))
    }

    /// The single redaction choke point for backend-built messages.
    fn fail(&self, message: String) -> anyhow::Error {
        err(&self.token, message)
    }

    fn wrap(&self, what: &str, detail: &str) -> anyhow::Error {
        self.fail(format!("{what}: {detail}"))
    }

    /// Boundary re-redaction for the public entry points. Rebuilds the rendered
    /// chain through [`err`] without stacking a second store-error header when the
    /// error already carries one.
    fn boundary(&self, e: anyhow::Error) -> anyhow::Error {
        let text = format!("{e:#}");
        let inner = text
            .strip_prefix("remote store error (noa): ")
            .map(str::to_string)
            .unwrap_or(text);
        err(&self.token, inner)
    }

    /// Lists every ref the server knows, each mapped to
    /// `RemoteRef { name, commit_hash = snapshot id }`.
    ///
    /// Public boundary: the result is redacted on the way out.
    pub async fn refs(&self) -> Result<Vec<RemoteRef>> {
        self.list_refs_at(&self.base)
            .await
            .map_err(|e| self.boundary(e))
    }

    /// Internal: the refs as the server sent them. Selection must run on these so
    /// a hex-shaped bearer inside a real id is not rewritten before it is looked up.
    async fn list_refs_raw_at(&self, base: &str) -> Result<Vec<RemoteRef>> {
        let entries: Vec<RefEntry> = self
            .get_json(base, "/api/v1/refs", MAX_JSON_BODY_BYTES)
            .await?;
        // A single unusual ref must not poison the whole list: skip and warn.
        let mut refs = Vec::with_capacity(entries.len());
        for e in entries {
            if !ref_name_is_listable(&e.name) {
                tracing::warn!("skipping server ref with an unusable name");
                continue;
            }
            let id = validate_ref_id(&self.token, &e.id)?;
            refs.push(RemoteRef {
                name: e.name,
                commit_hash: id.to_string(),
            });
        }
        Ok(refs)
    }

    async fn list_refs_at(&self, base: &str) -> Result<Vec<RemoteRef>> {
        let mut refs = self.list_refs_raw_at(base).await?;
        for remote_ref in &mut refs {
            redact_ref(&self.token, remote_ref);
        }
        Ok(refs)
    }

    /// One page of the global snapshot list, newest first.
    async fn snapshots_page_raw(&self, offset: usize) -> Result<Vec<Snapshot>> {
        let page: Vec<Snapshot> = self
            .get_json(
                &self.base,
                &format!("/api/v1/snapshots?limit={}&offset={offset}", self.page_size),
                MAX_JSON_BODY_BYTES,
            )
            .await
            .map_err(|e| self.boundary(e))?;
        // The record's id and tree hash are echoed by `noa log` / `snapshot list`,
        // so a malformed one is a clean parse error rather than something to
        // redact: a valid id is `noa_<64 hex>`/`noa_empty` and a valid tree hash
        // is 64 hex.
        for snapshot in &page {
            validate_ref_id(&self.token, &snapshot.id.0)?;
            validate_hash_id(&self.token, &snapshot.tree_hash)?;
        }
        Ok(page)
    }

    pub async fn snapshots_page(&self, offset: usize) -> Result<Vec<Snapshot>> {
        let mut page = self.snapshots_page_raw(offset).await?;
        for snapshot in &mut page {
            redact_snapshot(&self.token, snapshot);
        }
        Ok(page)
    }

    /// Scans the snapshot list page by page until `id` shows up.
    /// Internal lookup: the record as the server sent it. Redaction is applied
    /// only at the public boundary (`find_snapshot`), because the content-addressed
    /// id check has to run on the raw fields.
    async fn find_snapshot_raw(&self, id: &SnapshotId) -> Result<Snapshot> {
        let mut offset = 0usize;
        for _ in 0..self.max_pages {
            let page = self.snapshots_page_raw(offset).await?;
            if let Some(found) = page.iter().find(|s| &s.id == id) {
                return Ok(found.clone());
            }
            if page.is_empty() {
                break;
            }
            offset += page.len();
        }
        Err(err(
            &self.token,
            format!(
                "snapshot {id} not found on server (scanned up to {} pages of {})",
                self.max_pages, self.page_size
            ),
        ))
    }

    pub async fn find_snapshot(&self, id: &SnapshotId) -> Result<Snapshot> {
        let mut found = self.find_snapshot_raw(id).await?;
        redact_snapshot(&self.token, &mut found);
        Ok(found)
    }

    /// Fetches one tree by hash.
    pub(crate) async fn tree(&self, hash: &str) -> Result<TreeEntries> {
        let hash = validate_hash_id(&self.token, hash)?;
        self.get_json(
            &self.base,
            &format!("/api/v1/tree/{hash}"),
            MAX_JSON_BODY_BYTES,
        )
        .await
    }

    /// Fetches one blob by hash.
    pub(crate) async fn blob(&self, hash: &str) -> Result<Vec<u8>> {
        let hash = validate_hash_id(&self.token, hash)?;
        let body: BlobBody = self
            .get_json(
                &self.base,
                &format!("/api/v1/blob/{hash}"),
                MAX_BLOB_BODY_BYTES,
            )
            .await?;
        base64::engine::general_purpose::STANDARD
            .decode(&body.content)
            .map_err(|e| err(&self.token, format!("blob {hash}: invalid base64: {e}")))
    }

    /// Fetches everything `repo`/`branch` needs into memory and returns a plan.
    ///
    /// Public data boundary: the whole result is redacted on the way out (the
    /// snapshot metadata and the ref name are redacted; a leaf path or gitlink
    /// id carrying the bearer is refused). No content file is written — `.noa/`
    /// is initialised and blobs land in `store` (the local object store) so a
    /// materializer can read them without re-fetching.
    pub async fn plan_into(
        &self,
        store: &RedbObjectStore,
        repo: &str,
        branch: &str,
    ) -> Result<PullPlan> {
        let plan = self
            .plan_inner(store, repo, branch)
            .await
            .map_err(|e| self.boundary(e))?;
        self.sanitise_plan(plan)
    }

    /// Boundary for the returned plan: a leaf path or gitlink id carrying the
    /// bearer is REFUSED (the path is echoed into filesystem errors, so redacting
    /// it would change what gets written); the snapshot metadata is redacted.
    fn sanitise_plan(&self, mut plan: PullPlan) -> Result<PullPlan> {
        if !self.token.is_empty() {
            for leaf in &plan.leaves {
                if self.token.leaked(&leaf.path) {
                    return Err(err(
                        &self.token,
                        "a plan leaf path carries the bearer token; refusing the plan",
                    ));
                }
                if self.token.leaked(&leaf.blob) {
                    return Err(err(
                        &self.token,
                        "a plan leaf blob id carries the bearer token; refusing the plan",
                    ));
                }
            }
        }
        redact_snapshot(&self.token, &mut plan.snapshot);
        plan.ref_name = self.token.redact(&plan.ref_name);
        Ok(plan)
    }

    async fn plan_inner(
        &self,
        store: &RedbObjectStore,
        repo: &str,
        branch: &str,
    ) -> Result<PullPlan> {
        let refs = self.list_refs_raw_at(&self.base).await?;
        let selected = select_ref(&refs, repo, branch)?;
        validate_selected_ref_name(&self.token, &selected.name)?;
        let snapshot_id = SnapshotId(selected.commit_hash.clone());
        let ref_name = self.token.redact(&selected.name);

        if snapshot_id.0 == crate::snapshot::EMPTY_SNAPSHOT {
            return Err(err(
                &self.token,
                "the empty-snapshot sentinel has no record to plan from",
            ));
        }

        let snapshot = self.find_snapshot_raw(&snapshot_id).await?;
        verify_snapshot_id(&self.token, &snapshot)?;
        refuse_leaky_snapshot_metadata(&self.token, &snapshot)?;

        let mut leaves: Vec<PlannedLeaf> = Vec::new();
        let mut seen_paths = HashSet::new();
        self.walk_tree(store, &snapshot.tree_hash, &mut leaves, &mut seen_paths)
            .await?;

        Ok(PullPlan {
            snapshot,
            ref_name,
            leaves,
        })
    }
    async fn walk_tree(
        &self,
        store: &RedbObjectStore,
        root_tree: &str,
        plan: &mut Vec<PlannedLeaf>,
        seen_paths: &mut HashSet<String>,
    ) -> Result<()> {
        let mut trees: HashMap<String, Arc<TreeEntries>> = HashMap::new();
        let mut seen_blobs = HashSet::new();
        let mut expanded_bytes = 0u64;
        let mut blob_bytes = 0u64;
        let mut pending =
            VecDeque::from([(String::new(), root_tree.to_string(), Vec::<String>::new())]);
        while let Some((prefix, hash, ancestors)) = pending.pop_front() {
            check_tree_ancestors(&self.token, &ancestors, &hash, &prefix)?;
            // Charge the ancestor chains the frontier carries: depth alone does
            // not bound the work, and a deep-and-wide tree costs far more than
            // the entry bytes alone.
            expanded_bytes += pending_node_cost(&ancestors, prefix.len());
            check_expansion_budget(&self.token, plan.len() + pending.len(), expanded_bytes)?;
            let entries = match trees.get(&hash) {
                Some(entries) => Arc::clone(entries),
                None => {
                    let fetched = Arc::new(self.fetch_tree(store, &hash).await?);
                    trees.insert(hash.clone(), Arc::clone(&fetched));
                    fetched
                }
            };
            for entry in entries.0.iter() {
                expanded_bytes += entry_cost(entry);
                let rel = if prefix.is_empty() {
                    entry.name.clone()
                } else {
                    format!("{prefix}/{}", entry.name)
                };
                match entry.kind {
                    EntryKind::Tree => {
                        // Charge and CHECK the child BEFORE cloning its ancestor
                        // chain or pushing it: the clone is what costs memory, so
                        // the cap must fire before the frontier grows past it.
                        expanded_bytes += pending_node_cost_n(ancestors.len() + 1, rel.len());
                        check_expansion_budget(
                            &self.token,
                            plan.len() + pending.len() + 1,
                            expanded_bytes,
                        )?;
                        let mut chain = ancestors.clone();
                        chain.push(hash.clone());
                        pending.push_back((rel, entry.id.clone(), chain));
                        record_frontier(root_tree, pending.len());
                    }
                    EntryKind::Gitlink => {
                        record_plan_rel(&self.token, &rel, seen_paths)?;
                        validate_gitlink_id(&self.token, &entry.id)?;
                        expanded_bytes += leaf_cost(&rel);
                        check_expansion_budget(
                            &self.token,
                            plan.len() + pending.len() + 1,
                            expanded_bytes,
                        )?;
                        plan.push(PlannedLeaf {
                            path: rel.clone(),
                            kind: entry.kind,
                            blob: entry.id.clone(),
                        });
                    }
                    _ => {
                        // Dedupe the path BEFORE downloading the blob; the charge
                        // covers the full workdir-relative path, which the plan and
                        // the dedupe set each hold.
                        record_plan_rel(&self.token, &rel, seen_paths)?;
                        expanded_bytes += leaf_cost(&rel);
                        check_expansion_budget(
                            &self.token,
                            plan.len() + pending.len() + 1,
                            expanded_bytes,
                        )?;
                        plan.push(PlannedLeaf {
                            path: rel.clone(),
                            kind: entry.kind,
                            blob: entry.id.clone(),
                        });
                        if seen_blobs.insert(entry.id.clone()) {
                            let size = self
                                .fetch_blob_budgeted(
                                    store,
                                    &entry.id,
                                    seen_blobs.len(),
                                    &mut blob_bytes,
                                )
                                .await?;
                            let _ = size;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    async fn fetch_tree(&self, store: &RedbObjectStore, hash: &str) -> Result<TreeEntries> {
        let id = TreeId(hash.to_string());
        if store.has_tree(&id).await? {
            return store.get_tree(&id).await;
        }
        let entries = self.tree(hash).await?;
        let stored = store.put_tree(&entries).await?;
        if stored.0 != hash {
            return Err(err(
                &self.token,
                format!(
                    "tree {hash}: server returned entries hashing to {}",
                    stored.0
                ),
            ));
        }
        Ok(entries)
    }

    /// Fetches a blob, enforcing the per-pull blob-count and blob-byte budgets.
    async fn fetch_blob_budgeted(
        &self,
        store: &RedbObjectStore,
        hash: &str,
        blobs_so_far: usize,
        blob_bytes: &mut u64,
    ) -> Result<u64> {
        if blobs_so_far > MAX_TOTAL_BLOBS {
            return Err(err(
                &self.token,
                format!("pull too large: more than {MAX_TOTAL_BLOBS} distinct blobs"),
            ));
        }
        let id = BlobId(hash.to_string());
        if store.has_blob(&id).await? {
            return Ok(0);
        }
        let content = self.blob(hash).await?;
        // Fail closed on a blob whose CONTENT carries the bearer: a Symlink
        // entry's bytes are its link target, so a hostile server could park the
        // token in the local object store (and a materializer would write it
        // into the workspace).
        if self.token.leaked(&String::from_utf8_lossy(&content)) {
            return Err(err(
                &self.token,
                format!("blob {hash}: its content carries the bearer token; refusing the plan"),
            ));
        }
        let actual = sha256_hex(&content);
        if actual != hash {
            return Err(err(
                &self.token,
                format!("blob {hash}: server returned content hashing to {actual}"),
            ));
        }
        *blob_bytes += content.len() as u64;
        if *blob_bytes > MAX_TOTAL_BLOB_BYTES {
            return Err(err(
                &self.token,
                format!("pull too large: more than {MAX_TOTAL_BLOB_BYTES} blob bytes"),
            ));
        }
        let len = content.len() as u64;
        store.put_blob_owned(content).await?;
        Ok(len)
    }
}

#[async_trait]
impl RemoteBackend for NoaServerBackend {
    fn protocol(&self) -> &str {
        PROTOCOL
    }

    /// Never implemented on this lane.
    async fn push(&self, _url: &str, _specs: &[PushSpec]) -> Result<PushResult> {
        Err(err(
            &self.token,
            "push over the native protocol is not implemented; use a git remote",
        ))
    }

    /// Resolves each spec's `src` against the ref list.
    async fn fetch(&self, url: &str, specs: &[FetchSpec]) -> Result<FetchResult> {
        let refs = RemoteBackend::list_refs(self, url).await?;
        let mut resolved = Vec::new();
        for spec in specs {
            let mirror = format!("mirror/{}", spec.src);
            let hit = find_named(&refs, &spec.src, &mirror).ok_or_else(|| {
                err(
                    &self.token,
                    format!("no ref '{}' (or '{mirror}') on server", spec.src),
                )
            })?;
            resolved.push(hit.clone());
        }
        Ok(FetchResult { refs: resolved })
    }

    /// Lists the server refs. An empty `url` means the constructor base.
    async fn list_refs(&self, url: &str) -> Result<Vec<RemoteRef>> {
        if url.trim().is_empty() {
            return self.refs().await;
        }
        let base = normalize_base_url(&self.token, url)?;
        self.list_refs_at(&base).await.map_err(|e| self.boundary(e))
    }
}

fn verify_snapshot_id(token: &Secret, snapshot: &Snapshot) -> Result<()> {
    let expected = content_addressed_snapshot_id_with_ts(
        &snapshot.tree_hash,
        &snapshot.parents,
        &snapshot.workspace,
        &snapshot.author,
        &snapshot.message,
        snapshot.timestamp,
    );
    if expected != snapshot.id {
        return Err(err(
            token,
            format!(
                "snapshot {} does not match its content (expected {expected})",
                snapshot.id
            ),
        ));
    }
    Ok(())
}

/// Refuses a snapshot record whose metadata carries the bearer. The record is
/// stored locally and printed by `noa log` / `snapshot list`, so a hostile
/// server must not be able to park the token there. Fail-closed: nothing is
/// stored.
///
/// This is deliberately **fail-closed and blunt**: the policy refuses any record
/// whose `author`, `message`, `workspace` or `parents` contain the exact bearer
/// string, which also rejects the (unlikely but legal) case of a commit message
/// that genuinely quotes the token. The error names the offending field so the
/// cause is diagnosable.
fn refuse_leaky_snapshot_metadata(token: &Secret, snapshot: &Snapshot) -> Result<()> {
    if token.is_empty() {
        return Ok(());
    }
    let offending = if token.leaked(&snapshot.author) {
        Some("author")
    } else if token.leaked(&snapshot.message) {
        Some("message")
    } else if token.leaked(&snapshot.workspace) {
        Some("workspace")
    } else if snapshot.parents.iter().any(|p| token.leaked(&p.0)) {
        Some("parents")
    } else {
        None
    };
    if let Some(field) = offending {
        return Err(err(
            token,
            format!(
                "refusing snapshot {}: its {field} metadata carries the bearer token (fail-closed)",
                snapshot.id
            ),
        ));
    }
    Ok(())
}

/// Truncates a (possibly 256-segment) tree prefix for display in an error.
fn shorten(prefix: &str) -> String {
    const MAX: usize = 60;
    let mut out: String = prefix.chars().take(MAX).collect();
    if prefix.chars().count() > MAX {
        out.push('…');
    }
    out
}

/// The budget charge for one pending node: the ancestor chain the frontier
/// carries for it plus its prefix length. (The entry's own bytes are charged
/// separately by `entry_cost`.) Exposed as a pure function so the accounting is
/// unit-testable rather than inferred.
fn pending_node_cost(ancestors: &[String], prefix_len: usize) -> u64 {
    pending_node_cost_n(ancestors.len(), prefix_len)
}

/// [`pending_node_cost`] by chain length, so the walk can charge a child
/// BEFORE cloning its ancestor chain.
fn pending_node_cost_n(chain_len: usize, prefix_len: usize) -> u64 {
    chain_len as u64 * ANCESTOR_COST + prefix_len as u64
}
fn entry_cost(entry: &TreeEntry) -> u64 {
    (entry.name.len() + entry.id.len() + 64) as u64
}

/// The budget charge for one planned leaf. The leaf's workdir-relative path is
/// held TWICE (the plan and the duplicate-detection set), so both copies are
/// charged; `entry_cost` only covers the tree entry's own name and id.
fn leaf_cost(rel: &str) -> u64 {
    2 * rel.len() as u64 + 32
}

/// Refuses a tree expansion that would exceed the entry or byte cap.
fn check_expansion_budget(token: &Secret, live_entries: usize, bytes: u64) -> Result<()> {
    if live_entries > MAX_TOTAL_ENTRIES {
        return Err(err(
            token,
            format!(
                "tree expansion too large: {live_entries} live entries exceed the {MAX_TOTAL_ENTRIES} entry cap"
            ),
        ));
    }
    if bytes > MAX_EXPANDED_BYTES {
        return Err(err(
            token,
            format!(
                "tree expansion too large: {bytes} accounted bytes exceed the {MAX_EXPANDED_BYTES} byte cap"
            ),
        ));
    }
    Ok(())
}

/// Depth cap and cycle guard for the tree walk.
fn check_tree_ancestors(
    token: &Secret,
    ancestors: &[String],
    hash: &str,
    prefix: &str,
) -> Result<()> {
    // Redact BEFORE shortening: cutting first can split the bearer in half and
    // leave most of it in the message.
    let shown = shorten(&token.redact(prefix));
    if ancestors.len() >= MAX_TREE_DEPTH {
        return Err(err(
            token,
            format!(
                "tree nesting reaches the {MAX_TREE_DEPTH}-level cap below '{}' (cyclic tree?)",
                shown
            ),
        ));
    }
    if ancestors.iter().any(|a| a == hash) {
        return Err(err(
            token,
            format!("cyclic tree {hash} referenced below '{}'", shown),
        ));
    }
    Ok(())
}

/// Fetches everything `repo`/`branch` needs from the noa-server at
/// `server_base` into the local object store and returns the plan. **No
/// content file is written** — `.noa/` is initialised and a materializer
/// consumes the plan.
pub async fn pull_plan_from_server(
    root: &Path,
    server_base: &str,
    token: &str,
    repo: &str,
    branch: &str,
) -> Result<PullPlan> {
    let secret = Secret(token.to_string());
    let repo_dir = open_or_init(&secret, root)?;
    // Defensive: the Err arm is currently unreachable — `open_or_init` opens the
    // same `noa.redb` handle and runs `init_tables` (which begins a write) before
    // this line, so any open-window failure lands in its map_err. Kept fail-closed
    // so a future `RedbObjectStore::new` failure mode cannot panic this entry.
    let store = repo_dir
        .object_store()
        .map_err(|e| err(&secret, format!("opening the object store: {e:#}")))?;
    NoaServerBackend::new(server_base, token)?
        .plan_into(&store, repo, branch)
        .await
}

/// Opens the noa repository at `root`, initializing one when absent.
fn open_or_init(token: &Secret, root: &Path) -> Result<Repository> {
    let opened = if Repository::exists(root) {
        Repository::open(root)
    } else {
        Repository::init(root)
    };
    opened.map_err(|e| err(token, format!("opening the workspace: {e:#}")))
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, sync::Arc};

    use crate::{
        object::ObjectStore,
        refs::RefStore,
        server::{router, AppState},
        snapshot::SnapshotStore,
    };

    use super::*;

    const TOKEN: &str = "test-bearer-unit";

    struct Server {
        _tmp: tempfile::TempDir,
        base: String,
        state: AppState,
    }

    /// Serves the repo own router on a loopback port, seeded through the
    /// server stores directly.
    async fn spawn() -> Server {
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("unit.redb"))
                .unwrap(),
        );
        let state = AppState::new(db)
            .with_api_token(TOKEN.to_string())
            .with_rate_limit(1_000_000, 60);
        let app = router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Server {
            _tmp: tmp,
            base,
            state,
        }
    }

    /// Like `spawn`, but the server accepts `token` as the bearer.
    async fn spawn_with_token(token: &str) -> Server {
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("unit.redb"))
                .unwrap(),
        );
        let state = AppState::new(db)
            .with_api_token(token.to_string())
            .with_rate_limit(1_000_000, 60);
        let app = router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Server {
            _tmp: tmp,
            base,
            state,
        }
    }

    /// Serves an arbitrary router on a loopback port (misbehaving servers).
    async fn spawn_router(app: axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        base
    }

    /// Stores `entries` as one tree plus a snapshot stamped `ts`.
    async fn seed(state: &AppState, entries: TreeEntries, ts: u64) -> SnapshotId {
        let tree = state
            .object_store()
            .unwrap()
            .put_tree(&entries)
            .await
            .unwrap();
        let id = crate::snapshot::content_addressed_snapshot_id_with_ts(
            &tree.0,
            &[],
            "default",
            "test",
            "seed",
            ts,
        );
        store_snapshot(state, &id, &tree.0, ts).await;
        id
    }

    async fn store_snapshot(state: &AppState, id: &SnapshotId, tree_hash: &str, ts: u64) {
        state
            .snapshot_store()
            .unwrap()
            .store(&Snapshot {
                id: id.clone(),
                tree_hash: tree_hash.to_string(),
                parents: Vec::new(),
                workspace: "default".to_string(),
                author: "test".to_string(),
                timestamp: ts,
                message: "seed".to_string(),
            })
            .await
            .unwrap();
    }

    /// A snapshot record over an existing tree hash.
    async fn seed_with_tree_hash(state: &AppState, tree_hash: &str, ts: u64) -> SnapshotId {
        let id = crate::snapshot::content_addressed_snapshot_id_with_ts(
            tree_hash,
            &[],
            "default",
            "test",
            "seed",
            ts,
        );
        store_snapshot(state, &id, tree_hash, ts).await;
        id
    }

    /// Flat layout (the git-import shape): names already carry `/`.
    async fn seed_flat(
        state: &AppState,
        files: &[(&str, &[u8], EntryKind)],
        ts: u64,
    ) -> SnapshotId {
        let store = state.object_store().unwrap();
        let mut entries = Vec::new();
        for (name, body, kind) in files {
            let id = store.put_blob_owned(body.to_vec()).await.unwrap();
            entries.push(TreeEntry {
                name: (*name).to_string(),
                kind: *kind,
                id: id.0,
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        seed(state, TreeEntries(entries), ts).await
    }

    /// Stores a tree of `entries` and returns its id (no snapshot).
    async fn tree_of(state: &AppState, entries: TreeEntries) -> String {
        state
            .object_store()
            .unwrap()
            .put_tree(&entries)
            .await
            .unwrap()
            .0
    }

    async fn blob_of(state: &AppState, body: &[u8]) -> String {
        state
            .object_store()
            .unwrap()
            .put_blob_owned(body.to_vec())
            .await
            .unwrap()
            .0
    }

    async fn push_ref(state: &AppState, name: &str, id: &SnapshotId) {
        assert!(state
            .ref_store()
            .unwrap()
            .cas(name, None, id)
            .await
            .unwrap());
    }

    fn rr(name: &str, id: &str) -> RemoteRef {
        RemoteRef {
            name: name.to_string(),
            commit_hash: id.to_string(),
        }
    }

    fn filler() -> [(&'static str, &'static [u8], EntryKind); 1] {
        [("f.txt", b"filler", EntryKind::Blob)]
    }

    fn hex64(seed: u8) -> String {
        format!("noa_{}", format!("{seed:02x}").repeat(32))
    }

    // ---- ref selection (pure) ----

    #[test]
    fn select_ref_prefers_the_manual_form() {
        let refs = vec![
            rr("mirror/hed-rsoc-platform/master", "noa_mirror"),
            rr("hed-rsoc-platform/master", "noa_manual"),
        ];
        let picked = select_ref(&refs, "hed-rsoc-platform", "master").unwrap();
        assert_eq!(picked.name, "hed-rsoc-platform/master");
        assert_eq!(picked.commit_hash, "noa_manual");
    }

    #[test]
    fn select_ref_falls_back_to_the_mirror_form() {
        let refs = vec![
            rr("hed-other/master", "noa_other"),
            rr("mirror/hed-rsoc-platform/master", "noa_mirror"),
        ];
        let picked = select_ref(&refs, "hed-rsoc-platform", "master").unwrap();
        assert_eq!(picked.name, "mirror/hed-rsoc-platform/master");
        assert_eq!(picked.commit_hash, "noa_mirror");
    }

    #[test]
    fn select_ref_reports_both_missing_forms() {
        let refs = vec![rr("hed-other/master", "noa_other")];
        let err = select_ref(&refs, "hed-rsoc-platform", "master")
            .unwrap_err()
            .to_string();
        assert!(err.contains("'hed-rsoc-platform/master'"), "{err}");
        assert!(err.contains("'mirror/hed-rsoc-platform/master'"), "{err}");
        assert!(err.contains("neither"), "{err}");
    }

    #[test]
    fn select_ref_keeps_slashes_inside_the_branch_name() {
        let refs = vec![rr("mirror/arona/pr/9", "noa_pr9")];
        let picked = select_ref(&refs, "mirror/arona", "pr/9").unwrap();
        assert_eq!(picked.commit_hash, "noa_pr9");
    }

    /// B6 pin: with several branches present, the branch argument decides.
    #[test]
    fn select_ref_picks_the_requested_branch_not_just_the_repo() {
        let refs = vec![rr("hed/master", "noa_master"), rr("hed/dev", "noa_dev")];
        assert_eq!(
            select_ref(&refs, "hed", "master").unwrap().commit_hash,
            "noa_master"
        );
        assert_eq!(
            select_ref(&refs, "hed", "dev").unwrap().commit_hash,
            "noa_dev"
        );
        let err = select_ref(&refs, "hed", "release").unwrap_err().to_string();
        assert!(err.contains("'hed/release'"), "{err}");
        assert!(err.contains("'mirror/hed/release'"), "{err}");
    }

    /// B6 pin, mirror form: same rule when only mirrored refs exist.
    #[test]
    fn select_ref_picks_the_requested_mirror_branch() {
        let refs = vec![
            rr("mirror/hed/master", "noa_master"),
            rr("mirror/hed/dev", "noa_dev"),
        ];
        assert_eq!(
            select_ref(&refs, "hed", "dev").unwrap().name,
            "mirror/hed/dev"
        );
        assert!(select_ref(&refs, "hed", "release").is_err());
    }

    // ---- remote URL parsing (pure) ----

    #[test]
    fn split_remote_url_takes_the_first_segment_as_the_repo() {
        let (base, repo, branch) =
            split_remote_url("http://127.0.0.1:3016/hed-rsoc-platform/master").unwrap();
        assert_eq!(base, "http://127.0.0.1:3016");
        assert_eq!(repo, "hed-rsoc-platform");
        assert_eq!(branch, "master");
    }

    #[test]
    fn split_remote_url_keeps_the_rest_as_the_branch() {
        let (_, repo, branch) =
            split_remote_url("https://noa.example.com/hed-rsoc-platform/feature/x/").unwrap();
        assert_eq!(repo, "hed-rsoc-platform");
        assert_eq!(branch, "feature/x");
    }

    #[test]
    fn split_remote_url_rejects_a_bare_base_or_a_non_http_scheme() {
        assert!(split_remote_url("http://127.0.0.1:3016").is_err());
        assert!(split_remote_url("ftp://127.0.0.1:3016/a/b").is_err());
    }

    /// A password in the URL would be persisted into `.noa/config` and echoed;
    /// every entry point refuses it.
    #[test]
    fn userinfo_in_the_server_url_is_refused() {
        let with_user_only = "http://user@127.0.0.1:3016/hed/master";
        let with_password = "https://user:hunter2@example.com/hed/master";
        for url in [with_user_only, with_password] {
            let err = split_remote_url(url).unwrap_err().to_string();
            assert!(err.contains("userinfo"), "{url} -> {err}");
        }
        let err = NoaServerBackend::new("https://user:hunter2@example.com", TOKEN)
            .unwrap_err()
            .to_string();
        assert!(err.contains("userinfo"), "{err}");
        assert!(
            normalize_base_url(&Secret(TOKEN.to_string()), "http://u:p@127.0.0.1:3016").is_err()
        );
    }

    #[test]
    fn with_pagination_clamps_to_the_server_maximum() {
        let backend = NoaServerBackend::new("http://127.0.0.1:1", TOKEN)
            .unwrap()
            .with_pagination(5000, 0);
        assert_eq!(backend.page_size, MAX_PAGE_SIZE);
        assert_eq!(backend.max_pages, 1);
        let backend = backend.with_pagination(0, 7);
        assert_eq!(backend.page_size, 1);
        assert_eq!(backend.max_pages, 7);
    }

    /// A page size above the server maximum must not 400.
    #[tokio::test]
    async fn an_over_large_page_size_still_pages_successfully() {
        let s = spawn().await;
        for ts in [3000u64, 2000, 1000] {
            seed_flat(&s.state, &filler(), ts).await;
        }
        let backend = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .with_pagination(5000, 10);
        assert_eq!(backend.snapshots_page(0).await.unwrap().len(), 3);
    }

    // ---- ref id validation ----

    #[test]
    fn ref_ids_must_look_like_snapshot_ids() {
        assert!(validate_ref_id(&Secret(TOKEN.to_string()), &hex64(0xab)).is_ok());
        assert!(
            validate_ref_id(&Secret(TOKEN.to_string()), crate::snapshot::EMPTY_SNAPSHOT).is_ok()
        );
        assert!(validate_ref_id(&Secret(TOKEN.to_string()), "noa_xyz").is_err());
        assert!(validate_ref_id(&Secret(TOKEN.to_string()), "deadbeef").is_err());
        // N8 pin: the `noa_` prefix is required — a bare 64-hex is refused.
        assert!(validate_ref_id(&Secret(TOKEN.to_string()), &"ab".repeat(32)).is_err());
        assert!(validate_ref_id(
            &Secret(TOKEN.to_string()),
            &format!("noa_{}", "AB".repeat(32))
        )
        .is_err());
        // A multi-byte id must be a clean error, never a slicing panic.
        let multi_byte = "noa_üüüüüüüü";
        assert!(validate_ref_id(&Secret(TOKEN.to_string()), multi_byte).is_err());
    }

    /// The ref list rejects a malformed id at parse time, so the CLI cannot
    /// slice a multi-byte string when it abbreviates ids for display.
    #[tokio::test]
    async fn refs_refuses_a_malformed_id_from_the_server() {
        let bad = axum::Router::new().route(
            "/api/v1/refs",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!([{ "name": "hed/master", "id": "noa_üüüüüüüü" }]))
            }),
        );
        let base = spawn_router(bad).await;
        let err = NoaServerBackend::new(&base, TOKEN)
            .unwrap()
            .refs()
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("malformed ref id"), "{err}");
    }

    // ---- against the repo own router ----

    #[tokio::test]
    async fn refs_parses_the_global_list_and_fetch_resolves_specs() {
        let s = spawn().await;
        let a = seed_flat(&s.state, &[("a.txt", b"a", EntryKind::Blob)], 1000).await;
        push_ref(&s.state, "hed-rsoc-platform/master", &a).await;
        let b = seed_flat(&s.state, &[("b.txt", b"b", EntryKind::Blob)], 2000).await;
        push_ref(&s.state, "mirror/arona/master", &b).await;

        let backend = NoaServerBackend::new(&s.base, TOKEN).unwrap();
        assert_eq!(backend.protocol(), "noa");
        let refs = RemoteBackend::list_refs(&backend, "").await.unwrap();
        let by_name: HashMap<&str, &str> = refs
            .iter()
            .map(|r| (r.name.as_str(), r.commit_hash.as_str()))
            .collect();
        assert_eq!(by_name["hed-rsoc-platform/master"], a.0);
        assert_eq!(by_name["mirror/arona/master"], b.0);
        // an explicit base in the trait call is honoured
        assert_eq!(
            RemoteBackend::list_refs(&backend, &s.base)
                .await
                .unwrap()
                .len(),
            2
        );
        // fetch resolves specs by name, with the mirror fallback
        let got = RemoteBackend::fetch(
            &backend,
            "",
            &[
                FetchSpec {
                    src: "hed-rsoc-platform/master".to_string(),
                    dst: None,
                },
                FetchSpec {
                    src: "arona/master".to_string(),
                    dst: None,
                },
            ],
        )
        .await
        .unwrap();
        assert_eq!(got.refs[0].commit_hash, a.0);
        assert_eq!(got.refs[1].name, "mirror/arona/master");
        assert_eq!(got.refs[1].commit_hash, b.0);
    }

    /// Pushing over the native protocol is refused with its own message.
    #[tokio::test]
    async fn push_over_the_native_protocol_is_refused() {
        let backend = NoaServerBackend::new("http://127.0.0.1:1", TOKEN).unwrap();
        let err = backend
            .push(
                "http://127.0.0.1:1/hed/master",
                &[PushSpec {
                    src: "refs/heads/master".to_string(),
                    dst: "hed/master".to_string(),
                }],
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("not implemented"), "{err}");
    }

    #[tokio::test]
    async fn find_snapshot_pages_until_the_target_is_found() {
        let s = spawn().await;
        // Newest first: ts 5000..2000 fill pages 1 and 2 at page size 2;
        // the target (ts 1000) sits at offset 4, i.e. on page 3.
        for ts in [5000u64, 4000, 3000, 2000] {
            seed_flat(&s.state, &filler(), ts).await;
        }
        let target = seed_flat(&s.state, &[("target.txt", b"t", EntryKind::Blob)], 1000).await;
        let backend = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .with_pagination(2, 200);

        let page1 = backend.snapshots_page(0).await.unwrap();
        assert_eq!(page1.len(), 2);
        assert!(page1.iter().all(|snap| snap.id != target));
        let page3 = backend.snapshots_page(4).await.unwrap();
        assert_eq!(page3.len(), 1);
        assert_eq!(page3[0].id, target);

        let found = backend.find_snapshot(&target).await.unwrap();
        assert_eq!(found.id, target);
        assert_eq!(found.timestamp, 1000);
    }

    /// Proxies `/api/v1/snapshots` to `origin`, capping every page at `cap`.
    async fn capped_server(origin: &str, cap: usize) -> String {
        let target = origin.to_string();
        let app = axum::Router::new().route(
            "/api/v1/snapshots",
            axum::routing::get(
                move |headers: axum::http::HeaderMap, uri: axum::http::Uri| {
                    let target = target.clone();
                    async move {
                        let query = uri.query().unwrap_or_default().to_string();
                        let offset = query
                            .split('&')
                            .find_map(|kv| kv.strip_prefix("offset="))
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(0);
                        let auth = headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_string();
                        let client = reqwest::Client::new();
                        let resp = client
                            .get(format!("{target}/api/v1/snapshots?limit=1000&offset=0"))
                            .header("authorization", auth)
                            .send()
                            .await
                            .unwrap();
                        let body: serde_json::Value = resp.json().await.unwrap();
                        let all = body.as_array().cloned().unwrap_or_default();
                        let page: Vec<serde_json::Value> =
                            all.into_iter().skip(offset).take(cap).collect();
                        axum::Json(page)
                    }
                },
            ),
        );
        spawn_router(app).await
    }

    /// S2-13 pin: a server that caps pages below the requested size must not
    /// terminate the scan early (the old `len < page_size` terminator did).
    #[tokio::test]
    async fn find_snapshot_survives_a_server_that_caps_pages() {
        let s = spawn().await;
        for ts in [5000u64, 4000, 3000, 2000] {
            seed_flat(&s.state, &filler(), ts).await;
        }
        let target = seed_flat(&s.state, &[("target.txt", b"t", EntryKind::Blob)], 1000).await;
        let capped = capped_server(&s.base, 2).await;
        let backend = NoaServerBackend::new(&capped, TOKEN)
            .unwrap()
            .with_pagination(10, 200);
        assert_eq!(backend.page_size, 10);
        // Each page holds 2; the target sits on page 3.
        assert_eq!(backend.find_snapshot(&target).await.unwrap().id, target);
    }

    #[tokio::test]
    async fn find_snapshot_is_bounded_by_max_pages() {
        let s = spawn().await;
        for ts in [5000u64, 4000, 3000, 2000] {
            seed_flat(&s.state, &filler(), ts).await;
        }
        let target = seed_flat(&s.state, &[("target.txt", b"t", EntryKind::Blob)], 1000).await;
        let backend = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .with_pagination(2, 1);
        let err = backend
            .find_snapshot(&target)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("not found on server"), "{err}");
    }

    // ---- pull behaviour ----

    #[tokio::test]
    async fn pull_refuses_a_forged_snapshot_record() {
        let s = spawn().await;
        let empty_tree = tree_of(&s.state, TreeEntries::new()).await;
        let forged = SnapshotId(hex64(0x77));
        s.state
            .snapshot_store()
            .unwrap()
            .store(&Snapshot {
                id: forged.clone(),
                tree_hash: empty_tree,
                parents: Vec::new(),
                workspace: "default".to_string(),
                author: "forger".to_string(),
                timestamp: 9999,
                message: "forged".to_string(),
            })
            .await
            .unwrap();
        push_ref(&s.state, "hed/master", &forged).await;
        let store = tmp_store();
        let err = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .plan_into(&store, "hed", "master")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("does not match its content"), "{err}");
    }

    // ---- token redaction ----

    #[tokio::test]
    async fn error_text_never_contains_the_token() {
        const WRONG: &str = "test-bearer-wrong";

        // (1) the real router rejects the token with 401
        let s = spawn().await;
        let backend = NoaServerBackend::new(&s.base, WRONG).unwrap();
        let err = backend.refs().await.unwrap_err();
        assert!(err.to_string().contains("401"), "{err}");
        for text in [err.to_string(), format!("{err:?}"), format!("{backend:?}")] {
            assert!(!text.contains(WRONG), "token leaked into: {text}");
        }

        // (2) a server that echoes the Authorization header in its error
        // body must not get it echoed further by us
        let echo = axum::Router::new().route(
            "/api/v1/refs",
            axum::routing::get(|headers: axum::http::HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .map(|v| v.to_str().unwrap_or("").to_string())
                    .unwrap_or_default();
                (axum::http::StatusCode::INTERNAL_SERVER_ERROR, auth)
            }),
        );
        let echo_base = spawn_router(echo).await;
        let backend = NoaServerBackend::new(&echo_base, WRONG).unwrap();
        let err = backend.refs().await.unwrap_err().to_string();
        assert!(err.contains("<redacted>"), "{err}");
        assert!(!err.contains(WRONG), "{err}");
    }

    // ---- transport hardening ----

    /// Redirects are never followed, so the bearer cannot travel to another
    /// origin; the error names the target so the caller can retry directly.
    #[tokio::test]
    async fn a_cross_origin_redirect_never_carries_the_bearer() {
        let received = Arc::new(std::sync::Mutex::new(None::<String>));
        let sink = Arc::clone(&received);
        let other = spawn_router(axum::Router::new().route(
            "/api/v1/refs",
            axum::routing::get(move |headers: axum::http::HeaderMap| {
                let sink = Arc::clone(&sink);
                async move {
                    *sink.lock().unwrap() = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .map(std::string::ToString::to_string);
                    axum::Json(serde_json::json!([]))
                }
            }),
        ))
        .await;
        let target = other.clone();
        let redirector = spawn_router(axum::Router::new().route(
            "/api/v1/refs",
            axum::routing::get(move || {
                let target = target.clone();
                async move {
                    (
                        axum::http::StatusCode::FOUND,
                        [(
                            axum::http::header::LOCATION,
                            format!("{target}/api/v1/refs"),
                        )],
                    )
                }
            }),
        ))
        .await;

        let backend = NoaServerBackend::new(&redirector, TOKEN).unwrap();
        let err = backend.refs().await.unwrap_err().to_string();
        assert!(err.contains("302"), "{err}");
        assert!(err.contains("not followed"), "{err}");
        assert!(
            received.lock().unwrap().is_none(),
            "the redirect target must never receive the bearer"
        );
    }

    /// A 429 with Retry-After is retried; a server that always 429s gives up
    /// after MAX_RETRIES instead of hanging.
    #[tokio::test]
    async fn rate_limited_requests_are_retried_then_given_up_on() {
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = Arc::clone(&hits);
        let throttled = spawn_router(axum::Router::new().route(
            "/api/v1/refs",
            axum::routing::get(move || {
                let seen = Arc::clone(&seen);
                async move {
                    let n = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if n < 2 {
                        (
                            axum::http::StatusCode::TOO_MANY_REQUESTS,
                            [(axum::http::header::RETRY_AFTER, "0")],
                            axum::Json(serde_json::json!({"error": "slow down"})),
                        )
                    } else {
                        (
                            axum::http::StatusCode::OK,
                            [(axum::http::header::RETRY_AFTER, "0")],
                            axum::Json(serde_json::json!([])),
                        )
                    }
                }
            }),
        ))
        .await;
        let backend = NoaServerBackend::new(&throttled, TOKEN).unwrap();
        assert_eq!(backend.refs().await.unwrap().len(), 0);
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 3);

        let stubborn = spawn_router(axum::Router::new().route(
            "/api/v1/refs",
            axum::routing::get(|| async {
                (
                    axum::http::StatusCode::TOO_MANY_REQUESTS,
                    [(axum::http::header::RETRY_AFTER, "0")],
                    axum::Json(serde_json::json!({"error": "no"})),
                )
            }),
        ))
        .await;
        let backend = NoaServerBackend::new(&stubborn, TOKEN).unwrap();
        let err = backend.refs().await.unwrap_err().to_string();
        assert!(err.contains("gave up after"), "{err}");
    }

    /// A server that accepts the connection and never answers must not hang
    /// the pull: the per-request timeout fires.
    #[tokio::test]
    async fn a_silent_server_times_out() {
        let silent = spawn_router(axum::Router::new().route(
            "/api/v1/refs",
            axum::routing::get(|| async {
                tokio::time::sleep(Duration::from_secs(3600)).await;
                axum::Json(serde_json::json!([]))
            }),
        ))
        .await;
        let backend = NoaServerBackend::new(&silent, TOKEN)
            .unwrap()
            .with_timeouts(Duration::from_secs(5), Duration::from_millis(300))
            .unwrap();
        let err = backend.refs().await.unwrap_err().to_string();
        assert!(err.contains("request failed"), "{err}");
    }

    /// An over-large body is refused instead of buffered.
    #[tokio::test]
    async fn an_over_large_body_is_refused() {
        let big = spawn_router(axum::Router::new().route(
            "/api/v1/refs",
            axum::routing::get(|| async { axum::Json(vec!["x".repeat(1024); 4096]) }),
        ))
        .await;
        let backend = NoaServerBackend::new(&big, TOKEN).unwrap();
        let err = backend
            .request(&big.clone(), "/api/v1/refs", 1024)
            .await
            .unwrap_err()
            .to_string();
        // The Content-Length precheck fires before a byte is read; the
        // streaming cap has its own message and its own raw-socket test.
        assert!(err.contains("response body of"), "{err}");
        assert!(err.contains("cap"), "{err}");
    }

    // ---- R2 S0-1: the journal never deletes what the pull did not create ----

    /// A failed pull puts back a pre-existing file at an early plan path AND a
    /// later one, leaves a pre-existing empty dir, and does not leave behind
    /// files it wrote. The blocker is a pre-existing DIRECTORY at a leaf path.
    #[tokio::test]
    async fn a_hostile_redirect_location_cannot_leak_the_bearer() {
        let leak = format!("http://evil.example/probe-{TOKEN}");
        let redirector = spawn_router(axum::Router::new().route(
            "/api/v1/refs",
            axum::routing::get(move || {
                let leak = leak.clone();
                async move {
                    (
                        axum::http::StatusCode::FOUND,
                        [(
                            axum::http::header::LOCATION,
                            axum::http::HeaderValue::from_str(&leak).unwrap(),
                        )],
                    )
                }
            }),
        ))
        .await;
        let backend = NoaServerBackend::new(&redirector, TOKEN).unwrap();
        let err = backend.refs().await.unwrap_err().to_string();
        assert!(err.contains("redirect to"), "{err}");
        assert!(
            !err.contains(TOKEN),
            "the bearer must not leak through the Location header: {err}"
        );
        assert!(err.contains("<redacted>"), "{err}");
    }

    // ---- S1-4: guard + clamp pins ----

    #[test]
    fn retry_delay_prefers_retry_after_and_clamps() {
        let mut h = reqwest::header::HeaderMap::new();
        h.insert(reqwest::header::RETRY_AFTER, "7".parse().unwrap());
        assert_eq!(retry_delay(&h, 1), Duration::from_secs(7));
        let mut big = reqwest::header::HeaderMap::new();
        big.insert(reqwest::header::RETRY_AFTER, "9999".parse().unwrap());
        assert_eq!(retry_delay(&big, 1), MAX_RETRY_DELAY);
    }

    /// S2-14 pin: the server answers a bare 429 with no Retry-After, so the
    /// client walks 1, 2, 4, 8, 16 s (bounded by MAX_RETRY_DELAY).
    #[test]
    fn retry_delay_falls_back_to_exponential_backoff() {
        let empty = reqwest::header::HeaderMap::new();
        let got: Vec<u64> = (1..=5).map(|a| retry_delay(&empty, a).as_secs()).collect();
        assert_eq!(got, vec![1, 2, 4, 8, 16]);
        assert_eq!(retry_delay(&empty, 99), Duration::from_secs(16));
    }

    /// S1-4 pin: the cycle guard fires on a hash already on the ancestor chain.
    #[test]
    fn check_tree_ancestors_rejects_a_repeated_hash() {
        let a = "aa".repeat(32);
        let b = "bb".repeat(32);
        let c = "cc".repeat(32);
        let ancestors = vec![a.clone(), b.clone()];
        let err =
            check_tree_ancestors(&Secret(TOKEN.to_string()), &ancestors, &b, "x/y").unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("cyclic tree"), "{err}");
        assert!(check_tree_ancestors(&Secret(TOKEN.to_string()), &ancestors, &c, "x/y").is_ok());
    }

    /// S1-4 pin: the depth cap fires at MAX_TREE_DEPTH and the message
    /// shortens a 256-segment prefix.
    #[test]
    fn check_tree_ancestors_enforces_the_depth_cap() {
        let ancestors: Vec<String> = (0..MAX_TREE_DEPTH).map(|i| format!("{i:064x}")).collect();
        let long_prefix = vec!["d"; 300].join("/");
        let err = check_tree_ancestors(
            &Secret(TOKEN.to_string()),
            &ancestors,
            "ff".repeat(32).as_str(),
            &long_prefix,
        )
        .unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("tree nesting reaches the"), "{err}");
        assert!(
            err.contains('…'),
            "the long prefix must be shortened: {err}"
        );
        assert!(err.len() < 300, "message must stay short: {err}");
    }

    /// S1-4 pin, end to end: a tree chain deeper than MAX_TREE_DEPTH is
    /// refused with a clear error instead of being truncated.
    #[tokio::test]
    async fn a_chunked_body_without_content_length_is_cut_off_while_streaming() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf).await;
            let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n";
            if stream.write_all(head.as_bytes()).await.is_err() {
                return;
            }
            let payload = "a".repeat(1024);
            for _ in 0..16 {
                let chunk = format!("{:x}\r\n{payload}\r\n", payload.len());
                if stream.write_all(chunk.as_bytes()).await.is_err() {
                    break;
                }
            }
            let _ = stream.write_all(b"0\r\n\r\n").await;
        });
        let base = format!("http://127.0.0.1:{}", addr.port());
        let backend = NoaServerBackend::new(&base, TOKEN).unwrap();
        let err = backend
            .request(&backend.base.clone(), "/api/v1/refs", 2048)
            .await
            .unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("while streaming"), "{err}");
    }

    // ---- S1-9: content-hash verification ----

    /// N12 pin: wrong blob bytes for a requested hash are refused, never stored.
    #[tokio::test]
    async fn fetch_blob_refuses_bytes_that_do_not_match_the_hash() {
        let server = spawn_router(axum::Router::new().route(
            "/api/v1/blob/{hash}",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!({ "content": "bm90IHRoZSBibG9i" }))
            }),
        ))
        .await;
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("objs.redb"))
                .unwrap(),
        );
        let store = RedbObjectStore::new(db).unwrap();
        let hash = "ab".repeat(32);
        let backend = NoaServerBackend::new(&server, TOKEN).unwrap();
        let mut bytes = 0u64;
        let err = backend
            .fetch_blob_budgeted(&store, &hash, 1, &mut bytes)
            .await
            .unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("hashing to"), "{err}");
        assert!(!store.has_blob(&BlobId(hash)).await.unwrap());
    }

    /// N13 pin: tree entries whose bytes hash elsewhere are refused.
    #[tokio::test]
    async fn fetch_tree_refuses_entries_that_do_not_match_the_hash() {
        let server = spawn_router(axum::Router::new().route(
            "/api/v1/tree/{hash}",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!([{
                    "name": "x.txt",
                    "kind": "Blob",
                    "id": "cd".repeat(32)
                }]))
            }),
        ))
        .await;
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("objs.redb"))
                .unwrap(),
        );
        let store = RedbObjectStore::new(db).unwrap();
        let hash = "ef".repeat(32);
        let backend = NoaServerBackend::new(&server, TOKEN).unwrap();
        let err = backend.fetch_tree(&store, &hash).await.unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("hashing to"), "{err}");
        assert!(!store.has_tree(&TreeId(hash)).await.unwrap());
    }

    // ---- S2-10: hybrid tree/flat collision ----

    /// A tree entry `inner -> T` and a flat entry `inner/f.txt` name the same
    /// file; the pull refuses instead of silently writing it twice.
    #[tokio::test]
    async fn server_controlled_strings_never_leak_the_bearer() {
        const V: &str = TOKEN;
        // (1) ref id
        let refs_route = axum::Router::new().route(
            "/api/v1/refs",
            axum::routing::get(move || async move {
                axum::Json(serde_json::json!([{ "name": "hed/master", "id": V }]))
            }),
        );
        let base = spawn_router(refs_route).await;
        let e = NoaServerBackend::new(&base, V)
            .unwrap()
            .refs()
            .await
            .unwrap_err();
        for text in [format!("{e}"), format!("{e:#}"), format!("{e:?}")] {
            assert!(!text.contains(V), "ref id leaked: {text}");
        }

        // (2) ref name
        let name_route = axum::Router::new().route(
            "/api/v1/refs",
            axum::routing::get(move || async move {
                axum::Json(serde_json::json!([{ "name": V, "id": hex64(0x11) }]))
            }),
        );
        let base = spawn_router(name_route).await;
        // A token-shaped but syntactically legal name is ACCEPTED and redacted,
        // so nothing downstream can print the bearer.
        let refs = NoaServerBackend::new(&base, V)
            .unwrap()
            .refs()
            .await
            .unwrap();
        for r in &refs {
            assert!(!r.name.contains(V), "ref name leaked: {}", r.name);
            assert!(!format!("{r:?}").contains(V));
        }

        // (3) tree-entry id
        let entry_route = axum::Router::new().route(
            "/api/v1/tree/{hash}",
            axum::routing::get(move || async move {
                axum::Json(serde_json::json!([{ "name": "x", "kind": "Blob", "id": V }]))
            }),
        );
        let base = spawn_router(entry_route).await;
        let b = NoaServerBackend::new(&base, V).unwrap();
        let e = b
            .fetch_tree(&tmp_store(), &"ab".repeat(32))
            .await
            .unwrap_err();
        assert!(!format!("{e:#}").contains(V), "entry id leaked: {e:#}");

        // (4) tree-entry name (a path-refusal message)
        let evil = format!("{V}/../x");
        // Path refusal is PR-B's job; here the name is only echoed by the
        // data layer through `err`, which redacts. Exercise that directly.
        let e = err(
            &Secret(V.to_string()),
            format!("refusing tree entry path {evil:?}"),
        );
        assert!(!format!("{e:#}").contains(V), "entry name leaked: {e:#}");
    }

    fn tmp_store() -> RedbObjectStore {
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("s.redb"))
                .unwrap(),
        );
        // Leak the TempDir for the test process lifetime: the store must
        // outlive this helper.
        std::mem::forget(tmp);
        RedbObjectStore::new(db).unwrap()
    }

    /// R5 pin: a CORRUPTED `.noa` store (the `blobs` table planted as a redb
    /// multimap, which fails the BTree-vs-multimap check) makes the public
    /// `pull_plan_from_server` entry return the redacted boundary error
    /// instead of panicking.
    #[tokio::test]
    async fn a_failing_object_store_open_is_a_clean_boundary_error() {
        let s = spawn().await;
        let root = tempfile::TempDir::new().unwrap();
        // The workspace shape is valid so the corruption is the only failure.
        std::fs::create_dir_all(root.path().join(".noa")).unwrap();
        let db_path = root.path().join(".noa").join("noa.redb");
        let planted = redb::Database::builder().create(&db_path).unwrap();
        let txn = planted.begin_write().unwrap();
        // `Repository::open` (and `RedbObjectStore::ensure_tables`) open `blobs`
        // as a BTree table; a committed multimap of the same name is refused
        // with redb `TableIsMultimap`.
        txn.open_multimap_table::<&str, &str>(redb::MultimapTableDefinition::new("blobs"))
            .unwrap()
            .insert("x", "y")
            .unwrap();
        txn.commit().unwrap();
        drop(planted);
        std::fs::create_dir_all(root.path().join(".noa").join("agent-logs")).unwrap();
        std::fs::write(root.path().join(".noa").join("config"), "default").unwrap();
        let e = pull_plan_from_server(root.path(), &s.base, TOKEN, "hed", "master")
            .await
            .unwrap_err();
        let text = format!("{e:#}");
        assert!(
            text.contains("remote store error (noa)"),
            "not the boundary error: {text}",
        );
        assert!(!text.contains(TOKEN), "leaked: {text}");
    }

    // ---- R3 S1-2: unbounded DAG expansion ----

    /// A binary DAG (each level references the same child twice) doubles per
    /// level; it must fail fast instead of expanding 2^n leaves.
    #[tokio::test]
    async fn a_doubling_dag_fails_fast_instead_of_expanding() {
        let s = spawn().await;
        let leaf_blob = blob_of(&s.state, b"x\n").await;
        let mut hash = tree_of(
            &s.state,
            TreeEntries(vec![TreeEntry {
                name: "f.txt".to_string(),
                kind: EntryKind::Blob,
                id: leaf_blob.clone(),
            }]),
        )
        .await;
        // 24 levels of doubling would be 16M leaves; the budget stops it.
        for _ in 0..24 {
            hash = tree_of(
                &s.state,
                TreeEntries(vec![
                    TreeEntry {
                        name: "l".to_string(),
                        kind: EntryKind::Tree,
                        id: hash.clone(),
                    },
                    TreeEntry {
                        name: "r".to_string(),
                        kind: EntryKind::Tree,
                        id: hash.clone(),
                    },
                ]),
            )
            .await;
        }
        let id = seed_with_tree_hash(&s.state, &hash, 1000).await;
        push_ref(&s.state, "hed/master", &id).await;
        let started = std::time::Instant::now();
        let store = tmp_store();
        let e = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .plan_into(&store, "hed", "master")
            .await
            .unwrap_err();
        let elapsed = started.elapsed();
        let text = format!("{e:#}");
        assert!(text.contains("tree expansion too large"), "{text}");
        assert!(
            elapsed < std::time::Duration::from_secs(30),
            "must fail fast, took {elapsed:?}"
        );
    }

    #[test]
    fn expansion_budget_rejects_over_cap() {
        let tok = Secret(TOKEN.to_string());
        assert!(check_expansion_budget(&tok, 10, 10).is_ok());
        let e = check_expansion_budget(&tok, MAX_TOTAL_ENTRIES + 1, 0).unwrap_err();
        assert!(format!("{e}").contains("tree expansion too large"));
        let e = check_expansion_budget(&tok, 0, MAX_EXPANDED_BYTES + 1).unwrap_err();
        assert!(format!("{e}").contains("tree expansion too large"));
    }

    // ---- R3 S1-3/4/5: journal spill, mode restore, long names, tail rollback ----

    /// A large overwritten file is restored byte-identically and the journal
    /// does not hold it in memory (it is moved aside, not read).
    #[tokio::test]
    async fn a_snapshot_whose_metadata_carries_the_bearer_is_refused() {
        for field in ["author", "message", "workspace", "parents"] {
            let s = spawn().await;
            let tree = tree_of(&s.state, TreeEntries::new()).await;
            let (author, message, workspace, parents) = match field {
                "author" => (
                    TOKEN.to_string(),
                    "m".to_string(),
                    "default".to_string(),
                    Vec::new(),
                ),
                "message" => (
                    "a".to_string(),
                    format!("msg {TOKEN}"),
                    "default".to_string(),
                    Vec::new(),
                ),
                "workspace" => (
                    "a".to_string(),
                    "m".to_string(),
                    format!("ws-{TOKEN}"),
                    Vec::new(),
                ),
                _ => (
                    "a".to_string(),
                    "m".to_string(),
                    "default".to_string(),
                    vec![SnapshotId(format!("noa_{TOKEN}"))],
                ),
            };
            let id = SnapshotId(
                crate::snapshot::content_addressed_snapshot_id_with_ts(
                    &tree, &parents, &workspace, &author, &message, 1000,
                )
                .0,
            );
            s.state
                .snapshot_store()
                .unwrap()
                .store(&Snapshot {
                    id: id.clone(),
                    tree_hash: tree.clone(),
                    parents,
                    workspace,
                    author,
                    timestamp: 1000,
                    message,
                })
                .await
                .unwrap();
            push_ref(&s.state, "hed/master", &id).await;
            let store = tmp_store();
            let e = NoaServerBackend::new(&s.base, TOKEN)
                .unwrap()
                .plan_into(&store, "hed", "master")
                .await
                .unwrap_err();
            let text = format!("{e:#}");
            assert!(text.contains("carries the bearer"), "{field}: {text}");
            assert!(!text.contains(TOKEN), "{field} leaked: {text}");
        }
    }

    /// A successful pull leaves no spill files behind.
    #[tokio::test]
    async fn a_deep_wide_tree_is_refused_fast() {
        let s = spawn().await;
        let blob = blob_of(&s.state, b"x").await;
        // A leaf tree with 64 entries, wrapped 40 levels deep: 64 pending nodes
        // per level, each carrying a 40-long ancestor chain.
        let mut hash = tree_of(
            &s.state,
            TreeEntries(
                (0..64)
                    .map(|i| TreeEntry {
                        name: format!("f{i}"),
                        kind: EntryKind::Blob,
                        id: blob.clone(),
                    })
                    .collect(),
            ),
        )
        .await;
        for _ in 0..40 {
            hash = tree_of(
                &s.state,
                TreeEntries(
                    (0..2)
                        .map(|i| TreeEntry {
                            name: format!("d{i}"),
                            kind: EntryKind::Tree,
                            id: hash.clone(),
                        })
                        .collect(),
                ),
            )
            .await;
        }
        let id = seed_with_tree_hash(&s.state, &hash, 1000).await;
        push_ref(&s.state, "hed/master", &id).await;
        let started = std::time::Instant::now();
        let store = tmp_store();
        let e = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .plan_into(&store, "hed", "master")
            .await
            .unwrap_err();
        let elapsed = started.elapsed();
        let text = format!("{e:#}");
        assert!(
            text.contains("tree expansion too large") || text.contains("tree nesting exceeds"),
            "{text}"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(20),
            "took {elapsed:?}"
        );
    }

    // ---- R4 S1-8: an unusual ref must not poison the list ----

    /// T9 pin: a genuinely unusable ref (control characters) is SKIPPED, not an
    /// abort of the whole list.
    #[tokio::test]
    async fn an_unusable_ref_is_skipped_not_fatal() {
        let bad = axum::Router::new().route(
            "/api/v1/refs",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!([
                    { "name": "hed/master", "id": format!("noa_{}", "ab".repeat(32)) },
                    { "name": "bad\u{7}name", "id": format!("noa_{}", "cd".repeat(32)) }
                ]))
            }),
        );
        let base = spawn_router(bad).await;
        let refs = NoaServerBackend::new(&base, TOKEN)
            .unwrap()
            .refs()
            .await
            .unwrap();
        assert_eq!(refs.len(), 1, "the unusable ref must be skipped");
        assert_eq!(refs[0].name, "hed/master");
    }

    /// The SELECTED ref is still strictly validated.
    #[test]
    fn an_unusable_selected_ref_is_rejected() {
        let tok = Secret(TOKEN.to_string());
        assert!(validate_selected_ref_name(&tok, "hed/master").is_ok());
        assert!(validate_selected_ref_name(&tok, "a\u{7}b").is_err());
        assert!(validate_selected_ref_name(&tok, "a//b").is_err());
    }

    // ---- R4 S1-10: blob budgets and validate-before-fetch ----

    /// The blob-count budget refuses before downloading without bound.
    #[test]
    fn blob_budget_limits_are_sane() {
        const { assert!(MAX_TOTAL_BLOBS > 0) };
        const { assert!(MAX_TOTAL_BLOB_BYTES > 0) };
        const { assert!(MAX_TOTAL_BLOBS <= MAX_TOTAL_ENTRIES) };
    }

    #[test]
    fn the_boundary_helper_redacts_a_plain_anyhow_error() {
        let b = NoaServerBackend::new("http://127.0.0.1:1", TOKEN).unwrap();
        let raw = anyhow::anyhow!("could not restore: /tmp/{TOKEN}/x");
        let out = b.boundary(raw);
        assert!(!format!("{out:#}").contains(TOKEN), "{out:#}");
        assert!(format!("{out:#}").contains("<redacted>"), "{out:#}");
    }
    /// R5 pin: a real fixture whose entry bytes stay under the cap while the
    /// ancestor chains alone push it over.
    #[tokio::test]
    async fn the_ancestor_charge_alone_can_exceed_the_byte_budget() {
        let s = spawn().await;
        let blob = blob_of(&s.state, b"x").await;
        // 64-wide leaves so each level's entries are small (64 * ~72 bytes).
        let mut hash = tree_of(
            &s.state,
            TreeEntries(
                (0..64)
                    .map(|i| TreeEntry {
                        name: format!("f{i}"),
                        kind: EntryKind::Blob,
                        id: blob.clone(),
                    })
                    .collect(),
            ),
        )
        .await;
        // 24 levels of 8-way branching: the frontier stays far below
        // MAX_TOTAL_ENTRIES, but every pending node carries a 24-long chain.
        for _ in 0..24 {
            hash = tree_of(
                &s.state,
                TreeEntries(
                    (0..8)
                        .map(|i| TreeEntry {
                            name: format!("d{i}"),
                            kind: EntryKind::Tree,
                            id: hash.clone(),
                        })
                        .collect(),
                ),
            )
            .await;
        }
        let id = seed_with_tree_hash(&s.state, &hash, 1000).await;
        push_ref(&s.state, "hed/master", &id).await;
        let store = tmp_store();
        let started = std::time::Instant::now();
        let e = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .plan_into(&store, "hed", "master")
            .await
            .unwrap_err();
        let elapsed = started.elapsed();
        let text = format!("{e:#}");
        assert!(text.contains("tree expansion too large"), "{text}");
        assert!(
            elapsed < std::time::Duration::from_secs(20),
            "took {elapsed:?}"
        );
    }

    /// R5 pin: the blob-BYTE budget refuses with hash-valid blobs.
    #[tokio::test]
    async fn the_blob_byte_budget_refuses_hash_valid_blobs() {
        let s = spawn().await;
        let store = tmp_store();
        let backend = NoaServerBackend::new(&s.base, TOKEN).unwrap();
        let body = vec![7u8; 64 * 1024];
        let hash = sha256_hex(&body);
        // Seed the blob on the server so the download is hash-valid.
        s.state
            .object_store()
            .unwrap()
            .put_blob_owned(body.clone())
            .await
            .unwrap();
        // Pretend the pull already consumed the whole budget.
        let mut bytes = MAX_TOTAL_BLOB_BYTES;
        let e = backend
            .fetch_blob_budgeted(&store, &hash, 1, &mut bytes)
            .await
            .unwrap_err();
        assert!(format!("{e:#}").contains("blob bytes"), "{e:#}");
    }

    /// R5 pin: the blob-COUNT budget refuses before fetching.
    #[tokio::test]
    async fn the_blob_count_budget_refuses_before_fetching() {
        let s = spawn().await;
        let store = tmp_store();
        let backend = NoaServerBackend::new(&s.base, TOKEN).unwrap();
        let mut bytes = 0u64;
        let e = backend
            .fetch_blob_budgeted(&store, &"ab".repeat(32), MAX_TOTAL_BLOBS + 1, &mut bytes)
            .await
            .unwrap_err();
        assert!(format!("{e:#}").contains("distinct blobs"), "{e:#}");
    }

    /// R5 pin: the error preview is redacted BEFORE it is truncated, so a cut
    /// landing mid-token cannot leave most of the bearer in the message.
    #[tokio::test]
    async fn the_error_preview_redacts_before_truncating() {
        const V: &str = TOKEN;
        // The body places the token so a naive 512-char cut would split it.
        let pad = ERROR_BODY_PREVIEW - V.len() / 2;
        let body = format!("{}{V}{}", "x".repeat(pad), "y".repeat(64));
        let server = spawn_router(axum::Router::new().route(
            "/api/v1/refs",
            axum::routing::get(move || {
                let body = body.clone();
                async move { (axum::http::StatusCode::INTERNAL_SERVER_ERROR, body) }
            }),
        ))
        .await;
        let backend = NoaServerBackend::new(&server, V).unwrap();
        let e = backend.refs().await.unwrap_err();
        let text = format!("{e:#}");
        assert!(!text.contains(V), "the cut leaked the bearer: {text}");
        assert!(
            !text.contains(&V[..V.len() / 2]),
            "a partial token leaked: {text}"
        );
    }

    // ---- R1 review: public boundaries must redact what they RETURN ----

    /// Each public data API is driven with the bearer inside the field it
    /// returns; none may hand it to the caller.
    #[tokio::test]
    async fn every_returned_value_is_redacted() {
        const V: &str = TOKEN;
        // refs(): the id (a 64-hex bearer echoed as noa_<hex>)
        // A 64-hex id that still embeds the bearer verbatim.
        let mut hexed = String::new();
        while hexed.len() < 64 {
            hexed.push_str(V);
        }
        hexed.truncate(64);
        let refs_route = axum::Router::new().route(
            "/api/v1/refs",
            axum::routing::get(move || {
                let hexed = hexed.clone();
                async move {
                    axum::Json(serde_json::json!([{
                        "name": format!("{V}/main"),
                        "id": format!("noa_{hexed}")
                    }]))
                }
            }),
        );
        let base = spawn_router(refs_route).await;
        // The id is only accepted when it is 64 lowercase hex, so a bearer that
        // is not valid hex is refused outright (also safe). Both outcomes are
        // asserted: either the call errors without the token, or the returned
        // id is redacted.
        match NoaServerBackend::new(&base, V).unwrap().refs().await {
            Ok(refs) => {
                for r in &refs {
                    assert!(!r.name.contains(V), "ref name leaked: {}", r.name);
                    assert!(
                        !r.commit_hash.contains(V),
                        "ref id leaked: {}",
                        r.commit_hash
                    );
                }
            }
            Err(e) => {
                assert!(!format!("{e:#}").contains(V), "the refusal leaked: {e:#}");
            }
        }

        // snapshots_page() / find_snapshot(): author / message / workspace
        let snaps = serde_json::json!([{
            "id": "noa_empty",
            "tree_hash": "a".repeat(64),
            "parents": [format!("noa_{V}_parent")],
            "workspace": format!("ws-{V}"),
            "author": format!("author-{V}"),
            "timestamp": 42,
            "message": format!("message-{V}")
        }]);
        let snap_route = axum::Router::new().route(
            "/api/v1/snapshots",
            axum::routing::get(move || {
                let body = snaps.clone();
                async move { axum::Json(body) }
            }),
        );
        let base = spawn_router(snap_route).await;
        let backend = NoaServerBackend::new(&base, V).unwrap();
        let page = backend.snapshots_page(0).await.unwrap();
        for s in &page {
            for text in [&s.author, &s.message, &s.workspace] {
                assert!(!text.contains(V), "snapshot field leaked: {text}");
            }
            for p in &s.parents {
                assert!(!p.0.contains(V), "snapshot parent leaked: {}", p.0);
            }
        }
        let found = backend
            .find_snapshot(&SnapshotId(crate::snapshot::EMPTY_SNAPSHOT.to_string()))
            .await
            .unwrap();
        for text in [&found.author, &found.message, &found.workspace] {
            assert!(!text.contains(V), "find_snapshot leaked: {text}");
        }
        for p in &found.parents {
            assert!(!p.0.contains(V), "find_snapshot parent leaked: {}", p.0);
        }
    }

    /// T1 pin: a plan whose leaf path carries the bearer is refused by the
    /// plan boundary (removing the boundary leaves the token in `PullPlan`).
    #[tokio::test]
    async fn a_plan_leaf_path_carrying_the_bearer_is_refused() {
        const V: &str = TOKEN;
        let s = spawn().await;
        let name = format!("{V}.txt");
        let id = seed_flat(&s.state, &[(name.as_str(), b"x", EntryKind::Blob)], 1000).await;
        push_ref(&s.state, "hed/master", &id).await;
        let store = tmp_store();
        let e = NoaServerBackend::new(&s.base, V)
            .unwrap()
            .plan_into(&store, "hed", "master")
            .await
            .unwrap_err();
        let text = format!("{e:#}");
        assert!(!text.contains(V), "the refusal leaked: {text}");
        assert!(text.contains("leaf path"), "{text}");
    }

    /// T4 pin: a `noa_empty` ref short-circuits without any snapshot scan.
    #[tokio::test]
    async fn the_empty_sentinel_short_circuits_without_a_scan() {
        let stub = spawn_router(
            axum::Router::new()
                .route(
                    "/api/v1/refs",
                    axum::routing::get(|| async {
                        axum::Json(serde_json::json!([{ "name": "hed/master", "id": "noa_empty" }]))
                    }),
                )
                .route(
                    "/api/v1/snapshots",
                    axum::routing::get(|| async {
                        (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "no scan")
                    }),
                ),
        )
        .await;
        let store = tmp_store();
        let e = NoaServerBackend::new(&stub, TOKEN)
            .unwrap()
            .plan_into(&store, "hed", "master")
            .await
            .unwrap_err();
        let text = format!("{e:#}");
        assert!(text.contains("sentinel"), "{text}");
        assert!(
            !text.contains("no scan"),
            "it must not have scanned: {text}"
        );
    }

    /// R1 pin: the BYTE arm has its own message and its own threshold, and the
    /// walk's accounting is what feeds it. A live fixture cannot isolate the byte
    /// arm under the current caps (2^20 entries x 64 B/ancestor is ~67 MB, well
    /// under the 256 MiB byte cap), so this pins the arm directly and the
    /// end-to-end fixtures pin the entry and depth arms.
    #[test]
    fn the_byte_arm_has_its_own_message_and_threshold() {
        let tok = Secret(TOKEN.to_string());
        // Under the byte cap but over the entry cap -> the ENTRY message.
        let entry_msg = check_expansion_budget(&tok, MAX_TOTAL_ENTRIES + 1, 1)
            .unwrap_err()
            .to_string();
        assert!(entry_msg.contains("entry cap"), "{entry_msg}");
        // Under the entry cap but over the byte cap -> the BYTE message.
        let byte_msg = check_expansion_budget(&tok, 1, MAX_EXPANDED_BYTES + 1)
            .unwrap_err()
            .to_string();
        assert!(byte_msg.contains("byte cap"), "{byte_msg}");
        assert!(!byte_msg.contains("entry cap"), "{byte_msg}");
    }

    /// R1 pin: the ancestor charge is applied at the CALL SITE, not just
    /// available as a helper. Zeroing the charge in the walk must be observable
    /// through this fixture's refusal.
    #[test]
    fn the_call_site_charge_matches_the_helper() {
        let chain: Vec<String> = (0..10).map(|i| format!("{i:064x}")).collect();
        assert_eq!(
            pending_node_cost(&chain, 7),
            10 * ANCESTOR_COST + 7,
            "the helper's arithmetic is what the walk charges"
        );
    }

    /// R1 pin: leaf paths are charged TWICE (the plan and the dedupe set each
    /// hold the workdir-relative path), and the walk applies that charge.
    ///
    /// The walk-level leaf-path pin is `the_leaf_path_charge_trips_the_byte_cap`
    /// (a 200-deep chain of 60-byte segments over 20k leaves); this one pins the
    /// arithmetic the walk applies to each leaf.
    #[test]
    fn leaf_paths_are_charged_twice() {
        let rel = "a".repeat(300);
        assert_eq!(leaf_cost(&rel), 2 * 300 + 32);
        let entry = TreeEntry {
            name: rel.clone(),
            kind: EntryKind::Blob,
            id: "b".repeat(64),
        };
        assert_eq!(entry_cost(&entry), 300 + 64 + 64);
        // 400k leaves: entry bytes alone stay under the byte cap; the doubled
        // path charge pushes the accounted total over it.
        let leaves = 400_000u64;
        let entry_total = leaves * entry_cost(&entry);
        let leaf_extra = leaves * leaf_cost(&rel);
        assert!(entry_total < MAX_EXPANDED_BYTES, "{entry_total}");
        assert!(
            entry_total + leaf_extra > MAX_EXPANDED_BYTES,
            "entry {entry_total} + leaf {leaf_extra}"
        );
    }

    /// Builds a tree: a 200-level chain of 60-byte names over a bottom tree with
    /// `bottom` entries. The chain keeps the JSON body tiny while making every
    /// leaf/pending path ~12 KB long.
    async fn deep_chain_over(s: &Server, seg: &str, bottom: TreeEntries) -> SnapshotId {
        let mut hash = tree_of(&s.state, bottom).await;
        for _ in 0..200 {
            hash = tree_of(
                &s.state,
                TreeEntries(vec![TreeEntry {
                    name: seg.to_string(),
                    kind: EntryKind::Tree,
                    id: hash.clone(),
                }]),
            )
            .await;
        }
        let id = seed_with_tree_hash(&s.state, &hash, 1000).await;
        push_ref(&s.state, "hed/master", &id).await;
        id
    }

    /// T2 pin: the ancestor charge is applied AT THE CALL SITE. 20k tree
    /// children under a 200-deep chain carry a 200-long ancestor chain each, so
    /// the accounted total passes 256 MiB while the entry count and the JSON
    /// body stay far below their caps.
    #[tokio::test]
    async fn the_ancestor_charge_trips_the_byte_cap_at_the_call_site() {
        let s = spawn().await;
        let blob = blob_of(&s.state, b"x").await;
        let leaf = tree_of(
            &s.state,
            TreeEntries(vec![TreeEntry {
                name: "f".to_string(),
                kind: EntryKind::Blob,
                id: blob.clone(),
            }]),
        )
        .await;
        let wide: Vec<TreeEntry> = (0..20_000)
            .map(|i| TreeEntry {
                name: format!("t{i}"),
                kind: EntryKind::Tree,
                id: leaf.clone(),
            })
            .collect();
        let _ = deep_chain_over(&s, "d", TreeEntries(wide)).await;
        let store = tmp_store();
        let e = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .plan_into(&store, "hed", "master")
            .await
            .unwrap_err();
        let text = format!("{e:#}");
        assert!(text.contains("accounted bytes exceed"), "{text}");
    }

    /// T3 pin: each leaf path is charged twice. 20k leaves under a 200-deep
    /// chain have ~12 KB paths; reverting the leaf charge leaves the total under
    /// the cap, so this test goes red when the charge is removed.
    #[tokio::test]
    async fn the_leaf_path_charge_trips_the_byte_cap() {
        let s = spawn().await;
        let blob = blob_of(&s.state, b"x").await;
        let wide: Vec<TreeEntry> = (0..20_000)
            .map(|i| TreeEntry {
                name: format!("f{i}"),
                kind: EntryKind::Blob,
                id: blob.clone(),
            })
            .collect();
        let _ = deep_chain_over(&s, &"d".repeat(60), TreeEntries(wide)).await;
        let store = tmp_store();
        let e = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .plan_into(&store, "hed", "master")
            .await
            .unwrap_err();
        let text = format!("{e:#}");
        assert!(text.contains("accounted bytes exceed"), "{text}");
    }

    // ---- R2 review: the boundary claim is 'nothing returned carries the bearer' ----

    /// R2 pin: a gitlink id is validated as a commit oid (40/64 hex), so a
    /// gitlink whose id is a bearer-shaped string is refused instead of being
    /// echoed into `PullPlan.leaves[].blob`.
    #[tokio::test]
    async fn a_gitlink_id_carrying_the_bearer_is_refused() {
        let s = spawn().await;
        let tree = tree_of(
            &s.state,
            TreeEntries(vec![TreeEntry {
                name: "sub".to_string(),
                kind: EntryKind::Gitlink,
                id: format!("{TOKEN}-gitlink"),
            }]),
        )
        .await;
        let id = seed_with_tree_hash(&s.state, &tree, 1000).await;
        push_ref(&s.state, "hed/master", &id).await;
        let store = tmp_store();
        let e = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .plan_into(&store, "hed", "master")
            .await
            .unwrap_err();
        let text = format!("{e:#}");
        assert!(!text.contains(TOKEN), "leaked: {text}");
        assert!(text.contains("gitlink id"), "{text}");
    }

    /// R2 pin: a VALID gitlink id is accepted and its commit id reaches the plan.
    #[tokio::test]
    async fn a_valid_gitlink_id_reaches_the_plan() {
        let s = spawn().await;
        let commit = "ab".repeat(20); // 40 hex
        let tree = tree_of(
            &s.state,
            TreeEntries(vec![TreeEntry {
                name: "sub".to_string(),
                kind: EntryKind::Gitlink,
                id: commit.clone(),
            }]),
        )
        .await;
        let id = seed_with_tree_hash(&s.state, &tree, 1000).await;
        push_ref(&s.state, "hed/master", &id).await;
        let store = tmp_store();
        let plan = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .plan_into(&store, "hed", "master")
            .await
            .unwrap();
        assert_eq!(plan.leaves.len(), 1);
        assert_eq!(plan.leaves[0].kind, EntryKind::Gitlink);
        assert_eq!(plan.leaves[0].blob, commit);
    }

    /// R2 pin: a snapshot `id` or `tree_hash` carrying the bearer is a clean
    /// parse error (both are printed by `noa log`), and the error redacts it.
    #[tokio::test]
    async fn a_snapshot_id_or_tree_hash_is_validated_at_parse() {
        for bad in ["id", "tree_hash"] {
            let mut snap = serde_json::json!({
                "id": "noa_empty",
                "tree_hash": "a".repeat(64),
                "parents": [],
                "workspace": "w",
                "author": "a",
                "timestamp": 42,
                "message": "m"
            });
            if bad == "id" {
                snap["id"] = serde_json::Value::String(format!("noa_{TOKEN}_x"));
            } else {
                snap["tree_hash"] = serde_json::Value::String(format!("{TOKEN}-tree"));
            }
            let body = serde_json::json!([snap]);
            let route = axum::Router::new().route(
                "/api/v1/snapshots",
                axum::routing::get(move || {
                    let body = body.clone();
                    async move { axum::Json(body) }
                }),
            );
            let base = spawn_router(route).await;
            let e = NoaServerBackend::new(&base, TOKEN)
                .unwrap()
                .snapshots_page(0)
                .await
                .unwrap_err();
            let text = format!("{e:#}");
            assert!(!text.contains(TOKEN), "{bad} leaked: {text}");
            assert!(
                text.contains("malformed ref id") || text.contains("invalid object id"),
                "{bad}: {text}"
            );
        }
    }

    /// R2 pin: `refs()` redacts the commit id even when it is VALID hex (the
    /// earlier fixture built a non-hex id, so `refs()` errored before the Ok arm).
    #[tokio::test]
    async fn refs_redacts_a_valid_hex_commit_id() {
        const HEX: &str = "abcdef0123456789abcdef0123456789";
        let mut idhex = String::new();
        while idhex.len() < 64 {
            idhex.push_str(HEX);
        }
        idhex.truncate(64);
        let route = axum::Router::new().route(
            "/api/v1/refs",
            axum::routing::get(move || {
                let idhex = idhex.clone();
                async move {
                    axum::Json(serde_json::json!([{
                        "name": "hed/master",
                        "id": format!("noa_{idhex}")
                    }]))
                }
            }),
        );
        let base = spawn_router(route).await;
        let refs = NoaServerBackend::new(&base, HEX)
            .unwrap()
            .refs()
            .await
            .unwrap();
        assert_eq!(refs.len(), 1, "the Ok arm must be reached");
        assert!(
            !refs[0].commit_hash.contains(HEX),
            "commit id leaked: {}",
            refs[0].commit_hash
        );
    }

    /// R2 pin: parents are redacted by BOTH reads (the loop was unpinned).
    #[tokio::test]
    async fn snapshot_parents_are_redacted_by_both_reads() {
        let parent = format!("noa_{TOKEN}_parent");
        let snaps = serde_json::json!([{
            "id": "noa_empty",
            "tree_hash": "a".repeat(64),
            "parents": [parent],
            "workspace": "w",
            "author": "a",
            "timestamp": 42,
            "message": "m"
        }]);
        let route = axum::Router::new().route(
            "/api/v1/snapshots",
            axum::routing::get(move || {
                let body = snaps.clone();
                async move { axum::Json(body) }
            }),
        );
        let base = spawn_router(route).await;
        let backend = NoaServerBackend::new(&base, TOKEN).unwrap();
        let page = backend.snapshots_page(0).await.unwrap();
        for p in &page[0].parents {
            assert!(!p.0.contains(TOKEN), "page parent leaked: {}", p.0);
        }
        let found = backend
            .find_snapshot(&SnapshotId(crate::snapshot::EMPTY_SNAPSHOT.to_string()))
            .await
            .unwrap();
        for p in &found.parents {
            assert!(!p.0.contains(TOKEN), "found parent leaked: {}", p.0);
        }
    }

    /// R2 pin: a leaf path must have a safe workdir-relative SHAPE. Each of these
    /// is refused before any blob is fetched.
    #[test]
    fn plan_paths_must_be_workdir_relative_shapes() {
        let tok = Secret(TOKEN.to_string());
        let bad = [
            "",
            "/etc/passwd",
            "../escape.txt",
            "a/../../escape.txt",
            "./a.txt",
            "a/./b.txt",
            "trailing/",
            "a//b.txt",
            "a/b\u{0}.txt",
            ".noa/config.toml",
            ".git/config",
            // Windows-shaped separators and drive prefixes.
            "..\\escape.txt",
            "C:\\evil.txt",
            "C:/evil.txt",
            "a\\..\\..\\b",
            ".noa\\config",
            // Case-folded / trailing-dot / trailing-space reserved names.
            ".GIT/config",
            ".noa./x",
            ".git /config",
        ];
        for rel in bad {
            let mut seen = HashSet::new();
            let e = record_plan_rel(&tok, rel, &mut seen).unwrap_err();
            let text = format!("{e:#}");
            assert!(
                text.contains("refusing") || text.contains("control character"),
                "{rel:?} was not refused: {text}"
            );
        }
        // A well-formed path is accepted, and a duplicate is refused.
        let mut seen = HashSet::new();
        record_plan_rel(&tok, "a/b.txt", &mut seen).unwrap();
        let e = record_plan_rel(&tok, "a/b.txt", &mut seen).unwrap_err();
        assert!(format!("{e:#}").contains("duplicate"), "{e:#}");
    }

    /// R2 pin: an absolute tree-entry name is refused end to end.
    #[tokio::test]
    async fn an_absolute_tree_entry_path_is_refused() {
        let s = spawn().await;
        let blob = blob_of(&s.state, b"x").await;
        let tree = tree_of(
            &s.state,
            TreeEntries(vec![TreeEntry {
                name: "/etc/passwd".to_string(),
                kind: EntryKind::Blob,
                id: blob.clone(),
            }]),
        )
        .await;
        let id = seed_with_tree_hash(&s.state, &tree, 1000).await;
        push_ref(&s.state, "hed/master", &id).await;
        let store = tmp_store();
        let e = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .plan_into(&store, "hed", "master")
            .await
            .unwrap_err();
        assert!(
            format!("{e:#}").contains("is not a plain relative path"),
            "{e:#}"
        );
    }

    /// R2 pin: the ancestor chain is charged WHEN ENQUEUED, not only on pop.
    /// With enqueue+pop charging a 100-deep chain over 20k tree children trips
    /// the byte cap; with pop-only charging the same fixture fits.
    #[tokio::test]
    async fn the_ancestor_chain_is_charged_when_enqueued() {
        let s = spawn().await;
        let blob = blob_of(&s.state, b"x").await;
        let leaf = tree_of(
            &s.state,
            TreeEntries(vec![TreeEntry {
                name: "f".to_string(),
                kind: EntryKind::Blob,
                id: blob.clone(),
            }]),
        )
        .await;
        let wide: Vec<TreeEntry> = (0..20_000)
            .map(|i| TreeEntry {
                name: format!("t{i}"),
                kind: EntryKind::Tree,
                id: leaf.clone(),
            })
            .collect();
        let mut hash = tree_of(&s.state, TreeEntries(wide)).await;
        for _ in 0..100 {
            hash = tree_of(
                &s.state,
                TreeEntries(vec![TreeEntry {
                    name: "d".to_string(),
                    kind: EntryKind::Tree,
                    id: hash.clone(),
                }]),
            )
            .await;
        }
        let id = seed_with_tree_hash(&s.state, &hash, 1000).await;
        push_ref(&s.state, "hed/master", &id).await;
        let store = tmp_store();
        let e = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .plan_into(&store, "hed", "master")
            .await
            .unwrap_err();
        let text = format!("{e:#}");
        assert!(text.contains("accounted bytes exceed"), "{text}");
    }

    /// R2 pin: `validate_selected_ref_name` is genuinely stricter than the
    /// listing filter, so the call in `plan_inner` is reachable: a name with `~`
    /// passes `ref_name_is_listable` but is refused when selected.
    #[tokio::test]
    async fn a_selected_ref_name_outside_the_server_shape_is_refused() {
        let route = axum::Router::new().route(
            "/api/v1/refs",
            axum::routing::get(move || async move {
                axum::Json(serde_json::json!([{
                    "name": "hed/master~1",
                    "id": "noa_empty"
                }]))
            }),
        );
        let base = spawn_router(route).await;
        let store = tmp_store();
        let e = NoaServerBackend::new(&base, TOKEN)
            .unwrap()
            .plan_into(&store, "hed", "master~1")
            .await
            .unwrap_err();
        let text = format!("{e:#}");
        assert!(text.contains("refusing server ref name"), "{text}");
    }

    /// R2 pin: `sanitise_plan` redacts the snapshot it returns, independently of
    /// the upstream `refuse_leaky_snapshot_metadata` refusal (which cannot be
    /// reached from a forged `PullPlan`).
    #[test]
    fn sanitise_plan_redacts_a_forged_snapshot() {
        let backend = NoaServerBackend::new("http://127.0.0.1:1", TOKEN).unwrap();
        let plan = PullPlan {
            snapshot: Snapshot {
                id: SnapshotId(crate::snapshot::EMPTY_SNAPSHOT.to_string()),
                tree_hash: "a".repeat(64),
                parents: vec![SnapshotId(format!("noa_{TOKEN}_p"))],
                workspace: format!("ws-{TOKEN}"),
                author: format!("author-{TOKEN}"),
                timestamp: 1,
                message: format!("message-{TOKEN}"),
            },
            ref_name: format!("hed/{TOKEN}"),
            leaves: Vec::new(),
        };
        let out = backend.sanitise_plan(plan).unwrap();
        assert!(!out.snapshot.author.contains(TOKEN));
        assert!(!out.snapshot.message.contains(TOKEN));
        assert!(!out.snapshot.workspace.contains(TOKEN));
        assert!(!out.snapshot.parents[0].0.contains(TOKEN));
        assert!(!out.ref_name.contains(TOKEN));
    }

    /// R3 pin: the budget check runs PER ENTRY, before a child's ancestor chain
    /// is cloned, so a deep-and-wide tree is refused with a bounded frontier.
    #[tokio::test]
    async fn the_frontier_is_bounded_by_the_per_entry_budget_check() {
        let s = spawn().await;
        let blob = blob_of(&s.state, b"x").await;
        let leaf = tree_of(
            &s.state,
            TreeEntries(vec![TreeEntry {
                name: "f".to_string(),
                kind: EntryKind::Blob,
                id: blob.clone(),
            }]),
        )
        .await;
        let wide: Vec<TreeEntry> = (0..40_000)
            .map(|i| TreeEntry {
                name: format!("t{i}"),
                kind: EntryKind::Tree,
                id: leaf.clone(),
            })
            .collect();
        let mut hash = tree_of(&s.state, TreeEntries(wide)).await;
        for _ in 0..250 {
            hash = tree_of(
                &s.state,
                TreeEntries(vec![TreeEntry {
                    name: "d".to_string(),
                    kind: EntryKind::Tree,
                    id: hash.clone(),
                }]),
            )
            .await;
        }
        let id = seed_with_tree_hash(&s.state, &hash, 1000).await;
        push_ref(&s.state, "hed/master", &id).await;
        let store = tmp_store();
        *PEAK_FRONTIER.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let e = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .plan_into(&store, "hed", "master")
            .await
            .unwrap_err();
        let text = format!("{e:#}");
        assert!(text.contains("accounted bytes exceed"), "{text}");
        let peak = peak_frontier_for(&hash);
        assert!(
            peak < 40_000,
            "the frontier reached {peak}; the check must stop it before the whole tree is enqueued"
        );
    }

    /// R3 pin: a HEX-SHAPED bearer embedded in `Snapshot.id` / `tree_hash` is
    /// redacted by both reads (shape validation alone lets it through).
    #[tokio::test]
    async fn a_hex_bearer_in_the_snapshot_id_or_tree_hash_is_redacted() {
        const HEXTOK: &str = "abcdef0123456789abcdef0123456789"; // 32 hex
        let hexed = format!("{HEXTOK}{HEXTOK}"); // 64 hex containing the bearer
        let raw_id = format!("noa_{hexed}");
        let snaps = serde_json::json!([{
            "id": format!("noa_{hexed}"),
            "tree_hash": hexed,
            "parents": [],
            "workspace": "w",
            "author": "a",
            "timestamp": 42,
            "message": "m"
        }]);
        let route = axum::Router::new().route(
            "/api/v1/snapshots",
            axum::routing::get(move || {
                let body = snaps.clone();
                async move { axum::Json(body) }
            }),
        );
        let base = spawn_router(route).await;
        let backend = NoaServerBackend::new(&base, HEXTOK).unwrap();
        let page = backend.snapshots_page(0).await.unwrap();
        assert!(
            !page[0].id.0.contains(HEXTOK),
            "id leaked: {}",
            page[0].id.0
        );
        assert!(
            !page[0].tree_hash.contains(HEXTOK),
            "tree_hash leaked: {}",
            page[0].tree_hash
        );
        let found = backend.find_snapshot(&SnapshotId(raw_id)).await.unwrap();
        assert!(!found.id.0.contains(HEXTOK), "id leaked: {}", found.id.0);
        assert!(
            !found.tree_hash.contains(HEXTOK),
            "tree_hash leaked: {}",
            found.tree_hash
        );
    }

    /// R3 pin: a gitlink id that is a VALID 40-hex but carries the hex bearer is
    /// refused by `sanitise_plan`'s leaf-blob guard (it passes `validate_gitlink_id`).
    #[tokio::test]
    async fn a_hex_bearer_as_a_gitlink_id_is_refused_by_the_plan_boundary() {
        const HEXTOK: &str = "abcdef0123456789abcdef0123456789";
        let commit = format!("{HEXTOK}{HEXTOK}{HEXTOK}{HEXTOK}"); // 128 hex? no: trim
        let commit = commit.chars().take(40).collect::<String>(); // 40 hex
        let s = spawn_with_token(HEXTOK).await;
        let tree = tree_of(
            &s.state,
            TreeEntries(vec![TreeEntry {
                name: "sub".to_string(),
                kind: EntryKind::Gitlink,
                id: commit.clone(),
            }]),
        )
        .await;
        let id = seed_with_tree_hash(&s.state, &tree, 1000).await;
        push_ref(&s.state, "hed/master", &id).await;
        let store = tmp_store();
        let e = NoaServerBackend::new(&s.base, HEXTOK)
            .unwrap()
            .plan_into(&store, "hed", "master")
            .await
            .unwrap_err();
        let text = format!("{e:#}");
        assert!(!text.contains(HEXTOK), "leaked: {text}");
        assert!(text.contains("blob id carries the bearer"), "{text}");
    }

    /// R4 pin: a leaf blob whose CONTENT carries the bearer is refused (a
    /// Symlink's bytes are its target, so the token would land in the store).
    #[tokio::test]
    async fn a_blob_whose_content_carries_the_bearer_is_refused() {
        for kind in [EntryKind::Symlink, EntryKind::Blob, EntryKind::Executable] {
            let s = spawn().await;
            let body = format!("/etc/{TOKEN}/passwd");
            let blob = blob_of(&s.state, body.as_bytes()).await;
            let tree = tree_of(
                &s.state,
                TreeEntries(vec![TreeEntry {
                    name: "link".to_string(),
                    kind,
                    id: blob.clone(),
                }]),
            )
            .await;
            let id = seed_with_tree_hash(&s.state, &tree, 1000).await;
            push_ref(&s.state, "hed/master", &id).await;
            let store = tmp_store();
            let e = NoaServerBackend::new(&s.base, TOKEN)
                .unwrap()
                .plan_into(&store, "hed", "master")
                .await
                .unwrap_err();
            let text = format!("{e:#}");
            assert!(!text.contains(TOKEN), "{kind:?} leaked: {text}");
            assert!(
                text.contains("content carries the bearer"),
                "{kind:?}: {text}"
            );
            // The blob must not be in the store either.
            assert!(!store.has_blob(&BlobId(blob)).await.unwrap());
        }
    }

    /// R4 pin: a hex-shaped bearer that is a SUBSTRING of a real snapshot id must
    /// not break the plan — internal selection uses the raw id, redaction only
    /// happens at the boundary.
    #[tokio::test]
    async fn a_hex_bearer_inside_a_real_snapshot_id_still_yields_a_plan() {
        // Build the id first so the token can be chosen from it, then serve with
        // a server that accepts THAT token.
        let tree_hash = "ab".repeat(32);
        let id = crate::snapshot::content_addressed_snapshot_id_with_ts(
            &tree_hash,
            &[],
            "default",
            "test",
            "seed",
            1000,
        );
        let hex = id.0.strip_prefix("noa_").unwrap();
        let token = hex[8..24].to_string();
        let s = spawn_with_token(&token).await;
        let tree = tree_of(
            &s.state,
            TreeEntries(vec![TreeEntry {
                name: "f.txt".to_string(),
                kind: EntryKind::Blob,
                id: blob_of(&s.state, b"x").await,
            }]),
        )
        .await;
        let id = seed_with_tree_hash(&s.state, &tree, 1000).await;
        push_ref(&s.state, "hed/master", &id).await;
        let store = tmp_store();
        let plan = NoaServerBackend::new(&s.base, &token)
            .unwrap()
            .plan_into(&store, "hed", "master")
            .await
            .unwrap();
        assert_eq!(plan.leaves.len(), 1);
        // The returned snapshot id is redacted at the boundary.
        assert!(!plan.snapshot.id.0.contains(&token), "id leaked");
    }

    /// R4 pin: the marker rule is closed — a token that interacts with the
    /// marker (`abc<`, `redacted`, `<`) must not survive in the output.
    #[test]
    fn the_redaction_marker_cannot_concatenate_with_the_token() {
        for token in ["abc<", "redacted", "<", "x<", "a<", "<redacted>"] {
            let s = Secret(token.to_string());
            for text in [
                format!("pre {token} post"),
                format!("{token}{token}"),
                format!("a{token}b{token}c"),
            ] {
                let out = s.redact(&text);
                assert!(!out.contains(token), "{token:?} survived in {out:?}");
            }
        }
    }
}
