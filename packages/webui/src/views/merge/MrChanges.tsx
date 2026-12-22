// A merge request's CHANGES: the paths `diff.pr` reports, grouped by kind,
// with each change expandable in place to its line hunks.
//
// The panel never guesses an object id. Opening a changed file resolves
// exactly the way the server documents:
//
//   `diff.pr` -> the pair it named (`base` / `head`) -> `diff.file` with the
//   row's path -> the hunks, rendered under the row.
//
// The diff renders as a SPAN row of the same table (hikari's
// `HkTableRowSpanField`) through hikari's own `HkDiffViewer`: the server's
// hunks are re-encoded as the unified-diff text that viewer parses, so the
// gutters, the addition/deletion tints and the syntax highlighting are the
// family's surface, not this panel's. One file is open at a time and the
// open one is `?file=`, so a link lands on the change it names. A deleted
// path expands into the server's deletion hunks (all deletions, because the
// head has no such file) -- what was removed, inline, not a verdict about
// it, and never offers the HEAD-file viewer: HEAD has no such file. An ADDED
// file expands the same way (its whole body reads as additions) AND keeps
// the viewer affordance, since the head file whole is what a reader of a new
// file wants. A MODIFIED file offers it only once its own panel answered
// WITHOUT `binary`: that answer is either real binary content or a gitlink
// pair (a commit id, not file contents), and the viewer -- which renders
// text -- could show neither. A gitlink pair's panel copy names it. The
// diff's `source` is shown beside the file count: a merged request compares
// its merge snapshot against its first parent, and a view that hid that
// would be claiming a pair it did not use. When the compared pair itself
// changes under an open panel (a merge, a re-read), the panel re-reads its
// hunks: a panel showing the old pair under a summary naming the new one is
// a lie.

import { computed, defineComponent, ref, watch } from "vue";
import { useRoute, useRouter } from "vue-router";

