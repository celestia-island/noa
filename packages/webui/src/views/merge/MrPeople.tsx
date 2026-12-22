// The people lines of a merge request Overview (slice 4d): the ONE
// assignee and the reviewers, both fields of the request's OWN record
// (`PrRecord`.`assignee` / `reviewers`), painted as badges carrying the
// identity NAME (the server has no avatars) and edited in place.
//
// Every name is an identity the server's USER REGISTRY knows, so the editor
// offers exactly what `users.list` answers (plus the bootstrap identity,
// which is never a registry row), and the request's own author is never a
// reviewer option -- the server refuses a self-review, so offering it would
// be a lie. A change goes through `prs.assignee.set` / `prs.reviewers.set`,
// whose answer IS the stored record: the parent adopts it (one request, no
// re-read), exactly like the milestone line.
//
// A reviewer who already approved wears a check mark, cross-referenced from
// `prs.reviews.list` (the review model the Discussion tab already loads):
// the read runs only while there is a reviewer to resolve, and a failed one
// simply paints no marks -- never a page error.
//
// `users.list` is ADMIN-only on the server: a reader edits nothing (the
// affordance is not shown), and an OPERATOR's read answers the guard's 403.
// That verdict is a fact about the role, not a failure of the page: the
// lines stay read-only, quietly. Any other failed read hides the affordances
// too (an editor over no options could only clear the fields) and offers a
// retry.

import { computed, defineComponent, ref, watch, type PropType } from "vue";

