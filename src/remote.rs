mod noa_server;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

pub use noa_server::{
    pull_from_server, pull_plan_from_server, select_ref, split_remote_url, NoaServerBackend,
    PlannedLeaf, PullOutcome, PullPlan, CONNECT_TIMEOUT, DEFAULT_MAX_PAGES, DEFAULT_PAGE_SIZE,
    MAX_BLOB_BODY_BYTES, MAX_EXPANDED_BYTES, MAX_JSON_BODY_BYTES, MAX_PAGE_SIZE, MAX_RETRIES,
    MAX_RETRY_DELAY, MAX_TOTAL_BLOBS, MAX_TOTAL_BLOB_BYTES, MAX_TOTAL_ENTRIES, MAX_TREE_DEPTH,
    PROTOCOL, REQUEST_TIMEOUT,
};

use crate::error::Result;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushSpec {
    pub src: String,
    pub dst: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FetchSpec {
    pub src: String,
    pub dst: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteRef {
    pub name: String,
    pub commit_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushResult {
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FetchResult {
    pub refs: Vec<RemoteRef>,
}

// See src/object/mod.rs: clippy(1.99) double_must_use on async_trait (H15).
#[allow(clippy::double_must_use)]
#[async_trait]
pub trait RemoteBackend: Send + Sync {
    fn protocol(&self) -> &str;
    async fn push(&self, url: &str, specs: &[PushSpec]) -> Result<PushResult>;
    async fn fetch(&self, url: &str, specs: &[FetchSpec]) -> Result<FetchResult>;
    async fn list_refs(&self, url: &str) -> Result<Vec<RemoteRef>>;
}
