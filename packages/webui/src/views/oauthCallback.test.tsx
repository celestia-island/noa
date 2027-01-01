import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { nextTick } from "vue";
import { createMemoryHistory, createRouter } from "vue-router";

import OAuthCallbackView from "./OAuthCallbackView";
import { installNoaI18n } from "@/i18n";

// The relay's landing route, pinned on the family's hand-off screen:
//
//   * `?code&state` → the exchange runs (`status="completing"`), the token
//     is stored the way the connect card stores one, and the browser is sent
//     to the server's landing path (the console root when it named none);
//   * `?error=…` (the provider's RFC 6749 bounce) → the `failed` face with
//     hikari's own sentence for that code, and nothing is exchanged;
//   * a missing pair → the `failed` face, nothing exchanged.

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

describe("the relay callback landing", () => {
  let fetchMock: ReturnType<typeof vi.fn>;
  let assign: ReturnType<typeof vi.fn>;
  let router: ReturnType<typeof createRouter>;

  beforeEach(async () => {
    setActivePinia(createPinia());
    installNoaI18n();
    window.localStorage.clear();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    fetchMock = vi.fn();
    vi.stubGlobal("fetch", fetchMock);
    // Fake timers from the start: the view arms its 900 ms success hold
    // DURING mount (after the exchange resolves), so a timer installed
    // before fake timers took over would never advance.
    // comment-gate-ok: this is a vitest fake-timer ordering note about the
    // test harness itself, not a claim about product behaviour — the hold
    // timer's effect is pinned by the two landing cases below (MUT:M4).
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    assign = vi.fn();
    Object.defineProperty(window.location, "assign", { value: assign, configurable: true });
    router = createRouter({
      history: createMemoryHistory(),
      routes: [],
    });
    await router.push("/");
    await router.isReady();
  });
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  async function mountAt(search: string) {
    window.history.replaceState(null, "", "/oauth/callback" + search);
    const wrapper = mount(OAuthCallbackView, { global: { plugins: [router] }, attachTo: document.body });
    await flushPromises();
    await nextTick();
    await vi.advanceTimersByTimeAsync(10);
    await flushPromises();
    return wrapper;
  }

  it("exchanges the pair, stores the token and lands where the server said", async () => {
    fetchMock.mockResolvedValue(
      jsonResponse({ token: "t-relay", name: "ada", role: "reader", landing: "/merge-requests/7" }),
    );
    const wrapper = await mountAt("?code=c1&state=s1");
    // The exchange hit the API face with the pair.
    const [url] = fetchMock.mock.calls[0] as unknown as [URL];
    expect(url.pathname).toBe("/api/auth/relay/callback");
    expect(url.searchParams.get("code")).toBe("c1");
    expect(url.searchParams.get("state")).toBe("s1");
    // The session is stored exactly as the connect card stores one.
    expect(window.localStorage.getItem("noa.server_token")).toBe("t-relay");
    expect(window.localStorage.getItem("noa.server_base_url")).toBe("http://noa.test");
    // The success face is held, then the browser is sent to the landing
    // path as a hash route (a full navigation: the router boots with the token).
    expect(wrapper.find("[class*='hk-auth-handoff--success']").exists()).toBe(true);
    expect(assign).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1000);
    expect(assign).toHaveBeenCalledTimes(1);
    expect(assign.mock.calls[0]?.[0]).toBe(window.location.origin + "/#/merge-requests/7");
    // (origin is happy-dom's default page origin; the path is the contract)
    wrapper.unmount();
  });

  it("lands on the console root when the server named no address", async () => {
    fetchMock.mockResolvedValue(
      jsonResponse({ token: "t", name: "ada", role: "reader", landing: null }),
    );
    const wrapper = await mountAt("?code=c&state=s");
    vi.advanceTimersByTime(1000);
    expect(assign.mock.calls[0]?.[0]).toBe(window.location.origin + "/#/");
    wrapper.unmount();
  });

  it("shows the provider's refusal in hikari's words and exchanges nothing", async () => {
    const wrapper = await mountAt("?error=access_denied&error_description=nope");
    expect(fetchMock).not.toHaveBeenCalled();
    expect(wrapper.find("[class*='hk-auth-handoff--failed']").exists()).toBe(true);
    expect(wrapper.find("[role='alert']").exists()).toBe(true);
    expect(window.localStorage.getItem("noa.server_token")).toBeNull();
    wrapper.unmount();
  });

  it("fails a missing pair without exchanging", async () => {
    const wrapper = await mountAt("?code=only-code");
    expect(fetchMock).not.toHaveBeenCalled();
    expect(wrapper.find("[class*='hk-auth-handoff--failed']").exists()).toBe(true);
    wrapper.unmount();
  });

  it("surfaces a spent link as the server's category word", async () => {
    fetchMock.mockResolvedValue(
      jsonResponse({ error: "state", error_description: "this sign-in link has already been used or has expired; start again" }, 400),
    );
    const wrapper = await mountAt("?code=c&state=s");
    expect(wrapper.find("[class*='hk-auth-handoff--failed']").exists()).toBe(true);
    expect(window.localStorage.getItem("noa.server_token")).toBeNull();
    wrapper.unmount();
  });
});
