import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it } from "vitest";
import { defineComponent, h, nextTick } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { provideActionBar } from "@celestia-island/hikari";

import { setRpcClientFactory } from "@/api/gateway";
import type { MilestoneRecord } from "@/bindings";
import { installNoaI18n } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import { FakeRpcHub, internalRefusal, type Responder } from "@/test/rpcFake";
import MergeRequestsView from "./MergeRequestsView";

// The merge-request list's milestone surface (slice 4c): the `?milestone=`
// query rides into `prs.list` (and an absent / empty one sends no member);
// the Milestone column is ONE `prs.milestone.bulk` read per list answer with
// exactly the displayed numbers, painted with the catalog TITLE and quiet
// on failure; the header's filter select drives the route query and the
// reload; the create dialog passes the picked milestone on `prs.create`.

const V1: MilestoneRecord = { name: "v1", title: "Version 1", state: "open" };
const V2: MilestoneRecord = { name: "v2", title: "Version 2", state: "open" };
const OLD: MilestoneRecord = { name: "old", title: "Old release", state: "closed" };

const MR7 = {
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
const MR8 = { ...MR7, number: 8, title: "Fix typo", milestone: "v2" };
const MR3 = { ...MR7, number: 3, title: "Older fix", milestone: "old" };

function makeRouter(): Router {
  return createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: "/merge-requests", component: { render: () => null } },
      { path: "/merge-requests/:number", component: { render: () => null } },
      { path: "/projects/:project/merge-requests", component: { render: () => null } },
      { path: "/projects/:project/merge-requests/:number", component: { render: () => null } },
    ],
  });
}

async function settle(times = 4): Promise<void> {
  for (let index = 0; index < times; index += 1) {
    await flushPromises();
    await nextTick();
  }
}

/** Mount the list in the action-bar contract and render the header action
 *  cluster (the create button and the milestone filter) in place. */
async function mountList(path = "/merge-requests", role: "operator" | "reader" = "operator") {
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
          <div class="test-footer">{bar.footerCenter.value ? bar.footerCenter.value() : null}</div>
          {h(MergeRequestsView)}
        </div>
      );
    },
  });
  // Dialogs and select panels teleport to the overlay root; the stub keeps
  // their content in the tree so the suite can query and click it.
  const wrapper = mount(Host, {
    global: { plugins: [pinia, pageRouter], stubs: { teleport: true } },
  });
  await settle(4);
  return { wrapper, router: pageRouter };
}

function cellTexts(wrapper: ReturnType<typeof mount>): string[] {
  return wrapper.findAll(".noa-mr-milestone").map((cell) => cell.text());
}

/** The popup-select options rendered in the tree (the stubbed Teleport). */
function popupOptions(wrapper: ReturnType<typeof mount>, scope = ".test-actions"): HTMLElement[] {
  const root = wrapper.find(scope).element as HTMLElement;
  return [...root.querySelectorAll<HTMLElement>(".hk-popup-select-item")];
}

async function pickPopup(wrapper: ReturnType<typeof mount>, scope: string, label: string): Promise<void> {
  wrapper.find(scope + " .hk-popup-select-trigger")!.trigger("click");
  await settle(2);
  const option = popupOptions(wrapper, scope).find((el) => el.textContent?.trim() === label);
  expect(option, `popup option "${label}" mounted`).toBeTruthy();
  option!.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  await new Promise((resolve) => setTimeout(resolve, 60));
  await settle(4);
}

/** The dialog's HkSelect whose caption is `label`: open it, pick `option`. */
async function pickSelect(wrapper: ReturnType<typeof mount>, label: string, option: string): Promise<void> {
  const field = wrapper
    .findAll(".hk-select-wrapper")
    .find((candidate) => candidate.find(".hk-select-label").text() === label);
  expect(field, `select "${label}" mounted`).toBeTruthy();
  field!.find(".hk-select-trigger")!.trigger("click");
  await settle(2);
  // Scoped to THIS field: a panel keeps its rows rendered once opened, so
  // the tree can hold a sibling select's options too.
  const row = [...field!.element.querySelectorAll<HTMLElement>(".hk-select-option")].find(
    (el) => el.textContent?.trim() === option,
  );
  expect(row, `select option "${option}" mounted`).toBeTruthy();
  row!.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  await settle(2);
}

