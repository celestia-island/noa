// One snapshot: its facts, and a browser for the tree it recorded.
//
// The tree browser is page-scoped: `tree.list` answers ONE level per call
// from the snapshot's tree hash, so descending into a directory is exactly
// one request, and the breadcrumb above the rows is the whole path (every
// ancestor is a jump back). A file row opens the shared viewer dialog; its
// blob id comes straight from the listing, so reading a file is exactly one
// `blob.get` -- the tree walk happened in the listing already.
// A listing the reader has already left (a deeper directory answering after
// the root crumb) lands nowhere: `useAsyncData` keeps only the newest read.

import { Fragment, computed, defineComponent, ref, watch } from "vue";
import { useRoute } from "vue-router";

import { HkCard, HkPageHeader, HkTable, formatDateTime } from "@celestia-island/hikari";

import type { TreeListResult } from "@/bindings";
import { gateway } from "@/api/gateway";
import { PageState } from "@/components/PageState";
import { toGatewayError, useAsyncData } from "@/composables/useAsyncData";
import { useT } from "@/i18n";

import { FileViewerDialog, type FileViewerState } from "./FileViewerDialog";
import { decodeBlobText } from "./blobText";

import "./browse.scss";

interface SnapshotFact {
  key: string;
  label: string;
  value: string;
  mono: boolean;
}

interface TreeRow {
  name: string;
  kind: string;
  id: string;
  path: string;
  /** A directory: the row descends. */
  dir: boolean;
  /** A file-like entry: the row opens the viewer. */
  file: boolean;
}

