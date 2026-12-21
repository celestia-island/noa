import { computed, defineComponent, type Component, type PropType } from "vue";

import { HkButton, HkEmptyState } from "@celestia-island/hikari";

import { useT } from "@/i18n";
import { useErrorCopy, toGatewayError } from "@/composables/useAsyncData";
import type { GatewayError } from "@/api/types";

/**
 * The console's three non-content states, in one place so every page shows
 * the same anatomy:
 *
 *  - loading  — hikari's loading empty state (a centred spinner in the
 *               library's status region, announced to assistive tech),
 *  - empty    — hikari's empty state with the page's title/description and
 *               an optional action slot (create / retry / open docs),
 *  - error    — the same empty-state anatomy carrying the READABLE error
 *               (title + description from the error kind, never a raw HTTP
 *               body) and a retry button that re-runs the loader.
 *
 * A page renders `<PageState>` INSTEAD of its body; it never hand-writes a
 * spinner, an empty div or a raw exception message.
 */
export const PageState = defineComponent({
  name: "PageState",
  props: {
    loading: { type: Boolean, default: false },
    error: { type: Object as PropType<GatewayError | null>, default: null },
    empty: { type: Boolean, default: false },
    emptyTitle: { type: String, default: "" },
    emptyDescription: { type: String, default: "" },
    /** Icon for the empty state (a hikari-registry component). */
    emptyIcon: { type: [Object, Function] as PropType<Component>, default: undefined },
  },
  emits: { retry: () => true },
  setup(props, { emit, slots }) {
    const { t } = useT();
    const errorRef = computed(() => props.error);
    const copy = useErrorCopy(errorRef, t);

    return () => {
      if (props.loading && !props.error) {
        return <HkEmptyState loading fit="fill" />;
      }
      if (props.error) {
        // Retry is offered for failures a retry can mend. A 403 cannot be
        // retried into a 200 — the role is what it is — so the forbidden
        // state explains itself and offers no dead button.
        const retryable = props.error.kind !== "forbidden";
        return (
          <HkEmptyState
            fit="fill"
            boxed
            title={copy.value.title}
            description={copy.value.description}
            v-slots={
              retryable
                ? {
                    action: () => (
                      <HkButton variant="primary" size="sm" onClick={() => emit("retry")}>
                        {t("common.retry")}
                      </HkButton>
                    ),
                  }
                : undefined
            }
          />
        );
      }
      if (props.empty) {
        return (
          <HkEmptyState
            fit="fill"
            boxed
            title={props.emptyTitle || t("empty.title")}
            description={props.emptyDescription || t("empty.description")}
            icon={props.emptyIcon}
          >
            {slots.action ? { action: () => slots.action?.() } : undefined}
          </HkEmptyState>
        );
      }
      return slots.default?.();
    };
  },
});

