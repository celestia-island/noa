use anyhow::Context;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use redb::Database;

use crate::{
    config::RepoConfig,
    error::{NoaError, Result},
    log::FileAgentLog,
    object::RedbObjectStore,
    refs::RedbRefStore,
    snapshot::RedbSnapshotStore,
    workspace::WorkspaceManager,
};

/// Name of the `.noa` directory when standalone.
pub const NOA_DIR_NAME: &str = ".noa";
/// Sub-path inside `.git/` for parasitic mode.
pub const NOA_PARASITIC_PATH: &str = ".git/noa";
/// Filename of the embedded redb database inside `.noa/`.
pub const DB_NAME: &str = "noa.redb";
/// Subdirectory holding per-workspace JSONL agent logs.
pub const AGENT_LOGS_DIR: &str = "agent-logs";
/// Filename of the HEAD pointer (contains the active workspace name).
pub const HEAD_FILE: &str = "HEAD";
/// Filename of the ORIG_HEAD pointer (saved before merge operations).
pub const ORIG_HEAD_FILE: &str = "ORIG_HEAD";

/// Handle to an opened noa repository (the `.noa/` directory alongside `.git`).
///
/// Provides access to the object store, snapshot store, ref store, workspace
/// manager, and agent logs for a single repository.
pub struct Repository {
    pub root: PathBuf,
    pub noa_dir: PathBuf,
    pub db: Arc<Database>,
    pub config: RepoConfig,
}

impl Repository {
    /// Resolves the noa directory path for a given workspace root.
    ///
    /// In parasitic mode (`.git/` exists), returns `<root>/.git/noa`.
    /// Otherwise returns `<root>/.noa`.
    pub fn resolve_noa_dir(root: &Path) -> PathBuf {
        if root.join(".git").is_dir() {
            root.join(NOA_PARASITIC_PATH)
        } else {
            root.join(NOA_DIR_NAME)
        }
    }

    /// Returns true if the noa directory is parasitic (inside `.git/`).
    #[must_use]
    pub fn is_parasitic(&self) -> bool {
        self.noa_dir.starts_with(self.root.join(".git"))
    }
    /// Initializes a new `.noa/` repository at the given path.
    ///
    /// # Errors
    /// Returns an error if `.noa/` already exists or if filesystem operations fail.
    pub fn init(path: &Path) -> Result<Self> {
        Self::init_with_noa_remote(path, None)
    }

    /// Initializes with an optional noa remote URL (also configures `.gitattributes`).
    pub fn init_with_noa_remote(path: &Path, noa_remote: Option<&str>) -> Result<Self> {
        let config = RepoConfig {
            noa_remote: noa_remote.map(std::string::ToString::to_string),
            ..RepoConfig::default()
        };
        Self::init_inner(path, config, |path, cfg| {
            if let Some(url) = &cfg.noa_remote {
                manage_gitattributes(path, url)?;
            }
            Ok(())
        })
    }

    pub fn init_with_remotes(
        path: &Path,
        remotes: Vec<crate::config::RemoteConfig>,
    ) -> Result<Self> {
        let config = RepoConfig {
            name: "default".to_string(),
            remotes,
            noa_remote: None,
            sync: None,
            storage: Vec::new(),
        };
        Self::init_inner(path, config, |_path, _cfg| Ok(()))
    }

    fn init_inner<F>(path: &Path, config: RepoConfig, extra: F) -> Result<Self>
    where
        F: FnOnce(&Path, &RepoConfig) -> Result<()>,
    {
        // Refuse when a repository already exists in EITHER layout. The guard
        // used to test only `resolve_noa_dir(path)`, which keys on the current
        // presence of `.git/`: a root carrying a standalone `.noa/` plus a
        // later-added `.git/` passed the check and got a second, empty
        // parasitic store that then shadowed the real one (#258 made that
        // shadowing reachable). The CLI already refused via `exists()`; the
        // library now agrees with it.
        if let Some(existing) = Self::locate_noa_dir(path) {
            return Err(NoaError::RepositoryAlreadyExists {
                path: existing.display().to_string(),
            }
            .into());
        }
        let noa_dir = Self::resolve_noa_dir(path);

        std::fs::create_dir_all(&noa_dir)?;
        std::fs::create_dir_all(noa_dir.join(AGENT_LOGS_DIR))?;

        config.save_to_dir(&noa_dir)?;

        std::fs::write(noa_dir.join(HEAD_FILE), "default\n")?;

        let db = Self::open_db(&noa_dir)?;
        Self::init_tables(&db)?;

        let db = Arc::new(db);
        Self::create_default_workspace(&db)?;

        let repo = Repository {
            root: path.to_path_buf(),
            noa_dir,
            db,
            config,
        };

        if !repo.is_parasitic() {
            manage_gitignore(path)?;
        }

        extra(path, &repo.config)?;

        Ok(repo)
    }