import {
  HkAlert,
  HkBadge,
  HkButton,
  HkCard,
  HkDiffViewer,
  HkSkeleton,
  HkTable,
  HkTableRowSpanField,
  languageForPath,
  type BadgeVariant,
  type HkTableSection,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { GatewayError } from "@/api/types";
import type { DiffFileResult, FileDiffKindWire } from "@/bindings";
import { PageState } from "@/components/PageState";
import { toGatewayError, useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { useT } from "@/i18n";
import { FileViewerDialog, type FileViewerState } from "@/views/browse/FileViewerDialog";
import { decodeBlobText } from "@/views/browse/blobText";

import "./merge.scss";

const KIND_ORDER: FileDiffKindWire[] = ["added", "modified", "deleted"];

const KIND_VARIANT: Record<FileDiffKindWire, BadgeVariant> = {
  added: "success",
  modified: "info",
  deleted: "error",
};

/** The wire spells the source with hyphens (`DiffPrSource`); the message keys
 *  are camelCase, so the pair is mapped explicitly and an UNKNOWN source is
 *  shown as its wire spelling rather than mislabelled. */
const SOURCE_LABEL_KEYS: Record<string, string> = {
  "head-tip": "mr.changes.source.headTip",
  "merge-snapshot": "mr.changes.source.mergeSnapshot",
};

interface ChangesRow {
  /** The table's row key: the path (unique within one list). */
  key: string;
  path: string;
  kind: FileDiffKindWire;
}

/** The panel under a row: a span row carrying the file it belongs to. Its
 *  key differs from the file row's so the keyed diff never collides. */
interface DiffPanelRow {
  key: string;
  [HkTableRowSpanField]: true;
  file: ChangesRow;
}

type PanelState =
  | { kind: "loading" }
  | { kind: "error"; error: GatewayError }
  | { kind: "deleted" }
  | { kind: "ready"; result: DiffFileResult; headKind: string | null };

/** The directory a full tree path lives in; "" is the root (the server
 *  reads an absent path as the root). */
function directoryOf(filePath: string): string {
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
function toUnifiedDiff(result: DiffFileResult): string {
  const out: string[] = [];
  for (const hunk of result.hunks) {
    out.push(`@@ -${hunk.old_start},${hunk.old_lines} +${hunk.new_start},${hunk.new_lines} @@`);
    for (const line of hunk.lines) out.push(LINE_PREFIX[line.kind] + line.text);
  }
  return out.join("\n") + "\n";
}

export const MrChanges = defineComponent({
  name: "MrChanges",
  props: {
    /** The merge request number the diff belongs to. */
    number: { type: Number, required: true },
    /** Bumped by the page after a merge/close: the compared pair changes
     *  with the request's state, so a mounted panel must re-read it. */
    reloadToken: { type: Number, default: 0 },
  },
  setup(props) {
    const { t } = useT();
    const route = useRoute();
    const router = useRouter();

    const diff = useAsyncData(() => gateway.diffPr({ number: props.number }), { poll: false });

    watch(
      () => props.number,
      () => {
        void diff.reload();
      },
    );

    watch(
      () => props.reloadToken,
      () => {
        void diff.reload();
      },
    );

    const columns = computed(() => [
      { key: "path", title: t("files.col.path") },
      { key: "kind", title: t("files.col.kind"), width: "9rem" },
    ]);

    const files = computed(() => diff.data.value?.files ?? []);

    // ── the inline diff panel (one open at a time; `?file=` names it) ──
    const openPath = ref<string | null>(null);
    const panel = ref<PanelState>({ kind: "loading" });
    /** Bumped per open, BEFORE anything is written: a slow read must not
     *  overwrite a newer file's panel -- and an open that reads nothing must
     *  still bump it, so an earlier read in flight is already stale when it
     *  lands. */
    let panelSeq = 0;

    /** The kind of `path`'s entry in the HEAD tree, or null when it cannot be
     *  read. Only a diagnostic for the panel's copy -- a gitlink pair is what
     *  "submodule pointer" names -- so a failed lookup never fails the diff
     *  read and falls back to the generic binary copy. */
    async function readHeadKind(path: string): Promise<string | null> {
      const head = diff.data.value?.head;
      if (!head) return null;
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

    /** Open (or close) the panel for a path the list names: load its hunks
     *  for the pair `diff.pr` named -- a deleted path included, whose answer
     *  is all deletions. A path this list does not name has no diff, and a
     *  path the list DROPS closes the panel (see the watch below). */
    async function loadPanel(path: string | null): Promise<void> {
      const seq = ++panelSeq;
      openPath.value = path;
      if (path === null) return;
      const file = files.value.find((candidate) => candidate.path === path);
      if (!file) {
        // A path the list does not name has nothing to read.
        panel.value = { kind: "deleted" };
        return;
      }
      panel.value = { kind: "loading" };
      const base = diff.data.value?.base;
      const head = diff.data.value?.head;
      try {
        if (!base || !head) {
          throw new GatewayError("the diff reported no snapshot pair", "notFound", 404);
        }
        const result = await gateway.diffFile({ base, head, path });
        // `binary` does not say WHY: real binary content and a gitlink pair
        // (whose id is a commit, not file contents) answer the same. The
        // HEAD entry's type is the discriminator the copy needs.
        const headKind =
          result.binary && file.kind !== "deleted" ? await readHeadKind(file.path) : null;
        if (seq !== panelSeq) return;
        panel.value = { kind: "ready", result, headKind };
      } catch (error) {
        if (seq !== panelSeq) return;
        panel.value = { kind: "error", error: toGatewayError(error) };
      }
    }

    /** Keep `?file=` naming the open file, so a link lands on it. */
    function syncFileQuery(path: string | null): void {
      const query = { ...route.query };
      if (path === null) delete query["file"];
      else query["file"] = path;
      void router.replace({ query });
    }

    /** A row's click: open it, or close it when it is the open one. */
    function toggle(file: ChangesRow): void {
      const next = openPath.value === file.path ? null : file.path;
      void loadPanel(next);
      syncFileQuery(next);
    }

    const requestedFile = computed(() => {
      const raw = route.query["file"];
      return typeof raw === "string" && raw !== "" ? raw : null;
    });

    /** The compared pair `diff.pr` named. It moves under a mounted panel --
     *  a merged request compares its snapshot against its first parent -- so
     *  the panel's hunks must be re-read with it. */
    const comparedPair = () => [diff.data.value?.base ?? null, diff.data.value?.head ?? null];

    // `?file=` opens that file once the list names it (a link into the
    // Changes tab, or back / forward); a path this request does not change
    // opens nothing. The route drives the panel here, so no query is written
    // back. Two re-reads also drive it: a list that no longer names the open
    // file closes the panel (URL too), and a pair that moved re-reads it --
    // hunks fetched for one pair must never stand under a summary naming
    // another.
    watch(
      [requestedFile, files, comparedPair],
      ([wanted, list, pair], previous) => {
        const open = openPath.value;
        if (open !== null && !list.some((file) => file.path === open)) {
          void loadPanel(null);
          if (wanted === open) syncFileQuery(null);
          return;
        }
        const was = previous?.[2] as [string | null, string | null] | undefined;
        if (open !== null && was && (pair[0] !== was[0] || pair[1] !== was[1])) {
          void loadPanel(open);
          return;
        }
        if (wanted === open) return;
        // A `?file=` the list does not name (not yet, or never) shows
        // nothing: the panel never claims a file the URL did not ask for.
        if (wanted === null || !list.some((file) => file.path === wanted)) {
          if (open !== null) void loadPanel(null);
          return;
        }
        void loadPanel(wanted);
      },
      { immediate: true },
    );

    // One section per kind, with the count in its band; an empty kind keeps
    // no band at all (a "Deleted (0)" heading is noise, not information).
    // The open file's panel is a span row right under its row.
    const sections = computed<HkTableSection[]>(() =>
      KIND_ORDER.map((kind): HkTableSection => {
        const kindFiles = files.value.filter((file) => file.kind === kind);
        const rows: Array<ChangesRow | DiffPanelRow> = [];
        for (const file of kindFiles) {
          const row: ChangesRow = { key: file.path, path: file.path, kind };
          rows.push(row);
          if (openPath.value === file.path) {
            rows.push({ key: `${file.path}\u0000diff`, [HkTableRowSpanField]: true, file: row });
          }
        }
        return {
          key: kind,
          label: t("mr.changes.section." + kind, { count: kindFiles.length }),
          rows,
        };
      }).filter((section) => section.rows.length > 0),
    );

    function renderPanel(file: ChangesRow) {
      const state = panel.value;
      switch (state.kind) {
        case "loading":
          return (
            <div class="noa-diff-skeleton" role="status" aria-label={t("mr.changes.diff.loading")}>
              <HkSkeleton height="0.9rem" />
              <HkSkeleton height="0.9rem" width="72%" />
              <HkSkeleton height="0.9rem" width="45%" />
            </div>
          );
        case "error":
          return <PageState error={state.error} onRetry={() => void loadPanel(file.path)} />;
        case "deleted":
          return <p class="noa-muted">{t("files.removed")}</p>;
        case "ready": {
          const result = state.result;
          if (result.binary) {
            const copy =
              state.headKind === "gitlink" ? "mr.changes.diff.gitlink" : "mr.changes.diff.binary";
            return <p class="noa-muted">{t(copy)}</p>;
          }
          if (result.truncated) return <p class="noa-muted">{t("mr.changes.diff.tooLarge")}</p>;
          if (result.hunks.length === 0) {
            return <p class="noa-muted">{t("mr.changes.diff.unchanged")}</p>;
          }
          return <HkDiffViewer diff={toUnifiedDiff(result)} language={languageForPath(file.path)} />;
        }
      }
    }

    /** Whether a row offers the HEAD-file viewer: only when the HEAD side is a
     *  regular file the viewer can show. An ADDED row's whole body is new, so
     *  it offers it; a MODIFIED row offers it only once its panel answered
     *  WITHOUT `binary` (real binary content and a gitlink pair are both not
     *  text, so the door would always fail); a DELETED row never does --
     *  HEAD has no such file. */
    function offersHeadFile(file: ChangesRow): boolean {
      if (file.kind === "deleted") return false;
      const open = openPath.value === file.path;
      const state = panel.value;
      // A known HEAD entry kind is decisive: a gitlink has no blob to open,
      // and a regular file opens even when the PANEL was binary because the
      // BASE side was (the pair-level `binary` flag does not say which side).
      if (open && state.kind === "ready") {
        // A gitlink HEAD entry is a commit id -- the viewer could only 404.
        if (state.headKind === "gitlink") return false;
        // A binary or truncated panel cannot vouch for a HEAD blob the
        // viewer could fetch: an oversize blob answers `truncated` too, and
        // `blob.get` would 404 on it.
        if (state.result.binary || state.result.truncated) return false;
      }
      if (file.kind === "added") return true;
      return open && state.kind === "ready";
    }

    // ── the file viewer (an ADDED row keeps it; a MODIFIED row once its
    //    panel answered with text) ──────────────────────────────────────
    const viewerOpen = ref(false);
    const viewerPath = ref("");
    const viewerState = ref<FileViewerState>({ kind: "loading" });
    const viewerFile = ref<ChangesRow | null>(null);
    let viewerSeq = 0;

    async function openFile(file: ChangesRow): Promise<void> {
      const seq = ++viewerSeq;
      viewerFile.value = file;
      viewerPath.value = file.path;
      viewerOpen.value = true;
      viewerState.value = { kind: "loading" };
      const head = diff.data.value?.head;
      try {
        if (!head) {
          throw new GatewayError("the diff reported no head snapshot", "notFound", 404);
        }
        const snapshot = await gateway.getSnapshot({ id: head });
        const tree = await gateway.listTree({
          hash: snapshot.tree_hash,
          path: directoryOf(file.path),
        });
        const entry = tree.entries.find((candidate) => candidate.path === file.path);
        if (!entry) {
          throw new GatewayError("the changed path is absent from the head tree", "notFound", 404);
        }
        if (entry.kind === "gitlink") {
          // A submodule's entry id is a commit, not a blob, so `blob.get`
          // could only answer 404. offersHeadFile does not offer the door for
          // such a row; this guard keeps a stale in-flight click from
          // turning into an error page.
          if (seq !== viewerSeq) return;
          viewerState.value = { kind: "unavailable" };
          return;
        }
        const blob = await gateway.getBlob({ hash: entry.id });
        if (seq !== viewerSeq) return;
        const decoded = decodeBlobText(blob);
        viewerState.value =
          decoded.kind === "text"
            ? { kind: "ready", text: decoded.text }
            : { kind: "unavailable" };
      } catch (error) {
        if (seq !== viewerSeq) return;
        viewerState.value = { kind: "error", error: toGatewayError(error) };
      }
    }

    // A failed re-read over files already on screen is a banner, not a wipe.
    const errorCopy = useErrorCopy(diff.error, t);
    const errorText = computed(
      () => errorCopy.value.title + " — " + errorCopy.value.description,
    );

    return () => {
      const data = diff.data.value;
      const list = data?.files ?? [];

      if (diff.loading.value && data === null) return <PageState loading />;
      if (diff.error.value && data === null) {
        return <PageState error={diff.error.value} onRetry={() => void diff.reload()} />;
      }

      const sourceKey = data ? SOURCE_LABEL_KEYS[data.source] : undefined;
      const sourceLabel = sourceKey ? t(sourceKey) : (data?.source ?? "");

      return (
        <div class="noa-stack">
          {diff.error.value ? <HkAlert variant="error" message={errorText.value} /> : null}
          {list.length === 0 ? (
            <HkCard>
              <p class="noa-muted">{t("mr.changes.empty")}</p>
            </HkCard>
          ) : (
            <>
              <div class="noa-file-summary">
                <span>{t("mr.changes.summary", { count: list.length })}</span>
                {sourceLabel ? <span class="noa-file-caption">{sourceLabel}</span> : null}
              </div>
              <HkCard padded={false}>
                <HkTable
                  columns={columns.value}
                  sections={sections.value}
                  rowKey="key"
                  v-slots={{
                    "cell-path": ({ row }: { row: Record<string, unknown> }) => {
                      const file = row as unknown as ChangesRow;
                      const open = openPath.value === file.path;
                      return (
                        <span class="noa-file-cell">
                          <button
                            type="button"
                            class="noa-file-link noa-mono"
                            title={file.path}
                            aria-expanded={open}
                            onClick={() => toggle(file)}
                          >
                            {file.path}
                          </button>
                          {offersHeadFile(file) ? (
                            <HkButton variant="ghost" size="xs" onClick={() => void openFile(file)}>
                              {t("mr.changes.openHeadFile")}
                            </HkButton>
                          ) : null}
                        </span>
                      );
                    },
                    "cell-kind": ({ row }: { row: Record<string, unknown> }) => {
                      const kind = String(row["kind"] ?? "") as FileDiffKindWire;
                      return (
                        <HkBadge variant={KIND_VARIANT[kind] ?? "default"} size="sm">
                          {t("mr.changes.kind." + kind)}
                        </HkBadge>
                      );
                    },
                    "span-row": ({ row }: { row: Record<string, unknown> }) => {
                      const file = (row as unknown as DiffPanelRow).file;
                      return <div class="noa-diff-panel">{renderPanel(file)}</div>;
                    },
                  }}
                />
              </HkCard>
            </>
          )}

          <FileViewerDialog
            modelValue={viewerOpen.value}
            onUpdate:modelValue={(open: boolean) => {
              viewerOpen.value = open;
            }}
            path={viewerPath.value}
            state={viewerState.value}
            onRetry={() => {
              const file = viewerFile.value;
              if (file) void openFile(file);
            }}
          />
        </div>
      );
    };
  },
});
