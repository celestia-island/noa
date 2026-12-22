#[cfg(feature = "ftp")]
pub mod ftp_impl;
pub mod ipfs_impl;
pub mod minio_impl;
mod redb_impl;
pub mod sftp_impl;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

#[cfg(feature = "ftp")]
pub use ftp_impl::FtpObjectStore;
pub use ipfs_impl::IpfsObjectStore;
pub use minio_impl::MinioObjectStore;
pub use redb_impl::RedbObjectStore;
pub use sftp_impl::SftpObjectStore;
use sha2::{Digest, Sha256};

use crate::error::Result;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BlobId(pub String);

impl BlobId {
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl std::fmt::Display for BlobId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TreeId(pub String);

impl TreeId {
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl std::fmt::Display for TreeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TreeEntry {
    pub name: String,
    pub kind: EntryKind,
    pub id: String,
}

/// The kind of a [`TreeEntry`], carrying the git file-mode/type that plain
/// [`EntryKind::Blob`] cannot represent.
///
/// Git modes preserved across the git bridge (`src/git/import.rs`,
/// `src/git/export.rs`):
/// * `Executable` — mode `100755`.
/// * `Symlink` — mode `120000`; the entry `id` is a blob id whose bytes are
///   the link-target path (exactly as git stores it).
/// * `Gitlink` — mode `160000` (submodule commit reference); the entry `id`
///   is the referenced git commit oid in hex, NOT a noa object id, because a
///   plain `git clone` never fetches submodule objects.
///
/// Compatibility: `Blob` and `Tree` keep their existing serde encodings
/// (variant order unchanged), so trees containing only plain files and
/// directories deserialize exactly as before and their content hashes are
/// stable. Trees containing the new variants are forward-incompatible: an
/// older binary cannot interpret them. That is inherent — the old model
/// could not represent these modes at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EntryKind {
    Blob,
    Tree,
    Executable,
    Symlink,
    Gitlink,
}

impl EntryKind {
    /// Git tree-entry mode bits for this kind (`040000` for trees).
    #[must_use]
    pub const fn git_mode(self) -> u32 {
        match self {
            EntryKind::Blob => 0o100644,
            EntryKind::Tree => 0o040000,
            EntryKind::Executable => 0o100755,
            EntryKind::Symlink => 0o120000,
            EntryKind::Gitlink => 0o160000,
        }
    }

    /// Map a git tree-entry mode to a kind. Any `0o100xxx` blob mode that is
    /// not executable falls back to [`EntryKind::Blob`]; unknown modes also
    /// fall back to `Blob` so import never fails on them.
    #[must_use]
    pub const fn from_git_mode(mode: u32) -> Self {
        match mode {
            0o040000 => EntryKind::Tree,
            0o100755 => EntryKind::Executable,
            0o120000 => EntryKind::Symlink,
            0o160000 => EntryKind::Gitlink,
            _ => EntryKind::Blob,
        }
    }

    /// True for leaf entries that carry blob bytes in the noa object store
    /// (`Blob`, `Executable`, `Symlink`). `Gitlink` ids are git oids, not
    /// noa blob ids; `Tree` ids are tree ids.
    #[must_use]
    pub const fn has_blob_body(self) -> bool {
        match self {
            EntryKind::Blob | EntryKind::Executable | EntryKind::Symlink => true,
            EntryKind::Tree | EntryKind::Gitlink => false,
        }
    }

