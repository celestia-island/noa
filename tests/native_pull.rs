//! End-to-end: a noa-server (the repo own axum router, served in-process
//! on 127.0.0.1:0) is seeded through its HTTP write API exactly as a client
//! would, then a full `pull_from_server` materializes the tree, makes the
//! snapshot addressable locally, and advances the local heads to it. A second
//! test drives the same server through the `noa` binary (remote add --noa, pull).

use base64::Engine;
use serde_json::{json, Value};
use std::{path::Path, process::Output, sync::Arc};

use libnoa::{
    object::{BlobId, ObjectStore, TreeId},
    refs::RefStore,
    remote::{pull_from_server, pull_plan_from_server},
    repo::Repository,
    server::{router, AppState},
    snapshot::{SnapshotId, SnapshotStore},
};

const TOKEN: &str = "test-bearer-integration";
const REPO: &str = "hed-rsoc-platform";
const BRANCH: &str = "master";
const EMPTY_REPO: &str = "hed-empty-repo";
const README: &[u8] = b"hello from the server\n";
const MAIN: &[u8] = b"fn main() {}\n";

/// One server fixture: the seeded ids the assertions need.
struct Seeded {
    base: String,
    snapshot_id: SnapshotId,
    tree_id: String,
    sub_id: String,
    readme_id: String,
    main_id: String,
}

async fn post(client: &reqwest::Client, base: &str, path: &str, body: Value) -> Value {
    let resp = client
        .post(format!("{base}{path}"))
        .bearer_auth(TOKEN)
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    assert!(status.is_success(), "POST {path} -> {status}: {text}");
    serde_json::from_str(&text).unwrap_or(Value::Null)
}

/// Serves the repo router on a loopback port with no seed data: the
/// create-empty endpoint itself is the seed.
async fn empty_server(dir: &Path) -> String {
    let db = Arc::new(
        redb::Database::builder()
            .create(dir.join("server.redb"))
            .unwrap(),
    );
    let state = AppState::new(db)
        .with_api_token(TOKEN.to_string())
        .with_rate_limit(1_000_000, 60);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    tokio::spawn(async move {
        axum::serve(listener, router(state)).await.unwrap();
    });
    base
}

/// Serves the repo router on a loopback port and seeds one small tree
/// through the HTTP write API: blobs, a nested tree, a snapshot, a ref.
async fn seeded_server(dir: &Path) -> Seeded {
    let db = Arc::new(
        redb::Database::builder()
            .create(dir.join("server.redb"))
            .unwrap(),
    );
    let state = AppState::new(db)
        .with_api_token(TOKEN.to_string())
        .with_rate_limit(1_000_000, 60);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    tokio::spawn(async move {
        axum::serve(listener, router(state)).await.unwrap();
    });

    let client = reqwest::Client::new();
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let blobs = post(
        &client,
        &base,
        "/api/v1/blobs",
        json!({"blobs": [{"content": b64(README)}, {"content": b64(MAIN)}]}),
    )
    .await;
    let (readme_id, main_id) = (
        blobs["ids"][0].as_str().unwrap().to_string(),
        blobs["ids"][1].as_str().unwrap().to_string(),
    );
    let sub = post(
        &client,
        &base,
        "/api/v1/trees",
        json!({"trees": [{"entries": [{"name": "main.rs", "kind": "Blob", "id": main_id}]}]}),
    )
    .await;
    let sub_id = sub["ids"][0].as_str().unwrap().to_string();
    let tree = post(
        &client,
        &base,
        "/api/v1/trees",
        json!({"trees": [{"entries": [
            {"name": "README.md", "kind": "Blob", "id": readme_id},
            {"name": "src", "kind": "Tree", "id": sub_id}
        ]}]}),
    )
    .await;
    let tree_id = tree["ids"][0].as_str().unwrap().to_string();
    let snapshot_id = libnoa::snapshot::content_addressed_snapshot_id_with_ts(
        &tree_id,
        &[],
        "default",
        "seed",
        "seeded via HTTP",
        42,
    );
    post(
        &client,
        &base,
        "/api/v1/snapshots",
        json!({"snapshot": {
            "id": snapshot_id,
            "tree_hash": tree_id,
            "parents": [],
            "workspace": "default",
            "author": "seed",
            "timestamp": 42,
            "message": "seeded via HTTP"
        }}),
    )
    .await;
    let created = client
        .post(format!("{base}/api/v1/refs"))
        .bearer_auth(TOKEN)
        .json(&json!({"name": format!("{REPO}/{BRANCH}"), "id": snapshot_id}))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(created, 201);

    Seeded {
        base,
        snapshot_id,
        tree_id,
        sub_id,
        readme_id,
        main_id,
    }
}

