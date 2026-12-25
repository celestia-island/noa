// The body of the ONE inline diff panel the merge request's Changes tab and
// its Commits tab (an expanded commit) open under a file: hikari's own
// `HkDiffViewer` over the server's hunks, or the verdict that stands in their
// place -- binary, a gitlink pair, too large, unchanged -- and the loading /
// failed reads. It renders a state; the owner that read it retries.
//
// The gutter is where a review thread shows on the line it hangs on. The
// viewer knows a keyed annotation record (`new:<line>` / `old:<line>`) and a
// badge click and nothing else; this panel turns the request's anchors into
// that record -- the anchors on THIS path at the CURRENT head tree, counted
// per line, any unresolved one in the needs-action tone. An anchor from
// another head tree is outdated (its line may have moved), so it stays in the
// Discussion tab and badges nothing. A context line carries both numbers; the
// badge keys to the new side, and a deletion's old number is the only key it
// has.
//
// A badge click is also the composer's door: a writer on a still-open request
// opens an inline composer under the viewer for that anchor and posts
// `prs.threads.create` (the request's number, the trimmed body, the anchor
// naming ONE side, the head tree the list reported). A refusal keeps the
// composer open with the server's message inline; a success closes it and
// asks the owner to re-read the threads so the annotations follow. A reader's
// (or a closed request's) badge click does nothing: the server would refuse
// the write anyway.

import { computed, defineComponent, ref, type PropType } from "vue";

