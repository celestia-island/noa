// One merge request, in three sections.
//
// The section strip is this page's SUBJECT SWITCHER, so it lives in the
// shell footer's centre band (useActionBar().setFooterCenter) — never as a
// strip above the content it re-renders — and the chosen section is carried
// in the route query (`?tab=commits`): a deep link lands on the same section.
// Switching REPLACES the entry (the console's convention, like every other
// tab query), so Back leaves the page rather than walking the sections.
//
//   overview — the request's own record: description + facts rail,
//   commits  — the DERIVED commit list: the server has no per-workspace
//              history endpoint yet, but every snapshot record carries the
//              workspace it was committed to, so the branch's own snapshots
//              are the merge request's commits (one read, filtered here,
//              newest ten rendered),
//   changes  — the server's diff (`diff.pr`), in MrChanges: paths grouped by
//              kind and the head content of a file on demand.
//
// Actions: the shell header cluster owns them (useActionBar().setActions
// with the page's custom:mrmenu slot) — a solid primary 'Merge (squash)'
// while the request is open and a ghost 'Close merge request' beside it.
// Both adopt the record the gateway ANSWERS with (merge/close return the
// updated record), so the page never needs a second round-trip or a refresh
// button; a successful merge/close also bumps the changes panel's token,
// because which pair `diff.pr` compares changes with the request's state.
//
// This is a read-once page: useAsyncData without polling (a detail view that
// silently re-fetches under the reader is not a detail view).

import { computed, defineComponent, ref, watch } from "vue";
import { useRoute, useRouter } from "vue-router";

