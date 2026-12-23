// One issue (/issues/:number, slice 4e): its header (#N title + state pill),
// body, labels line, metadata card and discussion (comments + composer).
//
// The page loads ONE issues.get read (the record, labels and comments) and
// adopts what each write ANSWERS rather than re-reading: close / reopen
// return the updated IssueRecord (so the state pill flips from the answer),
// issues.update returns the edited record (so the header title and the
// updated stamp follow the edit), issues.comments.create returns the new
// IssueComment (appended from the answer), and issues.labels.set returns the
// stored labels (handed up by IssueLabels).
//
// The shell header cluster (PageActionSlot.Primary, registered once and
// cleared when the page leaves) carries Close / Reopen and Edit issue. Edit
// opens ONE inline form in the body card over the title and description,
// seeded from the record. Save sends issues.update with ONLY the fields
// whose trimmed draft differs from the record (the server keeps an absent
// field, trims, and bumps updated_us on a real change), so an unchanged
// draft has nothing to save; the answer replaces the record. A refused save
// keeps the form and shows the server's message; Cancel drops the draft, and
// so does leaving for another issue. While the form is open the labels line
// and the composer stay usable. A reader sees no composer, no Edit and no
// Close/Reopen (the server would refuse them).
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
import { ProseBody } from "@/components/ProseBody";
import { toGatewayError, useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { useRelativeTime, useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

import { IssueLabels } from "./IssueLabels";
import "./issues.scss";

type IssueJob = "close" | "reopen";

/** The fields an edit may change; issues.update keeps every absent one. */
interface IssueEditPatch {
  title?: string;
  body?: string;
}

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

    // ── close / reopen ──────────────────────────────────────────────────
    const busy = ref<IssueJob | null>(null);
    const actionError = ref<GatewayError | null>(null);
    const actionErrorCopy = useErrorCopy(actionError, t);
    const actionErrorText = computed(
      () => actionErrorCopy.value.title + " — " + actionErrorCopy.value.description,
    );

    async function toggleState(): Promise<void> {
      const current = issue.value;
      if (!current || busy.value) return;
      const number = current.number;
      const next: IssueJob = current.state === "closed" ? "reopen" : "close";
      busy.value = next;
      actionError.value = null;
      try {
        // The gateway answers the stored record: adopt it instead of a
        // second read (the pill flips from the server's answer).
        const updated =
          next === "reopen"
            ? await gateway.reopenIssue(number)
            : await gateway.closeIssue(number);
        // The page moved to another issue while the write was in flight:
        // the answer describes the old one and must not land on the new.
        if (issue.value?.number !== number) return;
        if (lane.data.value) lane.data.value = { ...lane.data.value, issue: updated };
      } catch (error) {
        if (issue.value?.number === number) actionError.value = toGatewayError(error);
      } finally {
        busy.value = null;
      }
    }

    // ── edit the title and description (an inline form in the body card) ──
    const editing = ref(false);
    const editTitle = ref("");
    const editBody = ref("");
    const savingEdit = ref(false);
    const editError = ref<GatewayError | null>(null);

    /** What issues.update carries: ONLY the fields whose trimmed draft
     *  differs from the stored record. The record is stored trimmed, so a
     *  draft that differs around the edges is not a change, and a cleared
     *  description goes as an explicit "" only when the issue HAD one (an
     *  issue without one has nothing to clear: typed-then-cleared is ""
     *  against "", i.e. unchanged). */
    const editPatch = computed<IssueEditPatch>(() => {
      const current = issue.value;
      if (!editing.value || !current) return {};
      const patch: IssueEditPatch = {};
      const title = editTitle.value.trim();
      const body = editBody.value.trim();
      if (title !== current.title) patch.title = title;
      if (body !== current.body) patch.body = body;
      return patch;
    });
    const editChanged = computed(() => Object.keys(editPatch.value).length > 0);
    // The disabled Save's reason: nothing differs from the record. `title`
    // is not a declared HkButton prop; it rides the fall-through attrs.
    const editSaveTitle = computed(() =>
      editChanged.value ? undefined : t("issues.edit.unchanged"),
    );

    function dropEdit(): void {
      editing.value = false;
      editTitle.value = "";
      editBody.value = "";
      editError.value = null;
    }

    function openEdit(): void {
      const current = issue.value;
      if (!current || readOnly.value || editing.value || savingEdit.value) return;
      editError.value = null;
      editTitle.value = current.title;
      editBody.value = current.body;
      editing.value = true;
    }

    function cancelEdit(): void {
      if (savingEdit.value) return;
      dropEdit();
    }

    async function saveEdit(): Promise<void> {
      const current = issue.value;
      const patch = editPatch.value;
      if (!current || savingEdit.value || !editChanged.value) return;
      const number = current.number;
      savingEdit.value = true;
      editError.value = null;
      try {
        // Adopt the stored record the server answers (trimmed fields, the
        // bumped updated_us) instead of a second issues.get.
        const updated = await gateway.updateIssue(number, patch);
        // The page moved to another issue while the save was in flight: the
        // answer describes the old one, whose draft is already dropped.
        if (issue.value?.number !== number) return;
        if (lane.data.value) lane.data.value = { ...lane.data.value, issue: updated };
        dropEdit();
      } catch (error) {
        // A refused field (blank or too long) keeps the form and the draft;
        // the server's own message is the copy.
        if (issue.value?.number === number) editError.value = toGatewayError(error);
      } finally {
        savingEdit.value = false;
      }
    }

    // ── the header action cluster (registered once; dies with the page) ──
    bar.setActions(() => {
      const current = issue.value;
      // Readers write nothing; the actions are hidden rather than refused.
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
      // The state action first, then Edit as its secondary (the request page's
      // order). Edit only opens the form: while the form is open, or its save
      // is in flight, there is nothing to open, and re-seeding it would drop
      // the draft.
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
        <HkButton
          key="issue-edit"
          variant="ghost"
          size="sm"
          disabled={editing.value || savingEdit.value}
          onClick={openEdit}
        >
          {t("issues.detail.edit")}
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
        const number = current.number;
        const comment = await gateway.createIssueComment(number, body);
        // The page moved to another issue while the post was in flight: the
        // comment belongs to the old one, and its draft was already reset.
        if (issue.value?.number !== number) return;
        draft.value = "";
        if (lane.data.value) {
          lane.data.value = {
            ...lane.data.value,
            comments: [...lane.data.value.comments, comment],
          };
        }
      } catch (error) {
        if (issue.value?.number === current.number) writeError.value = toGatewayError(error);
      } finally {
        posting.value = false;
      }
    }

    // The inline edit form replaces the body while it is open; the labels
    // line under it and the composer stay mounted and usable. Enter in the
    // title saves (the textarea keeps its newline).
    function renderEditForm() {
      const saving = savingEdit.value;
      return (
        <form
          class="noa-issue-edit"
          onSubmit={(event: Event) => {
            event.preventDefault();
            void saveEdit();
          }}
        >
          {editError.value ? (
            <HkAlert
              variant="error"
              message={editError.value.message || t("error.description")}
            />
          ) : null}
          <HkInput
            modelValue={editTitle.value}
            onUpdate:modelValue={(value: string) => {
              editTitle.value = value;
            }}
            label={t("issues.edit.field.title")}
            disabled={saving}
            submitOnEnter={() => {
              void saveEdit();
            }}
            {...{ maxlength: "200" }}
          />
          <HkInput
            modelValue={editBody.value}
            onUpdate:modelValue={(value: string) => {
              editBody.value = value;
            }}
            type="textarea"
            rows={6}
            autoGrow
            autoGrowMax={320}
            label={t("issues.edit.field.body")}
            disabled={saving}
          />
          <div class="noa-issue-edit-actions">
            <HkButton variant="secondary" size="sm" disabled={saving} onClick={cancelEdit}>
              {t("common.cancel")}
            </HkButton>
            <HkButton
              variant="primary"
              size="sm"
              loading={saving}
              disabled={saving || !editChanged.value}
              {...({ title: editSaveTitle.value } as Record<string, string | undefined>)}
              onClick={() => {
                void saveEdit();
              }}
            >
              {saving ? t("issues.edit.saving") : t("issues.edit.save")}
            </HkButton>
          </div>
        </form>
      );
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
        // The edit draft is page state like the composer's: it must not
        // survive to the next issue (whose record it would be compared
        // against, or worse, saved into).
        dropEdit();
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
                          {editing.value
                            ? renderEditForm()
                            : record.body && record.body.trim().length > 0
                              ? <ProseBody content={record.body} />
                              : <p class="noa-muted">{t("issues.detail.noBody")}</p>}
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
                                  <ProseBody content={comment.body} />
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
