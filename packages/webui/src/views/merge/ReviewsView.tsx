// The review queue — what on this server is waiting for a human, oldest first.
//
// A queue is sorted by how long it has been ignored, not by how recently it
// arrived: the open lane is ascending by creation time (the head of the list
// is the request that has waited longest), and the 'recently merged' lane is
// the mirror image (newest first) so the page can also answer 'what just
// landed'. Both lanes are one polled loader; the switch is a pure re-read.
//
// Page-chrome grammar: no create action here (a review queue does not create
// anything — the create seat belongs to the merge-request list), and the
// SUBJECT switcher (awaiting review / merged) rides the shell footer's centre
// slot via useActionBar().setFooterCenter, never a strip above the table.
// HkAdminTablePage owns loading / empty / error / count + the table anatomy,
// and the list polls on the family cadence (no refresh button anywhere).

import { computed, defineComponent, ref, watch } from "vue";
import { RouterLink } from "vue-router";

import {
  HkAdaptiveTabs,
  HkAdminTablePage,
  HkStatusPill,
  formatDateTime,
  useActionBar,
  type HTableColumn,
  type PillState,
  type TabItem,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { useT } from "@/i18n";

import "./merge.scss";

type QueueMode = "review" | "merged";

function statePill(state: string): PillState {
  if (state === "merged") return "ok";
  if (state === "open") return "warn";
  return "unknown";
}

interface QueueRow {
  number: number;
  title: string;
  state: string;
  head: string;
  base: string;
  author: string;
  created: string;
}

export default defineComponent({
  name: "ReviewsView",
  setup() {
    const { t } = useT();
    const bar = useActionBar();

    const mode = ref<QueueMode>("review");

    const queue = useAsyncData(
      () => gateway.listMergeRequests({ state: mode.value === "review" ? "open" : "merged" }),
      {
        poll: true,
        label: () => t(mode.value === "review" ? "mr.filter.review" : "mr.filter.merged"),
      },
    );

    const rows = computed<QueueRow[]>(() => {
      const records = [...(queue.data.value ?? [])];
      records.sort((a, b) =>
        mode.value === "review" ? a.created_at - b.created_at : b.created_at - a.created_at,
      );
      return records.map((record) => ({
        number: record.number,
        title: record.title,
        state: record.state,
        head: record.head,
        base: record.base,
        author: record.author,
        created: formatDateTime(record.created_at * 1000),
      }));
    });

    function stateLabel(state: string): string {
      switch (state) {
        case "open":
          return t("state.open");
        case "merged":
          return t("state.merged");
        case "closed":
          return t("state.closed");
        default:
          return t("state.unknown");
      }
    }

    const columns = computed<HTableColumn[]>(() => [
      { key: "number", title: t("mr.col.number"), width: "6rem", copyable: false },
      { key: "title", title: t("mr.col.title") },
      { key: "state", title: t("mr.col.state"), width: "9rem", copyable: false },
      { key: "head", title: t("mr.col.source"), width: "10rem" },
      { key: "base", title: t("mr.col.target"), width: "10rem" },
      { key: "author", title: t("mr.col.author"), width: "10rem" },
      { key: "created", title: t("mr.col.created"), width: "11rem", copyable: false },
    ]);

    const tabs = computed<TabItem[]>(() => [
      { key: "review", label: t("mr.filter.review") },
      { key: "merged", label: t("mr.filter.merged") },
    ]);

    bar.setFooterCenter(() => [
      <HkAdaptiveTabs
        modelValue={mode.value}
        tabs={tabs.value}
        ariaLabel={t("mr.col.state")}
        placement="top-center"
        onUpdate:modelValue={(value: string) => {
          mode.value = value === "merged" ? "merged" : "review";
        }}
      />,
    ]);

    watch(mode, () => {
      void queue.reload();
    });

    // ── error copy: a hard failure replaces the table, a failed poll over
    //    rows already on screen is a banner ─────────────────────────────
    const errorCopy = useErrorCopy(queue.error, t);
    // Only a REAL failure paints anything: errorText stays undefined while the
    // lane is healthy, so neither branch below can show a phantom alert.
    const errorText = computed(() =>
      queue.error.value ? errorCopy.value.title + " — " + errorCopy.value.description : undefined,
    );
    const hardError = computed(() =>
      queue.error.value && rows.value.length === 0 ? errorText.value : undefined,
    );
    const staleError = computed(() =>
      queue.error.value && rows.value.length > 0 ? errorText.value : undefined,
    );

    return () => (
      <HkAdminTablePage
        title={mode.value === "review" ? t("mr.filter.review") : t("mr.filter.merged")}
        loading={queue.loading.value}
        error={hardError.value}
        staleError={staleError.value}
        rows={rows.value}
        columns={columns.value}
        rowKey="number"
        emptyTitle={t("mr.empty.title")}
        emptyDescription={t("mr.empty.description")}
        v-slots={{
          "cell-number": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-mono">{"#" + String(row["number"])}</span>
          ),
          "cell-title": ({ row }: { row: Record<string, unknown> }) => (
            <RouterLink class="noa-link" to={"/merge-requests/" + String(row["number"])}>
              {String(row["title"] ?? "")}
            </RouterLink>
          ),
          "cell-state": ({ row }: { row: Record<string, unknown> }) => {
            const state = String(row["state"] ?? "");
            return <HkStatusPill state={statePill(state)} label={stateLabel(state)} />;
          },
          "cell-head": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-mono noa-truncate" title={String(row["head"] ?? "")}>
              {String(row["head"] ?? "")}
            </span>
          ),
          "cell-base": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-mono noa-truncate" title={String(row["base"] ?? "")}>
              {String(row["base"] ?? "")}
            </span>
          ),
          "cell-author": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-truncate">{String(row["author"] ?? "")}</span>
          ),
          "cell-created": ({ row }: { row: Record<string, unknown> }) => (
            <span>{String(row["created"] ?? "")}</span>
          ),
        }}
      />
    );
  },
});
