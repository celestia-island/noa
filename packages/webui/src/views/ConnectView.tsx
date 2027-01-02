import { computed, defineComponent, h, onMounted, onUnmounted, ref } from "vue";
import { useRouter } from "vue-router";

import {
  HkAlert,
  HkAuthCard,
  HkAuthScreen,
  HkButton,
  HkInput,
  HkLoginFlow,
  hkCentralAuthMarkSrc,
  hkCentralAuthName,
  type HkLoginChannel,
  type HkLoginDiscovery,
} from "@celestia-island/hikari";

import { fetchLoginPolicy, relayBeginHref } from "@/api/auth";
import { serverBaseUrl, serverToken } from "@/api/gateway";
import { NOA_DOCS_URL } from "@/constants";
import { useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

/**
 * First-run / signed-out surface: the console has no session yet.
 *
 * The door has two shapes and the SERVER decides which one (the login-policy
 * document published at `/api/auth/methods`, the family's discovery
 * contract — the same document arona, chest and the erp publish):
 *
 * * **relay** (`mode: "relay"`): the family's central-login card — ONE
 *   "Celestia" option on hikari's `HkLoginFlow`, exactly the card a.celestia.world
 *   and the other relayed consoles show. The card does NOT move on its own;
 *   the click sends the whole browser to the server's relay entry with the
 *   CURRENT console path as the return address (only when it is a
 *   same-origin path: `hkIsSameOriginPath`), so the callback lands the user
 *   back where the sign-in started. The address travels in the ENTRY and is
 *   parked with the attempt server-side; the callback reads it back off the
 *   exchange reply's `landing` — this card keeps no local copy of it.
 * * **token** (no relay source; `mode: "local"` with a password channel): the
 *   console's own connect card — the server address and a token an
 *   administrator minted. Both stay in this browser.
 *
 * Either way it is an AUTH SCREEN in hikari's family sense
 * (`HkAuthScreen` + the card), never a hand-rolled centered form: the same
 * shell every other celestia login surface uses, so the surrounding geometry,
 * the card, the focus order and the error slot are the library's.
 *
 * Discovery is best-effort: an instance that cannot be reached keeps the
 * token card (its own failure copy says the server refused the connection)
 * rather than a blank page.
 */
export default defineComponent({
  name: "ConnectView",
  setup() {
    const { t } = useT();
    const session = useSessionStore();
    const router = useRouter();

    // ── discovery ────────────────────────────────────────────────────
    const policy = ref<HkLoginDiscovery | null>(null);
    const relay = computed(() => policy.value?.mode === "relay");
    /** The relay entry with the return address appended — derived ONCE, at
     *  discovery time, from the route this card was opened on. Re-deriving
     *  after a click would make the hand-off point the door at itself. */
    const handoffHref = ref<string | null>(null);

    // ── the token card's fields ──────────────────────────────────────
    const base = ref(serverBaseUrl());
    const token = ref(serverToken());
    const busy = ref(false);
    const failed = ref(false);

    let disposed = false;
    onMounted(async () => {
      const doc = await fetchLoginPolicy();
      if (disposed) return;
      if (doc && doc.mode === "relay") {
        policy.value = doc;
        handoffHref.value = relayBeginHref(doc, returnAddress());
      }
    });
    onUnmounted(() => {
      disposed = true;
    });

    /** The return address for THIS page load, or `undefined`: the hash route
     *  the console is on, as a same-origin path. */
    function returnAddress(): string | undefined {
      const hash = window.location.hash.replace(/^#/, "");
      const candidate = hash.length > 1 ? hash : window.location.pathname + window.location.search;
      return candidate.startsWith("/") && !candidate.startsWith("//") && candidate !== "/"
        ? candidate
        : undefined;
    }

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

    // ── the relay card ───────────────────────────────────────────────
    /** A short DEBOUNCE (not a sticky disable) guards the double-click
     *  reflex: a second begin in the gap mints a second attempt whose cookie
     *  would overwrite the first binding. The window self-releases. */
    const leaving = ref(false);
    let leaveTimer = 0;
    onUnmounted(() => window.clearTimeout(leaveTimer));

    function startRelay(): void {
      if (!handoffHref.value || leaving.value) return;
      leaving.value = true;
      leaveTimer = window.setTimeout(() => {
        leaving.value = false;
      }, 750);
      // The relay's browser leg is a full-page navigation — the provider
      // round-trip cannot ride the SPA router.
      window.location.assign(handoffHref.value);
    }

    /** The relay's ONE channel. hikari draws its segment group only for two
     *  or more channels, so a single entry renders a plain card with no
     *  switcher — a relayed console has one identity source, and a lone
     *  segment over a dead switch would read as a broken panel. The row's
     *  name and mark are the family's central-login defaults
     *  (`hkCentralAuthName` / `hkCentralAuthMarkSrc`), read at render time
     *  so they follow the console's language. The tile stays disabled until
     *  discovery names a usable entry: nowhere for its click to go. */
    const relayChannels = computed<HkLoginChannel[]>(() => [
      {
        key: "cloud",
        mode: "sso",
        title: t("app.name"),
        subtitle: t("connect.relaySubtitle"),
        buttonLabel: hkCentralAuthName(),
        icon: h("img", {
          src: hkCentralAuthMarkSrc,
          width: 16,
          height: 16,
          alt: "",
          "aria-hidden": true,
        }),
        // A REAL link (hikari's "链接行" rule): middle-click and Ctrl-click
        // work and a crawler sees the target; `sso-click` still fires first
        // (the debounce below) and never prevents the navigation. Disabled
        // links carry no href, like disabled buttons are skipped.
        href: handoffHref.value ?? undefined,
        disabled: handoffHref.value === null || leaving.value,
      },
    ]);

    return () => {
      if (relay.value) {
        return (
          <HkAuthScreen compliance={[{ title: t("footer.docs"), url: NOA_DOCS_URL }]}>
            <HkLoginFlow
              channels={relayChannels.value}
              modelValue={"cloud"}
              title={t("connect.relayTitle")}
              subtitle={t("connect.relaySubtitle")}
              onSso-click={startRelay}
            />
          </HkAuthScreen>
        );
      }
      return (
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
    };
  },
});
