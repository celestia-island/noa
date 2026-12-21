import { defineComponent } from "vue";
import { RouterLink } from "vue-router";

import { HkEmptyState } from "@celestia-island/hikari";

import { useT } from "@/i18n";

/**
 * Unknown route: the shell's one empty state, carrying the navigation
 * error copy and the way back — no dead end, no invented copy.
 */
export default defineComponent({
  name: "NotFoundView",
  setup() {
    const { t } = useT();

    // The empty state IS the page here (fit="fill" stretches to the
    // shell's content host), so no page wrapper would add anything.
    return () => (
      <HkEmptyState
        fit="fill"
        boxed
        title={t("error.notFound.title")}
        description={t("error.notFound.description")}
      >
        {{
          action: () => (
            <RouterLink class="noa-link" to="/">
              {t("common.back")}
            </RouterLink>
          ),
        }}
      </HkEmptyState>
    );
  },
});
