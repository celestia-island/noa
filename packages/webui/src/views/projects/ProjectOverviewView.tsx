import { computed, defineComponent, onBeforeUnmount, ref, watch } from "vue";
import { RouterLink, useRoute, useRouter } from "vue-router";

import {
  HkAlert,
  HkBadge,
  HkButton,
  HkCard,
  HkEmptyState,
  HkPageHeader,
  HkSpinner,
  HkStatusPill,
  HkTable,
  HkTag,
  formatDateTime,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { MergeRequestRecord, RunRecord } from "@/api/types";
import type { RepoCommitsResult, RepoRefsResult } from "@/bindings";
import { useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { PageState } from "@/components/PageState";
import { useRelativeTime, useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

import "./projects.scss";

/** Route params can be a string or a repeated segment; the console treats a
 *  repeated one as its first value and a missing one as empty. */
function paramString(value: unknown): string {
  if (Array.isArray(value)) return typeof value[0] === "string" ? value[0] : "";
  return typeof value === "string" ? value : "";
}

/** One row of the two "recent" cards (they share the compact row anatomy). */
function mapMergeRequest(record: MergeRequestRecord, time: (input: number) => string) {
  return {
    number: record.number,
    title: record.title,
    state: record.state,
    created: time(record.created_at * 1000),
  };
}

function mapRun(record: RunRecord, time: (input: number) => string) {
  return {
    number: record.number,
    kind: record.kind,
    status: record.status,
    started: time(record.started_us / 1000),
  };
}

/** A snapshot id is `noa_<sha256>`: the commits list shows the hash prefix and
 *  keeps the full id on the link's title (the target is the exact id). */
function shortSnapshot(id: string): string {
  const bare = id.startsWith("noa_") ? id.slice("noa_".length) : id;
  return bare.length > 12 ? bare.slice(0, 12) : bare;
}

/** A refs read narrowed to the shape the page renders: a malformed answer
 *  (an empty list from a generic fallback, or a half-built object) reads as
 *  "no refs data" instead of crashing the page on a property read. */
function refsResultOf(data: RepoRefsResult | null): RepoRefsResult | null {
  if (!data || Array.isArray(data) || typeof data.repo !== "string") return null;
  if (!Array.isArray(data.branches) || !Array.isArray(data.tags)) return null;
  return data;
}

/** The branch a repo opens on when its registered default is not among its
 *  branches (a mirror job auto-registers as "master" while tracking "main"):
 *  the alphabetically first branch that has a head commit, so a dangling-only
 *  repo still opens on its one branch and nothing opens on a ref that is not
 *  there. */
function fallbackBranch(data: RepoRefsResult | null | undefined): string {
  const byName = [...(data?.branches ?? [])].sort((a, b) =>
    a.name < b.name ? -1 : a.name > b.name ? 1 : 0,
  );
  return (byName.find((branch) => branch.head_commit) ?? byName[0])?.name ?? "";
}
/**
 * A project's landing page: what this repository is, how to clone it, its
 * branches/tags and the selected ref's commit history (the Code block), and
 * the two kinds of recent work a human scans first (merge requests, runs).
 *
 * Anatomy: a dense page header (name + description), then the page-chrome
 * split — the working column on the left, the FACTS rail on the right. Both
 * columns poll on the family cadence; the page owns no refresh affordance.
 *
 * The header's project name comes from the route, so a slow or failing
 * project read never leaves the page anonymous; a read that answers 404
 * paints the honest not-found state through `PageState`.
 */
export default defineComponent({
  name: "ProjectOverviewView",
  setup() {
    const route = useRoute();
    const router = useRouter();
    const { t } = useT();
    const relativeTime = useRelativeTime();
    const session = useSessionStore();

    const projectName = computed(() => paramString(route.params["project"]));

    const project = useAsyncData(() => gateway.getProject(projectName.value), {
      immediate: projectName.value !== "",
      poll: true,
      label: () => t("project.tab.overview"),
    });
    const mergeRequests = useAsyncData(
      () => gateway.listMergeRequests({ repo: projectName.value }),
      {
        immediate: projectName.value !== "",
        poll: true,
        label: () => t("mr.title"),
      },
    );
    const runs = useAsyncData(() => gateway.listRuns(projectName.value), {
      immediate: projectName.value !== "",
      poll: true,
      label: () => t("runs.title"),
    });

    // ── Code: branches, tags and the selected ref's history ──────────
    // The refs read polls with the page; commits follow the refs answer and
    // the `?ref=` query (one read per selection / refresh) instead of
    // starting on its own, so an empty manual repo makes no doomed request.
    const refs = useAsyncData(() => gateway.listRepoRefs({ repo: projectName.value }), {
      immediate: projectName.value !== "",
      poll: true,
      label: () => t("project.code.title"),
    });
    const routeRef = computed(() => paramString(route.query["ref"]));
    const commits = useAsyncData<RepoCommitsResult | null>(
      () => {
        const repo = projectName.value;
        if (!repo) return Promise.resolve(null);
        const explicit = routeRef.value;
        // Only trust a refs answer for THIS repo: after a project switch the
        // previous repo's rows are stale until its reload lands.
        const refsData = refsResultOf(refs.data.value);
        const matching = refsData?.repo === repo ? refsData : null;
        if (
          !explicit &&
          (!matching || (matching.branches.length === 0 && matching.tags.length === 0))
        ) {
          return Promise.resolve(null);
        }
        // A mirror job auto-registers with default_branch "master" even when
        // it tracks `main` (or only tags): fall back to the first branch so
        // the page never opens on a ref the repository does not have.
        const listed = matching?.default_branch
          ? matching?.branches.some((branch) => branch.name === matching?.default_branch)
          : false;
        // The server lists branches default-first then alphabetical, but a
        // repo whose registered default is NOT a branch has no "first" row
        // that means anything: pick the alphabetically first branch so the
        // fallback is deterministic whatever order the answer arrived in.
        const fallback = fallbackBranch(matching);
        const refName =
          explicit ||
          (listed ? (matching?.default_branch ?? "") : "") ||
          fallback ||
          "";
        if (!refName) return Promise.resolve(null);
        return gateway.listRepoCommits({ repo, ref: refName });
      },
      { immediate: false, poll: false, label: () => t("project.code.title") },
    );

    // The shell reuses this component between two project routes (the route
    // NAME does not change), so a project switch reloads the page's reads.
    watch(projectName, () => {
      if (!projectName.value) return;
      commits.data.value = null;
      commits.error.value = null;
      reloadEverything();
      // The commits lane reloads THROUGH its own sequence: a read still in
      // flight for the previous project must land as stale, never as this
      // project's rows.
      void commits.reload();
    });

    // The selected ref rides the route query (`?ref=`): a deep link selects
    // the branch on mount, and a branch click rewrites the query (mirrors the
    // merge request page's `?tab=` handling). Refs polling also re-reads the
    // selected ref's history when the answer lands.
    watch([routeRef, () => refs.data.value], () => {
      if (!projectName.value) return;
      void commits.reload();
    });

    function reloadEverything() {
      void project.reload();
      void mergeRequests.reload();
      void runs.reload();
      void refs.reload();
    }

    const mergeRequestError = useErrorCopy(mergeRequests.error, t);
    const runsError = useErrorCopy(runs.error, t);
    const refsError = useErrorCopy(refs.error, t);
    const commitsError = useErrorCopy(commits.error, t);

    // ── Code block derived rows ──────────────────────────────────────
    const selectedRef = computed(() => {
      const data = projectRefs.value;
      if (routeRef.value) return routeRef.value;
      const listed = data?.branches.some((branch) => branch.name === data?.default_branch);
      if (listed) return data?.default_branch ?? "";
      return fallbackBranch(data);
    });
    // Only the refs answer for THE project on screen feeds the code block: after
    // a project switch the previous repo's answer is still in the lane until
    // its reload lands, and its branches must not render under the new name.
    const projectRefs = computed(() => {
      const data = refsResultOf(refs.data.value);
      return data?.repo === projectName.value ? data : null;
    });
    const hasCodeRefs = computed(() =>
      !!projectRefs.value &&
      (projectRefs.value.branches.length > 0 || projectRefs.value.tags.length > 0),
    );
    const branchRows = computed(() => {
      const data = projectRefs.value;
      if (!data) return [];
      return [...data.branches]
        .sort((a, b) => {
          const aDefault = a.name === data.default_branch;
          const bDefault = b.name === data.default_branch;
          if (aDefault !== bDefault) return aDefault ? -1 : 1;
          return a.name < b.name ? -1 : a.name > b.name ? 1 : 0;
        })
        .map((branch) => {
          const head = branch.head_commit;
          return {
            name: branch.name,
            isDefault: branch.name === data.default_branch,
            isSelected: branch.name === selectedRef.value,
            snapshot: head?.snapshot ?? "",
            message: head?.message ?? "",
            author: head?.author ?? "",
            when: head ? relativeTime(head.timestamp / 1000) : "",
          };
        });
    });
    const tagRows = computed(() =>
      [...(projectRefs.value?.tags ?? [])].sort((a, b) =>
        a.name < b.name ? -1 : a.name > b.name ? 1 : 0,
      ),
    );
    const commitsMatchSelection = computed(
      () =>
        commits.data.value?.repo === projectName.value &&
        commits.data.value?.ref === selectedRef.value,
    );
    const commitRows = computed(() =>
      (commitsMatchSelection.value ? commits.data.value?.commits ?? [] : []
      ).map((commit) => ({
        snapshot: commit.snapshot,
        short: shortSnapshot(commit.snapshot),
        message: commit.message,
        author: commit.author,
        when: relativeTime(commit.timestamp / 1000),
      })),
    );
    const branchColumns = computed(() => [
      { key: "name", title: t("project.code.col.branch"), width: "16rem", singleLine: true, minWidth: "8rem" },
      { key: "message", title: t("project.code.col.headCommit"), singleLine: true, minWidth: "14rem" },
      { key: "author", title: t("common.author"), width: "9rem", singleLine: true },
      { key: "when", title: t("commits.col.date"), width: "10rem", singleLine: true },
    ]);
    const commitColumns = computed(() => [
      { key: "short", title: t("commits.col.sha"), width: "9rem", singleLine: true },
      { key: "message", title: t("commits.col.message"), singleLine: true, minWidth: "14rem" },
      { key: "author", title: t("commits.col.author"), width: "9rem", singleLine: true },
      { key: "when", title: t("commits.col.date"), width: "10rem", singleLine: true },
    ]);

    function selectRef(next: string): void {
      if (next === selectedRef.value) return;
      const query = { ...route.query };
      if (next === (refsResultOf(refs.data.value)?.default_branch ?? "")) delete query["ref"];
      else query["ref"] = next;
      void router.replace({ query });
    }

    const recentMergeRequests = computed(() =>
      [...(mergeRequests.data.value ?? [])]
        .sort((a, b) => b.created_at - a.created_at)
        .slice(0, 5)
        .map((record) => mapMergeRequest(record, relativeTime)),
    );

    const recentRuns = computed(() =>
      [...(runs.data.value ?? [])]
        .sort((a, b) => b.started_us - a.started_us)
        .slice(0, 5)
        .map((record) => mapRun(record, relativeTime)),
    );

    const displayName = computed(
      () => project.data.value?.name || projectName.value,
    );
    const cloneUrl = computed(
      () => `${session.serverUrl}/git/${encodeURIComponent(projectName.value)}`,
    );
    const registeredAt = computed(() =>
      project.data.value
        ? formatDateTime(project.data.value.created_us / 1000)
        : "—",
    );
    const isMirror = computed(() => project.data.value?.origin === "mirror");

    // ── clone URL clipboard ──────────────────────────────────────────
    // The button's label is its own feedback (`common.copied` for two
    // seconds) — no toast for a copy this small.
    const copied = ref(false);
    let copyTimer: number | undefined;

    async function copyCloneUrl() {
      try {
        await navigator.clipboard.writeText(cloneUrl.value);
        copied.value = true;
        if (copyTimer !== undefined) window.clearTimeout(copyTimer);
        copyTimer = window.setTimeout(() => {
          copied.value = false;
          copyTimer = undefined;
        }, 2000);
      } catch {
        // Clipboard blocked (insecure context / permission): the button keeps
        // its normal label, so the failure is visible instead of silent.
        copied.value = false;
      }
    }

    onBeforeUnmount(() => {
      if (copyTimer !== undefined) window.clearTimeout(copyTimer);
    });

    function statePillState(state: string): "ok" | "warn" | "error" | "unknown" {
      if (state === "merged" || state === "success") return "ok";
      if (state === "open" || state === "running") return "warn";
      if (state === "failure") return "error";
      // A closed merge request / cancelled run is neutral, not a failure.
      return "unknown";
    }

    const MERGE_REQUEST_STATE_KEYS: Record<string, string> = {
      open: "state.open",
      merged: "state.merged",
      closed: "state.closed",
    };

    const RUN_STATE_KEYS: Record<string, string> = {
      queued: "state.queued",
      running: "state.running",
      success: "state.success",
      failure: "state.failure",
      cancelled: "state.cancelled",
    };

    function mergeRequestStateLabel(state: string): string {
      return t(MERGE_REQUEST_STATE_KEYS[state] ?? "state.unknown");
    }

    function runStateLabel(state: string): string {
      return t(RUN_STATE_KEYS[state] ?? "state.unknown");
    }

    function renderCodeCard() {
      return (
        <HkCard title={t("project.code.title")}>
          {{
            default: () => {
              if (refs.error.value) {
                return (
                  <HkAlert
                    variant="error"
                    title={refsError.value.title}
                    message={refsError.value.description}
                  />
                );
              }
              if (refs.loading.value && !refs.data.value) {
                return <HkSpinner center />;
              }
              if (!projectRefs.value && refs.loading.value) {
                // A project switch left the previous repo's answer in the lane;
                // its reload is in flight. Say so instead of showing its rows.
                return <p class="noa-muted">{t("common.loading")}</p>;
              }
              if (!projectRefs.value || !hasCodeRefs.value) {
                return <p class="noa-muted">{t("project.code.empty")}</p>;
              }
              return (
                <div class="noa-stack noa-code">
                  {branchRows.value.length > 0 ? (
                    <HkTable
                      columns={branchColumns.value}
                      rows={branchRows.value}
                      rowKey="name"
                      hover
                      v-slots={{
                        "cell-name": ({ row }: { row: Record<string, unknown> }) => {
                          const name = String(row["name"] ?? "");
                          const isDefault = row["isDefault"] === true;
                          const isSelected = row["isSelected"] === true;
                          return (
                            <span class="noa-code-branch">
                              <button
                                type="button"
                                class={
                                  isSelected
                                    ? "noa-code-branch-button noa-code-branch-selected"
                                    : "noa-code-branch-button"
                                }
                                aria-pressed={isSelected}
                                onClick={() => selectRef(name)}
                              >
                                <span class="noa-mono">{name}</span>
                              </button>
                              {isDefault ? (
                                <HkBadge variant="primary" size="sm">
                                  {t("project.code.default")}
                                </HkBadge>
                              ) : null}
                            </span>
                          );
                        },
                        "cell-message": ({ row }: { row: Record<string, unknown> }) => {
                          const message = String(row["message"] ?? "");
                          const snapshot = String(row["snapshot"] ?? "");
                          if (!message || !snapshot) {
                            return <span class="noa-muted">{t("common.none")}</span>;
                          }
                          return (
                            <RouterLink
                              class="noa-link"
                              title={message}
                              to={`/snapshots/${encodeURIComponent(snapshot)}`}
                            >
                              {message}
                            </RouterLink>
                          );
                        },
                        "cell-author": ({ row }: { row: Record<string, unknown> }) => {
                          const author = String(row["author"] ?? "");
                          return <span class="noa-muted">{author || "—"}</span>;
                        },
                        "cell-when": ({ row }: { row: Record<string, unknown> }) => {
                          const when = String(row["when"] ?? "");
                          return <span class="noa-muted">{when || "—"}</span>;
                        },
                      }}
                    />
                  ) : null}

                  {tagRows.value.length > 0 ? (
                    <div class="noa-code-tags">
                      <span class="noa-fact-label">{t("project.code.tags")}</span>
                      <div class="noa-code-tag-strip">
                        {tagRows.value.map((tag) => (
                          <HkTag key={tag.name} size="sm">
                            <span class="noa-mono" title={tag.snapshot}>
                              {tag.name}
                            </span>
                          </HkTag>
                        ))}
                      </div>
                    </div>
                  ) : null}

                  <div class="noa-code-commits">
                    <div class="noa-code-commits-head">
                      <h3 class="noa-code-commits-title">{t("project.code.commits")}</h3>
                      {selectedRef.value ? (
                        <span class="noa-muted noa-mono">{selectedRef.value}</span>
                      ) : null}
                    </div>
                    {commits.error.value ? (
                      <HkAlert
                        variant="error"
                        title={commitsError.value.title}
                        message={commitsError.value.description}
                      />
                    ) : !selectedRef.value ? (
                      // A tag-only repo (or an empty one) has no ref to walk: that is
                      // the empty verdict, not a load that never comes.
                      <p class="noa-muted">{t("project.code.commitsEmpty")}</p>
                    ) : commits.loading.value || !commitsMatchSelection.value ? (
                      // Loading, or holding an answer for ANOTHER repo/ref:
                      // the one on screen is not on the table yet, so say so
                      // rather than showing a previous selection's rows or
                      // an empty verdict.
                      <p class="noa-muted">{t("common.loading")}</p>
                    ) : commitRows.value.length === 0 ? (
                      <p class="noa-muted">{t("project.code.commitsEmpty")}</p>
                    ) : (
                      <>
                        <HkTable
                          columns={commitColumns.value}
                          rows={commitRows.value}
                          rowKey="snapshot"
                          hover
                          v-slots={{
                            "cell-short": ({ row }: { row: Record<string, unknown> }) => {
                              const snapshot = String(row["snapshot"] ?? "");
                              return (
                                <RouterLink
                                  class="noa-link noa-mono"
                                  title={snapshot}
                                  to={`/snapshots/${encodeURIComponent(snapshot)}`}
                                >
                                  {String(row["short"] ?? "")}
                                </RouterLink>
                              );
                            },
                            "cell-message": ({ row }: { row: Record<string, unknown> }) => {
                              const message = String(row["message"] ?? "");
                              return (
                                <span class="noa-truncate" title={message}>
                                  {message}
                                </span>
                              );
                            },
                            "cell-author": ({ row }: { row: Record<string, unknown> }) => (
                              <span class="noa-muted">{String(row["author"] ?? "")}</span>
                            ),
                            "cell-when": ({ row }: { row: Record<string, unknown> }) => (
                              <span class="noa-muted">{String(row["when"] ?? "")}</span>
                            ),
                          }}
                        />
                        {commits.data.value?.truncated ? (
                          <p class="noa-muted noa-code-note">{t("project.code.truncated")}</p>
                        ) : null}
                      </>
                    )}
                  </div>
                </div>
              );
            },
          }}
        </HkCard>
      );
    }

    function renderMergeRequestsCard() {
      return (
        <HkCard title={t("project.tab.mergeRequests")}>
          {{
            default: () => {
              if (mergeRequests.error.value) {
                return (
                  <HkAlert
                    variant="error"
                    title={mergeRequestError.value.title}
                    message={mergeRequestError.value.description}
                  />
                );
              }
              if (mergeRequests.loading.value && !mergeRequests.data.value) {
                return <HkSpinner center />;
              }
              if (recentMergeRequests.value.length === 0) {
                return (
                  <HkEmptyState
                    title={t("mr.empty.title")}
                    description={t("mr.empty.description")}
                  />
                );
              }
              return (
                <HkTable
                  columns={[
                    { key: "number", title: t("mr.col.number"), width: "5.5rem" },
                    { key: "title", title: t("mr.col.title"), singleLine: true },
                    { key: "state", title: t("mr.col.state"), width: "7rem" },
                    { key: "created", title: t("mr.col.created"), width: "8rem" },
                  ]}
                  rows={recentMergeRequests.value}
                  rowKey="number"
                  hover
                  v-slots={{
                    "cell-number": ({ row }: { row: Record<string, unknown> }) => (
                      <RouterLink
                        class="noa-link"
                        to={`/projects/${encodeURIComponent(projectName.value)}/merge-requests/${String(row["number"])}`}
                      >
                        {`#${String(row["number"])}`}
                      </RouterLink>
                    ),
                    "cell-title": ({ row }: { row: Record<string, unknown> }) => (
                      <RouterLink
                        class="noa-link"
                        to={`/projects/${encodeURIComponent(projectName.value)}/merge-requests/${String(row["number"])}`}
                      >
                        {String(row["title"])}
                      </RouterLink>
                    ),
                    "cell-state": ({ row }: { row: Record<string, unknown> }) => {
                      const state = String(row["state"]);
                      return (
                        <HkStatusPill
                          state={statePillState(state)}
                          label={mergeRequestStateLabel(state)}
                        />
                      );
                    },
                  }}
                />
              );
            },
            footer: () => (
              <RouterLink
                class="noa-link"
                to={`/projects/${encodeURIComponent(projectName.value)}/merge-requests`}
              >
                {t("mr.title")}
              </RouterLink>
            ),
          }}
        </HkCard>
      );
    }

    function renderRunsCard() {
      return (
        <HkCard title={t("project.tab.runs")}>
          {{
            default: () => {
              if (runs.error.value) {
                return (
                  <HkAlert
                    variant="error"
                    title={runsError.value.title}
                    message={runsError.value.description}
                  />
                );
              }
              if (runs.loading.value && !runs.data.value) {
                return <HkSpinner center />;
              }
              if (recentRuns.value.length === 0) {
                return (
                  <HkEmptyState
                    title={t("runs.empty.title")}
                    description={t("runs.empty.description")}
                  />
                );
              }
              return (
                <HkTable
                  columns={[
                    { key: "number", title: t("runs.col.number"), width: "5.5rem" },
                    { key: "kind", title: t("runs.col.kind"), width: "10rem" },
                    { key: "status", title: t("runs.col.status"), width: "8rem" },
                    { key: "started", title: t("runs.col.started"), width: "8rem" },
                  ]}
                  rows={recentRuns.value}
                  rowKey="number"
                  hover
                  v-slots={{
                    "cell-number": ({ row }: { row: Record<string, unknown> }) => (
                      <span class="noa-mono">{`#${String(row["number"])}`}</span>
                    ),
                    "cell-kind": ({ row }: { row: Record<string, unknown> }) => (
                      <span class="noa-truncate">{String(row["kind"])}</span>
                    ),
                    "cell-status": ({ row }: { row: Record<string, unknown> }) => {
                      const status = String(row["status"]);
                      return (
                        <HkStatusPill
                          state={statePillState(status)}
                          label={runStateLabel(status)}
                        />
                      );
                    },
                    "cell-started": ({ row }: { row: Record<string, unknown> }) => (
                      <span class="noa-muted">{String(row["started"])}</span>
                    ),
                  }}
                />
              );
            },
            footer: () => (
              <RouterLink
                class="noa-link"
                to={`/projects/${encodeURIComponent(projectName.value)}/runs`}
              >
                {t("runs.title")}
              </RouterLink>
            ),
          }}
        </HkCard>
      );
    }

    function renderFactsCard() {
      return (
        <HkCard title={t("common.repository")}>
          <div class="noa-facts">
            <div class="noa-fact">
              <span class="noa-fact-label">{t("projects.col.defaultBranch")}</span>
              <span class="noa-mono">
                {project.data.value?.default_branch ?? "—"}
              </span>
            </div>
            <div class="noa-fact">
              <span class="noa-fact-label">{t("projects.col.origin")}</span>
              <span>
                <HkStatusPill
                  state={isMirror.value ? "ok" : "unknown"}
                  label={
                    isMirror.value
                      ? t("projects.origin.mirror")
                      : t("projects.origin.manual")
                  }
                />
              </span>
            </div>
            <div class="noa-fact">
              <span class="noa-fact-label">{t("common.created")}</span>
              <span>{registeredAt.value}</span>
            </div>
            <div class="noa-project-clone">
              <span class="noa-fact-label">{t("project.overview.clone")}</span>
              <div class="noa-project-clone-row">
                <span
                  class="noa-mono noa-truncate noa-project-clone-url"
                  title={cloneUrl.value}
                >
                  {cloneUrl.value}
                </span>
                <HkButton
                  size="sm"
                  variant="secondary"
                  icon="Copy"
                  label={copied.value ? t("common.copied") : t("common.copy")}
                  onClick={() => void copyCloneUrl()}
                />
              </div>
            </div>
          </div>
        </HkCard>
      );
    }

    return () => (
      <div class="noa-page">
        <HkPageHeader
          dense
          title={displayName.value || t("projects.title")}
          subtitle={project.data.value?.description ?? undefined}
        />

        <PageState
          loading={project.loading.value && !project.data.value}
          // A failed poll over a project already on screen is not a wipe: the
          // error state replaces the body only when nothing ever loaded.
          error={project.data.value ? null : project.error.value}
          empty={!projectName.value}
          emptyTitle={t("error.notFound.title")}
          emptyDescription={t("error.notFound.description")}
          onRetry={reloadEverything}
        >
          {{
            default: () => (
              <div class="noa-split">
                <div class="noa-stack">
                  {renderCodeCard()}
                  {renderMergeRequestsCard()}
                  {renderRunsCard()}
                </div>
                {renderFactsCard()}
              </div>
            ),
          }}
        </PageState>
      </div>
    );
  },
});
