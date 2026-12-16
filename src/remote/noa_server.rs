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

use async_trait::async_trait;
use base64::Engine;
use serde::{de::DeserializeOwned, Deserialize};
use std::{
    collections::HashSet,
    ffi::OsString,
    fmt,
    path::{Component, Path, PathBuf},
};

use crate::{
    error::{remote_err, Result},
    git::export::create_symlink,
    object::{
        sha256_hex, BlobId, EntryKind, ObjectStore, RedbObjectStore, TreeEntries, TreeEntry, TreeId,
    },
    refs::RefStore,
    remote::{FetchResult, FetchSpec, PushResult, PushSpec, RemoteBackend, RemoteRef},
    repo::Repository,
    snapshot::{Snapshot, SnapshotId, SnapshotStore},
};

/// Protocol name reported by [`RemoteBackend::protocol`].
pub const PROTOCOL: &str = "noa";

/// Snapshot-list page size used when resolving a ref to its snapshot.
pub const DEFAULT_PAGE_SIZE: usize = 200;
/// Upper bound on snapshot-list pages scanned before giving up.
pub const DEFAULT_MAX_PAGES: usize = 200;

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

/// Normalizes a server base URL: http(s) only, no userinfo, no trailing slash.
fn normalize_base_url(base: &str) -> Result<String> {
    let parsed = reqwest::Url::parse(base.trim())
        .map_err(|e| remote_err(PROTOCOL, format!("invalid server URL {base:?}: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(remote_err(
            PROTOCOL,
            format!("invalid server URL {base:?}: scheme must be http or https"),
        ));
    }
    let path = parsed.path().trim_end_matches('/');
    Ok(format!("{}{path}", parsed.origin().ascii_serialization()))
}

