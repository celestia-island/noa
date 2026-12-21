import { computed, defineComponent, onBeforeUnmount, ref, watch } from "vue";
import { RouterLink, useRoute } from "vue-router";

import {
  HkAlert,
  HkButton,
  HkCard,
  HkEmptyState,
  HkPageHeader,
  HkSpinner,
  HkStatusPill,
  HkTable,
  formatDateTime,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { MergeRequestRecord, RunRecord } from "@/api/types";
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

/**
 * A project's landing page: what this repository is, how to clone it, and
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

    // The shell reuses this component between two project routes (the route
    // NAME does not change), so a project switch reloads the three reads.
    watch(projectName, () => {
      if (!projectName.value) return;
      reloadEverything();
    });

    function reloadEverything() {
      void project.reload();
      void mergeRequests.reload();
      void runs.reload();
    }

    const mergeRequestError = useErrorCopy(mergeRequests.error, t);
    const runsError = useErrorCopy(runs.error, t);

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
