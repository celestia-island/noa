// A merge request's COMMITS, each expandable in place into its own diff.
//
// The server has no per-commit diff method and needs none: every snapshot
// record carries its parents, so a commit's diff is `diff.snapshots` (then
// `diff.file` per opened path) between the commit and its FIRST parent -- the
// one a merge commit (two parents) is compared with as well, which the row
// says; a combined diff is out of scope -- or, for a root commit with no
// parents, the `noa_empty` sentinel, which the server reads as the empty tree,
// so every file in a root commit reads as added.
//
// The reads are lazy and kept: a collapsed row costs nothing, the first
// expansion reads that commit's file list once and the answer stays by commit
// id (snapshots are immutable, so a kept list cannot go stale) -- re-expanding
// is free. Only the expanded commit is ever in flight. The open file's hunks
// load through the merge folder's shared inline panel (MrDiffFileList), one
// file at a time, stale reads dropped.
//
// One commit is expanded at a time, `?commit=` names it and `?file=` names the
// file open inside it -- the COMMITS tab's own two params (the Changes tab
// reads `file` for the request's whole diff; the page drops the commits tab's
// selection when the reader leaves it). A click writes the route and the
// route drives the expansion, so a deep link and the click take the one path
// (every toggle is a `replace`, so the history gains no entry).

import { computed, defineComponent, reactive, ref, watch, type PropType } from "vue";
import { useRoute, useRouter } from "vue-router";

import { HkBadge, HkButton, HkSkeleton, HkTable, HkTableRowSpanField } from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { GatewayError } from "@/api/types";
import type { DiffSnapshotsParams, FileDiffWire } from "@/bindings";
import { PageState } from "@/components/PageState";
import { toGatewayError } from "@/composables/useAsyncData";
import { useT } from "@/i18n";

import { MrDiffFileList } from "./MrDiffFileList";
import { commitDiffBase, useDiffPanel } from "./diffFormat";

import "./merge.scss";

/** One commit of the branch as the table renders it: the snapshot record's
 *  own fields plus its parents, which name the diff's base side. */
export interface CommitRow {
  /** The table's row key: the snapshot id. */
  key: string;
  sha: string;
  message: string;
  author: string;
  when: string;
  /** The snapshot's parents in the server's order; a merge commit has two,
   *  a root commit none. */
  parents: string[];
}

/** The panel under a row: a span row carrying the commit it belongs to. Its
 *  key differs from the commit row's so the keyed diff never collides. */
interface CommitSpanRow {
  key: string;
  [HkTableRowSpanField]: true;
  commit: CommitRow;
}

/** One commit's file-list read: in flight, failed (Retry reads again), or
 *  answered and kept. */
type CommitRead =
  | { status: "loading" }
  | { status: "error"; error: GatewayError }
  | { status: "ready"; files: FileDiffWire[] };

/** A route param as a non-empty string, or null. */
function queryText(value: unknown): string | null {
  return typeof value === "string" && value !== "" ? value : null;
}

