import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it } from "vitest";
import { defineComponent, h, nextTick } from "vue";

import { setRpcClientFactory } from "@/api/gateway";
import type { LabelRecord } from "@/bindings";
import { installNoaI18n } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import { FakeRpcHub, internalRefusal, type Responder } from "@/test/rpcFake";
import LabelsView from "./LabelsView";

// The label catalog page (/labels, slice 4b) over the recording RPC fake:
// `labels.list` fills the table with swatch + badge + description; an
// operator's Delete opens a confirm modal naming the label and, on confirm,
// calls `labels.delete` and reloads the catalog; a reader sees no Delete (nor
// the create form); the shared create form calls `labels.create` and reloads
// the catalog; an empty catalog shows the empty copy and still offers the
// create form; a failed read surfaces through PageState.

const BUG: LabelRecord = { name: "bug", color: "#dc2626", description: "Something is broken" };
const DOCS: LabelRecord = { name: "docs", color: "#059669" };

async function settle(times = 4): Promise<void> {
  for (let index = 0; index < times; index += 1) {
    await flushPromises();
    await nextTick();
  }
}

async function mountPage(pinia = createPinia()) {
  const Host = defineComponent({
    setup() {
      return () => h(LabelsView);
    },
  });
  // HkModal teleports to the overlay root on <body>; stubbing Teleport keeps
  // the modal content in the tree so the suite can query and click it.
  const wrapper = mount(Host, {
    global: { plugins: [pinia], stubs: { teleport: true } },
  });
  await settle(4);
  return { wrapper };
}

interface Shelf {
  catalog: LabelRecord[];
}

function responder(shelf: Shelf): Responder {
  return (call) => {
    switch (call.method) {
      case "labels.list":
        return { labels: shelf.catalog };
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
      case "labels.delete": {
        const name = (call.params as { name: string }).name;
        shelf.catalog = shelf.catalog.filter((label) => label.name !== name);
        return { deleted: true };
      }
      default:
        return [];
    }
  };
}

function badges(wrapper: ReturnType<typeof mount>): string[] {
  return wrapper.findAll(".noa-page .hk-badge").map((badge) => badge.text());
}

function buttons(wrapper: ReturnType<typeof mount>, label: string) {
  return wrapper.findAll("button").filter((candidate) => candidate.text() === label);
}

describe("label catalog page", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
  });

  async function mountAs(role: "operator" | "reader") {
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = { name: role === "reader" ? "viewer" : "ada", role };
    return mountPage(pinia);
  }

  it("lists the catalog and deletes a label through the confirm modal", async () => {
    const shelf: Shelf = { catalog: [BUG, DOCS] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountAs("operator");
    try {
      expect(hub.count("labels.list")).toBe(1);
      expect(wrapper.text()).toContain("Labels");
      expect(wrapper.text()).toContain("Something is broken");
      expect(wrapper.text()).toContain("#dc2626");
      expect(badges(wrapper)).toEqual(["bug", "docs"]);
      const swatches = wrapper.findAll(".noa-label-row-swatch");
      expect(swatches).toHaveLength(2);
      expect(swatches[0]!.attributes("style") ?? "").toContain("#dc2626");
      expect(buttons(wrapper, "Delete")).toHaveLength(2);

      await wrapper.findAll(".hk-table-row button")[0]!.trigger("click");
      await settle(2);
      const modal = wrapper.find(".hk-modal-content");
      expect(modal.exists()).toBe(true);
      expect(modal.text()).toContain("Delete label");
      // Opening the confirm must NOT have deleted anything yet: the cascade
      // fires only on the explicit confirm below.
      expect(hub.count("labels.delete")).toBe(0);
      expect(modal.text()).toContain("bug");
      const confirm = wrapper
        .findAll(".hk-modal-footer button")
        .find((candidate) => candidate.text() === "Delete");
      expect(confirm).toBeDefined();
      await confirm!.trigger("click");
      await settle(4);
      expect(hub.calls("labels.delete").map((call) => call.params)).toEqual([
        { name: "bug" },
      ]);
      // The delete reloaded the catalog and the table now holds only docs.
      expect(hub.count("labels.list")).toBe(2);
      expect(badges(wrapper)).toEqual(["docs"]);
      expect(wrapper.text()).not.toContain("Something is broken");
    } finally {
      wrapper.unmount();
    }
  });

  it("hides the delete and create affordances for a reader", async () => {
    const shelf: Shelf = { catalog: [BUG, DOCS] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountAs("reader");
    try {
      expect(badges(wrapper)).toEqual(["bug", "docs"]);
      expect(buttons(wrapper, "Delete")).toHaveLength(0);
      expect(wrapper.find(".noa-label-create").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("creates a label through the shared form and reloads the catalog", async () => {
    const shelf: Shelf = { catalog: [BUG] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountAs("operator");
    try {
      const inputs = wrapper.findAll(".noa-label-create input");
      expect(inputs).toHaveLength(2);
      await inputs[0]!.setValue("ui");
      await inputs[1]!.setValue("frontend");
      await wrapper.find('.noa-label-swatch[data-color="#d97706"]').trigger("click");
      await settle();
      const submit = buttons(wrapper, "Create label")[0];
      expect(submit).toBeDefined();
      await submit!.trigger("click");
      await settle(4);
      expect(hub.calls("labels.create").map((call) => call.params)).toEqual([
        { name: "ui", color: "#d97706", description: "frontend" },
      ]);
      expect(hub.count("labels.list")).toBe(2);
      expect(badges(wrapper)).toEqual(["bug", "ui"]);
      expect(wrapper.text()).toContain("frontend");
    } finally {
      wrapper.unmount();
    }
  });

  it("shows the empty-catalog copy and keeps the create form available", async () => {
    hub.respond = responder({ catalog: [] });
    const { wrapper } = await mountAs("operator");
    try {
      expect(wrapper.text()).toContain("No labels yet");
      expect(wrapper.text()).toContain("Create a label below to organize merge requests.");
      expect(wrapper.find(".noa-label-create").exists()).toBe(true);
      expect(wrapper.find(".hk-table-row").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("surfaces a failed catalog read through PageState", async () => {
    hub.respond = (call) => {
      if (call.method === "labels.list") throw internalRefusal("labels.list");
      return [];
    };
    const { wrapper } = await mountAs("operator");
    try {
      expect(wrapper.text()).toContain("Server error");
      expect(wrapper.text()).toContain("The server reported an error while handling this request.");
    } finally {
      wrapper.unmount();
    }
  });
});
