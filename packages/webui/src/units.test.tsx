import { mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { GatewayError } from "./api/types";
import { createRestGateway, setUnauthorizedHandler } from "./api/gateway";
import { PageState } from "./components/PageState";
import { interpolate, normalizeLocale, useRelativeTime } from "./i18n";
import { useSessionStore } from "./stores/session";

// Unit pins for the seams the views rely on. Each one exists because a
// mutation survived the page tests: a probe here goes red on exactly the
// regression it names.

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });
}

describe("gateway", () => {
  beforeEach(() => {
    vi.stubGlobal("fetch", vi.fn());
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "secret");
  });

  it("unwraps the server's { repos } envelope", async () => {
    vi.mocked(fetch).mockResolvedValue(jsonResponse({ repos: [{ name: "a" }] }));
    await expect(createRestGateway().listProjects()).resolves.toEqual([{ name: "a" }]);
  });

  it("unwraps the server's { users } envelope", async () => {
    vi.mocked(fetch).mockResolvedValue(jsonResponse({ users: [{ name: "u", role: "reader", created_us: 1 }] }));
    await expect(createRestGateway().listUsers()).resolves.toEqual([{ name: "u", role: "reader", created_us: 1 }]);
  });

  it("sends the bearer token on every call", async () => {
    vi.mocked(fetch).mockResolvedValue(jsonResponse({ repos: [] }));
    await createRestGateway().listProjects();
    const init = vi.mocked(fetch).mock.calls[0]?.[1] as RequestInit;
    expect((init.headers as Record<string, string>).Authorization).toBe("Bearer secret");
  });

  it("registers a project through the create-only lane", async () => {
    vi.mocked(fetch).mockResolvedValue(jsonResponse({ name: "new" }, 201));
    await createRestGateway().registerProject({ name: "new" });
    const init = vi.mocked(fetch).mock.calls[0]?.[1] as RequestInit;
    expect(JSON.parse(String(init.body))).toMatchObject({ name: "new", initialize_empty: true });
  });

  it("maps HTTP statuses to error kinds and surfaces the structured message", async () => {
    vi.mocked(fetch).mockResolvedValue(jsonResponse({ error: "name taken" }, 409));
    await expect(createRestGateway().registerProject({ name: "x" })).rejects.toMatchObject({
      kind: "unknown",
      status: 409,
      message: "name taken",
    });
  });

  it("fires the unauthorized handler on a 401 and not on a 403", async () => {
    const seen: number[] = [];
    const restore = setUnauthorizedHandler(() => seen.push(401));
    try {
      vi.mocked(fetch).mockResolvedValueOnce(jsonResponse({}, 401));
      await expect(createRestGateway().listProjects()).rejects.toMatchObject({ kind: "unauthorized" });
      vi.mocked(fetch).mockResolvedValueOnce(jsonResponse({}, 403));
      await expect(createRestGateway().listProjects()).rejects.toMatchObject({ kind: "forbidden" });
    } finally {
      setUnauthorizedHandler(restore);
    }
    expect(seen).toEqual([401]);
  });
});

