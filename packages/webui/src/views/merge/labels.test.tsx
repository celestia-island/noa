import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it } from "vitest";
import { defineComponent, h, nextTick } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { provideActionBar } from "@celestia-island/hikari";

import { setRpcClientFactory } from "@/api/gateway";
import { installNoaI18n } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import MergeRequestDetailView from "./MergeRequestDetailView";
import type { LabelRecord } from "@/bindings";
import { FakeRpcHub, statusRefusal, type RecordedCall, type Responder } from "@/test/rpcFake";

// Slice 4a labels on the real merge request Overview over the recording RPC
// fake: the request's labels render as coloured badges (badge background =
// the catalog hex, contrast-derived text), the Edit button opens an HkModal
// whose checkbox list is the catalog (`labels.list` read on OPEN, not on page
// load), checking boxes and saving calls `prs.labels.set` with the sorted
// names and paints the badges from the RESULT; the inline create form calls
// `labels.create`, re-lists the catalog and selects the new label; a failed
// save surfaces inside the modal and leaves the page labels unchanged; an
// empty catalog shows the hint line.

const MR = {
  number: 7,
  repo: "demo",
  title: "Add feature",
  body: "Ship the feature",
  state: "open",
  base: "main",
  head: "work",
  base_snapshot: "noa_base",
  author: "ada",
  created_at: 1_700_000_000,
};

const SUMMARY = { approvals: 1, changes_requested: 0, stale: 0, required: 1, can_merge: true, blocking: [] };

const BUG: LabelRecord = { name: "bug", color: "#dc2626", description: "Something is broken" };
const DOCS: LabelRecord = { name: "docs", color: "#059669" };
const UI: LabelRecord = { name: "ui", color: "#7c3aed" };

function makeRouter(): Router {
  return createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: "/merge-requests/:number", component: { render: () => null } },
      { path: "/merge-requests", component: { render: () => null } },
    ],
  });
}

async function settle(times = 3): Promise<void> {
  for (let index = 0; index < times; index += 1) {
    await flushPromises();
    await nextTick();
  }
}

async function mountPage(pinia = createPinia()) {
  const pageRouter = makeRouter();
  await pageRouter.push("/merge-requests/7");
  await pageRouter.isReady();
  const Host = defineComponent({
    setup() {
      provideActionBar();
      return () => (
        <div>
          <div class="test-actions" />
          <div class="test-footer" />
          {h(MergeRequestDetailView)}
        </div>
      );
    },
  });
  // The modal teleports to the overlay root on <body>; stubbing Teleport
  // renders its content in place so the suite can query the real modal DOM.
  const wrapper = mount(Host, {
    global: { plugins: [pinia, pageRouter], stubs: { teleport: true } },
  });
  await settle(4);
  return { wrapper };
}

/** The server-side state the responder answers from; each test resets it. */
interface Shelf {
  catalog: LabelRecord[];
  attached: LabelRecord[];
}

function responder(shelf: Shelf, extra?: (call: RecordedCall) => unknown): Responder {
  return (call) => {
    switch (call.method) {
      case "prs.get":
        return MR;
      case "prs.review.summary":
        return SUMMARY;
      case "snapshots.list":
        return [];
      case "prs.comments.list":
        return { comments: [] };
      case "prs.reviews.list":
        return { reviews: [] };
      case "labels.list":
        return { labels: shelf.catalog };
      case "prs.labels.list":
        return { labels: shelf.attached };
      case "prs.labels.set": {
        const names = (call.params as { labels: string[] }).labels;
        shelf.attached = shelf.catalog.filter((label) => names.includes(label.name));
        return { labels: shelf.attached };
      }
      case "labels.create": {
        const params = call.params as { name: string; color: string; description?: string };
        const created: LabelRecord = {
          name: params.name.toLowerCase(),
          color: params.color,
          ...(params.description ? { description: params.description } : {}),
        };
        shelf.catalog = [...shelf.catalog, created];
        return created;
      }
      default:
        return extra ? extra(call) : [];
    }
  };
}

function badges(wrapper: ReturnType<typeof mount>): string[] {
  return wrapper.findAll(".noa-labels-badges .hk-badge").map((badge) => badge.text());
}

function button(wrapper: ReturnType<typeof mount>, label: string) {
  return wrapper.findAll("button").find((candidate) => candidate.text() === label);
}

async function openEditor(wrapper: ReturnType<typeof mount>): Promise<void> {
  await button(wrapper, "Edit")!.trigger("click");
  await settle(4);
}