describe("merge request list milestones", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
    document.body.innerHTML = "";
  });

  function responder(shelf: {
    records: typeof MR7[];
    catalog: MilestoneRecord[];
    failBulk?: boolean;
    workspaces?: string[];
  }): Responder {
    return (call) => {
      switch (call.method) {
        case "prs.list":
          return shelf.records;
        case "milestones.list":
          return { milestones: shelf.catalog };
        case "prs.milestone.bulk": {
          if (shelf.failBulk) throw internalRefusal("prs.milestone.bulk");
          const numbers = (call.params as { numbers: number[] }).numbers;
          const entries = [...numbers]
            .sort((a, b) => a - b)
            .filter((number) => shelf.records.some((record) => record.number === number))
            .map((number) => ({
              number,
              milestone: (shelf.records.find((record) => record.number === number) as { milestone?: string | null }).milestone ?? null,
            }));
          return { entries };
        }
        case "workspaces.list":
          return (shelf.workspaces ?? ["main", "work"]).map((name) => ({ name }));
        default:
          return [];
      }
    };
  }

  it("sends ?milestone= to prs.list and paints the column from one bulk read with catalog titles", async () => {
    hub.respond = responder({ records: [MR7, MR8], catalog: [V1, V2, OLD] });
    const { wrapper } = await mountList("/merge-requests?milestone=v2");
    try {
      expect(hub.calls("prs.list").map((call) => call.params)).toEqual([{ milestone: "v2" }]);
      // One bulk read for the DISPLAYED row's number, and one catalog read
      // for the titles -- never a per-row milestones.list.
      expect(hub.calls("prs.milestone.bulk").map((call) => call.params)).toEqual([{ numbers: [8] }]);
      expect(hub.count("milestones.list")).toBe(1);
      expect(hub.count("prs.get")).toBe(0);
      // The row that names v2 shows its TITLE; the raw name rides the title.
      expect(cellTexts(wrapper)).toEqual(["Version 2"]);
      expect(wrapper.find(".noa-mr-milestone").attributes("title")).toBe("v2");
      // The header filter shows the chosen milestone's title.
      expect(wrapper.find(".test-actions .hk-popup-select-value").text()).toBe("Version 2");
    } finally {
      wrapper.unmount();
    }
  });

  it("sends no milestone member without a filter and paints every title in list order", async () => {
    hub.respond = responder({ records: [MR3, MR7, MR8], catalog: [V1, V2, OLD] });
    const { wrapper } = await mountList();
    try {
      expect(hub.calls("prs.list").map((call) => call.params)).toEqual([{}]);
      expect(hub.calls("prs.milestone.bulk").map((call) => call.params)).toEqual([{ numbers: [3, 7, 8] }]);
      // Rows render newest first (8, 7, 3); the row without a milestone has
      // no cell content at all, like the Labels column.
      expect(cellTexts(wrapper)).toEqual(["Version 2", "Old release"]);
      expect(wrapper.find(".test-actions .hk-popup-select-value").text()).toBe("All milestones");
    } finally {
      wrapper.unmount();
    }
  });

  it("drives ?milestone= from the header filter and reloads with the new param", async () => {
    hub.respond = responder({ records: [MR7, MR8], catalog: [V1, V2, OLD] });
    const { wrapper, router } = await mountList();
    try {
      // The filter lists every milestone, open AND closed, after the "all" row.
      wrapper.find(".test-actions .hk-popup-select-trigger")!.trigger("click");
      await settle(2);
      expect(popupOptions(wrapper).map((el) => el.textContent?.trim())).toEqual([
        "All milestones",
        "Version 1",
        "Version 2",
        "Old release",
      ]);
      await pickPopup(wrapper, ".test-actions", "Version 1");
      expect(hub.calls("prs.list").map((call) => call.params)).toEqual([{}, { milestone: "v1" }]);
      expect(router.currentRoute.value.query["milestone"]).toBe("v1");
      // Back to all: the query member goes away and the param with it.
      await pickPopup(wrapper, ".test-actions", "All milestones");
      expect(hub.calls("prs.list").map((call) => call.params)).toEqual([{}, { milestone: "v1" }, {}]);
      expect(router.currentRoute.value.query["milestone"]).toBeUndefined();
    } finally {
      wrapper.unmount();
    }
  });

  it("follows a ?milestone= link that arrives through the router", async () => {
    hub.respond = responder({ records: [MR7], catalog: [V1] });
    const { wrapper, router } = await mountList();
    try {
      await router.push("/merge-requests?milestone=v1");
      await settle(6);
      expect(hub.calls("prs.list").map((call) => call.params)).toEqual([{}, { milestone: "v1" }]);
      expect(wrapper.find(".test-actions .hk-popup-select-value").text()).toBe("Version 1");
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps the list rendered with quiet empty cells when the bulk read fails", async () => {
    hub.respond = responder({ records: [MR8], catalog: [V2], failBulk: true });
    const { wrapper } = await mountList();
    try {
      expect(hub.count("prs.milestone.bulk")).toBe(1);
      expect(wrapper.text()).toContain("Fix typo");
      expect(cellTexts(wrapper)).toEqual([]);
      expect(wrapper.find(".hk-alert").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("passes the picked milestone on prs.create", async () => {
    hub.respond = responder({ records: [], catalog: [V1, V2, OLD] });
    const { wrapper, router } = await mountList();
    try {
      const open = () => wrapper.findAll(".test-actions button").find((b) => b.text() === "New merge request")!;
      await open().trigger("click");
      await settle(4);
      // The dialog offers the OPEN milestones only, after "No milestone" --
      // the closed one in the catalog is not on the list.
      wrapper
        .findAll(".hk-select-wrapper")
        .find((c) => c.find(".hk-select-label").text() === "Milestone (optional)")!
        .find(".hk-select-trigger")
        .trigger("click");
      await settle(2);
      expect(
        [
          ...wrapper
            .findAll(".hk-select-wrapper")
            .find((c) => c.find(".hk-select-label").text() === "Milestone (optional)")!
            .element.querySelectorAll<HTMLElement>(".hk-select-option"),
        ].map((el) => el.textContent?.trim()),
      ).toEqual(["No milestone", "Version 1", "Version 2"]);
      await pickSelect(wrapper, "Milestone (optional)", "Version 1");
      const inputs = wrapper.findAll(".noa-merge-form input");
      await inputs[0]!.setValue("Ship it");
      await pickSelect(wrapper, "Source workspace", "work");
      await pickSelect(wrapper, "Target workspace", "main");
      await settle(2);
      await wrapper
        .findAll(".hk-modal-footer button")
        .find((b) => b.text() === "Create merge request")!
        .trigger("click");
      await settle(4);
      expect(hub.calls("prs.create").map((call) => call.params)).toEqual([
        {
          title: "Ship it",
          body: "",
          base: "main",
          head: "work",
          author: "noa",
          milestone: "v1",
        },
      ]);
      expect(hub.count("prs.create")).toBe(1);
      void router;
    } finally {
      wrapper.unmount();
    }
  });

  it("sends no milestone member when none is picked", async () => {
    hub.respond = responder({ records: [], catalog: [V1] });
    const { wrapper } = await mountList();
    try {
      await wrapper
        .findAll(".test-actions button")
        .find((b) => b.text() === "New merge request")!
        .trigger("click");
      await settle(4);
      // The dialog's pick defaults to "No milestone".
      expect(
        wrapper
          .findAll(".hk-select-wrapper")
          .find((c) => c.find(".hk-select-label").text() === "Milestone (optional)")!
          .find(".hk-select-value")
          .text(),
      ).toBe("No milestone");
      await wrapper.find(".noa-merge-form input").setValue("Ship it");
      await pickSelect(wrapper, "Source workspace", "work");
      await pickSelect(wrapper, "Target workspace", "main");
      await settle(2);
      await wrapper
        .findAll(".hk-modal-footer button")
        .find((b) => b.text() === "Create merge request")!
        .trigger("click");
      await settle(4);
      expect(hub.calls("prs.create").map((call) => call.params)).toEqual([
        { title: "Ship it", body: "", base: "main", head: "work", author: "noa" },
      ]);
    } finally {
      wrapper.unmount();
    }
  });

  it("lists the closed milestones in the header filter for a reader too", async () => {
    hub.respond = responder({ records: [MR7], catalog: [OLD] });
    const { wrapper } = await mountList("/merge-requests", "reader");
    try {
      // The filter lists closed ones as well: it narrows the list, it does
      // not create anything, and a reader may use it.
      wrapper.find(".test-actions .hk-popup-select-trigger")!.trigger("click");
      await settle(2);
      expect(popupOptions(wrapper).map((el) => el.textContent?.trim())).toEqual(["All milestones", "Old release"]);
    } finally {
      wrapper.unmount();
    }
  });
});