describe("session connect flow", () => {
  beforeEach(() => {
    setActivePinia(createPinia());
    window.localStorage.removeItem("noa.server_token");
    vi.stubGlobal("fetch", vi.fn());
  });

  it("stays unconfigured when the server rejects the token", async () => {
    vi.mocked(fetch).mockResolvedValue(jsonResponse({}, 401));
    const session = useSessionStore();
    expect(session.configured).toBe(false);
    expect(await session.connect("http://noa.test", "wrong")).toBe(false);
    expect(session.configured).toBe(false);
    expect(session.state).toBe("disconnected");
    expect(window.localStorage.getItem("noa.server_token")).toBeNull();
  });

  it("becomes configured only after the server accepts the token", async () => {
    vi.mocked(fetch).mockResolvedValue(jsonResponse({ repos: [] }));
    const session = useSessionStore();
    expect(await session.connect("http://noa.test", "right")).toBe(true);
    expect(session.configured).toBe(true);
    expect(session.state).toBe("connected");
  });

  it("keeps a working session when a later apply is refused (401 hook armed)", async () => {
    // The hook that ends a session on a rejected token IS armed here, exactly
    // as in the app: the explicit connect probe must mute it, or a typo in
    // Settings ejects the user and destroys a good token.
    vi.mocked(fetch).mockResolvedValueOnce(jsonResponse({ repos: [] }));
    const session = useSessionStore();
    const unregister = session.watchUnauthorized();
    try {
      await session.connect("http://noa.test", "right");
      // The refused re-apply points at ANOTHER address with ANOTHER token: both
      // must be rolled back, and the session must read connected again.
      vi.mocked(fetch).mockResolvedValueOnce(jsonResponse({}, 401));
      vi.mocked(fetch).mockResolvedValueOnce(jsonResponse({ repos: [] }));
      expect(await session.connect("http://other.test", "typo")).toBe(false);
      expect(session.configured).toBe(true);
      expect(session.state).toBe("connected");
      expect(session.serverUrl).toBe("http://noa.test");
      expect(window.localStorage.getItem("noa.server_token")).toBe("right");
      expect(window.localStorage.getItem("noa.server_base_url")).toBe("http://noa.test");
    } finally {
      unregister();
    }
  });

  it("stays unconfigured for the whole probe, not just at its end", async () => {
    // A slow server: the connect card must stay mounted until the verdict.
    let release!: (response: Response) => void;
    vi.mocked(fetch).mockReturnValueOnce(new Promise<Response>((resolve) => { release = resolve; }));
    const session = useSessionStore();
    const pending = session.connect("http://noa.test", "maybe");
    await Promise.resolve();
    expect(session.configured).toBe(false);
    release(jsonResponse({ repos: [] }));
    expect(await pending).toBe(true);
    expect(session.configured).toBe(true);
  });
});

describe("PageState", () => {
  it("renders the loading state, not the slot, while loading", () => {
    const wrapper = mount(PageState, {
      props: { loading: true },
      slots: { default: () => <p class="content">content</p> },
    });
    expect(wrapper.find(".content").exists()).toBe(false);
    expect(wrapper.find("[role=status]").exists()).toBe(true);
  });

  it("offers no retry for a forbidden error", () => {
    const wrapper = mount(PageState, {
      props: { error: new GatewayError("no", "forbidden", 403) },
    });
    expect(wrapper.find("button").exists()).toBe(false);
  });

  it("offers a retry for a server error", () => {
    const wrapper = mount(PageState, {
      props: { error: new GatewayError("boom", "server", 500) },
    });
    expect(wrapper.find("button").exists()).toBe(true);
  });
});

describe("i18n helpers", () => {
  it("substitutes every placeholder and leaves unknown ones alone", () => {
    expect(interpolate("{a} and {b}", { a: 1, b: "two" })).toBe("1 and two");
    expect(interpolate("{missing}", {})).toBe("{missing}");
  });

  it("maps browser tags onto the supported set", () => {
    expect(normalizeLocale("zh-CN")).toBe("zh-Hans");
    expect(normalizeLocale("zh-TW")).toBe("zh-Hant");
    expect(normalizeLocale("fr-CA")).toBe("fr");
    expect(normalizeLocale("de-DE")).toBeNull();
    expect(normalizeLocale("en-US")).toBe("en");
  });

  it("declares the language and direction on the document element", async () => {
    const { setNoaLocale } = await import("./i18n");
    setNoaLocale("ar");
    expect(document.documentElement.lang).toBe("ar");
    expect(document.documentElement.dir).toBe("rtl");
    setNoaLocale("zh-Hans");
    expect(document.documentElement.lang).toBe("zh-Hans");
    expect(document.documentElement.dir).toBe("ltr");
    setNoaLocale("en");
  });

  it("renders a zh-Hans time word for an English browser", async () => {
    const { setLocale } = await import("@celestia-island/hikari");
    // hikari ships the common.time bundle; install this package's tables first.
    const { installNoaI18n } = await import("./i18n");
    installNoaI18n();
    await setLocale("zh-Hans");
    const relative = useRelativeTime();
    const twoMinsAgo = Date.now() - 2 * 60_000;
    expect(relative(twoMinsAgo)).toContain("分钟");
  });
});