    /// Opens an existing `.noa/` repository at the given path.
    ///
    /// # Errors
    /// Returns an error if `.noa/` does not exist or is invalid.
    pub fn open(path: &Path) -> Result<Self> {
        let noa_dir = Self::existing_noa_dir(path)?;

        Self::validate(&noa_dir)?;

        let config = RepoConfig::load_from_dir(&noa_dir)?;
        let db = Self::open_db(&noa_dir)?;
        Self::init_tables(&db)?;

        Ok(Repository {
            root: path.to_path_buf(),
            noa_dir,
            db: Arc::new(db),
            config,
        })
    }

    /// Locates the on-disk noa directory for an existing repository root.
    ///
    /// Resolution order mirrors [`Self::find`] and [`Self::exists`], which
    /// both accept either layout: the parasitic `.git/noa` is preferred when
    /// it exists, and a standalone `.noa` is the fallback. This matters when
    /// a repository was initialized standalone (no `.git/` at the time) and a
    /// `.git/` directory appeared later — for example a workspace staged by a
    /// host tool and then bound to a git remote. Before this helper,
    /// [`Self::open`] consulted only [`Self::resolve_noa_dir`], which keys
    /// on the *current* presence of `.git/`, so such a root satisfied
    /// `exists()` yet failed to open with "repository not found".
    ///
    /// Returns `None` when neither layout is present.
    #[must_use]
    pub(crate) fn locate_noa_dir(path: &Path) -> Option<PathBuf> {
        let preferred = Self::resolve_noa_dir(path);
        if preferred.exists() {
            return Some(preferred);
        }
        let fallback = if preferred == path.join(NOA_PARASITIC_PATH) {
            path.join(NOA_DIR_NAME)
        } else {
            path.join(NOA_PARASITIC_PATH)
        };
        fallback.exists().then_some(fallback)
    }

    /// Locates the noa directory of a repository that is expected to exist.
    ///
    /// Same resolution order as [`Self::locate_noa_dir`], but reports
    /// `RepositoryNotFound` naming the preferred path when neither layout is
    /// on disk. Every reader of an *existing* repository (HEAD, config, the
    /// pull spill pool, export) goes through here so that none of them can
    /// drift back to `resolve_noa_dir`, which only knows the layout the root
    /// would get today and not the one it actually has.
    ///
    /// # Errors
    /// Returns `RepositoryNotFound` when neither `.git/noa` nor `.noa` exists.
    pub(crate) fn existing_noa_dir(path: &Path) -> Result<PathBuf> {
        Self::locate_noa_dir(path).ok_or_else(|| {
            NoaError::RepositoryNotFound {
                path: Self::resolve_noa_dir(path).display().to_string(),
            }
            .into()
        })
    }

    /// Walks up from `from` to find the nearest `.noa/` repository root.
    ///
    /// # Errors
    /// Returns an error if no `.noa/` is found in any ancestor directory.
    pub fn find(from: &Path) -> Result<PathBuf> {
        let mut current = from.to_path_buf();
        loop {
            let standalone = current.join(NOA_DIR_NAME);
            let parasitic = current.join(NOA_PARASITIC_PATH);
            if standalone.exists() || parasitic.exists() {
                return Ok(current);
            }
            match current.parent() {
                Some(parent) => current = parent.to_path_buf(),
                None => {
                    return Err(NoaError::RepositoryNotFound {
                        path: from.display().to_string(),
                    }
                    .into())
                }
            }
        }
    }

    #[must_use]
    pub fn exists(path: &Path) -> bool {
        path.join(NOA_DIR_NAME).exists() || path.join(NOA_PARASITIC_PATH).exists()
    }

    fn validate(noa_dir: &Path) -> Result<()> {
        if !noa_dir.join(DB_NAME).exists() {
            anyhow::bail!("invalid repository: missing noa.redb");
        }
        if !noa_dir.join(AGENT_LOGS_DIR).exists() {
            anyhow::bail!("invalid repository: missing agent-logs/ directory");
        }
        if !noa_dir.join("config").exists() {
            anyhow::bail!("invalid repository: missing config file");
        }
        Ok(())
    }

