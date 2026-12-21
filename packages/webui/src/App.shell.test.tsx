import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it } from "vitest";
import { nextTick } from "vue";

import App from "./App";
import { setRpcClientFactory } from "./api/gateway";
import { installNoaI18n } from "./i18n";
import { router } from "./router";
import { FakeRpcHub, canned } from "@/test/rpcFake";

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
//     surface, and the catalogue reads (repos + prs) go out over the RPC
//     client built with the stored credential.
//
// The RPC client is a recording fake answering with the server's REAL
// envelope shapes (`{ repos: [...] }`, `{ users: [...] }`) — the shapes the
// pages unwrap.

const PROJECTS = [{ name: "demo", description: "Demo", default_branch: "main", origin: "manual", created_us: 1_700_000_000_000_000 }];

describe("console shell (real router)", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    setActivePinia(createPinia());
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
    hub.respond = canned({
      "system.health": { status: "ok" },
      // The identity read every boot makes; an admin keeps the Access rows.
      "me": { name: "ada", role: "admin" },
      "repos.list": { repos: PROJECTS },
      "prs.list": [],
      "snapshots.list": [],
      "users.list": { users: [] },
      "mirror.jobs.list": [],
      "github.config": { configured: false },
    });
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

  it("builds the client with the stored credential and unwraps the repos envelope", async () => {
    const wrapper = await mountAt("/projects");
    // The one client every read went through, dialed at the RPC path with the
    // token getter the stored credential backs (read per call, so rotation works).
    const reposCalls = hub.calls("repos.list");
    expect(reposCalls.length).toBeGreaterThan(0);
    expect(reposCalls[0]?.params).toEqual({});
    const { baseUrl, rpcPath, getToken } = hub.latest.constructedWith;
    expect({ baseUrl, rpcPath }).toEqual({ baseUrl: "http://noa.test", rpcPath: "/api/rpc" });
    expect(getToken()).toBe("test-token");
    // The picker shows the project the envelope carried.
    expect(wrapper.text()).toContain("demo");
    wrapper.unmount();
  });
});