// Async on purpose: the server lives in this test's runtime, so a blocking
// `Command::output()` here would deadlock the current-thread runtime against
// the child waiting on that server.
async fn noa(cwd: &Path, args: &[&str]) -> Output {
    tokio::process::Command::new(env!("CARGO_BIN_EXE_noa"))
        .args(args)
        .current_dir(cwd)
        .env_remove("NOA_SERVER_TOKEN")
        .env_remove("NOA_API_TOKEN")
        .output()
        .await
        .expect("failed to run the noa binary")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

#[tokio::test]
async fn pull_from_server_materializes_a_server_repo_and_advances_head() {
    let tmp = tempfile::TempDir::new().unwrap();
    let seeded = seeded_server(tmp.path()).await;

    // Pull into a fresh directory: pull_from_server initializes the repository.
    let root = tmp.path().join("workspace");
    assert!(!root.exists());
    let outcome = pull_from_server(&root, &seeded.base, TOKEN, REPO, BRANCH)
        .await
        .unwrap();
    assert_eq!(outcome.snapshot_id, seeded.snapshot_id.0);
    assert_eq!(outcome.ref_name, format!("{REPO}/{BRANCH}"));
    assert_eq!(outcome.files_written, 2);
    assert_eq!(outcome.bytes_written, (README.len() + MAIN.len()) as u64);

    assert_eq!(std::fs::read(root.join("README.md")).unwrap(), README);
    assert_eq!(std::fs::read(root.join("src/main.rs")).unwrap(), MAIN);

    // HEAD: the ref, the default workspace head, and the locally stored
    // snapshot record all agree, and every object resolves locally.
    let repo = Repository::open(&root).unwrap();
    let id = seeded.snapshot_id.clone();
    assert_eq!(
        repo.ref_store().unwrap().get("HEAD").await.unwrap(),
        Some(id.clone())
    );
    assert_eq!(
        repo.workspace_manager()
            .unwrap()
            .get("default")
            .await
            .unwrap()
            .unwrap()
            .head,
        id.clone()
    );
    let record = repo.snapshot_store().unwrap().get(&id).await.unwrap();
    assert_eq!(record.tree_hash, seeded.tree_id);
    let objects = repo.object_store().unwrap();
    assert_eq!(
        objects
            .get_tree(&TreeId(seeded.tree_id.clone()))
            .await
            .unwrap()
            .0
            .len(),
        2
    );
    assert!(objects
        .get_tree(&TreeId(seeded.sub_id.clone()))
        .await
        .is_ok());
    assert_eq!(
        objects
            .get_blob(&BlobId(seeded.readme_id.clone()))
            .await
            .unwrap(),
        README
    );
    assert_eq!(
        objects
            .get_blob(&BlobId(seeded.main_id.clone()))
            .await
            .unwrap(),
        MAIN
    );
}

/// The plan contract: workdir-relative leaves, no workspace file written.
#[tokio::test]
async fn a_plan_is_fetched_into_the_store_and_keeps_relative_paths() {
    let tmp = tempfile::TempDir::new().unwrap();
    let s = seeded_server(tmp.path()).await;
    let root = tmp.path().join("workspace");
    let plan = pull_plan_from_server(&root, &s.base, TOKEN, REPO, BRANCH)
        .await
        .unwrap();
    assert_eq!(plan.ref_name, format!("{REPO}/{BRANCH}"));
    let mut names: Vec<&str> = plan.leaves.iter().map(|l| l.path.as_str()).collect();
    names.sort();
    assert_eq!(names, ["README.md", "src/main.rs"]);
    assert!(!root.join("README.md").exists(), "planning must not write");
    assert!(!root.join("src/main.rs").exists());
    assert!(root.join(".noa").is_dir());
}

/// The binary lane: `remote add --noa` persists `protocol = "noa"` in the
/// existing repo config, `pull -r` dispatches to the native path with the
/// bearer taken from the environment, and plain git remotes keep their
/// legacy output byte for byte.
#[tokio::test]
async fn cli_remote_add_noa_and_pull_dispatch_to_the_native_path() {
    let tmp = tempfile::TempDir::new().unwrap();
    let seeded = seeded_server(tmp.path()).await;
    let work = tmp.path().join("cli-work");
    std::fs::create_dir_all(&work).unwrap();

    // `--no-git` like tests/verify_cli.rs: `noa init` +git leaves a `.noa/` the
    // later parasitic lookup (`.git/noa`) cannot see — a pre-existing quirk.
    let out = noa(&work, &["init", "--no-git", "."]).await;
    assert!(out.status.success(), "{}", stderr(&out));

    // A git remote keeps the legacy line and the legacy config shape.
    let out = noa(
        &work,
        &["remote", "add", "git-origin", "https://example.com/x.git"],
    )
    .await;
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        "Added remote 'git-origin' -> https://example.com/x.git\n"
    );
    let legacy = Repository::open(&work).unwrap();
    assert_eq!(
        legacy.config.remotes[0].protocol,
        libnoa::config::RemoteProtocol::Git
    );
    drop(legacy);

    // --noa stores kind "noa" compatibly alongside the git remote.
    let url = format!("{}/{REPO}/{BRANCH}", seeded.base);
    let out = noa(&work, &["remote", "add", "srv", &url, "--noa"]).await;
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out), format!("Added remote 'srv' -> {url} (noa)\n"));
    let config_text = std::fs::read_to_string(work.join(".noa/config")).unwrap();
    assert!(config_text.contains("protocol = \"noa\""), "{config_text}");
    assert!(config_text.contains("protocol = \"git\""), "{config_text}");
    let repo = Repository::open(&work).unwrap();
    let srv = repo.config.get_remote("srv").unwrap();
    assert_eq!(srv.protocol, libnoa::config::RemoteProtocol::Noa);
    assert_eq!(srv.url, url);
    drop(repo);

    // Without a token the pull refuses with a hint naming the variable.
    let out = noa(&work, &["pull", "-r", "srv"]).await;
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("NOA_SERVER_TOKEN"), "{err}");

    // With the token (NOA_API_TOKEN fallback) it prints one summary line
    // and materializes the tree.
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_noa"))
        .args(["pull", "-r", "srv"])
        .current_dir(&work)
        .env_remove("NOA_SERVER_TOKEN")
        .env("NOA_API_TOKEN", TOKEN)
        .output()
        .await
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let line = stdout(&out);
    assert_eq!(line.lines().count(), 1, "{line}");
    assert_eq!(
        line,
        format!(
            "Pulled from srv: {REPO}/{BRANCH} -> snapshot {} (2 files, {} bytes)\n",
            seeded.snapshot_id.0,
            README.len() + MAIN.len()
        )
    );
    assert!(!line.contains(TOKEN));
    assert_eq!(std::fs::read(work.join("README.md")).unwrap(), README);
    assert_eq!(std::fs::read(work.join("src/main.rs")).unwrap(), MAIN);
    let repo = Repository::open(&work).unwrap();
    assert_eq!(
        repo.ref_store().unwrap().get("HEAD").await.unwrap(),
        Some(seeded.snapshot_id.clone())
    );
    drop(repo);

    // A pull that USED the token must not have persisted it anywhere in the
    // repo config (the token only ever travels in the Authorization header).
    let config_after = std::fs::read_to_string(work.join(".noa/config")).unwrap();
    assert!(
        !config_after.contains(TOKEN),
        "the bearer token must never be persisted: {config_after}"
    );
    let gitignore = std::fs::read_to_string(work.join(".gitignore")).unwrap_or_default();
    assert!(!gitignore.contains(TOKEN));

    // `fetch -r` on a noa remote lists the server refs (abbreviated id).
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_noa"))
        .args(["fetch", "-r", "srv"])
        .current_dir(&work)
        .env_remove("NOA_SERVER_TOKEN")
        .env("NOA_API_TOKEN", TOKEN)
        .output()
        .await
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let listing = stdout(&out);
    let short: String = seeded.snapshot_id.0.chars().take(12).collect();
    assert!(
        listing.contains(&format!("{REPO}/{BRANCH} -> {short}")),
        "{listing}"
    );
    assert!(!listing.contains(TOKEN));

    // `push -r` on a noa remote is refused BEFORE any git export happens:
    // the refusal must not have created `.git`.
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_noa"))
        .args(["push", "-r", "srv"])
        .current_dir(&work)
        .env_remove("NOA_SERVER_TOKEN")
        .env("NOA_API_TOKEN", TOKEN)
        .output()
        .await
        .unwrap();
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("not implemented"), "{err}");
    assert!(
        !work.join(".git").exists(),
        "a refused push must not run the git export"
    );
}

