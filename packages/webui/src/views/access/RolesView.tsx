import { computed, defineComponent } from "vue";

import { HkCard, HkPageHeader, HkStatCard } from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { PageState } from "@/components/PageState";
import { useAsyncData, useForbiddenPause } from "@/composables/useAsyncData";
import { useT } from "@/i18n";

/** The three server roles (`server::user_registry::ROLES`). */
type GlobalRole = "admin" | "operator" | "reader";

interface RoleDescriptor {
  role: GlobalRole;
  /** KPI dot tone — the tone never colours the text. */
  tone: "primary" | "info" | "muted";
  /** The role's explanatory copy from the message table. */
  descriptionKey: string;
}

const ROLE_ROWS: RoleDescriptor[] = [
  { role: "admin", tone: "primary", descriptionKey: "roles.admin.description" },
  { role: "operator", tone: "info", descriptionKey: "roles.operator.description" },
  { role: "reader", tone: "muted", descriptionKey: "roles.reader.description" },
];

/**
 * The three global roles and what they mean on this server.
 *
 * The role LIST is static (the server validates against exactly these
 * three names), so it never depends on a request; only the per-role
 * ACCOUNT COUNT is derived from the admin-only user list. That lane
 * degrades on its own: a reader gets PageState's forbidden copy in the
 * count band while the role definitions keep rendering, because a page
 * that hides its subject behind a permission error would be a dead end.
 *
 * The explanatory card per role carries the role's own description plus
 * its account count; the count line is simply omitted while the
 * admin-only user lane is unavailable, because the count band above the
 * cards already explains why it has no number.
 */
export default defineComponent({
  name: "RolesView",
  setup() {
    const { t } = useT();

    const forbidden = useForbiddenPause();
    const users = useAsyncData(forbidden.wrap(() => gateway.listUsers()), {
      poll: true,
      label: () => t("users.title"),
      pause: forbidden.pause,
    });

    const counts = computed<Record<GlobalRole, number | null>>(() => {
      const rows = users.data.value;
      if (!rows) return { admin: null, operator: null, reader: null };
      const result: Record<GlobalRole, number | null> = { admin: 0, operator: 0, reader: 0 };
      for (const user of rows) {
        if (user.role === "admin") result.admin = (result.admin ?? 0) + 1;
        else if (user.role === "operator") result.operator = (result.operator ?? 0) + 1;
        else if (user.role === "reader") result.reader = (result.reader ?? 0) + 1;
      }
      return result;
    });

    function roleLabel(role: GlobalRole): string {
      return t("users.role." + role);
    }

    return () => (
      <div class="noa-page">
        <HkPageHeader title={t("roles.title")} subtitle={t("roles.subtitle")} />

        <PageState
          loading={users.loading.value && users.data.value === null}
          error={users.error.value}
          empty={users.data.value !== null && users.data.value.length === 0}
          emptyTitle={t("users.empty.title")}
          emptyDescription={t("users.empty.description")}
          onRetry={() => void users.reload()}
        >
          {{
            default: () => (
              <section class="noa-grid-cards">
                {ROLE_ROWS.map((entry) => (
                  <HkStatCard
                    key={entry.role}
                    label={roleLabel(entry.role)}
                    value={counts.value[entry.role] ?? "—"}
                    tone={entry.tone}
                    variant="chip"
                    hint={t("users.title")}
                  />
                ))}
              </section>
            ),
          }}
        </PageState>

        <section class="noa-grid-cards">
          {ROLE_ROWS.map((entry) => {
            const count = counts.value[entry.role];
            return (
              <HkCard key={entry.role} title={roleLabel(entry.role)}>
                <div class="noa-stack">
                  <div class="noa-muted">{t(entry.descriptionKey)}</div>
                  {count !== null ? <div>{t("roles.accountCount", { count })}</div> : null}
                </div>
              </HkCard>
            );
          })}
        </section>
      </div>
    );
  },
});
