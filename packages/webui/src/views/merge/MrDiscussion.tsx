// A merge request's DISCUSSION: the comments, the review verdicts and the
// merge gate as the server states it.
//
// The SERVER is the gate: the header's 'Merge (squash)' stays enabled and
// answers 422 when the gate is closed. This panel explains it -- the counts
// (the PR author excluded), the policy's requirement and the server's own
// reasons -- read from `prs.review.summary`, the same policy read the
// merge gate enforces, so what the console says is what the merge does.
// A verdict is bound to the head it was cast on: when the head moves, the
// summary's `stale` count names the approvals that are no longer counted,
// and the panel says so in its own muted line instead of leaving the count
// to drop unexplained.
// The page loads that summary once (the header button reads it too) and
// hands it down here.
//
// Comments post as the signed-in identity (`prs.comments.create`: the server
// trims the body and refuses an empty or oversize one); Enter posts and
// Shift+Enter breaks the line. A verdict is one click (`prs.review.submit`)
// and replaces the reviewer's previous one. A reader sees everything and
// writes nothing: the composer and the verdict buttons are hidden for the
// role, with a note saying why -- the server would refuse anyway. The same
// goes for a request that is no longer open: its discussion is history.
//
// The count nouns are chosen by their number (one / other): the console's
// translator is a plain lookup, so "1 change request" and "2 change
// requests" are two keys, not one template.
//
// Inline review threads are the third read (`prs.threads.list`, walked
// page by page to the whole list): the current head tree beside every
// thread, so an anchor from another head reads outdated (derive it, never
// store it); an outdated thread also shows the line text the server derived
// when it was created, since the diff no longer has that line. The list
// carries each thread's NEWEST posts only; one the
// server cut offers a Show-all button that reads the whole thread through
// `prs.threads.get` and replaces it in place. A reply or the resolve toggle
// writes and re-reads the whole discussion, and the server stays the gate
// on what a role or a closed request may write.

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
import type {
  PrComment,
  PrReview,
  PrThreadSummary,
  ReviewSummary,
  ReviewVerdict,
  ThreadAnchor,
} from "@/bindings";
import { PageState } from "@/components/PageState";
import { ProseBody } from "@/components/ProseBody";
import { toGatewayError, useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { useRelativeTime, useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

import { loadAllThreads } from "./threads";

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
 *  amber while it blocks, neutral when the policy carries no gate at all,
 *  red when the base policy could not be read (the gate is closed). */
export function gatePill(summary: ReviewSummary): PillState {
  if (summary.required === null) return "error";
  if (summary.required === 0) return "unknown";
  return summary.can_merge ? "ok" : "warn";
}

/** A counted noun in its two forms: the translator is a plain lookup, so
 *  the singular and the plural are two keys (`.one` / `.other`) and the
 *  number picks one. The two-form split is the English rule; a language
 *  with more forms collapses them the way its own table spells it. */
function countNoun(t: (key: string, params?: Record<string, string | number>) => string, key: string, count: number): string {
  return t(count === 1 ? key + ".one" : key + ".other", { count });
}

/** 'N of M approvals · K change requests', the ungated spelling when the
 *  policy requires nothing, or the unreadable one when the base policy
 *  could not be read (the gate is closed either way). A noun that its own
 *  number counts (the change requests; the approvals outside the 'N of M'
 *  idiom) arrives as a phrase so each language inflects it. */
function gateLine(t: (key: string, params?: Record<string, string | number>) => string, summary: ReviewSummary): string {
  const changes = countNoun(t, "mr.review.count.changeRequests", summary.changes_requested);
  if (summary.required === null) {
    return t("mr.review.summary.unreadable", {
      approvals: countNoun(t, "mr.review.count.approvals", summary.approvals),
      changes,
    });
  }
  return summary.required > 0
    ? t("mr.review.summary.gated", { approvals: summary.approvals, required: summary.required, changes })
    : t("mr.review.summary.ungated", {
        approvals: countNoun(t, "mr.review.count.approvals", summary.approvals),
        changes,
      });
}

interface Discussion {
  comments: PrComment[];
  reviews: PrReview[];
  /** The head tree of the request's current diff pair: a thread anchored
   *  on another head reads outdated. */
  headTree: string;
  /** Every thread in id order across every page, each carrying its NEWEST
   *  posts only (`posts_truncated` says whether the server cut any). */
  threads: PrThreadSummary[];
  /** Whether the walk reached the list's end; `false` only when the server
   *  kept naming a cursor past the hard stop, and the card says so. */
  threadsComplete: boolean;
}

/** The anchor's label: `path:line`, the head line when the anchor names
 *  one (an addition or a context line) and the base line otherwise (a
 *  deletion). The path rides in the mono face so a long one stays
 *  readable. */
function anchorLabel(anchor: ThreadAnchor): string {
  const line = anchor.new_line ?? anchor.old_line;
  return line === null ? anchor.path : `${anchor.path}:${line}`;
}

/** The pill's label over the gate: what it decided, or that there is no gate. */
function gateLabel(t: (key: string) => string, summary: ReviewSummary): string {
  if (summary.required === 0) return t("mr.review.title");
  return gateBlocks(summary) ? t("mr.review.summary.blocked") : t("mr.review.summary.canMerge");
}

/** Whether the gate blocks a merge: a policy that carries no gate (0)
 *  never blocks; one that carries a gate, or one that could not be read
 *  (null -- the server closes the gate), blocks while the server lists a
 *  reason. */
export function gateBlocks(summary: ReviewSummary): boolean {
  return summary.required !== 0 && !summary.can_merge;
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
    /** The identity whose own verdict never counts toward the gate: the
     *  request's creator (`created_by`, the name the server stamps), which
     *  the page resolves from the record. */
    author: { type: String, required: true },
    /** The request's state: a merged or closed one is history and takes no
     *  new comments or verdicts. */
    state: { type: String, required: true },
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
    // A request that is no longer open is immutable history: the server
    // refuses the writes, so the controls that would only earn a refusal
    // are not shown.
    const isOpen = computed(() => props.state === "open");
    const canWrite = computed(() => !readOnly.value && isOpen.value);
    const me = computed(() => session.identity?.name ?? "");
    const isAuthor = computed(() => me.value === props.author);

    /** Why the controls are absent, when they are: the role, or the state. */
    function readOnlyNote(): string {
      return readOnly.value ? t("mr.review.readOnly") : t("mr.review.readOnlyClosed");
    }

    // Comments, verdicts and threads in one read: they are one discussion.
    const discussion = useAsyncData<Discussion>(async () => {
      const [comments, reviews, allThreads] = await Promise.all([
        gateway.listComments(props.number),
        gateway.listReviews(props.number),
        loadAllThreads(props.number),
      ]);
      return {
        comments,
        reviews,
        headTree: allThreads.headTree,
        threads: allThreads.threads,
        threadsComplete: allThreads.complete,
      };
    }, { poll: false });

    const draft = ref("");
    const posting = ref(false);
    // One reply draft per thread; one write in flight at a time (the busy
    // label names the thread it belongs to).
    const replyDrafts = ref<Record<number, string>>({});
    const replying = ref<number | null>(null);
    const resolving = ref<number | null>(null);
    // One Show-all read in flight at a time (the busy label names its thread).
    const expanding = ref<number | null>(null);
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

    function replyDraft(threadId: number): string {
      return replyDrafts.value[threadId] ?? "";
    }

    async function reply(threadId: number): Promise<void> {
      const body = replyDraft(threadId).trim();
      if (!body || replying.value !== null) return;
      replying.value = threadId;
      writeError.value = null;
      try {
        await gateway.replyThread({ number: props.number, thread: threadId, body });
        replyDrafts.value[threadId] = "";
        await discussion.reload();
      } catch (error) {
        writeError.value = toGatewayError(error);
      } finally {
        replying.value = null;
      }
    }

    async function toggleResolve(thread: PrThreadSummary): Promise<void> {
      if (resolving.value !== null) return;
      resolving.value = thread.id;
      writeError.value = null;
      try {
        await gateway.resolveThread({
          number: props.number,
          thread: thread.id,
          resolved: thread.resolved_by === null,
        });
        await discussion.reload();
      } catch (error) {
        writeError.value = toGatewayError(error);
      } finally {
        resolving.value = null;
      }
    }

    /** Read the whole thread behind a truncated summary and swap it in
     *  place: the card keeps every other thread and its scroll position,
     *  and the full thread is a summary that is no longer truncated. */
    async function showAll(thread: PrThreadSummary): Promise<void> {
      if (expanding.value !== null) return;
      expanding.value = thread.id;
      writeError.value = null;
      // The snapshot the full thread is allowed to patch: a reload that
      // lands while `getThread` is in flight replaces the data object, and
      // patching the new one would overwrite a fresher read (a reply just
      // posted, a verdict just cast) with the state captured before it.
      const before = discussion.data.value;
      try {
        const full = await gateway.getThread({ number: props.number, thread: thread.id });
        const data = discussion.data.value;
        if (data && data === before) {
          discussion.data.value = {
            ...data,
            threads: data.threads.map((candidate) =>
              candidate.id === thread.id ? { ...full, posts_truncated: false } : candidate,
            ),
          };
        }
      } catch (error) {
        writeError.value = toGatewayError(error);
      } finally {
        expanding.value = null;
      }
    }

    watch(
      () => props.number,
      () => {
        draft.value = "";
        replyDrafts.value = {};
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
            {summary.stale > 0 ? (
              <p class="noa-muted">{t("mr.review.summary.stale", { count: summary.stale })}</p>
            ) : null}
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

    // An outdated thread's line is no longer in the diff the console shows, so
    // the text the server derived at create time rides under the label; a
    // current thread needs nothing extra (the diff itself shows the line).
    function anchorLine(anchor: ThreadAnchor, outdated: boolean): string | null {
      return outdated && anchor.line_text !== "" ? anchor.line_text : null;
    }

    // A PR-level thread (`anchor: null`) hangs on the WHOLE request: no
    // path:line label, never outdated (it points at no tree), drawn above
    // the anchored ones. The server has accepted `anchor: null` since the
    // thread store landed; this card used to drop such threads on the
    // floor because nothing could OPEN one — the composer below does now.
    function renderThread(thread: PrThreadSummary, anchor: ThreadAnchor | null, headTree: string) {
      const resolved = thread.resolved_by !== null;
      const outdated = anchor !== null && anchor.head_tree !== headTree;
      const line = anchor === null ? null : anchorLine(anchor, outdated);
      return (
        <li key={thread.id} class="noa-thread">
          <div class="noa-thread-head">
            <span class={anchor === null ? "noa-thread-anchor" : "noa-mono noa-thread-anchor"}>
              {anchor === null ? t("mr.threads.requestLevel") : anchorLabel(anchor)}
            </span>
            {outdated ? <HkStatusPill state="warn" label={t("mr.threads.outdated")} /> : null}
            {resolved ? (
              <HkStatusPill
                state="ok"
                label={t("mr.threads.resolved")}
                {...({ title: thread.resolved_by ?? undefined } as Record<string, string | undefined>)}
              />
            ) : null}
            {canWrite.value ? (
              <span class="noa-thread-resolve">
                <HkButton
                  variant="outline"
                  size="sm"
                  loading={resolving.value === thread.id}
                  disabled={resolving.value !== null}
                  onClick={() => {
                    void toggleResolve(thread);
                  }}
                >
                  {resolved ? t("mr.threads.unresolve") : t("mr.threads.resolve")}
                </HkButton>
              </span>
            ) : null}
          </div>
          {line === null ? null : <span class="noa-thread-line noa-mono">{line}</span>}
          <ul class="noa-thread-posts">
            {thread.posts.map((post) => (
              <li key={post.seq} class="noa-thread-post">
                <div class="noa-comment-head">
                  <span class="noa-comment-author">{post.author}</span>
                  <span class="noa-muted">{relative(post.created_us / 1000)}</span>
                </div>
                <ProseBody content={post.body} />
              </li>
            ))}
          </ul>
          {thread.posts_truncated ? (
            <HkButton
              variant="ghost"
              size="sm"
              class="noa-thread-show-all"
              loading={expanding.value === thread.id}
              disabled={expanding.value !== null}
              onClick={() => {
                void showAll(thread);
              }}
            >
              {expanding.value === thread.id ? t("mr.threads.showingAll") : t("mr.threads.showAll")}
            </HkButton>
          ) : null}
          {canWrite.value ? (
            <div class="noa-comment-composer noa-thread-reply">
              <HkInput
                modelValue={replyDraft(thread.id)}
                onUpdate:modelValue={(value: string) => {
                  replyDrafts.value[thread.id] = value;
                }}
                type="textarea"
                rows={2}
                autoGrow
                autoGrowMax={160}
                label={t("mr.threads.reply.placeholder")}
                hideLabel
                placeholder={t("mr.threads.reply.placeholder")}
                disabled={replying.value === thread.id}
                submitOnEnter={() => {
                  void reply(thread.id);
                }}
              />
              <HkButton
                variant="primary"
                size="sm"
                loading={replying.value === thread.id}
                disabled={replying.value !== null || replyDraft(thread.id).trim().length === 0}
                onClick={() => {
                  void reply(thread.id);
                }}
              >
                {replying.value === thread.id
                  ? t("mr.threads.reply.posting")
                  : t("mr.threads.reply.submit")}
              </HkButton>
            </div>
          ) : null}
        </li>
      );
    }

    // ── the request-level composer ─────────────────────────────────────
    const startDraft = ref("");
    const starting = ref(false);

    /** Open a thread on the WHOLE request (`anchor: null`): the same body
     *  rule as every comment, no head-tree check (nothing is anchored). */
    async function startThread(): Promise<void> {
      const body = startDraft.value.trim();
      if (!body || starting.value) return;
      starting.value = true;
      writeError.value = null;
      try {
        await gateway.createThread({ number: props.number, body, anchor: null });
        startDraft.value = "";
        await discussion.reload();
      } catch (error) {
        writeError.value = toGatewayError(error);
      } finally {
        starting.value = false;
      }
    }

    function renderStartThread() {
      if (!canWrite.value) return null;
      return (
        <div class="noa-comment-composer noa-thread-start">
          <HkInput
            modelValue={startDraft.value}
            onUpdate:modelValue={(value: string) => { startDraft.value = value; }}
            label={t("mr.threads.start.placeholder")}
            hideLabel
            placeholder={t("mr.threads.start.placeholder")}
            type="textarea"
            disabled={starting.value}
            submitOnEnter={() => {
              void startThread();
            }}
          />
          <HkButton
            variant="primary"
            size="sm"
            loading={starting.value}
            disabled={starting.value || startDraft.value.trim().length === 0}
            onClick={() => { void startThread(); }}
          >
            {starting.value ? t("mr.threads.start.posting") : t("mr.threads.start.submit")}
          </HkButton>
        </div>
      );
    }

    function renderThreads(data: Discussion) {
      // Request-level threads first (they are about the whole request),
      // then the anchored ones in id order; nothing is dropped.
      const threads = data.threads.map((thread) => ({ thread, anchor: thread.anchor }));
      threads.sort((a, b) => Number(b.anchor === null) - Number(a.anchor === null) || a.thread.id - b.thread.id);
      return (
        <HkCard title={t("mr.threads.title")}>
          {renderStartThread()}
          {!data.threadsComplete ? (
            <p class="noa-muted">{t("mr.threads.truncated", { count: threads.length })}</p>
          ) : null}
          {threads.length === 0 ? (
            <p class="noa-muted">{t("mr.threads.empty")}</p>
          ) : (
            <ul class="noa-threads">
              {threads.map(({ thread, anchor }) => renderThread(thread, anchor, data.headTree))}
            </ul>
          )}
        </HkCard>
      );
    }

    function renderReview(data: Discussion) {
      return (
        <HkCard title={t("mr.review.title")}>
          <div class="noa-stack">
            {renderGate(props.summary)}
            {!isOpen.value ? (
              <p class="noa-muted">{t("mr.review.readOnlyClosed")}</p>
            ) : readOnly.value ? (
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
                      {submitting.value === verdict
                        ? t("mr.review.submitting")
                        : verdict === "approved"
                          ? t("mr.review.approve")
                          : t("mr.review.requestChanges")}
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
              <div class="noa-stack">
                {renderThreads(data)}
                <HkCard title={t("mr.review.comments.title")}>
                  {canWrite.value ? null : (
                    <p class="noa-muted">{readOnlyNote()}</p>
                  )}
                  {canWrite.value ? (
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
                  ) : null}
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
                          <ProseBody content={comment.body} />
                        </li>
                      ))}
                    </ul>
                  )}
                </HkCard>
              </div>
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
