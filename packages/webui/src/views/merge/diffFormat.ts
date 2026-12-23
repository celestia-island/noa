// The diff vocabulary the merge request's CHANGES tab and its COMMITS tab
// (an expanded commit) share: the server's changed-path rows as the file
// table lists them, its hunks as hikari's `HkDiffViewer` reads them, and the
// ONE inline panel both tabs open under a file -- the same stale-read guard,
// the same binary / gitlink / truncated verdicts, the same retry.
//
// A commit's own diff needs no method of its own: every snapshot record
// carries its parents, so `diff.snapshots` (and `diff.file`) between the
// commit and its FIRST parent is that diff -- for a merge commit too, which is
// compared with its first parent (no combined diff exists) -- and a ROOT
// commit (no parents) is compared with the `noa_empty` sentinel, which the
// server resolves to the empty tree without a store read, so every file in a
// root commit reads as added.

import { shallowRef } from "vue";

import type { BadgeVariant } from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { GatewayError } from "@/api/types";
import type { DiffFileResult, FileDiffKindWire, FileDiffWire } from "@/bindings";
import { toGatewayError } from "@/composables/useAsyncData";

/** The changed paths, in the order the kinds are listed in: added, modified,
 *  deleted. An empty kind keeps no band at all (a "Deleted (0)" heading is
 *  noise, not information). */
export const KIND_ORDER: FileDiffKindWire[] = ["added", "modified", "deleted"];

export const KIND_VARIANT: Record<FileDiffKindWire, BadgeVariant> = {
  added: "success",
  modified: "info",
  deleted: "error",
};

/** One changed path as the server lists it. */
export type ChangeFile = Pick<FileDiffWire, "path" | "kind">;

/** The file table's row: the path plus its key (unique within one list). */
export interface ChangesRow extends ChangeFile {
  key: string;
}

/** The two snapshots a diff is read between; either side is null when the
 *  list that was compared named none. */
export interface DiffPair {
  base: string | null;
  head: string | null;
}

export type PanelState =
  | { kind: "closed" }
  | { kind: "loading" }
  | { kind: "error"; error: GatewayError }
  | { kind: "deleted" }
  | { kind: "ready"; result: DiffFileResult; headKind: string | null };

/** The sentinel the server reads as the empty tree (`snapshot::EMPTY_SNAPSHOT`,
 *  `SnapshotId::is_empty`): the base side of a root commit's diff. */
export const EMPTY_SNAPSHOT = "noa_empty";

/** The base side of one commit's own diff: its FIRST parent -- the one a
 *  merge commit (two parents) is compared with as well -- or the empty
 *  sentinel for a root commit, whose every file then reads as added. */
export function commitDiffBase(parents: readonly string[]): string {
  return parents[0] ?? EMPTY_SNAPSHOT;
}

/** The directory a full tree path lives in; "" is the root (the server
 *  reads an absent path as the root). */
export function directoryOf(filePath: string): string {
  const slash = filePath.lastIndexOf("/");
  return slash <= 0 ? "" : filePath.slice(0, slash);
}

const LINE_PREFIX: Record<DiffFileResult["hunks"][number]["lines"][number]["kind"], string> = {
  context: " ",
  addition: "+",
  deletion: "-",
};

/** The server's hunks as the unified-diff text `HkDiffViewer` parses. The
 *  hunk numbers ARE the `@@` numbers, so the viewer re-derives the same
 *  gutters git's own output would give it; a line is its kind's prefix plus
 *  its text (already terminator-free). */
export function toUnifiedDiff(result: DiffFileResult): string {
  const out: string[] = [];
  for (const hunk of result.hunks) {
    out.push(`@@ -${hunk.old_start},${hunk.old_lines} +${hunk.new_start},${hunk.new_lines} @@`);
    for (const line of hunk.lines) out.push(LINE_PREFIX[line.kind] + line.text);
  }
  return out.join("\n") + "\n";
}

/** The one inline diff panel: the state of the file open under a list, read
 *  through `diff.file` for the pair the list was compared with. The owner
 *  names the open path (and the URL); this reads it. */
export function useDiffPanel() {
  const state = shallowRef<PanelState>({ kind: "closed" });
  /** Bumped per open, BEFORE anything is written: a slow read must not
   *  overwrite a newer file's panel -- and an open that reads nothing must
   *  still bump it, so an earlier read in flight is already stale when it
   *  lands. */
  let seq = 0;

  /** The kind of `path`'s entry in the HEAD tree, or null when it cannot be
   *  read. Only a diagnostic for the panel's copy -- a gitlink pair is what
   *  "submodule pointer" names -- so a failed lookup never fails the diff
   *  read and falls back to the generic binary copy. */
  async function readHeadKind(head: string, path: string): Promise<string | null> {
    try {
      const snapshot = await gateway.getSnapshot({ id: head });
      const tree = await gateway.listTree({
        hash: snapshot.tree_hash,
        path: directoryOf(path),
      });
      return tree.entries.find((entry) => entry.path === path)?.kind ?? null;
    } catch {
      return null;
    }
  }

  /** Open (or close) the panel for `path`: load its hunks for `pair` -- a
   *  deleted path included, whose answer is all deletions. A path the list
   *  does not name has no diff. A null path closes it and makes any read in
   *  flight stale. */
  async function load(pair: DiffPair, path: string | null, files: readonly ChangeFile[]): Promise<void> {
    const mine = ++seq;
    if (path === null) {
      state.value = { kind: "closed" };
      return;
    }
    const file = files.find((candidate) => candidate.path === path);
    if (!file) {
      state.value = { kind: "deleted" };
      return;
    }
    state.value = { kind: "loading" };
    try {
      if (!pair.base || !pair.head) {
        throw new GatewayError("the diff reported no snapshot pair", "notFound", 404);
      }
      const result = await gateway.diffFile({ base: pair.base, head: pair.head, path });
      // `binary` does not say WHY: real binary content and a gitlink pair
      // (whose id is a commit, not file contents) answer the same. The
      // HEAD entry's type is the discriminator the copy needs.
      const headKind =
        result.binary && file.kind !== "deleted" ? await readHeadKind(pair.head, file.path) : null;
      if (mine !== seq) return;
      state.value = { kind: "ready", result, headKind };
    } catch (error) {
      if (mine !== seq) return;
      state.value = { kind: "error", error: toGatewayError(error) };
    }
  }

  return { state, load };
}
