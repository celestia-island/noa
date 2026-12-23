import { computed, defineComponent, ref, shallowRef, watch } from "vue";
import { RouterLink } from "vue-router";

import {
  HkAdminTablePage,
  HkAlert,
  HkButton,
  HkCard,
  HkLoadMore,
  HkPageHeader,
  HTable,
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
 */
export default defineComponent({
  name: "ActivityView",
  setup() {
    const { t } = useT();
    const translateOr = useTranslateOr();
    const relativeTime = useRelativeTime();

    // The newest page: one call with the server's default size.
    const feed = useAsyncData(() => gateway.activityEvents(), {
      poll: true,
      label: () => t("activity.title"),
    });

    // The older pages the reader asked for, in order. The next cursor is
    // the LAST appended page's -- never the newest page's, which would
    // restart the walk over rows already on screen.
    const olderPages = shallowRef<ActivityEventsResult[]>([]);
    const olderLoading = ref(false);
    const olderError = shallowRef<GatewayError | null>(null);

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
      olderLoading.value = true;
      olderError.value = null;
      try {
        // Only the cursor rides: the server's default page sizes both pages.
        const page = await gateway.activityEvents({ before });
        if (headNext.value !== anchor) return;
        olderAnchor.value = anchor;
        olderPages.value = [...olderPages.value, page];
      } catch (caught) {
        // A head that moved while the read was in flight makes this failure
        // about a page that no longer continues the screen: the rows already
        // on screen stay, and the stale failure is not shown.
        if (headNext.value !== anchor) return;
        olderError.value = toGatewayError(caught);
      } finally {
        olderLoading.value = false;
      }
    }

    /** Drop the appended pages and reload the newest page from the top. The
     *  way back from a cursor the server no longer knows (a pruned page) or
     *  from a walk that fell behind the poll. */
    function reloadFromTop(): void {
      olderAnchor.value = null;
      olderPages.value = [];
      olderError.value = null;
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
        emptyTitle={t("activity.empty.title")}
        emptyDescription={t("activity.empty.description")}
        v-slots={{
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
