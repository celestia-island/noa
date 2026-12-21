import { computed, defineComponent } from "vue";

import { HkAdminTablePage, HkStatusPill } from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { useRelativeTime, useT } from "@/i18n";

/**
 * Mirror jobs — the scheduled replication of upstream repositories into
 * this server (`GET /api/v1/mirror/jobs`, read-only this slice).
 *
 * The row model is built defensively: the gateway's `MirrorJobRecord` is
 * an open record whose declared fields (`upstream`, `status`) do not all
 * match the server's `MirrorJob` (`remote_url`, `last_status`,
 * `last_run_us`, `branches`), so every field is read through the index
 * signature and type-checked before it reaches a cell. Timestamps on the
 * wire are MICROseconds; the formatter works in milliseconds.
 */
interface MirrorRow {
  name: string;
  upstream: string;
  branches: string;
  lastRunUs: number | null;
  status: string;
}

export default defineComponent({
  name: "MirrorView",
  setup() {
    const { t } = useT();
    const relativeTime = useRelativeTime();

    const mirrors = useAsyncData(() => gateway.listMirrorJobs(), {
      poll: true,
      label: () => t("mirror.title"),
    });

    const columns = computed(() => [
      { key: "name", title: t("mirror.col.name"), width: "11rem" },
      { key: "upstream", title: t("mirror.col.upstream") },
      { key: "branches", title: t("mirror.col.branches"), width: "12rem" },
      { key: "lastRun", title: t("mirror.col.lastRun"), width: "9rem" },
      { key: "status", title: t("mirror.col.status"), width: "9rem" },
    ]);

    const rows = computed<MirrorRow[]>(() =>
      (mirrors.data.value ?? []).map((job) => ({
        name: job.name,
        upstream: typeof job["remote_url"] === "string" ? job["remote_url"] : "",
        branches: Array.isArray(job["branches"])
          ? job["branches"].filter((branch): branch is string => typeof branch === "string").join(", ")
          : "",
        lastRunUs: typeof job["last_run_us"] === "number" ? job["last_run_us"] : null,
        status: typeof job["last_status"] === "string" ? job["last_status"] : "",
      })),
    );

    const errorCopy = useErrorCopy(mirrors.error, t);
    const errorText = computed(() =>
      mirrors.error.value
        ? errorCopy.value.title + " — " + errorCopy.value.description
        : undefined,
    );

    // The scaffold's `error` replaces the table, so it is only for a load
    // that never produced rows; a failed poll keeps its rows and shows the
    // banner instead.
    const hardError = computed(() => (mirrors.data.value === null ? errorText.value : undefined));
    const staleError = computed(() => (mirrors.data.value === null ? undefined : errorText.value));

    return () => (
      <HkAdminTablePage
        title={t("mirror.title")}
        subtitle={t("mirror.subtitle")}
        loading={mirrors.loading.value && mirrors.data.value === null}
        error={hardError.value}
        staleError={staleError.value}
        rows={rows.value}
        columns={columns.value}
        rowKey="name"
        emptyTitle={t("mirror.empty.title")}
        emptyDescription={t("mirror.empty.description")}
        v-slots={{
          "cell-name": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-mono">{String(row["name"] ?? "")}</span>
          ),
          "cell-upstream": ({ row }: { row: Record<string, unknown> }) => {
            const upstream = String(row["upstream"] ?? "");
            return upstream ? (
              <span class="noa-mono noa-truncate" title={upstream}>
                {upstream}
              </span>
            ) : (
              "—"
            );
          },
          "cell-branches": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-mono">{String(row["branches"] ?? "") || "—"}</span>
          ),
          "cell-lastRun": ({ row }: { row: Record<string, unknown> }) => {
            const lastRunUs = row["lastRunUs"];
            return typeof lastRunUs === "number" && lastRunUs > 0
              ? relativeTime(lastRunUs / 1000)
              : "—";
          },
          "cell-status": ({ row }: { row: Record<string, unknown> }) => {
            const status = String(row["status"] ?? "");
            if (status === "ok") {
              return <HkStatusPill state="ok" label={t("state.success")} />;
            }
            if (status === "error") {
              return <HkStatusPill state="error" label={t("state.failure")} />;
            }
            return <HkStatusPill state="unknown" label={t("state.unknown")} />;
          },
        }}
      />
    );
  },
});
