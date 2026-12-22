// The due-date field of the milestone forms: a caption plus hikari's date
// picker (an ISO `YYYY-MM-DD` value, clearable). Shared by the catalog
// page's create form and its edit modal so both speak the same wire.

import { defineComponent, type PropType } from "vue";

import { HkDatePicker } from "@celestia-island/hikari";

import { useT } from "@/i18n";

export const MilestoneDueField = defineComponent({
  name: "MilestoneDueField",
  props: {
    /** The ISO day, or null for no due date. */
    modelValue: { type: String as PropType<string | null>, default: null },
    disabled: { type: Boolean, default: false },
  },
  emits: {
    "update:modelValue": (_value: string | null) => true,
  },
  setup(props, { emit }) {
    const { t } = useT();
    return () => (
      <div class="noa-milestone-due">
        <span class="noa-fact-label">{t("milestones.field.due")}</span>
        <HkDatePicker
          modelValue={props.modelValue}
          placeholder={t("milestones.field.duePlaceholder")}
          disabled={props.disabled}
          clearable
          onUpdate:modelValue={(value: string | null) => {
            emit("update:modelValue", value);
          }}
        />
      </div>
    );
  },
});
