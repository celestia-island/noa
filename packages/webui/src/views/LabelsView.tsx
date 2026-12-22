// The label catalog page (/labels): every label the merge-request overview
// and list draw from, plus the create and delete writes that curate it.
//
// States ride the family PageState anatomy: loading / error / empty. The
// create card sits below the state so an EMPTY catalog can still be filled;
// a reader sees the catalog but no write affordance (the server refuses
// both writes). Deleting opens a confirm modal that names the label, calls
// `labels.delete` (the server cascades every attachment in the same
// transaction) and reloads the catalog.

import { computed, defineComponent, ref } from "vue";

import {
  HkAlert,
  HkButton,
  HkCard,
  HkModal,
  HkPageHeader,
  HkTable,
  type HTableColumn,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { GatewayError } from "@/api/types";
import type { LabelRecord } from "@/bindings";
import { LabelBadge } from "@/components/LabelBadge";
import { LabelCreateForm } from "@/components/LabelCreateForm";
import { labelColor } from "@/components/labels";
import { PageState } from "@/components/PageState";
import { toGatewayError, useAsyncData } from "@/composables/useAsyncData";
import { useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

import "./merge/merge.scss";

interface LabelRow {
  name: string;
  color: string;
  description: string;
}

export default defineComponent({
  name: "LabelsView",
  setup() {
    const { t } = useT();
    const session = useSessionStore();
    // A reader cannot write: the create form and every Delete affordance are
    // hidden rather than left as buttons the server would refuse.
    const readOnly = computed(() => session.identity?.role === "reader");

    const catalog = useAsyncData<LabelRecord[]>(() => gateway.listLabels(), {
      poll: true,
      label: () => t("labels.title"),
    });

    const rows = computed<LabelRow[]>(() =>
      (catalog.data.value ?? []).map((label) => ({
        name: label.name,
        color: label.color,
        description: label.description ?? "",
      })),
    );

    const columns = computed<HTableColumn[]>(() => [
      { key: "color", title: t("labels.col.color"), width: "9rem", copyable: false },
      { key: "name", title: t("labels.col.name"), width: "12rem", copyable: false },
      { key: "description", title: t("labels.col.description"), minWidth: "12rem" },
      // A reader deletes nothing, so the column of delete buttons is not
      // there to be empty.
      ...(readOnly.value
        ? []
        : [{ key: "actions", title: t("labels.col.actions"), width: "7rem", copyable: false }]),
    ]);

    // Delete flow: a row button opens a confirm modal naming the label;
    // confirming calls labels.delete and reloads the catalog.
    const deleteOpen = ref(false);
    const deleteTarget = ref<LabelRecord | null>(null);
    const deleting = ref(false);
    const deleteError = ref<GatewayError | null>(null);

    function openDelete(row: Record<string, unknown>): void {
      deleteError.value = null;
      const description = String(row["description"] ?? "");
      deleteTarget.value = {
        name: String(row["name"] ?? ""),
        color: String(row["color"] ?? ""),
        ...(description ? { description } : {}),
      };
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
      try {
        await gateway.deleteLabel(target.name);
        deleteOpen.value = false;
        await catalog.reload();
      } catch (caught) {
        deleteError.value = toGatewayError(caught);
      } finally {
        deleting.value = false;
      }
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
          title={t("labels.delete.title")}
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
                  <p>{t("labels.delete.confirm", { name: target.name })}</p>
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
                  {deleting.value ? t("labels.delete.deleting") : t("labels.delete")}
                </HkButton>
              </div>
            ),
          }}
        </HkModal>
      );
    }

    return () => (
      <div class="noa-page">
        <HkPageHeader title={t("labels.title")} subtitle={t("labels.subtitle")} />

        <PageState
          loading={catalog.loading.value && catalog.data.value === null}
          error={catalog.error.value}
          empty={catalog.data.value !== null && catalog.data.value.length === 0}
          emptyTitle={t("labels.empty.title")}
          emptyDescription={t(readOnly.value ? "labels.empty.reader" : "labels.empty.description")}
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
                    "cell-color": ({ row }: { row: Record<string, unknown> }) => {
                      const hex = String(row["color"] ?? "");
                      const swatch = labelColor(hex);
                      return (
                        <span class="noa-label-row">
                          <span
                            class="noa-label-row-swatch"
                            style={swatch ? { background: swatch } : undefined}
                            aria-hidden="true"
                          />
                          <span class="noa-mono">{hex}</span>
                        </span>
                      );
                    },
                    "cell-name": ({ row }: { row: Record<string, unknown> }) => {
                      const description = String(row["description"] ?? "");
                      return (
                        <LabelBadge
                          label={{
                            name: String(row["name"] ?? ""),
                            color: String(row["color"] ?? ""),
                            ...(description ? { description } : {}),
                          }}
                          size="sm"
                        />
                      );
                    },
                    "cell-description": ({ row }: { row: Record<string, unknown> }) => {
                      const description = String(row["description"] ?? "");
                      return description ? (
                        <span>{description}</span>
                      ) : (
                        <span class="noa-muted">{t("common.none")}</span>
                      );
                    },
                    "cell-actions": ({ row }: { row: Record<string, unknown> }) =>
                      readOnly.value ? null : (
                        <HkButton
                          variant="ghost"
                          size="sm"
                          onClick={() => openDelete(row)}
                        >
                          {t("labels.delete")}
                        </HkButton>
                      ),
                  }}
                />
              </HkCard>
            ),
          }}
        </PageState>

        {readOnly.value ? null : (
          <HkCard title={t("labels.create.title")}>
            <LabelCreateForm
              onCreated={() => {
                void catalog.reload();
              }}
            />
          </HkCard>
        )}

        {readOnly.value ? null : renderDeleteModal()}
      </div>
    );
  },
});
