// A merge request's CHANGES: the paths `diff.pr` reports, grouped by kind,
// with the file's head content on demand.
//
// The panel never guesses an object id. Opening a changed file resolves
// exactly the way the server documents:
//
//   `diff.pr` -> its `head` snapshot -> `snapshots.get` -> `tree_hash` ->
//   `tree.list` at the file's directory -> the entry whose FULL path matches
//   -> `blob.get` -> decoded text.
//
// A deleted path has no head content by definition, so it says so instead of
// resolving anything. The diff's `source` is shown beside the file count: a
// merged request compares its merge snapshot against its first parent, and a
// view that hid that would be claiming a pair it did not use.

import { computed, defineComponent, ref, watch } from "vue";

import {
  HkAlert,
  HkBadge,
  HkCard,
  HkTable,
  type BadgeVariant,
  type HkTableSection,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { GatewayError } from "@/api/types";
import type { FileDiffKindWire } from "@/bindings";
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
  path: string;
  kind: FileDiffKindWire;
}

/** The directory a full tree path lives in; "" is the root (the server
 *  reads an absent path as the root). */
function directoryOf(filePath: string): string {
  const slash = filePath.lastIndexOf("/");
  return slash <= 0 ? "" : filePath.slice(0, slash);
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

    // One section per kind, with the count in its band; an empty kind keeps
    // no band at all (a "Deleted (0)" heading is noise, not information).
    const sections = computed<HkTableSection[]>(() => {
      const files = diff.data.value?.files ?? [];
      return KIND_ORDER.map((kind): HkTableSection => {
        const rows = files.filter((file) => file.kind === kind);
        return {
          key: kind,
          label: t("mr.changes.section." + kind, { count: rows.length }),
          rows,
        };
      }).filter((section) => section.rows.length > 0);
    });

    // ── the file viewer (one per panel; a row opens it) ───────────────
    const viewerOpen = ref(false);
    const viewerPath = ref("");
    const viewerState = ref<FileViewerState>({ kind: "loading" });
    const viewerFile = ref<ChangesRow | null>(null);
    /** Bumped per open, BEFORE anything is written: a slow read must not
     *  overwrite a newer file's body -- and a deleted path, which reads
     *  nothing, must still bump it, so an earlier read in flight is already
     *  stale when it lands. */
    let viewerSeq = 0;

    async function openFile(file: ChangesRow): Promise<void> {
      const seq = ++viewerSeq;
      viewerFile.value = file;
      viewerPath.value = file.path;
      viewerOpen.value = true;
      if (file.kind === "deleted") {
        // The head tree no longer has this path: there is nothing to read.
        viewerState.value = { kind: "deleted" };
        return;
      }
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
      const files = data?.files ?? [];

      if (diff.loading.value && data === null) return <PageState loading />;
      if (diff.error.value && data === null) {
        return <PageState error={diff.error.value} onRetry={() => void diff.reload()} />;
      }

      const sourceKey = data ? SOURCE_LABEL_KEYS[data.source] : undefined;
      const sourceLabel = sourceKey ? t(sourceKey) : (data?.source ?? "");

      return (
        <div class="noa-stack">
          {diff.error.value ? <HkAlert variant="error" message={errorText.value} /> : null}
          {files.length === 0 ? (
            <HkCard>
              <p class="noa-muted">{t("mr.changes.empty")}</p>
            </HkCard>
          ) : (
            <>
              <div class="noa-file-summary">
                <span>{t("mr.changes.summary", { count: files.length })}</span>
                {sourceLabel ? <span class="noa-file-caption">{sourceLabel}</span> : null}
              </div>
              <HkCard padded={false}>
                <HkTable
                  columns={columns.value}
                  sections={sections.value}
                  rowKey="path"
                  v-slots={{
                    "cell-path": ({ row }: { row: Record<string, unknown> }) => {
                      const file = row as unknown as ChangesRow;
                      return (
                        <button
                          type="button"
                          class="noa-file-link noa-mono"
                          title={file.path}
                          onClick={() => {
                            void openFile(file);
                          }}
                        >
                          {file.path}
                        </button>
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
