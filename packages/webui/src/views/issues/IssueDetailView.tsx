// One issue (/issues/:number, slice 4e): its header (#N title + state pill),
// body, labels line, metadata card and discussion (comments + composer).
//
// The page loads ONE issues.get read (the record, labels and comments) and
// adopts what each write ANSWERS rather than re-reading: close / reopen
// return the updated IssueRecord (so the state pill flips from the answer),
// issues.comments.create returns the new IssueComment (appended from the
// answer), and issues.labels.set returns the stored labels (handed up by
// IssueLabels). Close / Reopen is a shell header action in PageActionSlot.Primary,
// registered once and cleared when the page leaves; a reader sees no
// composer, no Edit and no Close/Reopen (the server would refuse them).
//
// States: PageState owns loading / a failed read (including the typed 404
// for an unknown issue, which renders as the not-found copy); the header
// title carries #number even while the read is in flight.

import { computed, defineComponent, ref, watch } from "vue";
import { RouterLink, useRoute } from "vue-router";

import {
  HkAlert,
  HkButton,
  HkCard,
  HkInput,
  HkPageHeader,
  HkStatusPill,
  PageActionSlot,
  formatDateTime,
  useActionBar,
  type PillState,
} from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { GatewayError } from "@/api/types";
import type { IssueDetailResult } from "@/bindings";
import { PageState } from "@/components/PageState";
import { toGatewayError, useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { useRelativeTime, useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

import { IssueLabels } from "./IssueLabels";
import "./issues.scss";

type IssueJob = "close" | "reopen";

interface IssueFact {
  key: string;
  label: string;
  value: string;
}

function statePill(state: string): PillState {
  return state === "open" ? "warn" : "unknown";
}

export default defineComponent({
  name: "IssueDetailView",
  setup() {
    const route = useRoute();
    const { t } = useT();
    const bar = useActionBar();
    const session = useSessionStore();
    const relative = useRelativeTime();
    const readOnly = computed(() => session.identity?.role === "reader");

    // The route param is the identity; a non-numeric path segment is not a
    // server error but a missing resource, so it renders the not-found copy.
    const number = computed(() => Number(route.params["number"]));

    const lane = useAsyncData<IssueDetailResult>(async () => {
      const value = number.value;
      if (!Number.isFinite(value) || value <= 0) {
        throw new GatewayError(
          "not an issue number: " + String(route.params["number"]),
          "notFound",
          404,
        );
      }
      return gateway.getIssue(value);
    }, { poll: false });

    const detail = computed(() => lane.data.value);
    const issue = computed(() => lane.data.value?.issue ?? null);
    const labels = computed(() => lane.data.value?.labels ?? []);
    const comments = computed(() => lane.data.value?.comments ?? []);

    function stateLabel(state: string): string {
      return state === "open" ? t("state.open") : t("state.closed");
    }

    const headerTitle = computed(() => {
      const record = issue.value;
      if (record) return "#" + record.number + " " + record.title;
      return Number.isFinite(number.value) && number.value > 0 ? "#" + number.value : "";
    });

    // ── close / reopen (the shell header's primary action) ───────────────
    const busy = ref<IssueJob | null>(null);
    const actionError = ref<GatewayError | null>(null);
    const actionErrorCopy = useErrorCopy(actionError, t);
    const actionErrorText = computed(
      () => actionErrorCopy.value.title + " — " + actionErrorCopy.value.description,
    );

    async function toggleState(): Promise<void> {
      const current = issue.value;
      if (!current || busy.value) return;
      const next: IssueJob = current.state === "closed" ? "reopen" : "close";
      busy.value = next;
      actionError.value = null;
      try {
        // The gateway answers the stored record: adopt it instead of a
        // second read (the pill flips from the server's answer).
        const updated =
          next === "reopen"
            ? await gateway.reopenIssue(current.number)
            : await gateway.closeIssue(current.number);
        if (lane.data.value) lane.data.value = { ...lane.data.value, issue: updated };
      } catch (error) {
        actionError.value = toGatewayError(error);
      } finally {
        busy.value = null;
      }
    }

    bar.setActions(() => {
      const current = issue.value;
      // Readers write nothing; the action is hidden rather than refused.
      if (!current || readOnly.value) return [];
      const closed = current.state === "closed";
      const working = busy.value !== null;
      const label =
        busy.value === "reopen"
          ? t("issues.detail.reopening")
          : busy.value === "close"
            ? t("issues.detail.closing")
            : closed
              ? t("issues.detail.reopen")
              : t("issues.detail.close");
      return [
        <HkButton
          key="issue-state"
          variant={closed ? "primary" : "ghost"}
          size="sm"
          loading={working}
          disabled={working}
          onClick={() => {
            void toggleState();
          }}
        >
          {label}
        </HkButton>,
      ];
    }, PageActionSlot.Primary);

    // ── the discussion composer ──────────────────────────────────────────
    const draft = ref("");
    const posting = ref(false);
    const writeError = ref<GatewayError | null>(null);
    const writeErrorCopy = useErrorCopy(writeError, t);
    const writeErrorText = computed(
      () => writeErrorCopy.value.title + " — " + writeErrorCopy.value.description,
    );

    async function post(): Promise<void> {
      const body = draft.value.trim();
      const current = issue.value;
      if (!body || posting.value || !current) return;
      posting.value = true;
      writeError.value = null;
      try {
        // Append the stored comment from the answer: seq increases and the
        // list stays in posting order without a second read.
        const comment = await gateway.createIssueComment(current.number, body);
        draft.value = "";
        if (lane.data.value) {
          lane.data.value = {
            ...lane.data.value,
            comments: [...lane.data.value.comments, comment],
          };
        }
      } catch (error) {
        writeError.value = toGatewayError(error);
      } finally {
        posting.value = false;
      }
    }

    const facts = computed<IssueFact[]>(() => {
      const record = issue.value;
      if (!record) return [];
      return [
        { key: "author", label: t("common.author"), value: record.author },
        { key: "created", label: t("common.created"), value: formatDateTime(record.created_us / 1000) },
        { key: "updated", label: t("issues.detail.updated"), value: formatDateTime(record.updated_us / 1000) },
        { key: "project", label: t("issues.col.project"), value: record.project },
      ];
    });

    watch(
      () => route.params["number"],
      () => {
        actionError.value = null;
        writeError.value = null;
        draft.value = "";
        // The component is reused across a same-route number change: drop
        // the previous issue's answer BEFORE the read so its header, body,
        // Close/Reopen and composer never act on the old number while the
        // new one is in flight.
        lane.data.value = null;
        void lane.reload();
      },
    );

    return () => {
      const record = issue.value;
      const data = detail.value;
      return (
        <div class="noa-page">
          <RouterLink class="noa-link" to="/issues">
            {"← " + t("issues.detail.back")}
          </RouterLink>
          <HkPageHeader dense title={headerTitle.value}>
            {{
              titleExtra: () =>
                record ? (
                  <HkStatusPill state={statePill(record.state)} label={stateLabel(record.state)} />
                ) : null,
            }}
          </HkPageHeader>

          <PageState
            loading={lane.loading.value && !record}
            error={lane.error.value}
            onRetry={() => void lane.reload()}
          >
            {{
              default: () =>
                record && data ? (
                  <div class="noa-stack">
                    {actionError.value ? (
                      <HkAlert variant="error" message={actionErrorText.value} />
                    ) : null}
                    <div class="noa-split">
                      <div class="noa-stack">
                        <HkCard>
                          {record.body && record.body.trim().length > 0 ? (
                            <div class="noa-prose">{record.body}</div>
                          ) : (
                            <p class="noa-muted">{t("issues.detail.noBody")}</p>
                          )}
                          <IssueLabels
                            number={record.number}
                            labels={labels.value}
                            onLabelsChanged={(next) => {
                              if (lane.data.value) {
                                lane.data.value = { ...lane.data.value, labels: next };
                              }
                            }}
                          />
                        </HkCard>
                        <HkCard title={t("issues.discussion.title")}>
                          {readOnly.value ? (
                            <p class="noa-muted">{t("issues.discussion.readOnly")}</p>
                          ) : (
                            <div class="noa-issue-composer">
                              <HkInput
                                modelValue={draft.value}
                                onUpdate:modelValue={(value: string) => {
                                  draft.value = value;
                                }}
                                type="textarea"
                                rows={3}
                                autoGrow
                                autoGrowMax={160}
                                label={t("issues.composer.placeholder")}
                                hideLabel
                                placeholder={t("issues.composer.placeholder")}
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
                                {posting.value
                                  ? t("issues.composer.posting")
                                  : t("issues.composer.submit")}
                              </HkButton>
                            </div>
                          )}
                          {writeError.value ? (
                            <HkAlert variant="error" message={writeErrorText.value} />
                          ) : null}
                          {comments.value.length === 0 ? (
                            <p class="noa-muted">{t("issues.discussion.empty")}</p>
                          ) : (
                            <ul class="noa-issue-comments">
                              {comments.value.map((comment) => (
                                <li key={comment.seq} class="noa-issue-comment">
                                  <div class="noa-issue-comment-head">
                                    <span class="noa-issue-comment-author">{comment.author}</span>
                                    <span class="noa-muted">
                                      {relative(comment.created_us / 1000)}
                                    </span>
                                  </div>
                                  <div class="noa-prose">{comment.body}</div>
                                </li>
                              ))}
                            </ul>
                          )}
                        </HkCard>
                      </div>
                      <HkCard title={t("issues.detail.metadata")}>
                        <div class="noa-facts">
                          {facts.value.map((fact) => (
                            <div class="noa-fact" key={fact.key}>
                              <span class="noa-fact-label">{fact.label}</span>
                              <span class="noa-truncate" title={fact.value}>
                                {fact.value}
                              </span>
                            </div>
                          ))}
                        </div>
                      </HkCard>
                    </div>
                  </div>
                ) : null,
            }}
          </PageState>
        </div>
      );
    };
  },
});
