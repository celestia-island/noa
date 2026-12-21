import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { nextTick } from "vue";

import App from "./App";
import { installNoaI18n } from "./i18n";
import { router } from "./router";

// The shell contract, observed through the REAL app + REAL router on the
// routes a user actually opens:
//
//   * exactly ONE status band on every route — a real page rendering its own
//     `.s-status-bar` is the double-band regression, and only mounting the
//     real pages catches it (a stub page proves nothing about pages; MUT: M5b),
//   * the grouped navigation and the header's project picker are present,
//     translated in the chosen locale (MUT: M7b), with the active row marked
//     (MUT: M13),
//   * with a token configured the shell renders instead of the connect
//     surface, and the two catalogue reads (repos + prs) go out with the
//     bearer header.
//
// The network is stubbed at `fetch` with the server's REAL envelope shapes
// (`{ repos: [...] }`, `{ users: [...] }`) — the shapes the pages unwrap.

const PROJECTS = [{ name: "demo", description: "Demo", default_branch: "main", origin: "manual", created_us: 1_700_000_000_000_000 }];

function jsonResponse(body: unknown): Response {
  return new Response(JSON.stringify(body), { status: 200, headers: { "Content-Type": "application/json" } });
}

describe("console shell (real router)", () => {
  let fetchMock: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    setActivePinia(createPinia());
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith("/api/v1/repos")) return jsonResponse({ repos: PROJECTS });
      if (url.endsWith("/api/v1/prs")) return jsonResponse([]);
      if (url.endsWith("/api/v1/snapshots")) return jsonResponse([]);
      if (url.endsWith("/api/v1/users")) return jsonResponse({ users: [] });
      if (url.endsWith("/api/v1/mirror/jobs")) return jsonResponse([]);
      if (url.endsWith("/api/v1/github/config")) return jsonResponse({ configured: false });
      return jsonResponse([]);
    });
    vi.stubGlobal("fetch", fetchMock);
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  async function mountAt(path: string) {
    await router.replace(path);
    await router.isReady();
    const wrapper = mount(App, { global: { plugins: [router] }, attachTo: document.body });
    await flushPromises();
    await nextTick();
    await new Promise((resolve) => setTimeout(resolve, 30));
    await flushPromises();
    return wrapper;
  }

  it.each(["/", "/projects", "/merge-requests", "/runs", "/users"])("renders exactly one status band on %s", async (path) => {
    const wrapper = await mountAt(path);
    expect(wrapper.findAll(".s-status-bar")).toHaveLength(1);
    expect(wrapper.findAll(".hk-menu-sidebar-row").length).toBeGreaterThan(5);
    expect(wrapper.text()).not.toContain("Connect to a noa server");
    wrapper.unmount();
  });

  it("highlights the sidebar row of the open route", async () => {
    const wrapper = await mountAt("/merge-requests");
    const active = wrapper.findAll(".hk-menu-sidebar-row[data-active]");
    const labels = active.map((row) => row.text());
    expect(labels.some((label) => label.includes("merge requests") || label.includes("Merge requests"))).toBe(true);
    expect(labels.some((label) => label.includes("Dashboard"))).toBe(false);
    wrapper.unmount();
  });

  it("renders the navigation translated in a non-English locale", async () => {
    const { setNoaLocale } = await import("./i18n");
    setNoaLocale("zh-Hans");
    try {
      const wrapper = await mountAt("/projects");
      try {
        const rows = wrapper.findAll(".hk-menu-sidebar-row").map((row) => row.text());
        expect(rows.some((label) => label.includes("项目"))).toBe(true);
        expect(rows.some((label) => /Projects/.test(label))).toBe(false);
      } finally {
        wrapper.unmount();
      }
    } finally {
      setNoaLocale("en");
    }
  });

  it("sends the bearer token and unwraps the repos envelope", async () => {
    const wrapper = await mountAt("/projects");
    const reposCall = fetchMock.mock.calls.find((call) => String(call[0]).endsWith("/api/v1/repos"));
    expect(reposCall).toBeDefined();
    const init = reposCall?.[1] as RequestInit | undefined;
    expect((init?.headers as Record<string, string>)?.Authorization).toBe("Bearer test-token");
    // The picker shows the project the envelope carried.
    expect(wrapper.text()).toContain("demo");
    wrapper.unmount();
  });
});
