// The body of the ONE inline diff panel the merge request's Changes tab and
// its Commits tab (an expanded commit) open under a file: hikari's own
// `HkDiffViewer` over the server's hunks, or the verdict that stands in their
// place -- binary, a gitlink pair, too large, unchanged -- and the loading /
// failed reads. It renders a state; the owner that read it retries.

import { defineComponent, type PropType } from "vue";

import { HkDiffViewer, HkSkeleton, languageForPath } from "@celestia-island/hikari";

import { PageState } from "@/components/PageState";
import { useT } from "@/i18n";

import { toUnifiedDiff, type PanelState } from "./diffFormat";

export const DiffPanelBody = defineComponent({
  name: "DiffPanelBody",
  props: {
    /** The open file's panel: its state as the owner read it. */
    state: { type: Object as PropType<PanelState>, required: true },
    /** The open file's full path (its language, by extension). */
    path: { type: String, required: true },
  },
  emits: { retry: () => true },
  setup(props, { emit }) {
    const { t } = useT();
    return () => {
      const state = props.state;
      switch (state.kind) {
        case "closed":
          return null;
        case "loading":
          return (
            <div class="noa-diff-skeleton" role="status" aria-label={t("mr.changes.diff.loading")}>
              <HkSkeleton height="0.9rem" />
              <HkSkeleton height="0.9rem" width="72%" />
              <HkSkeleton height="0.9rem" width="45%" />
            </div>
          );
        case "error":
          return <PageState error={state.error} onRetry={() => emit("retry")} />;
        case "deleted":
          return <p class="noa-muted">{t("files.removed")}</p>;
        case "ready": {
          const result = state.result;
          if (result.binary) {
            const copy =
              state.headKind === "gitlink" ? "mr.changes.diff.gitlink" : "mr.changes.diff.binary";
            return <p class="noa-muted">{t(copy)}</p>;
          }
          if (result.truncated) return <p class="noa-muted">{t("mr.changes.diff.tooLarge")}</p>;
          if (result.hunks.length === 0) {
            return <p class="noa-muted">{t("mr.changes.diff.unchanged")}</p>;
          }
          return <HkDiffViewer diff={toUnifiedDiff(result)} language={languageForPath(props.path)} />;
        }
      }
    };
  },
});

