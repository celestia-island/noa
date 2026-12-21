import { computed, defineComponent, ref, watch } from "vue";
import { RouterLink, useRoute, useRouter } from "vue-router";

import {
  HkAdaptiveDialog,
  HkCard,
  HkEmptyState,
  HkIconButton,
  HkInput,
  HkPageHeader,
  HkTable,
  PageActionSlot,
  useActionBar,
  useChromeActionSize,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { GatewayError, type MergeRequestRecord, type ProjectRecord, type RunRecord, type UserRecord } from "@/api/types";
import { PageState } from "@/components/PageState";
import { useAsyncData } from "@/composables/useAsyncData";
import { useT } from "@/i18n";

import "./search.scss";

/** Runs have no server-wide list endpoint, so the search fans out over the
 *  first twenty projects exactly like the pipelines page does. */
const AGGREGATE_PROJECT_LIMIT = 20;

interface SearchDataset {
  projects: ProjectRecord[];
  mergeRequests: MergeRequestRecord[];
  runs: RunRecord[];
  /** Empty unless this role may read the account list (the endpoint is
   *  administrator-only). */
  users: UserRecord[];
}

const USER_ROLE_KEYS: Record<string, string> = {
  admin: "users.role.admin",
  operator: "users.role.operator",
  reader: "users.role.reader",
};

/**
 * Server-wide search over the data this console can actually read: projects,
 * merge requests, pipeline runs, and the account list when the signed-in role
 * may read it.
 *
 * The query is the page's state and it lives in the URL (`?q=`), so a result
 * page is linkable and the browser's back button walks previous searches. The
 * page therefore has NO permanent search field in its body: the affordance is
 * the header's search icon button (a custom action slot), which opens the
 * page's own dialog — submit writes `?q=` and closes.
 *
 * Results are grouped by kind (`search.group.*`), each group a small table.
 * Matching is a case-insensitive substring test over the fields a human would
 * type.
 */
export default defineComponent({
  name: "SearchView",
  setup() {
    const route = useRoute();
    const router = useRouter();
    const { t } = useT();

    // ── query (the URL is the state) ─────────────────────────────────
    const query = computed(() => {
      const raw = route.query["q"];
      const value = Array.isArray(raw) ? raw[0] : raw;
      return typeof value === "string" ? value.trim() : "";
    });

    // ── dataset ──────────────────────────────────────────────────────
    // Read once per query (not polled): a search should answer the question
    // that was asked, and re-asking reloads. Nothing is fetched until a
    // query exists, so opening `/search` stays cheap.
    const dataset = useAsyncData<SearchDataset>(async () => {
      const projects = await gateway.listProjects();
      const names = projects
        .slice(0, AGGREGATE_PROJECT_LIMIT)
        .map((project) => project.name);
      const [mergeRequests, runs, users] = await Promise.all([
        gateway.listMergeRequests(),
        Promise.allSettled(names.map((name) => gateway.listRuns(name))).then(
          (results) =>
            results.flatMap((result) =>
              result.status === "fulfilled" ? result.value : [],
            ),
        ),
        gateway.listUsers().catch((caught: unknown) => {
          // `/api/v1/users` answers 403 to every non-administrator role: the
          // Users group is simply absent for those roles, and their search
          // still works over everything else.
          if (caught instanceof GatewayError && caught.kind === "forbidden") {
            return [] as UserRecord[];
          }
          throw caught;
        }),
      ]);
      return { projects, mergeRequests, runs, users };
    }, {
      immediate: false,
      poll: false,
      label: () => t("search.title"),
    });

    watch(
      query,
      (value) => {
        if (value) void dataset.reload();
      },
      { immediate: true },
    );

    // ── matching ─────────────────────────────────────────────────────
    const needle = computed(() => query.value.toLowerCase());

    function matches(...values: Array<string | number | null | undefined>): boolean {
      const target = needle.value;
      if (!target) return false;
      return values.some((value) =>
        String(value ?? "").toLowerCase().includes(target),
      );
    }

    const projectMatches = computed(() =>
      (dataset.data.value?.projects ?? []).filter((project) =>
        matches(project.name, project.description ?? ""),
      ),
    );

    const mergeRequestMatches = computed(() =>
      (dataset.data.value?.mergeRequests ?? []).filter((record) =>
        matches(record.title, record.repo, record.author, `#${record.number}`),
      ),
    );

    const runMatches = computed(() =>
      (dataset.data.value?.runs ?? []).filter((run) =>
        matches(run.repo, run.kind, run.actor, `#${run.number}`, run.head_sha.slice(0, 10)),
      ),
    );

    const userMatches = computed(() =>
      (dataset.data.value?.users ?? []).filter((user) =>
        matches(user.name, user.role),
      ),
    );

    // Table rows carry their own composite key: a merge request is unique per
    // (repo, number) on this server, and so is a run — neither field alone is.
    const mergeRequestRows = computed(() =>
      mergeRequestMatches.value.map((record) => ({
        key: `${record.repo}:${record.number}`,
        number: record.number,
        title: record.title,
        repo: record.repo,
      })),
    );

    const runRows = computed(() =>
      runMatches.value.map((run) => ({
        key: `${run.repo}:${run.number}`,
        number: run.number,
        repo: run.repo,
        kind: run.kind,
        actor: run.actor,
      })),
    );

    const hasResults = computed(
      () =>
        projectMatches.value.length +
          mergeRequestMatches.value.length +
          runMatches.value.length +
          userMatches.value.length >
        0,
    );

    function roleLabel(role: string): string {
      const key = USER_ROLE_KEYS[role];
      return key ? t(key) : role;
    }

    // ── header search affordance ─────────────────────────────────────
    // The ONE search affordance is the header icon button (the page body
    // never holds a permanent field); the dialog it opens is this page's own.
    const dialogOpen = ref(false);
    const draft = ref("");

    function openSearch() {
      draft.value = query.value;
      dialogOpen.value = true;
    }

    function submitSearch() {
      const value = draft.value.trim();
      dialogOpen.value = false;
      const next = { ...route.query };
      if (value) next["q"] = value;
      else delete next["q"];
      void router.replace({ query: next });
      // Re-submitting the same term is a no-op navigation: reload explicitly
      // so a search never feels stale.
      if (value && value === query.value) void dataset.reload();
    }

    // The canonical Search slot (SLOT_RANK seats it after the filter, before
    // the window slot); the trigger rides the chrome size ladder so it stands
    // flush with every other icon button in the cluster.
    const { setActions } = useActionBar();
    const chromeSize = useChromeActionSize();
    setActions(
      () => [
        <HkIconButton
          key="search"
          icon="Search"
          size={chromeSize.value}
          aria-label={t("common.search")}
          onClick={openSearch}
        />,
      ],
      PageActionSlot.Search,
    );

    function renderGroups() {
      return (
        <div class="noa-search-groups">
          {projectMatches.value.length > 0 ? (
            <HkCard title={t("search.group.projects")}>
              <HkTable
                columns={[
                  { key: "name", title: t("projects.col.name"), singleLine: true },
                  { key: "description", title: t("projects.col.description"), singleLine: true },
                ]}
                rows={projectMatches.value}
                rowKey="name"
                hover
                v-slots={{
                  "cell-name": ({ row }: { row: Record<string, unknown> }) => (
                    <RouterLink
                      class="noa-link noa-mono"
                      to={`/projects/${encodeURIComponent(String(row["name"]))}`}
                    >
                      {String(row["name"])}
                    </RouterLink>
                  ),
                }}
              />
            </HkCard>
          ) : null}

          {mergeRequestMatches.value.length > 0 ? (
            <HkCard title={t("search.group.mergeRequests")}>
              <HkTable
                columns={[
                  { key: "number", title: t("mr.col.number"), width: "5.5rem" },
                  { key: "title", title: t("mr.col.title"), singleLine: true },
                  { key: "repo", title: t("common.repository"), width: "12rem" },
                ]}
                rows={mergeRequestRows.value}
                rowKey="key"
                hover
                v-slots={{
                  "cell-number": ({ row }: { row: Record<string, unknown> }) => {
                    const repo = String(row["repo"] ?? "");
                    const number = String(row["number"]);
                    return (
                      <RouterLink
                        class="noa-link"
                        to={
                          repo
                            ? `/projects/${encodeURIComponent(repo)}/merge-requests/${number}`
                            : `/merge-requests/${number}`
                        }
                      >
                        {`#${number}`}
                      </RouterLink>
                    );
                  },
                  "cell-title": ({ row }: { row: Record<string, unknown> }) => {
                    const repo = String(row["repo"] ?? "");
                    const number = String(row["number"]);
                    return (
                      <RouterLink
                        class="noa-link"
                        to={
                          repo
                            ? `/projects/${encodeURIComponent(repo)}/merge-requests/${number}`
                            : `/merge-requests/${number}`
                        }
                      >
                        {String(row["title"])}
                      </RouterLink>
                    );
                  },
                  "cell-repo": ({ row }: { row: Record<string, unknown> }) => {
                    const repo = String(row["repo"] ?? "");
                    return repo ? (
                      <RouterLink
                        class="noa-link noa-mono"
                        to={`/projects/${encodeURIComponent(repo)}`}
                      >
                        {repo}
                      </RouterLink>
                    ) : (
                      <span class="noa-muted">{t("common.none")}</span>
                    );
                  },
                }}
              />
            </HkCard>
          ) : null}

          {runMatches.value.length > 0 ? (
            <HkCard title={t("search.group.runs")}>
              <HkTable
                columns={[
                  { key: "number", title: t("runs.col.number"), width: "5.5rem" },
                  { key: "repo", title: t("runs.col.repo"), width: "12rem" },
                  { key: "kind", title: t("runs.col.kind"), width: "10rem" },
                  { key: "actor", title: t("runs.col.actor"), width: "10rem" },
                ]}
                rows={runRows.value}
                rowKey="key"
                hover
                v-slots={{
                  "cell-number": ({ row }: { row: Record<string, unknown> }) => (
                    <span class="noa-mono">{`#${String(row["number"])}`}</span>
                  ),
                  "cell-repo": ({ row }: { row: Record<string, unknown> }) => (
                    <RouterLink
                      class="noa-link noa-mono"
                      to={`/projects/${encodeURIComponent(String(row["repo"]))}`}
                    >
                      {String(row["repo"])}
                    </RouterLink>
                  ),
                }}
              />
            </HkCard>
          ) : null}

          {userMatches.value.length > 0 ? (
            <HkCard title={t("search.group.users")}>
              <HkTable
                columns={[
                  { key: "name", title: t("users.col.name"), width: "16rem" },
                  { key: "role", title: t("users.col.role"), width: "12rem" },
                ]}
                rows={userMatches.value}
                rowKey="name"
                hover
                v-slots={{
                  "cell-role": ({ row }: { row: Record<string, unknown> }) => (
                    <span>{roleLabel(String(row["role"]))}</span>
                  ),
                }}
              />
            </HkCard>
          ) : null}
        </div>
      );
    }

    const searchDialog = () => (
      <HkAdaptiveDialog
        modelValue={dialogOpen.value}
        onUpdate:modelValue={(open: boolean) => {
          dialogOpen.value = open;
        }}
        title={t("search.title")}
        width="sm"
        footerActions={[
          {
            label: t("common.search"),
            variant: "primary",
            onClick: submitSearch,
          },
          {
            label: t("common.cancel"),
            variant: "secondary",
            onClick: () => {
              dialogOpen.value = false;
            },
          },
        ]}
      >
        {{
          default: () => (
            // Autofocus is the shell's own contract, not a Vue prop:
            // HkAdaptiveDialog's HkModal focuses the first [autofocus] element
            // in its body, which is exactly the query field the user came for.
            <HkInput
              modelValue={draft.value}
              onUpdate:modelValue={(value: string) => {
                draft.value = value;
              }}
              label={t("common.search")}
              placeholder={t("search.placeholder")}
              submitOnEnter={submitSearch}
              autocomplete="off"
              {...{ autofocus: true }}
            />
          ),
        }}
      </HkAdaptiveDialog>
    );

    return () => (
      <div class="noa-page">
        <HkPageHeader title={t("search.title")} />

        {!query.value ? (
          <HkEmptyState
            fit="fill"
            boxed
            title={t("search.empty.title")}
            description={t("search.empty.description")}
          />
        ) : (
          <PageState
            loading={dataset.loading.value && !dataset.data.value}
            error={dataset.error.value}
            onRetry={() => void dataset.reload()}
          >
            {{
              default: () =>
                hasResults.value ? (
                  renderGroups()
                ) : (
                  <HkEmptyState
                    fit="fill"
                    boxed
                    title={t("search.noResults", { query: query.value })}
                  />
                ),
            }}
          </PageState>
        )}

        {searchDialog()}
      </div>
    );
  },
});
