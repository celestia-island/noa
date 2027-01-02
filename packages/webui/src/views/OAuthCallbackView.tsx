import { computed, defineComponent, onMounted, onUnmounted, ref } from "vue";

import {
  HkAuthHandoff,
  oauthErrorCodeFromQuery,
  oauthErrorLine,
  useI18n,
} from "@celestia-island/hikari";

import { DEFAULT_LANDING, exchangeCallback, LoginExchangeError } from "@/api/auth";
import { serverBaseUrl, setServerConfig } from "@/api/gateway";
import { useSessionStore } from "@/stores/session";

/**
 * `/oauth/callback` — the relay's browser landing route (a REAL path the
 * central site returns the browser to; the console is hash-routed, so the
 * static front door answers it with the bundle and `App` mounts this view
 * off `location.pathname`).
 *
 * The provider arrives either with `?code&state` (happy path) or with
 * `?error…` (the RFC 6749 error redirect). This page exchanges the pair
 * through the server's API face (`/api/auth/relay/callback`, fetched with
 * `Accept: application/json` — the browser never NAVIGATES there, which
 * would land it on raw JSON with no session minted), stores the token the
 * same way the connect card does, and lands where the SERVER said (the
 * exchange reply's `landing`, re-checked same-origin on the way in; the
 * console root when it named no address).
 *
 * THREE STATES, all of them on hikari's hand-off screen (the family's
 * "not a form" login screen — no bare `<main>`, no hand-written centering):
 *
 * * `working` — the exchange is in flight: `status="completing"`.
 * * `success` — the session is stored and the console is about to take
 *   over: the `success` face is held for `SUCCESS_HOLD_MS` so the jump is
 *   not a jarring instant swap, then the browser is sent to the landing
 *   path (a full navigation: the hash router must boot with the new token).
 * * `error` — one readable face: hikari's sentence for the provider's code
 *   (KNOWN code) or hikari's generic sentence carrying the raw code (unknown
 *   — never swallowed), plus the server's own description when it sent one,
 *   and a way back to the sign-in card.
 */
export default defineComponent({
  name: "OAuthCallbackView",
  setup() {
    type Phase = "working" | "success" | "error";
    const phase = ref<Phase>("working");
    const errorText = ref<string | null>(null);
    /** The provider's error code, when the failure came from the provider's
     *  `?error=` bounce. Stored as the CODE, not a sentence: hikari's
     *  sentence is read off the family table at RENDER time so a locale
     *  switch re-renders it. */
    const providerCode = ref<string | null>(null);
    const landing = ref<string>(DEFAULT_LANDING);
    const session = useSessionStore();
    // hikari's own translator, for hikari's own copy (`hikari::oauthError.*`).
    const { t: hkTranslate } = useI18n();

    let holdTimer = 0;
    let disposed = false;

    function queryValue(name: string): string | null {
      const value = new URLSearchParams(window.location.search).get(name);
      return value !== null && value !== "" ? value : null;
    }

    function fail(message: string, code: string | null = null): void {
      errorText.value = message;
      providerCode.value = code;
      phase.value = "error";
    }

    /** The success face → the console. A FULL navigation: the hash router
     *  has to boot with the stored token in hand, and the landing path is a
     *  hash route (`/merge-requests` → `#/merge-requests`). */
    function land(): void {
      const target = landing.value;
      const hash = "#" + (target === "/" ? "/" : target);
      window.location.assign(window.location.origin + "/" + hash);
    }

    async function exchange(): Promise<void> {
      const providerError = queryValue("error") ?? queryValue("oauth_error");
      if (providerError) {
        fail(oauthErrorLine(providerError, hkTranslate), providerError);
        return;
      }
      const code = queryValue("code");
      const state = queryValue("state");
      if (!code || !state) {
        fail(oauthErrorLine("invalid_request", hkTranslate), "invalid_request");
        return;
      }
      try {
        const reply = await exchangeCallback(code, state);
        if (disposed) return;
        // The token is stored exactly as the connect card stores one: the
        // REST middleware and the RPC hook resolve it through the user
        // table, so nothing downstream learns a second credential form.
        setServerConfig(serverBaseUrl(), reply.token);
        if (reply.landing !== null) {
          landing.value = reply.landing;
        }
        phase.value = "success";
        holdTimer = window.setTimeout(land, SUCCESS_HOLD_MS);
      } catch (error) {
        if (disposed) return;
        if (error instanceof LoginExchangeError) {
          // hikari's shared table reads the family's hand-off reasons
          // (`state`, `binding`, `unreachable`, `unlinked`, …) and the
          // provider's RFC codes; an unknown code keeps its raw form in the
          // generic sentence, never swallowed.
          const sentence = oauthErrorLine(error.code, hkTranslate);
          const description =
            error.code === "relay_failed" || error.code === "unlinked"
              ? error.message
              : sentence;
          fail(description, error.code);
        } else {
          fail(error instanceof Error ? error.message : String(error));
        }
      }
    }

    onMounted(() => {
      void exchange();
    });
    onUnmounted(() => {
      disposed = true;
      window.clearTimeout(holdTimer);
    });

    /** How long the `success` face stays up before the console takes over. */
    const SUCCESS_HOLD_MS = 900;

    /** `retry` is offered ONLY when the pair is still in this page's URL (an
     *  exchange that failed transiently can be replayed by repeating the
     *  request); a provider refusal or a missing pair has nothing to replay
     *  — its honest recovery is the sign-in card. */
    const canReplay = computed(
      () =>
        phase.value === "error" &&
        providerCode.value !== null &&
        !["invalid_request"].includes(providerCode.value ?? "") &&
        queryValue("code") !== null &&
        queryValue("state") !== null &&
        !oauthErrorCodeFromQuery(window.location.search),
    );

    return () => (
      <HkAuthHandoff
        status={phase.value === "working" ? "completing" : phase.value === "success" ? "success" : "failed"}
        title={
          phase.value === "success"
            ? undefined
            : phase.value === "error"
              ? errorText.value ?? undefined
              : undefined
        }
        description={phase.value === "error" ? (providerCode.value ? oauthErrorLine(providerCode.value, hkTranslate) : undefined) : undefined}
        actions={canReplay.value ? ["retry", "back"] : undefined}
        onRetry={() => {
          phase.value = "working";
          void exchange();
        }}
        onBack={() => {
          // Back to the sign-in card: the hash root boots the console, which
          // mounts the connect surface when it finds no session.
          window.location.assign(window.location.origin + "/#/login");
        }}
      />
    );
  },
});
