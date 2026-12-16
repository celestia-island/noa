//! Native client for a noa-server instance (protocol `noa`).
//!
//! Manual (`origin = manual`) repositories on noa-server have no git
//! mirror, so the only way to their content is the server read API:
//! `GET /api/v1/refs`, `GET /api/v1/snapshots` (paginated, newest first),
//! `GET /api/v1/tree/{hash}` and `GET /api/v1/blob/{hash}`. This module
//! implements [`RemoteBackend`] over that API plus the [`pull_from_server`]
//! workspace materializer built on it.
//!
//! Ref names on the server are global: `<repo>/<branch>` for manual repos
//! and `mirror/<repo>/<branch>` for mirrors. The ref list is therefore read
//! whole and the wanted ref is selected by name ([`select_ref`]).

use std::{
    collections::{HashMap, HashSet, VecDeque},
    ffi::OsString,
    fmt,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use base64::Engine;
use reqwest::StatusCode;
use serde::{de::DeserializeOwned, Deserialize};

use crate::{
    error::{remote_err, Result},
    git::export::create_symlink,
    object::{
        sha256_hex, BlobId, EntryKind, ObjectStore, RedbObjectStore, TreeEntries, TreeEntry, TreeId,
    },
    refs::RefStore,
    remote::{FetchResult, FetchSpec, PushResult, PushSpec, RemoteBackend, RemoteRef},
    repo::Repository,
    snapshot::{content_addressed_snapshot_id_with_ts, Snapshot, SnapshotId, SnapshotStore},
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
/// Deepest tree nesting accepted; a (hypothetical, hash-inconsistent)
/// cyclic tree fails here instead of looping forever.
pub const MAX_TREE_DEPTH: usize = 256;
/// Upper bound on the number of live entries the tree walk may hold (leaves
/// plus pending work): a DAG whose nodes each reference the same child twice
/// doubles per level and would otherwise expand without bound.
pub const MAX_TOTAL_ENTRIES: usize = 1 << 20;
/// Upper bound on the total byte size of the tree entries expanded so far.
pub const MAX_EXPANDED_BYTES: u64 = 256 * 1024 * 1024;

/// Workspace whose head a pull advances (the repository default workspace).
const PULLED_WORKSPACE: &str = "default";
/// Ref a pull advances, the same ref the git import lane writes.
const HEAD_REF: &str = "HEAD";

/// Outcome of [`pull_from_server`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullOutcome {
    /// Content-addressed snapshot id that was pulled (`noa_<hex>`).
    pub snapshot_id: String,
    /// Server ref the snapshot was selected from (`<repo>/<branch>` or
    /// `mirror/<repo>/<branch>`).
    pub ref_name: String,
    /// File entries written under the root (gitlinks excluded).
    pub files_written: u64,
    /// Sum of the bytes written for those entries.
    pub bytes_written: u64,
}

/// Bearer token whose `Debug` never shows the secret.
#[derive(Clone)]
struct Secret(String);

impl Secret {
    fn as_str(&self) -> &str {
        &self.0
    }

    /// Replaces every occurrence of the token in `text`. Every error
    /// message built in this module passes through here before it leaves,
    /// so a server that echoes the `Authorization` header cannot leak it.
    fn redact(&self, text: &str) -> String {
        if self.0.is_empty() {
            return text.to_string();
        }
        text.replace(self.0.as_str(), "<redacted>")
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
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

#[derive(Deserialize)]
struct RefEntry {
    name: String,
    id: String,
}

#[derive(Deserialize)]
struct BlobBody {
    content: String,
}

/// The ONLY way this module builds an error. Every message is redacted
/// against the bearer before it can leave, so no call site can forget and no
/// server-controlled string (a ref id, a tree-entry name, a symlink target, a
/// `Location` header) can print the token.
fn err(token: &Secret, message: impl std::fmt::Display) -> anyhow::Error {
    remote_err(PROTOCOL, token.redact(&message.to_string()))
}

/// Parses `input` as an http(s) URL, refusing anything that could carry
/// credentials in the URL itself: a password would otherwise end up
/// persisted in the repo config and echoed by `remote add` and errors.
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
        return Err(err(token, format!(
                "invalid {what}: userinfo (user:password@) is not allowed; pass the bearer token out of band",
            )));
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
/// Accepts only a safe ref name: `[A-Za-z0-9._/-]`, no empty/`.`/`..` segment,
/// at most 128 bytes. A hostile server cannot smuggle control characters, a
/// token-shaped string or a path traversal into the display path.
fn validate_ref_name(token: &Secret, name: &str) -> Result<()> {
    let safe = !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'));
    let segments_ok = name
        .split('/')
        .all(|seg| !seg.is_empty() && seg != "." && seg != "..");
    if !(safe && segments_ok) {
        return Err(err(
            token,
            format!(
                "malformed ref name {name:?} from server: allowed characters are A-Z a-z 0-9 . _ - /"
            ),
        ));
    }
    Ok(())
}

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

/// Accepts the only two ref target shapes the server produces:
/// `noa_<64 hex>` or the empty-snapshot sentinel `noa_empty`. Anything else
/// (including multi-byte garbage) is a clean error, never a panic downstream.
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

/// Finds `name` in `refs`, trying the manual form first and the mirror form
/// second.
fn find_named<'a>(refs: &'a [RemoteRef], manual: &str, mirror: &str) -> Option<&'a RemoteRef> {
    refs.iter()
        .find(|r| r.name == manual)
        .or_else(|| refs.iter().find(|r| r.name == mirror))
}

/// Picks the ref for `repo`/`branch` out of the global ref list: the manual
/// form `<repo>/<branch>` first, then the mirror form `mirror/<repo>/<branch>`.
/// Names are matched whole, so another branch of the same repository is never
/// returned; the error names both forms when neither exists.
pub fn select_ref(refs: &[RemoteRef], repo: &str, branch: &str) -> Result<RemoteRef> {
    let manual = format!("{repo}/{branch}");
    let mirror = format!("mirror/{manual}");
    find_named(refs, &manual, &mirror).cloned().ok_or_else(|| {
        err(&Secret(String::new()), format!(
                "no ref for {repo}/{branch} on server: neither '{manual}' nor '{mirror}' exists among {} refs",
                refs.len()
            ))
    })
}

/// Splits a noa remote URL into `(server base, repo, branch)`.
///
/// The URL is `<server base>/<repo>/<branch...>`: the first path segment
/// names the repository and everything after it is the branch (branches may
/// contain `/`). `http://127.0.0.1:3016/hed-rsoc-platform/master` therefore
/// yields base `http://127.0.0.1:3016`, repo `hed-rsoc-platform`, branch
/// `master`; `.../mirror/arona/pr/9` yields repo `mirror`, branch `arona/pr/9`,
/// which the exact-name selection resolves as-is. A repository literally named
/// `mirror/<x>` is therefore only addressable in its exact form, never through
/// the mirror fallback.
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

/// Reads a response body with a hard size cap: a `Content-Length` already
/// over the cap is refused without reading, and a body without one (or a
/// lying one) is cut off while streaming.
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

/// `Retry-After` in seconds; HTTP-date form and garbage are ignored (the
/// default short wait applies instead).
fn retry_after_seconds(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

/// How long to wait before retrying a throttled request: the server's
/// `Retry-After` when it sent one (clamped to [`MAX_RETRY_DELAY`]), else an
/// exponential backoff starting at 1 s — the server's rate limiter answers a
/// bare 429 with no header.
fn retry_delay(headers: &reqwest::header::HeaderMap, attempt: usize) -> Duration {
    retry_after_seconds(headers)
        .unwrap_or_else(|| Duration::from_secs(1u64 << attempt.saturating_sub(1).min(4)))
        .min(MAX_RETRY_DELAY)
}

impl NoaServerBackend {
    /// Creates a backend for `base_url` (e.g. `http://127.0.0.1:3016`),
    /// authenticating every request with `token` as a bearer. The token is
    /// never rendered by `Debug` nor included in error text. Redirects are
    /// never followed (a 3xx is an error), so the bearer cannot travel to
    /// another origin; every request is bounded by [`CONNECT_TIMEOUT`] and
    /// [`REQUEST_TIMEOUT`].
    pub fn new(base_url: &str, token: &str) -> Result<Self> {
        let token = Secret(token.to_string());
        let base = normalize_base_url(&token, base_url)?;
        // TLS needs a rustls CryptoProvider; when no process default is
        // installed reqwest falls back to ring on its own, so nothing to do
        // here for library consumers that never run the `noa` binary.
        let client = Self::build_client(&token, CONNECT_TIMEOUT, REQUEST_TIMEOUT)?;
        Ok(Self {
            base,
            token,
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

    /// Overrides the snapshot-list scan geometry. `page_size` is clamped to
    /// `[1, MAX_PAGE_SIZE]` (the server rejects anything larger) and both
    /// values are at least 1.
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

    /// Issues `GET {base}{path}` with the bearer, retrying a 429/503 with
    /// bounded `Retry-After` backoff, and reads the body under `max_body`.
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
                // Drain the small error body so the connection can be reused.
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
            // The whole assembled message (status, URL, Location, body) goes
            // through the single redaction choke point: a hostile server that
            // reflects the bearer in any of them cannot leak it.
            return Err(self.fail(format!(
                "{} from {base}{path}{redirect}: {}",
                reply.status,
                String::from_utf8_lossy(&reply.body)
            )));
        }
        serde_json::from_slice::<T>(&reply.body)
            .map_err(|e| self.wrap("malformed JSON response", &e.to_string()))
    }

    /// The single redaction choke point: every error string this module
    /// assembles passes through here before it leaves, so the bearer never
    /// rides out in a message, a `Location`, or a server echo.
    fn fail(&self, message: String) -> anyhow::Error {
        err(&self.token, self.token.redact(&message))
    }

    /// Wraps a failure so the token can never ride out inside it.
    fn wrap(&self, what: &str, detail: &str) -> anyhow::Error {
        self.fail(format!("{what}: {detail}"))
    }

    /// Lists every ref the server knows (the list is global; `?repo=` is
    /// not a filter), each mapped to `RemoteRef { name, commit_hash = snapshot id }`.
    pub async fn refs(&self) -> Result<Vec<RemoteRef>> {
        self.list_refs_at(&self.base).await
    }

    async fn list_refs_at(&self, base: &str) -> Result<Vec<RemoteRef>> {
        let entries: Vec<RefEntry> = self
            .get_json(base, "/api/v1/refs", MAX_JSON_BODY_BYTES)
            .await?;
        entries
            .into_iter()
            .map(|e| {
                validate_ref_name(&self.token, &e.name)?;
                let id = validate_ref_id(&self.token, &e.id)?;
                Ok(RemoteRef {
                    // A legal name can still be token-shaped; strip the bearer
                    // so it cannot reach a caller's display path.
                    name: self.token.redact(&e.name),
                    commit_hash: id.to_string(),
                })
            })
            .collect()
    }

    /// One page of the global snapshot list, newest first.
    pub async fn snapshots_page(&self, offset: usize) -> Result<Vec<Snapshot>> {
        self.get_json(
            &self.base,
            &format!("/api/v1/snapshots?limit={}&offset={offset}", self.page_size),
            MAX_JSON_BODY_BYTES,
        )
        .await
    }

    /// Scans the snapshot list page by page until `id` shows up. The server
    /// has no point-lookup route, so this is the only way to resolve a ref
    /// to its snapshot record; the scan is bounded by `max_pages` and ends
    /// on the first empty page (a server may cap pages shorter than asked).
    pub async fn find_snapshot(&self, id: &SnapshotId) -> Result<Snapshot> {
        let mut offset = 0usize;
        for _ in 0..self.max_pages {
            let page = self.snapshots_page(offset).await?;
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

    /// Fetches one tree by hash.
    pub async fn tree(&self, hash: &str) -> Result<TreeEntries> {
        let hash = validate_hash_id(&self.token, hash)?;
        self.get_json(
            &self.base,
            &format!("/api/v1/tree/{hash}"),
            MAX_JSON_BODY_BYTES,
        )
        .await
    }

    /// Fetches one blob by hash.
    pub async fn blob(&self, hash: &str) -> Result<Vec<u8>> {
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

    /// Materializes `repo`/`branch` into the workspace rooted at `root`;
    /// see [`pull_from_server`] for the algorithm and its guarantees.
    pub async fn pull_into(&self, root: &Path, repo: &str, branch: &str) -> Result<PullOutcome> {
        // (a) select the server ref
        let refs = self.refs().await?;
        let selected = select_ref(&refs, repo, branch)?;
        let snapshot_id = SnapshotId(selected.commit_hash.clone());
        let ref_name = selected.name.clone();

        // (b) the empty-snapshot sentinel has no record on the server: skip
        // the snapshot scan, materialize nothing, and point both heads at it.
        if snapshot_id.0 == crate::snapshot::EMPTY_SNAPSHOT {
            let repo_dir = open_or_init(root)?;
            advance_head(&repo_dir, &snapshot_id).await?;
            return Ok(PullOutcome {
                snapshot_id: snapshot_id.0,
                ref_name,
                files_written: 0,
                bytes_written: 0,
            });
        }

        // (c) resolve the snapshot record and verify it against its
        // content-addressed id (the same check the server applies on create).
        let snapshot = self.find_snapshot(&snapshot_id).await?;
        verify_snapshot_id(&self.token, &snapshot)?;

        let repo_dir = open_or_init(root)?;
        let root_canon = root.canonicalize()?;

        // (d) fetch every object into the local object store (hash-verified)
        // and collect the leaves to write
        let obj_store = repo_dir.object_store()?;
        let leaves = self.fetch_objects(&obj_store, &snapshot.tree_hash).await?;

        // Validate every workspace path and reject duplicates before the
        // first write, so a bad tree never leaves a half-written workspace.
        // (The repository may already exist — `open_or_init` — and the fetched
        // objects are already stored; only workspace files are untouched.)
        let mut plan = Vec::with_capacity(leaves.len());
        let mut seen_paths = HashSet::new();
        for (rel, entry) in &leaves {
            let path = resolve_entry_path(&self.token, &root_canon, rel)?;
            if !seen_paths.insert(path.clone()) {
                return Err(err(&self.token, format!(
                        "duplicate target path '{}': the tree names the same file twice (hybrid tree/flat entries)",
                        path.strip_prefix(&root_canon).unwrap_or(&path).display()
                    )));
            }
            plan.push((path, entry));
        }

        // Write, journalling the previous state BEFORE each write so a failure
        // part-way puts every touched path back and removes only what this
        // pull itself created.
        let mut journal = Journal::default();
        let mut files_written = 0u64;
        let mut bytes_written = 0u64;
        for (path, entry) in &plan {
            match write_leaf(
                &self.token,
                &obj_store,
                &root_canon,
                path,
                entry,
                &mut journal,
            )
            .await
            {
                Ok(Some(bytes)) => {
                    files_written += 1;
                    bytes_written += bytes;
                }
                Ok(None) => {}
                Err(e) => {
                    journal.rollback();
                    return Err(e.context(format!("writing {}", path.display())));
                }
            }
        }

        // The snapshot record lands first, then the heads move — both inside
        // the same rollback, so a tail failure leaves the workspace as it was
        // instead of a written tree with a stale HEAD.
        let finalise = async {
            repo_dir.snapshot_store()?.store(&snapshot).await?;
            advance_head(&repo_dir, &snapshot.id).await
        };
        if let Err(e) = finalise.await {
            journal.rollback();
            return Err(e.context("finalising the pull"));
        }

        Ok(PullOutcome {
            snapshot_id: snapshot.id.0,
            ref_name,
            files_written,
            bytes_written,
        })
    }

    /// Walks the tree DAG rooted at `root_tree`, fetching each tree and
    /// blob into `store` unless already present, and returns the non-tree
    /// entries with workdir-relative paths. Every tree is downloaded once
    /// (memoized by hash) but expanded at every path that references it, so
    /// a subtree shared by two directories materializes in both; expansion
    /// is breadth-first and bounded by [`MAX_TREE_DEPTH`] with a cycle guard
    /// on the ancestor chain. Both server layouts are handled: nested
    /// `Tree` entries (snapshot engine) and flat names that already contain
    /// `/` (git import). Empty trees are stored but create no directory (git
    /// parity: git does not track empty directories either).
    async fn fetch_objects(
        &self,
        store: &RedbObjectStore,
        root_tree: &str,
    ) -> Result<Vec<(String, TreeEntry)>> {
        let mut leaves = Vec::new();
        let mut trees: HashMap<String, Arc<TreeEntries>> = HashMap::new();
        let mut seen_blobs = HashSet::new();
        let mut expanded_bytes = 0u64;
        let mut pending =
            VecDeque::from([(String::new(), root_tree.to_string(), Vec::<String>::new())]);
        while let Some((prefix, hash, ancestors)) = pending.pop_front() {
            check_tree_ancestors(&self.token, &ancestors, &hash, &prefix)?;
            // Depth alone does not bound the WORK: a node that references the
            // same child twice doubles the frontier per level, so the live
            // entry count and the expanded byte total are budgeted as well.
            check_expansion_budget(&self.token, leaves.len() + pending.len(), expanded_bytes)?;
            let entries = match trees.get(&hash) {
                Some(entries) => Arc::clone(entries),
                None => {
                    let fetched = Arc::new(self.fetch_tree(store, &hash).await?);
                    trees.insert(hash.clone(), Arc::clone(&fetched));
                    fetched
                }
            };
            expanded_bytes += entries.0.iter().map(entry_cost).sum::<u64>();
            for entry in entries.0.iter() {
                let rel = if prefix.is_empty() {
                    entry.name.clone()
                } else {
                    format!("{prefix}/{}", entry.name)
                };
                match entry.kind {
                    EntryKind::Tree => {
                        let mut chain = ancestors.clone();
                        chain.push(hash.clone());
                        pending.push_back((rel, entry.id.clone(), chain));
                    }
                    EntryKind::Gitlink => leaves.push((rel, entry.clone())),
                    _ => {
                        if seen_blobs.insert(entry.id.clone()) {
                            self.fetch_blob(store, &entry.id).await?;
                        }
                        leaves.push((rel, entry.clone()));
                    }
                }
            }
            check_expansion_budget(&self.token, leaves.len() + pending.len(), expanded_bytes)?;
        }
        Ok(leaves)
    }

    async fn fetch_tree(&self, store: &RedbObjectStore, hash: &str) -> Result<TreeEntries> {
        let id = TreeId(hash.to_string());
        if store.has_tree(&id).await? {
            return store.get_tree(&id).await;
        }
        let entries = self.tree(hash).await?;
        // Entry order is part of the hash: store exactly what was received.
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

    async fn fetch_blob(&self, store: &RedbObjectStore, hash: &str) -> Result<()> {
        let id = BlobId(hash.to_string());
        if store.has_blob(&id).await? {
            return Ok(());
        }
        let content = self.blob(hash).await?;
        let actual = sha256_hex(&content);
        if actual != hash {
            return Err(err(
                &self.token,
                format!("blob {hash}: server returned content hashing to {actual}"),
            ));
        }
        store.put_blob_owned(content).await?;
        Ok(())
    }
}

#[async_trait]
impl RemoteBackend for NoaServerBackend {
    fn protocol(&self) -> &str {
        PROTOCOL
    }

    /// Never implemented on this lane: pushing over the native protocol
    /// is refused before anything is exported.
    async fn push(&self, _url: &str, _specs: &[PushSpec]) -> Result<PushResult> {
        Err(err(
            &self.token,
            "push over the native protocol is not implemented; use a git remote",
        ))
    }

    /// Resolves each spec's `src` (a server ref name) against the ref
    /// list, trying `mirror/<src>` when the exact name is absent. `dst`
    /// is ignored: there is no local tracking-ref namespace.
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

    /// Lists the server refs. An empty `url` means the constructor base;
    /// any other value is used as the base instead.
    async fn list_refs(&self, url: &str) -> Result<Vec<RemoteRef>> {
        if url.trim().is_empty() {
            return self.refs().await;
        }
        self.list_refs_at(&normalize_base_url(&self.token, url)?)
            .await
    }
}

/// Materializes the `branch` of `repo` as served by the noa-server at
/// `server_base` into the workspace rooted at `root`.
///
/// Steps: (a) select the server ref (exact `<repo>/<branch>`, else
/// `mirror/<repo>/<branch>`) and scan the paginated snapshot list for the
/// snapshot it points at, verifying the record against its content-addressed
/// id — a ref pointing at the `noa_empty` sentinel skips the scan entirely
/// and materializes nothing; (b) recursively fetch every tree and blob, store
/// them in the local object store (hash-verified) and write the files under
/// `root` — every path is validated before the first write, a duplicate
/// target path is refused, and a write that fails midway puts back every
/// path it touched (pre-existing files and symlinks come back byte-identical;
/// a path this pull created is the only thing deleted. Pre-existing symlinks
/// are never touched: a conflicting entry is refused); (c) store the snapshot
/// record and then advance the local `HEAD` ref and the `default` workspace
/// head — both inside the same rollback, so a failed pull leaves the
/// workspace, both heads and the store untouched; (d) report what was written.
///
/// `root` is opened as a noa repository, or initialized as one when absent.
/// Existing files not present in the snapshot are left untouched (this is a
/// materialization, not a clean checkout), and a symlink already on a path
/// is never followed or deleted: the conflicting entry is refused.
///
/// A refused pull writes **no workspace files**: every path is validated
/// before the first write and a failure part-way restores what this pull
/// touched. It may however already have initialized `.noa/` and stored the
/// objects it fetched (those live under `.noa/` and are inert). Nothing is
/// ever written inside `.noa/` or `.git/` at any depth, and a tree entry
/// with a `.`/`..` component (including a raw `.` segment), or one that
/// would escape `root` through a symlinked directory, aborts the pull.
pub async fn pull_from_server(
    root: &Path,
    server_base: &str,
    token: &str,
    repo: &str,
    branch: &str,
) -> Result<PullOutcome> {
    // Boundary redaction: whatever an inner path built, the token cannot ride
    // out from here even if a future call site forgets `err()`.
    let secret = Secret(token.to_string());
    let outcome = NoaServerBackend::new(server_base, token)?
        .pull_into(root, repo, branch)
        .await;
    outcome.map_err(|e| remote_err(PROTOCOL, secret.redact(&format!("{e:#}"))))
}

/// Recomputes the content-addressed id of `snapshot` from its own fields
/// and refuses a mismatch — the same invariant the server enforces on
/// `create_snapshot`, so a forged record cannot be stored and made HEAD.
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

/// Truncates a (possibly 256-segment) tree prefix for display in an error.
fn shorten(prefix: &str) -> String {
    const MAX: usize = 60;
    let mut out: String = prefix.chars().take(MAX).collect();
    if prefix.chars().count() > MAX {
        out.push('…');
    }
    out
}

/// Depth cap and cycle guard for the tree walk. A genuinely cyclic tree is
/// unreachable through a hash-consistent store (a tree id is the hash of its
/// entries), so this is defence-in-depth against a broken or hostile store —
/// and it is unit-tested directly, with the depth cap also exercised
/// end-to-end through a >MAX_TREE_DEPTH fixture.
/// Rough in-memory cost of one expanded tree entry, used by the expansion
/// budget (the name plus the fixed fields of the tree entry).
fn entry_cost(entry: &TreeEntry) -> u64 {
    (entry.name.len() + entry.id.len() + 64) as u64
}

/// Refuses a tree expansion that would exceed the live-entry or expanded-byte
/// cap, so a doubling DAG fails fast instead of consuming memory and
/// wall-clock without bound.
fn check_expansion_budget(token: &Secret, live_entries: usize, bytes: u64) -> Result<()> {
    if live_entries > MAX_TOTAL_ENTRIES {
        return Err(err(
            token,
            format!(
                "tree expansion too large: {live_entries} live entries exceeds the {MAX_TOTAL_ENTRIES} cap"
            ),
        ));
    }
    if bytes > MAX_EXPANDED_BYTES {
        return Err(err(
            token,
            format!(
                "tree expansion too large: {bytes} expanded bytes exceeds the {MAX_EXPANDED_BYTES} cap"
            ),
        ));
    }
    Ok(())
}

fn check_tree_ancestors(
    token: &Secret,
    ancestors: &[String],
    hash: &str,
    prefix: &str,
) -> Result<()> {
    if ancestors.len() >= MAX_TREE_DEPTH {
        return Err(err(
            token,
            format!(
                "tree nesting exceeds {MAX_TREE_DEPTH} levels below '{}': cyclic tree?",
                shorten(prefix)
            ),
        ));
    }
    if ancestors.iter().any(|a| a == hash) {
        return Err(err(
            token,
            format!("cyclic tree {hash} referenced below '{}'", shorten(prefix)),
        ));
    }
    Ok(())
}

/// Opens the noa repository at `root`, initializing one when absent.
fn open_or_init(root: &Path) -> Result<Repository> {
    if Repository::exists(root) {
        Repository::open(root)
    } else {
        Repository::init(root)
    }
}

/// Advances the `HEAD` ref to `snapshot` (CAS with retry) and points the
/// default workspace head at it, creating that workspace when missing.
async fn advance_head(repo: &Repository, snapshot: &SnapshotId) -> Result<()> {
    let ref_store = repo.ref_store()?;
    let mut current = ref_store.get(HEAD_REF).await?;
    while !ref_store.cas(HEAD_REF, current.as_ref(), snapshot).await? {
        current = ref_store.get(HEAD_REF).await?;
    }
    let ws_mgr = repo.workspace_manager()?;
    match ws_mgr.get(PULLED_WORKSPACE).await? {
        Some(_) => ws_mgr.update_head(PULLED_WORKSPACE, snapshot).await,
        None => {
            let now = crate::now_micros();
            ws_mgr
                .create(&crate::workspace::Workspace {
                    name: PULLED_WORKSPACE.to_string(),
                    head: snapshot.clone(),
                    base: crate::snapshot::empty_snapshot_id(),
                    agent_id: None,
                    last_seq: 0,
                    created_at: now,
                    updated_at: now,
                })
                .await
        }
    }
}

/// Resolves a tree entry path to the file it must be written to, refusing
/// anything that is not a plain relative path under `root` (which must be
/// canonical). A `.` or `..` component is refused, and `.noa` or `.git` is
/// refused as **any** component — a planted `sub/.git/config` would be a
/// code-execution vector (`core.hooksPath` / `core.fsmonitor`). The final
/// check resolves the nearest existing ancestor through symlinks, so a link
/// inside the root cannot redirect a write outside it.
fn resolve_entry_path(token: &Secret, root: &Path, rel: &str) -> Result<PathBuf> {
    let rel_path = Path::new(rel);
    if rel.is_empty() || rel_path.is_absolute() {
        return Err(err(
            token,
            format!("refusing tree entry path {rel:?}: not a relative path"),
        ));
    }
    if rel.contains('\0') {
        return Err(err(
            token,
            format!("refusing tree entry path {rel:?}: contains a NUL byte"),
        ));
    }
    // Raw segments first: `Path::components` normalises a `.` away, so the
    // text itself has to be checked.
    if rel.split('/').any(|seg| seg == "." || seg == "..") {
        return Err(err(
            token,
            format!("refusing tree entry path {rel:?}: has a raw . or .. segment"),
        ));
    }
    for component in rel_path.components() {
        match component {
            Component::Normal(name) => {
                if is_reserved_component(name) {
                    return Err(err(
                        token,
                        format!(
                            "refusing tree entry path {rel:?}: component '{}' is reserved",
                            name.to_string_lossy()
                        ),
                    ));
                }
            }
            _ => {
                return Err(err(
                    token,
                    format!("refusing tree entry path {rel:?}: contains a . or .. component"),
                ));
            }
        }
    }

    // Walk up to the nearest existing ancestor (`symlink_metadata`: a
    // dangling link counts as existing), resolve it, re-append the missing
    // remainder, and make sure the result is still under `root`.
    let leaf = root.join(rel_path);
    let mut ancestor = leaf
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.to_path_buf());
    let mut missing: Vec<OsString> = Vec::new();
    while std::fs::symlink_metadata(&ancestor).is_err() {
        if let Some(name) = ancestor.file_name() {
            missing.push(name.to_os_string());
        }
        match ancestor.parent() {
            Some(parent) => ancestor = parent.to_path_buf(),
            None => break,
        }
    }
    let mut resolved = ancestor.canonicalize().map_err(|e| {
        err(
            token,
            format!(
                "refusing tree entry path {rel:?}: cannot resolve {}: {e}",
                ancestor.display()
            ),
        )
    })?;
    for segment in missing.into_iter().rev() {
        resolved.push(segment);
    }
    if !resolved.starts_with(root) {
        return Err(err(
            token,
            format!("refusing tree entry path {rel:?}: resolves outside the workspace root"),
        ));
    }
    Ok(leaf)
}

/// True for the two names a snapshot may never write at any depth. Compared
/// ASCII-lowercased and with trailing dots/spaces stripped, so case-insensitive
/// filesystems (APFS, NTFS) and Windows name folding cannot smuggle `.GIT`,
/// `.Git` or `.git.` past the check.
fn is_reserved_component(name: &std::ffi::OsStr) -> bool {
    let text = name.to_string_lossy();
    let lowered = text.trim_end_matches(['.', ' ']).to_ascii_lowercase();
    lowered == ".noa" || lowered == ".git"
}

/// How to put a path back the way it was before this pull touched it.
enum Restore {
    /// The path did not exist before this pull wrote it.
    Remove,
    /// A regular file existed with these bytes (and this mode on unix).
    File { backup: PathBuf },
}

struct Undo {
    path: PathBuf,
    restore: Restore,
}

/// What this pull changed in the workspace, so a failure part-way can put it
/// back: every touched path is recorded BEFORE it is written (with a copy of
/// what was there), and only the directories this pull itself created are
/// removed again. A pre-existing file, directory or symlink is never deleted.
#[derive(Default)]
struct Journal {
    undo: Vec<Undo>,
    created_dirs: Vec<PathBuf>,
}

impl Journal {
    /// Records `path`'s current state so rollback can put it back. Must run
    /// before the write. A directory at the leaf path is refused.
    fn capture(&mut self, path: &Path) -> Result<()> {
        let restore = match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Restore::Remove,
            Err(e) => {
                return Err(anyhow::Error::new(e).context(format!("inspecting {}", path.display())));
            }
            // A symlink on a write path is refused before we get here, so a
            // link can only ever be recorded as "did not exist".
            Ok(md) if md.is_file() => {
                // Move the previous contents aside: the restore is a rename
                // back, so RAM stays flat whatever the file size.
                let backup = temp_sibling(path);
                std::fs::rename(path, &backup).map_err(|e| {
                    anyhow::Error::new(e).context(format!("stashing {}", path.display()))
                })?;
                Restore::File { backup }
            }
            Ok(_) => anyhow::bail!("refusing to write over directory {}", path.display()),
        };
        self.undo.push(Undo {
            path: path.to_path_buf(),
            restore,
        });
        Ok(())
    }

    /// Records which ancestors of `parent` (up to `root`) do not exist yet,
    /// so the directories `create_dir_all` is about to make are tracked as
    /// this pull's own.
    fn note_created_dirs(&mut self, root: &Path, parent: &Path) {
        let mut missing = Vec::new();
        let mut cursor = parent.to_path_buf();
        while cursor != root && cursor.starts_with(root) {
            if std::fs::symlink_metadata(&cursor).is_err() {
                missing.push(cursor.clone());
            }
            match cursor.parent() {
                Some(up) => cursor = up.to_path_buf(),
                None => break,
            }
        }
        for dir in missing.into_iter().rev() {
            self.created_dirs.push(dir);
        }
    }

    /// Best-effort restore: files and symlinks this pull created are removed;
    /// pre-existing files and symlinks come back byte-identical; only the
    /// directories this pull created are removed, and only when empty.
    fn rollback(&mut self) {
        for undo in self.undo.drain(..).rev() {
            match &undo.restore {
                Restore::Remove => {
                    let _ = std::fs::remove_file(&undo.path);
                }
                Restore::File { backup } => {
                    let _ = std::fs::rename(backup, &undo.path);
                }
            }
        }
        for dir in self.created_dirs.drain(..).rev() {
            // remove_dir only succeeds on an empty directory.
            let _ = std::fs::remove_dir(&dir);
        }
    }
}

/// Writes `data` to a sibling temp file and renames it over `path`, so a
/// failure never leaves the target truncated or half-written.
fn write_atomic(path: &Path, data: &[u8], mode: Option<u32>) -> std::io::Result<()> {
    let tmp = temp_sibling(path);
    let result = (|| {
        std::fs::write(&tmp, data)?;
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// A unique temp name beside `path` (same directory, so the rename is atomic).
fn temp_sibling(path: &Path) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Do NOT embed the target name: a legal 250-byte entry would push the temp
    // name past NAME_MAX. A short fixed stem plus pid/counter is unique per
    // pull and stays well inside the limit.
    let tmp = format!(".noa-pull-{}-{n}.tmp", std::process::id());
    match path.parent() {
        Some(parent) => parent.join(tmp),
        None => PathBuf::from(tmp),
    }
}

/// Refuses to write through a symlink: any symlink on the ancestor chain below
/// `root` (or at the leaf itself) is a conflict, never something to delete.
/// Files and links the snapshot does not mention are left untouched, so a
/// user's `link -> real` survives a pull.
fn refuse_symlink_obstacles(token: &Secret, root: &Path, path: &Path) -> Result<()> {
    let mut current = path.parent().map(Path::to_path_buf);
    while let Some(dir) = current {
        if dir == root || !dir.starts_with(root) {
            break;
        }
        if let Ok(md) = std::fs::symlink_metadata(&dir) {
            if md.file_type().is_symlink() {
                return Err(err(
                    token,
                    format!(
                        "refusing to write through the symlink {}: it is not part of this snapshot",
                        dir.display()
                    ),
                ));
            }
        }
        current = dir.parent().map(Path::to_path_buf);
    }
    Ok(())
}

/// Writes one non-tree entry from the local store; returns the bytes
/// written, or `None` for gitlinks (no noa object exists for them). The
/// previous state of the target is journalled BEFORE the write so a failure
/// part-way puts the workspace back; a symlink on the path is refused rather
/// than deleted.
async fn write_leaf(
    token: &Secret,
    store: &RedbObjectStore,
    root: &Path,
    path: &Path,
    entry: &TreeEntry,
    journal: &mut Journal,
) -> Result<Option<u64>> {
    let blob_id = BlobId(entry.id.clone());
    let io = |e: std::io::Error| -> anyhow::Error {
        anyhow::Error::new(e).context(format!("writing {}", path.display()))
    };
    match entry.kind {
        EntryKind::Tree | EntryKind::Gitlink => Ok(None),
        EntryKind::Symlink => {
            let target = store.get_blob(&blob_id).await?;
            if let Ok(md) = std::fs::symlink_metadata(path) {
                if md.file_type().is_symlink() {
                    let current = std::fs::read_link(path).map_err(io)?;
                    if current.to_string_lossy() == String::from_utf8_lossy(&target) {
                        // Already points where the snapshot wants: leave it.
                        return Ok(Some(target.len() as u64));
                    }
                    return Err(err(
                        token,
                        format!(
                            "refusing to replace the existing symlink {} (it points to {})",
                            path.display(),
                            current.display()
                        ),
                    ));
                }
            }
            refuse_symlink_obstacles(token, root, path)?;
            if let Some(parent) = path.parent() {
                journal.note_created_dirs(root, parent);
                std::fs::create_dir_all(parent).map_err(io)?;
            }
            journal.capture(path)?;
            let tmp = temp_sibling(path);
            if create_symlink(&target, &tmp).is_ok() {
                if let Err(e) = std::fs::rename(&tmp, path) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(
                        anyhow::Error::new(e).context(format!("writing {}", path.display()))
                    );
                }
            } else {
                // Platform refused (no symlink privilege): store the target
                // bytes as a plain file, like core.symlinks=false.
                write_atomic(path, &target, None).map_err(io)?;
            }
            Ok(Some(target.len() as u64))
        }
        EntryKind::Blob | EntryKind::Executable => {
            let content = store.get_blob(&blob_id).await?;
            refuse_symlink_obstacles(token, root, path)?;
            if let Ok(md) = std::fs::symlink_metadata(path) {
                if md.file_type().is_symlink() {
                    return Err(err(
                        token,
                        format!(
                            "refusing to replace the existing symlink {}: it is not part of this snapshot",
                            path.display()
                        ),
                    ));
                }
            }
            if let Some(parent) = path.parent() {
                journal.note_created_dirs(root, parent);
                std::fs::create_dir_all(parent).map_err(io)?;
            }
            journal.capture(path)?;
            #[cfg(unix)]
            let mode = Some(if entry.kind == EntryKind::Executable {
                0o755
            } else {
                0o644
            });
            #[cfg(not(unix))]
            let mode = None;
            write_atomic(path, &content, mode).map_err(io)?;
            Ok(Some(content.len() as u64))
        }
    }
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

    const TOKEN: &str = "unit-token-0123456789abcdef";

    struct Server {
        tmp: tempfile::TempDir,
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
        Server { tmp, base, state }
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
    async fn pull_reports_a_missing_ref_without_touching_the_workspace() {
        let s = spawn().await;
        let a = seed_flat(&s.state, &[("a.txt", b"a", EntryKind::Blob)], 1000).await;
        push_ref(&s.state, "hed-rsoc-platform/master", &a).await;
        let root = s.tmp.path().join("root");
        let backend = NoaServerBackend::new(&s.base, TOKEN).unwrap();
        let err = backend
            .pull_into(&root, "hed-machine-template", "master")
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(
                "neither 'hed-machine-template/master' nor 'mirror/hed-machine-template/master'"
            ),
            "{err}"
        );
        assert!(
            !root.exists(),
            "a failed pull must not initialize the workspace"
        );
    }

    #[tokio::test]
    async fn pull_materializes_nested_and_flat_entries_and_advances_head() {
        let s = spawn().await;
        let readme = blob_of(&s.state, b"# readme\n").await;
        let main = blob_of(&s.state, b"fn main() {}\n").await;
        let script = blob_of(&s.state, b"#!/bin/sh\necho hi\n").await;
        let link_target = blob_of(&s.state, b"README.md").await;
        let sub = tree_of(
            &s.state,
            TreeEntries(vec![
                TreeEntry {
                    name: "main.rs".to_string(),
                    kind: EntryKind::Blob,
                    id: main.clone(),
                },
                TreeEntry {
                    name: "link.txt".to_string(),
                    kind: EntryKind::Symlink,
                    id: link_target.clone(),
                },
            ]),
        )
        .await;
        let id = seed(
            &s.state,
            TreeEntries(vec![
                TreeEntry {
                    name: "docs/guide.md".to_string(),
                    kind: EntryKind::Blob,
                    id: readme.clone(),
                },
                TreeEntry {
                    name: "run.sh".to_string(),
                    kind: EntryKind::Executable,
                    id: script.clone(),
                },
                TreeEntry {
                    name: "README.md".to_string(),
                    kind: EntryKind::Blob,
                    id: readme.clone(),
                },
                TreeEntry {
                    name: "src".to_string(),
                    kind: EntryKind::Tree,
                    id: sub.clone(),
                },
            ]),
            1000,
        )
        .await;
        // only the mirror form exists: the pull must fall back to it
        push_ref(&s.state, "mirror/hed-rsoc-platform/master", &id).await;

        let root = s.tmp.path().join("root");
        let outcome = pull_from_server(&root, &s.base, TOKEN, "hed-rsoc-platform", "master")
            .await
            .unwrap();
        assert_eq!(outcome.snapshot_id, id.0);
        assert_eq!(outcome.ref_name, "mirror/hed-rsoc-platform/master");
        assert_eq!(outcome.files_written, 5);
        assert_eq!(
            outcome.bytes_written,
            (2 * b"# readme\n".len()
                + b"fn main() {}\n".len()
                + b"#!/bin/sh\necho hi\n".len()
                + b"README.md".len()) as u64
        );

        assert_eq!(
            std::fs::read(root.join("README.md")).unwrap(),
            b"# readme\n"
        );
        assert_eq!(
            std::fs::read(root.join("docs/guide.md")).unwrap(),
            b"# readme\n"
        );
        assert_eq!(
            std::fs::read(root.join("src/main.rs")).unwrap(),
            b"fn main() {}\n"
        );
        assert_eq!(
            std::fs::read(root.join("run.sh")).unwrap(),
            b"#!/bin/sh\necho hi\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(root.join("run.sh"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0o111, "executable bit must survive the pull");
            assert_eq!(
                std::fs::read_link(root.join("src/link.txt")).unwrap(),
                Path::new("README.md")
            );
        }

        // The snapshot is addressable locally and both heads point at it.
        let repo = Repository::open(&root).unwrap();
        let ws = repo
            .workspace_manager()
            .unwrap()
            .get("default")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ws.head, id);
        assert_eq!(
            repo.ref_store().unwrap().get("HEAD").await.unwrap(),
            Some(id.clone())
        );
        let record = repo.snapshot_store().unwrap().get(&id).await.unwrap();
        let local = repo.object_store().unwrap();
        // The root tree is stored verbatim (same hash as on the server) and
        // every nested object resolves locally.
        let root_tree = local
            .get_tree(&TreeId(record.tree_hash.clone()))
            .await
            .unwrap();
        let mut names: Vec<String> = root_tree.0.iter().map(|e| e.name.clone()).collect();
        names.sort();
        assert_eq!(names, ["README.md", "docs/guide.md", "run.sh", "src"]);
        assert_eq!(
            local.get_tree(&TreeId(sub.clone())).await.unwrap().0.len(),
            2
        );
        assert!(local.get_blob(&BlobId(main.clone())).await.is_ok());
        drop(local);
        drop(repo);

        // A second pull is idempotent (objects already local, same outcome).
        let again = pull_from_server(&root, &s.base, TOKEN, "hed-rsoc-platform", "master")
            .await
            .unwrap();
        assert_eq!(again, outcome);
    }

    /// S1-1 / B7 pin: a subtree referenced from two directories must materialize
    /// in both. Hash-only de-duplication silently dropped the second one.
    #[tokio::test]
    async fn pull_materializes_a_shared_subtree_under_every_referencing_path() {
        let s = spawn().await;
        let body = blob_of(&s.state, b"shared\n").await;
        let shared = tree_of(
            &s.state,
            TreeEntries(vec![TreeEntry {
                name: "f.txt".to_string(),
                kind: EntryKind::Blob,
                id: body.clone(),
            }]),
        )
        .await;
        let id = seed(
            &s.state,
            TreeEntries(vec![
                TreeEntry {
                    name: "a".to_string(),
                    kind: EntryKind::Tree,
                    id: shared.clone(),
                },
                TreeEntry {
                    name: "b".to_string(),
                    kind: EntryKind::Tree,
                    id: shared.clone(),
                },
            ]),
            1000,
        )
        .await;
        push_ref(&s.state, "hed/master", &id).await;

        let root = s.tmp.path().join("root");
        let outcome = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap();
        assert_eq!(outcome.files_written, 2);
        assert_eq!(std::fs::read(root.join("a/f.txt")).unwrap(), b"shared\n");
        assert_eq!(std::fs::read(root.join("b/f.txt")).unwrap(), b"shared\n");
    }

    /// Three identical directories and two empty ones: the repeated subtrees all
    /// materialize, the empty ones produce no directory (git parity), and a
    /// re-run converges.
    #[tokio::test]
    async fn pull_materializes_repeated_subtrees_and_skips_empty_ones() {
        let s = spawn().await;
        let body = blob_of(&s.state, b"x\n").await;
        let shared = tree_of(
            &s.state,
            TreeEntries(vec![TreeEntry {
                name: "f.txt".to_string(),
                kind: EntryKind::Blob,
                id: body.clone(),
            }]),
        )
        .await;
        let empty = tree_of(&s.state, TreeEntries::new()).await;
        let mut entries = Vec::new();
        for name in ["a", "b", "c"] {
            entries.push(TreeEntry {
                name: name.to_string(),
                kind: EntryKind::Tree,
                id: shared.clone(),
            });
        }
        for name in ["empty1", "empty2"] {
            entries.push(TreeEntry {
                name: name.to_string(),
                kind: EntryKind::Tree,
                id: empty.clone(),
            });
        }
        let id = seed(&s.state, TreeEntries(entries), 1000).await;
        push_ref(&s.state, "hed/master", &id).await;

        let root = s.tmp.path().join("root");
        let outcome = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap();
        assert_eq!(outcome.files_written, 3);
        for name in ["a", "b", "c"] {
            assert_eq!(
                std::fs::read(root.join(format!("{name}/f.txt"))).unwrap(),
                b"x\n",
                "{name}/f.txt missing"
            );
        }
        assert!(
            !root.join("empty1").exists(),
            "empty trees create no directory"
        );
        assert!(!root.join("empty2").exists());

        // Re-running converges to the same result.
        let again = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap();
        assert_eq!(again, outcome);
        assert_eq!(std::fs::read(root.join("c/f.txt")).unwrap(), b"x\n");
    }

    // ---- path safety ----

    #[tokio::test]
    async fn pull_rejects_entries_with_dot_dot_components_before_writing_anything() {
        let s = spawn().await;
        let id = seed_flat(
            &s.state,
            &[
                ("../evil.txt", b"escaped", EntryKind::Blob),
                ("keep.txt", b"k", EntryKind::Blob),
            ],
            1000,
        )
        .await;
        push_ref(&s.state, "hed/master", &id).await;
        let root = s.tmp.path().join("root");
        let err = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("refusing tree entry path"), "{err}");
        assert!(!s.tmp.path().join("evil.txt").exists());
        assert!(
            !root.join("keep.txt").exists(),
            "nothing is written when any entry is refused"
        );
    }

    /// B4 pin: a `..` that still names a location INSIDE the root must be
    /// refused for having a `..` component, not merely for escaping.
    #[tokio::test]
    async fn pull_refuses_in_root_dot_dot_components() {
        for entry in ["x/../.noa/config", "docs/../README.md"] {
            let s = spawn().await;
            let flat = seed_flat(
                &s.state,
                &[
                    (entry, b"pwned\n", EntryKind::Blob),
                    ("keep.txt", b"k", EntryKind::Blob),
                ],
                2000,
            )
            .await;
            push_ref(&s.state, "hed/master", &flat).await;
            let root = s.tmp.path().join("root");
            Repository::init(&root).unwrap();
            let config_before = std::fs::read(root.join(".noa/config")).unwrap();
            let err = NoaServerBackend::new(&s.base, TOKEN)
                .unwrap()
                .pull_into(&root, "hed", "master")
                .await
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("contains a . or .. component")
                    || err.contains("has a raw . or .. segment"),
                "{entry} -> {err}"
            );
            assert_eq!(
                std::fs::read(root.join(".noa/config")).unwrap(),
                config_before,
                "{entry} overwrote the config"
            );
            assert!(!root.join("keep.txt").exists(), "{entry}: nothing written");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pull_rejects_entries_routed_outside_through_a_symlinked_directory() {
        let s = spawn().await;
        let id = seed_flat(
            &s.state,
            &[("link/evil.txt", b"escaped", EntryKind::Blob)],
            1000,
        )
        .await;
        push_ref(&s.state, "hed/master", &id).await;
        let root = s.tmp.path().join("root");
        let outside = s.tmp.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();

        let err = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("resolves outside the workspace root"), "{err}");
        assert!(!outside.join("evil.txt").exists());
        assert!(
            std::fs::symlink_metadata(root.join("link"))
                .unwrap()
                .file_type()
                .is_symlink(),
            "the pre-existing link must be left alone"
        );
    }

    #[tokio::test]
    async fn pull_never_writes_inside_the_noa_directory() {
        let s = spawn().await;
        let id = seed_flat(
            &s.state,
            &[(".noa/config", b"name = \"pwned\"\n", EntryKind::Blob)],
            1000,
        )
        .await;
        push_ref(&s.state, "hed/master", &id).await;
        let root = s.tmp.path().join("root");
        let err = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("'.noa' is reserved"), "{err}");
        // The repository initialized before the refusal is intact.
        assert_eq!(Repository::open(&root).unwrap().config.name, "default");
    }

    /// B8 pin: the reserved-name rule applies at EVERY depth, not just the
    /// first component (a planted `sub/.git/config` is a code-exec vector).
    #[tokio::test]
    async fn pull_refuses_nested_git_and_noa_directories() {
        for entry in [
            "sub/.git/config",
            "sub/.noa/config",
            "a/b/.git/hooks/pre-commit",
            // S1-3 pin: case-folded and trailing-dot/space spellings that
            // APFS/NTFS would resolve to `.git` / `.noa`.
            ".GIT/config",
            ".Git/config",
            ".NOA/config",
            ".git./config",
            ".git /config",
            "sub/.GIT/config",
        ] {
            let s = spawn().await;
            let id = seed_flat(&s.state, &[(entry, b"[core]\n", EntryKind::Blob)], 1000).await;
            push_ref(&s.state, "hed/master", &id).await;
            let root = s.tmp.path().join("root");
            let err = NoaServerBackend::new(&s.base, TOKEN)
                .unwrap()
                .pull_into(&root, "hed", "master")
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("is reserved"), "{entry} -> {err}");
            assert!(!root.join(entry).exists(), "{entry} was written after all");
        }
    }

    /// A NUL byte in a name is refused during planning, not left to die in
    /// `fs::write` after earlier files landed.
    #[tokio::test]
    async fn pull_refuses_a_nul_byte_in_a_name_during_planning() {
        let err = resolve_entry_path(&Secret(TOKEN.to_string()), Path::new("/tmp"), "a\0b.txt")
            .unwrap_err()
            .to_string();
        assert!(err.contains("NUL byte"), "{err}");
    }

    // ---- HEAD stays put when a pull fails ----

    /// B3 pin: advance_head runs strictly last, so a pull that fails while
    /// fetching objects leaves HEAD, the workspace head and the snapshot
    /// store untouched.
    #[tokio::test]
    async fn a_failed_pull_leaves_head_and_the_workspace_head_unchanged() {
        let s = spawn().await;
        // First, a good pull that sets HEAD.
        let good = seed_flat(&s.state, &[("ok.txt", b"ok", EntryKind::Blob)], 1000).await;
        push_ref(&s.state, "hed/master", &good).await;
        let root = s.tmp.path().join("root");
        let backend = NoaServerBackend::new(&s.base, TOKEN).unwrap();
        let first = backend.pull_into(&root, "hed", "master").await.unwrap();
        assert_eq!(first.snapshot_id, good.0);

        // Then a ref pointing at a snapshot whose tree is missing on the
        // server: the object fetch fails after ref and record resolution.
        let broken_id = SnapshotId(hex64(0x5a));
        store_snapshot(&s.state, &broken_id, &"0".repeat(64), 2000).await;
        // The stored record must be self-consistent for the pull to reach
        // the fetch; recompute what the server would have produced.
        let consistent = SnapshotId({
            let expected = crate::snapshot::content_addressed_snapshot_id_with_ts(
                &"0".repeat(64),
                &[],
                "default",
                "test",
                "seed",
                2000,
            );
            expected.0
        });
        store_snapshot(&s.state, &consistent, &"0".repeat(64), 2000).await;
        assert!(s
            .state
            .ref_store()
            .unwrap()
            .cas("hed/master", Some(&good), &consistent)
            .await
            .unwrap());

        let err = backend
            .pull_into(&root, "hed", "master")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("tree") || err.contains("404"), "{err}");

        let repo = Repository::open(&root).unwrap();
        assert_eq!(
            repo.ref_store().unwrap().get("HEAD").await.unwrap(),
            Some(good.clone()),
            "HEAD must still be the last good snapshot"
        );
        assert_eq!(
            repo.workspace_manager()
                .unwrap()
                .get("default")
                .await
                .unwrap()
                .unwrap()
                .head,
            good.clone()
        );
        assert!(
            repo.snapshot_store()
                .unwrap()
                .get(&consistent)
                .await
                .is_err(),
            "the failed snapshot must not be stored"
        );
    }

    /// A write that fails midway takes back what this pull wrote.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_write_rolls_back_the_files_this_pull_wrote() {
        let s = spawn().await;
        // `zzz` is a FILE in the tree, but a directory already exists at
        // that path locally, so writing `zzz/inner.txt` fails at create_dir.
        let inner = blob_of(&s.state, b"inner").await;
        let first = blob_of(&s.state, b"first").await;
        let id = seed(
            &s.state,
            TreeEntries(vec![
                TreeEntry {
                    name: "aaa.txt".to_string(),
                    kind: EntryKind::Blob,
                    id: first.clone(),
                },
                TreeEntry {
                    name: "zzz/inner.txt".to_string(),
                    kind: EntryKind::Blob,
                    id: inner.clone(),
                },
            ]),
            1000,
        )
        .await;
        push_ref(&s.state, "hed/master", &id).await;
        let root = s.tmp.path().join("root");
        std::fs::create_dir_all(root.join("zzz")).unwrap();
        // Make `zzz/inner.txt` impossible to write: a directory sits there.
        std::fs::create_dir_all(root.join("zzz/inner.txt")).unwrap();

        let err = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("writing"), "error must name the path: {err}");
        assert!(
            !root.join("aaa.txt").exists(),
            "aaa.txt was journalled and must be rolled back"
        );
        let repo = Repository::open(&root).unwrap();
        assert!(
            repo.ref_store()
                .unwrap()
                .get("HEAD")
                .await
                .unwrap()
                .is_none(),
            "a failed pull must not move HEAD"
        );
    }

    // ---- snapshot record integrity ----

    /// A record whose id does not match its content is refused (the server
    /// enforces the same invariant on create).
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
        let root = s.tmp.path().join("root");
        Repository::init(&root).unwrap();
        let err = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("does not match its content"), "{err}");
        let repo = Repository::open(&root).unwrap();
        assert!(repo.snapshot_store().unwrap().get(&forged).await.is_err());
        assert!(repo
            .ref_store()
            .unwrap()
            .get("HEAD")
            .await
            .unwrap()
            .is_none());
    }

    // ---- token redaction ----

    #[tokio::test]
    async fn error_text_never_contains_the_token() {
        const WRONG: &str = "wrong-token-0123456789abcdef";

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
    async fn a_failed_pull_restores_pre_existing_files_and_dirs() {
        let s = spawn().await;
        let id = seed_flat(
            &s.state,
            &[
                ("a.txt", b"new a", EntryKind::Blob),
                ("m.txt", b"new m", EntryKind::Blob),
                ("newfile.txt", b"new", EntryKind::Blob),
                ("zzz.txt", b"blocked", EntryKind::Blob),
            ],
            1000,
        )
        .await;
        push_ref(&s.state, "hed/master", &id).await;
        let root = s.tmp.path().join("root");
        Repository::init(&root).unwrap();
        std::fs::write(root.join("a.txt"), b"PRECIOUS USER DATA").unwrap();
        std::fs::write(root.join("m.txt"), b"PRECIOUS MIDDLE").unwrap();
        std::fs::create_dir(root.join("emptydir")).unwrap();
        std::fs::create_dir(root.join("zzz.txt")).unwrap(); // blocker: dir at leaf

        let err = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("refusing to write over directory"), "{err}");
        assert_eq!(
            std::fs::read(root.join("a.txt")).unwrap(),
            b"PRECIOUS USER DATA",
            "an earlier pre-existing file must come back byte-identical"
        );
        assert_eq!(
            std::fs::read(root.join("m.txt")).unwrap(),
            b"PRECIOUS MIDDLE",
            "a later pre-existing file must come back byte-identical"
        );
        assert!(
            !root.join("newfile.txt").exists(),
            "a file this pull created must be removed"
        );
        assert!(
            root.join("emptydir").is_dir(),
            "pre-existing empty dir survives"
        );
        assert!(root.join("zzz.txt").is_dir(), "the blocking dir survives");
    }

    /// The failing path itself is a pre-existing file in a read-only directory:
    /// it must be left intact, never truncated by a partial write.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_failing_path_itself_is_never_truncated() {
        use std::os::unix::fs::PermissionsExt;
        let s = spawn().await;
        let id = seed_flat(&s.state, &[("ro/file.txt", b"NEW", EntryKind::Blob)], 1000).await;
        push_ref(&s.state, "hed/master", &id).await;
        let root = s.tmp.path().join("root");
        Repository::init(&root).unwrap();
        std::fs::create_dir(root.join("ro")).unwrap();
        std::fs::write(root.join("ro/file.txt"), b"KEEP").unwrap();
        std::fs::set_permissions(root.join("ro"), std::fs::Permissions::from_mode(0o555)).unwrap();

        let err = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("writing"), "{err}");
        assert_eq!(
            std::fs::read(root.join("ro/file.txt")).unwrap(),
            b"KEEP",
            "the failing path must not be truncated"
        );
        std::fs::set_permissions(root.join("ro"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A failed pull restores a pre-existing symlink (nothing is deleted).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_pull_restores_a_pre_existing_symlink() {
        let s = spawn().await;
        let id = seed_flat(
            &s.state,
            &[
                ("aaa.txt", b"new a", EntryKind::Blob),
                ("zzz.txt", b"blocked", EntryKind::Blob),
            ],
            1000,
        )
        .await;
        push_ref(&s.state, "hed/master", &id).await;
        let root = s.tmp.path().join("root");
        Repository::init(&root).unwrap();
        std::fs::write(root.join("real.txt"), b"REAL").unwrap();
        std::os::unix::fs::symlink("real.txt", root.join("aaa.txt")).unwrap();
        std::fs::create_dir(root.join("zzz.txt")).unwrap();

        let err = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("symlink"), "{err}");
        assert_eq!(
            std::fs::read_link(root.join("aaa.txt")).unwrap(),
            Path::new("real.txt"),
            "the pre-existing symlink must survive"
        );
    }

    // ---- S1-5 / S1-7: symlink conflicts are refused, never followed or removed ----

    /// A pre-existing in-root symlink on the path is refused (the link would
    /// otherwise be replaced by a real directory).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_pre_existing_in_root_symlink_obstacle_is_refused() {
        let s = spawn().await;
        let id = seed_flat(&s.state, &[("link/f.txt", b"x", EntryKind::Blob)], 1000).await;
        push_ref(&s.state, "hed/master", &id).await;
        let root = s.tmp.path().join("root");
        Repository::init(&root).unwrap();
        std::fs::create_dir(root.join("real")).unwrap();
        std::os::unix::fs::symlink("real", root.join("link")).unwrap();

        let err = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap_err();
        let err = format!("{err:#}");
        assert!(
            err.contains("refusing to write through the symlink"),
            "{err}"
        );
        assert_eq!(
            std::fs::read_link(root.join("link")).unwrap(),
            Path::new("real")
        );
    }

    /// P2: a pre-existing leaf symlink pointing outside the root must never be
    /// followed by the write.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_pre_existing_leaf_symlink_is_not_followed() {
        let s = spawn().await;
        let id = seed_flat(&s.state, &[("a.txt", b"NEW", EntryKind::Blob)], 1000).await;
        push_ref(&s.state, "hed/master", &id).await;
        let root = s.tmp.path().join("root");
        let outside = s.tmp.path().join("outside");
        Repository::init(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret"), b"OUTSIDE SECRET").unwrap();
        std::os::unix::fs::symlink(outside.join("secret"), root.join("a.txt")).unwrap();

        let err = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap_err();
        let err = format!("{err:#}");
        assert!(
            err.contains("refusing to replace the existing symlink"),
            "{err}"
        );
        assert_eq!(
            std::fs::read(outside.join("secret")).unwrap(),
            b"OUTSIDE SECRET",
            "the link target must not be written"
        );
    }

    /// P1: a symlink the pull itself planted (`link`) must not let a later
    /// entry (`link/evil.txt`) write outside the root.
    #[cfg(unix)]
    #[tokio::test]
    async fn pull_detects_a_symlink_planted_by_its_own_earlier_entry() {
        let s = spawn().await;
        let outside = s.tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let target = outside.to_string_lossy().into_owned();
        let link_blob = blob_of(&s.state, target.as_bytes()).await;
        let evil_blob = blob_of(&s.state, b"escaped!").await;
        let id = seed(
            &s.state,
            TreeEntries(vec![
                TreeEntry {
                    name: "link".to_string(),
                    kind: EntryKind::Symlink,
                    id: link_blob.clone(),
                },
                TreeEntry {
                    name: "link/evil.txt".to_string(),
                    kind: EntryKind::Blob,
                    id: evil_blob.clone(),
                },
            ]),
            1000,
        )
        .await;
        push_ref(&s.state, "hed/master", &id).await;
        let root = s.tmp.path().join("root");
        let err = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap_err();
        let err = format!("{err:#}");
        assert!(
            err.contains("refusing to write through the symlink"),
            "{err}"
        );
        assert!(
            !outside.join("evil.txt").exists(),
            "nothing may land outside the workspace root"
        );
        assert!(
            !root.join("link").exists(),
            "the planted link is rolled back"
        );
    }

    /// A successful pull leaves pre-existing files, an empty dir and a symlink
    /// that the snapshot does not mention exactly as they were.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_successful_pull_leaves_unrelated_files_and_links_alone() {
        let s = spawn().await;
        let id = seed_flat(&s.state, &[("other.txt", b"x", EntryKind::Blob)], 1000).await;
        push_ref(&s.state, "hed/master", &id).await;
        let root = s.tmp.path().join("root");
        Repository::init(&root).unwrap();
        std::fs::write(root.join("real.txt"), b"REAL").unwrap();
        std::fs::create_dir(root.join("userdir")).unwrap();
        std::os::unix::fs::symlink("real.txt", root.join("userlink")).unwrap();
        let outcome = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap();
        assert_eq!(outcome.files_written, 1);
        assert_eq!(std::fs::read(root.join("real.txt")).unwrap(), b"REAL");
        assert!(root.join("userdir").is_dir());
        assert_eq!(
            std::fs::read_link(root.join("userlink")).unwrap(),
            Path::new("real.txt")
        );
    }

    // ---- S0-2: a hostile Location cannot leak the bearer ----

    /// A 3xx whose Location header echoes the bearer must not put it into the
    /// error text — the whole message goes through the redaction choke point.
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
        assert!(err.contains("tree nesting exceeds"), "{err}");
        assert!(
            err.contains('…'),
            "the long prefix must be shortened: {err}"
        );
        assert!(err.len() < 300, "message must stay short: {err}");
    }

    /// S1-4 pin, end to end: a tree chain deeper than MAX_TREE_DEPTH is
    /// refused with a clear error instead of being truncated.
    #[tokio::test]
    async fn a_tree_deeper_than_max_tree_depth_is_refused() {
        let s = spawn().await;
        let leaf = blob_of(&s.state, b"deep\n").await;
        let mut hash = tree_of(
            &s.state,
            TreeEntries(vec![TreeEntry {
                name: "f.txt".to_string(),
                kind: EntryKind::Blob,
                id: leaf.clone(),
            }]),
        )
        .await;
        for _ in 0..MAX_TREE_DEPTH {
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
        let root = s.tmp.path().join("root");
        let err = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("tree nesting exceeds"), "{err}");
        assert!(err.contains('…'), "the prefix must be shortened: {err}");
    }

    // ---- S1-6: the streaming cap (no Content-Length) ----

    /// A chunked response with no Content-Length is cut off while streaming.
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
        let err = backend.fetch_blob(&store, &hash).await.unwrap_err();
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
    async fn pull_refuses_a_duplicate_target_path() {
        let s = spawn().await;
        let body = blob_of(&s.state, b"x\n").await;
        let sub = tree_of(
            &s.state,
            TreeEntries(vec![TreeEntry {
                name: "f.txt".to_string(),
                kind: EntryKind::Blob,
                id: body.clone(),
            }]),
        )
        .await;
        let id = seed(
            &s.state,
            TreeEntries(vec![
                TreeEntry {
                    name: "inner".to_string(),
                    kind: EntryKind::Tree,
                    id: sub.clone(),
                },
                TreeEntry {
                    name: "inner/f.txt".to_string(),
                    kind: EntryKind::Blob,
                    id: body.clone(),
                },
            ]),
            1000,
        )
        .await;
        push_ref(&s.state, "hed/master", &id).await;
        let root = s.tmp.path().join("root");
        let err = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("duplicate target path"), "{err}");
        assert!(!root.join("inner/f.txt").exists(), "nothing written");
    }

    // ---- S2-13: the empty-snapshot sentinel ----

    /// A ref pointing at `noa_empty` skips the snapshot scan entirely and sets
    /// both heads to the sentinel without writing anything.
    #[tokio::test]
    async fn pull_of_an_empty_snapshot_ref_skips_the_scan() {
        let stub = spawn_router(
            axum::Router::new()
                .route(
                    "/api/v1/refs",
                    axum::routing::get(|| async {
                        axum::Json(serde_json::json!([{
                            "name": "hed/master",
                            "id": "noa_empty"
                        }]))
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
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path().join("root");
        let outcome = NoaServerBackend::new(&stub, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap();
        assert_eq!(outcome.snapshot_id, "noa_empty");
        assert_eq!(outcome.files_written, 0);
        assert_eq!(outcome.bytes_written, 0);
        let repo = Repository::open(&root).unwrap();
        assert_eq!(
            repo.ref_store()
                .unwrap()
                .get("HEAD")
                .await
                .unwrap()
                .unwrap()
                .0,
            "noa_empty"
        );
        assert_eq!(
            repo.workspace_manager()
                .unwrap()
                .get("default")
                .await
                .unwrap()
                .unwrap()
                .head
                .0,
            "noa_empty"
        );
    }

    /// S3: a raw `.` segment is refused too (Path::components hides it).
    #[tokio::test]
    async fn pull_refuses_an_interior_dot_segment() {
        let err = resolve_entry_path(&Secret(TOKEN.to_string()), Path::new("/tmp"), "a/./b.txt")
            .unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("has a raw . or .. segment"), "{err}");
        // The all-Normal component check is the SECOND guard for this shape;
        // `a/./b.txt` never reaches it because the raw check above fires first.
        let dotted = resolve_entry_path(
            &Secret(TOKEN.to_string()),
            Path::new("/tmp"),
            "x/../.noa/config",
        );
        assert!(dotted.is_err());
    }

    // ---- R3 S0-1: the bearer cannot ride out through server-controlled strings ----

    /// Each of these has the server echo the bearer inside a field the client
    /// interpolates into an error. Redaction is structural (`err()` plus the
    /// boundary), so none may show the token.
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
        let e = resolve_entry_path(&Secret(V.to_string()), Path::new("/tmp"), &evil).unwrap_err();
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
        let root = s.tmp.path().join("root");
        let started = std::time::Instant::now();
        let e = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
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
    async fn a_large_overwritten_file_is_restored_from_the_spill() {
        let s = spawn().await;
        let id = seed_flat(
            &s.state,
            &[
                ("big.bin", b"new", EntryKind::Blob),
                ("zzz", b"blocked", EntryKind::Blob),
            ],
            1000,
        )
        .await;
        push_ref(&s.state, "hed/master", &id).await;
        let root = s.tmp.path().join("root");
        Repository::init(&root).unwrap();
        // 64 MiB of distinguishable content.
        let big: Vec<u8> = (0..(64u32 * 1024 * 1024))
            .map(|i| (i % 251) as u8)
            .collect();
        std::fs::write(root.join("big.bin"), &big).unwrap();
        std::fs::create_dir(root.join("zzz")).unwrap();
        let e = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap_err();
        assert!(format!("{e:#}").contains("refusing to write over"), "{e:#}");
        let restored = std::fs::read(root.join("big.bin")).unwrap();
        assert_eq!(restored.len(), big.len(), "the large file came back whole");
        assert_eq!(restored, big, "byte-identical");
    }

    /// NB1 pin: a pre-existing 0o751 file gets its mode back after rollback.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_pull_restores_the_file_mode() {
        use std::os::unix::fs::PermissionsExt;
        let s = spawn().await;
        let id = seed_flat(
            &s.state,
            &[
                ("modey.sh", b"new", EntryKind::Blob),
                ("zzz", b"blocked", EntryKind::Blob),
            ],
            1000,
        )
        .await;
        push_ref(&s.state, "hed/master", &id).await;
        let root = s.tmp.path().join("root");
        Repository::init(&root).unwrap();
        std::fs::write(root.join("modey.sh"), b"OLD").unwrap();
        std::fs::set_permissions(
            root.join("modey.sh"),
            std::fs::Permissions::from_mode(0o751),
        )
        .unwrap();
        std::fs::create_dir(root.join("zzz")).unwrap();
        let _ = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap_err();
        assert_eq!(std::fs::read(root.join("modey.sh")).unwrap(), b"OLD");
        let mode = std::fs::metadata(root.join("modey.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o751, "mode must be restored");
    }

    /// T4 pin: a legal 250-byte entry name still writes (the temp name must not
    /// embed it and overflow NAME_MAX).
    #[tokio::test]
    async fn a_250_byte_entry_name_still_writes() {
        let s = spawn().await;
        let long = format!("{}.txt", "a".repeat(246));
        assert_eq!(long.len(), 250);
        let id = seed_flat(&s.state, &[(long.as_str(), b"ok", EntryKind::Blob)], 1000).await;
        push_ref(&s.state, "hed/master", &id).await;
        let root = s.tmp.path().join("root");
        let outcome = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap();
        assert_eq!(outcome.files_written, 1);
        assert_eq!(std::fs::read(root.join(&long)).unwrap(), b"ok");
    }

    /// T5 pin: a failure in the tail (snapshot store / head advance) also rolls
    /// the written files back.
    #[tokio::test]
    async fn a_tail_failure_rolls_the_workspace_back() {
        let s = spawn().await;
        let id = seed_flat(&s.state, &[("kept.txt", b"v", EntryKind::Blob)], 1000).await;
        push_ref(&s.state, "hed/master", &id).await;
        let root = s.tmp.path().join("root");
        // Occupy `.noa` with a regular FILE so the workspace initialisation in
        // the tail (which runs after the files are written) cannot proceed.
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".noa"), b"not a directory").unwrap();
        std::fs::write(root.join("kept.txt"), b"PRE-EXISTING").unwrap();
        let res = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await;
        assert!(res.is_err(), "a tail failure must surface");
        // The workspace file the failed pull would have written is gone, and the
        // pre-existing one is intact.
        assert_eq!(
            std::fs::read(root.join("kept.txt")).unwrap(),
            b"PRE-EXISTING"
        );
    }

    /// S2-9 pin: a path-refused pull may already have initialised `.noa/`, but
    /// writes no workspace file.
    #[tokio::test]
    async fn a_refused_pull_initialises_noa_but_writes_no_workspace_file() {
        let s = spawn().await;
        let id = seed_flat(
            &s.state,
            &[
                ("../evil.txt", b"x", EntryKind::Blob),
                ("good.txt", b"g", EntryKind::Blob),
            ],
            1000,
        )
        .await;
        push_ref(&s.state, "hed/master", &id).await;
        let root = s.tmp.path().join("root");
        let e = NoaServerBackend::new(&s.base, TOKEN)
            .unwrap()
            .pull_into(&root, "hed", "master")
            .await
            .unwrap_err();
        assert!(
            format!("{e:#}").contains("refusing tree entry path"),
            "{e:#}"
        );
        assert!(root.join(".noa").is_dir(), ".noa/ may already exist");
        assert!(!root.join("good.txt").exists(), "no workspace file written");
    }
}
