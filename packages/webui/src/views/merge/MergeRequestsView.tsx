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
//   * the MILESTONE filter is a compact select in the shell header's
//     filter slot (useActionBar().setActions, PageActionSlot.Filter) over the
//     milestone catalog, carried in the route query as ?milestone= the same
//     way (?state= and ?milestone= compose),
//   * the ASSIGNEE and REVIEWER filters sit beside it in the same slot, over
//     the user registry, carried as ?assignee= / ?reviewer=; they render only
//     when `users.list` answered (it is ADMIN-only: an operator's read gets
//     the guard's 403 and the slot simply omits them, the URL filters still
//     apply),
//   * the CREATE action is the shell header's solid, labelled button
//     (usePageCreateAction); the dialog below is this page's own
//     (HkAdaptiveDialog) and offers the OPEN milestones, an optional assignee
//     and an optional reviewer set as picks,
//   * the list POLLS on the family cadence (useAsyncData ->
//     useAutoRefresh). There is no refresh button anywhere in the console,
//     and a lane that falls behind paints the status band's freshness light.
//
// Columns: the Assignee and Reviewers cells follow the Labels / Milestone
// shape -- ONE bulk read per list answer (never a per-row read), quiet on
// failure, the names painted as small badges that wrap inside the cell.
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
  HkBadge,
  HkButton,
  HkCheckbox,
  HkInput,
  HkPopupSelect,
  HkSelect,
  HkStatusPill,
  PageActionSlot,
  formatDateTime,
  useActionBar,
  usePageCreateAction,
  type HTableColumn,
  type PillState,
  type TabItem,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { GatewayError, type MergeRequestRecord } from "@/api/types";
