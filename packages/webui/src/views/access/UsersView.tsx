import { computed, defineComponent } from "vue";

import { HkAdminTablePage, HkPageHeader } from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { PageState } from "@/components/PageState";
import { useAsyncData, useErrorCopy, useForbiddenPause } from "@/composables/useAsyncData";
import { useRelativeTime, useT } from "@/i18n";

/**
 * Server accounts — the one admin-gated read in the console
 * (`GET /api/v1/users` answers 403 to every other role).
 *
 * Two anatomies, on purpose:
 *
 *  - the list rides the family list scaffold (HkAdminTablePage: header,
 *    loading, empty, table). There is NO create affordance this slice:
 *    issuing a token is a later slice, and a plus that opens nothing is
 *    exactly the dead control the page-chrome grammar forbids,
 *  - a FIRST-LOAD failure renders PageState, which turns the error KIND
 *    into readable copy — a 403 reads "Not allowed / Your role does not
 *    grant access to this view", never a raw HTTP body and never a
 *    silently empty table. The scaffold's `error` prop is a plain alert
 *    string, so it is reserved for a REFRESH failure (`staleError`): a
 *    poll that fails after rows are on screen keeps the rows.
 */
export default defineComponent({
  name: "UsersView",
  setup() {
    const { t } = useT();
    const relativeTime = useRelativeTime();

    const forbidden = useForbiddenPause();
    const users = useAsyncData(forbidden.wrap(() => gateway.listUsers()), {
      poll: true,
      label: () => t("users.title"),
      pause: forbidden.pause,
    });

    const columns = computed(() => [
      { key: "name", title: t("users.col.name"), width: "12rem" },
      { key: "role", title: t("users.col.role"), width: "9rem" },
      { key: "created", title: t("users.col.created"), width: "9rem" },
    ]);

    const rows = computed(() =>
      (users.data.value ?? []).map((user) => ({
        name: user.name,
        role: user.role,
        createdUs: user.created_us,
      })),
    );

    const errorCopy = useErrorCopy(users.error, t);
    const errorText = computed(() =>
      users.error.value
        ? errorCopy.value.title + " — " + errorCopy.value.description
        : undefined,
    );

    // Hard failure = nothing ever loaded; anything else is a stale lane.
    const blocked = computed(() => users.error.value !== null && users.data.value === null);

    /** The role label comes from the table; a role the server may add
     *  later renders as its own name instead of a made-up i18n key. */
    function roleLabel(role: string): string {
      if (role === "admin" || role === "operator" || role === "reader") {
        return t("users.role." + role);
      }
      return role;
    }

    return () => {
      if (blocked.value) {
        return (
          <div class="noa-page">
            <HkPageHeader title={t("users.title")} subtitle={t("users.subtitle")} />
            <PageState error={users.error.value} onRetry={() => void users.reload()} />
          </div>
        );
      }

      return (
        <HkAdminTablePage
          title={t("users.title")}
          subtitle={t("users.subtitle")}
          loading={users.loading.value && users.data.value === null}
          staleError={errorText.value}
          rows={rows.value}
          columns={columns.value}
          rowKey="name"
          emptyTitle={t("users.empty.title")}
          emptyDescription={t("users.empty.description")}
          v-slots={{
            "cell-role": ({ row }: { row: Record<string, unknown> }) =>
              roleLabel(String(row["role"] ?? "")),
            "cell-created": ({ row }: { row: Record<string, unknown> }) => {
              const createdUs = Number(row["createdUs"] ?? 0);
              return createdUs > 0 ? relativeTime(createdUs / 1000) : "—";
            },
          }}
        />
      );
    };
  },
});
