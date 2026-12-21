import { computed, defineComponent, ref } from "vue";

import {
  HkAlert,
  HkButton,
  HkCard,
  HkInput,
  HkPageHeader,
  HkSelect,
  HkStatusPill,
  type PillState,
} from "@celestia-island/hikari";

import { serverToken } from "@/api/gateway";
import { NOA_DOCS_URL } from "@/constants";
import { NOA_LANGUAGE_OPTIONS, setNoaLocale, useLocale, useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

import "./settings.scss";

/**
 * Console preferences: which server this browser talks to, the console
 * language, and the build/version facts.
 *
 * Read-once by design — the session store already lives in memory, so
 * there is no loader, no poll and no refresh affordance: the connection
 * pill reads the store's live state, and Apply re-probes through
 * `session.connect`. Every section is an HkCard; the form is bounded so a
 * single-line input does not stretch across a wide console.
 */
export default defineComponent({
  name: "SettingsView",
  setup() {
    const { t } = useT();
    const session = useSessionStore();
    const locale = useLocale();

    const serverUrl = ref(session.serverUrl);
    const token = ref(serverToken());
    const busy = ref(false);
    const failed = ref(false);

    const languages = NOA_LANGUAGE_OPTIONS.map((option) => ({
      value: option.code,
      label: option.label,
    }));

    const pill = computed<{ state: PillState; label: string }>(() => {
      switch (session.state) {
        case "connected":
          return { state: "ok", label: t("header.connected") };
        case "connecting":
        case "reconnecting":
          return { state: "warn", label: t("common.loading") };
        case "disconnected":
          return { state: "error", label: t("header.disconnected") };
        default:
          return { state: "unknown", label: t("header.disconnected") };
      }
    });

    const connectionLine = computed(() => {
      if (session.state === "connected") {
        return t("settings.connection.ok", { url: session.serverUrl });
      }
      if (session.state === "disconnected") {
        return t("settings.connection.failed", { url: session.serverUrl });
      }
      return "";
    });

    async function apply(): Promise<void> {
      if (busy.value) return;
      busy.value = true;
      failed.value = false;
      try {
        failed.value = !(await session.connect(serverUrl.value, token.value));
      } finally {
        busy.value = false;
      }
    }

    function disconnect(): void {
      session.forgetToken();
      token.value = "";
      serverUrl.value = session.serverUrl;
      failed.value = false;
    }

    return () => (
      <div class="noa-page">
        <HkPageHeader title={t("settings.title")} subtitle={t("settings.subtitle")} />

        <HkCard title={t("settings.section.connection")}>
          <div class="noa-settings-form">
            <div class="noa-row noa-settings-status">
              <HkStatusPill
                state={pill.value.state}
                label={pill.value.label}
                latencyMs={session.latencyMs ?? undefined}
              />
              {connectionLine.value ? (
                <span class="noa-muted noa-settings-line">{connectionLine.value}</span>
              ) : null}
            </div>
            <HkInput
              modelValue={serverUrl.value}
              onUpdate:modelValue={(value: string) => { serverUrl.value = value; }}
              label={t("settings.serverUrl")}
              placeholder="https://noa.example"
              autocomplete="url"
              submitOnEnter={() => void apply()}
            />
            <HkInput
              modelValue={token.value}
              onUpdate:modelValue={(value: string) => { token.value = value; }}
              label={t("settings.token")}
              type="password"
              autocomplete="current-password"
              submitOnEnter={() => void apply()}
            />
            {failed.value ? <HkAlert variant="error" message={t("connect.failed")} /> : null}
            <div class="noa-settings-actions">
              <HkButton
                variant="primary"
                disabled={busy.value || !serverUrl.value.trim() || !token.value.trim()}
                loading={busy.value}
                onClick={() => void apply()}
              >
                {t("settings.connect")}
              </HkButton>
              <HkButton
                variant="ghost"
                disabled={busy.value || !session.configured}
                onClick={disconnect}
              >
                {t("settings.disconnect")}
              </HkButton>
            </div>
          </div>
        </HkCard>

        <HkCard title={t("settings.section.language")}>
          <div class="noa-settings-form">
            <HkSelect
              modelValue={locale.value}
              onUpdate:modelValue={(code: string) => setNoaLocale(code)}
              options={languages}
              label={t("header.language")}
              panelTitle={t("settings.section.language")}
            />
            <p class="noa-muted noa-settings-description">{t("settings.language.description")}</p>
          </div>
        </HkCard>

        <HkCard title={t("settings.section.about")}>
          <div class="noa-facts">
            <div class="noa-fact">
              <span class="noa-fact-label">{t("settings.about.version")}</span>
              <span class="noa-mono">{__APP_VERSION__}</span>
            </div>
            <div class="noa-fact">
              <span class="noa-fact-label">{t("footer.docs")}</span>
              <a class="noa-link" href={NOA_DOCS_URL} target="_blank" rel="noopener noreferrer">
                {NOA_DOCS_URL}
              </a>
            </div>
          </div>
        </HkCard>
      </div>
    );
  },
});
