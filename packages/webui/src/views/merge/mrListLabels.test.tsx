import { flushPromises, mount } from "@vue/test-utils";
import { createPinia } from "pinia";
import { beforeEach, describe, expect, it } from "vitest";
import { defineComponent, h, nextTick } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { provideActionBar } from "@celestia-island/hikari";

import { setRpcClientFactory } from "@/api/gateway";
import type { LabelRecord } from "@/bindings";
import { installNoaI18n } from "@/i18n";
import { FakeRpcHub, internalRefusal, type Responder } from "@/test/rpcFake";
import MergeRequestsView from "./MergeRequestsView";

// The merge-request list's Labels column (slice 4b): ONE `prs.labels.bulk`
// read per list answer with exactly the listed numbers (never an N+1
// `prs.labels.list` per row), an empty list asks for nothing, a failed bulk
// read leaves the list rendered with quiet empty cells, and a list reload
// (state filter change) re-reads the labels for the new numbers.

const UI: LabelRecord = { name: "ui", color: "#7c3aed" };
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
const MR8 = { ...MR7, number: 8, title: "Fix typo", state: "merged" };
const MR3 = { ...MR7, number: 3, title: "Older fix", state: "open" };

const BUG: LabelRecord = { name: "bug", color: "#dc2626", description: "Something is broken" };
const DOCS: LabelRecord = { name: "docs", color: "#059669" };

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

async function mountList(path = "/merge-requests") {
  const pageRouter = makeRouter();
  await pageRouter.push(path);
  await pageRouter.isReady();
  const Host = defineComponent({
    setup() {
      provideActionBar();
      return () => (
        <div>
          <div class="test-actions" />
          <div class="test-footer" />
          {h(MergeRequestsView)}
        </div>
      );
    },
  });
  const wrapper = mount(Host, {
    global: { plugins: [createPinia(), pageRouter] },
  });
  await settle(4);
  return { wrapper, router: pageRouter };
}

function badgeTexts(wrapper: ReturnType<typeof mount>): string[] {
  return wrapper.findAll(".noa-mr-labels .hk-badge").map((badge) => badge.text());
}

describe("merge request list labels", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
  });

  function responder(shelf: {
    records: typeof MR7[];
    labels: Record<number, LabelRecord[]>;
    failBulk?: boolean;
  }): Responder {
    return (call) => {
      switch (call.method) {
        case "prs.list":
          return shelf.records;
        case "prs.labels.bulk": {
          if (shelf.failBulk) throw internalRefusal("prs.labels.bulk");
          const numbers = (call.params as { numbers: number[] }).numbers;
          const entries = [...numbers]
            .sort((a, b) => a - b)
            .filter((number) => number in shelf.labels)
            .map((number) => ({ number, labels: shelf.labels[number] }));
          return { entries };
        }
        case "workspaces.list":
          return [];
        default:
          return [];
      }
    };
  }

  it("paints the listed requests' badges from one bulk read with exactly their numbers", async () => {
    // The list arrives OUT of order and carries a row the page filters out
    // (`?state=open` drops the merged one): the bulk read must carry the
    // DISPLAYED numbers, sorted ascending -- [7, 8], not the raw list.
    hub.respond = responder({
      records: [MR8, MR7, MR3],
      labels: { 3: [UI], 7: [BUG, DOCS], 8: [] },
    });
    const { wrapper } = await mountList("/merge-requests?state=open");
    try {
      expect(wrapper.text()).toContain("Add feature");
      // One bulk call for the two DISPLAYED rows, ascending -- not the raw
      // list order and not the filtered-out merged row.
      expect(hub.calls("prs.labels.bulk").map((call) => call.params)).toEqual([
        { numbers: [3, 7] },
      ]);
      expect(hub.count("prs.labels.list")).toBe(0);
      // Rows render in list order (MR7 first, then MR3): each row's badges
      // follow its own entry.
      expect(badgeTexts(wrapper)).toEqual(["bug", "docs", "ui"]);
      const badge = wrapper.find(".noa-mr-labels .hk-badge");
      expect(badge.attributes("data-size")).toBe("sm");
      const style = badge.attributes("style") ?? "";
      expect(style).toContain("#dc2626");
      expect(style).toContain("#ffffff");
      // Only the displayed (open) row owns a Labels cell; the merged one was
      // filtered out of the list and never read.
      expect(wrapper.findAll(".noa-mr-labels")).toHaveLength(2);
      expect(wrapper.text()).not.toContain("Fix typo");
    } finally {
      wrapper.unmount();
    }
  });

  it("asks for no labels when the list is empty", async () => {
    hub.respond = responder({ records: [], labels: {} });
    const { wrapper } = await mountList();
    try {
      expect(wrapper.text()).toContain("No merge requests");
      expect(hub.count("prs.labels.bulk")).toBe(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps the list rendered without badges when the bulk read fails", async () => {
    hub.respond = responder({
      records: [MR7],
      labels: { 7: [BUG] },
      failBulk: true,
    });
    const { wrapper } = await mountList();
    try {
      expect(hub.count("prs.labels.bulk")).toBe(1);
      expect(wrapper.text()).toContain("Add feature");
      expect(badgeTexts(wrapper)).toEqual([]);
      expect(wrapper.find(".noa-mr-labels").exists()).toBe(true);
      expect(wrapper.find(".hk-alert").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("refetches the labels for the numbers a reload returns", async () => {
    const shelf: { records: typeof MR7[]; labels: Record<number, LabelRecord[]> } = {
      records: [MR7],
      labels: { 7: [BUG], 8: [DOCS] },
    };
    hub.respond = responder(shelf);
    const { wrapper, router } = await mountList();
    try {
      expect(hub.calls("prs.labels.bulk").map((call) => call.params)).toEqual([
        { numbers: [7] },
      ]);
      expect(badgeTexts(wrapper)).toEqual(["bug"]);
      shelf.records = [MR8];
      await router.push("/merge-requests?state=merged");
      await settle(6);
      expect(hub.calls("prs.labels.bulk").map((call) => call.params)).toEqual([
        { numbers: [7] },
        { numbers: [8] },
      ]);
      expect(badgeTexts(wrapper)).toEqual(["docs"]);
    } finally {
      wrapper.unmount();
    }
  });
});
