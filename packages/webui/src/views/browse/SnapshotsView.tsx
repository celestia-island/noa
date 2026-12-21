// The snapshot browser's list: every immutable tree snapshot this server
// records, newest first.
//
// This is the entry point to the tree browser: a snapshot id opens
// `/snapshots/:id`, where the facts and the file tree live.

import { computed, defineComponent } from "vue";
import { RouterLink } from "vue-router";

import { HkAdminTablePage, formatDateTime } from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { tableColumns } from "@/components/table";
import { useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { useT } from "@/i18n";

export default defineComponent({
  name: "SnapshotsView",
  setup() {
    const { t } = useT();

    const snapshots = useAsyncData(() => gateway.listSnapshots(), {
      poll: true,
      label: () => t("snapshots.title"),
    });

    const rows = computed(() =>
      [...(snapshots.data.value ?? [])]
        // Snapshot timestamps are microseconds (crate::now_micros).
        .sort((a, b) => b.timestamp - a.timestamp)
        .map((snapshot) => ({
          id: snapshot.id,
          message: snapshot.message,
          workspace: snapshot.workspace,
          author: snapshot.author,
          recorded: formatDateTime(snapshot.timestamp / 1000),
        })),
    );

    const columns = computed(() =>
      tableColumns([
        { key: "id", title: t("common.snapshot"), width: "12rem", singleLine: true, minWidth: "8rem" },
        { key: "message", title: t("commits.col.message"), singleLine: true, minWidth: "14rem" },
        { key: "workspace", title: t("snapshots.col.workspace"), width: "10rem", singleLine: true },
        { key: "author", title: t("commits.col.author"), width: "9rem", singleLine: true },
        { key: "recorded", title: t("snapshots.col.recorded"), width: "12rem", singleLine: true },
      ]),
    );

    // A hard failure replaces the table; a failed poll over rows already on
    // screen is a banner, so a refresh miss never wipes what the user reads.
    const errorCopy = useErrorCopy(snapshots.error, t);
    const errorText = computed(() =>
      snapshots.error.value
        ? errorCopy.value.title + " — " + errorCopy.value.description
        : undefined,
    );
    const hardError = computed(() =>
      snapshots.error.value && rows.value.length === 0 ? errorText.value : undefined,
    );
    const staleError = computed(() =>
      snapshots.error.value && rows.value.length > 0 ? errorText.value : undefined,
    );

    return () => (
      <HkAdminTablePage
        title={t("snapshots.title")}
        subtitle={t("snapshots.subtitle")}
        loading={snapshots.loading.value}
        error={hardError.value}
        staleError={staleError.value}
        rows={rows.value}
        columns={columns.value}
        rowKey="id"
        emptyTitle={t("snapshots.empty.title")}
        emptyDescription={t("snapshots.empty.description")}
        v-slots={{
          "cell-id": ({ row }: { row: Record<string, unknown> }) => {
            const id = String(row["id"] ?? "");
            // A snapshot id is `noa_<sha256>`: the link shows a readable
            // prefix and keeps the full id in its title (the target is the
            // full id — the page must resolve the exact snapshot).
            const short = id.length > 18 ? id.slice(0, 18) + "…" : id;
            return (
              <RouterLink
                class="noa-link noa-mono"
                title={id}
                to={`/snapshots/${encodeURIComponent(id)}`}
              >
                {short}
              </RouterLink>
            );
          },
          "cell-message": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-truncate" title={String(row["message"] ?? "")}>
              {String(row["message"] ?? "")}
            </span>
          ),
          "cell-workspace": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-mono noa-truncate" title={String(row["workspace"] ?? "")}>
              {String(row["workspace"] ?? "")}
            </span>
          ),
          "cell-recorded": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-muted">{String(row["recorded"] ?? "")}</span>
          ),
        }}
      />
    );
  },
});
