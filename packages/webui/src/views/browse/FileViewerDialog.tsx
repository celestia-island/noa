// One file's content, in a page-scoped viewer.
//
// Both browse surfaces (a merge request's changed file, a snapshot tree's
// file) need the same dialog: a title that IS the path, one of five bodies,
// and the family's close affordance. The RESOLUTION differs per surface (the
// change view walks snapshot -> tree -> blob, the tree browser already has
// the blob id), so this component stays presentational: the owner hands it a
// state and gets a retry event back when the read failed.

import { defineComponent, type PropType } from "vue";

import { HkAdaptiveDialog, HkButton } from "@celestia-island/hikari";

import type { GatewayError } from "@/api/types";
import { PageState } from "@/components/PageState";
import { useT } from "@/i18n";

import "./browse.scss";

export type FileViewerState =
  | { kind: "loading" }
  | { kind: "error"; error: GatewayError }
  | { kind: "deleted" }
  | { kind: "unavailable" }
  | { kind: "ready"; text: string };

export const FileViewerDialog = defineComponent({
  name: "FileViewerDialog",
  props: {
    modelValue: { type: Boolean, required: true },
    /** The path, shown as the dialog's title (a file is identified by it). */
    path: { type: String, default: "" },
    state: { type: Object as PropType<FileViewerState>, required: true },
  },
  emits: {
    "update:modelValue": (_open: boolean) => true,
    retry: () => true,
  },
  setup(props, { emit }) {
    const { t } = useT();

    function close(): void {
      emit("update:modelValue", false);
    }

    function body() {
      const state = props.state;
      switch (state.kind) {
        case "ready":
          // A file is shown VERBATIM: the plain-text measure, never rendered
          // markdown (the view's own rule makes it monospace and scrollable).
          return <pre class="noa-file-view noa-prose noa-prose-plain">{state.text}</pre>;
        case "loading":
          return <p class="noa-muted">{t("common.loading")}</p>;
        case "error":
          return (
            <PageState error={state.error} onRetry={() => emit("retry")} />
          );
        case "deleted":
          return <p class="noa-muted">{t("files.removed")}</p>;
        case "unavailable":
          return <p class="noa-muted">{t("files.binaryOrTooLarge")}</p>;
      }
    }

    return () => (
      <HkAdaptiveDialog
        modelValue={props.modelValue}
        onUpdate:modelValue={(open: boolean) => emit("update:modelValue", open)}
        title={props.path}
        width="52rem"
      >
        {{
          default: () => body(),
          footer: () => (
            <div class="noa-file-viewer-footer">
              <HkButton variant="secondary" size="sm" onClick={close}>
                {t("common.close")}
              </HkButton>
            </div>
          ),
        }}
      </HkAdaptiveDialog>
    );
  },
});
