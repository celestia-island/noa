import { computed, defineComponent, watch } from "vue";
import { RouterLink, useRoute, useRouter } from "vue-router";

import {
  HkAdaptiveTabs,
  HkAdminTablePage,
  HkStatusPill,
  formatMs,
  useActionBar,
  type HTableColumn,
  type TabItem,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { RunRecord } from "@/api/types";
import { useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { tableColumns } from "@/components/table";
import { useRelativeTime, useT } from "@/i18n";

import "./runs.scss";

/** How many projects an unscoped run list fans out over. A pipeline page is
 *  a "what is running right now" view; the project-scoped route exists for
 *  the exhaustive per-project history. */
const AGGREGATE_PROJECT_LIMIT = 20;

const STATUS_FILTERS = ["all", "queued", "running", "success", "failure", "cancelled"] as const;

type StatusFilter = (typeof STATUS_FILTERS)[number];

const STATUS_LABEL_KEYS: Record<StatusFilter, string> = {
  all: "mr.filter.all",
  queued: "state.queued",
  running: "state.running",
  success: "state.success",
  failure: "state.failure",
  cancelled: "state.cancelled",
};

const RUN_STATE_KEYS: Record<string, string> = {
  queued: "state.queued",
  running: "state.running",
  success: "state.success",
  failure: "state.failure",
  cancelled: "state.cancelled",
};

function paramString(value: unknown): string {
  if (Array.isArray(value)) return typeof value[0] === "string" ? value[0] : "";
  return typeof value === "string" ? value : "";
}

function runPillState(status: string): "ok" | "warn" | "error" | "unknown" {
  if (status === "success") return "ok";
  if (status === "failure") return "error";
  if (status === "running") return "warn";
  return "unknown";
}

/**
 * Pipeline runs, either for one project (`/projects/<name>/runs`) or for the
 * whole server (`/runs`, aggregated over the first twenty projects).
 *
 * The status filter is the page's SUBJECT SWITCHER, so it lives in the shell
 * footer's centre band (`useActionBar().setFooterCenter`) instead of a strip
 * above the table it re-renders, and it is addressable: `?status=running`
 * deep-links the view. The list polls on the family cadence; there is no
 * refresh button anywhere.
 */
export default defineComponent({
  name: "RunsView",
  setup() {
    const route = useRoute();
    const router = useRouter();
    const { t } = useT();
    const relativeTime = useRelativeTime();

    const projectName = computed(() => paramString(route.params["project"]));

    const runsData = useAsyncData<RunRecord[]>(async () => {
      const scoped = projectName.value;
      if (scoped) return gateway.listRuns(scoped);
      const projects = await gateway.listProjects();
      const names = projects
        .slice(0, AGGREGATE_PROJECT_LIMIT)
        .map((project) => project.name);
      if (names.length === 0) return [];
      const settled = await Promise.allSettled(
        names.map((name) => gateway.listRuns(name)),
      );
      const merged: RunRecord[] = [];
      let firstError: unknown;
      for (const result of settled) {
        if (result.status === "fulfilled") merged.push(...result.value);
        else firstError ??= result.reason;
      }
      // One unreadable project must not hide every other project's runs; only
      // a completely failed fan-out is a page-level error.
      if (merged.length === 0 && firstError !== undefined) throw firstError;
      return merged;
    }, {
      poll: true,
      label: () => t("runs.title"),
    });

    // The shell reuses this component between two project-scoped run routes.
    watch(projectName, () => {
      void runsData.reload();
    });

    const errorCopy = useErrorCopy(runsData.error, t);
    const errorText = computed(() =>
      runsData.error.value
        ? `${errorCopy.value.title} — ${errorCopy.value.description}`
        : undefined,
    );
    // Hard failure = nothing ever loaded (the scaffold's error state replaces
    // the body); a failed poll over rows already on screen is a banner, so a
    // refresh miss never wipes data the user was reading.
    const hardError = computed(() =>
      runsData.error.value && rows.value.length === 0 ? errorText.value : undefined,
    );
    const staleError = computed(() =>
      runsData.error.value && rows.value.length > 0 ? errorText.value : undefined,
    );

    // ── status filter (footer-centre subject switcher, ?status=) ────
    const status = computed<StatusFilter>(() => {
      const raw = route.query["status"];
      const value = Array.isArray(raw) ? raw[0] : raw;
      return typeof value === "string" &&
        (STATUS_FILTERS as readonly string[]).includes(value)
        ? (value as StatusFilter)
        : "all";
    });

    const statusTabs = computed<TabItem[]>(() =>
      STATUS_FILTERS.map((key) => ({
        key,
        label: t(STATUS_LABEL_KEYS[key]),
      })),
    );

    function setStatus(value: string) {
      if (!(STATUS_FILTERS as readonly string[]).includes(value)) return;
      const query = { ...route.query };
      if (value === "all") delete query["status"];
      else query["status"] = value;
      void router.replace({ query });
    }

    const { setFooterCenter } = useActionBar();
    setFooterCenter(() => [
      <HkAdaptiveTabs
        key="runs-status"
        modelValue={status.value}
        tabs={statusTabs.value}
        ariaLabel={t("common.filter")}
        placement="top-center"
        onUpdate:modelValue={(value: string) => setStatus(value)}
      />,
    ]);

    // ── rows ────────────────────────────────────────────────────────
    const rows = computed(() =>
      [...(runsData.data.value ?? [])]
        .filter((run) => status.value === "all" || run.status === status.value)
        .sort((a, b) => b.started_us - a.started_us)
        .map((run) => ({
          id: `${run.repo}:${run.number}`,
          number: run.number,
          repo: run.repo,
          kind: run.kind,
          status: run.status,
          head: run.head_sha,
          actor: run.actor,
          started: relativeTime(run.started_us / 1000),
          duration:
            run.finished_us != null && run.finished_us > run.started_us
              ? formatMs((run.finished_us - run.started_us) / 1000)
              : "—",
        })),
    );

    // One line per cell: refs and actor names ellipsize instead of wrapping.
    const columns = computed<HTableColumn[]>(() =>
      tableColumns([
        { key: "number", title: t("runs.col.number"), width: "5.5rem" },
        { key: "repo", title: t("runs.col.repo"), width: "12rem", singleLine: true, minWidth: "8rem" },
        { key: "kind", title: t("runs.col.kind"), width: "8rem", singleLine: true },
        { key: "status", title: t("runs.col.status"), width: "8rem" },
        { key: "head", title: t("runs.col.head"), width: "9rem", singleLine: true },
        { key: "actor", title: t("runs.col.actor"), width: "9rem", singleLine: true },
        { key: "started", title: t("runs.col.started"), width: "8rem" },
        { key: "duration", title: t("runs.col.duration"), width: "8rem" },
      ]),
    );

    function runStateLabel(state: string): string {
      return t(RUN_STATE_KEYS[state] ?? "state.unknown");
    }

    return () => (
      <HkAdminTablePage
        title={t("runs.title")}
        subtitle={t("runs.subtitle")}
        loading={runsData.loading.value}
        error={hardError.value}
        staleError={staleError.value}
        rows={rows.value}
        columns={columns.value}
        rowKey="id"
        emptyTitle={t("runs.empty.title")}
        emptyDescription={t("runs.empty.description")}
        v-slots={{
          "cell-repo": ({ row }: { row: Record<string, unknown> }) => (
            <RouterLink
              class="noa-link noa-mono"
              to={`/projects/${encodeURIComponent(String(row["repo"]))}`}
            >
              {String(row["repo"])}
            </RouterLink>
          ),
          "cell-kind": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-runs-truncate" title={String(row["kind"])}>
              {String(row["kind"])}
            </span>
          ),
          "cell-status": ({ row }: { row: Record<string, unknown> }) => {
            const runStatus = String(row["status"]);
            return (
              <HkStatusPill
                state={runPillState(runStatus)}
                label={runStateLabel(runStatus)}
              />
            );
          },
          "cell-head": ({ row }: { row: Record<string, unknown> }) => (
            <span
              class="noa-mono noa-runs-head"
              title={String(row["head"])}
            >
              {String(row["head"]).slice(0, 10)}
            </span>
          ),
          "cell-actor": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-runs-actor" title={String(row["actor"])}>
              {String(row["actor"])}
            </span>
          ),
          "cell-started": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-muted">{String(row["started"])}</span>
          ),
          "cell-duration": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-mono">{String(row["duration"])}</span>
          ),
        }}
      />
    );
  },
});
