import { computed, defineComponent, ref } from "vue";
import { RouterLink, useRouter } from "vue-router";

import {
  HkAlert,
  HkCard,
  HkPageHeader,
  HkStatCard,
  HkTable,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { GatewayError, type MergeRequestRecord } from "@/api/types";
import { useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { PageState } from "@/components/PageState";
import { useRelativeTime, useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

/**
 * The console's landing view: what this server holds and what needs a
 * human. Four counters (projects, open merge requests, users, snapshots),
 * the review queue's head, the newest projects, and the server's own card.
 *
 * Every section polls on the family cadence (`useAsyncData` →
 * `useAutoRefresh`); there is no refresh button, and a section that falls
 * behind paints the status bar's freshness lane.
 */
export default defineComponent({
  name: "DashboardView",
  setup() {
    const { t } = useT();
    const relativeTime = useRelativeTime();
    const session = useSessionStore();
    const router = useRouter();

    const projects = useAsyncData(() => gateway.listProjects(), {
      poll: true,
      label: () => t("noa::nav.projects"),
    });
    const mergeRequests = useAsyncData(() => gateway.listMergeRequests(), {
      poll: true,
      label: () => t("mr.title"),
    });
    // `/users` is admin-only: for every other role it answers 403, which is
    // an expected shape of this page, not a failure of it. The counter hides
    // and nothing else changes.
    const usersForbidden = ref(false);
    const users = useAsyncData(
      async () => {
        try {
          return await gateway.listUsers();
        } catch (error) {
          if (error instanceof GatewayError && error.kind === "forbidden") usersForbidden.value = true;
          throw error;
        }
      },
      {
        poll: true,
        label: () => t("noa::nav.users"),
        // A 403 is a verdict about the role, not a transient failure: stop
        // asking, keep the light green, hide the counter.
        pause: usersForbidden,
      },
    );
    const usersVisible = computed(() => !usersForbidden.value);
    const snapshots = useAsyncData(() => gateway.listSnapshots(), { poll: true });

    const openMergeRequests = computed(() =>
      (mergeRequests.data.value ?? []).filter((pr) => pr.state === "open"),
    );

    const reviewRows = computed(() =>
      [...openMergeRequests.value]
        .sort((a, b) => b.created_at - a.created_at)
        .slice(0, 6)
        .map((pr) => ({
          number: pr.number,
          title: pr.title,
          author: pr.author,
          repo: pr.repo,
          created: relativeTime(pr.created_at * 1000),
        })),
    );

    const projectRows = computed(() =>
      [...(projects.data.value ?? [])]
        .sort((a, b) => b.created_us - a.created_us)
        .slice(0, 6)
        .map((project) => ({
          name: project.name,
          description: project.description ?? "",
          branch: project.default_branch,
        })),
    );

    const reviewColumns = computed(() => [
      { key: "number", title: t("mr.col.number"), width: "5.5rem" },
      { key: "title", title: t("mr.col.title"), singleLine: true, minWidth: "16rem" },
      { key: "author", title: t("mr.col.author"), width: "8rem", singleLine: true },
      { key: "created", title: t("mr.col.created"), width: "8rem" },
    ]);

    const projectColumns = computed(() => [
      { key: "name", title: t("projects.col.name"), singleLine: true, minWidth: "10rem" },
      { key: "branch", title: t("projects.col.defaultBranch"), width: "10rem" },
    ]);

    function mrLink(record: MergeRequestRecord): string {
      return record.repo ? `/projects/${record.repo}/merge-requests/${record.number}` : `/merge-requests/${record.number}`;
    }

    const connectionLabel = computed(() =>
      session.state === "connected" ? t("header.connected") : t("header.disconnected"),
    );

    const loading = computed(
      () =>
        projects.loading.value ||
        mergeRequests.loading.value ||
        (usersVisible.value && users.loading.value),
    );
    // Per lane: an error is HARD only when that lane never loaded; a failed
    // poll over data already on screen is reported by the stale line below
    // and never replaces the body.
    const firstLoadError = computed(() =>
      (projects.error.value && !projects.data.value ? projects.error.value : null) ??
      (mergeRequests.error.value && !mergeRequests.data.value ? mergeRequests.error.value : null) ??
      (usersVisible.value && users.error.value && !users.data.value ? users.error.value : null),
    );
    const staleError = computed(() => {
      if (firstLoadError.value) return null;
      return projects.error.value ?? mergeRequests.error.value ?? (usersVisible.value ? users.error.value : null);
    });
    const errorCopy = useErrorCopy(firstLoadError, t);
    const staleCopy = useErrorCopy(staleError, t);
    const staleText = computed(() =>
      staleError.value ? staleCopy.value.title + " — " + staleCopy.value.description : "",
    );

    function reloadAll() {
      void projects.reload();
      void mergeRequests.reload();
      void users.reload();
      void snapshots.reload();
    }

    return () => (
      <div class="noa-page">
        <HkPageHeader
          title={t("dashboard.title")}
          subtitle={t("dashboard.subtitle")}
        />

        <PageState
          loading={loading.value && !projects.data.value}
          error={firstLoadError.value}
          onRetry={reloadAll}
        >
          {{
            default: () => (
              <>
                {staleText.value ? <HkAlert variant="warning" message={staleText.value} /> : null}
                <section class="noa-grid-cards">
                  <HkStatCard
                    label={t("dashboard.kpi.projects")}
                    value={projects.data.value?.length ?? 0}
                    tone="primary"
                    variant="chip"
                    clickable
                    onClick={() => { void router.push("/projects"); }}
                  />
                  <HkStatCard
                    label={t("dashboard.kpi.openMergeRequests")}
                    value={openMergeRequests.value.length}
                    tone={openMergeRequests.value.length > 0 ? "warning" : "muted"}
                    variant="chip"
                    clickable
                    onClick={() => { void router.push("/merge-requests"); }}
                  />
                  {usersVisible.value ? (
                    <HkStatCard
                      label={t("dashboard.kpi.users")}
                      value={users.data.value?.length ?? 0}
                      variant="chip"
                      clickable
                      onClick={() => { void router.push("/users"); }}
                    />
                  ) : null}
                  <HkStatCard
                    label={t("dashboard.kpi.snapshots")}
                    value={snapshots.data.value?.length ?? 0}
                    variant="chip"
                  />
                </section>

                <div class="noa-split">
                  <div class="noa-stack">
                    <HkCard
                      title={t("dashboard.section.openMergeRequests")}
                      scrollable={false}
                    >
                      {reviewRows.value.length === 0 ? (
                        <p class="noa-muted">{t("dashboard.empty.mergeRequests")}</p>
                      ) : (
                        <HkTable
                          columns={reviewColumns.value}
                          rows={reviewRows.value}
                          rowKey="number"
                          hover
                          v-slots={{
                            "cell-number": ({ row }: { row: Record<string, unknown> }) => (
                              <RouterLink
                                class="noa-link"
                                to={mrLink({
                                  number: Number(row["number"]),
                                  repo: String(row["repo"] ?? ""),
                                } as MergeRequestRecord)}
                              >
                                {`#${String(row["number"])}`}
                              </RouterLink>
                            ),
                            "cell-title": ({ row }: { row: Record<string, unknown> }) => (
                              <RouterLink
                                class="noa-link"
                                to={mrLink({
                                  number: Number(row["number"]),
                                  repo: String(row["repo"] ?? ""),
                                } as MergeRequestRecord)}
                              >
                                {String(row["title"] ?? "")}
                              </RouterLink>
                            ),
                          }}
                        />
                      )}
                    </HkCard>

                    <HkCard title={t("dashboard.section.projects")}>
                      {projectRows.value.length === 0 ? (
                        <p class="noa-muted">{t("dashboard.empty.projects")}</p>
                      ) : (
                        <HkTable
                          columns={projectColumns.value}
                          rows={projectRows.value}
                          rowKey="name"
                          hover
                          v-slots={{
                            "cell-name": ({ row }: { row: Record<string, unknown> }) => (
                              <RouterLink
                                class="noa-link"
                                to={`/projects/${String(row["name"])}`}
                              >
                                {String(row["name"])}
                              </RouterLink>
                            ),
                          }}
                        />
                      )}
                    </HkCard>
                  </div>

                  <HkCard title={t("dashboard.section.server")}>
                    <div class="noa-facts">
                      <div class="noa-fact">
                        <span class="noa-fact-label">{t("footer.engine")}</span>
                        <span class="noa-mono noa-truncate" title={session.serverUrl}>
                          {session.serverUrl}
                        </span>
                      </div>
                      <div class="noa-fact">
                        <span class="noa-fact-label">{t("common.status")}</span>
                        <span>{connectionLabel.value}</span>
                      </div>
                      <div class="noa-fact">
                        <span class="noa-fact-label">{t("dashboard.server.repos")}</span>
                        <span>{projects.data.value?.length ?? 0}</span>
                      </div>
                      <div class="noa-fact">
                        <span class="noa-fact-label">{t("dashboard.kpi.snapshots")}</span>
                        <span>{snapshots.data.value?.length ?? 0}</span>
                      </div>
                    </div>
                  </HkCard>
                </div>
              </>
            ),
          }}
        </PageState>
      </div>
    );
  },
});
