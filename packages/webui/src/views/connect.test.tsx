import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { nextTick } from "vue";
import { defineComponent } from "vue";
import { createMemoryHistory, createRouter } from "vue-router";

import ConnectView from "./ConnectView";
import {
  DEFAULT_LANDING,
  LoginExchangeError,
  currentReturnAddress,
  exchangeCallback,
  fetchLoginPolicy,
  relayBeginHref,
} from "@/api/auth";
import { setServerConfig } from "@/api/gateway";
import { installNoaI18n } from "@/i18n";

// The login door, pinned on the family's contract:
//
//   * the policy document decides which card mounts — `relay` renders the
//     ONE "Celestia" row on hikari's `HkLoginFlow` (never the token form),
//     `local` keeps the token card (never a half-mounted flow);
//     MUT:M5 — disabling the relay branch turns exactly the three relay
//     cases below red and leaves the token-card case green.
//   * a relay click is a FULL navigation to the server's relay entry with the
//     console's own hash route as the return address (only when same-origin),
//     derived once at discovery time;
//     MUT:M3 — dropping `relayBeginHref`'s same-origin guard turns the
//     "disarms the row" case red.
//   * the callback exchange hands `code`+`state` to the API face with the
//     binding cookie riding along, stores the token the way the connect card
//     does, and refuses a landing the server did not vouch as same-origin.

const RELAY_POLICY = {
  version: 1,
  mode: "relay",
  password: false,
  methods: [],
  relay: { entry: "/api/auth/relay/begin", return_param: "return_to" },
};
const LOCAL_POLICY = { version: 1, mode: "local", password: true, methods: [], relay: null };

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

describe("the login door", () => {
  let fetchMock: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    setActivePinia(createPinia());
    installNoaI18n();
    window.localStorage.clear();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.history.replaceState(null, "", "/");
    fetchMock = vi.fn();
    vi.stubGlobal("fetch", fetchMock);
  });
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  async function mountConnect() {
    const router = createRouter({
      history: createMemoryHistory(),
      // A real (renderable) stub: vue-router's guard extraction walks the
      // matched component and refuses a `null` one.
      routes: [{ path: "/:pathMatch(.*)*", component: defineComponent({ render: () => <div /> }) }],
    });
    await router.push("/");
    await router.isReady();
    const wrapper = mount(ConnectView, { global: { plugins: [router] }, attachTo: document.body });
    await flushPromises();
    await nextTick();
    await new Promise((resolve) => setTimeout(resolve, 10));
    await flushPromises();
    return wrapper;
  }

  it("publishes the discovery route and reads the document unauthenticated", async () => {
    fetchMock.mockResolvedValue(jsonResponse(RELAY_POLICY));
    const policy = await fetchLoginPolicy("http://noa.test/");
    expect(policy?.mode).toBe("relay");
    const [url, init] = fetchMock.mock.calls[0] as unknown as [string, RequestInit];
    expect(url).toBe("http://noa.test/api/auth/methods");
    expect(init.credentials).toBe("include");
    expect(init.headers).toEqual({ Accept: "application/json" });
  });

  it("keeps the token card's posture when the server cannot be reached", async () => {
    fetchMock.mockRejectedValue(new TypeError("network"));
    expect(await fetchLoginPolicy()).toBeNull();
    fetchMock.mockResolvedValue(jsonResponse({ nope: true }));
    expect(await fetchLoginPolicy()).toBeNull();
  });

  it("mounts the ONE Celestia row on the family login flow for a relay policy", async () => {
    fetchMock.mockResolvedValue(jsonResponse(RELAY_POLICY));
    const wrapper = await mountConnect();
    // hikari's flow draws the card header from the policy's channel and the
    // row names the family's central login; the token form is gone.
    expect(wrapper.find("form.noa-connect-form").exists()).toBe(false);
    expect(wrapper.text()).toContain("Celestia");
    expect(wrapper.text()).toContain("Sign in to noa");
    const discovery = fetchMock.mock.calls[0] as unknown as [string];
    expect(discovery[0]).toBe("http://noa.test/api/auth/methods");
    wrapper.unmount();
  });

  it("keeps the token card for a local policy", async () => {
    fetchMock.mockResolvedValue(jsonResponse(LOCAL_POLICY));
    const wrapper = await mountConnect();
    expect(wrapper.find("form.noa-connect-form").exists()).toBe(true);
    expect(wrapper.text()).toContain("Connect to a noa server");
    wrapper.unmount();
  });

  it("is a REAL link to the relay entry with the hash route as the return address", async () => {
    window.history.replaceState(null, "", "/#/merge-requests?repo=demo");
    fetchMock.mockResolvedValue(jsonResponse(RELAY_POLICY));
    const wrapper = await mountConnect();
    // The row is a REAL link (hikari's "链接行" rule), so the destination is
    // readable off the DOM: the server's relay entry with the hash route as
    // the return address, under the policy's own parameter name. Middle-click
    // and Ctrl-click therefore work, and a crawler sees the target.
    const row = wrapper.findAll("a").find((el) => el.text().includes("Celestia"));
    expect(row).toBeDefined();
    // A same-origin PATH, exactly as the policy publishes it: the entry is
    // served by the same front door as the console (the static bundle and
    // `/api/` share an origin), so the browser resolves it against the page.
    expect(row?.attributes("href")).toBe(
      "/api/auth/relay/begin?return_to=%2Fmerge-requests%3Frepo%3Ddemo",
    );
    wrapper.unmount();
  });

  it("disarms the row when the policy names no usable entry", async () => {
    fetchMock.mockResolvedValue(
      jsonResponse({ ...RELAY_POLICY, relay: { entry: "https://evil.example/begin", return_param: "return_to" } }),
    );
    const wrapper = await mountConnect();
    expect(wrapper.text()).toContain("Celestia");
    expect(relayBeginHref({ ...RELAY_POLICY, relay: { entry: "https://evil.example/begin", return_param: "return_to" } } as never, "/x")).toBeNull();
    wrapper.unmount();
  });
});