import { HkAlert, HkBadge, HkButton, HkCheckbox, HkPopupSelect } from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { GatewayError, type MergeRequestRecord } from "@/api/types";
import type { PrReview, UserRecord } from "@/bindings";
import { assignableIdentities, reviewerIdentities } from "@/components/people";
import { toGatewayError, useAsyncData } from "@/composables/useAsyncData";
import { useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

import "./merge.scss";

/** The assignee select's "nobody" value: a name the registry can never hold. */
const NONE = "";

export const MrPeople = defineComponent({
  name: "MrPeople",
  props: {
    /** The merge request number whose people these lines show. */
    number: { type: Number, required: true },
    /** The record's current assignee (an identity name); null = unassigned. */
    assignee: { type: String as PropType<string | null>, default: null },
    /** The record's current reviewers (identity names, sorted). */
    reviewers: { type: Array as PropType<string[]>, default: () => [] },
    /** The gate author (`created_by`, else `author`): never a reviewer option. */
    author: { type: String, required: true },
  },
  emits: {
    /** The stored record `prs.assignee.set` / `prs.reviewers.set` answered with. */
    set: (_record: MergeRequestRecord) => true,
  },
  setup(props, { emit }) {
    const { t } = useT();
    const session = useSessionStore();
    const readOnly = computed(() => session.identity?.role === "reader");

    // The registry, read once on mount for every role that may edit: the
    // Edit affordances depend on the answer (a 403 is the operator's
    // verdict and hides them), so unlike the milestone catalog this cannot
    // wait for the editor to open. A reader never asks: the guard would
    // only refuse.
    const forbidden = ref(false);
    const users = useAsyncData<UserRecord[]>(
      async () => {
        try {
          return await gateway.listUsers();
        } catch (caught) {
          if (caught instanceof GatewayError && caught.kind === "forbidden") forbidden.value = true;
          throw caught;
        }
      },
      { poll: false, immediate: !readOnly.value },
    );
    // Edit only over a list that settled well from a role the server admits.
    const canEdit = computed(() => !readOnly.value && !forbidden.value && users.data.value !== null);

    const identities = computed(() => assignableIdentities(users.data.value));
    const assigneeOptions = computed(() => [
      { value: NONE, label: t("mr.assignee.none") },
      ...identities.value.map((name) => ({ value: name, label: name })),
    ]);
    // The author never reviews their own request; everything else is offered.
    const reviewerOptions = computed(() => reviewerIdentities(users.data.value, props.author));

    // The approval marks: read only while there is a reviewer to resolve,
    // and dropped when the list empties so a mark never outlives its name.
    const reviews = useAsyncData<PrReview[]>(() => gateway.listReviews(props.number), {
      poll: false,
      immediate: false,
    });
    watch(
      () => [props.number, props.reviewers.length] as const,
      ([, count]) => {
        if (count === 0) {
          reviews.data.value = null;
          reviews.error.value = null;
          return;
        }
        void reviews.reload();
      },
      { immediate: true },
    );
    const approved = computed(
      () => new Set((reviews.data.value ?? []).filter((review) => review.verdict === "approved").map((review) => review.author)),
    );

    const editingAssignee = ref(false);
    const editingReviewers = ref(false);
    const selected = ref<Set<string>>(new Set());
    const saving = ref(false);
    const error = ref<GatewayError | null>(null);

    // The editors are enabled only by a registry read that settled WELL for
    // THIS editor session: the lane's `settled` stays true after a failed
    // read (it keeps its previous data), so the session tracks its own
    // verdict -- a select over no options could only clear the field.
    const peopleReady = ref(false);

    function closeEditors(): void {
      if (saving.value) return;
      editingAssignee.value = false;
      editingReviewers.value = false;
      error.value = null;
    }

    /** The way out of a failed registry read (a retry inside an error state
     *  is the one legitimate reload control in the console). */
    function retryUsers(): void {
      void users.reload();
    }

    async function openAssignee(): Promise<void> {
      closeEditors();
      editingAssignee.value = true;
      peopleReady.value = false;
      // The registry changes while the page sits open: re-read so the select
      // offers what the server has now.
      await users.reload();
      peopleReady.value = !forbidden.value && users.error.value === null && users.data.value !== null;
    }

    async function openReviewers(): Promise<void> {
      closeEditors();
      editingReviewers.value = true;
      peopleReady.value = false;
      await users.reload();
      if (forbidden.value || users.error.value !== null || users.data.value === null) {
        selected.value = new Set();
        return;
      }
      // Seed the checklist from the FRESH registry: a reviewer the registry
      // lost is not sent back.
      const known = new Set(identities.value);
      selected.value = new Set(props.reviewers.filter((name) => known.has(name)));
      peopleReady.value = true;
    }

    async function pickAssignee(value: string): Promise<void> {
      if (saving.value || !peopleReady.value) return;
      const next = value === NONE ? null : value;
      if (next === props.assignee) {
        editingAssignee.value = false;
        return;
      }
      saving.value = true;
      error.value = null;
      try {
        emit("set", await gateway.setPrAssignee(props.number, next));
        editingAssignee.value = false;
      } catch (caught) {
        error.value = toGatewayError(caught);
      } finally {
        saving.value = false;
      }
    }

    function toggle(name: string, checked: boolean): void {
      if (saving.value) return;
      const next = new Set(selected.value);
      if (checked) next.add(name);
      else next.delete(name);
      selected.value = next;
    }

    async function saveReviewers(): Promise<void> {
      if (saving.value || !peopleReady.value) return;
      saving.value = true;
      error.value = null;
      try {
        // A set is distinct by construction; sorted for the server's
        // canonical spelling, so the answer matches what was sent.
        emit("set", await gateway.setPrReviewers(props.number, [...selected.value].sort()));
        editingReviewers.value = false;
      } catch (caught) {
        error.value = toGatewayError(caught);
      } finally {
        saving.value = false;
      }
    }

    // A different request is a different set of people; the editors close.
    watch(
      () => props.number,
      () => {
        editingAssignee.value = false;
        editingReviewers.value = false;
        error.value = null;
      },
    );

    function renderEditButton(open: () => void, key: string) {
      return (
        <HkButton key={key} variant="ghost" size="sm" onClick={open}>
          {t("mr.people.edit")}
        </HkButton>
      );
    }

    function renderAssignee() {
      const name = props.assignee;
      return (
        <div class="noa-people-line" data-field="assignee">
          <span class="noa-fact-label">{t("mr.assignee.title")}</span>
          {editingAssignee.value ? (
            <div class="noa-people-editor">
              <HkPopupSelect
                modelValue={name ?? NONE}
                options={assigneeOptions.value}
                placeholder={t("mr.assignee.none")}
                size="sm"
                hideLabel
                label={t("mr.assignee.title")}
                disabled={saving.value || !peopleReady.value}
                onUpdate:modelValue={(value: string) => {
                  void pickAssignee(value);
                }}
              />
              <HkButton variant="ghost" size="sm" disabled={saving.value} onClick={closeEditors}>
                {t("common.cancel")}
              </HkButton>
            </div>
          ) : name !== null ? (
            <span class="noa-people-pill" title={name}>
              <HkBadge size="sm">{name}</HkBadge>
            </span>
          ) : (
            <span class="noa-muted">{t("mr.assignee.none")}</span>
          )}
          {editingAssignee.value || !canEdit.value ? null : renderEditButton(() => void openAssignee(), "edit-assignee")}
        </div>
      );
    }

    function renderReviewers() {
      const list = props.reviewers;
      return (
        <div class="noa-people-line" data-field="reviewers">
          <span class="noa-fact-label">{t("mr.reviewers.title")}</span>
          {list.length > 0 ? (
            <div class="noa-people-badges">
              {list.map((name) => (
                <span
                  key={name}
                  class="noa-people-pill"
                  title={name}
                  data-approved={approved.value.has(name) ? "" : undefined}
                >
                  <HkBadge size="sm">{name}</HkBadge>
                  {approved.value.has(name) ? (
                    <span class="noa-people-check" title={t("mr.review.verdict.approved")} aria-label={t("mr.review.verdict.approved")}>
                      ✓
                    </span>
                  ) : null}
                </span>
              ))}
            </div>
          ) : (
            <span class="noa-muted">{t("mr.reviewers.none")}</span>
          )}
          {editingReviewers.value || !canEdit.value ? null : renderEditButton(() => void openReviewers(), "edit-reviewers")}
        </div>
      );
    }

    function renderReviewersEditor() {
      const options = reviewerOptions.value;
      return (
        <div class="noa-people-reviewers-editor" data-field="reviewers-editor">
          <span class="noa-fact-label">{t("mr.reviewers.editor.title")}</span>
          {options.length === 0 ? (
            <p class="noa-muted">{t("mr.reviewers.editor.empty")}</p>
          ) : (
            <div class="noa-people-options">
              {options.map((name) => (
                <div class="noa-people-option" data-identity={name} key={name}>
                  {/* The checkbox reaches its <label>, so the input carries the
                      identity name as its accessible name. */}
                  <HkCheckbox
                    modelValue={selected.value.has(name)}
                    onUpdate:modelValue={(checked: boolean) => toggle(name, checked)}
                    label={name}
                    size="sm"
                    disabled={saving.value || !peopleReady.value}
                  />
                </div>
              ))}
            </div>
          )}
          <div class="noa-people-editor">
            <HkButton variant="ghost" size="sm" disabled={saving.value} onClick={closeEditors}>
              {t("common.cancel")}
            </HkButton>
            <HkButton
              variant="primary"
              size="sm"
              loading={saving.value}
              disabled={saving.value || !peopleReady.value}
              onClick={() => void saveReviewers()}
            >
              {saving.value ? t("mr.reviewers.editor.saving") : t("mr.reviewers.editor.save")}
            </HkButton>
          </div>
        </div>
      );
    }

    return () => (
      <div class="noa-people">
        {renderAssignee()}
        {renderReviewers()}
        {editingReviewers.value ? renderReviewersEditor() : null}
        {error.value ? (
          <HkAlert variant="error" message={error.value.message || t("error.description")} />
        ) : null}
        {users.error.value && !forbidden.value ? (
          <p class="noa-muted noa-people-load-error">
            {t("mr.people.loadError")}{" "}
            <HkButton variant="ghost" size="sm" onClick={retryUsers}>
              {t("common.retry")}
            </HkButton>
          </p>
        ) : null}
      </div>
    );
  },
});
