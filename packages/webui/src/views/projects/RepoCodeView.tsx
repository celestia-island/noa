// A repository's files at one ref (Project → Code).
//
// The route owns what makes a directory shareable: `?ref=` names the branch
// or tag being browsed (the default goes through the same fallback as the
// overview's Code card, so a mirror job registered as `master` while
// tracking `main` opens on a ref that exists) and `?path=` names the
// directory inside that ref's tree ("" = the root).
//
// The ref list already carries each ref's tip snapshot id, so the walk is
// exactly: refs row `snapshot` -> `snapshots.get` -> `tree_hash` ->
// `tree.list` one directory level per call (no commits walk). A branch row
// with `head_commit: null` is a dangling ref and a ref name absent from the
// list is unknown: both are the typed 404 state, never an empty tree. A
// directory row rewrites `?path=`; a file row opens the shared
// `FileViewerDialog` with one `blob.get` (the listing carries the blob id).
//
// The ref picker is the page-level subject switcher -- hikari's
// `HkAdaptiveTabs` registered in the footer centre, never a strip above the
// tree it re-renders -- so the tree is the whole page body.

import { computed, defineComponent, watch } from "vue";
import { RouterLink, useRoute, useRouter } from "vue-router";

import {
  HkAdaptiveTabs,
  HkBadge,
  HkCard,
  HkPageHeader,
  HkTable,
  useActionBar,
  type TabItem,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { GatewayError } from "@/api/types";
import type { RepoRefsResult, TreeListResult } from "@/bindings";
import { PageState } from "@/components/PageState";
import { useAsyncData } from "@/composables/useAsyncData";
import { useT } from "@/i18n";

import { FileViewerDialog } from "@/views/browse/FileViewerDialog";
import { TreeCrumbs } from "@/views/browse/TreeCrumbs";
import { splitPath, treeCrumbs, treeRows, type TreeRow } from "@/views/browse/treeBrowser";
import { useFileViewer } from "@/views/browse/useFileViewer";

import { defaultRef, refsResultOf, refTargetOf, sortedBranches, sortedTags } from "./repoRefs";

import "@/views/browse/browse.scss";
import "./projects.scss";

/** Route params / query values can be a string or a repeated segment; the
 *  console treats a repeated one as its first value and a missing one as
 *  empty. */
function paramString(value: unknown): string {
  if (Array.isArray(value)) return typeof value[0] === "string" ? value[0] : "";
  return typeof value === "string" ? value : "";
}

export default defineComponent({
  name: "RepoCodeView",
  setup() {
    const route = useRoute();
    const router = useRouter();
    const { t } = useT();
    const bar = useActionBar();

    const projectName = computed(() => paramString(route.params["project"]));
    const queryRef = computed(() => paramString(route.query["ref"]));
    const queryPath = computed(() => splitPath(paramString(route.query["path"])).join("/"));

    const refs = useAsyncData(() => gateway.listRepoRefs({ repo: projectName.value }), {
      immediate: projectName.value !== "",
      // A read-once browse page: a detail view that silently re-fetches the
      // ref list (and with it the tree) under the reader is not a detail view.
      poll: false,
    });

    // Only the refs answer for THE project on screen feeds this page: after
    // a project switch the previous repo's answer is still in the lane until
    // its reload lands, and its refs must not render under the new name.
    const projectRefs = computed<RepoRefsResult | null>(() => {
      const data = refsResultOf(refs.data.value);
      return data?.repo === projectName.value ? data : null;
    });

    const selectedRef = computed(() => queryRef.value || defaultRef(projectRefs.value));
    const selectedIsDefault = computed(() => {
      const data = projectRefs.value;
      return (
        !!data &&
        selectedRef.value === data.default_branch &&
        data.branches.some((branch) => branch.name === data.default_branch)
      );
    });

    const noRefs = computed(() => {
      const data = projectRefs.value;
      return !!data && data.branches.length === 0 && data.tags.length === 0;
    });
    const emptyState = computed(() => {
      if (!projectRefs.value) {
        return refs.settled.value && !refs.loading.value && !refs.error.value;
      }
      return noRefs.value && queryRef.value === "";
    });

    // ── the tree of the selected ref at `?path=` ─────────────────────
    // The ref row's own `snapshot` is the tip (no commits walk): a missing
    // snapshot record or an unknown ref is a typed 404 state the page shows
    // through `PageState`. A superseded read lands nowhere: `useAsyncData`
    // keeps only the newest one.
    const tree = useAsyncData<TreeListResult | null>(
      () => {
        const repo = projectName.value;
        if (!repo) return Promise.resolve(null);
        const refsData = projectRefs.value;
        if (!refsData) return Promise.resolve(null);
        const name = selectedRef.value;
        if (!name) return Promise.resolve(null);
        const target = refTargetOf(refsData, name);
        if (!target) {
          return Promise.reject(
            new GatewayError(`ref '${name}' not found in repo '${repo}'`, "notFound", 404),
          );
        }
        if (target.dangling) {
          // The refs answer already states the tip snapshot record is gone:
          // the dangling ref is an error, not an empty directory.
          return Promise.reject(
            new GatewayError(`snapshot '${target.snapshot}' not found`, "notFound", 404),
          );
        }
        return gateway
          .getSnapshot({ id: target.snapshot })
          .then((snapshot) => gateway.listTree({ hash: snapshot.tree_hash, path: queryPath.value }));
      },
      { immediate: false, poll: false },
    );

    // One trigger for every input: the refs answer landing (nothing to
    // resolve before it), the selected ref and the directory path.
    watch([projectName, queryRef, queryPath, projectRefs], () => {
      if (!projectName.value) return;
      void tree.reload();
    });

    // The shell reuses this component between two project routes (the route
    // NAME does not change), so a project switch reloads the page's reads
    // and drops the previous repo's tree at once.
    watch(projectName, () => {
      if (!projectName.value) return;
      tree.data.value = null;
      tree.error.value = null;
      void refs.reload();
    });

    const viewer = useFileViewer();

    // A project switch or a new ref is a new file context: the dialog of the
    // previous context must not stay open over the new tree.
    watch([projectName, selectedRef], () => {
      viewer.reset();
    });

    const rows = computed<TreeRow[]>(() => treeRows(tree.data.value?.entries ?? []));
    const columns = computed(() => [
      { key: "name", title: t("files.col.name") },
      { key: "kind", title: t("files.col.kind"), width: "9rem" },
    ]);
    const crumbs = computed(() => treeCrumbs(queryPath.value, t("snapshots.browse.root")));

    const defaultHref = computed(() => `/projects/${encodeURIComponent(projectName.value)}/code`);
    // The ref a `?ref=` names is only a link target when the repo actually
    // has a live tip for it: an unknown or dangling name links back to the
    // default instead of back to the same 404.
    const selectedKnown = computed(() => {
      const target = refTargetOf(projectRefs.value, selectedRef.value);
      return !!target && !target.dangling;
    });
    const rootHref = computed(() => {
      if (!selectedKnown.value) return defaultHref.value;
      const base = `/projects/${encodeURIComponent(projectName.value)}/code`;
      return queryRef.value ? `${base}?ref=${encodeURIComponent(queryRef.value)}` : base;
    });

    // ── navigation the page owns (the route query IS the state) ──────
    function selectRef(next: string): void {
      if (!next || next === selectedRef.value) return;
      const query = { ...route.query };
      query["ref"] = next;
      delete query["path"];
      void router.replace({ query });
    }

    function enterDirectory(path: string): void {
      const query = { ...route.query };
      query["path"] = path;
      void router.replace({ query });
    }

    function goToPath(path: string): void {
      if (path === queryPath.value) return;
      const query = { ...route.query };
      if (path === "") delete query["path"];
      else query["path"] = path;
      void router.replace({ query });
    }

    // ── the ref picker (footer-centre subject switcher) ──────────────
    const refTabs = computed<TabItem[]>(() => {
      const data = projectRefs.value;
      if (!data) return [];
      const branchNames = new Set(data.branches.map((branch) => branch.name));
      const branches = sortedBranches(data).map((branch) => ({
        key: branch.name,
        label:
          branch.name === data.default_branch
            ? `${branch.name} · ${t("project.code.default")}`
            : branch.name,
      }));
      const tags = sortedTags(data)
        // A tag sharing a branch's name is shadowed by the branch in the
        // bare `?ref=` resolution, so it cannot be picked as itself.
        .filter((tag) => !branchNames.has(tag.name))
        .map((tag) => ({ key: tag.name, label: tag.name }));
      return [...branches, ...tags];
    });

    bar.setFooterCenter(() => {
      if (refTabs.value.length === 0) return [];
      return [
        <HkAdaptiveTabs
          key="repo-code-ref"
          modelValue={selectedKnown.value ? selectedRef.value : ""}
          tabs={refTabs.value}
          ariaLabel={t("project.code.ref")}
          placement="top-center"
          onUpdate:modelValue={(value: string) => selectRef(value)}
        />,
      ];
    });

    // ── the file viewer (declared above, reset with the project/ref) ──

    function renderRecovery() {
      const error = tree.error.value;
      if (!error) return null;
      // The typed 404 carries the server's own message (unknown ref /
      // dangling snapshot / a path the tree does not have); the generic
      // error copy would swallow it.
      const detail = error.kind === "notFound" ? error.message : "";
      const showDefault = queryRef.value !== "";
      const showRoot = queryPath.value !== "";
      if (!detail && !showDefault && !showRoot) return null;
      return (
        <div class="noa-repo-code-recovery">
          {detail ? <p class="noa-muted noa-mono noa-repo-code-detail">{detail}</p> : null}
          {showDefault || showRoot ? (
            <div class="noa-repo-code-links">
              {showDefault ? (
                <RouterLink class="noa-link" to={defaultHref.value}>
                  {t("project.code.backToDefault")}
                </RouterLink>
              ) : null}
              {showRoot ? (
                <RouterLink class="noa-link" to={rootHref.value}>
                  {t("project.code.backToRoot")}
                </RouterLink>
              ) : null}
            </div>
          ) : null}
        </div>
      );
    }

    return () => (
      <div class="noa-page">
        <HkPageHeader
          dense
          title={t("project.code.title")}
          subtitle={projectName.value}
        />

        <PageState
          loading={refs.loading.value && !projectRefs.value}
          error={refs.error.value}
          empty={emptyState.value}
          emptyDescription={t("project.code.empty")}
          onRetry={() => void refs.reload()}
        >
          {{
            default: () =>
              projectRefs.value ? (
                <HkCard>
                  {{
                    header: () => (
                      <div class="noa-repo-code-head">
                        <span class="noa-mono">{selectedRef.value}</span>
                        {selectedIsDefault.value ? (
                          <HkBadge variant="primary" size="sm">
                            {t("project.code.default")}
                          </HkBadge>
                        ) : null}
                      </div>
                    ),
                    default: () => (
                      <div class="noa-repo-code">
                        <TreeCrumbs crumbs={crumbs.value} onNavigate={(path) => goToPath(path)} />
                        <PageState
                          loading={tree.loading.value || (tree.data.value === null && !tree.error.value)}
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
                                  hover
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
                                              enterDirectory(entry.path);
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
                        {renderRecovery()}
                      </div>
                    ),
                  }}
                </HkCard>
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
  },
});
