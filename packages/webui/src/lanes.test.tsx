import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { defineComponent, h, nextTick, ref } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { provideActionBar, useDataFreshness } from "@celestia-island/hikari";

import App from "./App";
import { gateway } from "./api/gateway";
import { useAsyncData } from "./composables/useAsyncData";
import { installNoaI18n } from "./i18n";
import { router } from "./router";
import DashboardView from "./views/DashboardView";
import ProjectOverviewView from "./views/projects/ProjectOverviewView";
import UsersView from "./views/access/UsersView";

// Behaviour pins that each exist because a mutation survived everything
// else. They are kept together because they share one harness: the real
// dashboard (or the real app) against a switchable `fetch`, with fake
// timers where the 30 s poll itself is under test.

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });
}

const PROJECT = { name: "demo", description: "Demo project", default_branch: "main", origin: "manual", created_us: 1_700_000_000_000_000 };
const MR = { number: 7, repo: "demo", title: "Add feature", body: "body", state: "open", base: "main", head: "work", base_snapshot: "abc", author: "ada", created_at: 1_700_000_000 };

type FetchHandler = (input: RequestInfo | URL) => Promise<Response>;
let handler: FetchHandler;
const fetchMock = vi.fn(async (input: RequestInfo | URL) => handler(input));
const okHandler: FetchHandler = async (input) => {
  const url = String(input);
  if (url.endsWith("/api/v1/repos")) return jsonResponse({ repos: [PROJECT] });
  if (url.includes("/api/v1/prs")) return jsonResponse([MR]);
  if (url.endsWith("/api/v1/users")) return jsonResponse({ users: [] });
  return jsonResponse([]);
};
const forbiddenUsers: FetchHandler = async (input) =>
  String(input).endsWith("/api/v1/users") ? jsonResponse({}, 403) : okHandler(input);
const count = (suffix: string) =>
  fetchMock.mock.calls.filter((call) => String(call[0]).endsWith(suffix)).length;

function makeRouter(): Router {
  return createRouter({ history: createMemoryHistory(), routes: [{ path: "/", component: { render: () => null } }] });
}

async function mountDashboard() {
  const pageRouter = makeRouter();
  await pageRouter.push("/");
  await pageRouter.isReady();
  const Host = defineComponent({
    setup() {
      provideActionBar();
      return () => h(DashboardView);
    },
  });
  const wrapper = mount(Host, { global: { plugins: [createPinia(), pageRouter] } });
  await flushPromises();
  await nextTick();
  await flushPromises();
  return wrapper;
}

async function mountApp() {
  await router.replace("/");
  await router.isReady();
  const wrapper = mount(App, { global: { plugins: [router] }, attachTo: document.body });
  await flushPromises();
  await nextTick();
  await new Promise((resolve) => setTimeout(resolve, 30));
  await flushPromises();
  return wrapper;
}

