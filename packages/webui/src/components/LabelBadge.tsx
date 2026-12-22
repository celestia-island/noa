// One catalog label as a coloured badge, shared by every surface that paints
// labels (the merge-request overview, the list's Labels column and the
// catalog page). The colour and contrast rules live in ./labels; a malformed
// catalog hex falls back to the default badge variant instead of reaching CSS.

import { defineComponent, type PropType } from "vue";

import { HkBadge } from "@celestia-island/hikari";

import type { LabelRecord } from "@/bindings";

import { contrastText, labelColor } from "./labels";

export const LabelBadge = defineComponent({
  name: "LabelBadge",
  props: {
    label: { type: Object as PropType<LabelRecord>, required: true },
    size: { type: String as PropType<"sm" | "md">, default: "sm" },
  },
  setup(props) {
    return () => {
      const label = props.label;
      const color = labelColor(label.color);
      return color ? (
        <HkBadge
          size={props.size}
          bgColor={color}
          color={contrastText(color)}
          borderColor={color}
        >
          {label.name}
        </HkBadge>
      ) : (
        <HkBadge size={props.size}>{label.name}</HkBadge>
      );
    };
  },
});