    /// True for opaque file-like leaves (everything but `Tree`): content is
    /// compared and replaced by id without recursing.
    #[must_use]
    pub const fn is_file_like(self) -> bool {
        !matches!(self, EntryKind::Tree)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeEntries(pub Vec<TreeEntry>);

impl Default for TreeEntries {
    fn default() -> Self {
        Self::new()
    }
}

impl TreeEntries {
    #[must_use]
    pub fn new() -> Self {
        TreeEntries(Vec::new())
    }

    pub fn sort(&mut self) {
        self.0.sort_by(|a, b| a.name.cmp(&b.name));
    }
}

#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

// clippy(1.99) double_must_use: every macro-generated BoxFuture is already
// must_use; the attribute below cannot be removed from the expansion (H15).
#[allow(clippy::double_must_use)]
#[async_trait]
pub trait ObjectStore: Send + Sync {
    async fn put_blob(&self, content: &[u8]) -> Result<BlobId>;

    /// Owned counterpart of [`ObjectStore::put_blob`] for callers that already
    /// hold a `Vec<u8>` (file reads, base64 decodes, blob fetches). The default
    /// body forwards to `put_blob`, which is exactly one full-object copy on the
    /// borrowed path; backends whose transport needs to own the buffer (S3
    /// request bodies) override this to take the caller's allocation as-is.
    /// ⚠️ An implementor whose `put_blob` delegates to this method MUST
    /// override this method too — the trait default calls `put_blob`, so a
    /// backend that reverses the delegation without overriding recurses
    /// infinitely at runtime (async_trait boxes the future; no static check).
    async fn put_blob_owned(&self, content: Vec<u8>) -> Result<BlobId> {
        self.put_blob(&content).await
    }

    async fn get_blob(&self, id: &BlobId) -> Result<Vec<u8>>;
    async fn has_blob(&self, id: &BlobId) -> Result<bool>;

    /// The stored byte length of a blob, when the backend can report it
    /// WITHOUT materialising the bytes (redb reads the value's length in
    /// place). `Ok(None)` means "this backend cannot tell you" -- callers
    /// that must bound an allocation then read the blob and check its length
    /// afterwards. The default is `None`, so a new backend is honest by
    /// omission instead of claiming a size it did not probe.
    async fn blob_len(&self, _id: &BlobId) -> Result<Option<usize>> {
        Ok(None)
    }

    async fn put_tree(&self, entries: &TreeEntries) -> Result<TreeId>;
    async fn get_tree(&self, id: &TreeId) -> Result<TreeEntries>;
    async fn has_tree(&self, id: &TreeId) -> Result<bool>;
}

/// A content-addressed write buffer over any [`ObjectStore`]: puts land in
/// memory under the same content hashes the real store would compute, reads
/// fall through to the inner store, and nothing touches the backend until
/// [`BufferedObjectStore::flush`] copies every buffered object in.
///
/// The merge preview (`prs.mergeStatus`) runs `merge_trees_recursive` against
/// this so a read-only RPC -- and a BLOCKED merge -- leaves the object tables
/// untouched; `merge_pr` flushes only after every gate passed.
#[derive(Clone)]
pub struct BufferedObjectStore<O: ObjectStore + Clone> {
    inner: O,
    blobs: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>>,
    trees: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>>,
}

impl<O: ObjectStore + Clone> BufferedObjectStore<O> {
    pub fn new(inner: O) -> Self {
        BufferedObjectStore {
            inner,
            blobs: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            trees: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        }
    }

    /// Copy every buffered blob and tree into the inner store. A blob or tree
    /// already present is rewritten with identical bytes (content addressed),
    /// so a retry is idempotent.
    pub async fn flush(&self) -> Result<()> {
        let blobs: Vec<Vec<u8>> = {
            let map = self
                .blobs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.values().cloned().collect()
        };
        for content in blobs {
            self.inner.put_blob_owned(content).await?;
        }
        let trees: Vec<TreeEntries> = {
            let map = self
                .trees
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.values()
                .map(|data| rmp_serde::from_slice::<TreeEntries>(data))
                .collect::<std::result::Result<Vec<_>, _>>()?
        };
        for entries in trees {
            self.inner.put_tree(&entries).await?;
        }
        Ok(())
    }
}

#[allow(clippy::double_must_use)]
#[async_trait]
impl<O: ObjectStore + Clone> ObjectStore for BufferedObjectStore<O> {
    async fn put_blob(&self, content: &[u8]) -> Result<BlobId> {
        self.put_blob_owned(content.to_vec()).await
    }

    async fn put_blob_owned(&self, content: Vec<u8>) -> Result<BlobId> {
        let hash = sha256_hex(&content);
        {
            let mut map = self
                .blobs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.entry(hash.clone()).or_insert(content);
        }
        Ok(BlobId(hash))
    }

    async fn get_blob(&self, id: &BlobId) -> Result<Vec<u8>> {
        // The lock is taken and dropped inside ONE block so no guard is alive
        // across the await; a poisoned lock still hands back its map (the
        // buffered bytes are intact, and a read must not fail because another
        // task panicked).
        let buffered = {
            let map = self
                .blobs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.get(&id.0).cloned()
        };
        match buffered {
            Some(bytes) => Ok(bytes),
            None => self.inner.get_blob(id).await,
        }
    }

    async fn has_blob(&self, id: &BlobId) -> Result<bool> {
        let buffered = {
            let map = self
                .blobs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.contains_key(&id.0)
        };
        if buffered {
            Ok(true)
        } else {
            self.inner.has_blob(id).await
        }
    }

    async fn blob_len(&self, id: &BlobId) -> Result<Option<usize>> {
        let buffered = {
            let map = self
                .blobs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.get(&id.0).map(Vec::len)
        };
        match buffered {
            Some(len) => Ok(Some(len)),
            None => self.inner.blob_len(id).await,
        }
    }

    async fn put_tree(&self, entries: &TreeEntries) -> Result<TreeId> {
        let data = rmp_serde::to_vec(entries)?;
        let hash = sha256_hex(&data);
        {
            let mut map = self
                .trees
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.entry(hash.clone()).or_insert(data);
        }
        Ok(TreeId(hash))
    }

    async fn get_tree(&self, id: &TreeId) -> Result<TreeEntries> {
        let buffered = {
            let map = self
                .trees
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.get(&id.0).cloned()
        };
        match buffered {
            Some(data) => Ok(rmp_serde::from_slice(&data)?),
            None => self.inner.get_tree(id).await,
        }
    }

    async fn has_tree(&self, id: &TreeId) -> Result<bool> {
        let buffered = {
            let map = self
                .trees
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.contains_key(&id.0)
        };
        if buffered {
            Ok(true)
        } else {
            self.inner.has_tree(id).await
        }
    }
}

pub async fn create_remote_store(
    config: &crate::config::StorageConfig,
) -> Result<Box<dyn ObjectStore>> {
    match config.backend_type {
        crate::config::StorageProtocol::Ipfs => {
            let ipfs_env = std::env::var("IPFS_API").ok();
            let endpoint = config
                .endpoint
                .as_deref()
                .or(ipfs_env.as_deref())
                .unwrap_or("http://127.0.0.1:5001");
            Ok(Box::new(IpfsObjectStore::new(
                endpoint,
                config.auth_token.clone(),
            )))
        }
        crate::config::StorageProtocol::S3 | crate::config::StorageProtocol::Minio => {
            let store = MinioObjectStore::from_transport_config(config).await?;
            Ok(Box::new(store))
        }
        #[cfg(feature = "ftp")]
        crate::config::StorageProtocol::Ftp | crate::config::StorageProtocol::Ftps => {
            let store = FtpObjectStore::from_config(config)?;
            Ok(Box::new(store))
        }
        crate::config::StorageProtocol::Sftp => {
            let store = SftpObjectStore::from_config(config)?;
            Ok(Box::new(store))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// Store that implements only the borrowed `put_blob`. Its `put_blob_owned`
    /// is therefore the trait's default body, which is what these tests cover.
    #[derive(Default)]
    struct BorrowedOnlyStore {
        blobs: Mutex<HashMap<String, Vec<u8>>>,
    }

    #[async_trait]
    impl ObjectStore for BorrowedOnlyStore {
        async fn put_blob(&self, content: &[u8]) -> Result<BlobId> {
            let id = BlobId(sha256_hex(content));
            self.blobs
                .lock()
                .unwrap()
                .insert(id.0.clone(), content.to_vec());
            Ok(id)
        }

        async fn get_blob(&self, id: &BlobId) -> Result<Vec<u8>> {
            self.blobs
                .lock()
                .unwrap()
                .get(&id.0)
                .cloned()
                .ok_or_else(|| crate::error::NoaError::ObjectNotFound { id: id.0.clone() }.into())
        }

        async fn has_blob(&self, id: &BlobId) -> Result<bool> {
            Ok(self.blobs.lock().unwrap().contains_key(&id.0))
        }

        async fn put_tree(&self, _entries: &TreeEntries) -> Result<TreeId> {
            anyhow::bail!("trees are not part of this test store")
        }

        async fn get_tree(&self, _id: &TreeId) -> Result<TreeEntries> {
            anyhow::bail!("trees are not part of this test store")
        }

        async fn has_tree(&self, _id: &TreeId) -> Result<bool> {
            anyhow::bail!("trees are not part of this test store")
        }
    }

    /// An in-memory stand-in for the real store so the buffer can be tested
    /// against ANY backend: counts every write it actually receives.
    #[derive(Clone, Default)]
    struct CountingStore {
        writes: std::sync::Arc<std::sync::Mutex<usize>>,
        blobs: std::sync::Arc<std::sync::Mutex<HashMap<String, Vec<u8>>>>,
        trees: std::sync::Arc<std::sync::Mutex<HashMap<String, TreeEntries>>>,
    }

    #[async_trait]
    impl ObjectStore for CountingStore {
        async fn put_blob(&self, content: &[u8]) -> Result<BlobId> {
            let id = BlobId(sha256_hex(content));
            *self.writes.lock().unwrap() += 1;
            self.blobs
                .lock()
                .unwrap()
                .insert(id.0.clone(), content.to_vec());
            Ok(id)
        }

        async fn get_blob(&self, id: &BlobId) -> Result<Vec<u8>> {
            self.blobs
                .lock()
                .unwrap()
                .get(&id.0)
                .cloned()
                .ok_or_else(|| crate::error::NoaError::ObjectNotFound { id: id.0.clone() }.into())
        }

        async fn has_blob(&self, id: &BlobId) -> Result<bool> {
            Ok(self.blobs.lock().unwrap().contains_key(&id.0))
        }

        async fn put_tree(&self, entries: &TreeEntries) -> Result<TreeId> {
            let data = rmp_serde::to_vec(entries)?;
            let id = TreeId(sha256_hex(&data));
            *self.writes.lock().unwrap() += 1;
            self.trees
                .lock()
                .unwrap()
                .insert(id.0.clone(), entries.clone());
            Ok(id)
        }

        async fn get_tree(&self, id: &TreeId) -> Result<TreeEntries> {
            self.trees
                .lock()
                .unwrap()
                .get(&id.0)
                .cloned()
                .ok_or_else(|| crate::error::NoaError::ObjectNotFound { id: id.0.clone() }.into())
        }

        async fn has_tree(&self, id: &TreeId) -> Result<bool> {
            Ok(self.trees.lock().unwrap().contains_key(&id.0))
        }
    }

    fn entry(name: &str, content: &str) -> TreeEntry {
        TreeEntry {
            name: name.to_string(),
            kind: EntryKind::Blob,
            id: sha256_hex(content.as_bytes()),
        }
    }

    /// The buffer is a dry run over any store: puts are visible to the
    /// evaluation (has/get answer from the buffer) and reach the backend
    /// ONLY on flush; a dropped buffer leaves the backend untouched -- the
    /// property the read-only merge preview and a blocked merge rely on.
    #[tokio::test]
    async fn buffered_store_writes_through_only_on_flush() {
        let inner = CountingStore::default();
        let seeded = inner.put_blob(b"seeded").await.unwrap();
        assert_eq!(*inner.writes.lock().unwrap(), 1, "one seeding write");

        let buffer = BufferedObjectStore::new(inner.clone());
        let blob = buffer.put_blob(b"merged content").await.unwrap();
        assert_eq!(
            blob.0,
            sha256_hex(b"merged content"),
            "content-addressed like the real store"
        );
        let tree = buffer
            .put_tree(&TreeEntries(vec![entry("a.txt", "merged content")]))
            .await
            .unwrap();

        // The evaluation sees its own writes, and reads fall through to the
        // backend for objects it never wrote.
        assert!(buffer.has_blob(&blob).await.unwrap());
        assert!(buffer.has_tree(&tree).await.unwrap());
        assert_eq!(buffer.get_blob(&blob).await.unwrap(), b"merged content");
        assert_eq!(buffer.get_blob(&seeded).await.unwrap(), b"seeded");
        assert_eq!(buffer.blob_len(&blob).await.unwrap(), Some(14));
        // ...while the backend has seen nothing but the seed.
        assert_eq!(*inner.writes.lock().unwrap(), 1, "the buffer wrote nothing");
        assert!(!inner.has_blob(&blob).await.unwrap());
        assert!(!inner.has_tree(&tree).await.unwrap());

        // Flush copies everything in; a second flush rewrites identical bytes
        // (content addressed) and is therefore idempotent in effect.
        buffer.flush().await.unwrap();
        assert_eq!(*inner.writes.lock().unwrap(), 3, "one blob + one tree");
        assert_eq!(inner.get_blob(&blob).await.unwrap(), b"merged content");
        assert_eq!(inner.get_tree(&tree).await.unwrap().0.len(), 1);
        buffer.flush().await.unwrap();
        assert_eq!(inner.get_tree(&tree).await.unwrap().0.len(), 1);
    }

    #[tokio::test]
    async fn default_put_blob_owned_delegates_to_put_blob() {
        let store = BorrowedOnlyStore::default();
        let content = b"the owned and borrowed paths must agree".to_vec();

        let borrowed = store.put_blob(&content).await.unwrap();
        let owned = store.put_blob_owned(content.clone()).await.unwrap();

        assert_eq!(
            owned, borrowed,
            "both entry points must produce the same id"
        );
        assert_eq!(owned.0, sha256_hex(&content));
        assert_eq!(store.get_blob(&owned).await.unwrap(), content);
    }
}
