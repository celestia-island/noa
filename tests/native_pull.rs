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
    remote::pull_from_server,
    repo::Repository,
    server::{router, AppState},
    snapshot::{SnapshotId, SnapshotStore},
};

const TOKEN: &str = "integration-token-0123456789";
const REPO: &str = "hed-rsoc-platform";
const BRANCH: &str = "master";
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
    assert!(!config_text.contains(TOKEN), "the token never persists");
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
}