import type { LabelRecord, MilestoneRecord, UserRecord } from "@/bindings";
import { LabelBadge } from "@/components/LabelBadge";
import { assignableIdentities, reviewerIdentities } from "@/components/people";
import { toGatewayError, useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { tableColumns } from "@/components/table";
import { useT } from "@/i18n";
import { useProjectsStore } from "@/stores/projects";
import { useSessionStore } from "@/stores/session";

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

/** The route's ?milestone= spelling: a plain string, "" = no filter (an
 *  absent, array-shaped or non-string query is no filter at all). */
function normalizeMilestone(value: unknown): string {
  const raw = Array.isArray(value) ? value[0] : value;
  return typeof raw === "string" ? raw : "";
}

/** The route's ?assignee= / ?reviewer= spelling: the same rule as
 *  ?milestone= ("" = no filter). */
const normalizePerson = normalizeMilestone;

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
    const session = useSessionStore();

    // The route owns the scope: :project present => that project's MRs.
    const scopeProject = computed(() => {
      const raw = route.params["project"];
      return typeof raw === "string" ? raw : "";
    });

    // The route query owns the filter (shareable links); this ref is the
    // local mirror the tab strip and the loader both read.
    const stateFilter = ref<MrFilter>(normalizeFilter(route.query["state"]));
    // The route query owns the milestone filter the same way; "" = all.
    const milestoneFilter = ref<string>(normalizeMilestone(route.query["milestone"]));
    // ...and the two people filters exactly like it.
    const assigneeFilter = ref<string>(normalizePerson(route.query["assignee"]));
    const reviewerFilter = ref<string>(normalizePerson(route.query["reviewer"]));

    // The user registry, read once on mount for every role that may see the
    // filter selects (and again when the create dialog opens). `users.list`
    // is ADMIN-only: an operator's read answers the guard's 403, which is a
    // verdict about the role rather than a failure of the page -- it latches
    // `usersForbidden` and pauses the lane, so no retry can re-ask a question
    // the role already answered. A reader never asks at all.
    const usersForbidden = ref(false);
    const users = useAsyncData<UserRecord[]>(
      async () => {
        try {
          return await gateway.listUsers();
        } catch (caught) {
          if (caught instanceof GatewayError && caught.kind === "forbidden") usersForbidden.value = true;
          throw caught;
        }
      },
      { poll: false, immediate: session.identity?.role !== "reader", pause: () => usersForbidden.value },
    );
    // The selects exist only over a registry the server let this role read.
    const peopleFiltersVisible = computed(() => !usersForbidden.value && users.data.value !== null);
    const identityOptions = (all: string) => [
      { value: "", label: all },
      ...assignableIdentities(users.data.value).map((name) => ({ value: name, label: name })),
    ];

    const list = useAsyncData(
      () =>
        gateway.listMergeRequests({
          repo: scopeProject.value || undefined,
          state: stateFilter.value === "all" ? undefined : stateFilter.value,
          milestone: milestoneFilter.value || undefined,
          assignee: assigneeFilter.value || undefined,
          reviewer: reviewerFilter.value || undefined,
        }),
      { poll: true, label: () => t("mr.title") },
    );

    // Client-side filtering repeats the server filters on purpose: the tab
    // and the selects must never claim a subset they did not get. The
    // reviewer filter is a MEMBERSHIP, the assignee an exact match, exactly
    // as the server matches them.
    const rows = computed<MergeRequestRow[]>(() => {
      const wanted = stateFilter.value;
      const wantedMilestone = milestoneFilter.value;
      const wantedAssignee = assigneeFilter.value;
      const wantedReviewer = reviewerFilter.value;
      return [...(list.data.value ?? [])]
        .filter(
          (record) =>
            (wanted === "all" || record.state === wanted) &&
            (wantedMilestone === "" || record.milestone === wantedMilestone) &&
            (wantedAssignee === "" || (record.assignee ?? null) === wantedAssignee) &&
            (wantedReviewer === "" || (record.reviewers ?? []).includes(wantedReviewer)),
        )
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

    // The Milestone column follows the Labels column's shape: ONE bulk read
    // per list answer, quiet on failure. The catalog is read once for the
    // filter's options and to paint titles instead of raw names; a name the
    // catalog lost is painted as the name (the record is the truth).
    const catalog = useAsyncData<MilestoneRecord[]>(() => gateway.listMilestones(), {
      poll: false,
    });

    function milestoneTitle(name: string): string {
      return catalog.data.value?.find((milestone) => milestone.name === name)?.title ?? name;
    }

    const milestoneByNumber = ref<Record<number, string | null>>({});
    let milestoneSeq = 0;

    async function loadMilestones(numbers: number[]): Promise<void> {
      const mine = ++milestoneSeq;
      if (numbers.length === 0) {
        milestoneByNumber.value = {};
        return;
      }
      try {
        const entries = await gateway.listPrMilestonesBulk(numbers);
        if (mine !== milestoneSeq) return;
        const next: Record<number, string | null> = {};
        for (const entry of entries) next[entry.number] = entry.milestone;
        milestoneByNumber.value = next;
      } catch {
        if (mine !== milestoneSeq) return;
        milestoneByNumber.value = {};
      }
    }

    function milestoneFor(number: number): string | null {
      return milestoneByNumber.value[number] ?? null;
    }

    // The Assignee and Reviewers columns: TWO bulk reads per list answer, one
    // of each, quiet on failure (the Labels / Milestone cells' rule): the
    // list's own error state owns failures of the list, and a people read
    // must not replace rows that already loaded.
    const assigneeByNumber = ref<Record<number, string | null>>({});
    const reviewersByNumber = ref<Record<number, string[]>>({});
    let peopleSeq = 0;

    async function loadPeople(numbers: number[]): Promise<void> {
      const mine = ++peopleSeq;
      if (numbers.length === 0) {
        assigneeByNumber.value = {};
        reviewersByNumber.value = {};
        return;
      }
      try {
        const [assignees, reviewers] = await Promise.all([
          gateway.listPrAssigneesBulk(numbers),
          gateway.listPrReviewersBulk(numbers),
        ]);
        if (mine !== peopleSeq) return;
        const nextAssignees: Record<number, string | null> = {};
        for (const entry of assignees) nextAssignees[entry.number] = entry.assignee;
        const nextReviewers: Record<number, string[]> = {};
        for (const entry of reviewers) nextReviewers[entry.number] = entry.reviewers ?? [];
        assigneeByNumber.value = nextAssignees;
        reviewersByNumber.value = nextReviewers;
      } catch {
        if (mine !== peopleSeq) return;
        assigneeByNumber.value = {};
        reviewersByNumber.value = {};
      }
    }

    function assigneeFor(number: number): string | null {
      return assigneeByNumber.value[number] ?? null;
    }

    function reviewersFor(number: number): string[] {
      return reviewersByNumber.value[number] ?? [];
    }

    // The list lane replaces `data` on every reload (filters, poll,
    // create/merge); the labels, milestones and people follow the numbers the
    // fresh answer names. An empty list asks for nothing at all.
    watch(
      () => list.data.value,
      (records) => {
        if (!records || records.length === 0) {
          void loadLabels([]);
          void loadMilestones([]);
          void loadPeople([]);
          return;
        }
        const numbers = rows.value.map((row) => row.number).sort((a, b) => a - b);
        void loadLabels(numbers);
        void loadMilestones(numbers);
        void loadPeople(numbers);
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
        { key: "milestone", title: t("mr.col.milestone"), width: "10rem", singleLine: true, minWidth: "6rem", copyable: false },
        { key: "assignee", title: t("mr.col.assignee"), width: "8rem", singleLine: true, minWidth: "6rem", copyable: false },
        { key: "reviewers", title: t("mr.col.reviewers"), minWidth: "8rem", copyable: false },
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

    // ── the header's milestone filter (the filter slot: every milestone,
    //    open and closed, plus "all") ───────────────────────────────────
    const milestoneOptions = computed(() => [
      { value: "", label: t("mr.milestone.filter.all") },
      ...(catalog.data.value ?? []).map((milestone) => ({
        value: milestone.name,
        label: milestone.title,
      })),
    ]);

    function applyMilestone(next: string): void {
      if (next === milestoneFilter.value) return;
      milestoneFilter.value = next;
      const query = { ...route.query };
      if (next === "") delete query["milestone"];
      else query["milestone"] = next;
      void router.replace({ query });
      void list.reload();
    }

    // The two people filters drive the route query and the reload the same
    // way; the client-side filter above repeats them so the table never
    // shows a row the selects exclude.
    function applyPersonFilter(
      kind: "assignee" | "reviewer",
      current: string,
      next: string,
    ): void {
      if (next === current) return;
      if (kind === "assignee") assigneeFilter.value = next;
      else reviewerFilter.value = next;
      const query = { ...route.query };
      if (next === "") delete query[kind];
      else query[kind] = next;
      void router.replace({ query });
      void list.reload();
    }

    // The filter slot: the milestone select always; the two people selects
    // only over a registry this role could read (a 403 hides them quietly --
    // a ?assignee= link still filters, it just has no select to show it).
    bar.setActions(
      () => [
        <HkPopupSelect
          key="mr-milestone-filter"
          modelValue={milestoneFilter.value}
          options={milestoneOptions.value}
          placeholder={t("mr.milestone.filter.all")}
          size="sm"
          hideLabel
          label={t("mr.col.milestone")}
          onUpdate:modelValue={(value: string) => applyMilestone(value)}
        />,
        ...(peopleFiltersVisible.value
          ? [
              <HkPopupSelect
                key="mr-assignee-filter"
                modelValue={assigneeFilter.value}
                options={identityOptions(t("mr.assignee.filter.all"))}
                placeholder={t("mr.assignee.filter.all")}
                size="sm"
                hideLabel
                label={t("mr.col.assignee")}
                onUpdate:modelValue={(value: string) => applyPersonFilter("assignee", assigneeFilter.value, value)}
              />,
              <HkPopupSelect
                key="mr-reviewer-filter"
                modelValue={reviewerFilter.value}
                options={identityOptions(t("mr.reviewers.filter.all"))}
                placeholder={t("mr.reviewers.filter.all")}
                size="sm"
                hideLabel
                label={t("mr.col.reviewers")}
                onUpdate:modelValue={(value: string) => applyPersonFilter("reviewer", reviewerFilter.value, value)}
              />,
            ]
          : []),
      ],
      PageActionSlot.Filter,
    );

    // ── create flow (the dialog is this page's; the button is the shell
    //    header's create seat) ────────────────────────────────────────────
    const createOpen = ref(false);
    const createTitle = ref("");
    const createBody = ref("");
    const createSource = ref("");
    const createTarget = ref("");
    const createMilestone = ref("");
    const createAssignee = ref("");
    const createReviewers = ref<Set<string>>(new Set());
    const creating = ref(false);
    const createError = ref<GatewayError | null>(null);

    const workspaces = useAsyncData(() => gateway.listWorkspaces(), { poll: false });

    const workspaceOptions = computed(() =>
      (workspaces.data.value ?? []).map((workspace) => ({
        value: workspace.name,
        label: workspace.name,
      })),
    );

    // The dialog offers the OPEN milestones (a closed one collects no new
    // request); "" sends no member at all.
    const createMilestoneOptions = computed(() => [
      { value: "", label: t("mr.milestone.none") },
      ...(catalog.data.value ?? [])
        .filter((milestone) => milestone.state === "open")
        .map((milestone) => ({ value: milestone.name, label: milestone.title })),
    ]);

    // The dialog offers the registry the server let this role read (plus the
    // bootstrap identity). The signed-in identity is the request's CREATOR,
    // so it is never a reviewer option here: the server would refuse it.
    const createAssigneeOptions = computed(() => [
      { value: "", label: t("mr.assignee.none") },
      ...assignableIdentities(users.data.value).map((name) => ({ value: name, label: name })),
    ]);
    const createReviewerOptions = computed(() =>
      reviewerIdentities(users.data.value, session.identity?.name ?? ""),
    );
    // The server's cap, enforced in the dialog so a save cannot be refused
    // for it: once ten reviewers are picked, the unchecked boxes wait.
    const reviewerCapReached = computed(() => createReviewers.value.size >= 10);

    function toggleCreateReviewer(name: string, checked: boolean): void {
      const next = new Set(createReviewers.value);
      if (checked) {
        if (next.size >= 10) return;
        next.add(name);
      } else {
        next.delete(name);
      }
      createReviewers.value = next;
    }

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
      // surfaces inside the dialog, not as a page-level error. The catalog
      // and the registry are re-read for the same reason, quietly (their
      // picks are optional; a forbidden registry read stays paused).
      void workspaces.reload();
      void catalog.reload();
      void users.reload();
    }

    function resetCreate(): void {
      createTitle.value = "";
      createBody.value = "";
      createSource.value = "";
      createTarget.value = "";
      createMilestone.value = "";
      createAssignee.value = "";
      createReviewers.value = new Set();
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
          milestone: createMilestone.value || undefined,
          assignee: createAssignee.value || undefined,
          // Absent (not an empty array) when nothing is picked: the server
          // reads both as "no reviewers"; sorted is its canonical spelling.
          reviewers: createReviewers.value.size > 0 ? [...createReviewers.value].sort() : undefined,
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

    // Back/forward (and a pasted ?state= / ?milestone= link) moves the
    // filters; the tab strip and the select follow the URL rather than
    // owning it.
    watch(
      () => route.query["state"],
      (value) => {
        const next = normalizeFilter(value);
        if (next === stateFilter.value) return;
        stateFilter.value = next;
        void list.reload();
      },
    );
    watch(
      () => route.query["milestone"],
      (value) => {
        const next = normalizeMilestone(value);
        if (next === milestoneFilter.value) return;
        milestoneFilter.value = next;
        void list.reload();
      },
    );
    for (const [kind, filter] of [
      ["assignee", assigneeFilter],
      ["reviewer", reviewerFilter],
    ] as const) {
      watch(
        () => route.query[kind],
        (value) => {
          const next = normalizePerson(value);
          if (next === filter.value) return;
          filter.value = next;
          void list.reload();
        },
      );
    }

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
          "cell-milestone": ({ row }: { row: Record<string, unknown> }) => {
            const name = milestoneFor(Number(row["number"]));
            return name === null ? null : (
              <span class="noa-mr-milestone noa-truncate" title={name}>
                {milestoneTitle(name)}
              </span>
            );
          },
          "cell-assignee": ({ row }: { row: Record<string, unknown> }) => {
            const name = assigneeFor(Number(row["number"]));
            // No cell content for an unassigned request, like the Milestone
            // column; the raw name rides the wrapper's title.
            return name === null ? null : (
              <span class="noa-mr-people noa-mr-assignee" title={name}>
                <HkBadge size="sm">{name}</HkBadge>
              </span>
            );
          },
          "cell-reviewers": ({ row }: { row: Record<string, unknown> }) => {
            const list = reviewersFor(Number(row["number"]));
            return list.length === 0 ? null : (
              <div class="noa-mr-people noa-mr-reviewers">
                {list.map((name) => (
                  <HkBadge key={name} size="sm">{name}</HkBadge>
                ))}
              </div>
            );
          },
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
                      // The server stores at most 200 characters and refuses
                      // more (the rule the edit form enforces too), so the
                      // field stops at the cap instead of failing on submit.
                      {...{ maxlength: "200" }}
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
                    <HkSelect
                      modelValue={createMilestone.value}
                      onUpdate:modelValue={(value: string) => {
                        createMilestone.value = value;
                      }}
                      label={t("mr.new.field.milestone")}
                      placeholder={t("mr.milestone.none")}
                      options={createMilestoneOptions.value}
                    />
                    <HkSelect
                      modelValue={createAssignee.value}
                      onUpdate:modelValue={(value: string) => {
                        createAssignee.value = value;
                      }}
                      label={t("mr.new.field.assignee")}
                      placeholder={t("mr.assignee.none")}
                      options={createAssigneeOptions.value}
                      // Without a registry this role could read there is
                      // nothing to pick from: the field stays off rather
                      // than offering a list of one.
                      disabled={!peopleFiltersVisible.value}
                    />
                    {peopleFiltersVisible.value && createReviewerOptions.value.length > 0 ? (
                      <div class="noa-merge-form-row noa-people-options" role="group" aria-label={t("mr.new.field.reviewers")}>
                        <span class="noa-fact-label">{t("mr.new.field.reviewers")}</span>
                        <div class="noa-people-options">
                          {createReviewerOptions.value.map((name) => (
                            <div class="noa-people-option" data-identity={name} key={name}>
                              <HkCheckbox
                                modelValue={createReviewers.value.has(name)}
                                onUpdate:modelValue={(checked: boolean) => toggleCreateReviewer(name, checked)}
                                label={name}
                                size="sm"
                                disabled={creating.value || (reviewerCapReached.value && !createReviewers.value.has(name))}
                              />
                            </div>
                          ))}
                        </div>
                      </div>
                    ) : null}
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
