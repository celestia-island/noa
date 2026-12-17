//! PR-A (data layer): proves the `libnoa::remote` data contract is reachable
//! from an external consumer crate (the way scepter will use it) and that a
//! plan is fetched from a real in-process noa-server without writing any
//! workspace file. The materialization half lives in PR-B.

use std::{path::Path, sync::Arc};

use base64::Engine;
use serde_json::{json, Value};

use libnoa::{
    object::{BlobId, ObjectStore},
    remote::pull_plan_from_server,
    server::{router, AppState},
};

const TOKEN: &str = "test-bearer-integration";
const REPO: &str = "hed-rsoc-platform";
const BRANCH: &str = "master";
const README: &[u8] = b"hello from the server\n";
const MAIN: &[u8] = b"fn main() {}\n";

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

/// Serves the repo router on a loopback port and seeds one tree over HTTP.
async fn seeded_server(dir: &Path) -> String {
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
        json!({ "blobs": [{ "content": b64(README) }, { "content": b64(MAIN) }] }),
    )
    .await;
    let readme_id = blobs["ids"][0].as_str().unwrap().to_string();
    let main_id = blobs["ids"][1].as_str().unwrap().to_string();
    let sub = post(
        &client,
        &base,
        "/api/v1/trees",
        json!({ "trees": [{ "entries": [{ "name": "main.rs", "kind": "Blob", "id": main_id }] }] }),
    )
    .await;
    let sub_id = sub["ids"][0].as_str().unwrap().to_string();
    let tree = post(
        &client,
        &base,
        "/api/v1/trees",
        json!({ "trees": [{ "entries": [
            { "name": "README.md", "kind": "Blob", "id": readme_id },
            { "name": "src", "kind": "Tree", "id": sub_id }
        ] }] }),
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
        json!({ "snapshot": {
            "id": snapshot_id,
            "tree_hash": tree_id,
            "parents": [],
            "workspace": "default",
            "author": "seed",
            "timestamp": 42,
            "message": "seeded via HTTP"
        } }),
    )
    .await;
    let created = client
        .post(format!("{base}/api/v1/refs"))
        .bearer_auth(TOKEN)
        .json(&json!({ "name": format!("{REPO}/{BRANCH}"), "id": snapshot_id }))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(created, 201);
    base
}

/// A plan is fetched into the object store and NOTHING is written to the
/// workspace: the data layer only ever returns memory.
#[tokio::test]
async fn a_plan_is_fetched_into_the_store_without_touching_the_workspace() {
    let tmp = tempfile::TempDir::new().unwrap();
    let base = seeded_server(tmp.path()).await;
    let root = tmp.path().join("workspace");
    let plan = pull_plan_from_server(&root, &base, TOKEN, REPO, BRANCH)
        .await
        .unwrap();
    assert_eq!(plan.ref_name, format!("{REPO}/{BRANCH}"));
    let mut names: Vec<&str> = plan.leaves.iter().map(|l| l.path.as_str()).collect();
    names.sort();
    assert_eq!(names, ["README.md", "src/main.rs"]);
    // No workspace file exists; only `.noa/` (the object store) was created.
    assert!(
        !root.join("README.md").exists(),
        "the data layer must not write"
    );
    assert!(!root.join("src/main.rs").exists());
    assert!(root.join(".noa").is_dir());
    // The blobs are addressable locally, so PR-B can materialize without refetching.
    let repo = libnoa::repo::Repository::open(&root).unwrap();
    let store = repo.object_store().unwrap();
    let any = plan.leaves.iter().find(|l| l.path == "README.md").unwrap();
    assert_eq!(
        store.get_blob(&BlobId(any.blob.clone())).await.unwrap(),
        README
    );
}

/// The public data contract, exercised from outside the crate (scepter's view).
#[test]
fn remote_contract_is_reachable_from_an_external_consumer() {
    use libnoa::remote::{
        pull_plan_from_server, select_ref, split_remote_url, NoaServerBackend, PlannedLeaf,
        PullPlan, CONNECT_TIMEOUT, DEFAULT_MAX_PAGES, DEFAULT_PAGE_SIZE, MAX_BLOB_BODY_BYTES,
        MAX_EXPANDED_BYTES, MAX_JSON_BODY_BYTES, MAX_PAGE_SIZE, MAX_RETRIES, MAX_RETRY_DELAY,
        MAX_TOTAL_BLOBS, MAX_TOTAL_BLOB_BYTES, MAX_TOTAL_ENTRIES, MAX_TREE_DEPTH, PROTOCOL,
        REQUEST_TIMEOUT,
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
        // The four pull-total budgets PR-B's materializer inherits.
        assert!(MAX_TOTAL_ENTRIES > 0);
        assert!(MAX_EXPANDED_BYTES > 0);
        assert!(MAX_TOTAL_BLOBS > 0);
        assert!(MAX_TOTAL_BLOB_BYTES > 0);
        assert!(MAX_TOTAL_BLOBS <= MAX_TOTAL_ENTRIES);
    }
    let _backend: fn(&str, &str) -> anyhow::Result<NoaServerBackend> = NoaServerBackend::new;
    let _ = pull_plan_from_server;
    let leaf = PlannedLeaf {
        path: "a.txt".to_string(),
        kind: libnoa::object::EntryKind::Blob,
        blob: "ab".repeat(32),
    };
    assert_eq!(leaf.path, "a.txt");
    let _ = |p: &Path| -> anyhow::Result<PullPlan> {
        let _ = p;
        unreachable!()
    };
}
