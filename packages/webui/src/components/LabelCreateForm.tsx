// The label catalog page's create form: name, one of the shared palette
// swatches and an optional description. It owns only the form fields and the
// one `labels.create` write; on success it clears itself and reports the new
// record so the page reloads the catalog.
//
// The merge-request overview's editor keeps its own inline create form: its
// state is coupled to that request's checkbox set (a new label is selected
// into the working set), while this form serves the catalog page alone.

import { defineComponent, ref } from "vue";

import { HkAlert, HkButton, HkInput } from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { GatewayError } from "@/api/types";
import type { LabelRecord } from "@/bindings";
import { toGatewayError } from "@/composables/useAsyncData";
import { useT } from "@/i18n";

import { LABEL_PALETTE } from "./labels";

export const LabelCreateForm = defineComponent({
  name: "LabelCreateForm",
  emits: {
    created: (_label: LabelRecord) => true,
  },
  setup(_props, { emit }) {
    const { t } = useT();
    const name = ref("");
    const description = ref("");
    const color = ref<string>(LABEL_PALETTE[0]);
    const creating = ref(false);
    const error = ref<GatewayError | null>(null);

    async function create(): Promise<void> {
      const trimmed = name.value.trim();
      if (!trimmed || creating.value) return;
      creating.value = true;
      error.value = null;
      try {
        const created = await gateway.createLabel({
          name: trimmed,
          color: color.value,
          description: description.value.trim() || undefined,
        });
        name.value = "";
        description.value = "";
        color.value = LABEL_PALETTE[0];
        emit("created", created);
      } catch (caught) {
        error.value = toGatewayError(caught);
      } finally {
        creating.value = false;
      }
    }

    return () => (
      <div class="noa-stack">
        {error.value ? (
          <HkAlert
            variant="error"
            message={error.value.message || t("error.description")}
          />
        ) : null}
        <div class="noa-label-create">
          <HkInput
            modelValue={name.value}
            onUpdate:modelValue={(value: string) => {
              name.value = value;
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
              {LABEL_PALETTE.map((swatch) => (
                <button
                  key={swatch}
                  type="button"
                  class="noa-label-swatch"
                  data-color={swatch}
                  data-selected={color.value === swatch ? "" : undefined}
                  aria-label={swatch}
                  aria-pressed={color.value === swatch}
                  title={swatch}
                  style={{ background: swatch }}
                  disabled={creating.value}
                  onClick={() => {
                    color.value = swatch;
                  }}
                />
              ))}
            </div>
          </div>
          <HkInput
            modelValue={description.value}
            onUpdate:modelValue={(value: string) => {
              description.value = value;
            }}
            label={t("mr.labels.create.description")}
            disabled={creating.value}
          />
          <div class="noa-label-create-submit">
            <HkButton
              variant="secondary"
              size="sm"
              loading={creating.value}
              disabled={creating.value || name.value.trim().length === 0}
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
    );
  },
});
