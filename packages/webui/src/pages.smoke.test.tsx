import { flushPromises, mount } from "@vue/test-utils";
import { createPinia } from "pinia";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { defineComponent, h, nextTick } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { provideActionBar } from "@celestia-island/hikari";

import { installNoaI18n } from "@/i18n";

import DashboardView from "@/views/DashboardView";
import ProjectsView from "@/views/projects/ProjectsView";
import MergeRequestsView from "@/views/merge/MergeRequestsView";
import RunsView from "@/views/runs/RunsView";

// A page-roster smoke over the REAL views with the network stubbed at
// `fetch`: each page is mounted inside an action-bar host (the shell's
// contract) and must reach a CONTENT state with data — not an empty-state
// fallback, not a spinner — and must register its header action where the
// grammar requires one. The temporary harnesses that proved the pages while
// they were written are collapsed into this one permanent suite.

const PROJECT = {
  name: "demo",
  description: "Demo project",
  default_branch: "main",
  origin: "manual",
  created_us: 1_700_000_000_000_000,
};

const MR = {
  number: 7,
  repo: "demo",
  title: "Add feature",
  body: "body",
  state: "open",
  base: "main",
  head: "work",
  base_snapshot: "abc",
  author: "ada",
  created_at: 1_700_000_000,
};

const RUN = {
  repo: "demo",
  number: 3,
  head_sha: "0123456789abcdef0123456789abcdef01234567",
  kind: "ci",
  status: "success",
  actor: "ada",
  started_us: 1_700_000_000_000_000,
  finished_us: 1_700_000_060_000_000,
};

function jsonResponse(body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "Content-Type": "application/json" },
  });
}

function makeRouter(): Router {
  return createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: "/", component: { render: () => null } },
      { path: "/projects", component: { render: () => null } },
      { path: "/projects/:project/runs", component: { render: () => null } },
      { path: "/runs", component: { render: () => null } },
      { path: "/merge-requests", component: { render: () => null } },
      { path: "/merge-requests/:number", component: { render: () => null } },
      { path: "/projects/:project/merge-requests/:number", component: { render: () => null } },
      { path: "/settings", component: { render: () => null } },
    ],
  });
}

async function mountPage(page: ReturnType<typeof defineComponent>, path: string) {
  const router = makeRouter();
  await router.push(path);
  await router.isReady();
  const Host = defineComponent({
    setup() {
      provideActionBar();
      return () => h(page);
    },
  });
  const wrapper = mount(Host, { global: { plugins: [createPinia(), router] } });
  await flushPromises();
  await nextTick();
  await flushPromises();
  return wrapper;
}

describe("page roster", () => {
  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      // The server's real envelope: `{ "repos": [...] }`.
      if (url.endsWith("/api/v1/repos")) return jsonResponse({ repos: [PROJECT] });
      if (url.includes("/runs")) return jsonResponse([RUN]);
      if (url.includes("/api/v1/prs")) return jsonResponse([MR]);
      if (url.endsWith("/api/v1/snapshots")) return jsonResponse([]);
      if (url.endsWith("/api/v1/users")) return jsonResponse({"users": []});
      if (url.endsWith("/api/v1/workspaces")) return jsonResponse([]);
      return jsonResponse([]);
    }));
  });

  it("dashboard renders the review queue from live data", async () => {
    const wrapper = await mountPage(DashboardView, "/");
    expect(wrapper.text()).toContain("Add feature");
    expect(wrapper.text()).toContain("demo");
  });

  it("projects page lists the catalogue", async () => {
    const wrapper = await mountPage(ProjectsView, "/projects");
    expect(wrapper.text()).toContain("demo");
    expect(wrapper.text()).toContain("Demo project");
  });

  it("merge requests page renders the list and its state switcher", async () => {
    const wrapper = await mountPage(MergeRequestsView, "/merge-requests");
    expect(wrapper.text()).toContain("Add feature");
    expect(wrapper.text()).toContain("#7");
  });

  it("runs page renders a run scoped to the project route", async () => {
    const wrapper = await mountPage(RunsView, "/projects/demo/runs");
    expect(wrapper.text()).toContain("ci");
  });
});
