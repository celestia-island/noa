use std::sync::Arc;

use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{Method, Request, StatusCode},
};
use tower::ServiceExt;

use libnoa::server::{router, AppState};
use serde_json::Value;

const TEST_API_TOKEN: &str = "test-token-for-ci";

async fn make_app() -> (tempfile::TempDir, axum::Router) {
    let tmp = tempfile::TempDir::new().unwrap();
    let db = Arc::new(
        redb::Database::builder()
            .create(tmp.path().join("server-test.redb"))
            .unwrap(),
    );
    let state = AppState::new(db).with_api_token(TEST_API_TOKEN.to_string());
    let app = router(state);
    (tmp, app)
}

fn make_request(method: Method, uri: &str, body: Option<String>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("Authorization", format!("Bearer {}", TEST_API_TOKEN));
    if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        builder.body(Body::from(b)).unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    }
}

#[tokio::test]
async fn test_list_refs_empty() {
    let (_tmp, app) = make_app().await;
    let req = make_request(Method::GET, "/api/v1/refs", None);
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_push_ref() {
    let (_tmp, app) = make_app().await;
    // First create a snapshot to get a valid ID
    let expected_id = libnoa::snapshot::content_addressed_snapshot_id_with_ts(
        "tree123",
        &[],
        "default",
        "test",
        "test snapshot",
        1000,
    );
    let snap_body = format!(
        r#"{{"snapshot": {{"id": "{}", "tree_hash": "tree123", "parents": [], "workspace": "default", "author": "test", "timestamp": 1000, "message": "test snapshot"}}}}"#,
        expected_id
    );
    let snap_req = make_request(Method::POST, "/api/v1/snapshots", Some(snap_body));
    let snap_resp = app.clone().oneshot(snap_req).await.unwrap();
    assert_eq!(snap_resp.status(), StatusCode::CREATED);

    let body = format!(r#"{{"name": "main", "id": "{}"}}"#, expected_id);
    let req = make_request(Method::POST, "/api/v1/refs", Some(body));
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn test_push_ref_valid_slash_name() {
    let (_tmp, app) = make_app().await;
    let expected_id = libnoa::snapshot::content_addressed_snapshot_id_with_ts(
        "tree456",
        &[],
        "default",
        "test",
        "test",
        1000,
    );
    let snap_body = format!(
        r#"{{"snapshot": {{"id": "{}", "tree_hash": "tree456", "parents": [], "workspace": "default", "author": "test", "timestamp": 1000, "message": "test"}}}}"#,
        expected_id
    );
    let snap_req = make_request(Method::POST, "/api/v1/snapshots", Some(snap_body));
    let snap_resp = app.clone().oneshot(snap_req).await.unwrap();
    assert_eq!(snap_resp.status(), StatusCode::CREATED);

    let body = format!(r#"{{"name": "refs/heads/main", "id": "{}"}}"#, expected_id);
    let req = make_request(Method::POST, "/api/v1/refs", Some(body));
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn test_upload_blob_and_get() {
    let (_tmp, app) = make_app().await;

    use base64::Engine;
    let content = base64::engine::general_purpose::STANDARD.encode(b"hello noa server");
    let upload_body = format!(r#"{{"blobs": [{{"content": "{}"}}]}}"#, content);
    let req = make_request(Method::POST, "/api/v1/blobs", Some(upload_body));
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let body_bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let result: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    let hash = result["ids"][0].as_str().unwrap().to_string();
    assert!(!hash.is_empty());
}

#[tokio::test]
async fn test_upload_blob_above_the_rest_limit() {
    let (_tmp, app) = make_app().await;
    // 40 MiB raw -> ~53.6 MiB of base64 JSON: over the 50 MiB REST cap, under the
    // blob route's own cap. This is the shape of a machine-design repo's CAD export.
    use base64::Engine;
    let raw = vec![0u8; 40 * 1024 * 1024];
    let content = base64::engine::general_purpose::STANDARD.encode(&raw);
    let upload_body = format!(r#"{{"blobs": [{{"content": "{}"}}]}}"#, content);
    assert!(upload_body.len() > 50 * 1024 * 1024);
    let req = make_request(Method::POST, "/api/v1/blobs", Some(upload_body));
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body_bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let result: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    use sha2::{Digest, Sha256};
    let expected = Sha256::digest(&raw)
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect::<String>();
    assert_eq!(result["ids"][0].as_str().unwrap(), expected);
}

#[tokio::test]
async fn test_other_routes_keep_the_rest_body_limit() {
    let (_tmp, app) = make_app().await;
    use base64::Engine;
    let tree_body = |raw: usize| {
        let content = base64::engine::general_purpose::STANDARD.encode(vec![0u8; raw]);
        format!(
            r#"{{"trees": [{{"entries": [{{"name": "a", "kind": "Blob", "content": "{}"}}]}}]}}"#,
            content
        )
    };
    // Just under the router-level 50 MiB cap: this route still takes the body, whatever
    // the handler then says about the payload; it never answers 413 below the cap.
    // Dropping the router-level layer would fall back to axum's 2 MiB default, and a
    // 40 MiB router cap would refuse this body - both turn the assertion red.
    // Review replays: MUT:drop-router-level-layer, MUT:router-cap-40mib.
    let under = tree_body(36 * 1024 * 1024);
    assert!(under.len() > 40 * 1024 * 1024 && under.len() < 50 * 1024 * 1024);
    let resp = app
        .clone()
        .oneshot(make_request(Method::POST, "/api/v1/trees", Some(under)))
        .await
        .unwrap();
    assert_ne!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    // Over the cap: refused before the handler runs.
    let over = tree_body(40 * 1024 * 1024);
    assert!(over.len() > 50 * 1024 * 1024);
    let resp = app
        .oneshot(make_request(Method::POST, "/api/v1/trees", Some(over)))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn test_blob_route_body_cap_boundary() {
    // The route cap must stay a bounded value: a 64 MiB body (just over half the cap) is
    // accepted and one just over 128 MiB is refused. Lowering the cap to 64 MiB or
    // disabling the layer always turns the matching assertion red.
    // Review replays: MUT:cap-64-mib, MUT:disable-layer. This pins a window, not the
    // exact number: a cap of 100 MiB would still pass both cases.
    let (_tmp, app) = make_app().await;
    use base64::Engine;
    let encode = |raw: usize| base64::engine::general_purpose::STANDARD.encode(vec![0u8; raw]);
    // 48 MiB raw -> 64 MiB base64 -> just over half the cap: a 64 MiB cap would refuse it.
    let under = format!(
        r#"{{"blobs": [{{"content": "{}"}}]}}"#,
        encode(48 * 1024 * 1024)
    );
    assert!(under.len() > 64 * 1024 * 1024 && under.len() < 128 * 1024 * 1024);
    let resp = app
        .clone()
        .oneshot(make_request(Method::POST, "/api/v1/blobs", Some(under)))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    // 96 MiB raw -> 128 MiB base64 -> over the cap: an unbounded route would accept it.
    let over = format!(
        r#"{{"blobs": [{{"content": "{}"}}]}}"#,
        encode(96 * 1024 * 1024)
    );
    assert!(over.len() > 128 * 1024 * 1024);
    let resp = app
        .oneshot(make_request(Method::POST, "/api/v1/blobs", Some(over)))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn test_get_blob_not_found() {
    let (_tmp, app) = make_app().await;
    let req = make_request(
        Method::GET,
        "/api/v1/blob/deadbeef00000000deadbeef00000000deadbeef00000000deadbeef00000000",
        None,
    );
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_get_tree_not_found() {
    let (_tmp, app) = make_app().await;
    let req = make_request(
        Method::GET,
        "/api/v1/tree/deadbeef00000000deadbeef00000000deadbeef00000000deadbeef00000000",
        None,
    );
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_list_workspaces() {
    let (_tmp, app) = make_app().await;
    let req = make_request(Method::GET, "/api/v1/workspaces", None);
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_list_snapshots() {
    let (_tmp, app) = make_app().await;
    let req = make_request(Method::GET, "/api/v1/snapshots", None);
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_create_workspace() {
    let (_tmp, app) = make_app().await;
    let body = r#"{"workspace": {"name": "test-ws", "head": "noa_base", "base": "noa_base", "agent_id": null, "last_seq": 0, "created_at": 1000, "updated_at": 1000}}"#.to_string();
    let req = make_request(Method::POST, "/api/v1/workspaces", Some(body));
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn test_upload_trees() {
    let (_tmp, app) = make_app().await;
    let body =
        r#"{"trees": [{"entries": [{"name": "main.rs", "kind": "Blob", "id": "hash123"}]}]}"#
            .to_string();
    let req = make_request(Method::POST, "/api/v1/trees", Some(body));
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_create_snapshot() {
    let (_tmp, app) = make_app().await;
    // Compute the expected content-addressed snapshot ID
    let expected_id = libnoa::snapshot::content_addressed_snapshot_id_with_ts(
        "tree123",
        &[],
        "default",
        "test",
        "test snapshot",
        1000,
    );
    let body = format!(
        r#"{{"snapshot": {{"id": "{}", "tree_hash": "tree123", "parents": [], "workspace": "default", "author": "test", "timestamp": 1000, "message": "test snapshot"}}}}"#,
        expected_id
    );
    let req = make_request(Method::POST, "/api/v1/snapshots", Some(body));
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
}

fn make_request_no_auth(method: Method, uri: &str, body: Option<String>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        builder.body(Body::from(b)).unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    }
}

fn make_request_with_token(
    method: Method,
    uri: &str,
    token: &str,
    body: Option<String>,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("Authorization", format!("Bearer {}", token));
    if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        builder.body(Body::from(b)).unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    }
}

#[tokio::test]
async fn test_no_token_rejected() {
    let tmp = tempfile::TempDir::new().unwrap();
    let db = Arc::new(
        redb::Database::builder()
            .create(tmp.path().join("no-token-test.redb"))
            .unwrap(),
    );
    let state = AppState::new(db);
    let app = router(state);
    let req = make_request_no_auth(Method::GET, "/api/v1/refs", None);
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_wrong_token_rejected() {
    let (_tmp, app) = make_app().await;
    let req = make_request_with_token(Method::GET, "/api/v1/refs", "wrong-token", None);
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_missing_auth_header_rejected() {
    let (_tmp, app) = make_app().await;
    let req = make_request_no_auth(Method::GET, "/api/v1/refs", None);
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_empty_bearer_rejected() {
    let (_tmp, app) = make_app().await;
    let req = make_request_with_token(Method::GET, "/api/v1/refs", "", None);
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_push_ref_invalid_name_rejected() {
    let (_tmp, app) = make_app().await;
    let body = r#"{"name": "../etc/passwd", "id": "noa_test123"}"#.to_string();
    let req = make_request(Method::POST, "/api/v1/refs", Some(body));
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_push_ref_name_with_control_chars_rejected() {
    let (_tmp, app) = make_app().await;
    let body = r#"{"name": "main\nextra", "id": "noa_test123"}"#.to_string();
    let req = make_request(Method::POST, "/api/v1/refs", Some(body));
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_push_ref_name_starts_with_dot_rejected() {
    let (_tmp, app) = make_app().await;
    let body = r#"{"name": ".hidden", "id": "noa_test123"}"#.to_string();
    let req = make_request(Method::POST, "/api/v1/refs", Some(body));
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_push_ref_name_starts_with_dash_rejected() {
    let (_tmp, app) = make_app().await;
    let body = r#"{"name": "-flag", "id": "noa_test123"}"#.to_string();
    let req = make_request(Method::POST, "/api/v1/refs", Some(body));
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_push_ref_name_with_double_dot_rejected() {
    let (_tmp, app) = make_app().await;
    let body = r#"{"name": "foo..bar", "id": "noa_test123"}"#.to_string();
    let req = make_request(Method::POST, "/api/v1/refs", Some(body));
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

async fn make_rate_limited_app() -> (tempfile::TempDir, axum::Router) {
    let tmp = tempfile::TempDir::new().unwrap();
    let db = Arc::new(
        redb::Database::builder()
            .create(tmp.path().join("rate-limit-test.redb"))
            .unwrap(),
    );
    let state = AppState::new(db)
        .with_api_token(TEST_API_TOKEN.to_string())
        .with_rate_limit(3, 60);
    let app = router(state);
    (tmp, app)
}

fn make_request_with_connect_info(
    method: Method,
    uri: &str,
    addr: std::net::SocketAddr,
    body: Option<String>,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("Authorization", format!("Bearer {}", TEST_API_TOKEN))
        .extension(ConnectInfo(addr));
    if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        builder.body(Body::from(b)).unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    }
}

#[tokio::test]
async fn test_rate_limit_per_ip_independent_buckets() {
    let (_tmp, app) = make_rate_limited_app().await;

    let addr_a: std::net::SocketAddr = "127.0.0.1:1111".parse().unwrap();
    let addr_b: std::net::SocketAddr = "127.0.0.2:2222".parse().unwrap();

    for _ in 0..3 {
        let req = make_request_with_connect_info(Method::GET, "/api/v1/refs", addr_a, None);
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    let req = make_request_with_connect_info(Method::GET, "/api/v1/refs", addr_a, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);

    let req = make_request_with_connect_info(Method::GET, "/api/v1/refs", addr_b, None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

// ---- create-empty (initialize_empty on POST /api/v1/repos) ----

async fn body_json(resp: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

/// The create-empty mode: 201 with the repo metadata, and the initial ref
/// `<name>/<branch>` = `noa_empty` is immediately listed by GET /api/v1/refs.
#[tokio::test]
async fn test_create_empty_returns_201_and_lists_the_noa_empty_ref() {
    let (_tmp, app) = make_app().await;
    let req = make_request(
        Method::POST,
        "/api/v1/repos",
        Some(r#"{"name":"empty-repo","initialize_empty":true}"#.to_string()),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = body_json(resp).await;
    assert_eq!(body["name"], "empty-repo");
    assert_eq!(body["default_branch"], "master");

    let req = make_request(Method::GET, "/api/v1/refs", None);
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let refs = body_json(resp).await;
    let entries = refs.as_array().unwrap();
    assert_eq!(entries.len(), 1, "exactly the initial ref: {refs}");
    assert_eq!(entries[0]["name"], "empty-repo/master");
    assert_eq!(entries[0]["id"], "noa_empty");
}

/// Create-only: creating empty over an existing repo row is a conflict and
/// the row metadata is untouched.
#[tokio::test]
async fn test_create_empty_conflicts_with_existing_repo_row() {
    let (_tmp, app) = make_app().await;
    // Legacy registration first (no flag).
    let req = make_request(
        Method::POST,
        "/api/v1/repos",
        Some(r#"{"name":"dup-row","description":"legacy"}"#.to_string()),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);

    let req = make_request(
        Method::POST,
        "/api/v1/repos",
        Some(
            r#"{"name":"dup-row","description":"should not land","initialize_empty":true}"#
                .to_string(),
        ),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);

    // The row is unchanged and no ref appeared.
    let req = make_request(Method::GET, "/api/v1/repos/dup-row", None);
    let resp = app.clone().oneshot(req).await.unwrap();
    let body = body_json(resp).await;
    assert_eq!(body["description"], "legacy");
    let req = make_request(Method::GET, "/api/v1/refs", None);
    let resp = app.oneshot(req).await.unwrap();
    let refs = body_json(resp).await;
    assert!(refs.as_array().unwrap().is_empty(), "no ref: {refs}");
}

/// Create-only: an existing initial ref (whatever its value) makes the
/// create-empty call a conflict and the ref value survives byte-identical.
#[tokio::test]
async fn test_create_empty_conflicts_with_existing_ref() {
    let (_tmp, app) = make_app().await;
    let req = make_request(
        Method::POST,
        "/api/v1/refs",
        Some(r#"{"name":"dup-ref/master","id":"noa_empty"}"#.to_string()),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);

    let req = make_request(
        Method::POST,
        "/api/v1/repos",
        Some(r#"{"name":"dup-ref","initialize_empty":true}"#.to_string()),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);

    let req = make_request(Method::GET, "/api/v1/repos/dup-ref", None);
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

/// Legacy path: without the flag nothing creates or touches refs (the old
/// metadata-only upsert is byte-compatible).
#[tokio::test]
async fn test_legacy_registration_does_not_create_refs() {
    let (_tmp, app) = make_app().await;
    let req = make_request(
        Method::POST,
        "/api/v1/repos",
        Some(r#"{"name":"legacy-repo","default_branch":"trunk"}"#.to_string()),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let req = make_request(Method::GET, "/api/v1/refs", None);
    let resp = app.oneshot(req).await.unwrap();
    let refs = body_json(resp).await;
    assert!(
        refs.as_array().unwrap().is_empty(),
        "legacy registration must not create refs: {refs}"
    );
}

/// Re-registering an empty-created repo WITHOUT the flag updates metadata
/// only: the initial ref stays exactly as created.
#[tokio::test]
async fn test_legacy_upsert_keeps_the_created_empty_ref() {
    let (_tmp, app) = make_app().await;
    let req = make_request(
        Method::POST,
        "/api/v1/repos",
        Some(r#"{"name":"kept","initialize_empty":true}"#.to_string()),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let req = make_request(
        Method::POST,
        "/api/v1/repos",
        Some(r#"{"name":"kept","description":"relabeled"}"#.to_string()),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let req = make_request(Method::GET, "/api/v1/refs", None);
    let resp = app.oneshot(req).await.unwrap();
    let refs = body_json(resp).await;
    let entries = refs.as_array().unwrap();
    assert_eq!(entries.len(), 1, "the initial ref survives: {refs}");
    assert_eq!(entries[0]["id"], "noa_empty");
}

/// Invalid payloads answer 400 and leave neither row nor ref.
#[tokio::test]
async fn test_create_empty_rejects_invalid_payloads() {
    for body in [
        r#"{"name":"Bad_Name","initialize_empty":true}"#,
        r#"{"name":"ok-name","default_branch":"-lead","initialize_empty":true}"#,
        r#"{"name":"ok-name","default_branch":"a~b","initialize_empty":true}"#,
        r#"{"name":"ok-name","default_branch":"trail.","initialize_empty":true}"#,
    ] {
        let (_tmp, app) = make_app().await;
        let req = make_request(Method::POST, "/api/v1/repos", Some(body.to_string()));
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "body: {body}");
        let req = make_request(Method::GET, "/api/v1/refs", None);
        let resp = app.oneshot(req).await.unwrap();
        let refs = body_json(resp).await;
        assert!(refs.as_array().unwrap().is_empty(), "no ref: {refs}");
    }
}
/// Pin S1 (adv+seam) over HTTP: a branch whose composed ref name breaks
/// the shared ref rules answers 400 and leaves neither row nor ref.
#[tokio::test]
async fn test_create_empty_rejects_invalid_composed_ref() {
    for body in [
        r#"{"name":"ok-name","default_branch":"a~b","initialize_empty":true}"#,
        r#"{"name":"ok-name","default_branch":"a^b","initialize_empty":true}"#,
        r#"{"name":"ok-name","default_branch":"a:b","initialize_empty":true}"#,
        r#"{"name":".hidden","initialize_empty":true}"#,
        r#"{"name":"ok-name","default_branch":"a//b","initialize_empty":true}"#,
    ] {
        let (_tmp, app) = make_app().await;
        let req = make_request(Method::POST, "/api/v1/repos", Some(body.to_string()));
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "body: {body}");
        let req = make_request(Method::GET, "/api/v1/refs", None);
        let resp = app.clone().oneshot(req).await.unwrap();
        let refs = body_json(resp).await;
        assert!(refs.as_array().unwrap().is_empty(), "no ref: {refs}");
    }
}

/// Pin S2 (seam) over HTTP: deleting the repo removes its refs (verified
/// through the storage surface the server itself reads), a prefix
/// neighbour survives, and recreate-empty answers 201.
#[tokio::test]
async fn test_delete_repo_clears_refs_and_allows_recreate() {
    let (tmp, app) = make_app().await;
    // Create two empty repos: the victim and a prefix neighbour.
    for name in ["repo", "repo-long"] {
        let body = format!(r#"{{"name":"{name}","initialize_empty":true}}"#);
        let req = make_request(Method::POST, "/api/v1/repos", Some(body));
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED, "{name}");
    }

    // The delete-then-recreate lifecycle.
    let req = make_request(Method::DELETE, "/api/v1/repos/repo", None);
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    let req = make_request(Method::GET, "/api/v1/refs", None);
    let resp = app.clone().oneshot(req).await.unwrap();
    let refs = body_json(resp).await;
    let names: Vec<&str> = refs
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec!["repo-long/master"],
        "only the prefix neighbour remains: {names:?}"
    );

    // Recreate succeeds — the orphan-ref conflict is gone.
    let req = make_request(
        Method::POST,
        "/api/v1/repos",
        Some(r#"{"name":"repo","initialize_empty":true}"#.to_string()),
    );
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Sanity: the neighbour row is still resolvable.
    let req = make_request(Method::GET, "/api/v1/repos/repo-long", None);
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let _ = tmp;
}

/// Reserving the replica namespace is a client error on BOTH public repo
/// registration modes, never a storage 500 and never a persisted row.
#[tokio::test]
async fn test_reserved_mirror_repo_is_400_on_both_registration_paths() {
    let (_tmp, app) = make_app().await;
    for body in [
        r#"{"name":"mirror"}"#,
        r#"{"name":"mirror","initialize_empty":true}"#,
    ] {
        let req = make_request(Method::POST, "/api/v1/repos", Some(body.to_string()));
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "body: {body}");
    }
    let req = make_request(Method::GET, "/api/v1/repos/mirror", None);
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}