/// Proof that the public re-exports line up with the PR contract: this test is
/// compiled as an external consumer crate (like scepter's), so every name
/// listed here must be reachable through `libnoa::remote`.
#[test]
fn remote_contract_is_reachable_from_an_external_consumer() {
    use libnoa::remote::{
        pull_from_server, pull_plan_from_server, select_ref, split_remote_url, NoaServerBackend,
        PlannedLeaf, PullOutcome, PullPlan, CONNECT_TIMEOUT, DEFAULT_MAX_PAGES, DEFAULT_PAGE_SIZE,
        MAX_BLOB_BODY_BYTES, MAX_EXPANDED_BYTES, MAX_JSON_BODY_BYTES, MAX_PAGE_SIZE, MAX_RETRIES,
        MAX_RETRY_DELAY, MAX_TOTAL_BLOBS, MAX_TOTAL_BLOB_BYTES, MAX_TOTAL_ENTRIES, MAX_TREE_DEPTH,
        PROTOCOL, REQUEST_TIMEOUT,
    };
    let refs = vec![
        libnoa::remote::RemoteRef {
            name: "repo/main".to_string(),
            commit_hash: "noa_".to_string() + &"ab".repeat(32),
        },
        libnoa::remote::RemoteRef {
            name: "repo/dev".to_string(),
            commit_hash: "noa_".to_string() + &"cd".repeat(32),
        },
    ];
    let picked = select_ref(&refs, "repo", "dev").unwrap();
    assert!(picked.commit_hash.starts_with("noa_cd"));
    let (base, repo, branch) = split_remote_url("http://127.0.0.1:3016/repo/dev").unwrap();
    assert_eq!(
        (base.as_str(), repo.as_str(), branch.as_str()),
        ("http://127.0.0.1:3016", "repo", "dev")
    );
    assert_eq!(PROTOCOL, "noa");
    assert_eq!(DEFAULT_PAGE_SIZE, 200);
    assert_eq!(DEFAULT_MAX_PAGES, 200);
    const {
        assert!(MAX_PAGE_SIZE >= DEFAULT_PAGE_SIZE);
        assert!(MAX_JSON_BODY_BYTES > 0 && MAX_BLOB_BODY_BYTES >= MAX_JSON_BODY_BYTES);
        assert!(MAX_RETRIES > 0 && !MAX_RETRY_DELAY.is_zero() && MAX_TREE_DEPTH > 0);
        assert!(!CONNECT_TIMEOUT.is_zero() && !REQUEST_TIMEOUT.is_zero());
    }
    let _backend: fn(&str, &str) -> anyhow::Result<NoaServerBackend> = NoaServerBackend::new;
    // An async fn cannot be coerced to a plain fn pointer; referencing it proves
    // the re-export resolves for an external crate.
    let _ = pull_from_server;
    let _ = pull_plan_from_server;
    const {
        assert!(MAX_TOTAL_ENTRIES > 0);
        assert!(MAX_EXPANDED_BYTES > 0);
        assert!(MAX_TOTAL_BLOBS > 0);
        assert!(MAX_TOTAL_BLOB_BYTES > 0);
        assert!(MAX_TOTAL_BLOBS <= MAX_TOTAL_ENTRIES);
    }
    let leaf = PlannedLeaf {
        path: "a.txt".to_string(),
        kind: libnoa::object::EntryKind::Blob,
        blob: "ab".repeat(32),
    };
    assert_eq!(leaf.path, "a.txt");
    let _ = |p: &std::path::Path| -> anyhow::Result<PullPlan> {
        let _ = p;
        unreachable!()
    };
    let outcome = PullOutcome {
        snapshot_id: String::new(),
        ref_name: String::new(),
        files_written: 0,
        bytes_written: 0,
    };
    assert_eq!(outcome.files_written, 0);
}
/// End to end over the real server: create-empty stages the repo row and
/// the `noa_empty` ref in one transaction, the native read path pulls that
/// ref into a fresh root, initialises the repository, writes zero files
/// and sets both local heads to the sentinel.
#[tokio::test]
async fn pull_of_a_created_empty_repo_initialises_the_workspace() {
    let tmp = tempfile::TempDir::new().unwrap();
    let base = empty_server(tmp.path()).await;

    // The create-empty call itself (HTTP): 201, then both surfaces visible.
    let client = reqwest::Client::new();
    let resp = client
        .post(format!("{base}/api/v1/repos"))
        .bearer_auth(TOKEN)
        .json(&json!({
            "name": EMPTY_REPO,
            "description": "staged from the picker",
            "initialize_empty": true
        }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    assert_eq!(status, 201, "create-empty -> {status}: {text}");
    let created: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(created["name"], EMPTY_REPO);
    assert_eq!(created["default_branch"], "master");
    let refs: Value = client
        .get(format!("{base}/api/v1/refs"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let entries = refs.as_array().unwrap();
    assert_eq!(entries.len(), 1, "exactly the initial ref: {refs}");
    assert_eq!(entries[0]["name"], format!("{EMPTY_REPO}/{BRANCH}"));
    assert_eq!(entries[0]["id"], "noa_empty");

    // The native read path: pull the empty ref into a fresh root.
    let root = tmp.path().join("workspace");
    assert!(!root.exists());
    let outcome = pull_from_server(&root, &base, TOKEN, EMPTY_REPO, BRANCH)
        .await
        .unwrap();
    assert_eq!(outcome.snapshot_id, "noa_empty");
    assert_eq!(outcome.ref_name, format!("{EMPTY_REPO}/{BRANCH}"));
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
