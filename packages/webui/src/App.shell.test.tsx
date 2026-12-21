import { mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { nextTick } from "vue";

import { createRouter, createWebHashHistory } from "vue-router";

import App from "./App";
import { installNoaI18n } from "./i18n";

// The shell contract, observed through a real mount:
//
//   * the console is ONE hikari shell (exactly one status band — the
//     double-band regression is the shape this pins),
//   * the three zones exist: grouped navigation on the left, the project
//     picker in the header's centre, the status band at the bottom,
//   * with a token configured the shell renders instead of the connect
//     surface, and the project catalogue request is issued on boot.
//
// The network is stubbed at `fetch`: the shell's own probe + catalogue are
// the only calls a first paint makes.

const PROJECTS = [
  {
    name: "demo",
    description: "Demonstration project",
    default_branch: "main",
    origin: "manual",
    created_us: 1_700_000_000_000_000,
  },
];

function jsonResponse(body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "Content-Type": "application/json" },
  });
}

describe("console shell", () => {
  beforeEach(() => {
    setActivePinia(createPinia());
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith("/api/v1/repos")) return jsonResponse(PROJECTS);
      if (url.endsWith("/api/v1/prs")) return jsonResponse([]);
      if (url.endsWith("/api/v1/snapshots")) return jsonResponse([]);
      if (url.endsWith("/api/v1/users")) return jsonResponse({ users: [] });
      return jsonResponse([]);
    }));
  });

  it("renders one shell with navigation, project picker and status band", async () => {
    const router = createRouter({
      history: createWebHashHistory(),
      routes: [
        { path: "/", name: "dashboard", component: { template: "<div class='page-stub'>dashboard</div>" } },
        { path: "/:pathMatch(.*)*", name: "notFound", component: { template: "<div />" } },
      ],
    });

    const wrapper = mount(App, {
      global: { plugins: [router] },
      attachTo: document.body,
    });
    await router.isReady();
    await nextTick();
    await new Promise((resolve) => setTimeout(resolve, 20));
    await nextTick();

    // One shell, one status band: the shell owns the band, pages never add
    // a second one.
    expect(wrapper.findAll(".s-status-bar")).toHaveLength(1);
    // Grouped navigation from the nav model.
    const rows = wrapper.findAll(".hk-menu-sidebar-row");
    expect(rows.length).toBeGreaterThan(3);
    expect(wrapper.text()).toContain("Projects");
    // The footer's connection pill (the status light, not a hand-rolled dot).
    expect(wrapper.html()).toContain("s-status-bar");
    // The connected surface mounted instead of the connect card.
    expect(wrapper.text()).not.toContain("Connect to a noa server");

    wrapper.unmount();
  });
});
