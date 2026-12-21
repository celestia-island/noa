import { defineComponent, ref } from "vue";
import { useRouter } from "vue-router";

import { HkAlert, HkAuthCard, HkAuthScreen, HkButton, HkInput } from "@celestia-island/hikari";

import { serverBaseUrl, serverToken } from "@/api/gateway";
import { NOA_DOCS_URL } from "@/constants";
import { useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

/**
 * First-run / signed-out surface: the console has no session yet.
 *
 * It is an AUTH SCREEN in hikari's family sense (HkAuthScreen + HkAuthCard),
 * not a hand-rolled centered form: the same shell every other celestia
 * login surface uses, so the surrounding geometry, the card, the focus
 * order and the error slot are the library's — only the fields are ours.
 * Today the server authenticates with a bearer token; when the family
 * identity (kirino) lands on this server, this card grows the SSO button and
 * the token fields stay as the operator fallback.
 */
export default defineComponent({
  name: "ConnectView",
  setup() {
    const { t } = useT();
    const session = useSessionStore();
    const router = useRouter();
    const base = ref(serverBaseUrl());
    const token = ref(serverToken());
    const busy = ref(false);
    const failed = ref(false);

    async function submit() {
      if (busy.value) return;
      busy.value = true;
      failed.value = false;
      try {
        const ok = await session.connect(base.value, token.value);
        failed.value = !ok;
        if (ok) {
          void router.replace("/");
        }
      } finally {
        busy.value = false;
      }
    }

    return () => (
      <HkAuthScreen
        compliance={[{ title: t("footer.docs"), url: NOA_DOCS_URL }]}
      >
        <HkAuthCard
          title={t("connect.title")}
          subtitle={t("connect.subtitle")}
        >
          {{
            default: () => (
              <form
                class="noa-connect-form"
                onSubmit={(event: Event) => {
                  event.preventDefault();
                  void submit();
                }}
              >
                <HkInput
                  modelValue={base.value}
                  onUpdate:modelValue={(value: string) => { base.value = value; }}
                  label={t("connect.serverUrl")}
                  placeholder="https://noa.example"
                  autocomplete="url"
                />
                <HkInput
                  modelValue={token.value}
                  onUpdate:modelValue={(value: string) => { token.value = value; }}
                  label={t("connect.token")}
                  type="password"
                  autocomplete="current-password"
                />
                {failed.value && (
                  <HkAlert variant="error" message={t("connect.failed")} />
                )}
                <HkButton
                  variant="primary"
                  disabled={busy.value || !token.value.trim()}
                  loading={busy.value}
                  block
                  onClick={() => void submit()}
                >
                  {busy.value ? t("connect.connecting") : t("connect.submit")}
                </HkButton>
                <p class="noa-muted noa-connect-help">{t("connect.help")}</p>
              </form>
            ),
          }}
        </HkAuthCard>
      </HkAuthScreen>
    );
  },
});
