// The labels line of a merge request Overview (slice 4a): the request labels
// as coloured badges, and an Edit button opening the catalog editor.
//
// The catalog (`labels.list`) is loaded ONLY when the editor opens, so the
// Overview pays no catalog read while it sits there. The request's own labels
// (`prs.labels.list`) are one read per DETAIL page: the merge-request LIST
// deliberately shows no badges, because a per-row read would be N+1 and the
// server has no bulk label method.
//
// A badge paints the catalog colour as its background and DERIVES the text
// colour from that hex's luminance (WCAG weights), so contrast stays readable
// in the dark theme instead of trusting the page foreground on every fill. A
// malformed colour is never injected into CSS: it falls back to the default
// badge variant.
//
// Editing: checkboxes over the catalog (an empty catalog shows a hint line),
// plus a small inline create form (name, a fixed eight-colour palette,
// optional description). Saving replaces the whole set through
// `prs.labels.set` and adopts the stored labels from the answer (sorted and
// canonical, so no second read is needed); a failure keeps the modal open
// with the error inside it and the Overview badges unchanged. Creating calls
// `labels.create`, re-lists the catalog so the new label joins the checkbox
// list, and selects it.

import { computed, defineComponent, ref, watch } from "vue";

import {
  HkAlert,
  HkBadge,
  HkButton,
  HkCheckbox,
  HkInput,
  HkModal,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { GatewayError } from "@/api/types";
import type { LabelRecord } from "@/bindings";
import { toGatewayError, useAsyncData } from "@/composables/useAsyncData";
import { useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

import "./merge.scss";

/** The eight colours the inline create form offers; one is always selected. */
export const LABEL_PALETTE = [
  "#2563eb",
  "#059669",
  "#d97706",
  "#dc2626",
  "#7c3aed",
  "#db2777",
  "#0891b2",
  "#64748b",
] as const;

const HEX_COLOR = /^#[0-9a-f]{6}$/i;

/** The badge background for a catalog colour: the hex when it is a valid
 *  `#rrggbb`, else null (the default variant paints instead). */
export function labelColor(color: string): string | null {
  return HEX_COLOR.test(color) ? color : null;
}

const INK = "#111827";

function channelLuminance(color: string): number {
  const channels = [1, 3, 5].map((at) => {
    const channel = parseInt(color.slice(at, at + 2), 16) / 255;
    return channel <= 0.03928 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * (channels[0] ?? 0) + 0.7152 * (channels[1] ?? 0) + 0.0722 * (channels[2] ?? 0);
}

function contrastRatio(a: number, b: number): number {
  const lighter = Math.max(a, b);
  const darker = Math.min(a, b);
  return (lighter + 0.05) / (darker + 0.05);
}

/** Readable text for a coloured background: pick whichever of white and the
 *  dark ink actually has the HIGHER WCAG contrast ratio against the fill
 *  (a fixed luminance threshold left mid-tone palette colours below 4.5:1). */
export function contrastText(color: string): string {
  const fill = channelLuminance(color);
  const white = contrastRatio(1, fill);
  const ink = contrastRatio(channelLuminance(INK), fill);
  return ink > white ? INK : "#ffffff";
}

export const MrLabels = defineComponent({
  name: "MrLabels",
  props: {
    /** The merge request number whose labels this line shows. */
    number: { type: Number, required: true },
  },
  setup(props) {
    const { t } = useT();
    const session = useSessionStore();
    // The role the server granted this credential: a reader writes nothing,
    // so the editor affordance is not shown (the server would refuse it).
    const readOnly = computed(() => session.identity?.role === "reader");

    const labels = useAsyncData<LabelRecord[]>(
      () => gateway.listPrLabels(props.number),
      { poll: false },
    );
    const catalog = useAsyncData<LabelRecord[]>(() => gateway.listLabels(), {
      poll: false,
      immediate: false,
    });

    const editorOpen = ref(false);
    const selected = ref<Set<string>>(new Set());
    const saving = ref(false);
    const creating = ref(false);
    const modalError = ref<GatewayError | null>(null);
    const createName = ref("");
    const createDescription = ref("");
    const selectedColor = ref<string>(LABEL_PALETTE[0]);

    function closeEditor(): void {
      if (saving.value || creating.value) return;
      editorOpen.value = false;
    }

    const editorReady = ref(false);

    async function openEditor(): Promise<void> {
      modalError.value = null;
      editorReady.value = false;
      selected.value = new Set();
      createName.value = "";
      createDescription.value = "";
      selectedColor.value = LABEL_PALETTE[0];
      editorOpen.value = true;
      // Both the catalog AND the request's own labels can change while the
      // page sits open (another tab, a label deleted). Re-read both on open
      // and seed the checklist from FRESH answers, so a save never starts
      // from a stale set and a label the catalog lost is not sent back.
      await Promise.all([catalog.reload(), labels.reload()]);
      // `reload()` keeps the previous data and reports the failure in
      // `error`: a failed read must not seed the checklist from a stale
      // page answer (a save would drop what the other lane knew).
      const failed = catalog.error.value ?? labels.error.value;
      if (failed) {
        modalError.value = failed;
        selected.value = new Set();
        editorReady.value = false;
        return;
      }
      const known = new Set((catalog.data.value ?? []).map((label) => label.name));
      selected.value = new Set(
        (labels.data.value ?? [])
          .map((label) => label.name)
          .filter((name) => known.has(name)),
      );
      editorReady.value = true;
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
        const next = await gateway.setPrLabels(props.number, [...selected.value].sort());
        // Adopt the server's answer: sorted, canonical, the stored set.
        labels.data.value = next;
        editorOpen.value = false;
      } catch (error) {
        modalError.value = toGatewayError(error);
      } finally {
        saving.value = false;
      }
    }

    async function create(): Promise<void> {
      const name = createName.value.trim();
      if (!name || creating.value) return;
      creating.value = true;
      modalError.value = null;
      try {
        const created = await gateway.createLabel({
          name,
          color: selectedColor.value,
          description: createDescription.value.trim() || undefined,
        });
        await catalog.reload();
        const next = new Set(selected.value);
        next.add(created.name);
        selected.value = next;
        createName.value = "";
        createDescription.value = "";
      } catch (error) {
        modalError.value = toGatewayError(error);
      } finally {
        creating.value = false;
      }
    }

    // A different request is a different set of labels; the editor closes.
    watch(
      () => props.number,
      () => {
        editorOpen.value = false;
        modalError.value = null;
        void labels.reload();
      },
    );

    function renderBadge(label: LabelRecord) {
      const color = labelColor(label.color);
      return color ? (
        <HkBadge
          key={label.name}
          size="sm"
          bgColor={color}
          color={contrastText(color)}
          borderColor={color}
        >
          {label.name}
        </HkBadge>
      ) : (
        <HkBadge key={label.name} size="sm">
          {label.name}
        </HkBadge>
      );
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
          title={t("mr.labels.editor.title")}
          width="32rem"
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
                  <p class="noa-muted">{t("mr.labels.loadError")}</p>
                ) : catalog.loading.value && items === null ? (
                  <p class="noa-muted">{t("common.loading")}</p>
                ) : items && items.length > 0 ? (
                  <div class="noa-label-options">
                    {items.map((label) => (
                      <div class="noa-label-option" data-label={label.name} key={label.name}>
                        {/* The badge inside the checkbox reaches its
                            <label>, giving the input the label name as its
                            accessible name (HkCheckbox has no aria passthrough). */}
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
                  <p class="noa-muted">{t("mr.labels.editor.empty")}</p>
                )}
                <div class="noa-label-create">
                  <HkInput
                    modelValue={createName.value}
                    onUpdate:modelValue={(value: string) => {
                      createName.value = value;
                    }}
                    label={t("mr.labels.create.name")}
                    placeholder={t("mr.labels.create.namePlaceholder")}
                    disabled={creating.value}
                  />
                  <div class="noa-label-color-field">
                    <span class="noa-fact-label">{t("mr.labels.create.color")}</span>
                    <div
                      class="noa-label-swatches"
                      role="group"
                      aria-label={t("mr.labels.create.color")}
                    >
                      {LABEL_PALETTE.map((color) => (
                        <button
                          key={color}
                          type="button"
                          class="noa-label-swatch"
                          data-color={color}
                          data-selected={selectedColor.value === color ? "" : undefined}
                          aria-label={color}
                          aria-pressed={selectedColor.value === color}
                          title={color}
                          style={{ background: color }}
                          disabled={creating.value}
                          onClick={() => {
                            selectedColor.value = color;
                          }}
                        />
                      ))}
                    </div>
                  </div>
                  <HkInput
                    modelValue={createDescription.value}
                    onUpdate:modelValue={(value: string) => {
                      createDescription.value = value;
                    }}
                    label={t("mr.labels.create.description")}
                    disabled={creating.value}
                  />
                  <div class="noa-label-create-submit">
                    <HkButton
                      variant="secondary"
                      size="sm"
                      loading={creating.value}
                      disabled={
                        creating.value || saving.value || createName.value.trim().length === 0
                      }
                      onClick={() => {
                        void create();
                      }}
                    >
                      {creating.value
                        ? t("mr.labels.create.creating")
                        : t("mr.labels.create.submit")}
                    </HkButton>
                  </div>
                </div>
              </div>
            ),
            footer: () => (
              <div class="noa-merge-dialog-footer">
                <HkButton
                  variant="secondary"
                  size="sm"
                  disabled={saving.value || creating.value}
                  onClick={closeEditor}
                >
                  {t("common.cancel")}
                </HkButton>
                <HkButton
                  variant="primary"
                  size="sm"
                  loading={saving.value}
                  disabled={saving.value || creating.value || !editorReady.value}
                  onClick={() => {
                    void save();
                  }}
                >
                  {saving.value ? t("mr.labels.editor.saving") : t("mr.labels.editor.save")}
                </HkButton>
              </div>
            ),
          }}
        </HkModal>
      );
    }

    return () => {
      const list = labels.data.value;
      return (
        <div class="noa-labels">
          <div class="noa-labels-line">
            <span class="noa-fact-label">{t("mr.labels.title")}</span>
            <div class="noa-labels-badges">{(list ?? []).map(renderBadge)}</div>
            {labels.error.value && list === null ? (
              <span class="noa-muted">{t("mr.labels.loadError")}</span>
            ) : null}
            {readOnly.value ? null : (
              <HkButton variant="ghost" size="sm" onClick={() => void openEditor()}>
                {t("mr.labels.edit")}
              </HkButton>
            )}
          </div>
          {readOnly.value ? null : renderEditor()}
        </div>
      );
    };
  },
});