export default defineComponent({
  name: "SnapshotDetailView",
  setup() {
    const route = useRoute();
    const { t } = useT();

    const id = computed(() => String(route.params["id"] ?? ""));

    const snapshot = useAsyncData(() => gateway.getSnapshot({ id: id.value }), { poll: false });

    // The directory being listed inside the snapshot's tree; "" is the root.
    const path = ref("");

    const tree = useAsyncData<TreeListResult>(
      () => {
        const hash = snapshot.data.value?.tree_hash;
        if (!hash) return Promise.resolve({ path: path.value, entries: [] });
        return gateway.listTree({ hash, path: path.value });
      },
      { immediate: false, poll: false },
    );

    // One trigger for both edges: the snapshot arriving (nothing to list
    // before its tree hash exists) and the directory changing.
    watch(
      [snapshot.data, path],
      () => {
        if (snapshot.data.value) void tree.reload();
      },
      { immediate: true },
    );

    // A new id is a new resource: drop the old facts and return to its root.
    watch(id, () => {
      snapshot.data.value = null;
      tree.data.value = null;
      path.value = "";
      void snapshot.reload();
    });

    const rows = computed<TreeRow[]>(() =>
      (tree.data.value?.entries ?? []).map((entry) => ({
        name: entry.name,
        kind: entry.kind,
        id: entry.id,
        path: entry.path,
        dir: entry.kind === "tree",
        file: entry.kind === "blob" || entry.kind === "executable",
      })),
    );

    const columns = computed(() => [
      { key: "name", title: t("files.col.name") },
      { key: "kind", title: t("files.col.kind"), width: "9rem" },
    ]);

    const crumbs = computed(() => {
      const current = path.value;
      const segments = current === "" ? [] : current.split("/");
      const items = [
        { label: t("snapshots.browse.root"), path: "", current: segments.length === 0 },
      ];
      segments.forEach((segment, index) => {
        items.push({
          label: segment,
          path: segments.slice(0, index + 1).join("/"),
          current: index === segments.length - 1,
        });
      });
      return items;
    });

    // ── the file viewer (one per page; the row opens it) ──────────────
    const viewerOpen = ref(false);
    const viewerPath = ref("");
    const viewerState = ref<FileViewerState>({ kind: "loading" });
    const viewerEntry = ref<TreeRow | null>(null);
    /** Bumped per open: a slow read must not overwrite a newer file's body. */
    let viewerSeq = 0;

    async function openEntry(entry: TreeRow): Promise<void> {
      viewerEntry.value = entry;
      viewerPath.value = entry.path;
      viewerOpen.value = true;
      const seq = ++viewerSeq;
      viewerState.value = { kind: "loading" };
      try {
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

    const facts = computed<SnapshotFact[]>(() => {
      const record = snapshot.data.value;
      if (!record) return [];
      return [
        { key: "snapshot", label: t("common.snapshot"), value: record.id, mono: true },
        { key: "tree", label: t("snapshots.facts.tree"), value: record.tree_hash, mono: true },
        { key: "workspace", label: t("snapshots.col.workspace"), value: record.workspace, mono: false },
        { key: "author", label: t("common.author"), value: record.author, mono: false },
        {
          key: "recorded",
          label: t("snapshots.col.recorded"),
          value: formatDateTime(record.timestamp / 1000),
          mono: false,
        },
        {
          key: "parents",
          label: t("snapshots.facts.parents"),
          value: record.parents.length > 0 ? record.parents.join(" · ") : t("common.none"),
          mono: record.parents.length > 0,
        },
      ];
    });

    function renderCrumbs() {
      return (
        <div class="noa-tree-crumbs">
          {crumbs.value.map((crumb, index) => (
            <Fragment key={crumb.path}>
              {index > 0 ? <span class="noa-tree-crumb-sep">/</span> : null}
              {crumb.current ? (
                <span>{crumb.label}</span>
              ) : (
                <button
                  type="button"
                  class="noa-link noa-file-link"
                  onClick={() => {
                    path.value = crumb.path;
                  }}
                >
                  {crumb.label}
                </button>
              )}
            </Fragment>
          ))}
        </div>
      );
    }

    return () => {
      const record = snapshot.data.value;
      return (
        <div class="noa-page">
          <HkPageHeader
            dense
            title={t("snapshots.detailTitle")}
            subtitle={record?.id ?? id.value}
          />

          <PageState
            loading={snapshot.loading.value && !record}
            error={snapshot.error.value}
            onRetry={() => void snapshot.reload()}
          >
            {{
              default: () =>
                record ? (
                  <div class="noa-stack">
                    <HkCard>
                      {record.message.trim().length > 0 ? (
                        <div class="noa-prose">{record.message}</div>
                      ) : (
                        <p class="noa-muted">{t("common.none")}</p>
                      )}
                    </HkCard>
                    <div class="noa-split">
                      <HkCard title={t("snapshots.browse.title")}>
                        {renderCrumbs()}
                        <PageState
                          loading={tree.loading.value && tree.data.value === null}
                          error={tree.error.value}
                          onRetry={() => void tree.reload()}
                        >
                          {{
                            default: () =>
                              rows.value.length > 0 ? (
                                <HkTable
                                  columns={columns.value}
                                  rows={rows.value}
                                  rowKey="path"
                                  v-slots={{
                                    "cell-name": ({ row }: { row: Record<string, unknown> }) => {
                                      const entry = row as unknown as TreeRow;
                                      if (!entry.dir && !entry.file) {
                                        return <span class="noa-muted">{entry.name}</span>;
                                      }
                                      return (
                                        <button
                                          type="button"
                                          class="noa-file-link"
                                          onClick={() => {
                                            if (entry.dir) {
                                              path.value = entry.path;
                                              return;
                                            }
                                            void openEntry(entry);
                                          }}
                                        >
                                          {entry.name}
                                        </button>
                                      );
                                    },
                                    "cell-kind": ({ row }: { row: Record<string, unknown> }) => {
                                      const entry = row as unknown as TreeRow;
                                      const label = entry.dir
                                        ? t("snapshots.kind.dir")
                                        : entry.file
                                          ? t("snapshots.kind.file")
                                          : entry.kind;
                                      return <span class="noa-muted">{label}</span>;
                                    },
                                  }}
                                />
                              ) : (
                                <p class="noa-muted">{t("snapshots.browse.empty")}</p>
                              ),
                          }}
                        </PageState>
                      </HkCard>
                      <HkCard>
                        <div class="noa-facts">
                          {facts.value.map((fact) => (
                            <div class="noa-fact" key={fact.key}>
                              <span class="noa-fact-label">{fact.label}</span>
                              <span
                                class={fact.mono ? "noa-mono noa-truncate" : "noa-truncate"}
                                title={fact.value}
                              >
                                {fact.value}
                              </span>
                            </div>
                          ))}
                        </div>
                      </HkCard>
                    </div>
                  </div>
                ) : null,
            }}
          </PageState>

          <FileViewerDialog
            modelValue={viewerOpen.value}
            onUpdate:modelValue={(open: boolean) => {
              viewerOpen.value = open;
            }}
            path={viewerPath.value}
            state={viewerState.value}
            onRetry={() => {
              const entry = viewerEntry.value;
              if (entry) void openEntry(entry);
            }}
          />
        </div>
      );
    };
  },
});
