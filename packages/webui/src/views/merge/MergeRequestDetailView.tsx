// One merge request: the overview only.
//
// Scope of this slice: the server has no diff/commits endpoint yet, so this
// page renders the request's own record — header, facts rail, description —
// and deliberately does NOT show the commits/changes tab strip the message
// table already reserves keys for.
//
// Actions: the shell header cluster owns them (useActionBar().setActions with
// the page's custom:mrmenu slot) — a solid primary 'Merge (squash)' while the
// request is open and a ghost 'Close merge request' beside it. Both reload the
// record through the gateway's own answer (merge/close return the updated
// record), so the page never needs a second round-trip or a refresh button.
//
// This is a read-once page: useAsyncData without polling (a detail view that
// silently re-fetches under the reader is not a detail view).

import { computed, defineComponent, ref, watch } from "vue";
import { useRoute } from "vue-router";

import {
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
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { GatewayError, type MergeRequestRecord } from "@/api/types";
import { PageState } from "@/components/PageState";
import { toGatewayError, useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { useT } from "@/i18n";

import "./merge.scss";

type MrJob = "merge" | "close";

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

    // The COMMITS section is derived, not invented: the server has no
    // per-workspace history endpoint yet, but every snapshot record carries
    // the workspace it was committed to, so the branch's own snapshots are
    // the merge request's commits. One read, filtered client-side; the read
    // is bounded by the server's page limit (`listSnapshots` defaults to a
    // capped page) and the card renders the newest ten.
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
    // a new resource, so the lane re-reads.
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
                    <HkCard title={t("mr.detail.tab.commits")}>
                      {commits.value.length > 0 ? (
                        <HkTable
                          columns={commitColumns.value}
                          rows={commits.value}
                          rowKey="sha"
                        />
                      ) : (
                        <p class="noa-muted">{t("mr.detail.commits.empty")}</p>
                      )}
                    </HkCard>
                  </div>
                ) : null,
            }}
          </PageState>
        </div>
      );
    };
  },
});
