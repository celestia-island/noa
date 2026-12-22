// The milestone catalog page (/milestones): every milestone a merge
// request can target, plus the writes that curate it.
//
// States ride the family PageState anatomy: loading / error / empty. The
// create card sits below the state so an EMPTY catalog can still be filled;
// a reader sees the catalog but no write affordance (the server refuses
// every write). Per row: Close / Reopen (`milestones.update` with only the
// state), Edit (title / description / due date in a modal; an emptied
// description or due date is sent as an explicit null, which the server
// reads as "clear"), and Delete behind a confirm modal that names the
// milestone. The server cascades a delete -- every request naming the
// milestone has it cleared in the same transaction -- and reports how many
// it cleared; when that count is non-zero the page says so after the fact.
//
// Request counts per milestone are deliberately NOT shown: the list is
// paginated and filtered per milestone, so an honest count would cost one
// `prs.list` read per row (N+1), and a count off one page would be a lie.

import { computed, defineComponent, ref } from "vue";

import {
  HkAlert,
  HkButton,
  HkCard,
  HkInput,
  HkModal,
  HkPageHeader,
  HkStatusPill,
  HkTable,
  type HTableColumn,
  type PillState,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { GatewayError } from "@/api/types";
import type { MilestoneRecord } from "@/bindings";
import { MilestoneCreateForm } from "@/components/MilestoneCreateForm";
import { MilestoneDueField } from "@/components/MilestoneDueField";
import { dueDateToUs, dueLabel, dueUsToDate } from "@/components/milestones";
import { PageState } from "@/components/PageState";
import { toGatewayError, useAsyncData } from "@/composables/useAsyncData";
import { useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

import "./merge/merge.scss";

interface MilestoneRow {
  name: string;
  title: string;
  description: string;
  /** Localized due day; "" when none. */
  due: string;
  state: "open" | "closed";
}

function statePill(state: string): PillState {
  return state === "open" ? "ok" : "unknown";
}

export default defineComponent({
  name: "MilestonesView",
  setup() {
    const { t } = useT();
    const session = useSessionStore();
    // A reader cannot write: the create form and every row control are
    // hidden rather than left as buttons the server would refuse.
    const readOnly = computed(() => session.identity?.role === "reader");

    const catalog = useAsyncData<MilestoneRecord[]>(() => gateway.listMilestones(), {
      poll: true,
      label: () => t("milestones.title"),
    });

    const rows = computed<MilestoneRow[]>(() =>
      (catalog.data.value ?? []).map((milestone) => ({
        name: milestone.name,
        title: milestone.title,
        description: milestone.description ?? "",
        due: dueLabel(milestone.due_us),
        state: milestone.state,
      })),
    );

    const columns = computed<HTableColumn[]>(() => [
      { key: "title", title: t("milestones.col.title"), minWidth: "12rem", copyable: false },
      { key: "name", title: t("milestones.col.name"), width: "11rem", copyable: true },
      { key: "due", title: t("milestones.col.due"), width: "10rem", copyable: false },
      { key: "state", title: t("milestones.col.state"), width: "8rem", copyable: false },
      // A reader changes nothing, so the column of controls is not there
      // to be empty.
      ...(readOnly.value
        ? []
        : [{ key: "actions", title: t("milestones.col.actions"), width: "16rem", copyable: false }]),
    ]);

    function find(name: string): MilestoneRecord | null {
      return catalog.data.value?.find((milestone) => milestone.name === name) ?? null;
    }

    // ── row writes: a failure surfaces as a page-level banner and the
    //    table keeps the rows it has ───────────────────────────────────
    const busy = ref<string | null>(null);
    const actionError = ref<GatewayError | null>(null);
    const notice = ref("");

    async function setState(milestone: MilestoneRecord, state: "open" | "closed"): Promise<void> {
      if (busy.value) return;
      busy.value = milestone.name;
      actionError.value = null;
      notice.value = "";
      try {
        await gateway.updateMilestone(milestone.name, { state });
        await catalog.reload();
      } catch (caught) {
        actionError.value = toGatewayError(caught);
      } finally {
        busy.value = null;
      }
    }

    // ── edit flow: a modal over title / description / due date ──────────
    const editOpen = ref(false);
    const editTarget = ref<MilestoneRecord | null>(null);
    const editTitle = ref("");
    const editDescription = ref("");
    const editDue = ref<string | null>(null);
    const editError = ref<GatewayError | null>(null);

    function openEdit(milestone: MilestoneRecord): void {
      editError.value = null;
      editTarget.value = milestone;
      editTitle.value = milestone.title;
      editDescription.value = milestone.description ?? "";
      editDue.value = dueUsToDate(milestone.due_us);
      editOpen.value = true;
    }

    function closeEdit(): void {
      if (busy.value) return;
      editOpen.value = false;
    }

    async function saveEdit(): Promise<void> {
      const target = editTarget.value;
      if (!target || busy.value || editTitle.value.trim().length === 0) return;
      busy.value = target.name;
      editError.value = null;
      notice.value = "";
      try {
        // Only the edited fields ride the request; an emptied description
        // or due date is an explicit null, which the server reads as
        // "clear" (an absent member would keep the stored value).
        await gateway.updateMilestone(target.name, {
          title: editTitle.value.trim(),
          description: editDescription.value.trim() || null,
          due_us: editDue.value === null ? null : dueDateToUs(editDue.value),
        });
        editOpen.value = false;
        await catalog.reload();
      } catch (caught) {
        editError.value = toGatewayError(caught);
      } finally {
        busy.value = null;
      }
    }

    // ── delete flow: a row button opens a confirm naming the milestone;
    //    confirming calls milestones.delete and reloads the catalog ──────
    const deleteOpen = ref(false);
    const deleteTarget = ref<MilestoneRecord | null>(null);
    const deleting = ref(false);
    const deleteError = ref<GatewayError | null>(null);

    function openDelete(milestone: MilestoneRecord): void {
      deleteError.value = null;
      deleteTarget.value = milestone;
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
      try {
        const result = await gateway.deleteMilestone(target.name);
        deleteOpen.value = false;
        // The server says how many requests it cleared; say so when any.
        if (result?.cleared_requests) {
          notice.value = t("milestones.delete.cleared", {
            title: target.title,
            count: result.cleared_requests,
          });
        }
        await catalog.reload();
      } catch (caught) {
        deleteError.value = toGatewayError(caught);
      } finally {
        deleting.value = false;
      }
    }

    function renderEditModal() {
      const target = editTarget.value;
      const saving = busy.value !== null;
      return (
        <HkModal
          modelValue={editOpen.value}
          onUpdate:modelValue={(open: boolean) => {
            if (open) editOpen.value = true;
            else closeEdit();
          }}
          title={t("milestones.edit.title")}
          width="32rem"
        >
          {{
            default: () => (
              <div class="noa-stack">
                {editError.value ? (
                  <HkAlert variant="error" message={editError.value.message || t("error.description")} />
                ) : null}
                <p class="noa-muted noa-mono">{target?.name ?? ""}</p>
                <HkInput
                  modelValue={editTitle.value}
                  onUpdate:modelValue={(value: string) => {
                    editTitle.value = value;
                  }}
                  label={t("milestones.field.title")}
                  disabled={saving}
                />
                <HkInput
                  modelValue={editDescription.value}
                  onUpdate:modelValue={(value: string) => {
                    editDescription.value = value;
                  }}
                  label={t("milestones.field.description")}
                  disabled={saving}
                />
                <MilestoneDueField
                  modelValue={editDue.value}
                  disabled={saving}
                  onUpdate:modelValue={(value: string | null) => {
                    editDue.value = value;
                  }}
                />
              </div>
            ),
            footer: () => (
              <div class="noa-merge-dialog-footer">
                <HkButton variant="secondary" size="sm" disabled={saving} onClick={closeEdit}>
                  {t("common.cancel")}
                </HkButton>
                <HkButton
                  variant="primary"
                  size="sm"
                  loading={saving}
                  disabled={saving || editTitle.value.trim().length === 0}
                  onClick={() => {
                    void saveEdit();
                  }}
                >
                  {saving ? t("milestones.edit.saving") : t("milestones.edit.save")}
                </HkButton>
              </div>
            ),
          }}
        </HkModal>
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
          title={t("milestones.delete.title")}
          width="28rem"
        >
          {{
            default: () =>
              target ? (
                <div class="noa-stack">
                  {deleteError.value ? (
                    <HkAlert
                      variant="error"
                      message={deleteError.value.message || t("error.description")}
                    />
                  ) : null}
                  <p>
                    {t("milestones.delete.confirm", { title: target.title, name: target.name })}
                  </p>
                </div>
              ) : null,
            footer: () => (
              <div class="noa-merge-dialog-footer">
                <HkButton
                  variant="secondary"
                  size="sm"
                  disabled={deleting.value}
                  onClick={closeDelete}
                >
                  {t("common.cancel")}
                </HkButton>
                <HkButton
                  variant="danger"
                  size="sm"
                  loading={deleting.value}
                  disabled={deleting.value || !target}
                  onClick={() => {
                    void confirmDelete();
                  }}
                >
                  {deleting.value ? t("milestones.delete.deleting") : t("milestones.delete")}
                </HkButton>
              </div>
            ),
          }}
        </HkModal>
      );
    }

    return () => (
      <div class="noa-page">
        <HkPageHeader title={t("milestones.title")} subtitle={t("milestones.subtitle")} />

        {actionError.value ? (
          <HkAlert variant="error" message={actionError.value.message || t("error.description")} />
        ) : null}
        {notice.value ? <HkAlert variant="info" message={notice.value} /> : null}

        <PageState
          loading={catalog.loading.value && catalog.data.value === null}
          error={catalog.error.value}
          empty={catalog.data.value !== null && catalog.data.value.length === 0}
          emptyTitle={t("milestones.empty.title")}
          emptyDescription={t(
            readOnly.value ? "milestones.empty.reader" : "milestones.empty.description",
          )}
          onRetry={() => void catalog.reload()}
        >
          {{
            default: () => (
              <HkCard>
                <HkTable
                  columns={columns.value}
                  rows={rows.value}
                  rowKey="name"
                  v-slots={{
                    "cell-title": ({ row }: { row: Record<string, unknown> }) => (
                      <div class="noa-milestone-cell">
                        <span class="noa-truncate">{String(row["title"] ?? "")}</span>
                        {row["description"] ? (
                          <span class="noa-muted noa-truncate">{String(row["description"])}</span>
                        ) : null}
                      </div>
                    ),
                    "cell-name": ({ row }: { row: Record<string, unknown> }) => (
                      <span class="noa-mono">{String(row["name"] ?? "")}</span>
                    ),
                    "cell-due": ({ row }: { row: Record<string, unknown> }) => {
                      const due = String(row["due"] ?? "");
                      return due ? (
                        <span>{due}</span>
                      ) : (
                        <span class="noa-muted">{t("common.none")}</span>
                      );
                    },
                    "cell-state": ({ row }: { row: Record<string, unknown> }) => {
                      const state = String(row["state"] ?? "");
                      return (
                        <HkStatusPill
                          state={statePill(state)}
                          label={state === "open" ? t("state.open") : t("state.closed")}
                        />
                      );
                    },
                    "cell-actions": ({ row }: { row: Record<string, unknown> }) => {
                      const milestone = find(String(row["name"] ?? ""));
                      if (readOnly.value || !milestone) return null;
                      const closed = milestone.state === "closed";
                      return (
                        <div class="noa-milestone-actions">
                          <HkButton
                            variant="ghost"
                            size="sm"
                            disabled={busy.value !== null}
                            onClick={() => {
                              void setState(milestone, closed ? "open" : "closed");
                            }}
                          >
                            {closed ? t("milestones.reopen") : t("milestones.close")}
                          </HkButton>
                          <HkButton
                            variant="ghost"
                            size="sm"
                            disabled={busy.value !== null}
                            onClick={() => openEdit(milestone)}
                          >
                            {t("milestones.edit")}
                          </HkButton>
                          <HkButton
                            variant="ghost"
                            size="sm"
                            disabled={busy.value !== null}
                            onClick={() => openDelete(milestone)}
                          >
                            {t("milestones.delete")}
                          </HkButton>
                        </div>
                      );
                    },
                  }}
                />
              </HkCard>
            ),
          }}
        </PageState>

        {readOnly.value ? null : (
          <HkCard title={t("milestones.create.title")}>
            <MilestoneCreateForm
              onCreated={() => {
                void catalog.reload();
              }}
            />
          </HkCard>
        )}

        {readOnly.value ? null : (
          <>
            {renderEditModal()}
            {renderDeleteModal()}
          </>
        )}
      </div>
    );
  },
});