describe("merge request labels", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
  });

  async function mountAsOperator() {
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = { name: "ada", role: "operator" };
    return mountPage(pinia);
  }

  it("renders the labels as coloured badges and reads the catalog only on demand", async () => {
    const shelf: Shelf = { catalog: [BUG, DOCS], attached: [BUG] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountAsOperator();
    try {
      expect(wrapper.text()).toContain("Labels");
      expect(badges(wrapper)).toEqual(["bug"]);
      // The catalog is NOT fetched while the Overview just sits there.
      expect(hub.count("labels.list")).toBe(0);
      expect(hub.count("prs.labels.list")).toBe(1);
      const badge = wrapper.find(".noa-labels-badges .hk-badge");
      const style = badge.attributes("style") ?? "";
      expect(style).toContain("--hk-badge-bg");
      expect(style).toContain("#dc2626");
      // Dark fill, light text: the contrast is derived from the hex.
      expect(style).toContain("#ffffff");
    } finally {
      wrapper.unmount();
    }
  });

  it("opens the catalog in the modal, saves the checked set, and repaints from the result", async () => {
    const shelf: Shelf = { catalog: [BUG, DOCS, UI], attached: [] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountAsOperator();
    try {
      expect(badges(wrapper)).toEqual([]);
      await openEditor(wrapper);
      expect(hub.count("labels.list")).toBe(1);
      const options = wrapper.findAll(".noa-label-option");
      expect(options.map((option) => option.attributes("data-label"))).toEqual(["bug", "docs", "ui"]);
      expect(wrapper.text()).toContain("Something is broken");
      const boxes = wrapper.findAll(".noa-label-option input[type=checkbox]");
      expect(boxes).toHaveLength(3);
      await boxes[0]!.setValue(true);
      await boxes[1]!.setValue(true);
      await settle();
      await button(wrapper, "Save labels")!.trigger("click");
      await settle(4);
      expect(hub.calls("prs.labels.set").map((call) => call.params)).toEqual([
        { number: 7, labels: ["bug", "docs"] },
      ]);
      // The badges adopted the saved set straight from the answer.
      expect(badges(wrapper)).toEqual(["bug", "docs"]);
      // The modal leaves through its own close transition (content is held
      // while it folds), so wait for the leave to finish before asserting.
      await new Promise((resolve) => setTimeout(resolve, 500));
      await settle(2);
      expect(wrapper.find(".noa-label-options").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("creates a label, re-lists the catalog, and selects it", async () => {
    const shelf: Shelf = { catalog: [BUG], attached: [BUG] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountAsOperator();
    try {
      await openEditor(wrapper);
      expect(wrapper.findAll(".noa-label-option")).toHaveLength(1);
      const inputs = wrapper.findAll(".noa-label-create input");
      expect(inputs).toHaveLength(2);
      await inputs[0]!.setValue("ui");
      await inputs[1]!.setValue("frontend");
      await settle();
      await button(wrapper, "Create label")!.trigger("click");
      await settle(4);
      expect(hub.calls("labels.create").map((call) => call.params)).toEqual([
        { name: "ui", color: "#2563eb", description: "frontend" },
      ]);
      // Create re-listed the catalog: on open plus after the create.
      expect(hub.count("labels.list")).toBe(2);
      const options = wrapper.findAll(".noa-label-option");
      expect(options.map((option) => option.attributes("data-label"))).toEqual(["bug", "ui"]);
      const fresh = wrapper.find('.noa-label-option[data-label="ui"] input[type=checkbox]');
      expect((fresh.element as HTMLInputElement).checked).toBe(true);
      // Saving now sends both the kept and the freshly selected label.
      await button(wrapper, "Save labels")!.trigger("click");
      await settle(4);
      expect(hub.calls("prs.labels.set").map((call) => call.params)).toEqual([
        { number: 7, labels: ["bug", "ui"] },
      ]);
    } finally {
      wrapper.unmount();
    }
  });

  it("shows a failed save inside the modal and leaves the page labels unchanged", async () => {
    const shelf: Shelf = { catalog: [BUG, DOCS], attached: [BUG] };
    const base = responder(shelf);
    hub.respond = (call) => {
      if (call.method === "prs.labels.set") {
        throw statusRefusal(400, "unknown label(s): 'docs'")("prs.labels.set");
      }
      return base(call);
    };
    const { wrapper } = await mountAsOperator();
    try {
      await openEditor(wrapper);
      const boxes = wrapper.findAll(".noa-label-option input[type=checkbox]");
      await boxes[1]!.setValue(true);
      await settle();
      await button(wrapper, "Save labels")!.trigger("click");
      await settle(4);
      expect(hub.calls("prs.labels.set").map((call) => call.params)).toEqual([
        { number: 7, labels: ["bug", "docs"] },
      ]);
      const alert = wrapper.find(".hk-modal-content .hk-alert");
      expect(alert.exists()).toBe(true);
      expect(alert.text()).toContain("unknown label(s): 'docs'");
      // The modal stayed open and the Overview still shows the old set.
      expect(wrapper.find(".noa-label-options").exists()).toBe(true);
      expect(badges(wrapper)).toEqual(["bug"]);
    } finally {
      wrapper.unmount();
    }
  });

  it("shows a hint line when the catalog is empty and paints no badges without labels", async () => {
    const shelf: Shelf = { catalog: [], attached: [] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountAsOperator();
    try {
      expect(badges(wrapper)).toEqual([]);
      await openEditor(wrapper);
      expect(wrapper.find(".noa-label-options").exists()).toBe(false);
      expect(wrapper.text()).toContain("No labels exist yet. Create one below.");
    } finally {
      wrapper.unmount();
    }
  });
});
