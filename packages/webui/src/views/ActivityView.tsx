import { computed, defineComponent, ref, shallowRef, watch } from "vue";
import { RouterLink, useRoute, useRouter } from "vue-router";

import {
  HkAdminTablePage,
  HkAlert,
  HkButton,
  HkCard,
  HkFilterBar,
  HkInput,
  HkLoadMore,
  HkPageHeader,
  HkSelect,
  HTable,
  PageActionSlot,
  useActionBar,
  type HTableColumn,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { GatewayError } from "@/api/types";
import type { ActivityEventsResult, EventRecord } from "@/bindings";
import { PageState } from "@/components/PageState";
import { toGatewayError, useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { useRelativeTime, useT, useTranslateOr } from "@/i18n";

import "./activity.scss";

/** The page an event's subject lives on, derived from its spelling:
 *  `merge_request:<repo>:<n>`, `issue:<n>`, `label:<name>`,
 *  `milestone:<name>`, `user:<name>`. A subject this build does not know
 *  links nowhere: the title still reads, the row just is not a door. The
 *  separator cannot appear inside a segment (a repo, label, milestone or
 *  user name is `[a-z0-9-]`), so the split is exact. */
function subjectRoute(subject: string): string | undefined {
  const [kind, ...rest] = subject.split(":");
  const digits = (value: string | undefined) =>
    value !== undefined && /^\d+$/.test(value) ? value : undefined;
  switch (kind) {
    case "merge_request": {
      const number = digits(rest[1]);
      if (rest.length !== 2 || number === undefined) return undefined;
      // An empty repo is the bare route, exactly like the request lists.
      const repo = rest[0];
      return repo
        ? `/projects/${encodeURIComponent(repo)}/merge-requests/${number}`
        : `/merge-requests/${number}`;
    }
    case "issue": {
      const number = digits(rest[0]);
      return rest.length === 1 && number !== undefined ? `/issues/${number}` : undefined;
    }
    case "label":
      return rest.length === 1 && rest[0] ? "/labels" : undefined;
    case "milestone":
      return rest.length === 1 && rest[0] ? "/milestones" : undefined;
    case "user":
      return rest.length === 1 && rest[0] ? "/users" : undefined;
    default:
      return undefined;
  }
}

/** The kind groups the filter select offers. Each group's id is the readable
 *  `?group=` value the URL carries; `kinds` are the server's exact kind
 *  spellings the view sends as `activity.events.kinds` (an empty list = every
 *  kind, the "all" row). */
type ActivityGroupId =
  | "all"
  | "merge-requests"
  | "reviews"
  | "issues"
  | "labels-milestones"
  | "people";

const GROUP_ALL: ActivityGroupId = "all";

interface ActivityKindGroup {
  id: ActivityGroupId;
  labelKey: string;
  kinds: string[];
}

const KIND_GROUPS: ActivityKindGroup[] = [
  { id: GROUP_ALL, labelKey: "activity.filter.group.all", kinds: [] },
  {
    id: "merge-requests",
    labelKey: "activity.filter.group.mergeRequests",
    kinds: ["merge_request.created", "merge_request.updated", "merge_request.merged", "merge_request.closed"],
  },
  {
    id: "reviews",
    labelKey: "activity.filter.group.reviews",
    kinds: [
      "review.submitted",
      "comment.created",
      "thread.created",
      "thread.replied",
      "thread.resolved",
      "thread.reopened",
    ],
  },
  {
    id: "issues",
    labelKey: "activity.filter.group.issues",
    kinds: ["issue.created", "issue.updated", "issue.closed", "issue.reopened"],
  },
  {
    id: "labels-milestones",
    labelKey: "activity.filter.group.labelsMilestones",
    kinds: [
      "label.created",
      "label.deleted",
      "milestone.created",
      "milestone.updated",
      "milestone.deleted",
    ],
  },
  {
    id: "people",
    labelKey: "activity.filter.group.people",
    kinds: ["assignee.set", "reviewers.set", "user.created", "user.deleted"],
  },
];

/** The group id a route query value names: an unknown or absent one is the
 *  unfiltered "all" row, so a stale link never breaks the page. */
function normalizeGroup(value: unknown): ActivityGroupId {
  const raw = Array.isArray(value) ? value[0] : value;
  const match = KIND_GROUPS.find((group) => group.id === raw);
  return match ? match.id : GROUP_ALL;
}

/** One actor filter the URL carries: the first string, trimmed; blank = no
 *  actor filter. */
function normalizeActor(value: unknown): string {
  const raw = Array.isArray(value) ? value[0] : value;
  return typeof raw === "string" ? raw.trim() : "";
}

function groupKinds(group: ActivityGroupId): string[] {
  return KIND_GROUPS.find((candidate) => candidate.id === group)?.kinds ?? [];
}

/**
 * The console's one activity feed, read from the SERVER'S log (slice 6a):
 * one `activity.events` call on load, polled on the family cadence,
 * replacing the client-side fan-out that merged `repos.list` + `prs.list` +
 * `snapshots.list` + ten `runs.list` answers in the browser.
 *
 * The feed is a SINGLE-COLUMN table: every row is one composed line -- time
 * · kind · actor · title -- because an activity entry is a sentence, not a
 * record with orthogonal fields. The relative times stay current as each
 * poll recomputes them.
 *
 * Paging: the answer's `next` is a cursor. "Load more" (hikari's unified
 * bottom indicator, `HkLoadMore`) asks for the older page and APPENDS it;
 * the appended pages are anchored to the head cursor they followed, so a
 * poll that moves the head's `next` drops them (no gap), and a page that
 * answers after the head moved is dropped too. A failed older read is an
 * inline error with Retry (re-read the page) and Reload (drop the pages and
 * re-read the newest page). A hard
 * error is still "nothing ever loaded" -- the console's error anatomy with a
 * Retry that re-runs the lane -- while a failed poll over rows already on
 * screen is the scaffold's stale banner.
 *
 * Filtering (slice 6b): the page's header filter slot holds ONE HkFilterBar
 * (popover) with the kind-group select and the actor input; applying the
 * pair sends `kinds` (the group's kind ids) and `actor` to
 * `activity.events`, where the server filters BEFORE paging. Both live in
 * the route query (`?group=<id>`, `?actor=<name>`), so a filtered view is a
 * shareable link; a filter change resets the feed (root cursor, older pages
 * dropped) and an older read that answers after the change is dropped. No
 * rows under a filter gets its own empty copy and a Clear filters action,
 * distinct from the truly-empty log.
 */
export default defineComponent({
  name: "ActivityView",
  setup() {
    const route = useRoute();
    const router = useRouter();
    const { t } = useT();
    const translateOr = useTranslateOr();
    const relativeTime = useRelativeTime();
    const bar = useActionBar();

    // The active filter lives in the route query (?group=<id>, ?actor=<name>)
    // so a filtered view is a shareable link and back/forward move it; these
    // refs mirror the query for the loader (a poll keeps the filters).
    const group = ref<ActivityGroupId>(normalizeGroup(route.query["group"]));
    const actor = ref(normalizeActor(route.query["actor"]));

    // What the filter control's fields hold while editing: the pair is
    // committed together (Apply / Enter), so neither refetches per keystroke.
    const draftGroup = ref<ActivityGroupId>(group.value);
    const draftActor = ref(actor.value);

    const filtered = computed(() => group.value !== GROUP_ALL || actor.value !== "");
    const activeFilterCount = computed(
      () => (group.value === GROUP_ALL ? 0 : 1) + (actor.value ? 1 : 0),
    );

    // The newest page: one call with the server's default size, narrowed by
    // the active filter (the gateway prunes empty kinds / a blank actor, so
    // an unfiltered call sends no members).
    const feed = useAsyncData(
      () => gateway.activityEvents({ kinds: groupKinds(group.value), actor: actor.value }),
      { poll: true, label: () => t("activity.title") },
    );

    // The older pages the reader asked for, in order. The next cursor is
    // the LAST appended page's -- never the newest page's, which would
    // restart the walk over rows already on screen.
    const olderPages = shallowRef<ActivityEventsResult[]>([]);
    const olderLoading = ref(false);
    const olderError = shallowRef<GatewayError | null>(null);
    // Bumped whenever the feed is reset from the top (a filter change, a
    // Reload): an older read that answers after the reset is dropped even
    // when the new head happens to carry the same cursor.
    let filterGeneration = 0;

    // The head cursor the appended pages were fetched from. Appended pages
    // are only valid for the head they followed: a poll that changes the
    // head's `next` (new events pushed the window) leaves them continuing an
    // older head, so they are dropped instead of opening a GAP between the
    // newest page and the older ones (the union would skip the rows the new
    // head now ends at). The anchor is what makes `Load more` honest.
    const olderAnchor = shallowRef<string | null>(null);
    const headNext = computed<string | null>(() => feed.data.value?.next ?? null);

    const olderValid = computed(
      () => olderAnchor.value !== null && olderAnchor.value === headNext.value,
    );

    watch(headNext, (nextHead) => {
      if (olderAnchor.value !== null && olderAnchor.value !== nextHead) {
        olderAnchor.value = null;
        olderPages.value = [];
        olderError.value = null;
      }
    });

    const next = computed<string | null>(() => {
      if (!olderValid.value) return headNext.value;
      const pages = olderPages.value;
      return pages.length > 0 ? (pages[pages.length - 1]!.next ?? null) : headNext.value;
    });

    // Newest first, the appended pages behind the newest one; an id seen
    // twice (a poll that grew the first page into an appended row) is
    // shown once.
    const events = computed<EventRecord[]>(() => {
      const seen = new Set<string>();
      const rows: EventRecord[] = [];
      const all = [
        ...(feed.data.value?.events ?? []),
        ...(olderValid.value ? olderPages.value.flatMap((page) => page.events) : []),
      ];
      for (const event of all) {
        if (seen.has(event.id)) continue;
        seen.add(event.id);
        rows.push(event);
      }
      return rows;
    });

    async function loadOlder(): Promise<void> {
      const before = next.value;
      if (before === null || olderLoading.value) return;
      // The head this page will continue: a poll that moves the head while
      // the read is in flight makes the page stale, and it is dropped (the
      // pager re-reads from the new cursor).
      const anchor = headNext.value;
      // A filter change resets the feed; this read belongs to the previous
      // filter even when the new head happens to carry the same cursor.
      const generation = filterGeneration;
      olderLoading.value = true;
      olderError.value = null;
      try {
        // The cursor rides WITH the filters: an older page of a filtered
        // feed holds only matching rows (the server filters before paging).
        const page = await gateway.activityEvents({
          before,
          kinds: groupKinds(group.value),
          actor: actor.value,
        });
        if (generation !== filterGeneration || headNext.value !== anchor) return;
        olderAnchor.value = anchor;
        olderPages.value = [...olderPages.value, page];
      } catch (caught) {
        // A head that moved (or a filter that changed) while the read was in
        // flight makes this failure about a page that no longer continues
        // the screen: the rows already on screen stay, and the stale failure
        // is not shown.
        if (generation !== filterGeneration || headNext.value !== anchor) return;
        olderError.value = toGatewayError(caught);
      } finally {
        // Only the read that still owns the pager clears the flag: a filter
        // change or a reload already started a new walk (and cleared it).
        if (generation === filterGeneration) olderLoading.value = false;
      }
    }

    /** Drop the appended pages and reload the newest page from the top. The
     *  way back from a cursor the server no longer knows (a pruned page),
     *  from a walk that fell behind the poll, and the reset every filter
     *  change starts with. */
    function reloadFromTop(): void {
      filterGeneration += 1;
      olderAnchor.value = null;
      olderPages.value = [];
      olderError.value = null;
      // The abandoned older read must not keep the pager spinning: the new
      // feed's `Load more` is usable immediately, and the old read's finally
      // no longer owns the flag (its generation is stale).
      olderLoading.value = false;
      void feed.reload();
    }

    const rows = computed(() =>
      events.value.map((event) => ({
        id: event.id,
        timeLabel: relativeTime(event.created_us / 1000),
        // A kind this build has no string for shows its raw spelling.
        kindLabel: translateOr(`activity.kind.${event.kind}`, event.kind),
        actor: event.actor,
        subject: event.title,
        to: subjectRoute(event.subject) ?? "",
      })),
    );

    const errorCopy = useErrorCopy(feed.error, t);
    const errorText = computed(() =>
      feed.error.value
        ? `${errorCopy.value.title} — ${errorCopy.value.description}`
        : undefined,
    );
    const hardError = computed(() =>
      feed.error.value && rows.value.length === 0 ? errorText.value : undefined,
    );
    const staleError = computed(() =>
      feed.error.value && rows.value.length > 0 ? errorText.value : undefined,
    );

    const olderCopy = useErrorCopy(olderError, t);
    const olderErrorText = computed(() =>
      olderError.value
        ? `${olderCopy.value.title} — ${olderCopy.value.description}`
        : undefined,
    );

    // ── the header filter slot: kind group + actor ──────────────────────
    /** Commit a filter pair: drive the route query, reset the feed from the
     *  top (older pages dropped, the cursor back at the newest) and re-issue
     *  the newest read with the new members. */
    function applyFilters(nextGroup: ActivityGroupId, nextActor: string): void {
      const trimmed = nextActor.trim();
      draftGroup.value = nextGroup;
      draftActor.value = trimmed;
      if (nextGroup === group.value && trimmed === actor.value) return;
      group.value = nextGroup;
      actor.value = trimmed;
      const query = { ...route.query };
      if (nextGroup === GROUP_ALL) delete query["group"];
      else query["group"] = nextGroup;
      if (trimmed) query["actor"] = trimmed;
      else delete query["actor"];
      void router.replace({ query });
      reloadFromTop();
    }

    function applyDraft(): void {
      applyFilters(normalizeGroup(draftGroup.value), draftActor.value);
    }

    function clearFilters(): void {
      applyFilters(GROUP_ALL, "");
    }

    // Back/forward (and a pasted ?group=/?actor= link) moves the filter; the
    // controls follow the URL rather than owning it.
    watch(
      () => [route.query["group"], route.query["actor"]],
      ([rawGroup, rawActor]) => {
        const nextGroup = normalizeGroup(rawGroup);
        const nextActor = normalizeActor(rawActor);
        if (nextGroup === group.value && nextActor === actor.value) return;
        group.value = nextGroup;
        actor.value = nextActor;
        draftGroup.value = nextGroup;
        draftActor.value = nextActor;
        reloadFromTop();
      },
    );

    const groupOptions = computed(() =>
      KIND_GROUPS.map((group) => ({ value: group.id, label: t(group.labelKey) })),
    );

    // The page's canonical header filter slot: ONE HkFilterBar (popover)
    // carrying the kind-group select and the actor input; the pair is
    // applied together (Apply / Enter) and reset by Clear.
    bar.setActions(
      () => [
        <HkFilterBar
          key="activity-filter"
          mode="popover"
          activeCount={activeFilterCount.value}
          label={t("activity.filter.trigger")}
          onApply={applyDraft}
          onReset={clearFilters}
        >
          <HkSelect
            modelValue={draftGroup.value}
            label={t("activity.filter.group")}
            options={groupOptions.value}
            onUpdate:modelValue={(value: string) => {
              draftGroup.value = normalizeGroup(value);
            }}
          />
          <HkInput
            modelValue={draftActor.value}
            label={t("activity.filter.actor")}
            placeholder={t("activity.filter.actor.placeholder")}
            size="sm"
            spellcheck={false}
            onUpdate:modelValue={(value: string) => {
              draftActor.value = value;
            }}
            submitOnEnter={applyDraft}
          />
        </HkFilterBar>,
      ],
      PageActionSlot.Filter,
    );

    // Filtered-to-empty has its own copy (and a Clear filters action inside
    // the scaffold's empty state), distinct from a truly empty log.
    const emptyTitle = computed(() =>
      t(filtered.value ? "activity.empty.filtered.title" : "activity.empty.title"),
    );
    const emptyDescription = computed(() =>
      t(
        filtered.value
          ? "activity.empty.filtered.description"
          : "activity.empty.description",
      ),
    );
    const emptyActionSlots = computed(() =>
      filtered.value
        ? {
            "empty-action": () => (
              <HkButton variant="secondary" size="sm" onClick={clearFilters}>
                {t("activity.empty.filtered.clear")}
              </HkButton>
            ),
          }
        : {},
    );

    const columns = computed<HTableColumn[]>(() => [
      { key: "entry", title: t("activity.title") },
    ]);

    // The single-column sentence cell, forwarded to HTable by name. Bound to
    // an identifier: JSX children given as an inline object literal are not
    // normalized to slots the way a bound one is.
    const tableSlots = {
      "cell-entry": ({ row }: { row: Record<string, unknown> }) => {
        const to = String(row["to"] ?? "");
        const actor = String(row["actor"] ?? "");
        const subject = String(row["subject"] ?? "");
        return (
          <span class="noa-activity-row">
            <span class="noa-activity-time noa-muted">{String(row["timeLabel"])}</span>
            <span class="noa-activity-kind">{String(row["kindLabel"])}</span>
            <span class="noa-activity-actor">{actor || t("common.none")}</span>
            {to ? (
              <RouterLink class="noa-link noa-activity-subject" to={to} title={subject}>
                {subject}
              </RouterLink>
            ) : (
              <span class="noa-activity-subject" title={subject}>
                {subject}
              </span>
            )}
          </span>
        );
      },
    };

    return () =>
      hardError.value ? (
        // Nothing ever loaded: the standard error state (title + Retry),
        // under the page's own header so the lane stays named.
        <div class="noa-page">
          <HkPageHeader title={t("activity.title")} />
          <PageState error={feed.error.value} onRetry={() => void feed.reload()} />
        </div>
      ) : (
      <HkAdminTablePage
        title={t("activity.title")}
        loading={feed.loading.value}
        staleError={staleError.value}
        rows={rows.value}
        columns={columns.value}
        rowKey="id"
        emptyTitle={emptyTitle.value}
        emptyDescription={emptyDescription.value}
        v-slots={{
          ...emptyActionSlots.value,
          // The scaffold's default table plus the pager beneath it: the
          // `body` slot replaces the table card wholesale, so the table is
          // rendered here exactly as the scaffold would, then the bottom
          // indicator (or the inline Retry) follows it.
          body: () => (
            <>
              <HkCard padded={false}>
                <HTable columns={columns.value} rows={rows.value} rowKey="id">
                  {tableSlots}
                </HTable>
              </HkCard>
              {olderErrorText.value ? (
                <div class="noa-activity-older" role="alert">
                  <HkAlert message={olderErrorText.value} />
                  <HkButton variant="ghost" size="sm" onClick={() => void loadOlder()}>
                    {t("common.retry")}
                  </HkButton>
                  <HkButton variant="ghost" size="sm" onClick={reloadFromTop}>
                    {t("activity.reload")}
                  </HkButton>
                </div>
              ) : next.value === null ? (
                // Nothing older is stored: the indicator's end sentence,
                // carrying how many rows that is.
                <HkLoadMore state="end" shown={rows.value.length} />
              ) : (
                <HkLoadMore state={olderLoading.value ? "loading" : "idle"} onLoadMore={loadOlder} />
              )}
            </>
          ),
        }}
      />
      );
  },
});
