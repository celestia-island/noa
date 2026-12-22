// The labels line of an issue's detail page (slice 4e): the issue's labels
// as coloured badges, and an Edit button opening the catalog checklist.
//
// The catalog (labels.list) is loaded ONLY when the editor opens. The
// issue's own labels arrive with issues.get; opening the editor re-reads
// BOTH the catalog and the issue (issues.get) so a save never starts from
// a stale page answer, and drops any stale selection whose label left the
// catalog. Saving replaces the whole set through issues.labels.set and
// hands the stored labels to the parent (which adopts them into its lane).
// A reader writes nothing: the Edit affordance and the modal are hidden.

import { computed, defineComponent, ref, watch, type PropType } from "vue";

import { HkAlert, HkButton, HkCheckbox, HkModal } from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { GatewayError } from "@/api/types";
import type { LabelRecord } from "@/bindings";
import { LabelBadge } from "@/components/LabelBadge";
import { toGatewayError, useAsyncData } from "@/composables/useAsyncData";
import { useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

import "./issues.scss";

export const IssueLabels = defineComponent({
  name: "IssueLabels",
  props: {
    /** The issue number whose labels this line shows and edits. */
    number: { type: Number, required: true },
    /** The issue's labels, as issues.get answered them. */
    labels: { type: Array as PropType<LabelRecord[]>, required: true },
  },
  emits: {
    /** The stored labels after a successful issues.labels.set. */
    labelsChanged: (labels: LabelRecord[]) => true,
  },
  setup(props, { emit }) {
    const { t } = useT();
    const session = useSessionStore();
    const readOnly = computed(() => session.identity?.role === "reader");

    const catalog = useAsyncData<LabelRecord[]>(() => gateway.listLabels(), {
      poll: false,
      immediate: false,
    });

    const editorOpen = ref(false);
    const selected = ref<Set<string>>(new Set());
    const saving = ref(false);
    const modalError = ref<GatewayError | null>(null);
    const editorReady = ref(false);

    function closeEditor(): void {
      if (saving.value) return;
      editorOpen.value = false;
    }

    async function openEditor(): Promise<void> {
      modalError.value = null;
      editorReady.value = false;
      selected.value = new Set();
      editorOpen.value = true;
      try {
        // Re-read both the issue's labels and the catalog on open: a stale
        // seed would drop a label someone else attached or send a name the
        // catalog no longer holds.
        // Start BOTH reads, then await BOTH: waiting only on the catalog
        // would leave a rejected issue read unhandled when the catalog
        // itself failed.
        const freshIssue = gateway.getIssue(props.number);
        await Promise.allSettled([catalog.reload(), freshIssue]);
        const fresh = await freshIssue;
        if (catalog.error.value) {
          modalError.value = catalog.error.value;
          return;
        }
        const known = new Set((catalog.data.value ?? []).map((label) => label.name));
        selected.value = new Set(
          (fresh.labels ?? [])
            .map((label) => label.name)
            .filter((name) => known.has(name)),
        );
        editorReady.value = true;
      } catch (error) {
        modalError.value = toGatewayError(error);
      }
    }

    function toggle(name: string, checked: boolean): void {
      const next = new Set(selected.value);
      if (checked) next.add(name);
      else next.delete(name);
      selected.value = next;
    }

    async function save(): Promise<void> {
      if (saving.value || !editorReady.value) return;
      saving.value = true;
      modalError.value = null;
      try {
        const next = await gateway.setIssueLabels(props.number, [...selected.value].sort());
        emit("labelsChanged", next);
        editorOpen.value = false;
      } catch (error) {
        modalError.value = toGatewayError(error);
      } finally {
        saving.value = false;
      }
    }

    watch(
      () => props.number,
      () => {
        editorOpen.value = false;
        modalError.value = null;
      },
    );

    function renderBadge(label: LabelRecord) {
      return <LabelBadge key={label.name} label={label} size="sm" />;
    }

    function renderEditor() {
      const items = catalog.data.value;
      return (
        <HkModal
          modelValue={editorOpen.value}
          onUpdate:modelValue={(open: boolean) => {
            if (!open) closeEditor();
            else editorOpen.value = true;
          }}
          title={t("issues.labels.editor.title")}
          width="28rem"
        >
          {{
            default: () => (
              <div class="noa-stack">
                {modalError.value ? (
                  <HkAlert
                    variant="error"
                    message={modalError.value.message || t("error.description")}
                  />
                ) : null}
                {catalog.error.value ? (
                  <p class="noa-muted">{t("issues.labels.loadError")}</p>
                ) : catalog.loading.value && items === null ? (
                  <p class="noa-muted">{t("common.loading")}</p>
                ) : items && items.length > 0 ? (
                  <div class="noa-issue-label-options">
                    {items.map((label) => (
                      <div class="noa-issue-label-option" data-label={label.name} key={label.name}>
                        <HkCheckbox
                          modelValue={selected.value.has(label.name)}
                          onUpdate:modelValue={(checked: boolean) => {
                            toggle(label.name, checked);
                          }}
                          size="sm"
                        >
                          {renderBadge(label)}
                        </HkCheckbox>
                        {label.description ? (
                          <span class="noa-muted">{label.description}</span>
                        ) : null}
                      </div>
                    ))}
                  </div>
                ) : (
                  <p class="noa-muted">{t("issues.labels.editor.empty")}</p>
                )}
              </div>
            ),
            footer: () => (
              <div class="noa-issue-dialog-footer">
                <HkButton
                  variant="secondary"
                  size="sm"
                  disabled={saving.value}
                  onClick={closeEditor}
                >
                  {t("common.cancel")}
                </HkButton>
                <HkButton
                  variant="primary"
                  size="sm"
                  loading={saving.value}
                  disabled={saving.value || !editorReady.value}
                  onClick={() => {
                    void save();
                  }}
                >
                  {saving.value ? t("issues.labels.editor.saving") : t("issues.labels.editor.save")}
                </HkButton>
              </div>
            ),
          }}
        </HkModal>
      );
    }

    return () => (
      <div class="noa-issue-labels">
        <div class="noa-issue-labels-line">
          <span class="noa-fact-label">{t("issues.labels.title")}</span>
          {props.labels.length > 0 ? (
            <div class="noa-issue-labels-badges">{props.labels.map(renderBadge)}</div>
          ) : (
            <span class="noa-muted">{t("issues.labels.none")}</span>
          )}
          {readOnly.value ? null : (
            <HkButton variant="ghost" size="sm" onClick={() => void openEditor()}>
              {t("issues.labels.edit")}
            </HkButton>
          )}
        </div>
        {readOnly.value ? null : renderEditor()}
      </div>
    );
  },
});
