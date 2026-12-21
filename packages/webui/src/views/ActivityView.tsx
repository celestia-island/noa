import { computed, defineComponent } from "vue";
import { RouterLink } from "vue-router";

import {
  HkAdminTablePage,
  type HTableColumn,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { useRelativeTime, useT } from "@/i18n";

import "./activity.scss";

/** How many projects the feed fans out over, and how many newest entries it
 *  keeps. The console's activity endpoint does not exist: the feed is derived
 *  from the data the server already exposes, so it is bounded on purpose —
 *  a "recent activity" roster, not an audit log. */
const AGGREGATE_PROJECT_LIMIT = 10;
const FEED_LIMIT = 60;

/** One derived feed entry, before it becomes a table row. */
interface ActivityEntry {
  id: string;
  /** Milliseconds since the epoch — the feed's sort key. */
  time: number;
  /** i18n key of the entry's kind label. */
  kindKey: string;
  actor: string;
  subject: string;
  /** Deep link to the entry's home, when one exists. */
  to?: string;
}

/**
 * The console's one activity feed: merge requests (created), snapshots
 * (timestamp) and pipeline runs (started) merged into a single time-ordered
 * roster.
 *
 * The feed is a SINGLE-COLUMN table: every row is one composed line — time ·
 * kind · actor · subject — because an activity entry is a sentence, not a
 * record with orthogonal fields. It polls on the family cadence, and the
 * relative times therefore stay current as each poll recomputes them.
 */
export default defineComponent({
  name: "ActivityView",
  setup() {
    const { t } = useT();
    const relativeTime = useRelativeTime();

    async function loadActivity(): Promise<ActivityEntry[]> {
      const projects = await gateway.listProjects();
      const names = projects
        .slice(0, AGGREGATE_PROJECT_LIMIT)
        .map((project) => project.name);
      const [mergeRequests, snapshots, runResults] = await Promise.all([
        gateway.listMergeRequests(),
        gateway.listSnapshots(),
        Promise.allSettled(names.map((name) => gateway.listRuns(name))),
      ]);

      const entries: ActivityEntry[] = [];

      for (const record of mergeRequests) {
        entries.push({
          id: `mr:${record.repo}:${record.number}`,
          time: record.created_at * 1000,
          kindKey: "mr.title",
          actor: record.author,
          subject: record.title,
          to: record.repo
            ? `/projects/${encodeURIComponent(record.repo)}/merge-requests/${record.number}`
            : `/merge-requests/${record.number}`,
        });
      }

      for (const snapshot of snapshots) {
        entries.push({
          id: `snapshot:${snapshot.id}`,
          // Snapshot timestamps are microseconds (crate::now_micros).
          time: snapshot.timestamp / 1000,
          kindKey: "common.snapshot",
          actor: snapshot.author,
          subject: snapshot.message || snapshot.id.slice(0, 10),
        });
      }

      for (const result of runResults) {
        if (result.status !== "fulfilled") continue;
        for (const run of result.value) {
          entries.push({
            id: `run:${run.repo}:${run.number}`,
            time: run.started_us / 1000,
            kindKey: "nav.runs",
            actor: run.actor,
            subject: run.kind,
          });
        }
      }

      return entries.sort((a, b) => b.time - a.time).slice(0, FEED_LIMIT);
    }

    const feed = useAsyncData(() => loadActivity(), {
      poll: true,
      label: () => t("activity.title"),
    });

    const errorCopy = useErrorCopy(feed.error, t);
    const errorText = computed(() =>
      feed.error.value
        ? `${errorCopy.value.title} — ${errorCopy.value.description}`
        : undefined,
    );
    // Hard failure = nothing ever loaded (the scaffold's error state replaces
    // the body); a failed poll over rows already on screen is a banner, so a
    // refresh miss never wipes data the user was reading.
    const hardError = computed(() =>
      feed.error.value && rows.value.length === 0 ? errorText.value : undefined,
    );
    const staleError = computed(() =>
      feed.error.value && rows.value.length > 0 ? errorText.value : undefined,
    );

    const rows = computed(() =>
      (feed.data.value ?? []).map((entry) => ({
        id: entry.id,
        timeLabel: relativeTime(entry.time),
        kindLabel: t(entry.kindKey),
        actor: entry.actor,
        subject: entry.subject,
        to: entry.to ?? "",
      })),
    );

    const columns = computed<HTableColumn[]>(() => [
      { key: "entry", title: t("activity.title") },
    ]);

    return () => (
      <HkAdminTablePage
        title={t("activity.title")}
        loading={feed.loading.value}
        error={hardError.value}
        staleError={staleError.value}
        rows={rows.value}
        columns={columns.value}
        rowKey="id"
        emptyTitle={t("activity.empty.title")}
        emptyDescription={t("activity.empty.description")}
        v-slots={{
          "cell-entry": ({ row }: { row: Record<string, unknown> }) => {
            const to = String(row["to"] ?? "");
            const actor = String(row["actor"] ?? "");
            return (
              <span class="noa-activity-row">
                <span class="noa-activity-time noa-muted">
                  {String(row["timeLabel"])}
                </span>
                <span class="noa-activity-kind">{String(row["kindLabel"])}</span>
                <span class="noa-activity-actor">
                  {actor || t("common.none")}
                </span>
                {to ? (
                  <RouterLink
                    class="noa-link noa-activity-subject"
                    to={to}
                    title={String(row["subject"])}
                  >
                    {String(row["subject"])}
                  </RouterLink>
                ) : (
                  <span
                    class="noa-activity-subject"
                    title={String(row["subject"])}
                  >
                    {String(row["subject"])}
                  </span>
                )}
              </span>
            );
          },
        }}
      />
    );
  },
});
