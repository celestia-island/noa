import { flushPromises, mount, type DOMWrapper } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it } from "vitest";
import { defineComponent, h, nextTick } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { provideActionBar } from "@celestia-island/hikari";

import { setRpcClientFactory } from "@/api/gateway";
import type { SearchResult } from "@/bindings";
import { installNoaI18n } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import { FakeRpcHub, internalRefusal, type Responder } from "@/test/rpcFake";
import SearchView from "./SearchView";

// The Search page (slice 5a) over the recording RPC fake: a thin client of
// ONE `search.query` per `?q=` -- no fan-out over the list endpoints, no
// client-side filter. The groups render straight from the answer (merge
// requests with their state pill, issues linking to /issues/:n, labels as
// badges, milestones with state and due date, runs, and accounts only when
// the server searched them for the role); a failed read surfaces through
// PageState and Retry re-issues; no query means the empty state and no call;
// re-submitting the same term re-issues.

const FULL: SearchResult = {
  query: "zephyr",
  projects: [
    { name: "orbital", description: "zephyr wind tunnel", default_branch: "master", origin: "manual", created_us: 1 },
  ],
  merge_requests: [
    {
      number: 7,
      repo: "demo",
      title: "zephyr glider",
      body: "",
      state: "open",
      base: "main",
      head: "feat",
      base_snapshot: "noa_empty",
      author: "ada",
      created_at: 1,
      reviewers: [],
    },
    {
      number: 2,
      repo: "",
      title: "zephyr drifter",
      body: "",
      state: "merged",
      base: "main",
      head: "feat",
      base_snapshot: "noa_empty",
      author: "ada",
      created_at: 1,
      reviewers: [],
    },
  ],
  issues: [
    { number: 3, project: "demo", title: "Calm skies", body: "", author: "ada", state: "closed", created_us: 1, updated_us: 1 },
  ],
  labels: [{ name: "breeze", color: "#059669", description: "zephyr tag" }],
  milestones: [{ name: "gust", title: "Spring release", description: "zephyr plan", state: "open" }],
  runs: [
    {
      repo: "demo",
      number: 12,
      head_sha: "0123456789abcdef0123456789abcdef01234567",
      kind: "basic-check",
      status: "success",
      actor: "runner-zephyr",
      started_us: 1,
      finished_us: null,
      log_ref: null,
      summary: null,
    },
  ],
  users: [{ name: "zephyr-fan", role: "reader" }],
  users_searchable: true,
};

/** The answer a non-admin role gets: every other corpus, no accounts. */
const OPERATOR: SearchResult = { ...FULL, users: [], users_searchable: false };

function makeRouter(): Router {
  return createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: "/search", component: { render: () => null } },
      // Every link a group renders resolves, so an href assertion reads the
      // real route and not a catch-all.
      { path: "/projects/:project", component: { render: () => null } },
      { path: "/projects/:project/merge-requests/:number", component: { render: () => null } },
      { path: "/merge-requests/:number", component: { render: () => null } },
      { path: "/issues/:number", component: { render: () => null } },
    ],
  });
}

async function settle(times = 4): Promise<void> {
  for (let index = 0; index < times; index += 1) {
    await flushPromises();
    await nextTick();
  }
}

async function mountPage(path = "/search", role: "operator" | "reader" | "admin" = "operator") {
  const pageRouter = makeRouter();
  await pageRouter.push(path);
  await pageRouter.isReady();
  const pinia = createPinia();
  setActivePinia(pinia);
  useSessionStore().identity = { name: "ada", role };
  const Host = defineComponent({
    setup() {
      const bar = provideActionBar();
      return () => (
        <div>
          <div class="test-actions">{bar.actions.value.flatMap((render) => render())}</div>
          {h(SearchView)}
        </div>
      );
    },
  });
  const wrapper = mount(Host, {
    global: { plugins: [pinia, pageRouter], stubs: { teleport: true } },
  });
  await settle(4);
  return { wrapper, router: pageRouter };
}

type Wrapper = ReturnType<typeof mount>;

/** The result card whose title names the group. */
function card(wrapper: Wrapper, title: string): DOMWrapper<Element> {
  const found = wrapper
    .findAll(".hk-card")
    .find((candidate) => candidate.find(".hk-card-title").exists() && candidate.find(".hk-card-title").text() === title);
  expect(found, `a "${title}" card`).toBeDefined();
  return found!;
}

function cardTitles(wrapper: Wrapper): string[] {
  return wrapper.findAll(".hk-card-title").map((title) => title.text());
}

function hrefs(root: DOMWrapper<Element>): string[] {
  return root.findAll("a.noa-link").map((link) => link.attributes("href") ?? "");
}

function pills(root: DOMWrapper<Element>): string[] {
  return root.findAll(".hk-status-pill").map((pill) => pill.text());
}

function answer(query: string): SearchResult {
  return { ...FULL, query };
}

