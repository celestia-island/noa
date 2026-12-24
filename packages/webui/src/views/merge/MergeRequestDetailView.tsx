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
// The cluster also carries a ghost 'Edit merge request' (slice 7d) for a
// write role on an OPEN or CLOSED request: it opens ONE inline form in the
// Overview's description card, over the description and above the labels
// (which stay mounted), seeded from the record. Save sends prs.update with
// ONLY the fields whose trimmed draft differs from the record (an unchanged
// draft has nothing to save); the answer replaces the record, so the header
// title and the body follow with no second prs.get. A refused save keeps the
// form and the server's message; Cancel drops the draft, and so does leaving
// for another request. A MERGED request has no Edit: merged history is
// immutable and the server refuses the edit. A reader sees no Edit either.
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
//
// A same-route number change clears the record BEFORE the reload, so a late
// answer of a merge, a close or an edit that was in flight describes the old
// request and lands on nothing.

import { computed, defineComponent, ref, watch, type VNode } from "vue";
import { useRoute, useRouter } from "vue-router";

import {
  HkAdaptiveTabs,
  HkAlert,
  HkButton,
  HkCard,
  HkInput,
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
import { ProseBody } from "@/components/ProseBody";
import { toGatewayError, useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

import { MrChanges } from "./MrChanges";
import { MrCommitDiff, type CommitRow } from "./MrCommitDiff";
import { MrDiscussion, firstBlockingReason, gatePill } from "./MrDiscussion";
import { MrLabels } from "./MrLabels";
import { MrMergeStatus, mergeConflictPaths } from "./MrMergeStatus";
import { MrMilestone } from "./MrMilestone";
import { MrPeople } from "./MrPeople";
import "./merge.scss";

type MrJob = "merge" | "close";

/** The fields an edit may change; prs.update keeps every absent one. */
interface MrEditPatch {
  title?: string;
  body?: string;
}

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
    const session = useSessionStore();
    const readOnly = computed(() => session.identity?.role === "reader");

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
      const current = lane.data.value;
      if (busy.value || !current) return;
      // The request the write is about: a same-route number change while it
      // is in flight must not adopt the old request's answer into the new
      // page (the record is cleared on the change, so this lands on nothing).
      const target = current.number;
      busy.value = "merge";
      actionError.value = null;
      try {
        // The gateway answers with the updated record: adopt it instead of
        // re-reading (one request, and the page shows the merge the server
        // actually performed).
        const updated = await gateway.mergeMergeRequest(target, true);
        if (lane.data.value?.number !== target) return;
        lane.data.value = updated;
        changesToken.value += 1;
        void mergeStatus.reload();
      } catch (error) {
        if (lane.data.value?.number !== target) return;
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
      const current = lane.data.value;
      if (busy.value || !current) return;
      // As in mergeSquash: the answer is about `target`, or it is dropped.
      const target = current.number;
      busy.value = "close";
      actionError.value = null;
      try {
        const updated = await gateway.closeMergeRequest(target);
        if (lane.data.value?.number !== target) return;
        lane.data.value = updated;
        changesToken.value += 1;
        void mergeStatus.reload();
      } catch (error) {
        if (lane.data.value?.number !== target) return;
        actionError.value = toGatewayError(error);
        // The close may have been refused because the request moved on:
        // refresh the checks so the card stops telling the old story.
        void mergeStatus.reload();
      } finally {
        busy.value = null;
      }
    }

    // ── edit the title and description (an inline form in the Overview) ──
    const editing = ref(false);
    const editTitle = ref("");
    const editBody = ref("");
    const savingEdit = ref(false);
    const editError = ref<GatewayError | null>(null);

    /** What prs.update carries: ONLY the fields whose trimmed draft
     *  differs from the stored record. The record is stored trimmed, so a
     *  draft that differs only around the edges is not a change, and a
     *  cleared description goes as an explicit "" only when the request HAD
     *  one (a request without one has nothing to clear: typed-then-cleared
     *  is "" against "", i.e. unchanged). */
    const editPatch = computed<MrEditPatch>(() => {
      const current = mergeRequest.value;
      if (!editing.value || !current) return {};
      const patch: MrEditPatch = {};
      const title = editTitle.value.trim();
      const body = editBody.value.trim();
      if (title !== current.title) patch.title = title;
      if (body !== current.body) patch.body = body;
      return patch;
    });
    const editChanged = computed(() => Object.keys(editPatch.value).length > 0);
    // The disabled Save's reason: nothing differs from the record. `title`
    // is not a declared HkButton prop; it rides the fall-through attrs.
    const editSaveTitle = computed(() =>
      editChanged.value ? undefined : t("mr.edit.unchanged"),
    );

    function dropEdit(): void {
      editing.value = false;
      editTitle.value = "";
      editBody.value = "";
      editError.value = null;
    }

    function openEdit(): void {
      const current = mergeRequest.value;
      // A merged request is immutable history (the server refuses the edit)
      // and a reader writes nothing; both show no Edit to open in the first
      // place, and the guard here keeps it so.
      if (!current || readOnly.value || current.state === "merged" || editing.value || savingEdit.value) return;
      editError.value = null;
      editTitle.value = current.title;
      editBody.value = current.body;
      editing.value = true;
    }

    function cancelEdit(): void {
      if (savingEdit.value) return;
      dropEdit();
    }

    async function saveEdit(): Promise<void> {
      const current = mergeRequest.value;
      const patch = editPatch.value;
      if (!current || savingEdit.value || !editChanged.value) return;
      const number = current.number;
      savingEdit.value = true;
      editError.value = null;
      try {
        // Adopt the stored record the server answers (trimmed fields)
        // instead of a second prs.get: the header title and the body follow.
        const updated = await gateway.updateMergeRequest(number, patch);
        // The page moved to another request while the save was in flight:
        // the answer describes the old one, whose draft is already dropped.
        if (mergeRequest.value?.number !== number) return;
        lane.data.value = updated;
        dropEdit();
      } catch (error) {
        // A refused field (a blank or too-long title), or a request merged
        // meanwhile (merged history is immutable), keeps the form and the
        // draft; the server's own message is the copy.
        if (mergeRequest.value?.number === number) editError.value = toGatewayError(error);
      } finally {
        savingEdit.value = false;
      }
    }

    // ── the header action cluster (registered once; dies with the page) ──
    bar.setActions(() => {
      const record = lane.data.value;
      if (!record) return [];
      const working = busy.value !== null;
      const actions: VNode[] = [];
      // Merged and closed requests are immutable history: neither action
      // exists there, and a dead affordance would be a lie.
      if (record.state === "open") {
        actions.push(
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
        );
      }
      // The edit is the one write a CLOSED request still admits (a typo fix
      // moves no state; this console has no reopen, so closed is final);
      // a MERGED one is history the server refuses to rewrite, so it shows
      // no Edit, and a reader writes nothing. The action opens the form: while it is open,
      // or its save is in flight, there is nothing to open, and re-seeding
      // it would drop the draft.
      if (record.state !== "merged" && !readOnly.value) {
        actions.push(
          <HkButton
            key="mr-edit"
            variant="ghost"
            size="sm"
            disabled={editing.value || savingEdit.value}
            onClick={openEdit}
          >
            {t("mr.detail.edit")}
          </HkButton>,
        );
      }
      return actions;
    }, PageActionSlot.Primary);

    // The inline edit form replaces the description while it is open; the
    // labels, milestone and people lines under it stay mounted and usable.
    // Enter in the title saves (the textarea keeps its newline).
    function renderEditForm() {
      const saving = savingEdit.value;
      return (
        <form
          class="noa-mr-edit"
          onSubmit={(event: Event) => {
            event.preventDefault();
            void saveEdit();
          }}
        >
          {editError.value ? (
            <HkAlert
              variant="error"
              message={editError.value.message || t("error.description")}
            />
          ) : null}
          <HkInput
            modelValue={editTitle.value}
            onUpdate:modelValue={(value: string) => {
              editTitle.value = value;
            }}
            label={t("mr.edit.field.title")}
            disabled={saving}
            submitOnEnter={() => {
              void saveEdit();
            }}
            {...{ maxlength: "200" }}
          />
          <HkInput
            modelValue={editBody.value}
            onUpdate:modelValue={(value: string) => {
              editBody.value = value;
            }}
            type="textarea"
            rows={6}
            autoGrow
            autoGrowMax={320}
            label={t("mr.edit.field.body")}
            disabled={saving}
          />
          <div class="noa-mr-edit-actions">
            <HkButton variant="secondary" size="sm" disabled={saving} onClick={cancelEdit}>
              {t("common.cancel")}
            </HkButton>
            <HkButton
              variant="primary"
              size="sm"
              loading={saving}
              disabled={saving || !editChanged.value}
              {...({ title: editSaveTitle.value } as Record<string, string | undefined>)}
              onClick={() => {
                void saveEdit();
              }}
            >
              {saving ? t("mr.edit.saving") : t("mr.edit.save")}
            </HkButton>
          </div>
        </form>
      );
    }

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
        // The edit draft is page state: it must not survive to the next
        // request (whose record it would be compared against, or worse,
        // saved into).
        dropEdit();
        // The component is reused across a same-route number change: drop
        // the previous request's answer BEFORE the read so its header, body
        // and actions never act on the old number while the new one is in
        // flight, and a late merge / close / edit answer for the old one
        // lands on nothing.
        lane.data.value = null;
        // Only the record is re-read here: the watcher on the record is
        // what loads the review summary and the merge checks (null ->
        // record), so reloading them here as well fired both reads twice per
        // navigation and made the chip arrive one round trip later.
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
            {editing.value
              ? renderEditForm()
              : record.body && record.body.trim().length > 0 ? (
                  <ProseBody content={record.body} />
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
                      <MrChanges
                        number={record.number}
                        state={record.state}
                        reloadToken={changesToken.value}
                      />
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
