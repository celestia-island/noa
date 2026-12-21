// A merge request's DISCUSSION: the comments, the review verdicts and the
// merge gate as the server states it.
//
// The SERVER is the gate: the header's 'Merge (squash)' stays enabled and
// answers 422 when the gate is closed. This panel explains it -- the counts
// (the PR author excluded), the policy's requirement and the server's own
// reasons -- read from `prs.review.summary`, the same policy read the
// merge gate enforces, so what the console says is what the merge does.
// The page loads that summary once (the header button reads it too) and
// hands it down here.
//
// Comments post as the signed-in identity (`prs.comments.create`: the server
// trims the body and refuses an empty or oversize one); Enter posts and
// Shift+Enter breaks the line. A verdict is one click (`prs.review.submit`)
// and replaces the reviewer's previous one. A reader sees everything and
// writes nothing: the composer and the verdict buttons are hidden for the
// role, with a note saying why -- the server would refuse anyway.

import { computed, defineComponent, ref, watch, type PropType } from "vue";

import {
  HkAlert,
  HkButton,
  HkCard,
  HkInput,
  HkStatusPill,
  type PillState,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { GatewayError } from "@/api/types";
import type { PrComment, PrReview, ReviewSummary, ReviewVerdict } from "@/bindings";
import { PageState } from "@/components/PageState";
import { toGatewayError, useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { useRelativeTime, useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

import "./merge.scss";

/** The two verdicts, in the order the controls show them. */
const VERDICTS: ReviewVerdict[] = ["approved", "changes_requested"];

const VERDICT_LABEL_KEYS: Record<ReviewVerdict, string> = {
  approved: "mr.review.verdict.approved",
  changes_requested: "mr.review.verdict.changes_requested",
};

/** The wire spells the verdict lowercase; an UNKNOWN verdict keeps its wire
 *  spelling as its label rather than being mislabelled. */
function verdictLabel(t: (key: string) => string, verdict: ReviewVerdict): string {
  const key = VERDICT_LABEL_KEYS[verdict];
  return key ? t(key) : verdict;
}

function verdictPill(verdict: ReviewVerdict): PillState {
  return verdict === "approved" ? "ok" : "error";
}

/** The gate's light: green when the review gate would let the merge through,
 *  amber while it blocks, neutral when the policy carries no gate at all. */
export function gatePill(summary: ReviewSummary): PillState {
  if (summary.required === 0) return "unknown";
  return summary.can_merge ? "ok" : "warn";
}

/** 'N of M approvals · K change requests', or the ungated spelling when the
 *  policy requires nothing. */
function gateLine(t: (key: string, params?: Record<string, string | number>) => string, summary: ReviewSummary): string {
  const counts = { approvals: summary.approvals, changes: summary.changes_requested };
  return summary.required > 0
    ? t("mr.review.summary.gated", { ...counts, required: summary.required })
    : t("mr.review.summary.ungated", counts);
}

interface Discussion {
  comments: PrComment[];
  reviews: PrReview[];
}

/** The pill's label over the gate: what it decided, or that there is no gate. */
function gateLabel(t: (key: string) => string, summary: ReviewSummary): string {
  if (summary.required === 0) return t("mr.review.title");
  return gateBlocks(summary) ? t("mr.review.summary.blocked") : t("mr.review.summary.canMerge");
}

/** Whether the gate blocks a merge: only a policy that carries a gate can
 *  block, and only while the server lists a reason. */
export function gateBlocks(summary: ReviewSummary): boolean {
  return summary.required > 0 && !summary.can_merge;
}

/** The first reason the merge is blocked, for the header button's title. */
export function firstBlockingReason(summary: ReviewSummary | null): string | undefined {
  return summary && gateBlocks(summary) ? summary.blocking[0] : undefined;
}

export const MrDiscussion = defineComponent({
  name: "MrDiscussion",
  props: {
    /** The merge request number the discussion belongs to. */
    number: { type: Number, required: true },
    /** The request's author: their own verdict never counts toward the gate. */
    author: { type: String, required: true },
    /** The gate as the server states it (the page's read; null before it lands). */
    summary: { type: Object as PropType<ReviewSummary | null>, default: null },
    /** Why the summary could not load, when it could not. */
    summaryError: { type: Object as PropType<GatewayError | null>, default: null },
  },
  emits: {
    /** A verdict landed: the gate may have moved, so the page re-reads its summary. */
    reviewed: () => true,
    retrySummary: () => true,
  },
  setup(props, { emit }) {
    const { t } = useT();
    const relative = useRelativeTime();
    const session = useSessionStore();

    // The role the server granted this credential: a reader writes nothing.
    const readOnly = computed(() => session.identity?.role === "reader");
    const me = computed(() => session.identity?.name ?? "");
    const isAuthor = computed(() => me.value === props.author);

    // Comments and verdicts in one read: they are one discussion.
    const discussion = useAsyncData<Discussion>(async () => {
      const [comments, reviews] = await Promise.all([
        gateway.listComments(props.number),
        gateway.listReviews(props.number),
      ]);
      return { comments, reviews };
    }, { poll: false });

    const draft = ref("");
    const posting = ref(false);
    const submitting = ref<ReviewVerdict | null>(null);
    const writeError = ref<GatewayError | null>(null);
    const writeErrorCopy = useErrorCopy(writeError, t);
    const writeErrorText = computed(
      () => writeErrorCopy.value.title + " — " + writeErrorCopy.value.description,
    );
    // A failed re-read over rows already on screen is a banner, not a wipe.
    const discussionErrorCopy = useErrorCopy(discussion.error, t);
    const discussionErrorText = computed(
      () => discussionErrorCopy.value.title + " — " + discussionErrorCopy.value.description,
    );
    const summaryErrorRef = computed(() => props.summaryError);
    const summaryErrorCopy = useErrorCopy(summaryErrorRef, t);

    const myVerdict = computed<ReviewVerdict | null>(
      () => discussion.data.value?.reviews.find((review) => review.author === me.value)?.verdict ?? null,
    );

    async function post(): Promise<void> {
      const body = draft.value.trim();
      if (!body || posting.value) return;
      posting.value = true;
      writeError.value = null;
      try {
        await gateway.createComment(props.number, body);
        draft.value = "";
        await discussion.reload();
      } catch (error) {
        writeError.value = toGatewayError(error);
      } finally {
        posting.value = false;
      }
    }

    async function submit(verdict: ReviewVerdict): Promise<void> {
      if (submitting.value) return;
      submitting.value = verdict;
      writeError.value = null;
      try {
        await gateway.submitReview(props.number, verdict);
        await discussion.reload();
        emit("reviewed");
      } catch (error) {
        writeError.value = toGatewayError(error);
      } finally {
        submitting.value = null;
      }
    }

    watch(
      () => props.number,
      () => {
        draft.value = "";
        writeError.value = null;
        void discussion.reload();
      },
    );

    function renderGate(summary: ReviewSummary | null) {
      if (summary) {
        return (
          <>
            <div class="noa-review-gate">
              <HkStatusPill state={gatePill(summary)} label={gateLabel(t, summary)} />
              <span>{gateLine(t, summary)}</span>
            </div>
            {summary.blocking.length > 0 ? (
              <div class="noa-muted">
                <p>{t("mr.review.summary.blocking")}</p>
                <ul class="noa-review-reasons">
                  {summary.blocking.map((reason) => (
                    <li key={reason}>{reason}</li>
                  ))}
                </ul>
              </div>
            ) : null}
          </>
        );
      }
      if (props.summaryError) {
        return (
          <div class="noa-review-actions">
            <span class="noa-muted">
              {summaryErrorCopy.value.title + " — " + summaryErrorCopy.value.description}
            </span>
            <HkButton variant="ghost" size="sm" onClick={() => { emit("retrySummary"); }}>
              {t("common.retry")}
            </HkButton>
          </div>
        );
      }
      return <p class="noa-muted">{t("common.loading")}</p>;
    }

    function renderReview(data: Discussion) {
      return (
        <HkCard title={t("mr.review.title")}>
          <div class="noa-stack">
            {renderGate(props.summary)}
            {readOnly.value ? (
              <p class="noa-muted">{t("mr.review.readOnly")}</p>
            ) : (
              <div class="noa-stack">
                <span class="noa-fact-label">{t("mr.review.yourVerdict")}</span>
                <div class="noa-review-actions">
                  {VERDICTS.map((verdict) => (
                    <HkButton
                      key={verdict}
                      variant={myVerdict.value === verdict ? "primary" : "outline"}
                      size="sm"
                      loading={submitting.value === verdict}
                      disabled={submitting.value !== null}
                      onClick={() => {
                        void submit(verdict);
                      }}
                    >
                      {verdict === "approved" ? t("mr.review.approve") : t("mr.review.requestChanges")}
                    </HkButton>
                  ))}
                </div>
                {isAuthor.value ? <p class="noa-muted">{t("mr.review.selfNote")}</p> : null}
              </div>
            )}
            {data.reviews.length === 0 ? (
              <p class="noa-muted">{t("mr.review.noReviews")}</p>
            ) : (
              <ul class="noa-reviewers">
                {data.reviews.map((review) => (
                  <li key={review.author} class="noa-reviewer">
                    <span class="noa-review-author">{review.author}</span>
                    <HkStatusPill state={verdictPill(review.verdict)} label={verdictLabel(t, review.verdict)} />
                    <span class="noa-muted noa-review-when">{relative(review.created_us / 1000)}</span>
                  </li>
                ))}
              </ul>
            )}
          </div>
        </HkCard>
      );
    }

    return () => {
      const data = discussion.data.value;
      return (
        <div class="noa-stack">
          {writeError.value ? <HkAlert variant="error" message={writeErrorText.value} /> : null}
          {discussion.error.value && data ? <HkAlert variant="error" message={discussionErrorText.value} /> : null}
          {data ? (
            <div class="noa-split">
              <HkCard title={t("mr.review.comments.title")}>
                {readOnly.value ? (
                  <p class="noa-muted">{t("mr.review.readOnly")}</p>
                ) : (
                  <div class="noa-comment-composer">
                    <HkInput
                      modelValue={draft.value}
                      onUpdate:modelValue={(value: string) => {
                        draft.value = value;
                      }}
                      type="textarea"
                      rows={3}
                      autoGrow
                      autoGrowMax={160}
                      label={t("mr.review.composer.placeholder")}
                      hideLabel
                      placeholder={t("mr.review.composer.placeholder")}
                      disabled={posting.value}
                      submitOnEnter={() => {
                        void post();
                      }}
                    />
                    <HkButton
                      variant="primary"
                      size="sm"
                      loading={posting.value}
                      disabled={posting.value || draft.value.trim().length === 0}
                      onClick={() => {
                        void post();
                      }}
                    >
                      {posting.value ? t("mr.review.composer.posting") : t("mr.review.composer.submit")}
                    </HkButton>
                  </div>
                )}
                {data.comments.length === 0 ? (
                  <p class="noa-muted">{t("mr.review.comments.empty")}</p>
                ) : (
                  <ul class="noa-comments">
                    {data.comments.map((comment) => (
                      <li key={comment.seq} class="noa-comment">
                        <div class="noa-comment-head">
                          <span class="noa-comment-author">{comment.author}</span>
                          <span class="noa-muted">{relative(comment.created_us / 1000)}</span>
                        </div>
                        <div class="noa-prose">{comment.body}</div>
                      </li>
                    ))}
                  </ul>
                )}
              </HkCard>
              {renderReview(data)}
            </div>
          ) : discussion.error.value ? (
            <PageState error={discussion.error.value} onRetry={() => void discussion.reload()} />
          ) : (
            <PageState loading />
          )}
        </div>
      );
    };
  },
});