describe("search page", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
  });

  it("issues exactly one search.query per query and no list fan-out", async () => {
    hub.respond = (call) => (call.method === "search.query" ? answer((call.params as { q: string }).q) : []);
    const { wrapper, router } = await mountPage("/search?q=zephyr");
    try {
      expect(hub.latest.calls).toEqual([{ method: "search.query", params: { q: "zephyr" } }]);

      // A new query is one more call with the new needle -- still nothing else.
      await router.replace({ query: { q: "orbital" } });
      await settle(4);
      expect(hub.calls("search.query").map((call) => call.params)).toEqual([{ q: "zephyr" }, { q: "orbital" }]);
      expect(hub.latest.calls.filter((call) => call.method !== "search.query")).toEqual([]);
    } finally {
      wrapper.unmount();
    }
  });

  it("renders every group from the answer and links each hit to its page", async () => {
    hub.respond = (call) => (call.method === "search.query" ? FULL : []);
    const { wrapper } = await mountPage("/search?q=zephyr");
    try {
      expect(cardTitles(wrapper)).toEqual([
        "Projects",
        "Merge requests",
        "Issues",
        "Labels",
        "Milestones",
        "Runs",
        "Users",
      ]);

      const projects = card(wrapper, "Projects");
      expect(projects.text()).toContain("orbital");
      expect(projects.text()).toContain("zephyr wind tunnel");
      expect(hrefs(projects)).toEqual(["/projects/orbital"]);

      // A merge request links to its own route (scoped under its project
      // when it has one, the bare route when it does not) and shows its state.
      const requests = card(wrapper, "Merge requests");
      expect(requests.text()).toContain("zephyr glider");
      expect(requests.text()).toContain("zephyr drifter");
      expect(hrefs(requests)).toEqual([
        "/projects/demo/merge-requests/7",
        "/projects/demo/merge-requests/7",
        "/projects/demo",
        "/merge-requests/2",
        "/merge-requests/2",
      ]);
      expect(pills(requests)).toEqual(["Open", "Merged"]);

      // An issue is `#N` + title + state + project, both links to /issues/:n.
      const issues = card(wrapper, "Issues");
      expect(issues.text()).toContain("#3");
      expect(issues.text()).toContain("Calm skies");
      expect(issues.text()).toContain("demo");
      expect(hrefs(issues)).toEqual(["/issues/3", "/issues/3"]);
      expect(pills(issues)).toEqual(["Closed"]);

      const labels = card(wrapper, "Labels");
      expect(labels.find(".hk-badge").text()).toBe("breeze");
      expect(labels.text()).toContain("zephyr tag");

      const milestones = card(wrapper, "Milestones");
      expect(milestones.text()).toContain("Spring release");
      expect(pills(milestones)).toEqual(["Open"]);
      // No due date on the wire reads as the muted "None", like the catalog.
      expect(milestones.text()).toContain("None");

      const runs = card(wrapper, "Runs");
      expect(runs.text()).toContain("#12");
      expect(runs.text()).toContain("basic-check");
      expect(runs.text()).toContain("runner-zephyr");
      expect(hrefs(runs)).toEqual(["/projects/demo"]);

      const users = card(wrapper, "Users");
      expect(users.text()).toContain("zephyr-fan");
      expect(users.text()).toContain("Reader");
    } finally {
      wrapper.unmount();
    }
  });

  it("hides the Users group for an operator answer", async () => {
    hub.respond = (call) => (call.method === "search.query" ? OPERATOR : []);
    const { wrapper } = await mountPage("/search?q=zephyr", "operator");
    try {
      expect(cardTitles(wrapper)).toEqual(["Projects", "Merge requests", "Issues", "Labels", "Milestones", "Runs"]);
      expect(wrapper.text()).not.toContain("Users");
      expect(wrapper.text()).not.toContain("zephyr-fan");
    } finally {
      wrapper.unmount();
    }
  });

  it("hides the Users group when users_searchable is false even if the answer carried users", async () => {
    // The GATE is `users_searchable`: a non-empty `users` array on an answer
    // that says accounts were not searched must not paint the Users group.
    hub.respond = (call) =>
      call.method === "search.query" ? { ...OPERATOR, users: FULL.users, users_searchable: false } : [];
    const { wrapper } = await mountPage("/search?q=zephyr", "operator");
    try {
      expect(cardTitles(wrapper)).not.toContain("Users");
      expect(wrapper.text()).not.toContain("zephyr-fan");
    } finally {
      wrapper.unmount();
    }
  });

  it("surfaces a failed read through PageState and Retry re-issues the query", async () => {
    let attempts = 0;
    hub.respond = (call) => {
      if (call.method !== "search.query") return [];
      attempts += 1;
      if (attempts === 1) throw internalRefusal("search.query");
      return FULL;
    };
    const { wrapper } = await mountPage("/search?q=zephyr");
    try {
      expect(hub.count("search.query")).toBe(1);
      expect(wrapper.text()).toContain("Server error");
      expect(wrapper.text()).toContain("The server reported an error while handling this request.");
      expect(cardTitles(wrapper)).toEqual([]);

      const retry = wrapper.findAll("button").find((candidate) => candidate.text() === "Retry");
      expect(retry).toBeDefined();
      await retry!.trigger("click");
      await settle(4);
      expect(hub.calls("search.query").map((call) => call.params)).toEqual([{ q: "zephyr" }, { q: "zephyr" }]);
      expect(wrapper.text()).not.toContain("Server error");
      expect(cardTitles(wrapper)).toContain("Merge requests");
    } finally {
      wrapper.unmount();
    }
  });

  it("shows the empty state and makes no call without a query", async () => {
    hub.respond = () => FULL;
    const { wrapper } = await mountPage("/search");
    try {
      // Nothing is fetched at all: not even a client is dialled.
      expect(hub.clients).toHaveLength(0);
      expect(hub.calls()).toEqual([]);
      expect(wrapper.text()).toContain("Search this server");
      expect(wrapper.text()).toContain("Search across projects, merge requests, issues, labels, milestones, runs and users on this server.");
      expect(cardTitles(wrapper)).toEqual([]);
    } finally {
      wrapper.unmount();
    }
  });

  it("answers no results for a query that matched nothing", async () => {
    const empty: SearchResult = {
      query: "quiet",
      projects: [],
      merge_requests: [],
      issues: [],
      labels: [],
      milestones: [],
      runs: [],
      users: [],
      users_searchable: true,
    };
    hub.respond = (call) => (call.method === "search.query" ? empty : []);
    const { wrapper } = await mountPage("/search?q=quiet");
    try {
      expect(hub.count("search.query")).toBe(1);
      expect(wrapper.text()).toContain("Nothing matched “quiet”.");
      expect(cardTitles(wrapper)).toEqual([]);
    } finally {
      wrapper.unmount();
    }
  });

  it("re-issues when the same term is submitted again", async () => {
    hub.respond = (call) => (call.method === "search.query" ? FULL : []);
    const { wrapper, router } = await mountPage("/search?q=zephyr");
    try {
      expect(hub.count("search.query")).toBe(1);

      const trigger = wrapper.find(".test-actions button[aria-label=\"Search\"]");
      expect(trigger.exists()).toBe(true);
      await trigger.trigger("click");
      await settle(2);
      const modal = wrapper.find(".hk-modal-content");
      expect(modal.exists()).toBe(true);
      // The dialog opens pre-filled with the current query.
      const input = modal.find("input");
      expect((input.element as HTMLInputElement).value).toBe("zephyr");
      expect(input.attributes("placeholder")).toBe(
        "Search projects, merge requests, issues, labels, milestones, runs and users",
      );
      const submit = modal.findAll("button").find((candidate) => candidate.text() === "Search");
      expect(submit).toBeDefined();
      await submit!.trigger("click");
      await settle(4);
      // Same term: the navigation is a no-op, so the page reloaded on purpose.
      expect(router.currentRoute.value.query).toEqual({ q: "zephyr" });
      expect(hub.calls("search.query").map((call) => call.params)).toEqual([{ q: "zephyr" }, { q: "zephyr" }]);

      // A different term rides the URL and issues one call for it.
      await trigger.trigger("click");
      await settle(2);
      await wrapper.find(".hk-modal-content input").setValue("gust");
      await wrapper
        .find(".hk-modal-content")
        .findAll("button")
        .find((candidate) => candidate.text() === "Search")!
        .trigger("click");
      await settle(4);
      expect(router.currentRoute.value.query).toEqual({ q: "gust" });
      expect(hub.calls("search.query").map((call) => call.params)).toEqual([{ q: "zephyr" }, { q: "zephyr" }, { q: "gust" }]);
    } finally {
      wrapper.unmount();
    }
  });

  it("does not show the previous answer under a new query while it loads", async () => {
    let release: (() => void) | null = null;
    const responder: Responder = (call) => {
      if (call.method !== "search.query") return [];
      const q = (call.params as { q: string }).q;
      if (q === "zephyr") return Promise.resolve(FULL);
      return new Promise<SearchResult>((resolve) => {
        release = () => resolve({ ...FULL, query: q, merge_requests: [], issues: [] });
      });
    };
    hub.respond = responder;
    const { wrapper, router } = await mountPage("/search?q=zephyr");
    try {
      expect(cardTitles(wrapper)).toContain("Merge requests");
      await router.replace({ query: { q: "orbital" } });
      await settle(2);
      // In flight: the old groups are gone (loading), not re-labelled as the
      // new query's matches.
      expect(hub.count("search.query")).toBe(2);
      expect(cardTitles(wrapper)).toEqual([]);
      expect(wrapper.text()).not.toContain("zephyr glider");
      expect(wrapper.text()).not.toContain("Nothing matched");
      release!();
      await settle(4);
      expect(cardTitles(wrapper)).toEqual(["Projects", "Labels", "Milestones", "Runs", "Users"]);
    } finally {
      wrapper.unmount();
    }
  });
});