import {
  HkAlert,
  HkButton,
  HkDiffViewer,
  HkInput,
  HkSkeleton,
  languageForPath,
  type DiffAnnotation,
  type DiffLineClick,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { GatewayError } from "@/api/types";
import type { PrThreadSummary } from "@/bindings";
import { PageState } from "@/components/PageState";
import { toGatewayError, useErrorCopy } from "@/composables/useAsyncData";
import { useT } from "@/i18n";

import { toUnifiedDiff, type PanelState } from "./diffFormat";

export const DiffPanelBody = defineComponent({
  name: "DiffPanelBody",
  props: {
    /** The open file's panel: its state as the owner read it. */
    state: { type: Object as PropType<PanelState>, required: true },
    /** The open file's full path (its language, by extension). */
    path: { type: String, required: true },
    /** The merge request the file's threads belong to; null for a commit's
     *  own diff (the Commits tab carries no threads and opens no composer). */
    number: { type: Number as PropType<number | null>, default: null },
    /** The head tree the thread list reported: an anchor whose own
     *  `head_tree` differs is outdated and carries no badge. */
    headTree: { type: String, default: "" },
    /** The request's threads as the list answers them (summaries: only each
     *  anchor and resolution are read); this path's current-head anchors
     *  become the gutter annotations. */
    threads: { type: Array as PropType<PrThreadSummary[]>, default: () => [] },
    /** Whether the viewer may open a thread here: a write role on a request
     *  still open. Without it the badges stay and a badge click does nothing. */
    canWrite: { type: Boolean, default: false },
  },
  emits: {
    retry: () => true,
    /** A thread was opened from the gutter: the owner re-reads the list so
     *  the annotations follow. */
    threadsChanged: () => true,
  },
  setup(props, { emit }) {
    const { t } = useT();

    /** This path's current-head anchors, keyed the way the viewer reads
     *  them. Null when this file carries none, so the viewer draws exactly
     *  its un-annotated rows. */
    const annotations = computed<Record<string, DiffAnnotation> | null>(() => {
      const marks: Record<string, DiffAnnotation> = {};
      for (const thread of props.threads) {
        const anchor = thread.anchor;
        if (anchor === null || anchor.path !== props.path) continue;
        // An OUTDATED anchor's line may have moved: the Discussion tab lists
        // it, but the diff gutter has no honest row to hang it on.
        if (anchor.head_tree !== props.headTree) continue;
        const key =
          anchor.new_line !== null
            ? `new:${anchor.new_line}`
            : anchor.old_line !== null
              ? `old:${anchor.old_line}`
              : null;
        if (key === null) continue;
        const previous = marks[key];
        marks[key] = {
          count: (previous?.count ?? 0) + 1,
          // One unresolved thread on the line marks the whole line.
          tone: previous?.tone === "attention" || thread.resolved_by === null ? "attention" : "info",
        };
      }
      return Object.keys(marks).length > 0 ? marks : null;
    });

    // ── the gutter composer ───────────────────────────────────────────
    const pending = ref<DiffLineClick | null>(null);
    const draft = ref("");
    const posting = ref(false);
    const postError = ref<GatewayError | null>(null);
    const postErrorCopy = useErrorCopy(postError, t);
    const postErrorText = computed(
      () => postErrorCopy.value.title + " — " + postErrorCopy.value.description,
    );

    /** Whether this panel may open a thread at all: a request number to post
     *  to, the head tree the anchor is stamped with, the writer's role. */
    function canPost(): boolean {
      return props.canWrite && props.number !== null && props.headTree !== "";
    }

    /** A gutter badge was activated. A writer gets the composer on that line;
     *  a reader's (or a closed request's) click opens nothing and sends
     *  nothing. Re-clicking the anchor already being written keeps the draft. */
    function openComposer(payload: DiffLineClick): void {
      if (!canPost()) return;
      const current = pending.value;
      if (current !== null && current.side === payload.side && current.line === payload.line) return;
      pending.value = payload;
      draft.value = "";
      postError.value = null;
    }

    /** Same anchor by VALUE: the viewer hands a fresh object per click, so an
     *  A -> B -> back-to-A switch is the same anchor again. */
    function isSameAnchor(anchor: DiffLineClick, payload: DiffLineClick): boolean {
      return anchor.side === payload.side && anchor.line === payload.line;
    }

    function cancelComposer(): void {
      pending.value = null;
      draft.value = "";
      postError.value = null;
    }

    /** Post the draft on the pending anchor: the trimmed body, the one-sided
     *  anchor and the head tree the list reported. A refusal keeps the
     *  composer and the draft for the fix; a success closes it and asks the
     *  owner to re-read the list. */
    async function post(): Promise<void> {
      const anchor = pending.value;
      const body = draft.value.trim();
      // `canPost()` again: the request may have closed (or the caller may have
      // dropped the writer role) while the composer sat open.
      if (anchor === null || body === "" || posting.value || !canPost() || props.number === null) return;
      posting.value = true;
      postError.value = null;
      try {
        await gateway.createThread({
          number: props.number,
          body,
          anchor: {
            path: props.path,
            old_line: anchor.side === "old" ? anchor.line : null,
            new_line: anchor.side === "new" ? anchor.line : null,
            head_tree: props.headTree,
          },
        });
        // The composer may have moved to another anchor while the create was
        // in flight: close only the one this request was posted from, and
        // never land its refusal under someone else's anchor.
        if (pending.value !== null && isSameAnchor(pending.value, anchor)) {
          draft.value = "";
          pending.value = null;
        }
        emit("threadsChanged");
      } catch (error) {
        if (pending.value !== null && isSameAnchor(pending.value, anchor)) {
          postError.value = toGatewayError(error);
        }
      } finally {
        posting.value = false;
      }
    }

    function renderComposer(anchor: DiffLineClick) {
      return (
        <div class="noa-thread-composer">
          <span class="noa-thread-anchor noa-mono">{`${props.path}:${anchor.line}`}</span>
          {postError.value ? <HkAlert variant="error" message={postErrorText.value} /> : null}
          <HkInput
            modelValue={draft.value}
            onUpdate:modelValue={(value: string) => {
              draft.value = value;
            }}
            type="textarea"
            rows={2}
            autoGrow
            autoGrowMax={160}
            label={t("mr.threads.composer.placeholder")}
            hideLabel
            placeholder={t("mr.threads.composer.placeholder")}
            disabled={posting.value}
            submitOnEnter={() => {
              void post();
            }}
          />
          <div class="noa-thread-composer-actions">
            <HkButton
              variant="primary"
              size="sm"
              loading={posting.value}
              disabled={posting.value || draft.value.trim().length === 0}
              onClick={() => {
                void post();
              }}
            >
              {posting.value ? t("mr.threads.composer.posting") : t("mr.threads.composer.submit")}
            </HkButton>
            <HkButton variant="ghost" size="sm" disabled={posting.value} onClick={cancelComposer}>
              {t("mr.threads.composer.cancel")}
            </HkButton>
          </div>
        </div>
      );
    }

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
          return (
            <div class="noa-diff-body">
              <HkDiffViewer
                diff={toUnifiedDiff(result)}
                language={languageForPath(props.path)}
                annotations={annotations.value}
                onLine-click={openComposer}
              />
              {pending.value !== null && canPost() ? renderComposer(pending.value) : null}
            </div>
          );
        }
      }
    };
  },
});

