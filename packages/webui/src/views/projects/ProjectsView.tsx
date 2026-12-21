import { computed, defineComponent, ref } from "vue";
import { RouterLink, useRouter } from "vue-router";

import {
  HkAdaptiveDialog,
  HkAdminTablePage,
  HkAlert,
  HkInput,
  HkStatusPill,
  usePageCreateAction,
  type HTableColumn,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { GatewayError } from "@/api/types";
import { toGatewayError, useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { tableColumns } from "@/components/table";
import { useRelativeTime, useT } from "@/i18n";
import { useProjectsStore } from "@/stores/projects";

import "./projects.scss";

/**
 * The project catalogue: every repository this server hosts, one row each.
 *
 * Anatomy follows the page-chrome grammar:
 *   * the CREATE affordance is the shell header's solid, labelled button
 *     (`usePageCreateAction`), never a button inside the page body — the
 *     dialog it opens is the page's own (`HkAdaptiveDialog`),
 *   * the list itself is `HkAdminTablePage`, which owns the loading / empty
 *     / error states, the count readout and the table,
 *   * the list POLLS on the family cadence (no refresh button anywhere).
 *
 * Registering a project reacts like a create: the catalogue reloads, the
 * header's project picker store refreshes, and the console navigates to the
 * project it just created.
 */
export default defineComponent({
  name: "ProjectsView",
  setup() {
    const { t } = useT();
    const relativeTime = useRelativeTime();
    const router = useRouter();
    const store = useProjectsStore();

    const catalogue = useAsyncData(() => gateway.listProjects(), {
      poll: true,
      label: () => t("projects.title"),
    });

    const errorCopy = useErrorCopy(catalogue.error, t);
    const errorText = computed(() =>
      catalogue.error.value
        ? `${errorCopy.value.title} — ${errorCopy.value.description}`
        : undefined,
    );
    // Hard failure = nothing ever loaded (the scaffold's error state replaces
    // the body); a failed poll over rows already on screen is a banner, so a
    // refresh miss never wipes data the user was reading.
    const hardError = computed(() =>
      catalogue.error.value && rows.value.length === 0 ? errorText.value : undefined,
    );
    const staleError = computed(() =>
      catalogue.error.value && rows.value.length > 0 ? errorText.value : undefined,
    );

    // Newest registration first: the catalogue is a "what is new here" list
    // before it is an alphabetical one.
    const rows = computed(() =>
      [...(catalogue.data.value ?? [])]
        .sort((a, b) => b.created_us - a.created_us)
        .map((project) => ({
          name: project.name,
          description: project.description ?? "",
          defaultBranch: project.default_branch,
          origin: project.origin,
          registered: relativeTime(project.created_us / 1000),
        })),
    );

    // Identity columns never wrap; the description takes the free width.
    const columns = computed<HTableColumn[]>(() =>
      tableColumns([
        { key: "name", title: t("projects.col.name"), width: "16rem", singleLine: true, minWidth: "10rem" },
        { key: "description", title: t("projects.col.description"), singleLine: true, minWidth: "12rem" },
        { key: "defaultBranch", title: t("projects.col.defaultBranch"), width: "10rem", singleLine: true },
        { key: "origin", title: t("projects.col.origin"), width: "8rem" },
        { key: "registered", title: t("projects.col.updated"), width: "10rem" },
      ]),
    );

    // ── create dialog ────────────────────────────────────────────────
    // One dialog, owned by the page; `usePageCreateAction` only registers
    // the header button that opens it.
    const dialogOpen = ref(false);
    const creating = ref(false);
    const createError = ref<GatewayError | null>(null);
    const draftName = ref("");
    const draftDescription = ref("");
    // The server's own default for a fresh repository is `master`.
    const draftBranch = ref("master");
    const createCopy = useErrorCopy(createError, t);

    function openCreate() {
      draftName.value = "";
      draftDescription.value = "";
      draftBranch.value = "master";
      createError.value = null;
      dialogOpen.value = true;
    }

    usePageCreateAction({
      label: () => t("projects.new"),
      onCreate: openCreate,
    });

    function closeCreate() {
      if (creating.value) return;
      dialogOpen.value = false;
    }

    async function submitCreate() {
      const name = draftName.value.trim();
      if (!name || creating.value) return;
      creating.value = true;
      createError.value = null;
      try {
        const record = await gateway.registerProject({
          name,
          description: draftDescription.value.trim() || undefined,
          default_branch: draftBranch.value.trim() || undefined,
        });
        dialogOpen.value = false;
        await catalogue.reload();
        // The header's project picker reads the catalogue store, so a new
        // project must reach it before the console navigates.
        void store.load(true);
        await router.push(`/projects/${encodeURIComponent(record.name)}`);
      } catch (caught) {
        // The server's answer stays inside the dialog: an invalid name or a
        // forbidden role is a form-level failure, not a page-level one.
        createError.value = caught instanceof Error ? toGatewayError(caught) : null;
      } finally {
        creating.value = false;
      }
    }

    const createDialog = () => (
      <HkAdaptiveDialog
        modelValue={dialogOpen.value}
        onUpdate:modelValue={(open: boolean) => {
          dialogOpen.value = open;
        }}
        title={t("projects.new.title")}
        width="sm"
        footerActions={[
          {
            label: creating.value ? t("projects.new.creating") : t("projects.new.submit"),
            variant: "primary",
            loading: creating.value,
            disabled: !draftName.value.trim(),
            onClick: () => void submitCreate(),
          },
          {
            label: t("common.cancel"),
            variant: "secondary",
            disabled: creating.value,
            onClick: closeCreate,
          },
        ]}
      >
        {{
          default: () => (
            <div class="noa-project-form">
              <HkInput
                modelValue={draftName.value}
                onUpdate:modelValue={(value: string) => {
                  draftName.value = value;
                }}
                label={t("projects.new.name")}
                hint={t("projects.new.nameHelp")}
                autocomplete="off"
                spellcheck={false}
              />
              <HkInput
                modelValue={draftDescription.value}
                onUpdate:modelValue={(value: string) => {
                  draftDescription.value = value;
                }}
                label={t("projects.new.description")}
              />
              <HkInput
                modelValue={draftBranch.value}
                onUpdate:modelValue={(value: string) => {
                  draftBranch.value = value;
                }}
                label={t("projects.new.defaultBranch")}
                autocomplete="off"
                spellcheck={false}
              />
              {createError.value ? (
                <HkAlert
                  variant="error"
                  title={createCopy.value.title}
                  message={createCopy.value.description}
                />
              ) : null}
            </div>
          ),
        }}
      </HkAdaptiveDialog>
    );

    return () => (
      <HkAdminTablePage
        title={t("projects.title")}
        subtitle={t("projects.subtitle")}
        loading={catalogue.loading.value}
        error={hardError.value}
        staleError={staleError.value}
        rows={rows.value}
        columns={columns.value}
        rowKey="name"
        emptyTitle={t("projects.empty.title")}
        emptyDescription={t("projects.empty.description")}
        v-slots={{
          "cell-name": ({ row }: { row: Record<string, unknown> }) => (
            <RouterLink class="noa-link noa-mono" to={`/projects/${encodeURIComponent(String(row["name"]))}`}>
              {String(row["name"])}
            </RouterLink>
          ),
          "cell-description": ({ row }: { row: Record<string, unknown> }) => {
            const description = String(row["description"] ?? "");
            return description
              ? <span>{description}</span>
              : <span class="noa-muted">{t("common.none")}</span>;
          },
          "cell-defaultBranch": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-mono">{String(row["defaultBranch"])}</span>
          ),
          "cell-origin": ({ row }: { row: Record<string, unknown> }) => {
            const isMirror = String(row["origin"]) === "mirror";
            return (
              <HkStatusPill
                state={isMirror ? "ok" : "unknown"}
                label={isMirror ? t("projects.origin.mirror") : t("projects.origin.manual")}
              />
            );
          },
          "cell-registered": ({ row }: { row: Record<string, unknown> }) => (
            <span class="noa-muted">{String(row["registered"])}</span>
          ),
          "create-modal": createDialog,
        }}
      />
    );
  },
});
