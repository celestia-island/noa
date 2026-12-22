import { computed, defineComponent, ref, watch } from "vue";
import { RouterLink, useRoute, useRouter } from "vue-router";

import {
  HkAdaptiveDialog,
  HkCard,
  HkEmptyState,
  HkIconButton,
  HkInput,
  HkPageHeader,
  HkStatusPill,
  HkTable,
  PageActionSlot,
  useActionBar,
  useChromeActionSize,
  type PillState,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { SearchResult } from "@/bindings";
import { LabelBadge } from "@/components/LabelBadge";
import { PageState } from "@/components/PageState";
import { dueLabel } from "@/components/milestones";
import { useAsyncData } from "@/composables/useAsyncData";
import { useT } from "@/i18n";

import "./search.scss";

const USER_ROLE_KEYS: Record<string, string> = {
  admin: "users.role.admin",
  operator: "users.role.operator",
  reader: "users.role.reader",
};

/** One answer as the lane stores it: the server's result bound to the query
 *  it was asked for, so a new query never shows the previous answer under it
 *  (see `current` below). */
interface Answer {
  query: string;
  result: SearchResult;
}

/** The three states a merge request wears; the pill reads the wire spelling. */
function mergeRequestPill(state: string): PillState {
  if (state === "merged") return "ok";
  if (state === "open") return "warn";
  return "unknown";
}

function issuePill(state: string): PillState {
  return state === "open" ? "warn" : "unknown";
}

function milestonePill(state: string): PillState {
  return state === "open" ? "ok" : "unknown";
}

/**
 * Server-wide search over everything this console can read, in ONE call.
 *
 * The query is the page's state and it lives in the URL (`?q=`), so a result
 * page is linkable and the browser's back button walks previous searches. The
 * page therefore has NO permanent search field in its body: the affordance is
 * the header's search icon button (a custom action slot), which opens the
 * page's own dialog — submit writes `?q=` and closes.
 *
 * The dataset is exactly one `search.query` per query: the SERVER matches
 * over every corpus (projects, merge requests, issues, labels, milestones,
 * runs, and the account list for an admin) and caps each at fifty; this page
 * fans out over nothing and filters nothing. The groups render straight from
 * the answer, each a small table, and the Users group is absent for a role
 * the server reports as unable to search accounts (`users_searchable`).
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

    // ── the answer ───────────────────────────────────────────────────
    // Read once per query (not polled): a search answers the question that
    // was asked, and re-asking reloads. Nothing is fetched until a query
    // exists, so opening `/search` stays cheap.
    const answer = useAsyncData<Answer>(
      async () => ({ query: query.value, result: await gateway.search(query.value) }),
      {
        immediate: false,
        poll: false,
        label: () => t("search.title"),
      },
    );

    watch(
      query,
      (value) => {
        if (value) void answer.reload();
      },
      { immediate: true },
    );

    // The answer on screen belongs to the query it was asked for: while a
    // NEW query is in flight the previous one is not rendered under it (that
    // would read as "B matched A's rows"), so the page shows loading instead.
    const result = computed<SearchResult | null>(() =>
      answer.data.value?.query === query.value ? answer.data.value.result : null,
    );
    const loading = computed(() => answer.loading.value && result.value === null);

    function stateLabel(state: string): string {
      switch (state) {
        case "open":
          return t("state.open");
        case "merged":
          return t("state.merged");
        case "closed":
          return t("state.closed");
        default:
          return state;
      }
    }

    function roleLabel(role: string): string {
      const key = USER_ROLE_KEYS[role];
      return key ? t(key) : role;
    }

    // A merge request is unique per (repo, number) on this server, and so is
    // a run: neither field alone is a row key.
    const mergeRequestRows = computed(() =>
      (result.value?.merge_requests ?? []).map((record) => ({
        key: `${record.repo}:${record.number}`,
        number: record.number,
        title: record.title,
        repo: record.repo,
        state: record.state,
      })),
    );

    const issueRows = computed(() =>
      (result.value?.issues ?? []).map((issue) => ({
        key: issue.number,
        number: issue.number,
        title: issue.title,
        project: issue.project,
        state: issue.state,
      })),
    );

    const milestoneRows = computed(() =>
      (result.value?.milestones ?? []).map((milestone) => ({
        key: milestone.name,
        title: milestone.title,
        state: milestone.state,
        due: dueLabel(milestone.due_us),
      })),
    );

    const runRows = computed(() =>
      (result.value?.runs ?? []).map((run) => ({
        key: `${run.repo}:${run.number}`,
        number: run.number,
        repo: run.repo,
        kind: run.kind,
        actor: run.actor,
      })),
    );

    // The account group renders only when the server searched accounts for
    // this role: an empty array under `users_searchable: false` means "not
    // permitted", not "nothing matched", and must not read as the latter.
    const users = computed(() =>
      result.value?.users_searchable ? result.value.users : [],
    );

    const hasResults = computed(() => {
      const data = result.value;
      if (!data) return false;
      return (
        data.projects.length +
          mergeRequestRows.value.length +
          issueRows.value.length +
          data.labels.length +
          milestoneRows.value.length +
          runRows.value.length +
          users.value.length >
        0
      );
    });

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
      if (value && value === query.value) void answer.reload();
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

    function mergeRequestLink(row: Record<string, unknown>): string {
      const repo = String(row["repo"] ?? "");
      const number = String(row["number"]);
      return repo
        ? `/projects/${encodeURIComponent(repo)}/merge-requests/${number}`
        : `/merge-requests/${number}`;
    }

    function renderGroups() {
      const data = result.value;
      if (!data) return null;
      return (
        <div class="noa-search-groups">
          {data.projects.length > 0 ? (
            <HkCard title={t("search.group.projects")}>
              <HkTable
                columns={[
                  { key: "name", title: t("projects.col.name"), singleLine: true },
                  { key: "description", title: t("projects.col.description"), singleLine: true },
                ]}
                rows={data.projects}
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

          {mergeRequestRows.value.length > 0 ? (
            <HkCard title={t("search.group.mergeRequests")}>
              <HkTable
                columns={[
                  { key: "number", title: t("mr.col.number"), width: "5.5rem" },
                  { key: "title", title: t("mr.col.title"), singleLine: true },
                  { key: "state", title: t("mr.col.state"), width: "8rem" },
                  { key: "repo", title: t("common.repository"), width: "12rem" },
                ]}
                rows={mergeRequestRows.value}
                rowKey="key"
                hover
                v-slots={{
                  "cell-number": ({ row }: { row: Record<string, unknown> }) => (
                    <RouterLink class="noa-link" to={mergeRequestLink(row)}>
                      {`#${String(row["number"])}`}
                    </RouterLink>
                  ),
                  "cell-title": ({ row }: { row: Record<string, unknown> }) => (
                    <RouterLink class="noa-link" to={mergeRequestLink(row)}>
                      {String(row["title"])}
                    </RouterLink>
                  ),
                  "cell-state": ({ row }: { row: Record<string, unknown> }) => {
                    const state = String(row["state"] ?? "");
                    return <HkStatusPill state={mergeRequestPill(state)} label={stateLabel(state)} />;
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

          {issueRows.value.length > 0 ? (
            <HkCard title={t("search.group.issues")}>
              <HkTable
                columns={[
                  { key: "number", title: t("issues.col.number"), width: "5.5rem" },
                  { key: "title", title: t("issues.col.title"), singleLine: true },
                  { key: "state", title: t("issues.col.state"), width: "8rem" },
                  { key: "project", title: t("issues.col.project"), width: "12rem", singleLine: true },
                ]}
                rows={issueRows.value}
                rowKey="key"
                hover
                v-slots={{
                  "cell-number": ({ row }: { row: Record<string, unknown> }) => (
                    <RouterLink
                      class="noa-link noa-mono"
                      to={`/issues/${String(row["number"])}`}
                    >
                      {`#${String(row["number"])}`}
                    </RouterLink>
                  ),
                  "cell-title": ({ row }: { row: Record<string, unknown> }) => (
                    <RouterLink class="noa-link" to={`/issues/${String(row["number"])}`}>
                      {String(row["title"])}
                    </RouterLink>
                  ),
                  "cell-state": ({ row }: { row: Record<string, unknown> }) => {
                    const state = String(row["state"] ?? "");
                    return <HkStatusPill state={issuePill(state)} label={stateLabel(state)} />;
                  },
                  "cell-project": ({ row }: { row: Record<string, unknown> }) => (
                    <span class="noa-truncate" title={String(row["project"] ?? "")}>
                      {String(row["project"] ?? "")}
                    </span>
                  ),
                }}
              />
            </HkCard>
          ) : null}

          {data.labels.length > 0 ? (
            <HkCard title={t("search.group.labels")}>
              <HkTable
                columns={[
                  { key: "name", title: t("labels.col.name"), width: "12rem" },
                  { key: "description", title: t("labels.col.description"), singleLine: true },
                ]}
                rows={data.labels}
                rowKey="name"
                hover
                v-slots={{
                  "cell-name": ({ row }: { row: Record<string, unknown> }) => (
                    <LabelBadge
                      size="sm"
                      label={{
                        name: String(row["name"]),
                        color: String(row["color"] ?? ""),
                        description: typeof row["description"] === "string" ? row["description"] : undefined,
                      }}
                    />
                  ),
                }}
              />
            </HkCard>
          ) : null}

          {milestoneRows.value.length > 0 ? (
            <HkCard title={t("search.group.milestones")}>
              <HkTable
                columns={[
                  { key: "title", title: t("milestones.col.title"), singleLine: true },
                  { key: "state", title: t("milestones.col.state"), width: "8rem" },
                  { key: "due", title: t("milestones.col.due"), width: "12rem" },
                ]}
                rows={milestoneRows.value}
                rowKey="key"
                hover
                v-slots={{
                  "cell-state": ({ row }: { row: Record<string, unknown> }) => {
                    const state = String(row["state"] ?? "");
                    return <HkStatusPill state={milestonePill(state)} label={stateLabel(state)} />;
                  },
                  "cell-due": ({ row }: { row: Record<string, unknown> }) => {
                    const due = String(row["due"] ?? "");
                    return due ? <span>{due}</span> : <span class="noa-muted">{t("common.none")}</span>;
                  },
                }}
              />
            </HkCard>
          ) : null}

          {runRows.value.length > 0 ? (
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

          {users.value.length > 0 ? (
            <HkCard title={t("search.group.users")}>
              <HkTable
                columns={[
                  { key: "name", title: t("users.col.name"), width: "16rem" },
                  { key: "role", title: t("users.col.role"), width: "12rem" },
                ]}
                rows={users.value}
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
              // The server refuses a query longer than 200 characters; the
              // field stops at the same cap so the dialog cannot submit a
              // term that would only answer the error page.
              {...{ maxlength: "200", autofocus: true }}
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
            loading={loading.value}
            error={result.value === null ? answer.error.value : null}
            onRetry={() => void answer.reload()}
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
