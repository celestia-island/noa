import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it } from "vitest";
import { defineComponent, h, nextTick } from "vue";
import { createMemoryHistory, createRouter } from "vue-router";

import { provideActionBar } from "@celestia-island/hikari";

import { setRpcClientFactory } from "@/api/gateway";
import type { RepoEntry, RepoNameParams } from "@/bindings";
import { installNoaI18n } from "@/i18n";
import { useProjectsStore } from "@/stores/projects";
import { useSessionStore } from "@/stores/session";
import { FakeRpcHub, statusRefusal, type RecordedCall, type Responder } from "@/test/rpcFake";
import ProjectsView from "./ProjectsView";

// The projects page delete lane (slice 7f) over the recording RPC fake:
// Delete is admin-only (the same verdict the server repos.delete Admin
// capability enforces), sits behind a confirm naming the repository and the
// guards the server applies (a live mirror job / open merge requests), sends
// repos.delete { name } only on confirm, reloads both the catalogue and the
// header picker store and reports the deleted name; a 409 keeps the modal
// open with the server message and reloads nothing; Cancel sends nothing; a
// reader or operator sees no actions column and no Delete at all; deleting
// the currently selected project clears the selection so the picker never
// sits on a dead name.

const DEMO: RepoEntry = {
  name: "demo",
  description: "Demo project",
  default_branch: "main",
  origin: "manual",
  created_us: 1_700_000_000_000_000,
};
const API: RepoEntry = {
  name: "api",
  default_branch: "master",
  origin: "mirror",
  created_us: 1_700_000_100_000_000,
};

interface Shelf {
  repos: RepoEntry[];
  refusal?: string | null;
}

function responder(shelf: Shelf): Responder {
  return (call: RecordedCall) => {
    switch (call.method) {
      case "repos.list":
        return { repos: shelf.repos };
      case "repos.delete": {
        const params = call.params as RepoNameParams;
        if (shelf.refusal) throw statusRefusal(409, shelf.refusal)(call.method);
        if (!shelf.repos.some((repo) => repo.name === params.name)) {
          throw statusRefusal(404, "repo '" + params.name + "' not found")(call.method);
        }
        shelf.repos = shelf.repos.filter((repo) => repo.name !== params.name);
        return { deleted: true };
      }
      default:
        return [];
    }
  };
}

async function settle(times = 4): Promise<void> {
  for (let index = 0; index < times; index += 1) {
    await flushPromises();
    await nextTick();
  }
}

async function mountPage(role: "admin" | "operator" | "reader", shelf: Shelf, selected?: string) {
  const pinia = createPinia();
  setActivePinia(pinia);
  useSessionStore().identity = { name: role === "admin" ? "ada" : "viewer", role };
  const store = useProjectsStore();
  store.items = [...shelf.repos];
  // The app's store has already loaded once by the time a page mounts:
  // marking that is what makes a FORCED reload the only way the store
  // picks up a delete (a plain load() would be a no-op).
  store.loaded = true;
  if (selected) store.select(selected);
  const router = createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: "/projects", component: { render: () => null } },
      { path: "/projects/:project", component: { render: () => null } },
    ],
  });
  await router.push("/projects");
  await router.isReady();
  const Host = defineComponent({
    setup() {
      const bar = provideActionBar();
      return () => (
        <div>
          <div class="test-actions">{bar.actions.value.flatMap((render) => render())}</div>
          <div class="test-picker">{store.current?.name ?? store.selected}</div>
          {h(ProjectsView)}
        </div>
      );
    },
  });
  // The dialogs teleport to the overlay root on <body>; stubbing Teleport
  // keeps their content in the tree so the suite can read and click it.
  const wrapper = mount(Host, {
    global: { plugins: [pinia, router], stubs: { teleport: true } },
  });
  await settle(4);
  return { wrapper, store };
}

function rowButtons(root: ReturnType<typeof mount>, name: string, label: string) {
  const row = root.findAll(".hk-table-row").find((candidate) => candidate.text().includes(name));
  return row ? row.findAll("button").filter((candidate) => candidate.text() === label) : [];
}

