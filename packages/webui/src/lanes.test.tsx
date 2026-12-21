import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { defineComponent, h, nextTick, ref } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { provideActionBar, useDataFreshness } from "@celestia-island/hikari";

import App from "./App";
import { gateway, setRpcClientFactory } from "./api/gateway";
import { useAsyncData } from "./composables/useAsyncData";
import { installNoaI18n } from "./i18n";
import { router } from "./router";
import DashboardView from "./views/DashboardView";
import ProjectOverviewView from "./views/projects/ProjectOverviewView";
import UsersView from "./views/access/UsersView";
import { FakeRpcHub, guardRefusal, internalRefusal, unauthorizedLane, type Responder } from "@/test/rpcFake";

// Behaviour pins that each exist because a mutation survived everything
// else. They are kept together because they share one harness: the real
// dashboard (or the real app) against a switchable RPC responder, with fake
// timers where the 30 s poll itself is under test.

const PROJECT = { name: "demo", description: "Demo project", default_branch: "main", origin: "manual", created_us: 1_700_000_000_000_000 };
const MR = { number: 7, repo: "demo", title: "Add feature", body: "body", state: "open", base: "main", head: "work", base_snapshot: "abc", author: "ada", created_at: 1_700_000_000 };

let hub: FakeRpcHub;
const okHandler: Responder = (call) => {
  switch (call.method) {
    case "me":
      // The identity read the shell makes once it is connected.
      return { name: "ada", role: "admin" };
    case "repos.list":
      return { repos: [PROJECT] };
    case "prs.list":
      return [MR];
    case "users.list":
      return { users: [] };
    default:
      return [];
  }
};
// The admin-only read as a reader hears it over RPC: the guard's -32005,
// which the REST twin answered with 403.
const forbiddenUsers: Responder = (call) => {
  if (call.method === "users.list") throw guardRefusal(call.method);
  return okHandler(call);
};
const count = (method: string) => hub.count(method);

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
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
    hub.respond = okHandler;
    setActivePinia(createPinia());
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
  });

  it("unmounting the app unregisters the 401 hook (a stale store cannot clear a live token)", async () => {
    const wrapper = await mountApp();
    wrapper.unmount();
    setActivePinia(createPinia());
    hub.respond = (call) => {
      throw unauthorizedLane(call.method);
    };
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
    hub.respond = forbiddenUsers;
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const wrapper = await mountDashboard();
      expect(count("users.list")).toBe(1);
      await vi.advanceTimersByTimeAsync(30_000);
      await flushPromises();
      expect(count("users.list")).toBe(1);
      const freshness = useDataFreshness();
      expect(freshness.lanes.value.map((lane) => lane.label)).not.toContain("Users");
      expect(freshness.state.value).not.toBe("stale");
      wrapper.unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("a 403 on the admin-only read hides its counter", async () => {
    hub.respond = forbiddenUsers;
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
      hub.respond = (call) => {
        throw internalRefusal(call.method);
      };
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
    hub.respond = (call) => {
      if (call.method === "prs.list") throw internalRefusal(call.method);
      return okHandler(call);
    };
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
      hub.respond = (call) => {
        throw internalRefusal(call.method);
      };
      await vi.advanceTimersByTimeAsync(30_000);
      await flushPromises();
      expect(wrapper.text()).toContain("/git/demo");
      wrapper.unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("the users page stops asking after a 403", async () => {
    hub.respond = forbiddenUsers;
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
      expect(count("users.list")).toBe(1);
      await vi.advanceTimersByTimeAsync(30_000);
      await flushPromises();
      expect(count("users.list")).toBe(1);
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
