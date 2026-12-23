// One merge request, in three sections.
//
// The section strip is this page's SUBJECT SWITCHER, so it lives in the
// shell footer's centre band (useActionBar().setFooterCenter) — never as a
// strip above the content it re-renders — and the chosen section is carried
// in the route query (`?tab=commits`): a deep link lands on the same section.
// Switching REPLACES the entry (the console's convention, like every other
// tab query), so Back leaves the page rather than walking the sections.
//
//   overview — the request's own record: description, labels, the one
//              milestone, the assignee and reviewers, and the facts rail,
//   commits  — the DERIVED commit list: the server has no per-workspace
//              history endpoint yet, but every snapshot record carries the
//              workspace it was committed to, so the branch's own snapshots
//              are the merge request's commits (one read, filtered here,
//              newest ten rendered) -- each expandable into its own diff in
//              MrCommitDiff, over the parents the same records carry,
//              `?commit=` / `?file=` naming the expansion (this tab's own
//              `file`, distinct from the Changes tab's),
//   changes  — the server's diff (`diff.pr`), in MrChanges: paths grouped by
//              kind and the head content of a file on demand,
//   discussion — the review model (slice 3c), in MrDiscussion: comments,
//              review verdicts and the merge gate as the server states it.
//
// Actions: the shell header cluster owns them (useActionBar().setActions
// with the page's custom:mrmenu slot) — a solid primary 'Merge (squash)'
// while the request is open and a ghost 'Close merge request' beside it.
// Both adopt the record the gateway ANSWERS with (merge/close return the
// updated record), so the page never needs a second round-trip or a refresh
// button; a successful merge/close also bumps the changes panel's token,
// because which pair `diff.pr` compares changes with the request's state.
// The merge button stays ENABLED whatever the review gate says (the server
// is the gate and answers 422); its `title` carries the first blocking
// reason from `prs.review.summary`, the same read the Overview chip and the
// discussion panel explain. The requirement comes from the BASE tree's
// policy (the trunk the merge lands on), which the author's branch cannot
// switch off; when that policy is unreadable the server reports a closed
// gate (`required: null`) and the chip says so.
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
  PageActionSlot,
  formatDateTime,
  useActionBar,
  type PillState,
  type TabItem,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { GatewayError, type MergeRequestRecord } from "@/api/types";