import {
  HkAdaptiveTabs,
  HkAlert,
  HkButton,
  HkCard,
  HkPageHeader,
  HkStatusPill,
  HkTable,
  PageActionSlot,
  formatDateTime,
  useActionBar,
  type PillState,
  type TabItem,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { GatewayError, type MergeRequestRecord } from "@/api/types";
import { PageState } from "@/components/PageState";
import { toGatewayError, useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { useT } from "@/i18n";

import { MrChanges } from "./MrChanges";
import "./merge.scss";

type MrJob = "merge" | "close";

type MrTab = "overview" | "commits" | "changes";

const TABS: MrTab[] = ["overview", "commits", "changes"];

const TAB_LABEL_KEYS: Record<MrTab, string> = {
  overview: "mr.detail.tab.overview",
  commits: "mr.detail.tab.commits",
  changes: "mr.detail.tab.changes",
};

function normalizeTab(value: unknown): MrTab {
  const raw = Array.isArray(value) ? value[0] : value;
  return typeof raw === "string" && (TABS as string[]).includes(raw)
    ? (raw as MrTab)
    : "overview";
}

function statePill(state: string): PillState {
  if (state === "merged") return "ok";
  if (state === "open") return "warn";
  return "unknown";
}

interface MergeRequestFact {
  key: string;
  label: string;
  value: string;
  mono: boolean;
}

export default defineComponent({
  name: "MergeRequestDetailView",
  setup() {
    const route = useRoute();
    const router = useRouter();
    const { t } = useT();
    const bar = useActionBar();

    // The route param is the identity; a non-numeric path segment is not a
    // server error but a missing resource, so it renders the not-found copy.
    const number = computed(() => Number(route.params["number"]));

    const lane = useAsyncData<MergeRequestRecord>(async () => {
      const value = number.value;
      if (!Number.isFinite(value) || value <= 0) {
        throw new GatewayError(
          "not a merge request number: " + String(route.params["number"]),
          "notFound",
          404,
        );
      }
      return gateway.getMergeRequest(value);
    }, { poll: false });

    const mergeRequest = computed(() => lane.data.value);

    // ── the section strip (footer-centre subject switcher, ?tab=) ──────
    const activeTab = computed<MrTab>(() => normalizeTab(route.query["tab"]));

    const tabItems = computed<TabItem[]>(() =>
      TABS.map((key) => ({ key, label: t(TAB_LABEL_KEYS[key]) })),
    );

    function setTab(next: MrTab): void {
      if (next === activeTab.value) return;
      const query = { ...route.query };
      if (next === "overview") delete query["tab"];
      else query["tab"] = next;
      void router.replace({ query });
    }

    // The strip switches between a RECORD's sections: it registers once the
    // request is on screen and clears when it is gone (a 404 or a still-
    // loading request has no sections, and the zone stays empty rather than
    // carrying a dead switcher).
    watch(mergeRequest, (record, before) => {
      if (record && !before) {
        bar.setFooterCenter(() => [
          <HkAdaptiveTabs
            key="mr-tabs"
            modelValue={activeTab.value}
            tabs={tabItems.value}
            ariaLabel={t("mr.detail.tabsAria")}
            placement="top-center"
            onUpdate:modelValue={(value: string) => setTab(normalizeTab(value))}
          />,
        ]);
      } else if (!record && before) {
        bar.clearFooterCenter();
      }
    }, { immediate: true });

    // The COMMITS section is derived, not invented: the branch's own
    // snapshots are the merge request's commits. One read, filtered
    // client-side; the read is bounded by the server's page limit
    // (`listSnapshots` defaults to a capped page) and the card renders the
    // newest ten.
    const snapshots = useAsyncData(() => gateway.listSnapshots(), { poll: false });
    const commits = computed(() => {
      const record = mergeRequest.value;
      if (!record) return [];
      return (snapshots.data.value ?? [])
        .filter((snapshot) => snapshot.workspace === record.head)
        .sort((a, b) => b.timestamp - a.timestamp)
        .slice(0, 10)
        .map((snapshot) => ({
          sha: snapshot.id,
          message: snapshot.message,
          author: snapshot.author,
          // Snapshot timestamps are microseconds (crate::now_micros).
          when: formatDateTime(snapshot.timestamp / 1000),
        }));
    });
    const commitColumns = computed(() => [
      { key: "sha", title: t("commits.col.sha"), width: "9rem", copyable: true },
      { key: "message", title: t("commits.col.message"), singleLine: true, minWidth: "14rem" },
      { key: "author", title: t("commits.col.author"), width: "8rem", singleLine: true },
      { key: "when", title: t("commits.col.date"), width: "12rem", singleLine: true },
    ]);

    const busy = ref<MrJob | null>(null);
    const actionError = ref<GatewayError | null>(null);
    const actionErrorCopy = useErrorCopy(actionError, t);
    const actionErrorText = computed(
      () => actionErrorCopy.value.title + " — " + actionErrorCopy.value.description,
    );

    /** Bumped when the record changes state underneath the changes panel:
     *  `diff.pr` compares different snapshots for a merged request. */
    const changesToken = ref(0);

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

    async function mergeSquash(): Promise<void> {
      if (busy.value || !lane.data.value) return;
      busy.value = "merge";
      actionError.value = null;
      try {
        // The gateway answers with the updated record: adopt it instead of
        // re-reading (one request, and the page shows the merge the server
        // actually performed).
        lane.data.value = await gateway.mergeMergeRequest(number.value, true);
        changesToken.value += 1;
      } catch (error) {
        actionError.value = toGatewayError(error);
      } finally {
        busy.value = null;
      }
    }

    async function closeRequest(): Promise<void> {
      if (busy.value || !lane.data.value) return;
      busy.value = "close";
      actionError.value = null;
      try {
        lane.data.value = await gateway.closeMergeRequest(number.value);
        changesToken.value += 1;
      } catch (error) {
        actionError.value = toGatewayError(error);
      } finally {
        busy.value = null;
      }
    }

    // ── the header action cluster (registered once; dies with the page) ──
    bar.setActions(() => {
      const record = lane.data.value;
      // Merged and closed requests are immutable history: neither action
      // exists there, and a dead affordance would be a lie.
      if (!record || record.state !== "open") return [];
      const working = busy.value !== null;
      return [
        <HkButton
          key="merge-squash"
          variant="primary"
          size="sm"
          loading={busy.value === "merge"}
          disabled={working}
          onClick={() => {
            void mergeSquash();
          }}
        >
          {busy.value === "merge" ? t("mr.detail.merging") : t("mr.detail.mergeSquash")}
        </HkButton>,
        <HkButton
          key="close-request"
          variant="ghost"
          size="sm"
          disabled={working}
          onClick={() => {
            void closeRequest();
          }}
        >
          {t("mr.detail.close")}
        </HkButton>,
      ];
    }, PageActionSlot.Primary);

    // One instance serves every /merge-requests/:number link: a new number is
    // a new resource, so the lane reloads.
    watch(
      () => route.params["number"],
      () => {
        actionError.value = null;
        void lane.reload();
      },
    );

    const headerTitle = computed(() => {
      const record = lane.data.value;
      if (record) return "#" + record.number + " " + record.title;
      return Number.isFinite(number.value) && number.value > 0 ? "#" + number.value : "";
    });

    const facts = computed<MergeRequestFact[]>(() => {
      const record = lane.data.value;
      if (!record) return [];
      const snapshot = record.merge_snapshot ?? "";
      return [
        { key: "base", label: t("mr.detail.base"), value: record.base, mono: true },
        { key: "head", label: t("mr.detail.head"), value: record.head, mono: true },
        { key: "author", label: t("common.author"), value: record.author, mono: false },
        {
          key: "created",
          label: t("common.created"),
          value: formatDateTime(record.created_at * 1000),
          mono: false,
        },
        {
          key: "merge-snapshot",
          label: t("mr.detail.mergeSnapshot"),
          value: snapshot || t("common.none"),
          mono: snapshot !== "",
        },
      ];
    });

    function renderOverview(record: MergeRequestRecord) {
      return (
        <div class="noa-split">
          <HkCard>
            {record.body && record.body.trim().length > 0 ? (
              <div class="noa-prose">{record.body}</div>
            ) : (
              <p class="noa-muted">{t("mr.detail.noBody")}</p>
            )}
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
      );
    }

    function renderCommits() {
      return (
        <HkCard title={t("mr.detail.tab.commits")}>
          {snapshots.loading.value && snapshots.data.value === null ? (
            <p class="noa-muted">{t("common.loading")}</p>
          ) : snapshots.error.value ? (
            // A failed read is a failure, not a verdict: the empty copy
            // would claim the branch has no commits.
            <PageState error={snapshots.error.value} onRetry={() => void snapshots.reload()} />
          ) : commits.value.length > 0 ? (
            <HkTable
              columns={commitColumns.value}
              rows={commits.value}
              rowKey="sha"
            />
          ) : (
            <p class="noa-muted">{t("mr.detail.commits.empty")}</p>
          )}
        </HkCard>
      );
    }

    return () => {
      const record = mergeRequest.value;
      return (
        <div class="noa-page">
          <HkPageHeader dense title={headerTitle.value}>
            {{
              titleExtra: () =>
                record ? (
                  <HkStatusPill state={statePill(record.state)} label={stateLabel(record.state)} />
                ) : null,
            }}
          </HkPageHeader>

          <PageState
            loading={lane.loading.value && !record}
            error={lane.error.value}
            onRetry={() => void lane.reload()}
          >
            {{
              default: () =>
                record ? (
                  <div class="noa-stack">
                    {actionError.value ? (
                      <HkAlert variant="error" message={actionErrorText.value} />
                    ) : null}
                    {activeTab.value === "overview" ? renderOverview(record) : null}
                    {activeTab.value === "commits" ? renderCommits() : null}
                    {activeTab.value === "changes" ? (
                      <MrChanges number={record.number} reloadToken={changesToken.value} />
                    ) : null}
                  </div>
                ) : null,
            }}
          </PageState>
        </div>
      );
    };
  },
});
