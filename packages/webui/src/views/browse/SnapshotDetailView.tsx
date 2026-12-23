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
// Operators and admins (never a reader) also get a compact export card: it
// serializes this snapshot into a mirror job's scratch clone as a git commit
// (`snapshots.export`) and shows the returned ref and commit inline. Export
// changes nothing in the snapshot record, so the page re-reads nothing.

import { computed, defineComponent, ref, watch } from "vue";
import { useRoute } from "vue-router";

import { HkAlert, HkButton, HkCard, HkInput, HkPageHeader, HkTable, formatDateTime } from "@celestia-island/hikari";

import type { SnapshotExportResult, TreeListResult } from "@/bindings";
import { gateway } from "@/api/gateway";
import { PageState } from "@/components/PageState";
import { toGatewayError, useAsyncData } from "@/composables/useAsyncData";
import { useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

import { FileViewerDialog } from "./FileViewerDialog";
import { TreeCrumbs } from "./TreeCrumbs";
import { treeCrumbs, treeRows, type TreeRow } from "./treeBrowser";
import { useFileViewer } from "./useFileViewer";

import "./browse.scss";

interface SnapshotFact {
  key: string;
  label: string;
  value: string;
  mono: boolean;
}

/**
 * The mirror job whose scratch a snapshot's workspace belongs to, or "" when
 * the workspace is not a mirror workspace. src/server/mirror.rs names mirror
 * workspaces `mirror.<job>.<branch>` (tags `mirror.<job>.tag.<tag>`, PR
 * heads `mirror.<job>.pr.<N>`) and restricts the job name to
 * `^[a-z0-9][a-z0-9-]{0,63}$`, so the first dot after `mirror.` always ends
 * the job name and any other workspace prefills nothing.
 */
export function mirrorRepoForWorkspace(workspace: string): string {
  const match = /^mirror\.([a-z0-9][a-z0-9-]{0,63})\.(.+)$/.exec(workspace);
  return match ? match[1] : "";
}

export default defineComponent({
  name: "SnapshotDetailView",
  setup() {
    const route = useRoute();
    const { t } = useT();
    const session = useSessionStore();

    const id = computed(() => String(route.params["id"] ?? ""));

    // Operator or admin only (the REST route is a POST / write and the RPC
    // twin requires the same capability): a reader gets no card, no controls
    // and sends no call.
    const canExport = computed(() => session.identity?.role !== "reader");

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

    // ── export to the mirror scratch (slice 7j) ──────────────────────
    const repo = ref("");
    // Monotonic export token: a new snapshot id bumps it, so a late answer
    // (or refusal) from the previous snapshot is dropped.
    let exportToken = 0;
    const exporting = ref(false);
    const exportError = ref("");
    const exported = ref<SnapshotExportResult | null>(null);
    // A new id is a new resource: drop the old facts and return to its root.
    // An export still in flight for the old id is abandoned: its token is
    // stale, so neither its result nor its refusal may land on the new card.
    watch(id, () => {
      exportToken += 1;
      exporting.value = false;
      snapshot.data.value = null;
      tree.data.value = null;
      path.value = "";
      viewer.reset();
      void snapshot.reload();
    });


    // A new snapshot record (first load, a retry that succeeded, a new route
    // id) resets the export outcome and prefills the repo from the snapshot's
    // workspace -- only when that workspace is a mirror workspace. The
    // snapshot record itself never changes on export, so nothing re-reads.
    watch(
      () => snapshot.data.value?.id,
      () => {
        exported.value = null;
        exportError.value = "";
        repo.value = mirrorRepoForWorkspace(snapshot.data.value?.workspace ?? "");
      },
    );

    async function exportSnapshot(): Promise<void> {
      const target = repo.value.trim();
      if (exporting.value || target.length === 0) return;
      const token = ++exportToken;
      exporting.value = true;
      exportError.value = "";
      exported.value = null;
      try {
        const result = await gateway.exportSnapshot(target, id.value);
        // The page moved to another snapshot while the export ran: the
        // answer describes the old one and lands nowhere.
        if (token !== exportToken) return;
        exported.value = result;
      } catch (caught) {
        if (token !== exportToken) return;
        // The server's own message (no mirrored repo / snapshot not found /
        // git failure) IS the diagnostic; the fallback covers a message-less
        // failure only.
        exportError.value = toGatewayError(caught).message || t("snapshots.export.error");
      } finally {
        if (token === exportToken) exporting.value = false;
      }
    }

    const rows = computed<TreeRow[]>(() => treeRows(tree.data.value?.entries ?? []));

    const columns = computed(() => [
      { key: "name", title: t("files.col.name") },
      { key: "kind", title: t("files.col.kind"), width: "9rem" },
    ]);

    const crumbs = computed(() => treeCrumbs(path.value, t("snapshots.browse.root")));

    // ── the file viewer (one per page; the row opens it) ──────────────
    const viewer = useFileViewer();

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
                        <div class="noa-prose noa-prose-plain">{record.message}</div>
                      ) : (
                        <p class="noa-muted">{t("common.none")}</p>
                      )}
                    </HkCard>
                    <div class="noa-split">
                      <HkCard title={t("snapshots.browse.title")}>
                        <TreeCrumbs
                          crumbs={crumbs.value}
                          onNavigate={(next) => {
                            path.value = next;
                          }}
                        />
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
                                            void viewer.openBlob(entry);
                                          }}
                                        >
                                          {entry.name}
                                        </button>
                                      );
                                    },
                                    "cell-kind": ({ row }: { row: Record<string, unknown> }) => {
                                      const entry = row as unknown as TreeRow;
                                      const label = entry.kindKey ? t(entry.kindKey) : entry.kind;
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
                    {canExport.value ? (
                      <HkCard title={t("snapshots.export.title")}>
                        <div class="noa-snapshot-export">
                          <HkInput
                            modelValue={repo.value}
                            onUpdate:modelValue={(value: string) => { repo.value = value; }}
                            label={t("snapshots.export.repo")}
                            placeholder="pilot"
                            disabled={exporting.value}
                            submitOnEnter={() => void exportSnapshot()}
                          />
                          <p class="noa-muted noa-snapshot-export-help">{t("snapshots.export.repoHelp")}</p>
                          {exportError.value ? <HkAlert variant="error" message={exportError.value} /> : null}
                          <div class="noa-snapshot-export-actions">
                            <HkButton
                              variant="primary"
                              loading={exporting.value}
                              disabled={exporting.value || repo.value.trim().length === 0}
                              onClick={() => void exportSnapshot()}
                            >
                              {exporting.value ? t("snapshots.export.busy") : t("snapshots.export.button")}
                            </HkButton>
                          </div>
                          {exported.value ? (
                            <div class="noa-snapshot-export-result">
                              <HkAlert
                                variant="info"
                                message={t("snapshots.export.success", {
                                  ref: exported.value.ref,
                                  commit: exported.value.commit,
                                })}
                              />
                              <div class="noa-facts">
                                <div class="noa-fact">
                                  <span class="noa-fact-label">{t("snapshots.export.ref")}</span>
                                  <span class="noa-mono noa-truncate" title={exported.value.ref}>
                                    {exported.value.ref}
                                  </span>
                                </div>
                                <div class="noa-fact">
                                  <span class="noa-fact-label">{t("snapshots.export.commit")}</span>
                                  <span class="noa-mono noa-truncate" title={exported.value.commit}>
                                    {exported.value.commit}
                                  </span>
                                </div>
                              </div>
                            </div>
                          ) : null}
                        </div>
                      </HkCard>
                    ) : null}
                  </div>
                ) : null,
            }}
          </PageState>

          <FileViewerDialog
            modelValue={viewer.open.value}
            onUpdate:modelValue={(open: boolean) => {
              viewer.open.value = open;
            }}
            path={viewer.path.value}
            state={viewer.state.value}
            onRetry={() => viewer.retry()}
          />
        </div>
      );
    };
  },
});
