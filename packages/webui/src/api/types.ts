// Wire types for the noa server API.
//
// These are HAND-WRITTEN today because the server speaks axum/handlers with
// serde structs and no ts-rs export yet. The PLANA step of this branch
// replaces this file with `#[derive(TS)]` output (ts-rs `export =` into
// src/bindings) so the contract has exactly one author: the Rust side.
// Until then every field here cites the struct it mirrors.

/** Mirrors `server::pr_store::PrRecord`. */
export interface MergeRequestRecord {
  number: number;
  repo: string;
  title: string;
  body: string;
  /** `open` | `closed` | `merged`. */
  state: string;
  /** Base workspace name (merge target). */
  base: string;
  /** Head workspace name (merge source). */
  head: string;
  base_snapshot: string;
  author: string;
  /** Unix seconds. */
  created_at: number;
  merge_snapshot?: string | null;
  metadata?: MergeRequestMetadata | null;
}

export interface MergeRequestMetadata {
  [key: string]: unknown;
}

/** Mirrors `server::repo_registry::RepoEntry`. */
export interface ProjectRecord {
  name: string;
  description?: string | null;
  default_branch: string;
  /** `mirror` | `manual`. */
  origin: string;
  /** Unix microseconds. */
  created_us: number;
}

/** Mirrors `server::user_registry::UserEntry` (the public projection; the
 *  server never returns `token_sha256`). */
export interface UserRecord {
  name: string;
  /** `admin` | `operator` | `reader`. */
  role: string;
  created_us: number;
}

/** Mirrors `server::run_registry::RunRecord`. */
export interface RunRecord {
  repo: string;
  number: number;
  head_sha: string;
  kind: string;
  /** `queued` | `running` | `success` | `failure` | `cancelled`. */
  status: string;
  actor: string;
  started_us: number;
  finished_us?: number | null;
  log_ref?: string | null;
  summary?: string | null;
}

/** Mirrors the snapshot summary the server lists. */
export interface SnapshotRecord {
  id: string;
  tree_hash: string;
  parents: string[];
  workspace: string;
  author: string;
  timestamp: number;
  message: string;
}

/** Mirrors `handlers::list_workspaces`' entry. */
export interface WorkspaceRecord {
  name: string;
  head: string;
  base: string;
  agent_id?: string | null;
  last_seq: number;
  created_at: number;
  updated_at: number;
}

/** Mirrors a registry tree node (`handlers::get_tree`). */
export interface TreeRecord {
  path: string;
  hash: string;
  mode: string;
  /** `file` | `dir` | `symlink`. */
  kind: string;
  size: number;
}

export type ErrorKind = "unauthorized" | "forbidden" | "notFound" | "network" | "server" | "unknown";

export class GatewayError extends Error {
  readonly kind: ErrorKind;
  readonly status: number;

  constructor(message: string, kind: ErrorKind, status: number) {
    super(message);
    this.name = "GatewayError";
    this.kind = kind;
    this.status = status;
  }
}