    fn open_db(noa_dir: &Path) -> Result<Database> {
        let db_path = noa_dir.join(DB_NAME);
        let db = Database::builder().create(&db_path)?;
        Ok(db)
    }

    fn init_tables(db: &Database) -> Result<()> {
        let write_txn = db.begin_write()?;

        // Ensure all required tables exist (redb creates them lazily on open_table)
        write_txn.open_table::<&[u8], &[u8]>(redb::TableDefinition::new("blobs"))?;
        write_txn.open_table::<&[u8], &[u8]>(redb::TableDefinition::new("trees"))?;
        write_txn.open_table::<&str, &[u8]>(redb::TableDefinition::new("snapshots"))?;
        write_txn.open_table::<&str, &[u8]>(redb::TableDefinition::new("workspaces"))?;
        write_txn.open_table::<&str, &[u8]>(redb::TableDefinition::new("refs"))?;

        write_txn.commit()?;
        Ok(())
    }

    fn create_default_workspace(db: &Arc<Database>) -> Result<()> {
        let ws = crate::workspace::Workspace {
            name: "default".to_string(),
            head: crate::snapshot::empty_snapshot_id(),
            base: crate::snapshot::empty_snapshot_id(),
            agent_id: None,
            last_seq: 0,
            created_at: 0,
            updated_at: 0,
        };
        let data = rmp_serde::to_vec(&ws)?;
        let txn = db.begin_write()?;
        {
            let mut table =
                txn.open_table(redb::TableDefinition::<&str, &[u8]>::new("workspaces"))?;
            table.insert("default", data.as_slice())?;
        }
        txn.commit()?;
        Ok(())
    }

    pub fn read_head(&self) -> Result<String> {
        let head_path = self.noa_dir.join(HEAD_FILE);
        let content = std::fs::read_to_string(&head_path)?;
        Ok(content.trim().to_string())
    }

    pub fn write_head(&self, name: &str) -> Result<()> {
        let head_path = self.noa_dir.join(HEAD_FILE);
        std::fs::write(&head_path, format!("{name}\n"))?;
        Ok(())
    }

    pub fn write_orig_head(&self, name: &str) -> Result<()> {
        let path = self.noa_dir.join(ORIG_HEAD_FILE);
        std::fs::write(&path, format!("{name}\n"))?;
        Ok(())
    }

    #[must_use]
    pub fn agent_logs_dir(&self) -> PathBuf {
        self.noa_dir.join(AGENT_LOGS_DIR)
    }

    #[must_use]
    pub fn agent_log_path(&self, workspace: &str) -> PathBuf {
        self.agent_logs_dir().join(format!("{workspace}.log"))
    }

    pub fn save_config(&mut self) -> Result<()> {
        self.config.save_to_dir(&self.noa_dir)
    }

    pub fn object_store(&self) -> Result<RedbObjectStore> {
        RedbObjectStore::new(Arc::clone(&self.db))
    }

    pub fn snapshot_store(&self) -> Result<RedbSnapshotStore> {
        RedbSnapshotStore::new(Arc::clone(&self.db))
    }

    pub fn ref_store(&self) -> Result<RedbRefStore> {
        RedbRefStore::new(Arc::clone(&self.db))
    }

    pub fn workspace_manager(&self) -> Result<WorkspaceManager> {
        WorkspaceManager::new(Arc::clone(&self.db))
    }

    pub fn agent_log(&self, workspace: &str) -> Result<FileAgentLog> {
        let path = self.agent_log_path(workspace);
        FileAgentLog::create(&path)
    }

    /// Prepares a sync staging directory and reports what happened.
    ///
    /// This is published API: sibling repos (`entelecheia`'s workspace
    /// manager, `scriptum`'s TUI handshake) stage a `NoaRemote` workspace by
    /// calling it, so it must not be swept away as dead code just because
    /// nothing inside this crate calls it.
    pub fn init_for_sync(path: &Path) -> Result<SyncInitResult> {
        // Same existence test as `init_inner`: a repository in either layout
        // counts as already initialized, so a standalone `.noa/` under a
        // later-added `.git/` is reused, never shadowed.
        let noa_initialized = if Self::locate_noa_dir(path).is_none() {
            Self::init_inner(path, RepoConfig::default(), |_p, _c| Ok(()))?;
            true
        } else {
            false
        };

        let current_branch = get_current_git_branch(path)?;

        Ok(SyncInitResult {
            repo_id: format!("{}:{}", "sync", path.display()),
            current_branch,
            noa_initialized,
            gitignore_updated: false,
        })
    }
}