describe("lane behaviour pins", () => {
  beforeEach(() => {
    handler = okHandler;
    fetchMock.mockClear();
    setActivePinia(createPinia());
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    vi.stubGlobal("fetch", fetchMock);
  });
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("unmounting the app unregisters the 401 hook (a stale store cannot clear a live token)", async () => {
    const wrapper = await mountApp();
    wrapper.unmount();
    setActivePinia(createPinia());
    handler = async () => jsonResponse({}, 401);
    await expect(gateway.probe()).rejects.toMatchObject({ kind: "unauthorized" });
    expect(window.localStorage.getItem("noa.server_token")).toBe("test-token");
  });

  it("a paused lane does not call its loader again", async () => {
    let calls = 0;
    const pause = ref(false);
    const lane = useAsyncData(async () => { calls += 1; return calls; }, { pause, immediate: false });
    await lane.reload();
    expect(calls).toBe(1);
    pause.value = true;
    await lane.reload();
    expect(calls).toBe(1);
  });

  it("a 403 on the admin-only read pauses the lane: no re-poll, lane out of the light", async () => {
    handler = forbiddenUsers;
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const wrapper = await mountDashboard();
      expect(count("/api/v1/users")).toBe(1);
      await vi.advanceTimersByTimeAsync(30_000);
      await flushPromises();
      expect(count("/api/v1/users")).toBe(1);
      const freshness = useDataFreshness();
      expect(freshness.lanes.value.map((lane) => lane.label)).not.toContain("Users");
      expect(freshness.state.value).not.toBe("stale");
      wrapper.unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("a 403 on the admin-only read hides its counter", async () => {
    handler = forbiddenUsers;
    const wrapper = await mountDashboard();
    try {
      expect(wrapper.text()).not.toContain("Users");
    } finally {
      wrapper.unmount();
    }
  });

  it("a failed poll over a loaded dashboard keeps the body and says so", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const wrapper = await mountDashboard();
      expect(wrapper.text()).toContain("Add feature");
      handler = async () => jsonResponse({}, 500);
      await vi.advanceTimersByTimeAsync(30_000);
      await flushPromises();
      expect(wrapper.text()).toContain("Add feature");
      expect(wrapper.text()).toContain("demo");
      expect(wrapper.find(".hk-alert").exists()).toBe(true);
      wrapper.unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("a merge-request read that never loaded is a hard error even with projects on screen", async () => {
    handler = async (input) =>
      String(input).includes("/api/v1/prs") ? jsonResponse({}, 500) : okHandler(input);
    const wrapper = await mountDashboard();
    try {
      // The whole body gives way to the error state (with its retry) — it
      // must not render an empty "awaiting review" queue over a green light.
      expect(wrapper.find(".hk-alert").exists()).toBe(false);
      expect(wrapper.find("[class*='empty-state'], .hk-empty-state").exists()).toBe(true);
      expect(wrapper.text()).not.toContain("demo");
    } finally {
      wrapper.unmount();
    }
  });

  it("a failed poll over a loaded project overview keeps the body", async () => {
    const pageRouter = createRouter({
      history: createMemoryHistory(),
      routes: [{ path: "/projects/:project", component: { render: () => null } }],
    });
    await pageRouter.push("/projects/demo");
    await pageRouter.isReady();
    const Host = defineComponent({
      setup() {
        provideActionBar();
        return () => h(ProjectOverviewView);
      },
    });
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const wrapper = mount(Host, { global: { plugins: [createPinia(), pageRouter] } });
      await flushPromises();
      await nextTick();
      await flushPromises();
      expect(wrapper.text()).toContain("/git/demo");
      handler = async () => jsonResponse({}, 500);
      await vi.advanceTimersByTimeAsync(30_000);
      await flushPromises();
      expect(wrapper.text()).toContain("/git/demo");
      wrapper.unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("the users page stops asking after a 403", async () => {
    handler = forbiddenUsers;
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const pageRouter = makeRouter();
      await pageRouter.push("/");
      await pageRouter.isReady();
      const Host = defineComponent({
        setup() {
          provideActionBar();
          return () => h(UsersView);
        },
      });
      const wrapper = mount(Host, { global: { plugins: [createPinia(), pageRouter] } });
      await flushPromises();
      expect(count("/api/v1/users")).toBe(1);
      await vi.advanceTimersByTimeAsync(30_000);
      await flushPromises();
      expect(count("/api/v1/users")).toBe(1);
      wrapper.unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("the merge-request lane label is translated (it reads a live key)", async () => {
    // In English a dead key's fallback label happens to spell the same words
    // as mr.title; in zh-Hans the two part ways.
    const { setNoaLocale } = await import("./i18n");
    setNoaLocale("zh-Hans");
    let wrapper: Awaited<ReturnType<typeof mountDashboard>> | undefined;
    try {
      wrapper = await mountDashboard();
      const labels = useDataFreshness().lanes.value.map((lane) => lane.label);
      expect(labels, labels.join(" | ")).toContain("合并请求");
      expect(labels).not.toContain("Merge requests");
    } finally {
      wrapper?.unmount();
      setNoaLocale("en");
    }
  });
});