export const MrCommitDiff = defineComponent({
  name: "MrCommitDiff",
  props: {
    /** The branch's commits, newest first. */
    commits: { type: Array as PropType<CommitRow[]>, required: true },
  },
  setup(props) {
    const { t } = useT();
    const route = useRoute();
    const router = useRouter();

    const columns = computed(() => [
      { key: "expand", title: t("commits.col.changes"), width: "3rem", copyable: false },
      { key: "sha", title: t("commits.col.sha"), width: "9rem", copyable: true },
      { key: "message", title: t("commits.col.message"), singleLine: true, minWidth: "14rem" },
      { key: "author", title: t("commits.col.author"), width: "8rem", singleLine: true },
      { key: "when", title: t("commits.col.date"), width: "12rem", singleLine: true },
    ]);

    /** The one expanded commit; null while every row is collapsed. */
    const expanded = ref<string | null>(null);
    /** The file open inside the expanded commit. */
    const openPath = ref<string | null>(null);
    const panel = useDiffPanel();

    // ── the per-commit reads, kept by commit id ───────────────────────
    // One `diff.snapshots` per commit, ever: the first expansion reads, the
    // answer stays (snapshots are immutable) and a collapsed row reads
    // nothing. A failed read is not kept -- Retry reads again.
    const reads = reactive(new Map<string, CommitRead>());

    function commitOf(sha: string): CommitRow | undefined {
      return props.commits.find((row) => row.sha === sha);
    }

    /** The pair one commit's own diff is read between: both sides are
     *  always named (the sentinel stands in for a missing parent), so it is
     *  the very params `diff.snapshots` takes. */
    function pairOf(commit: CommitRow): DiffSnapshotsParams {
      return { base: commitDiffBase(commit.parents), head: commit.sha };
    }

    function filesOf(sha: string): FileDiffWire[] {
      const read = reads.get(sha);
      return read?.status === "ready" ? read.files : [];
    }

    /** Per-commit read sequence: a list read may land only into the key it
     *  was issued for, and only while it is still the newest attempt for that
     *  key -- a retry that replaced the entry must not be overwritten by the
     *  attempt it replaced. Reads for OTHER commits are independent: a slow
     *  answer for commit A lands in A's slot while commit B is expanded, so
     *  the body on screen (B's) never shows A's files, and going back to A
     *  needs no second read. */
    const readSeq = new Map<string, number>();

    async function ensure(sha: string): Promise<void> {
      const kept = reads.get(sha);
      if (kept && kept.status !== "error") return;
      const commit = commitOf(sha);
      if (!commit) return;
      const mine = (readSeq.get(sha) ?? 0) + 1;
      readSeq.set(sha, mine);
      reads.set(sha, { status: "loading" });
      try {
        const result = await gateway.diffSnapshots(pairOf(commit));
        if (readSeq.get(sha) !== mine) return;
        reads.set(sha, { status: "ready", files: result.files });
      } catch (error) {
        if (readSeq.get(sha) !== mine) return;
        reads.set(sha, { status: "error", error: toGatewayError(error) });
      }
    }

    function retryCommit(sha: string): void {
      reads.delete(sha);
      void ensure(sha);
    }

    // ── URL state: `?commit=` names the expanded commit, `?file=` the file
    //    open inside it ─────────────────────────────────────────────────
    const requestedCommit = computed(() => queryText(route.query["commit"]));
    const requestedFile = computed(() => queryText(route.query["file"]));

    /** Keep the route naming the expansion; a collapsed commit takes its
     *  file with it (a `?file=` with no `?commit=` opens nothing). */
    function syncQuery(commit: string | null, file: string | null): void {
      const query = { ...route.query };
      if (commit === null) {
        delete query["commit"];
        delete query["file"];
      } else {
        query["commit"] = commit;
        if (file === null) delete query["file"];
        else query["file"] = file;
      }
      void router.replace({ query });
    }

    /** A row's toggle: expand it, or collapse it when it is the expanded one. */
    function toggleCommit(sha: string): void {
      syncQuery(expanded.value === sha ? null : sha, null);
    }

    /** A file's click: open it, or close it when it is the open one. */
    function toggleFile(path: string): void {
      const commit = expanded.value;
      if (commit === null) return;
      syncQuery(commit, openPath.value === path ? null : path);
    }

    function reloadPanel(path: string): void {
      const commit = expanded.value;
      if (commit === null) return;
      const row = commitOf(commit);
      if (row) void panel.load(pairOf(row), path, filesOf(commit));
    }

    // The route drives the expansion and the panel -- a click above wrote the
    // route; a deep link or back / forward arrives here directly -- and so
    // does the expanded commit's read: `?file=` opens once the list names
    // it. The reads are the watch's business too, so a list that lands later
    // still opens the file the URL asked for.
    watch(
      [
        requestedCommit,
        requestedFile,
        () => props.commits,
        () => (expanded.value === null ? undefined : reads.get(expanded.value)),
      ],
      () => {
        const wanted = requestedCommit.value;
        const wantedFile = requestedFile.value;
        // A `?commit=` the list does not name (not yet, or never) expands
        // nothing; the URL is left alone, like the Changes tab's `?file=`.
        const next =
          wanted !== null && props.commits.some((row) => row.sha === wanted) ? wanted : null;
        if (next !== expanded.value) {
          expanded.value = next;
          // The open file belonged to the other commit (or to none): a read
          // still in flight for it is stale from here on.
          openPath.value = null;
          void panel.load({ base: null, head: null }, null, []);
          if (next !== null) void ensure(next);
        }
        if (next === null) return;
        const row = commitOf(next);
        if (!row) return;
        const pair = pairOf(row);
        const files = filesOf(next);
        const open = openPath.value;
        // A list that no longer names the open file closes the panel (URL too).
        if (open !== null && !files.some((file) => file.path === open)) {
          openPath.value = null;
          void panel.load(pair, null, files);
          if (wantedFile === open) syncQuery(next, null);
          return;
        }
        if (wantedFile === open) return;
        // A `?file=` the list does not name (not yet, or never) shows
        // nothing: the panel never claims a file the commit did not change.
        if (wantedFile === null || !files.some((file) => file.path === wantedFile)) {
          if (open !== null) {
            openPath.value = null;
            void panel.load(pair, null, files);
          }
          return;
        }
        openPath.value = wantedFile;
        void panel.load(pair, wantedFile, files);
      },
      { immediate: true },
    );

    // The expanded commit's body is a span row right under its row.
    const rows = computed<Array<CommitRow | CommitSpanRow>>(() => {
      const out: Array<CommitRow | CommitSpanRow> = [];
      for (const commit of props.commits) {
        out.push(commit);
        if (expanded.value === commit.sha) {
          out.push({ key: `${commit.sha}\u0000diff`, [HkTableRowSpanField]: true, commit });
        }
      }
      return out;
    });

    function renderCommitBody(commit: CommitRow) {
      const read = reads.get(commit.sha);
      if (!read || read.status === "loading") {
        return (
          <div class="noa-diff-skeleton" role="status" aria-label={t("mr.changes.diff.loading")}>
            <HkSkeleton height="0.9rem" />
            <HkSkeleton height="0.9rem" width="72%" />
            <HkSkeleton height="0.9rem" width="45%" />
          </div>
        );
      }
      if (read.status === "error") {
        return <PageState error={read.error} onRetry={() => retryCommit(commit.sha)} />;
      }
      if (read.files.length === 0) {
        return <p class="noa-muted">{t("mr.commits.noChanges")}</p>;
      }
      return (
        <div class="noa-stack">
          <div class="noa-file-summary">
            <span>{t("mr.changes.summary", { count: read.files.length })}</span>
            {commit.parents.length > 1 ? (
              <span class="noa-file-caption">{t("mr.commits.mergeHint")}</span>
            ) : null}
            {commit.parents.length === 0 ? (
              <span class="noa-file-caption">{t("mr.commits.rootHint")}</span>
            ) : null}
          </div>
          <MrDiffFileList
            files={read.files}
            openPath={openPath.value}
            panel={panel.state.value}
            onToggle={toggleFile}
            onRetry={reloadPanel}
          />
        </div>
      );
    }

    return () => (
      <HkTable
        columns={columns.value}
        rows={rows.value}
        rowKey="key"
        v-slots={{
          "cell-expand": ({ row }: { row: Record<string, unknown> }) => {
            const commit = row as unknown as CommitRow;
            const open = expanded.value === commit.sha;
            return (
              <HkButton
                variant="ghost"
                size="xs"
                aria-expanded={open}
                ariaLabel={open ? t("mr.commits.collapse") : t("mr.commits.expand")}
                onClick={() => toggleCommit(commit.sha)}
              >
                {open ? "▾" : "▸"}
              </HkButton>
            );
          },
          "cell-message": ({ row }: { row: Record<string, unknown> }) => {
            const commit = row as unknown as CommitRow;
            return (
              <span class="noa-commit-cell">
                <span class="noa-truncate">{commit.message}</span>
                {commit.parents.length > 1 ? (
                  // The marker's tooltip says what the expansion will
                  // compare: the first parent.
                  <span class="noa-commit-merge" title={t("mr.commits.mergeHint")}>
                    <HkBadge size="sm">{t("mr.commits.merge")}</HkBadge>
                  </span>
                ) : null}
              </span>
            );
          },
          "span-row": ({ row }: { row: Record<string, unknown> }) => {
            const commit = (row as unknown as CommitSpanRow).commit;
            return <div class="noa-commit-diff">{renderCommitBody(commit)}</div>;
          },
        }}
      />
    );
  },
});

