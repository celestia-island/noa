// The merge-request list — server-wide (/merge-requests) or scoped to the
// :project route param (/projects/:project/merge-requests).
//
// Page-chrome grammar:
//   * the STATE filter is this page's subject switcher and lives in the
//     shell footer's centre slot (useActionBar().setFooterCenter) — it is
//     never a strip above the table it re-renders, and the chosen state is
//     carried in the route query (?state=open) so a filtered view is a
//     shareable link (read back on mount, so back/forward and a pasted URL
//     land on the same subset),
//   * the CREATE action is the shell header's solid, labelled button
//     (usePageCreateAction); the dialog below is this page's own
//     (HkAdaptiveDialog),
//   * the list POLLS on the family cadence (useAsyncData ->
//     useAutoRefresh). There is no refresh button anywhere in the console,
//     and a lane that falls behind paints the status band's freshness light.
//
// States: HkAdminTablePage owns loading / empty / error / count + the table,
// so this page never hand-writes a spinner or a raw exception. A failure
// that still has rows on screen is a banner (staleError), not a wipe.

import { computed, defineComponent, ref, watch } from "vue";
import { RouterLink, useRoute, useRouter } from "vue-router";

import {
  HkAdaptiveDialog,
  HkAdaptiveTabs,
  HkAdminTablePage,
  HkAlert,
  HkButton,
  HkInput,
  HkSelect,
  HkStatusPill,
  formatDateTime,
  useActionBar,
  usePageCreateAction,
  type HTableColumn,
  type PillState,
  type TabItem,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { GatewayError, MergeRequestRecord } from "@/api/types";
import type { LabelRecord } from "@/bindings";
import { LabelBadge } from "@/components/LabelBadge";
import { toGatewayError, useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { tableColumns } from "@/components/table";
import { useT } from "@/i18n";
import { useProjectsStore } from "@/stores/projects";

import "./merge.scss";

/** The four states the filter offers; `all` means "no server-side filter". */
type MrFilter = "all" | "open" | "merged" | "closed";

const FILTERS: MrFilter[] = ["all", "open", "merged", "closed"];

/** The console's own MR authorship. The self-hosted CLI forge sends the same
 *  literal ("noa") because the server has no per-user identity endpoint for
 *  a tool to read; the record's author is a stored data field, not a console
 *  string, so it is deliberately not routed through i18n. */
const CONSOLE_AUTHOR = "noa";

function normalizeFilter(value: unknown): MrFilter {
  const raw = Array.isArray(value) ? value[0] : value;
  if (typeof raw === "string" && (FILTERS as string[]).includes(raw)) return raw as MrFilter;
  return "all";
}

function statePill(state: string): PillState {
  if (state === "merged") return "ok";
  if (state === "open") return "warn";
  return "unknown";
}

/** One flattened row: cells render strings computed once here (locale, format),
 *  so the table never reads the wire record directly. */
interface MergeRequestRow {
  number: number;
  title: string;
  state: string;
  head: string;
  base: string;
  author: string;
  created: string;
}

export default defineComponent({
  name: "MergeRequestsView",
  setup() {
    const route = useRoute();
    const router = useRouter();
    const { t } = useT();
    const bar = useActionBar();
    const projects = useProjectsStore();

    // The route owns the scope: :project present => that project's MRs.
    const scopeProject = computed(() => {
      const raw = route.params["project"];
      return typeof raw === "string" ? raw : "";
    });

    // The route query owns the filter (shareable links); this ref is the
    // local mirror the tab strip and the loader both read.
    const stateFilter = ref<MrFilter>(normalizeFilter(route.query["state"]));

    const list = useAsyncData(
      () =>
        gateway.listMergeRequests({
          repo: scopeProject.value || undefined,
          state: stateFilter.value === "all" ? undefined : stateFilter.value,
        }),
      { poll: true, label: () => t("mr.title") },
    );

    // Client-side filtering repeats the server filter on purpose: the tab
    // must never claim a subset it did not get.
    const rows = computed<MergeRequestRow[]>(() => {
      const wanted = stateFilter.value;
      return [...(list.data.value ?? [])]
        .filter((record) => wanted === "all" || record.state === wanted)
        .sort((a, b) => b.number - a.number)
        .map((record) => ({
          number: record.number,
          title: record.title,
          state: record.state,
          head: record.head,
          base: record.base,
          author: record.author,
          created: formatDateTime(record.created_at * 1000),
        }));
    });

    // The Labels column: ONE bulk read per list answer (never a per-row
    // read). A failed bulk read degrades to empty cells quietly -- the
    // list's own error state owns failures of the list, and a badge read
    // must not replace rows that already loaded.
    const labelsByNumber = ref<Record<number, LabelRecord[]>>({});
    let labelsSeq = 0;

    async function loadLabels(numbers: number[]): Promise<void> {
      const mine = ++labelsSeq;
      if (numbers.length === 0) {
        labelsByNumber.value = {};
        return;
      }
      try {
        const entries = await gateway.listPrLabelsBulk(numbers);
        if (mine !== labelsSeq) return;
        const next: Record<number, LabelRecord[]> = {};
        for (const entry of entries) next[entry.number] = entry.labels ?? [];
        labelsByNumber.value = next;
      } catch {
        if (mine !== labelsSeq) return;
        labelsByNumber.value = {};
      }
    }

    function labelsFor(number: number): LabelRecord[] {
      return labelsByNumber.value[number] ?? [];
    }

    // The list lane replaces `data` on every reload (state filter, poll,
    // create/merge); the labels follow the numbers the fresh answer names.
    // An empty list asks for nothing at all.
    watch(
      () => list.data.value,
      (records) => {
        if (!records || records.length === 0) {
          void loadLabels([]);
          return;
        }
        const wanted = stateFilter.value;
        const numbers = records
          .filter((record) => wanted === "all" || record.state === wanted)
          .map((record) => record.number)
          .sort((a, b) => a - b);
        void loadLabels(numbers);
      },
      { immediate: true },
    );

    // Identity columns never wrap (2026-12-05 ruling): the title takes the
    // free width beside the fixed ones and ellipsizes; the branch columns clip
    // where a long ref name would otherwise open a second line.
    const columns = computed<HTableColumn[]>(() =>
      tableColumns([
        { key: "number", title: t("mr.col.number"), width: "5.5rem", copyable: false },
        { key: "title", title: t("mr.col.title"), singleLine: true, minWidth: "14rem" },
        { key: "state", title: t("mr.col.state"), width: "8.5rem", copyable: false },
        { key: "labels", title: t("mr.col.labels"), minWidth: "8rem", copyable: false },
        { key: "head", title: t("mr.col.source"), width: "11rem", singleLine: true, minWidth: "6rem" },
        { key: "base", title: t("mr.col.target"), width: "9rem", singleLine: true, minWidth: "5rem" },
        { key: "author", title: t("mr.col.author"), width: "8rem", singleLine: true },
        { key: "created", title: t("mr.col.created"), width: "12rem", singleLine: true, copyable: false },
      ]),
    );

    function mrLink(number: number): string {
      const project = scopeProject.value;
      return project
        ? "/projects/" + encodeURIComponent(project) + "/merge-requests/" + number
        : "/merge-requests/" + number;
    }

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

    // ── the footer-centre subject switcher (registered once, dies with the
    //    page) ──────────────────────────────────────────────────────────
    const filterTabs = computed<TabItem[]>(() =>
      FILTERS.map((key) => ({ key, label: t("mr.filter." + key) })),
    );

    function applyFilter(next: MrFilter): void {
      if (next === stateFilter.value) return;
      stateFilter.value = next;
      const query = { ...route.query };
      if (next === "all") delete query["state"];
      else query["state"] = next;
      void router.replace({ query });
      void list.reload();
    }

    bar.setFooterCenter(() => [
      <HkAdaptiveTabs
        modelValue={stateFilter.value}
        tabs={filterTabs.value}
        ariaLabel={t("mr.col.state")}
        placement="top-center"
        onUpdate:modelValue={(value: string) => applyFilter(normalizeFilter(value))}
      />,
    ]);

    // ── create flow (the dialog is this page's; the button is the shell
    //    header's create seat) ────────────────────────────────────────────
    const createOpen = ref(false);
    const createTitle = ref("");
    const createBody = ref("");
    const createSource = ref("");
    const createTarget = ref("");
    const creating = ref(false);
    const createError = ref<GatewayError | null>(null);

    const workspaces = useAsyncData(() => gateway.listWorkspaces(), { poll: false });

    const workspaceOptions = computed(() =>
      (workspaces.data.value ?? []).map((workspace) => ({
        value: workspace.name,
        label: workspace.name,
      })),
    );

    const canSubmit = computed(
      () =>
        createTitle.value.trim().length > 0 &&
        createSource.value !== "" &&
        createTarget.value !== "" &&
        !creating.value,
    );

    const dialogError = computed(() => createError.value ?? workspaces.error.value);
    const dialogErrorCopy = useErrorCopy(dialogError, t);
    const dialogErrorText = computed(
      () => dialogErrorCopy.value.title + " — " + dialogErrorCopy.value.description,
    );

    /** A project-scoped page opens the dialog pointed at the project's
     *  default branch when a workspace by that name exists (the target is a
     *  workspace name the server must resolve; inventing one would 404). */
    function defaultTarget(): string {
      if (!scopeProject.value) return "";
      const project = projects.items.find((item) => item.name === scopeProject.value);
      const branch = project?.default_branch ?? "";
      if (!branch) return "";
      return (workspaces.data.value ?? []).some((workspace) => workspace.name === branch)
        ? branch
        : "";
    }

    function openCreate(): void {
      createError.value = null;
      if (createTarget.value === "") createTarget.value = defaultTarget();
      createOpen.value = true;
      // Workspace names change while the page sits open: re-read them so the
      // selects offer what the server actually has. A failure of this read
      // surfaces inside the dialog, not as a page-level error.
      void workspaces.reload();
    }

    function resetCreate(): void {
      createTitle.value = "";
      createBody.value = "";
      createSource.value = "";
      createTarget.value = "";
      createError.value = null;
    }

    async function submitCreate(): Promise<void> {
      if (!canSubmit.value) return;
      creating.value = true;
      createError.value = null;
      let created: MergeRequestRecord | null = null;
      try {
        created = await gateway.createMergeRequest({
          title: createTitle.value.trim(),
          body: createBody.value,
          base: createTarget.value,
          head: createSource.value,
          author: CONSOLE_AUTHOR,
          repo: scopeProject.value || undefined,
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
      await router.push(mrLink(created.number));
    }

    usePageCreateAction({
      label: () => t("mr.new"),
      onCreate: openCreate,
    });

    // A link to another project's MR list reuses this component instance:
    // the scope changed, the data did not.
    watch(
      () => route.params["project"],
      () => {
        void list.reload();
      },
    );

    // Back/forward (and a pasted ?state= link) moves the filter; the tab
    // strip follows the URL rather than owning it.
    watch(
      () => route.query["state"],
      (value) => {
        const next = normalizeFilter(value);
        if (next === stateFilter.value) return;
        stateFilter.value = next;
        void list.reload();
      },
    );

    // ── error copy: a hard failure replaces the table, a failed poll over
    //    rows already on screen is a banner ─────────────────────────────
    const errorCopy = useErrorCopy(list.error, t);
    // Only a REAL failure paints anything: errorText stays undefined while the
    // lane is healthy, so neither branch below can show a phantom alert.
    const errorText = computed(() =>
      list.error.value ? errorCopy.value.title + " — " + errorCopy.value.description : undefined,
    );
    const hardError = computed(() =>
      list.error.value && rows.value.length === 0 ? errorText.value : undefined,
    );
    const staleError = computed(() =>
      list.error.value && rows.value.length > 0 ? errorText.value : undefined,
    );

    return () => (
      <HkAdminTablePage
        title={t("mr.title")}
        subtitle={scopeProject.value ? undefined : t("mr.subtitle")}
        loading={list.loading.value}
        error={hardError.value}
        staleError={staleError.value}
        rows={rows.value}
        columns={columns.value}
        rowKey="number"
        emptyTitle={t("mr.empty.title")}
        emptyDescription={t("mr.empty.description")}
        v-slots={{
          "cell-number": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-mono">{"#" + String(row["number"])}</span>
          ),
          "cell-title": ({ row }: { row: Record<string, unknown> }) => (
            <RouterLink class="noa-link" to={mrLink(Number(row["number"]))}>
              {String(row["title"] ?? "")}
            </RouterLink>
          ),
          "cell-state": ({ row }: { row: Record<string, unknown> }) => {
            const state = String(row["state"] ?? "");
            return <HkStatusPill state={statePill(state)} label={stateLabel(state)} />;
          },
          "cell-labels": ({ row }: { row: Record<string, unknown> }) => (
            <div class="noa-mr-labels">
              {labelsFor(Number(row["number"])).map((label) => (
                <LabelBadge key={label.name} label={label} size="sm" />
              ))}
            </div>
          ),
          "cell-head": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-mono noa-truncate" title={String(row["head"] ?? "")}>
              {String(row["head"] ?? "")}
            </span>
          ),
          "cell-base": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-mono noa-truncate" title={String(row["base"] ?? "")}>
              {String(row["base"] ?? "")}
            </span>
          ),
          "cell-author": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-truncate">{String(row["author"] ?? "")}</span>
          ),
          "cell-created": ({ row }: { row: Record<string, unknown> }) => (
            <span>{String(row["created"] ?? "")}</span>
          ),
          "create-modal": () => (
            <HkAdaptiveDialog
              modelValue={createOpen.value}
              onUpdate:modelValue={(open: boolean) => {
                createOpen.value = open;
              }}
              title={t("mr.new.title")}
              width="36rem"
            >
              {{
                default: () => (
                  <form
                    class="noa-merge-form"
                    onSubmit={(event: Event) => {
                      event.preventDefault();
                      void submitCreate();
                    }}
                  >
                    <HkInput
                      modelValue={createTitle.value}
                      onUpdate:modelValue={(value: string) => {
                        createTitle.value = value;
                      }}
                      label={t("mr.new.field.title")}
                      required
                      submitOnEnter={() => void submitCreate()}
                    />
                    <HkInput
                      modelValue={createBody.value}
                      onUpdate:modelValue={(value: string) => {
                        createBody.value = value;
                      }}
                      label={t("mr.new.field.body")}
                      type="textarea"
                      rows={4}
                    />
                    <div class="noa-merge-form-row">
                      <HkSelect
                        modelValue={createSource.value}
                        onUpdate:modelValue={(value: string) => {
                          createSource.value = value;
                        }}
                        label={t("mr.new.field.source")}
                        placeholder={t("common.none")}
                        options={workspaceOptions.value}
                      />
                      <HkSelect
                        modelValue={createTarget.value}
                        onUpdate:modelValue={(value: string) => {
                          createTarget.value = value;
                        }}
                        label={t("mr.new.field.target")}
                        placeholder={t("common.none")}
                        options={workspaceOptions.value}
                      />
                    </div>
                    {dialogError.value ? (
                      <HkAlert variant="error" message={dialogErrorText.value} />
                    ) : null}
                  </form>
                ),
                footer: () => (
                  <div class="noa-merge-dialog-footer">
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
                      {creating.value ? t("mr.new.creating") : t("mr.new.submit")}
                    </HkButton>
                  </div>
                ),
              }}
            </HkAdaptiveDialog>
          ),
        }}
      />
    );
  },
});
