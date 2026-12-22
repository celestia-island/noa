// The milestone catalog page's create form: name, title, an optional
// description and an optional due date. It owns only the form fields and the
// one `milestones.create` write; on success it clears itself and reports the
// new record so the page reloads the catalog.

import { defineComponent, ref } from "vue";

import { HkAlert, HkButton, HkInput } from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { GatewayError } from "@/api/types";
import type { MilestoneRecord } from "@/bindings";
import { toGatewayError } from "@/composables/useAsyncData";
import { useT } from "@/i18n";

import { dueDateToUs } from "./milestones";
import { MilestoneDueField } from "./MilestoneDueField";

export const MilestoneCreateForm = defineComponent({
  name: "MilestoneCreateForm",
  emits: {
    created: (_milestone: MilestoneRecord) => true,
  },
  setup(_props, { emit }) {
    const { t } = useT();
    const name = ref("");
    const title = ref("");
    const description = ref("");
    const due = ref<string | null>(null);
    const creating = ref(false);
    const error = ref<GatewayError | null>(null);

    const canSubmit = () => name.value.trim().length > 0 && title.value.trim().length > 0;

    async function create(): Promise<void> {
      if (!canSubmit() || creating.value) return;
      creating.value = true;
      error.value = null;
      try {
        const created = await gateway.createMilestone({
          name: name.value.trim(),
          title: title.value.trim(),
          description: description.value.trim() || undefined,
          due_us: due.value === null ? null : dueDateToUs(due.value),
        });
        name.value = "";
        title.value = "";
        description.value = "";
        due.value = null;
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
          <HkAlert variant="error" message={error.value.message || t("error.description")} />
        ) : null}
        <div class="noa-milestone-form">
          <HkInput
            modelValue={name.value}
            onUpdate:modelValue={(value: string) => {
              name.value = value;
            }}
            label={t("milestones.field.name")}
            placeholder={t("milestones.field.namePlaceholder")}
            disabled={creating.value}
          />
          <HkInput
            modelValue={title.value}
            onUpdate:modelValue={(value: string) => {
              title.value = value;
            }}
            label={t("milestones.field.title")}
            placeholder={t("milestones.field.titlePlaceholder")}
            disabled={creating.value}
          />
          <HkInput
            modelValue={description.value}
            onUpdate:modelValue={(value: string) => {
              description.value = value;
            }}
            label={t("milestones.field.description")}
            disabled={creating.value}
          />
          <MilestoneDueField
            modelValue={due.value}
            disabled={creating.value}
            onUpdate:modelValue={(value: string | null) => {
              due.value = value;
            }}
          />
          <div class="noa-milestone-form-submit">
            <HkButton
              variant="secondary"
              size="sm"
              loading={creating.value}
              disabled={creating.value || !canSubmit()}
              onClick={() => {
                void create();
              }}
            >
              {creating.value ? t("milestones.create.creating") : t("milestones.create.submit")}
            </HkButton>
          </div>
        </div>
      </div>
    );
  },
});