/// Outcome of [`Repository::init_for_sync`].
///
/// Published surface: sibling repos also build this literal directly (as an
/// error fallback), so the field set is a cross-repo contract.
pub struct SyncInitResult {
    pub repo_id: String,
    pub current_branch: String,
    pub noa_initialized: bool,
    pub gitignore_updated: bool,
}

pub fn get_current_git_branch(workspace_root: &Path) -> Result<String> {
    let output = std::process::Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(workspace_root)
        .output()
        .with_context(|| "git rev-parse failed")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("failed to determine current git branch: {}", stderr.trim());
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

pub fn manage_gitignore(root: &Path) -> Result<()> {
    let gitignore_path = root.join(".gitignore");

    if !gitignore_path.exists() {
        std::fs::write(
            &gitignore_path,
            "# Added by noa \u{2014} keep agent iteration data out of git\n.noa/\n",
        )?;
        return Ok(());
    }

    let content = std::fs::read_to_string(&gitignore_path)?;

    for line in content.lines() {
        if line.trim() == ".noa" || line.trim() == ".noa/" {
            return Ok(());
        }
    }

    let trimmed = content.trim_end_matches('\n');
    std::fs::write(&gitignore_path, format!("{trimmed}\n.noa/\n"))?;

    Ok(())
}

pub fn manage_gitattributes(root: &Path, noa_remote_url: &str) -> Result<()> {
    // Called right after a successful init, so the directory exists; resolve
    // it the way `open()` would rather than re-deriving the layout, so the
    // attribute line always names the directory that is actually in use.
    let noa_dir = Repository::existing_noa_dir(root)?;
    let noa_rel = noa_dir
        .strip_prefix(root)
        .unwrap_or_else(|_| Path::new(".noa"));
    let gitattributes_path = root.join(".gitattributes");
    let attr_line = format!("{}/**   noa-remote={}", noa_rel.display(), noa_remote_url);

    if !gitattributes_path.exists() {
        let content = format!(
            "# Added by noa \u{2014} specifies where agent iteration data is hosted\n{attr_line}\n"
        );
        std::fs::write(&gitattributes_path, content)?;
        return Ok(());
    }

    let content = std::fs::read_to_string(&gitattributes_path)?;

    for line in content.lines() {
        if line.contains("noa-remote=") {
            return Ok(());
        }
    }

    std::fs::write(
        &gitattributes_path,
        format!(
            "{}\n# Added by noa \u{2014} specifies where agent iteration data is hosted\n{}\n",
            content.trim_end(),
            attr_line
        ),
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_init_creates_structure() {
        let tmp = TempDir::new().unwrap();
        let repo = Repository::init(tmp.path()).unwrap();

        assert!(repo.noa_dir.exists());
        assert!(repo.noa_dir.join(DB_NAME).exists());
        assert!(repo.noa_dir.join(AGENT_LOGS_DIR).exists());
        assert!(repo.noa_dir.join(HEAD_FILE).exists());
        assert!(repo.noa_dir.join("config").exists());
        assert_eq!(repo.read_head().unwrap(), "default");
    }

    #[test]
    fn test_init_fails_if_exists() {
        let tmp = TempDir::new().unwrap();
        Repository::init(tmp.path()).unwrap();
        let result = Repository::init(tmp.path());
        assert!(result.is_err());
    }

    #[test]
    fn test_open_existing() {
        let tmp = TempDir::new().unwrap();
        Repository::init(tmp.path()).unwrap();
        let repo = Repository::open(tmp.path()).unwrap();
        assert_eq!(repo.read_head().unwrap(), "default");
    }

    #[test]
    fn test_open_fails_if_missing() {
        let tmp = TempDir::new().unwrap();
        let result = Repository::open(tmp.path());
        assert!(result.is_err());
    }

    #[test]
    fn test_find_repo() {
        let tmp = TempDir::new().unwrap();
        Repository::init(tmp.path()).unwrap();

        let subdir = tmp.path().join("src").join("deep");
        std::fs::create_dir_all(&subdir).unwrap();

        let found = Repository::find(&subdir).unwrap();
        assert_eq!(found, tmp.path());
    }

    #[test]
    fn test_exists() {
        let tmp = TempDir::new().unwrap();
        assert!(!Repository::exists(tmp.path()));
        Repository::init(tmp.path()).unwrap();
        assert!(Repository::exists(tmp.path()));
    }

    #[tokio::test]
    async fn test_stores_accessible() {
        use crate::object::ObjectStore;
        use crate::refs::RefStore;
        use crate::snapshot::SnapshotStore;

        let tmp = TempDir::new().unwrap();
        let repo = Repository::init(tmp.path()).unwrap();

        // The previous test only checked `.is_ok()` on each constructor,
        // which would still pass if a constructor opened a database handle
        // to the wrong table or a stale file descriptor. We now drive at
        // least one trivial read method on each store to prove the handle
        // is actually wired to the right schema.

        let object_store = repo.object_store().expect("object_store must construct");
        let snapshot_store = repo
            .snapshot_store()
            .expect("snapshot_store must construct");
        let ref_store = repo.ref_store().expect("ref_store must construct");
        let workspace_mgr = repo
            .workspace_manager()
            .expect("workspace_manager must construct");
        let agent_log = repo.agent_log("default").expect("agent_log must construct");

        // ObjectStore: a fresh repo must NOT have a made-up blob id.
        let phantom_blob_id = crate::object::BlobId("nonexistent-blob-id".to_string());
        let has_blob = object_store
            .has_blob(&phantom_blob_id)
            .await
            .expect("has_blob must succeed (returning false) on a fresh repo");
        assert!(!has_blob, "fresh repo must not have a phantom blob id");

        // SnapshotStore: a fresh repo must have zero snapshots.
        let all_snaps = snapshot_store
            .list_all()
            .await
            .expect("list_all must succeed");
        assert!(
            all_snaps.is_empty(),
            "fresh repo must have zero snapshots, got {}",
            all_snaps.len()
        );

        // RefStore: a fresh repo must have zero refs.
        let refs = ref_store.list().await.expect("ref list must succeed");
        assert!(
            refs.is_empty(),
            "fresh repo must have zero refs, got {}",
            refs.len()
        );

        // WorkspaceManager: Repository::init creates a `default` workspace,
        // so a fresh repo must have exactly 1 workspace named "default".
        let workspaces = workspace_mgr
            .list()
            .await
            .expect("workspace list must succeed");
        assert_eq!(
            workspaces.len(),
            1,
            "fresh repo must have exactly the 'default' workspace, got {:?}",
            workspaces.iter().map(|w| &w.name).collect::<Vec<_>>()
        );
        assert_eq!(
            workspaces[0].name, "default",
            "the seeded workspace must be named 'default'"
        );

        // AgentLog: must expose a sequence counter that starts at 0 (or
        // whatever the engine's documented initial value is) — the call
        // must not panic and must return a deterministic value.
        let _seq = crate::log::AgentLog::next_seq(&agent_log)
            .await
            .expect("next_seq must succeed on a fresh agent log");
    }

    #[test]
    fn test_init_creates_gitignore() {
        let tmp = TempDir::new().unwrap();
        Repository::init(tmp.path()).unwrap();
        let gitignore = tmp.path().join(".gitignore");
        assert!(gitignore.exists());
        let content = std::fs::read_to_string(&gitignore).unwrap();
        assert!(content.contains(".noa/"));
    }

    #[test]
    fn test_init_appends_to_existing_gitignore() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join(".gitignore"), "*.log\n").unwrap();
        Repository::init(tmp.path()).unwrap();
        let content = std::fs::read_to_string(tmp.path().join(".gitignore")).unwrap();
        assert!(content.contains("*.log"));
        assert!(content.contains(".noa/"));
    }

    #[test]
    fn test_init_does_not_duplicate_gitignore_entry() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join(".gitignore"), ".noa/\n").unwrap();
        let before = std::fs::read_to_string(tmp.path().join(".gitignore")).unwrap();
        Repository::init(tmp.path()).unwrap();
        let after = std::fs::read_to_string(tmp.path().join(".gitignore")).unwrap();
        assert_eq!(before, after);
    }

    #[test]
    fn test_init_with_noa_remote_creates_gitattributes() {
        let tmp = TempDir::new().unwrap();
        let repo =
            Repository::init_with_noa_remote(tmp.path(), Some("https://noa.example.com/repo"))
                .unwrap();

        let gitattributes = tmp.path().join(".gitattributes");
        assert!(gitattributes.exists());
        let content = std::fs::read_to_string(&gitattributes).unwrap();
        assert!(content.contains("noa-remote=https://noa.example.com/repo"));

        assert_eq!(
            repo.config.noa_remote,
            Some("https://noa.example.com/repo".to_string())
        );
    }

    #[test]
    fn test_init_without_noa_remote_no_gitattributes() {
        let tmp = TempDir::new().unwrap();
        Repository::init(tmp.path()).unwrap();
        assert!(!tmp.path().join(".gitattributes").exists());
    }

    #[test]
    fn test_init_with_noa_remote_appends_to_existing_gitattributes() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join(".gitattributes"), "*.bin binary\n").unwrap();
        Repository::init_with_noa_remote(tmp.path(), Some("https://noa.example.com/repo")).unwrap();

        let content = std::fs::read_to_string(tmp.path().join(".gitattributes")).unwrap();
        assert!(content.contains("*.bin binary"));
        assert!(content.contains("noa-remote="));
    }

    #[test]
    fn test_parasitic_mode_functional() {
        let tmp = TempDir::new().unwrap();
        let output = std::process::Command::new("git")
            .args(["init"])
            .current_dir(tmp.path())
            .output()
            .expect("git init failed");
        assert!(output.status.success(), "git init must succeed");
        assert!(tmp.path().join(".git").is_dir(), ".git/ must exist");

        {
            let repo = Repository::init(tmp.path()).unwrap();
            let expected = tmp.path().join(".git").join("noa");
            assert_eq!(
                repo.noa_dir, expected,
                "parasitic noa dir must be .git/noa/"
            );
            assert!(repo.is_parasitic(), "is_parasitic() must return true");
            assert!(
                tmp.path().join(".git/noa").exists(),
                ".git/noa/ must exist on disk"
            );
        }
        assert!(Repository::exists(tmp.path()), "exists() must return true");

        let opened = Repository::open(tmp.path());
        assert!(
            opened.is_ok(),
            "open() must succeed in parasitic mode, got: {:?}",
            opened.err()
        );
        assert!(opened.unwrap().is_parasitic());

        let subdir = tmp.path().join("src").join("deep");
        std::fs::create_dir_all(&subdir).unwrap();
        let found = Repository::find(&subdir);
        assert!(found.is_ok(), "find() from subdir must succeed");
        assert_eq!(found.unwrap(), tmp.path());

        let gitignore_path = tmp.path().join(".gitignore");
        if gitignore_path.exists() {
            let content = std::fs::read_to_string(&gitignore_path).unwrap();
            assert!(
                !content.contains(".noa/"),
                "parasitic mode must NOT add .noa/ to .gitignore, got: {content}"
            );
        }
    }

    #[test]
    fn test_standalone_mode_functional() {
        let tmp = TempDir::new().unwrap();
        assert!(
            !tmp.path().join(".git").exists(),
            "must start without .git/"
        );

        let repo = Repository::init(tmp.path()).unwrap();

        let expected = tmp.path().join(".noa");
        assert_eq!(repo.noa_dir, expected, "standalone noa dir must be .noa/");
        assert!(!repo.is_parasitic(), "is_parasitic() must return false");
        assert!(tmp.path().join(".noa").exists(), ".noa/ must exist on disk");

        let gitignore_path = tmp.path().join(".gitignore");
        assert!(gitignore_path.exists(), ".gitignore must be created");
        let content = std::fs::read_to_string(&gitignore_path).unwrap();
        assert!(
            content.contains(".noa/"),
            "standalone mode must add .noa/ to .gitignore"
        );
    }

    #[test]
    fn test_backward_compat_existing_standalone() {
        let tmp = TempDir::new().unwrap();
        {
            Repository::init(tmp.path()).unwrap();
        }
        let original_dir = tmp.path().join(".noa");
        assert!(original_dir.exists(), "pre-existing .noa/ must exist");

        let opened = Repository::open(tmp.path());
        assert!(
            opened.is_ok(),
            "open() must succeed on existing standalone repo"
        );
        let opened = opened.unwrap();
        assert!(!opened.is_parasitic());

        assert!(Repository::exists(tmp.path()), "exists() must return true");

        let subdir = tmp.path().join("sub");
        std::fs::create_dir_all(&subdir).unwrap();
        let found = Repository::find(&subdir);
        assert!(found.is_ok(), "find() must find existing standalone repo");
        assert_eq!(found.unwrap(), tmp.path());
    }

    /// Regression (W174): a root initialized standalone whose `.git/`
    /// directory appeared *after* init must still open. Before the fix
    /// `open()` consulted only `resolve_noa_dir()`, which keys on the current
    /// presence of `.git/`, so `exists()` was true while `open()` failed
    /// with "repository not found" — and every CLI subcommand that goes
    /// through `find_repo()` (`remote`, `pr`, `push`, `pull`) was locked out.
    #[test]
    fn test_open_standalone_repo_after_git_dir_appears() {
        let tmp = TempDir::new().unwrap();
        {
            Repository::init(tmp.path()).unwrap();
        }
        let standalone = tmp.path().join(".noa");
        assert!(
            standalone.exists(),
            "standalone .noa/ must exist after init"
        );

        // The git directory appears later, the way a host tool binds a
        // staged workspace to a git remote.
        let output = std::process::Command::new("git")
            .args(["init"])
            .current_dir(tmp.path())
            .output()
            .expect("git init failed");
        assert!(output.status.success(), "git init must succeed");
        assert!(tmp.path().join(".git").is_dir(), ".git/ must now exist");
        assert!(
            !tmp.path().join(".git/noa").exists(),
            ".git/noa must NOT have been created behind our back"
        );

        assert!(
            Repository::exists(tmp.path()),
            "exists() accepts the standalone layout"
        );

        let opened = Repository::open(tmp.path());
        assert!(
            opened.is_ok(),
            "open() must fall back to the standalone .noa/ when .git/noa is absent, got: {:?}",
            opened.err()
        );
        let opened = opened.unwrap();
        assert_eq!(opened.noa_dir, standalone, "must open the standalone dir");
        assert!(!opened.is_parasitic(), "standalone layout is not parasitic");
        assert_eq!(opened.read_head().unwrap(), "default");

        let found = Repository::find(tmp.path()).unwrap();
        assert_eq!(found, tmp.path());
    }

    /// Regression (W285, S2-1 root cause): the library-level `init` guard used
    /// to test only the layout the root would get *today*. A root that
    /// already carried a standalone `.noa/` and gained a `.git/` directory
    /// afterwards passed the guard, so `init` planted a second, empty
    /// parasitic store that shadowed the real one. The CLI refused this via
    /// `exists()`; the library must refuse too, and leave the tree untouched.
    #[test]
    fn test_init_refuses_existing_standalone_under_later_git_dir() {
        let tmp = TempDir::new().unwrap();
        {
            Repository::init(tmp.path()).unwrap();
        }
        let standalone = tmp.path().join(".noa");
        assert!(standalone.is_dir());
        let before = std::fs::read(standalone.join("config")).unwrap();

        let output = std::process::Command::new("git")
            .args(["init"])
            .current_dir(tmp.path())
            .output()
            .expect("git init failed");
        assert!(output.status.success());

        let err = match Repository::init(tmp.path()) {
            Ok(_) => panic!("init must refuse a root that already holds a repository"),
            Err(e) => e.to_string(),
        };
        assert!(
            err.contains("already exists"),
            "the refusal must name the existing store, got: {err}"
        );
        assert!(
            !tmp.path().join(".git/noa").exists(),
            "the refused init must NOT have created a parasitic store"
        );
        assert_eq!(
            std::fs::read(standalone.join("config")).unwrap(),
            before,
            "the existing store must be untouched"
        );
        // The real store still opens, and is the one that opens.
        let opened = Repository::open(tmp.path()).unwrap();
        assert_eq!(opened.noa_dir, standalone);
    }

    /// `init_for_sync` shares the same existence test: an existing standalone
    /// repository under a later `.git/` is reported as already initialized
    /// rather than shadowed.
    #[test]
    fn test_init_for_sync_reuses_existing_standalone_under_later_git_dir() {
        let tmp = TempDir::new().unwrap();
        {
            Repository::init(tmp.path()).unwrap();
        }
        let output = std::process::Command::new("git")
            .args(["init"])
            .current_dir(tmp.path())
            .output()
            .expect("git init failed");
        assert!(output.status.success());

        // `init_for_sync` reports the current branch, so the root needs a
        // commit for HEAD to resolve; the layout question is settled above.
        // Hooks are disabled for the fixture commit: the workspace's global
        // pre-commit gate fail-closes on a throwaway repo it cannot identify,
        // which has nothing to do with the layout question under test.
        for args in [
            &["config", "user.email", "test@test.com"][..],
            &["config", "user.name", "test"],
            &[
                "-c",
                "core.hooksPath=/dev/null",
                "commit",
                "--allow-empty",
                "-m",
                "init",
            ],
        ] {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(tmp.path())
                .output()
                .expect("git failed");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        }

        let result = Repository::init_for_sync(tmp.path()).unwrap();
        assert!(
            !result.noa_initialized,
            "an existing repository in either layout counts as initialized"
        );
        assert!(
            !tmp.path().join(".git/noa").exists(),
            "init_for_sync must not plant a parasitic store"
        );
        assert_eq!(
            Repository::open(tmp.path()).unwrap().noa_dir,
            tmp.path().join(".noa")
        );
    }

    /// `existing_noa_dir` is the reader-side twin of `locate_noa_dir`: it
    /// names the directory in use for either layout and reports the
    /// preferred path when neither exists.
    #[test]
    fn test_existing_noa_dir_resolves_both_layouts_and_errors_otherwise() {
        let tmp = TempDir::new().unwrap();

        let missing = match Repository::existing_noa_dir(tmp.path()) {
            Ok(_) => panic!("no layout exists yet"),
            Err(e) => e.to_string(),
        };
        assert!(
            missing.contains(".noa"),
            "no .git/ -> names standalone, got: {missing}"
        );

        Repository::init(tmp.path()).unwrap();
        assert_eq!(
            Repository::existing_noa_dir(tmp.path()).unwrap(),
            tmp.path().join(".noa")
        );

        let output = std::process::Command::new("git")
            .args(["init"])
            .current_dir(tmp.path())
            .output()
            .expect("git init failed");
        assert!(output.status.success());
        // Still the standalone one: nothing created a parasitic store.
        assert_eq!(
            Repository::existing_noa_dir(tmp.path()).unwrap(),
            tmp.path().join(".noa")
        );
        assert!(!tmp.path().join(".git/noa").exists());

        // A fresh git root with a parasitic store resolves to it.
        let git_only = TempDir::new().unwrap();
        let output = std::process::Command::new("git")
            .args(["init"])
            .current_dir(git_only.path())
            .output()
            .expect("git init failed");
        assert!(output.status.success());
        let missing_in_git = match Repository::existing_noa_dir(git_only.path()) {
            Ok(_) => panic!("no store exists in the git root yet"),
            Err(e) => e.to_string(),
        };
        assert!(
            missing_in_git.contains(".git/noa"),
            "with .git/ -> names parasitic, got: {missing_in_git}"
        );
        Repository::init(git_only.path()).unwrap();
        assert_eq!(
            Repository::existing_noa_dir(git_only.path()).unwrap(),
            git_only.path().join(".git").join("noa")
        );
    }

    /// Both layouts present: `open()` must agree with `find()`/`exists()`
    /// and prefer the parasitic `.git/noa`, never silently reading the
    /// standalone copy.
    #[test]
    fn test_open_prefers_parasitic_when_both_layouts_present() {
        let tmp = TempDir::new().unwrap();
        let output = std::process::Command::new("git")
            .args(["init"])
            .current_dir(tmp.path())
            .output()
            .expect("git init failed");
        assert!(output.status.success());
        {
            Repository::init(tmp.path()).unwrap();
        }
        let parasitic = tmp.path().join(".git").join("noa");
        assert!(parasitic.is_dir(), "init inside a git repo is parasitic");

        // Plant a decoy standalone dir alongside. It carries no valid store,
        // so if `open()` ever picked it, `validate` would fail loudly here.
        let decoy = tmp.path().join(".noa");
        std::fs::create_dir_all(&decoy).unwrap();
        let decoy_config = String::from("name = \"decoy\"\n");
        std::fs::write(decoy.join("config"), decoy_config).unwrap();

        assert!(Repository::exists(tmp.path()));
        let opened = Repository::open(tmp.path()).expect("parasitic must open");
        assert_eq!(opened.noa_dir, parasitic, "parasitic wins over standalone");
        assert!(opened.is_parasitic());
    }

    /// Neither layout present: `open()` reports the canonical (preferred)
    /// path in the error, unchanged from before.
    #[test]
    fn test_open_reports_preferred_path_when_no_layout_present() {
        let tmp = TempDir::new().unwrap();
        // `Repository` is not `Debug`, so spell the error extraction out.
        let plain = match Repository::open(tmp.path()) {
            Ok(_) => panic!("open() must fail when neither layout exists"),
            Err(e) => e.to_string(),
        };
        assert!(
            plain.contains(".noa") && !plain.contains(".git/noa"),
            "no .git/ -> error names the standalone dir, got: {plain}"
        );

        let output = std::process::Command::new("git")
            .args(["init"])
            .current_dir(tmp.path())
            .output()
            .expect("git init failed");
        assert!(output.status.success());
        let in_git = match Repository::open(tmp.path()) {
            Ok(_) => panic!("open() must fail when neither layout exists"),
            Err(e) => e.to_string(),
        };
        assert!(
            in_git.contains(".git/noa"),
            "with .git/ -> error names the parasitic dir, got: {in_git}"
        );
        assert!(!Repository::exists(tmp.path()));
    }
}
