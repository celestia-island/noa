// The milestone line of a merge request Overview (slice 4c): the ONE
// milestone the request points at, as a pill, and an Edit button that
// swaps the pill for a select over the OPEN milestones (plus "None").
//
// The request's milestone is a field of its OWN record (`PrRecord`
// .`milestone`), so this line reads nothing for itself: the parent hands
// the record's current milestone in, and a change goes through
// `prs.milestone.set`, whose answer IS the stored record -- the parent
// adopts it (one request, no re-read), exactly like merge / close do.
//
// The pill paints the catalog TITLE when the catalog is known and the raw
// name otherwise: the record's field is the truth, and a name the catalog
// no longer holds (a delete racing this page's read) is shown as what it
// is rather than hidden. To keep the Overview's read-once character the
// catalog is read only when there is a name to resolve, and again on Edit
// so the select offers what the server has NOW; a failed read stays inline
// as a quiet line (the pill falls back to the name), never a page error.
//
// Readers edit nothing: the server refuses the write, so the affordance is
// not shown (the labels line's rule).

import { computed, defineComponent, ref, watch, type PropType } from "vue";

import { HkAlert, HkBadge, HkButton, HkPopupSelect, formatDate } from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { GatewayError, MergeRequestRecord } from "@/api/types";
import type { MilestoneRecord } from "@/bindings";
import { toGatewayError, useAsyncData } from "@/composables/useAsyncData";
import { useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

import "./merge.scss";

/** The select's "no milestone" value: a name the catalog can never hold. */
const NONE = "";

export const MrMilestone = defineComponent({
  name: "MrMilestone",
  props: {
    /** The merge request number whose milestone this line shows. */
    number: { type: Number, required: true },
    /** The record's current milestone (a catalog name); null = none. */
    milestone: { type: String as PropType<string | null>, default: null },
  },
  emits: {
    /** The stored record `prs.milestone.set` answered with. */
    set: (_record: MergeRequestRecord) => true,
  },
  setup(props, { emit }) {
    const { t } = useT();
    const session = useSessionStore();
    const readOnly = computed(() => session.identity?.role === "reader");

    const catalog = useAsyncData<MilestoneRecord[]>(() => gateway.listMilestones(), {
      poll: false,
      immediate: false,
    });

    // Resolve the pill only when there is a name to resolve; an unset
    // milestone costs no read until the editor opens.
    watch(
      () => props.milestone,
      (name) => {
        if (name !== null && !catalog.settled.value) void catalog.reload();
      },
      { immediate: true },
    );

    const known = computed<MilestoneRecord | null>(() => {
      const name = props.milestone;
      if (name === null) return null;
      return catalog.data.value?.find((milestone) => milestone.name === name) ?? null;
    });

    const pillLabel = computed(() => known.value?.title ?? props.milestone ?? "");
    const dueLabel = computed(() => {
      const due = known.value?.due_us;
      // Unix microseconds -> the date-only rendering (the due day).
      return due === undefined || due === null ? "" : formatDate(due / 1000);
    });

    const editing = ref(false);
    const saving = ref(false);
    const error = ref<GatewayError | null>(null);

    // The select is enabled only by a catalog read that settled WELL for THIS
    // editor session: the lane's `settled` stays true after a failed read (it
    // keeps its previous data), so the session tracks its own verdict.
    const catalogReady = ref(false);

    async function openEditor(): Promise<void> {
      error.value = null;
      editing.value = true;
      catalogReady.value = false;
      // Milestones change while the page sits open: re-read so the select
      // offers what the server has now (a failed read keeps the last list
      // and shows the failure inline).
      await catalog.reload();
      // A failed read leaves only "No milestone" on the list: picking it would
      // CLEAR the record by accident, so the select waits for a good read.
      catalogReady.value = catalog.error.value === null && catalog.data.value !== null;
    }

    function closeEditor(): void {
      if (saving.value) return;
      editing.value = false;
      error.value = null;
    }

    // Open milestones are offered; the CURRENT one is kept in the list even
    // when closed so re-selecting it stays possible and it never reads as
    // "None" while the record still names it.
    const options = computed(() => [
      { value: NONE, label: t("mr.milestone.none") },
      ...(catalog.data.value ?? [])
        .filter(
          (milestone) => milestone.state === "open" || milestone.name === props.milestone,
        )
        .map((milestone) => ({ value: milestone.name, label: milestone.title })),
    ]);

    async function pick(value: string): Promise<void> {
      if (saving.value) return;
      if ((value === NONE ? null : value) === props.milestone) {
        editing.value = false;
        return;
      }
      saving.value = true;
      error.value = null;
      try {
        const record = await gateway.setPrMilestone(props.number, value === NONE ? null : value);
        emit("set", record);
        editing.value = false;
      } catch (caught) {
        error.value = toGatewayError(caught);
      } finally {
        saving.value = false;
      }
    }

    // A different request is a different milestone; the editor closes.
    watch(
      () => props.number,
      () => {
        editing.value = false;
        error.value = null;
      },
    );

    return () => {
      const name = props.milestone;
      return (
        <div class="noa-milestone">
          <div class="noa-milestone-line">
            <span class="noa-fact-label">{t("mr.milestone.title")}</span>
            {editing.value ? (
              <div class="noa-milestone-editor">
                <HkPopupSelect
                  modelValue={name ?? NONE}
                  options={options.value}
                  placeholder={t("mr.milestone.none")}
                  size="sm"
                  hideLabel
                  label={t("mr.milestone.title")}
                  // Disabled until a catalog read settled WELL for this editor
                  // session (a failed read leaves only "No milestone" on the
                  // list; picking it would clear the record by accident).
                  disabled={saving.value || !catalogReady.value}
                  onUpdate:modelValue={(value: string) => {
                    void pick(value);
                  }}
                />
                <HkButton variant="ghost" size="sm" disabled={saving.value} onClick={closeEditor}>
                  {t("common.cancel")}
                </HkButton>
              </div>
            ) : name !== null ? (
              // The raw catalog name rides the wrapper's title: the pill
              // shows the title, the name is what an operator types.
              <span class="noa-milestone-pill" title={name}>
                <HkBadge size="sm">{pillLabel.value}</HkBadge>
              </span>
            ) : (
              <span class="noa-muted">{t("mr.milestone.none")}</span>
            )}
            {known.value && (dueLabel.value || known.value.state === "closed") ? (
              <span class="noa-muted noa-milestone-meta">
                {known.value.state === "closed" ? t("state.closed") : null}
                {known.value.state === "closed" && dueLabel.value ? " · " : ""}
                {dueLabel.value ? t("mr.milestone.due", { date: dueLabel.value }) : null}
              </span>
            ) : null}
            {editing.value || readOnly.value ? null : (
              <HkButton variant="ghost" size="sm" onClick={() => void openEditor()}>
                {t("mr.milestone.edit")}
              </HkButton>
            )}
          </div>
          {error.value ? (
            <HkAlert variant="error" message={error.value.message || t("error.description")} />
          ) : catalog.error.value && editing.value ? (
            <p class="noa-muted">{t("mr.milestone.loadError")}</p>
          ) : null}
        </div>
      );
    };
  },
});