import type { MergeStatusResult, ReviewSummary } from "@/bindings";
import { PageState } from "@/components/PageState";
import { toGatewayError, useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { useT } from "@/i18n";

import { MrChanges } from "./MrChanges";
import { MrCommitDiff, type CommitRow } from "./MrCommitDiff";
import { MrDiscussion, firstBlockingReason, gatePill } from "./MrDiscussion";
import { MrLabels } from "./MrLabels";
import { MrMergeStatus, mergeConflictPaths } from "./MrMergeStatus";
import { MrMilestone } from "./MrMilestone";
import { MrPeople } from "./MrPeople";
import "./merge.scss";

type MrJob = "merge" | "close";

type MrTab = "overview" | "commits" | "changes" | "discussion";

const TABS: MrTab[] = ["overview", "commits", "changes", "discussion"];

const TAB_LABEL_KEYS: Record<MrTab, string> = {
  overview: "mr.detail.tab.overview",
  commits: "mr.detail.tab.commits",
  changes: "mr.detail.tab.changes",
  discussion: "mr.detail.tab.discussion",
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

    // ── the review gate (slice 3c) ────────────────────────────────────
    // `prs.review.summary` once the record is on screen: the header merge
    // button's title, the Overview chip and the discussion panel all read
    // this one lane. A failure here (a head workspace gone) must not take
    // the page down -- the record stands on its own, and the panel says so.
    const reviewSummary = useAsyncData<ReviewSummary>(async () => {
      const value = number.value;
      if (!Number.isFinite(value) || value <= 0) {
        throw new GatewayError("not a merge request number: " + String(route.params["number"]), "notFound", 404);
      }
      return gateway.reviewSummary(value);
    }, { poll: false, immediate: false });
    const blockingTitle = computed(() => firstBlockingReason(reviewSummary.data.value));

    // ── the merge gate preview (slice 5b) ────────────────────────────
    // `prs.mergeStatus` runs the SAME gate `prs.merge` enforces and reports
    // it check by check without writing. Loaded with the summary: one read
    // per Overview load, re-read after a merge/close or a verdict. A failed
    // read is an inline error in the Overview card, never a page error.
    const mergeStatus = useAsyncData<MergeStatusResult>(async () => {
      const value = number.value;
      if (!Number.isFinite(value) || value <= 0) {
        throw new GatewayError(
          "not a merge request number: " + String(route.params["number"]),
          "notFound",
          404,
        );
      }
      return gateway.getMergeStatus(value);
    }, { poll: false, immediate: false });
    const mergeConflicts = computed(() => mergeConflictPaths(mergeStatus.data.value));
    const conflictTitle = computed(() =>
      mergeConflicts.value.length > 0
        ? t("mr.mergeStatus.conflictHint", { files: mergeConflicts.value.join(", ") })
        : undefined,
    );
    const mergeTitle = computed(() => conflictTitle.value ?? blockingTitle.value);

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
      // The COMMITS tab's selection -- `commit`, and the `file` open inside
      // it -- is that tab's own: on the Changes tab `file` names a file of
      // the request's whole diff, so leaving the commits tab drops both
      // rather than handing the next tab a path to read with its own meaning.
      if (activeTab.value === "commits") {
        delete query["commit"];
        delete query["file"];
      }
      void router.replace({ query });
    }

    // The strip switches between a RECORD's sections: it registers once the
    // request is on screen and clears when it is gone (a 404 or a still-
    // loading request has no sections, and the zone stays empty rather than
    // carrying a dead switcher).
    watch(mergeRequest, (record, before) => {
      if (record && !before) {
        void reviewSummary.reload();
        void mergeStatus.reload();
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
    // newest ten. Each row carries its snapshot's parents: the first one (or
    // the empty sentinel for a root commit) is the base of the commit's own
    // diff, which the row expands into on demand.
    const snapshots = useAsyncData(() => gateway.listSnapshots(), { poll: false });
    const commits = computed<CommitRow[]>(() => {
      const record = mergeRequest.value;
      if (!record) return [];
      return (snapshots.data.value ?? [])
        .filter((snapshot) => snapshot.workspace === record.head)
        .sort((a, b) => b.timestamp - a.timestamp)
        .slice(0, 10)
        .map((snapshot) => ({
          key: snapshot.id,
          sha: snapshot.id,
          message: snapshot.message,
          author: snapshot.author,
          // Snapshot timestamps are microseconds (crate::now_micros).
          when: formatDateTime(snapshot.timestamp / 1000),
          parents: snapshot.parents,
        }));
    });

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
        void mergeStatus.reload();
      } catch (error) {
        actionError.value = toGatewayError(error);
        // A refused merge (a conflict the snapshot did not see, a gate that
        // closed since the preview) or a failed one is exactly when the
        // preview is stale: re-read both the gate summary and the checks so
        // the card and the disabled state agree with what the server just
        // answered.
        void reviewSummary.reload();
        void mergeStatus.reload();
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
        void mergeStatus.reload();
      } catch (error) {
        actionError.value = toGatewayError(error);
        // The close may have been refused because the request moved on:
        // refresh the checks so the card stops telling the old story.
        void mergeStatus.reload();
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
          disabled={working || mergeConflicts.value.length > 0}
          // The server is the gate and the review gate stays explained by the
          // summary; a previewed merge conflict is the one extra case that
          // disables the action before the server's 409. `title` is not one
          // of HkButton's declared props: it rides the fall-through attrs (the
          // component spreads them onto its button), so it is passed as a
          // spread rather than a declared attribute.
          {...({ title: mergeTitle.value } as Record<string, string | undefined>)}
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
        reviewSummary.data.value = null;
        reviewSummary.error.value = null;
        mergeStatus.data.value = null;
        mergeStatus.error.value = null;
        void lane.reload();
        void reviewSummary.reload();
        void mergeStatus.reload();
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

    /** The Overview's compact chip into the Discussion tab: the gate's light
     *  and count, as the server states them. Absent until the summary lands
     *  or when it failed -- a chip that guessed would be a lie. */
    function renderReviewChip() {
      const summary = reviewSummary.data.value;
      if (!summary) return null;
      // An unreadable policy has no number to show: the pill's red light and
      // the plain title carry it, and the discussion names the reason.
      const label =
        summary.required !== null && summary.required > 0
          ? t("mr.review.overviewChip", { approvals: summary.approvals, required: summary.required })
          : t("mr.review.title");
      return (
        <button
          type="button"
          class="noa-review-chip"
          title={t("mr.detail.tab.discussion")}
          onClick={() => {
            setTab("discussion");
          }}
        >
          <HkStatusPill state={gatePill(summary)} label={label} />
        </button>
      );
    }

    function renderOverview(record: MergeRequestRecord) {
      return (
        <div class="noa-split">
          <HkCard>
            {record.body && record.body.trim().length > 0 ? (
              <div class="noa-prose">{record.body}</div>
            ) : (
              <p class="noa-muted">{t("mr.detail.noBody")}</p>
            )}
            <MrLabels number={record.number} />
            {/* The milestone is a field of the record: the lane adopts the
                record the set answers with, like merge / close do. */}
            <MrMilestone
              number={record.number}
              milestone={record.milestone ?? null}
              onSet={(next) => {
                lane.data.value = next;
              }}
            />
            {/* The assignee and reviewers are fields of the record too: the
                lane adopts the record either set answers with. The gate
                author (never a reviewer option) is the identity the server
                stamped, not the display author. */}
            <MrPeople
              number={record.number}
              assignee={record.assignee ?? null}
              reviewers={record.reviewers ?? []}
              author={record.created_by ?? record.author}
              onSet={(next) => {
                lane.data.value = next;
              }}
            />
            <div class="noa-review-actions">{renderReviewChip()}</div>
          </HkCard>
          <div class="noa-stack">
            {/* The merge gate previewed beside the record it would merge:
                the same checks the merge enforces, rendered before the click.
                Only an OPEN request has checks to show -- after a merge or a
                close the request is immutable history and a "Blocked / not
                open" card would read as a warning about a finished job. */}
            {record.state === "open" ? (
              <MrMergeStatus
                status={mergeStatus.data.value}
                error={mergeStatus.error.value}
                onRetry={() => {
                  void mergeStatus.reload();
                }}
              />
            ) : null}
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
            <MrCommitDiff commits={commits.value} />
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
                    {activeTab.value === "discussion" ? (
                      <MrDiscussion
                        number={record.number}
                        // The gate excludes the CREATOR (the identity the
                        // server stamped), which is not the display author.
                        author={record.created_by ?? record.author}
                        state={record.state}
                        summary={reviewSummary.data.value}
                        summaryError={reviewSummary.error.value}
                        onReviewed={() => {
                          void reviewSummary.reload();
                          void mergeStatus.reload();
                        }}
                        onRetrySummary={() => {
                          void reviewSummary.reload();
                        }}
                      />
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
