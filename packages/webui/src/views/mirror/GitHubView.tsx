import { computed, defineComponent } from "vue";

import { HkCard, HkPageHeader, HkStatusPill } from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { PageState } from "@/components/PageState";
import { useAsyncData } from "@/composables/useAsyncData";
import { useT } from "@/i18n";

interface GithubBridgeState {
  configured: boolean;
  installations: unknown[];
}

/** The GitHub App installation list is GitHub's own payload; the console
 *  only reads the account login for the summary and never assumes more. */
function installationAccount(entry: unknown): string {
  if (entry === null || typeof entry !== "object") return "";
  const account = (entry as Record<string, unknown>)["account"];
  if (account === null || typeof account !== "object") return "";
  const login = (account as Record<string, unknown>)["login"];
  return typeof login === "string" ? login : "";
}

/**
 * The GitHub bridge — whether this server holds a GitHub App and which
 * installations it can reach.
 *
 * Read-only and read-once (a bridge is configuration, not a stream): one
 * probe of `GET /api/v1/github/config`, then the installation list ONLY
 * when the bridge is configured (the installations route answers 503
 * otherwise). The console NEVER calls `/api/v1/github/token` — that
 * endpoint mints a live credential — and never renders a token; the
 * bridge exposes the installation SUMMARY, not install credentials.
 */
export default defineComponent({
  name: "GitHubView",
  setup() {
    const { t } = useT();

    const bridge = useAsyncData<GithubBridgeState>(async () => {
      const config = await gateway.getGithubConfig();
      if (!config.configured) return { configured: false, installations: [] };
      return { configured: true, installations: await gateway.listGithubInstallations() };
    }, { poll: false });

    const accounts = computed(() =>
      (bridge.data.value?.installations ?? [])
        .map(installationAccount)
        .filter((account) => account.length > 0),
    );

    return () => {
      const state = bridge.data.value;
      const summary = state ? t("common.showing", { count: state.installations.length }) : "";

      return (
        <div class="noa-page">
          <HkPageHeader title={t("nav.githubBridge")} subtitle={t("github.subtitle")} />

          <PageState
            loading={bridge.loading.value && state === null}
            error={bridge.error.value}
            empty={state !== null && !state.configured}
            emptyTitle={t("github.notConfigured.title")}
            emptyDescription={t("github.notConfigured.description")}
            onRetry={() => void bridge.reload()}
          >
            {{
              default: () => (
                <HkCard title={t("nav.githubBridge")}>
                  <div class="noa-facts">
                    <div class="noa-fact">
                      <span class="noa-fact-label">{t("common.status")}</span>
                      <HkStatusPill state="ok" label={t("github.configured")} />
                    </div>
                    <div class="noa-fact">
                      <span class="noa-fact-label">{t("github.installations")}</span>
                      <span class="noa-mono">
                        {accounts.value.length > 0
                          ? summary + " · " + accounts.value.join(", ")
                          : summary}
                      </span>
                    </div>
                  </div>
                </HkCard>
              ),
            }}
          </PageState>
        </div>
      );
    };
  },
});
