// The issue tracker's list page (/issues, slice 4e): every issue this
// server holds, with a state filter carried in the route query (?state=) and
// the create dialog that opens in the shell's Create slot.
//
// Page-chrome grammar:
//   * the STATE filter is this page's filter trigger in the shell header's
//     filter slot (useActionBar().setActions, PageActionSlot.Filter); the
//     chosen state lives in the route query (?state=open|closed, absent or
//     "all" = no filter) so a filtered view is a shareable link and the
//     back/forward buttons move it,
//   * the CREATE action is the shell header's solid, labelled button
//     (usePageCreateAction); the dialog below is this page's own
//     (HkAdaptiveDialog), offering project / title / body; a success reloads
//     the list and opens the new issue's detail page,
//   * the list POLLS on the family cadence (useAsyncData -> useAutoRefresh);
//     a reader sees no create affordance (the server refuses the write).
//
// States: PageState owns loading / error / empty; the table never renders a
// hand-written spinner, and a truncated answer (the server's 500-row cap) is
// called out in a muted line under the table.

import { computed, defineComponent, ref, watch } from "vue";
import { RouterLink, useRoute, useRouter } from "vue-router";

import {
  HkAdaptiveDialog,
  HkAlert,
  HkButton,
  HkCard,
  HkInput,
  HkPageHeader,
  HkPopupSelect,
  HkStatusPill,
  HkTable,
  PageActionSlot,
  formatDateTime,
  useActionBar,
  usePageCreateAction,
  type PillState,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { GatewayError } from "@/api/types";
import type { IssueRecord, IssuesListResult } from "@/bindings";
import { PageState } from "@/components/PageState";
import { tableColumns } from "@/components/table";
import { toGatewayError, useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

import "./issues.scss";

/** The three states the filter offers; "all" means no server-side filter. */
type IssueFilter = "all" | "open" | "closed";

const FILTERS: IssueFilter[] = ["all", "open", "closed"];

const FILTER_LABEL_KEYS: Record<IssueFilter, string> = {
  all: "issues.filter.all",
  open: "issues.filter.open",
  closed: "issues.filter.closed",
};

function normalizeFilter(value: unknown): IssueFilter {
  const raw = Array.isArray(value) ? value[0] : value;
  if (typeof raw === "string" && (FILTERS as string[]).includes(raw)) return raw as IssueFilter;
  return "all";
}

function statePill(state: string): PillState {
  return state === "open" ? "warn" : "unknown";
}

interface IssueRow {
  number: number;
  title: string;
  project: string;
  state: string;
  author: string;
  updated: string;
}

export default defineComponent({
  name: "IssuesView",
  setup() {
    const route = useRoute();
    const router = useRouter();
    const { t } = useT();
    const bar = useActionBar();
    const session = useSessionStore();
    // A reader writes nothing: the create action and dialog are hidden.
    const readOnly = computed(() => session.identity?.role === "reader");

    // The route query owns the state filter (shareable links); this ref is
    // the local mirror the select and the loader both read.
    const stateFilter = ref<IssueFilter>(normalizeFilter(route.query["state"]));

    const list = useAsyncData<IssuesListResult>(
      () =>
        gateway.listIssues({
          state: stateFilter.value === "all" ? undefined : stateFilter.value,
        }),
      { poll: true, label: () => t("issues.title") },
    );

    function stateLabel(state: string): string {
      return state === "open" ? t("state.open") : t("state.closed");
    }

    const rows = computed<IssueRow[]>(() =>
      (list.data.value?.issues ?? [])
        .slice()
        .sort((a, b) => a.number - b.number)
        .map((issue) => ({
          number: issue.number,
          title: issue.title,
          project: issue.project,
          state: issue.state,
          author: issue.author,
          updated: formatDateTime(issue.updated_us / 1000),
        })),
    );

    const truncated = computed(() => list.data.value?.truncated === true);

    const columns = computed(() =>
      tableColumns([
        { key: "number", title: t("issues.col.number"), width: "6rem", copyable: false },
        { key: "title", title: t("issues.col.title"), singleLine: true, minWidth: "14rem" },
        { key: "project", title: t("issues.col.project"), width: "10rem", singleLine: true, minWidth: "6rem" },
        { key: "state", title: t("issues.col.state"), width: "8rem", copyable: false },
        { key: "author", title: t("issues.col.author"), width: "9rem", singleLine: true, minWidth: "6rem" },
        { key: "updated", title: t("issues.col.updated"), width: "12rem", singleLine: true, copyable: false },
      ]),
    );

    // ── the header filter slot: the state select ─────────────────────────
    function applyFilter(next: IssueFilter): void {
      if (next === stateFilter.value) return;
      stateFilter.value = next;
      const query = { ...route.query };
      if (next === "all") delete query["state"];
      else query["state"] = next;
      void router.replace({ query });
      void list.reload();
    }

    bar.setActions(
      () => [
        <HkPopupSelect
          key="issues-state-filter"
          modelValue={stateFilter.value}
          options={FILTERS.map((key) => ({ value: key, label: t(FILTER_LABEL_KEYS[key]) }))}
          placeholder={t("issues.filter.all")}
          size="sm"
          hideLabel
          label={t("issues.col.state")}
          onUpdate:modelValue={(value: string) => applyFilter(normalizeFilter(value))}
        />,
      ],
      PageActionSlot.Filter,
    );

    // Back/forward (and a pasted ?state= link) moves the filter; the select
    // follows the URL rather than owning it.
    watch(
      () => route.query["state"],
      (value) => {
        const next = normalizeFilter(value);
        if (next === stateFilter.value) return;
        stateFilter.value = next;
        void list.reload();
      },
    );

    // ── create flow (the dialog is this page's; the button is the shell
    //    header's create seat) ────────────────────────────────────────────
    const createOpen = ref(false);
    const createProject = ref("default");
    const createTitle = ref("");
    const createBody = ref("");
    const creating = ref(false);
    const createError = ref<GatewayError | null>(null);
    const createErrorCopy = useErrorCopy(createError, t);
    const createErrorText = computed(
      () => createErrorCopy.value.title + " — " + createErrorCopy.value.description,
    );
    const canSubmit = computed(
      () => createProject.value.trim().length > 0 && createTitle.value.trim().length > 0 && !creating.value,
    );

    function openCreate(): void {
      createError.value = null;
      createOpen.value = true;
    }

    function resetCreate(): void {
      createProject.value = "default";
      createTitle.value = "";
      createBody.value = "";
      createError.value = null;
    }

    async function submitCreate(): Promise<void> {
      if (!canSubmit.value) return;
      creating.value = true;
      createError.value = null;
      let created: IssueRecord | null = null;
      try {
        created = await gateway.createIssue({
          project: createProject.value.trim(),
          title: createTitle.value.trim(),
          body: createBody.value,
        });
      } catch (error) {
        createError.value = toGatewayError(error);
      } finally {
        creating.value = false;
      }
      if (!created) return;
      createOpen.value = false;
      resetCreate();
      void list.reload();
      await router.push("/issues/" + created.number);
    }

    usePageCreateAction({
      label: () => t("issues.new"),
      onCreate: openCreate,
      visible: () => !readOnly.value,
    });

    function renderCreateDialog() {
      return (
        <HkAdaptiveDialog
          modelValue={createOpen.value}
          onUpdate:modelValue={(open: boolean) => {
            createOpen.value = open;
          }}
          title={t("issues.new.title")}
          width="32rem"
        >
          {{
            default: () => (
              <form
                class="noa-issue-form"
                onSubmit={(event: Event) => {
                  event.preventDefault();
                  void submitCreate();
                }}
              >
                <HkInput
                  modelValue={createProject.value}
                  onUpdate:modelValue={(value: string) => {
                    createProject.value = value;
                  }}
                  label={t("issues.new.field.project")}
                  placeholder={t("issues.new.field.projectPlaceholder")}
                  required
                />
                <HkInput
                  modelValue={createTitle.value}
                  onUpdate:modelValue={(value: string) => {
                    createTitle.value = value;
                  }}
                  label={t("issues.new.field.title")}
                  required
                  submitOnEnter={() => void submitCreate()}
                />
                <HkInput
                  modelValue={createBody.value}
                  onUpdate:modelValue={(value: string) => {
                    createBody.value = value;
                  }}
                  label={t("issues.new.field.body")}
                  type="textarea"
                  rows={4}
                />
                {createError.value ? (
                  <HkAlert variant="error" message={createErrorText.value} />
                ) : null}
              </form>
            ),
            footer: () => (
              <div class="noa-issue-dialog-footer">
                <HkButton
                  variant="secondary"
                  size="sm"
                  disabled={creating.value}
                  onClick={() => {
                    createOpen.value = false;
                  }}
                >
                  {t("common.cancel")}
                </HkButton>
                <HkButton
                  variant="primary"
                  size="sm"
                  loading={creating.value}
                  disabled={!canSubmit.value}
                  onClick={() => void submitCreate()}
                >
                  {creating.value ? t("issues.new.creating") : t("issues.new.submit")}
                </HkButton>
              </div>
            ),
          }}
        </HkAdaptiveDialog>
      );
    }

    return () => (
      <div class="noa-page">
        <HkPageHeader title={t("issues.title")} subtitle={t("issues.subtitle")} />
        <PageState
          loading={list.loading.value && list.data.value === null}
          error={list.error.value}
          empty={list.data.value !== null && rows.value.length === 0}
          emptyTitle={t("issues.empty.title")}
          emptyDescription={t("issues.empty.description")}
          onRetry={() => void list.reload()}
        >
          {{
            default: () => (
              <HkCard>
                {truncated.value ? (
                  <p class="noa-muted">{t("issues.truncated", { count: rows.value.length })}</p>
                ) : null}
                <HkTable
                  columns={columns.value}
                  rows={rows.value}
                  rowKey="number"
                  v-slots={{
                    "cell-number": ({ row }: { row: Record<string, unknown> }) => (
                      <RouterLink
                        class="noa-link noa-mono"
                        to={"/issues/" + String(row["number"])}
                      >
                        {"#" + String(row["number"])}
                      </RouterLink>
                    ),
                    "cell-title": ({ row }: { row: Record<string, unknown> }) => (
                      <span class="noa-truncate" title={String(row["title"] ?? "")}>
                        {String(row["title"] ?? "")}
                      </span>
                    ),
                    "cell-project": ({ row }: { row: Record<string, unknown> }) => (
                      <span class="noa-truncate" title={String(row["project"] ?? "")}>
                        {String(row["project"] ?? "")}
                      </span>
                    ),
                    "cell-state": ({ row }: { row: Record<string, unknown> }) => {
                      const state = String(row["state"] ?? "");
                      return <HkStatusPill state={statePill(state)} label={stateLabel(state)} />;
                    },
                    "cell-author": ({ row }: { row: Record<string, unknown> }) => (
                      <span class="noa-truncate">{String(row["author"] ?? "")}</span>
                    ),
                    "cell-updated": ({ row }: { row: Record<string, unknown> }) => (
                      <span>{String(row["updated"] ?? "")}</span>
                    ),
                  }}
                />
              </HkCard>
            ),
          }}
        </PageState>
        {readOnly.value ? null : renderCreateDialog()}
      </div>
    );
  },
});
