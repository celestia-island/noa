// Wire types for the noa server API.
//
// The Rust server is the ONE author of these shapes: every record below is
// a ts-rs export (`#[ts(export)]` in src/, written by `cargo test` into
// packages/webui/src/bindings/, CI-red when stale). This module only gives the console its
// own nouns — the UI says "project" and "merge request" where the wire says
// "repo" and "pr" — and keeps the two console-only types the server does
// not (yet) export: the error class and the tree node (the files page lands
// with its endpoint).

import type { PrMetadata, PrRecord, RepoEntry, RunRecord, Snapshot, UserRecord, Workspace } from "@/bindings";

export { UserRecord as UserRecord, RunRecord as RunRecord };
export type { PrMetadata as MergeRequestMetadata };

/** `pr_store::PrRecord` — one merge request. */
export type MergeRequestRecord = PrRecord;

/** `repo_registry::RepoEntry` — one repository (the console's "project"). */
export type ProjectRecord = RepoEntry;

/** `snapshot::Snapshot` — one commit (the console's "snapshot"). */
export type SnapshotRecord = Snapshot;

/** `workspace::Workspace` — one per-agent working copy. */
export type WorkspaceRecord = Workspace;

/** A registry tree node (`handlers::get_tree`). Not yet generated: the tree
 *  endpoint has no typed export; the files page adds both together. */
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
  /** Colliding paths of a refused merge (`prs.merge` → 409), when the
   *  server sent them: the RPC error carries them in `data.conflicts`. */
  readonly conflicts?: string[];

  constructor(message: string, kind: ErrorKind, status: number, conflicts?: string[]) {
    super(message);
    this.name = "GatewayError";
    this.kind = kind;
    this.status = status;
    if (conflicts !== undefined) this.conflicts = conflicts;
  }
}
