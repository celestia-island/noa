// The merge gate previewed (`prs.mergeStatus`) on the merge request Overview.
//
// The server runs the SAME evaluation `prs.merge` enforces and reports every
// applicable check instead of a refusal: this card lists them with the
// server's own detail ("no gate", the review gate's blocking text, the
// conflicted paths) and an overall Mergeable / Blocked chip. The one
// action the preview changes is the Merge button: when the status names a
// merge conflict the header disables it with an explanatory hint, so the
// user sees the 409 before clicking instead of after. Every other gate stays
// the server's to refuse, with the review summary explaining it as before.
//
// A failed status read is an inline error with Retry inside this card -- the
// page (the record, the facts, the review chip) stands on its own.

import { computed, defineComponent, type PropType } from "vue";

import { HkButton, HkCard, HkStatusPill } from "@celestia-island/hikari";

import type { GatewayError } from "@/api/types";
import type { MergeStatusResult } from "@/bindings";
import { useErrorCopy } from "@/composables/useAsyncData";
import { useT } from "@/i18n";

import "./merge.scss";

/** Stable check ids the server reports, mapped to their localized labels; an
 *  id this build does not know yet falls back to its raw wire spelling. */
const CHECK_LABEL_KEYS: Record<string, string> = {
  state_open: "mr.mergeStatus.check.state_open",
  workspaces: "mr.mergeStatus.check.workspaces",
  snapshots: "mr.mergeStatus.check.snapshots",
  policy_readable: "mr.mergeStatus.check.policy_readable",
  verify_claim: "mr.mergeStatus.check.verify_claim",
  approvals: "mr.mergeStatus.check.approvals",
  conflicts: "mr.mergeStatus.check.conflicts",
  policy_preserved: "mr.mergeStatus.check.policy_preserved",
};

function checkLabel(t: (key: string) => string, id: string): string {
  const key = CHECK_LABEL_KEYS[id];
  return key ? t(key) : id;
}

function isMergeStatus(value: unknown): value is MergeStatusResult {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const candidate = value as Partial<MergeStatusResult>;
  return (
    typeof candidate.mergeable === "boolean" &&
    Array.isArray(candidate.checks) &&
    Array.isArray(candidate.conflicts) &&
    Array.isArray(candidate.blocking)
  );
}

/** The conflicted paths a status names, or none when the status is absent or
 *  malformed (a read that has not landed, or a failed one). Only a status
 *  that actually reports a conflict disables the Merge action. */
export function mergeConflictPaths(status: MergeStatusResult | null): string[] {
  return isMergeStatus(status) ? status.conflicts : [];
}

export const MrMergeStatus = defineComponent({
  name: "MrMergeStatus",
  props: {
    /** The status the page read; null before it lands. */
    status: { type: Object as PropType<MergeStatusResult | null>, default: null },
    /** Why the status could not load, when it could not. */
    error: { type: Object as PropType<GatewayError | null>, default: null },
  },
  emits: {
    /** The inline failure's Retry: the page re-reads the status. */
    retry: () => true,
  },
  setup(props, { emit }) {
    const { t } = useT();
    const status = computed<MergeStatusResult | null>(() =>
      isMergeStatus(props.status) ? props.status : null,
    );
    const errorRef = computed(() => props.error);
    const errorCopy = useErrorCopy(errorRef, t);

    return () => {
      const value = status.value;
      return (
        <HkCard title={t("mr.mergeStatus.title")}>
          <div class="noa-merge-status">
            {value ? (
              <>
                <div class="noa-merge-status-head">
                  <HkStatusPill
                    state={value.mergeable ? "ok" : "warn"}
                    label={
                      value.mergeable
                        ? t("mr.mergeStatus.mergeable")
                        : t("mr.mergeStatus.blocked")
                    }
                  />
                </div>
                <ul class="noa-merge-status-checks">
                  {value.checks.map((check) => (
                    <li
                      key={check.id}
                      class="noa-merge-status-check"
                      data-check={check.id}
                      data-ok={check.ok ? "true" : "false"}
                    >
                      <span
                        class={check.ok ? "noa-merge-status-ok" : "noa-merge-status-fail"}
                        aria-hidden="true"
                      >
                        {check.ok ? "✓" : "✗"}
                      </span>
                      <span class="noa-merge-status-copy">
                        <span class="noa-merge-status-label">{checkLabel(t, check.id)}</span>
                        <span class="noa-muted noa-merge-status-detail">{check.detail}</span>
                      </span>
                    </li>
                  ))}
                </ul>
                {value.conflicts.length > 0 ? (
                  <div class="noa-merge-status-conflicts">
                    <span class="noa-fact-label">{t("mr.mergeStatus.conflicts")}</span>
                    <ul class="noa-merge-status-conflict-list">
                      {value.conflicts.map((conflict) => (
                        <li key={conflict} class="noa-mono">
                          {conflict}
                        </li>
                      ))}
                    </ul>
                  </div>
                ) : null}
              </>
            ) : props.error ? (
              <div class="noa-merge-status-error">
                <span class="noa-muted">
                  {errorCopy.value.title + " — " + errorCopy.value.description}
                </span>
                <HkButton
                  variant="ghost"
                  size="sm"
                  onClick={() => {
                    emit("retry");
                  }}
                >
                  {t("common.retry")}
                </HkButton>
              </div>
            ) : (
              <p class="noa-muted">{t("common.loading")}</p>
            )}
          </div>
        </HkCard>
      );
    };
  },
});
