// Mirror jobs - the scheduled replication of upstream repositories into
// this server: the read (`GET /api/v1/mirror/jobs`) plus the three RPC
// writes that manage it (`mirror.jobs.upsert`, `mirror.jobs.delete`,
// `mirror.run`).
//
// Role gating follows the server capability ladder: a reader sees the
// table and nothing to press (no header Create action, no actions
// column); an operator or admin gets the header Create action plus
// per-row Edit and Run now; the destructive Delete is admin-only (its RPC
// row is Admin, like the REST route it replays). Create and Edit share one
// dialog - Edit prefills the job and locks its name - and a refused upsert
// keeps the dialog open with the server own message inline. Delete sits
// behind a confirm naming the job and reports when the repository catalog
// row was kept because open PRs still reference the name; Run now only
// says the wave started (the run is asynchronous; the row last-run/status
// updates on the next poll). Timestamps on the wire are MICROseconds; the
// formatter works in milliseconds.

import { computed, defineComponent, ref } from "vue";

import {
  HkAdaptiveDialog,
  HkAdminTablePage,
  HkAlert,
  HkButton,
  HkCheckbox,
  HkInput,
  HkModal,
  HkStatusPill,
  usePageCreateAction,
} from "@celestia-island/hikari";

import { gateway, type MirrorJobRecord } from "@/api/gateway";
import type { GatewayError } from "@/api/types";
import { toGatewayError, useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { useRelativeTime, useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

import "./mirror.scss";

interface MirrorRow {
  name: string;
  upstream: string;
  branches: string;
  lastRunUs: number | null;
  status: string;
}

export default defineComponent({
  name: "MirrorView",
  setup() {
    const { t } = useT();
    const relativeTime = useRelativeTime();
    const session = useSessionStore();
    // Same verdicts the server capability ladder enforces: reader reads,
    // operator and admin write, admin deletes (mirror.jobs.delete is
    // Admin). An unknown identity writes nothing.
    const canWrite = computed(
      () => session.identity?.role === "operator" || session.identity?.role === "admin",
    );
    const canDelete = computed(() => session.identity?.role === "admin");

    const mirrors = useAsyncData(() => gateway.listMirrorJobs(), {
      poll: true,
      label: () => t("mirror.title"),
    });

    const columns = computed(() => [
      { key: "name", title: t("mirror.col.name"), width: "11rem" },
      { key: "upstream", title: t("mirror.col.upstream") },
      { key: "branches", title: t("mirror.col.branches"), width: "12rem" },
      { key: "lastRun", title: t("mirror.col.lastRun"), width: "9rem" },
      { key: "status", title: t("mirror.col.status"), width: "9rem" },
      // A reader writes nothing, so the column of controls is not there
      // to be empty.
      ...(canWrite.value
        ? [{ key: "actions", title: t("mirror.col.actions"), width: "15rem" }]
        : []),
    ]);

    const rows = computed<MirrorRow[]>(() =>
      (mirrors.data.value ?? []).map((job) => ({
        name: job.name,
        upstream: job.remote_url,
        branches: job.branches.join(", "),
        lastRunUs: job.last_run_us ?? null,
        status: job.last_status ?? "",
      })),
    );

    const errorCopy = useErrorCopy(mirrors.error, t);
    const errorText = computed(() =>
      mirrors.error.value
        ? errorCopy.value.title + " — " + errorCopy.value.description
        : undefined,
    );

    // The scaffold error replaces the table, so it is only for a load that
    // never produced rows; a failed poll keeps its rows and shows the
    // banner instead.
    const hardError = computed(() => (mirrors.data.value === null ? errorText.value : undefined));
    const staleError = computed(() => (mirrors.data.value === null ? undefined : errorText.value));

    function find(name: string): MirrorJobRecord | null {
      return mirrors.data.value?.find((job) => job.name === name) ?? null;
    }

    const notice = ref("");
    const actionError = ref<GatewayError | null>(null);

    // -- create / edit flow: one dialog, two readings --------------------
    // `editing` names the job being edited (null = a new job); the name is
    // locked on an edit and every other field starts as the row own.
    const dialogOpen = ref(false);
    const editing = ref<MirrorJobRecord | null>(null);
    const saving = ref(false);
    const dialogError = ref<GatewayError | null>(null);
    const draftName = ref("");
    const draftRemoteUrl = ref("");
    const draftGithubSlug = ref("");
    const draftBranches = ref("");
    const draftTags = ref(false);
    const draftPrHeads = ref(false);
    const draftBackflow = ref(false);
    const draftCanaryPush = ref(false);
    const draftEnabled = ref(true);

    /** Branches are typed comma-separated: split, trim, drop the blanks.
     *  An edit whose text was NOT touched keeps the stored list verbatim: a
     *  branch name that itself contains a comma (the store accepts one)
     *  would otherwise be silently split in two by a plain save. */
    function draftBranchList(): string[] {
      if (
        editing.value !== null &&
        draftBranches.value.trim() === editing.value.branches.join(", ").trim()
      ) {
        return editing.value.branches;
      }
      return draftBranches.value
        .split(",")
        .map((branch) => branch.trim())
        .filter((branch) => branch.length > 0);
    }

    const canSubmit = computed(
      () =>
        !saving.value &&
        draftName.value.trim().length > 0 &&
        draftRemoteUrl.value.trim().length > 0 &&
        draftGithubSlug.value.trim().length > 0 &&
        draftBranchList().length > 0,
    );

    function openCreate(): void {
      editing.value = null;
      draftName.value = "";
      draftRemoteUrl.value = "";
      draftGithubSlug.value = "";
      draftBranches.value = "";
      draftTags.value = false;
      draftPrHeads.value = false;
      draftBackflow.value = false;
      draftCanaryPush.value = false;
      draftEnabled.value = true;
      dialogError.value = null;
      dialogOpen.value = true;
    }

    function openEdit(job: MirrorJobRecord): void {
      editing.value = job;
      draftName.value = job.name;
      draftRemoteUrl.value = job.remote_url;
      draftGithubSlug.value = job.github_slug;
      draftBranches.value = job.branches.join(", ");
      draftTags.value = job.tags;
      draftPrHeads.value = job.pr_heads;
      draftBackflow.value = job.backflow;
      draftCanaryPush.value = job.canary_push;
      draftEnabled.value = job.enabled;
      dialogError.value = null;
      dialogOpen.value = true;
    }

    function closeDialog(): void {
      if (saving.value) return;
      dialogOpen.value = false;
    }

    /** The full job record the upsert carries: the form fields, and the
     *  name locked to the edited job. `last_*` stay off the request, so an
     *  update keeps the stored run history (the server own rule). */
    function draftJob(): MirrorJobRecord {
      return {
        name: editing.value ? editing.value.name : draftName.value.trim(),
        remote_url: draftRemoteUrl.value.trim(),
        github_slug: draftGithubSlug.value.trim(),
        branches: draftBranchList(),
        tags: draftTags.value,
        pr_heads: draftPrHeads.value,
        backflow: draftBackflow.value,
        canary_push: draftCanaryPush.value,
        enabled: draftEnabled.value,
      };
    }

    async function submit(): Promise<void> {
      if (!canSubmit.value) return;
      saving.value = true;
      dialogError.value = null;
      notice.value = "";
      actionError.value = null;
      let saved: MirrorJobRecord | null = null;
      try {
        saved = await gateway.upsertMirrorJob(draftJob());
      } catch (caught) {
        dialogError.value = toGatewayError(caught);
      } finally {
        saving.value = false;
      }
      // A refused upsert keeps the dialog open with the server message.
      if (!saved) return;
      dialogOpen.value = false;
      await mirrors.reload();
    }

    usePageCreateAction({
      label: () => t("mirror.create"),
      onCreate: openCreate,
      disabled: () => saving.value,
      visible: () => canWrite.value,
    });

    // -- run now: fire the wave; the row last_* updates on a later poll --
    const running = ref<string | null>(null);

    async function runNow(job: MirrorJobRecord): Promise<void> {
      if (running.value !== null) return;
      running.value = job.name;
      actionError.value = null;
      notice.value = "";
      try {
        const result = await gateway.runMirrorJob(job.name);
        if (result?.started) {
          notice.value = t("mirror.notice.runStarted", { name: job.name });
        }
      } catch (caught) {
        actionError.value = toGatewayError(caught);
      } finally {
        running.value = null;
      }
    }

    // -- delete flow: a confirm naming the job, then the shared delete ---
    const deleteOpen = ref(false);
    const deleteTarget = ref<MirrorJobRecord | null>(null);
    const deleting = ref(false);
    const deleteError = ref<GatewayError | null>(null);

    function openDelete(job: MirrorJobRecord): void {
      deleteError.value = null;
      deleteTarget.value = job;
      deleteOpen.value = true;
    }

    function closeDelete(): void {
      if (deleting.value) return;
      deleteOpen.value = false;
    }

    async function confirmDelete(): Promise<void> {
      const target = deleteTarget.value;
      if (!target || deleting.value) return;
      deleting.value = true;
      deleteError.value = null;
      notice.value = "";
      actionError.value = null;
      try {
        const result = await gateway.deleteMirrorJob(target.name);
        deleteOpen.value = false;
        // The server says whether the repository catalog row was kept for
        // open PRs; surface it here.
        notice.value = result?.repo_kept
          ? t("mirror.delete.repoKept", { name: target.name })
          : t("mirror.delete.done", { name: target.name });
        await mirrors.reload();
      } catch (caught) {
        deleteError.value = toGatewayError(caught);
      } finally {
        deleting.value = false;
      }
    }

    function renderFormDialog() {
      const isEdit = editing.value !== null;
      const submitLabel = saving.value
        ? t("mirror.saving")
        : isEdit
          ? t("mirror.edit.submit")
          : t("mirror.create.submit");
      return (
        <HkAdaptiveDialog
          modelValue={dialogOpen.value}
          onUpdate:modelValue={(open: boolean) => {
            if (open) dialogOpen.value = true;
            else closeDialog();
          }}
          title={isEdit ? t("mirror.edit.title") : t("mirror.create.title")}
          width="32rem"
        >
          {{
            default: () => (
              <form
                class="noa-mirror-form"
                onSubmit={(event: Event) => {
                  event.preventDefault();
                  void submit();
                }}
              >
                <HkInput
                  modelValue={draftName.value}
                  onUpdate:modelValue={(value: string) => {
                    draftName.value = value;
                  }}
                  label={t("mirror.field.name")}
                  placeholder={t("mirror.field.namePlaceholder")}
                  hint={t("mirror.field.nameHelp")}
                  disabled={isEdit || saving.value}
                  autocomplete="off"
                  spellcheck={false}
                  required
                />
                <HkInput
                  modelValue={draftRemoteUrl.value}
                  onUpdate:modelValue={(value: string) => {
                    draftRemoteUrl.value = value;
                  }}
                  label={t("mirror.field.remoteUrl")}
                  placeholder={t("mirror.field.remoteUrlPlaceholder")}
                  hint={t("mirror.field.remoteUrlHelp")}
                  disabled={saving.value}
                  autocomplete="off"
                  spellcheck={false}
                  required
                />
                <HkInput
                  modelValue={draftGithubSlug.value}
                  onUpdate:modelValue={(value: string) => {
                    draftGithubSlug.value = value;
                  }}
                  label={t("mirror.field.githubSlug")}
                  placeholder={t("mirror.field.githubSlugPlaceholder")}
                  disabled={saving.value}
                  autocomplete="off"
                  spellcheck={false}
                  required
                />
                <HkInput
                  modelValue={draftBranches.value}
                  onUpdate:modelValue={(value: string) => {
                    draftBranches.value = value;
                  }}
                  label={t("mirror.field.branches")}
                  placeholder={t("mirror.field.branchesPlaceholder")}
                  hint={t("mirror.field.branchesHelp")}
                  disabled={saving.value}
                  autocomplete="off"
                  spellcheck={false}
                  required
                />
                <div class="noa-mirror-toggles">
                  <HkCheckbox
                    modelValue={draftTags.value}
                    onUpdate:modelValue={(checked: boolean) => {
                      draftTags.value = checked;
                    }}
                    label={t("mirror.field.tags")}
                    disabled={saving.value}
                  />
                  <HkCheckbox
                    modelValue={draftPrHeads.value}
                    onUpdate:modelValue={(checked: boolean) => {
                      draftPrHeads.value = checked;
                    }}
                    label={t("mirror.field.prHeads")}
                    disabled={saving.value}
                  />
                  <HkCheckbox
                    modelValue={draftBackflow.value}
                    onUpdate:modelValue={(checked: boolean) => {
                      draftBackflow.value = checked;
                    }}
                    label={t("mirror.field.backflow")}
                    disabled={saving.value}
                  />
                  <HkCheckbox
                    modelValue={draftCanaryPush.value}
                    onUpdate:modelValue={(checked: boolean) => {
                      draftCanaryPush.value = checked;
                    }}
                    label={t("mirror.field.canaryPush")}
                    disabled={saving.value}
                  />
                  <HkCheckbox
                    modelValue={draftEnabled.value}
                    onUpdate:modelValue={(checked: boolean) => {
                      draftEnabled.value = checked;
                    }}
                    label={t("mirror.field.enabled")}
                    disabled={saving.value}
                  />
                </div>
                {dialogError.value ? (
                  <HkAlert
                    variant="error"
                    message={dialogError.value.message || t("error.description")}
                  />
                ) : null}
              </form>
            ),
            footer: () => (
              <div class="noa-mirror-dialog-footer">
                <HkButton variant="secondary" size="sm" disabled={saving.value} onClick={closeDialog}>
                  {t("common.cancel")}
                </HkButton>
                <HkButton
                  variant="primary"
                  size="sm"
                  loading={saving.value}
                  disabled={!canSubmit.value}
                  onClick={() => void submit()}
                >
                  {submitLabel}
                </HkButton>
              </div>
            ),
          }}
        </HkAdaptiveDialog>
      );
    }

    function renderDeleteModal() {
      const target = deleteTarget.value;
      return (
        <HkModal
          modelValue={deleteOpen.value}
          onUpdate:modelValue={(open: boolean) => {
            if (open) deleteOpen.value = true;
            else closeDelete();
          }}
          title={t("mirror.delete.title")}
          width="30rem"
        >
          {{
            default: () => (
              <div class="noa-stack">
                {deleteError.value ? (
                  <HkAlert
                    variant="error"
                    message={deleteError.value.message || t("error.description")}
                  />
                ) : null}
                <p>{t("mirror.delete.confirm", { name: target?.name ?? "" })}</p>
              </div>
            ),
            footer: () => (
              <div class="noa-mirror-dialog-footer">
                <HkButton variant="secondary" size="sm" disabled={deleting.value} onClick={closeDelete}>
                  {t("common.cancel")}
                </HkButton>
                <HkButton
                  variant="danger"
                  size="sm"
                  loading={deleting.value}
                  disabled={deleting.value || !target}
                  onClick={() => void confirmDelete()}
                >
                  {deleting.value ? t("mirror.delete.deleting") : t("mirror.delete")}
                </HkButton>
              </div>
            ),
          }}
        </HkModal>
      );
    }

    return () => (
      <div class="noa-page">
        {actionError.value ? (
          <HkAlert variant="error" message={actionError.value.message || t("error.description")} />
        ) : null}
        {notice.value ? <HkAlert variant="info" message={notice.value} /> : null}
        <HkAdminTablePage
          title={t("mirror.title")}
          subtitle={t("mirror.subtitle")}
          loading={mirrors.loading.value && mirrors.data.value === null}
          error={hardError.value}
          staleError={staleError.value}
          rows={rows.value}
          columns={columns.value}
          rowKey="name"
          emptyTitle={t("mirror.empty.title")}
          emptyDescription={t(
            canWrite.value ? "mirror.empty.description" : "mirror.empty.reader",
          )}
          v-slots={{
            "cell-name": ({ row }: { row: Record<string, unknown> }) => (
              <span class="noa-mono">{String(row["name"] ?? "")}</span>
            ),
            "cell-upstream": ({ row }: { row: Record<string, unknown> }) => {
              const upstream = String(row["upstream"] ?? "");
              return upstream ? (
                <span class="noa-mono noa-truncate" title={upstream}>
                  {upstream}
                </span>
              ) : (
                "—"
              );
            },
            "cell-branches": ({ row }: { row: Record<string, unknown> }) => (
              <span class="noa-mono">{String(row["branches"] ?? "") || "—"}</span>
            ),
            "cell-lastRun": ({ row }: { row: Record<string, unknown> }) => {
              const lastRunUs = row["lastRunUs"];
              return typeof lastRunUs === "number" && lastRunUs > 0
                ? relativeTime(lastRunUs / 1000)
                : "—";
            },
            "cell-status": ({ row }: { row: Record<string, unknown> }) => {
              const status = String(row["status"] ?? "");
              if (status === "ok") {
                return <HkStatusPill state="ok" label={t("state.success")} />;
              }
              if (status === "error") {
                return <HkStatusPill state="error" label={t("state.failure")} />;
              }
              return <HkStatusPill state="unknown" label={t("state.unknown")} />;
            },
            "cell-actions": ({ row }: { row: Record<string, unknown> }) => {
              const job = find(String(row["name"] ?? ""));
              if (!job || !canWrite.value) return null;
              return (
                <div class="noa-mirror-actions">
                  <HkButton
                    variant="ghost"
                    size="sm"
                    disabled={saving.value || deleting.value}
                    onClick={() => openEdit(job)}
                  >
                    {t("mirror.edit")}
                  </HkButton>
                  <HkButton
                    variant="ghost"
                    size="sm"
                    disabled={running.value !== null || saving.value || deleting.value}
                    onClick={() => {
                      void runNow(job);
                    }}
                  >
                    {t("mirror.run")}
                  </HkButton>
                  {canDelete.value ? (
                    <HkButton
                      variant="ghost"
                      size="sm"
                      disabled={saving.value || deleting.value}
                      onClick={() => openDelete(job)}
                    >
                      {t("mirror.delete")}
                    </HkButton>
                  ) : null}
                </div>
              );
            },
          }}
        />
        {canWrite.value ? (
          <>
            {renderFormDialog()}
            {canDelete.value ? renderDeleteModal() : null}
          </>
        ) : null}
      </div>
    );
  },
});