describe("the return address", () => {
  it("is the hash route, as a same-origin path", () => {
    window.history.replaceState(null, "", "/#/merge-requests/7");
    expect(currentReturnAddress()).toBe("/merge-requests/7");
    window.history.replaceState(null, "", "/");
    expect(currentReturnAddress()).toBeUndefined();
    window.history.replaceState(null, "", "/#//evil.example");
    expect(currentReturnAddress()).toBeUndefined();
  });
});

describe("the callback exchange", () => {
  beforeEach(() => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(
        jsonResponse({ token: "t-ok", name: "ada", role: "reader", landing: "/merge-requests/7" }),
      ),
    );
    window.localStorage.clear();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
  });
  afterEach(() => vi.unstubAllGlobals());

  it("hands code and state to the API face with the binding cookie riding along", async () => {
    const session = await exchangeCallback("c1", "s1");
    expect(session.token).toBe("t-ok");
    expect(session.landing).toBe("/merge-requests/7");
    const [url, init] = (fetch as unknown as ReturnType<typeof vi.fn>).mock.calls[0] as unknown as [URL, RequestInit];
    expect(url.pathname).toBe("/api/auth/relay/callback");
    expect(url.searchParams.get("code")).toBe("c1");
    expect(url.searchParams.get("state")).toBe("s1");
    expect(init.credentials).toBe("include");
  });

  it("refuses a landing the server did not vouch as same-origin", async () => {
    (fetch as unknown as ReturnType<typeof vi.fn>).mockResolvedValue(
      jsonResponse({ token: "t", name: "ada", role: "reader", landing: "//evil.example/" }),
    );
    const session = await exchangeCallback("c", "s");
    expect(session.landing).toBeNull();
  });

  it("surfaces the server's refusal envelope as the exchange error", async () => {
    (fetch as unknown as ReturnType<typeof vi.fn>).mockResolvedValue(
      jsonResponse({ error: "state", error_description: "this sign-in link has already been used" }, 400),
    );
    await expect(exchangeCallback("c", "s")).rejects.toMatchObject({
      name: "LoginExchangeError",
      code: "state",
      status: 400,
      message: "this sign-in link has already been used",
    } satisfies Partial<LoginExchangeError>);
  });

  it("reports an unreachable server without inventing a code", async () => {
    (fetch as unknown as ReturnType<typeof vi.fn>).mockRejectedValue(new TypeError("network"));
    await expect(exchangeCallback("c", "s")).rejects.toMatchObject({ code: "unreachable", status: 0 });
    expect(DEFAULT_LANDING).toBe("/");
  });

  it("stores the token the way the connect card does", async () => {
    setServerConfig("http://noa.test", "t-ok");
    expect(window.localStorage.getItem("noa.server_token")).toBe("t-ok");
  });
});