function modalButton(root: ReturnType<typeof mount>, label: string) {
  return root.findAll(".hk-modal-footer button").find((candidate) => candidate.text() === label);
}

/** The modal content that spells the needle, or the topmost modal content. */
function modal(root: ReturnType<typeof mount>, needle?: string) {
  const contents = root.findAll(".hk-modal-content");
  const matching =
    needle === undefined ? contents : contents.filter((candidate) => candidate.text().includes(needle));
  return matching[matching.length - 1]!;
}

/** Let a closing dialog finish its leave: happy-dom never fires
 *  transitionend, so the surface machine runs on its own clock (~340 ms). */
async function settleLeave(root: ReturnType<typeof mount>): Promise<void> {
  const deadline = Date.now() + 2000;
  while (root.find(".hk-modal-content-leave-active").exists() && Date.now() < deadline) {
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  await settle(2);
}

describe("projects page delete", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.clear();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
    document.body.innerHTML = "";
  });

  it("deletes a project only after confirm, reloads catalogue and store, and reports the name", async () => {
    const shelf: Shelf = { repos: [DEMO, API] };
    hub.respond = responder(shelf);
    const { wrapper, store } = await mountPage("admin", shelf);
    try {
      expect(wrapper.findAll(".hk-table-row")).toHaveLength(2);
      expect(wrapper.findAll(".hk-table-header-label").map((label) => label.text())).toContain("Actions");
      expect(rowButtons(wrapper, "demo", "Delete")).toHaveLength(1);
      expect(rowButtons(wrapper, "api", "Delete")).toHaveLength(1);

      await rowButtons(wrapper, "demo", "Delete")[0]!.trigger("click");
      await settle(2);
      const confirm = modal(wrapper);
      expect(confirm.text()).toContain("Delete project");
      expect(confirm.text()).toContain("Delete project “demo”?");
      expect(confirm.text()).toContain("mirror job");
      expect(confirm.text()).toContain("open merge requests");
      expect(confirm.text()).toContain("cannot be undone");
      // Opening the confirm deleted nothing yet.
      expect(hub.count("repos.delete")).toBe(0);

      await modalButton(wrapper, "Delete")!.trigger("click");
      await settle(4);
      expect(hub.calls("repos.delete").map((call) => call.params)).toEqual([{ name: "demo" }]);
      // The catalogue reload and the header store load are two reads: one
      // initial mount read plus these two.
      expect(hub.count("repos.list")).toBe(3);
      const rows = wrapper.findAll(".hk-table-row").map((row) => row.text());
      expect(rows).toHaveLength(1);
      expect(rows[0]).toContain("api");
      expect(rows[0]).not.toContain("demo");
      expect(wrapper.find(".hk-alert-info").text()).toContain("Deleted “demo”.");
      expect(store.items.map((repo) => repo.name)).toEqual(["api"]);
      await settleLeave(wrapper);
      expect(wrapper.find(".hk-modal-content").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps the modal open with the server 409 message for a mirror job or open PRs", async () => {
    const messages = [
      "repo 'demo' still has a mirror job; delete the job first",
      "repo 'demo' has 2 open PR(s); close or merge them first",
    ];
    for (const message of messages) {
      const shelf: Shelf = { repos: [DEMO, API], refusal: message };
      const localHub = new FakeRpcHub();
      setRpcClientFactory(localHub.factory);
      localHub.respond = responder(shelf);
      const { wrapper } = await mountPage("admin", shelf);
      try {
        await rowButtons(wrapper, "demo", "Delete")[0]!.trigger("click");
        await settle(2);
        await modalButton(wrapper, "Delete")!.trigger("click");
        await settle(4);
        expect(localHub.calls("repos.delete").map((call) => call.params)).toEqual([{ name: "demo" }]);
        const open = modal(wrapper, "Delete project");
        expect(open.text()).toContain(message);
        expect(open.find(".hk-alert-error").text()).toContain(message);
        // A refusal reloads nothing and deletes nothing.
        expect(localHub.count("repos.list")).toBe(1);
        expect(shelf.repos.map((repo) => repo.name)).toEqual(["demo", "api"]);
        expect(wrapper.find(".hk-alert-info").exists()).toBe(false);
        await settleLeave(wrapper);
        expect(wrapper.find(".hk-modal-content").exists()).toBe(true);
      } finally {
        wrapper.unmount();
      }
    }
  });

  it("sends nothing when the confirm is cancelled", async () => {
    const shelf: Shelf = { repos: [DEMO, API] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("admin", shelf);
    try {
      await rowButtons(wrapper, "demo", "Delete")[0]!.trigger("click");
      await settle(2);
      expect(modal(wrapper).text()).toContain("Delete project “demo”?");
      await modalButton(wrapper, "Cancel")!.trigger("click");
      await settleLeave(wrapper);
      expect(hub.count("repos.delete")).toBe(0);
      expect(hub.count("repos.list")).toBe(1);
      expect(shelf.repos).toHaveLength(2);
      expect(wrapper.find(".hk-modal-content").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("gives a reader and an operator no actions column and no Delete", async () => {
    for (const role of ["reader", "operator"] as const) {
      const shelf: Shelf = { repos: [DEMO, API] };
      hub.respond = responder(shelf);
      const { wrapper } = await mountPage(role, shelf);
      try {
        expect(wrapper.findAll(".hk-table-row")).toHaveLength(2);
        expect(wrapper.findAll(".hk-table-header-label").map((label) => label.text())).toEqual([
          "Project",
          "Description",
          "Default branch",
          "Origin",
          "Registered",
        ]);
        expect(wrapper.find(".noa-project-actions").exists()).toBe(false);
        expect(wrapper.findAll(".hk-table-row button")).toHaveLength(0);
        expect(rowButtons(wrapper, "demo", "Delete")).toHaveLength(0);
        expect(hub.count("repos.delete")).toBe(0);
      } finally {
        wrapper.unmount();
      }
    }
  });

  it("clears the selected project when the deleted row was the current selection", async () => {
    const shelf: Shelf = { repos: [DEMO, API] };
    const base = responder(shelf);
    // Hold the catalogue reload the delete starts: the selection must be
    // clear BEFORE any refresh lands, so the picker never even briefly
    // names the deleted repository (a refresh that reconciles later is not
    // what this pins).
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    let lists = 0;
    hub.respond = async (call) => {
      if (call.method === "repos.list") {
        lists += 1;
        if (lists === 2) await held;
      }
      return base(call);
    };
    const { wrapper, store } = await mountPage("admin", shelf, "demo");
    try {
      expect(store.selected).toBe("demo");
      expect(wrapper.find(".test-picker").text()).toBe("demo");
      await rowButtons(wrapper, "demo", "Delete")[0]!.trigger("click");
      await settle(2);
      await modalButton(wrapper, "Delete")!.trigger("click");
      await settle(3);
      // The delete answered and the reload is still in flight.
      expect(hub.count("repos.delete")).toBe(1);
      expect(hub.count("repos.list")).toBe(2);
      expect(store.selected).toBe("");
      expect(wrapper.find(".test-picker").text()).toBe("");
      expect(window.localStorage.getItem("noa.project")).toBeNull();
      release();
      await settle(4);
      expect(store.selected).toBe("");
      expect(store.current).toBeNull();
      expect(store.items.map((repo) => repo.name)).toEqual(["api"]);
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps the selection when a different project is deleted", async () => {
    const shelf: Shelf = { repos: [DEMO, API] };
    hub.respond = responder(shelf);
    const { wrapper, store } = await mountPage("admin", shelf, "api");
    try {
      await rowButtons(wrapper, "demo", "Delete")[0]!.trigger("click");
      await settle(2);
      await modalButton(wrapper, "Delete")!.trigger("click");
      await settle(4);
      expect(store.selected).toBe("api");
      expect(store.current?.name).toBe("api");
      expect(wrapper.find(".test-picker").text()).toBe("api");
      expect(store.items.map((repo) => repo.name)).toEqual(["api"]);
    } finally {
      wrapper.unmount();
    }
  });
});