/// Accepts exactly the id shape the server routes on (64 lowercase hex).
fn validate_hash_id(hash: &str) -> Result<&str> {
    if hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        Ok(hash)
    } else {
        Err(remote_err(
            PROTOCOL,
            format!("invalid object id {hash:?}: expected 64 lowercase hex characters"),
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
/// The error names both forms when neither exists.
pub fn select_ref(refs: &[RemoteRef], repo: &str, branch: &str) -> Result<RemoteRef> {
    let manual = format!("{repo}/{branch}");
    let mirror = format!("mirror/{manual}");
    find_named(refs, &manual, &mirror).cloned().ok_or_else(|| {
        remote_err(
            PROTOCOL,
            format!(
                "no ref for {repo}/{branch} on server: neither '{manual}' nor '{mirror}' exists among {} refs",
                refs.len()
            ),
        )
    })
}

/// Splits a noa remote URL into `(server base, repo, branch)`.
///
/// The URL is `<server base>/<repo>/<branch...>`: the first path segment
/// names the repository and everything after it is the branch (branches may
/// contain `/`). `http://127.0.0.1:3016/hed-rsoc-platform/master` therefore
/// yields base `http://127.0.0.1:3016`, repo `hed-rsoc-platform`, branch
/// `master`; `.../mirror/arona/pr/9` yields repo `mirror`, branch `arona/pr/9`,
/// which the exact-name selection resolves as-is.
pub fn split_remote_url(url: &str) -> Result<(String, String, String)> {
    let parsed = reqwest::Url::parse(url.trim())
        .map_err(|e| remote_err(PROTOCOL, format!("invalid noa remote URL {url:?}: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(remote_err(
            PROTOCOL,
            format!("invalid noa remote URL {url:?}: scheme must be http or https"),
        ));
    }
    let segments: Vec<&str> = parsed
        .path_segments()
        .map(|s| s.filter(|seg| !seg.is_empty()).collect())
        .unwrap_or_default();
    if segments.len() < 2 {
        return Err(remote_err(
            PROTOCOL,
            format!(
                "noa remote URL {url:?} must be <server base>/<repo>/<branch>, e.g. http://127.0.0.1:3016/hed-rsoc-platform/master"
            ),
        ));
    }
    let base = normalize_base_url(&parsed.origin().ascii_serialization())?;
    Ok((base, segments[0].to_string(), segments[1..].join("/")))
}

impl NoaServerBackend {
    /// Creates a backend for `base_url` (e.g. `http://127.0.0.1:3016`),
    /// authenticating every request with `token` as a bearer. The token is
    /// never rendered by `Debug` nor included in error text.
    pub fn new(base_url: &str, token: &str) -> Result<Self> {
        let base = normalize_base_url(base_url)?;
        // TLS needs a rustls CryptoProvider; when no process default is
        // installed reqwest falls back to ring on its own, so nothing to do
        // here for library consumers that never run the `noa` binary.
        let client = reqwest::Client::builder()
            .build()
            .map_err(|e| remote_err(PROTOCOL, format!("failed to build HTTP client: {e}")))?;
        Ok(Self {
            base,
            token: Secret(token.to_string()),
            client,
            page_size: DEFAULT_PAGE_SIZE,
            max_pages: DEFAULT_MAX_PAGES,
        })
    }

    /// Overrides the snapshot-list scan geometry (page size and max pages).
    #[must_use]
    pub fn with_pagination(mut self, page_size: usize, max_pages: usize) -> Self {
        self.page_size = page_size.max(1);
        self.max_pages = max_pages.max(1);
        self
    }

    /// Server base URL this backend talks to.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base
    }

    async fn get_json<T: DeserializeOwned>(&self, base: &str, path: &str) -> Result<T> {
        let url = format!("{base}{path}");
        let resp = self
            .client
            .get(&url)
            .bearer_auth(self.token.as_str())
            .send()
            .await
            .map_err(|e| self.wrap("request failed", &e.to_string()))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(remote_err(
                PROTOCOL,
                format!("{status} from {url}: {}", self.token.redact(&body)),
            ));
        }
        resp.json::<T>()
            .await
            .map_err(|e| self.wrap("malformed JSON response", &e.to_string()))
    }

    /// Wraps a failure so the token can never ride out inside it.
    fn wrap(&self, what: &str, detail: &str) -> anyhow::Error {
        remote_err(PROTOCOL, format!("{what}: {}", self.token.redact(detail)))
    }

    /// Lists every ref the server knows (the list is global; `?repo=` is
    /// not a filter), each mapped to `RemoteRef { name, commit_hash = snapshot id }`.
    pub async fn refs(&self) -> Result<Vec<RemoteRef>> {
        self.list_refs_at(&self.base).await
    }

    async fn list_refs_at(&self, base: &str) -> Result<Vec<RemoteRef>> {
        let entries: Vec<RefEntry> = self.get_json(base, "/api/v1/refs").await?;
        Ok(entries
            .into_iter()
            .map(|e| RemoteRef {
                name: e.name,
                commit_hash: e.id,
            })
            .collect())
    }

    /// One page of the global snapshot list, newest first.
    pub async fn snapshots_page(&self, offset: usize) -> Result<Vec<Snapshot>> {
        self.get_json(
            &self.base,
            &format!("/api/v1/snapshots?limit={}&offset={offset}", self.page_size),
        )
        .await
    }

    /// Scans the snapshot list page by page until `id` shows up. The server
    /// has no point-lookup route, so this is the only way to resolve a ref
    /// to its snapshot record; the scan is bounded by `max_pages`.
    pub async fn find_snapshot(&self, id: &SnapshotId) -> Result<Snapshot> {
        let mut offset = 0usize;
        for _ in 0..self.max_pages {
            let page = self.snapshots_page(offset).await?;
            if let Some(found) = page.iter().find(|s| &s.id == id) {
                return Ok(found.clone());
            }
            if page.len() < self.page_size {
                break;
            }
            offset += page.len();
        }
        Err(remote_err(
            PROTOCOL,
            format!(
                "snapshot {id} not found on server (scanned up to {} pages of {})",
                self.max_pages, self.page_size
            ),
        ))
    }

    /// Fetches one tree by hash.
    pub async fn tree(&self, hash: &str) -> Result<TreeEntries> {
        let hash = validate_hash_id(hash)?;
        self.get_json(&self.base, &format!("/api/v1/tree/{hash}"))
            .await
    }

    /// Fetches one blob by hash.
    pub async fn blob(&self, hash: &str) -> Result<Vec<u8>> {
        let hash = validate_hash_id(hash)?;
        let body: BlobBody = self
            .get_json(&self.base, &format!("/api/v1/blob/{hash}"))
            .await?;
        base64::engine::general_purpose::STANDARD
            .decode(&body.content)
            .map_err(|e| remote_err(PROTOCOL, format!("blob {hash}: invalid base64: {e}")))
    }

    /// Materializes `repo`/`branch` into the workspace rooted at `root`;
    /// see [`pull_from_server`] for the algorithm and its guarantees.
    pub async fn pull_into(&self, root: &Path, repo: &str, branch: &str) -> Result<PullOutcome> {
        // (a) select the server ref
        let refs = self.refs().await?;
        let selected = select_ref(&refs, repo, branch)?;
        let snapshot_id = SnapshotId(selected.commit_hash.clone());
        let ref_name = selected.name.clone();

        // (b) resolve it to a snapshot record
        let snapshot = self.find_snapshot(&snapshot_id).await?;

        let repo_dir = open_or_init(root)?;
        let root_canon = root.canonicalize()?;

        // (c) fetch every object into the local store (hash-verified) and
        // collect the leaves to write
        let obj_store = repo_dir.object_store()?;
        let leaves = self.fetch_objects(&obj_store, &snapshot.tree_hash).await?;

        // Validate every path before the first write so a bad entry aborts
        // the pull with nothing materialized.
        let mut plan = Vec::with_capacity(leaves.len());
        for (rel, entry) in &leaves {
            let path = resolve_entry_path(&root_canon, rel)?;
            plan.push((path, entry));
        }

        let mut files_written = 0u64;
        let mut bytes_written = 0u64;
        for (path, entry) in plan {
            if let Some(bytes) = write_leaf(&obj_store, &root_canon, &path, entry).await? {
                files_written += 1;
                bytes_written += bytes;
            }
        }

        // The snapshot record makes the tree addressable by id locally.
        repo_dir.snapshot_store()?.store(&snapshot).await?;

        // (d) advance HEAD and the default workspace head
        advance_head(&repo_dir, &snapshot.id).await?;

        // (e) report
        Ok(PullOutcome {
            snapshot_id: snapshot.id.0,
            ref_name,
            files_written,
            bytes_written,
        })
    }

    /// Walks the tree DAG rooted at `root_tree`, fetching each tree and
    /// blob into `store` unless already present. Returns the non-tree
    /// entries with workdir-relative paths. Both server layouts are
    /// handled: nested `Tree` entries (snapshot engine) and flat names that
    /// already contain `/` (git import).
    async fn fetch_objects(
        &self,
        store: &RedbObjectStore,
        root_tree: &str,
    ) -> Result<Vec<(String, TreeEntry)>> {
        let mut leaves = Vec::new();
        let mut seen_trees = HashSet::new();
        let mut seen_blobs = HashSet::new();
        let mut pending = vec![(String::new(), root_tree.to_string())];
        while let Some((prefix, hash)) = pending.pop() {
            if !seen_trees.insert(hash.clone()) {
                continue;
            }
            for mut entry in self.fetch_tree(store, &hash).await?.0 {
                if !prefix.is_empty() {
                    entry.name = format!("{prefix}/{}", entry.name);
                }
                match entry.kind {
                    EntryKind::Tree => pending.push((entry.name.clone(), entry.id.clone())),
                    EntryKind::Gitlink => leaves.push((entry.name.clone(), entry)),
                    _ => {
                        if seen_blobs.insert(entry.id.clone()) {
                            self.fetch_blob(store, &entry.id).await?;
                        }
                        leaves.push((entry.name.clone(), entry));
                    }
                }
            }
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
            return Err(remote_err(
                PROTOCOL,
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
            return Err(remote_err(
                PROTOCOL,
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

    async fn push(&self, _url: &str, _specs: &[PushSpec]) -> Result<PushResult> {
        Err(remote_err(
            PROTOCOL,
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
                remote_err(
                    PROTOCOL,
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
        self.list_refs_at(&normalize_base_url(url)?).await
    }
}

/// Materializes the `branch` of `repo` as served by the noa-server at
/// `server_base` into the workspace rooted at `root`.
///
/// Steps: (a) select the server ref (exact `<repo>/<branch>`, else
/// `mirror/<repo>/<branch>`); (b) scan the paginated snapshot list for
/// the snapshot the ref points at; (c) recursively fetch every tree and
/// blob, store them in the local object store (hash-verified) and write
/// the files under `root`; (d) advance the local `HEAD` ref and the
/// `default` workspace head to the snapshot; (e) report what was written.
///
/// `root` is opened as a noa repository, or initialized as one when absent.
/// Existing files not present in the snapshot are left untouched (this is
/// a materialization, not a clean checkout); nothing is ever written inside
/// `.noa/` or `.git/`, and a tree entry that would escape `root` aborts
/// the pull before any file is written.
pub async fn pull_from_server(
    root: &Path,
    server_base: &str,
    token: &str,
    repo: &str,
    branch: &str,
) -> Result<PullOutcome> {
    NoaServerBackend::new(server_base, token)?
        .pull_into(root, repo, branch)
        .await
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
/// canonical). `.noa/` and `.git/` are reserved: a snapshot never writes
/// there. The final check resolves the nearest existing ancestor through
/// symlinks, so a link inside the root cannot redirect a write outside it.
fn resolve_entry_path(root: &Path, rel: &str) -> Result<PathBuf> {
    let rel_path = Path::new(rel);
    if rel.is_empty() || rel_path.is_absolute() {
        return Err(remote_err(
            PROTOCOL,
            format!("refusing tree entry path {rel:?}: not a relative path"),
        ));
    }
    let mut components = rel_path.components();
    if let Some(Component::Normal(first)) = components.next() {
        if first == ".noa" || first == ".git" {
            return Err(remote_err(
                PROTOCOL,
                format!(
                    "refusing tree entry path {rel:?}: first component '{}' is reserved",
                    first.to_string_lossy()
                ),
            ));
        }
    }
    if !rel_path
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(remote_err(
            PROTOCOL,
            format!("refusing tree entry path {rel:?}: contains a . or .. component"),
        ));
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
        remote_err(
            PROTOCOL,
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
        return Err(remote_err(
            PROTOCOL,
            format!("refusing tree entry path {rel:?}: resolves outside the workspace root"),
        ));
    }
    Ok(leaf)
}

/// Removes symlinks on the ancestor chain of `path` below `root`, so no
/// write passes through a stale link (the issue #72 precedent from the git
/// export lane). Regular files and directories are never touched.
fn remove_symlink_obstacles(root: &Path, path: &Path) {
    let mut current = path.parent().map(Path::to_path_buf);
    while let Some(dir) = current {
        if dir == root || !dir.starts_with(root) {
            break;
        }
        if let Ok(md) = std::fs::symlink_metadata(&dir) {
            if md.file_type().is_symlink() {
                let _ = std::fs::remove_file(&dir);
            }
        }
        current = dir.parent().map(Path::to_path_buf);
    }
}

/// Writes one non-tree entry from the local store; returns the bytes
/// written, or `None` for gitlinks (no noa object exists for them).
async fn write_leaf(
    store: &RedbObjectStore,
    root: &Path,
    path: &Path,
    entry: &TreeEntry,
) -> Result<Option<u64>> {
    let blob_id = BlobId(entry.id.clone());
    match entry.kind {
        EntryKind::Tree | EntryKind::Gitlink => Ok(None),
        EntryKind::Symlink => {
            let target = store.get_blob(&blob_id).await?;
            if let Some(parent) = path.parent() {
                remove_symlink_obstacles(root, path);
                std::fs::create_dir_all(parent)?;
            }
            let _ = std::fs::remove_file(path);
            if create_symlink(&target, path).is_err() {
                // Platform refused (no symlink privilege): store the target
                // bytes as a plain file, like core.symlinks=false.
                std::fs::write(path, &target)?;
            }
            Ok(Some(target.len() as u64))
        }
        EntryKind::Blob | EntryKind::Executable => {
            let content = store.get_blob(&blob_id).await?;
            if let Some(parent) = path.parent() {
                remove_symlink_obstacles(root, path);
                std::fs::create_dir_all(parent)?;
            }
            // The leaf itself may be a stale symlink from an older
            // snapshot; remove it so the write cannot pass through it.
            if let Ok(md) = std::fs::symlink_metadata(path) {
                if md.file_type().is_symlink() {
                    std::fs::remove_file(path)?;
                }
            }
            std::fs::write(path, &content)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = if entry.kind == EntryKind::Executable {
                    0o755
                } else {
                    0o644
                };
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
            }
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
        state
            .snapshot_store()
            .unwrap()
            .store(&Snapshot {
                id: id.clone(),
                tree_hash: tree.0,
                parents: Vec::new(),
                workspace: "default".to_string(),
                author: "test".to_string(),
                timestamp: ts,
                message: "seed".to_string(),
            })
            .await
            .unwrap();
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

    // ---- remote URL split (pure) ----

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
        let store = s.state.object_store().unwrap();
        let readme = store.put_blob_owned(b"# readme\n".to_vec()).await.unwrap();
        let main = store
            .put_blob_owned(b"fn main() {}\n".to_vec())
            .await
            .unwrap();
        let script = store
            .put_blob_owned(b"#!/bin/sh\necho hi\n".to_vec())
            .await
            .unwrap();
        let link_target = store.put_blob_owned(b"README.md".to_vec()).await.unwrap();
        let sub = store
            .put_tree(&TreeEntries(vec![
                TreeEntry {
                    name: "main.rs".to_string(),
                    kind: EntryKind::Blob,
                    id: main.0.clone(),
                },
                TreeEntry {
                    name: "link.txt".to_string(),
                    kind: EntryKind::Symlink,
                    id: link_target.0.clone(),
                },
            ]))
            .await
            .unwrap();
        let id = seed(
            &s.state,
            TreeEntries(vec![
                TreeEntry {
                    name: "docs/guide.md".to_string(),
                    kind: EntryKind::Blob,
                    id: readme.0.clone(),
                },
                TreeEntry {
                    name: "run.sh".to_string(),
                    kind: EntryKind::Executable,
                    id: script.0.clone(),
                },
                TreeEntry {
                    name: "README.md".to_string(),
                    kind: EntryKind::Blob,
                    id: readme.0.clone(),
                },
                TreeEntry {
                    name: "src".to_string(),
                    kind: EntryKind::Tree,
                    id: sub.0.clone(),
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
            local
                .get_tree(&TreeId(sub.0.clone()))
                .await
                .unwrap()
                .0
                .len(),
            2
        );
        assert!(local.get_blob(&BlobId(main.0.clone())).await.is_ok());
        drop(local);
        drop(repo);

        // A second pull is idempotent (objects already local, same outcome).
        let again = pull_from_server(&root, &s.base, TOKEN, "hed-rsoc-platform", "master")
            .await
            .unwrap();
        assert_eq!(again, outcome);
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
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        tokio::spawn(async move {
            axum::serve(listener, echo).await.unwrap();
        });
        let backend = NoaServerBackend::new(&echo_base, WRONG).unwrap();
        let err = backend.refs().await.unwrap_err().to_string();
        assert!(err.contains("<redacted>"), "{err}");
        assert!(!err.contains(WRONG), "{err}");
    }
}
