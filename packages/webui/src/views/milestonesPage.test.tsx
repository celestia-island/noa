import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it } from "vitest";
import { defineComponent, h, nextTick } from "vue";

import { setRpcClientFactory } from "@/api/gateway";
import type { MilestoneRecord } from "@/bindings";
import { dueDateToUs } from "@/components/milestones";
import { installNoaI18n } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import { FakeRpcHub, internalRefusal, statusRefusal, type Responder } from "@/test/rpcFake";
import MilestonesView from "./MilestonesView";

// The milestone catalog page (/milestones, slice 4c) over the recording RPC
// fake: `milestones.list` fills the table (title over description, name, due
// day, state pill); Close / Reopen call `milestones.update` with only the
// state; the Edit modal sends the edited fields and an EMPTIED description or
// due date as an explicit null (which the server reads as "clear"); Delete
// opens a confirm modal naming the milestone and, only on confirm, calls
// `milestones.delete` -- then says how many requests the server cleared;
// the create form calls `milestones.create`; a reader sees no controls; an
// empty catalog shows the empty copy and still offers the form; a failed read
// surfaces through PageState.

const V1: MilestoneRecord = {
  name: "v1",
  title: "Version 1",
  description: "first cut",
  due_us: dueDateToUs("2027-03-31"),
  state: "open",
};
const OLD: MilestoneRecord = { name: "old", title: "Old release", state: "closed" };

async function settle(times = 4): Promise<void> {
  for (let index = 0; index < times; index += 1) {
    await flushPromises();
    await nextTick();
  }
}

async function mountPage(pinia = createPinia()) {
  const Host = defineComponent({
    setup() {
      return () => h(MilestonesView);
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
  catalog: MilestoneRecord[];
  cleared?: number;
}

function responder(shelf: Shelf): Responder {
  return (call) => {
    switch (call.method) {
      case "milestones.list":
        return { milestones: shelf.catalog };
      case "milestones.create": {
        const params = call.params as { name: string; title: string; description?: string; due_us?: number };
        const created: MilestoneRecord = {
          name: params.name.toLowerCase(),
          title: params.title,
          state: "open",
          ...(params.description ? { description: params.description } : {}),
          ...(params.due_us !== undefined ? { due_us: params.due_us } : {}),
        };
        shelf.catalog = [...shelf.catalog, created];
        return created;
      }
      case "milestones.update": {
        const params = call.params as {
          name: string;
          title?: string;
          description?: string | null;
          due_us?: number | null;
          state?: "open" | "closed";
        };
        const index = shelf.catalog.findIndex((milestone) => milestone.name === params.name);
        if (index < 0) throw statusRefusal(404, "milestone not found")("milestones.update");
        const before = shelf.catalog[index]!;
        const next: MilestoneRecord = {
          ...before,
          ...(params.title !== undefined && params.title !== null ? { title: params.title } : {}),
          ...(params.description !== undefined
            ? params.description === null
              ? { description: undefined }
              : { description: params.description }
            : {}),
          ...(params.due_us !== undefined
            ? params.due_us === null
              ? { due_us: undefined }
              : { due_us: params.due_us }
            : {}),
          ...(params.state ? { state: params.state } : {}),
        };
        // Drop the cleared optional members, as the server's skip does.
        if (params.description === null) delete next.description;
        if (params.due_us === null) delete next.due_us;
        shelf.catalog = shelf.catalog.map((milestone, at) => (at === index ? next : milestone));
        return next;
      }
      case "milestones.delete": {
        const name = (call.params as { name: string }).name;
        shelf.catalog = shelf.catalog.filter((milestone) => milestone.name !== name);
        return { deleted: true, cleared_requests: shelf.cleared ?? 0 };
      }
      default:
        return [];
    }
  };
}

function buttons(wrapper: ReturnType<typeof mount>, label: string) {
  return wrapper.findAll("button").filter((candidate) => candidate.text() === label);
}

function rowButtons(wrapper: ReturnType<typeof mount>, name: string, label: string) {
  const row = wrapper.findAll(".hk-table-row").find((candidate) => candidate.text().includes(name));
  return row ? row.findAll("button").filter((candidate) => candidate.text() === label) : [];
}

function modalButton(wrapper: ReturnType<typeof mount>, label: string) {
  return wrapper
    .findAll(".hk-modal-footer button")
    .find((candidate) => candidate.text() === label);
}

describe("milestone catalog page", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
  });

  async function mountAs(role: "operator" | "reader", shelf: Shelf) {
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = { name: role === "reader" ? "viewer" : "ada", role };
    hub.respond = responder(shelf);
    return mountPage(pinia);
  }

  it("lists the catalog with due day, state pills and the row controls", async () => {
    const { wrapper } = await mountAs("operator", { catalog: [V1, OLD] });
    try {
      expect(hub.count("milestones.list")).toBe(1);
      expect(wrapper.text()).toContain("Milestones");
      expect(wrapper.text()).toContain("Version 1");
      expect(wrapper.text()).toContain("first cut");
      expect(wrapper.text()).toContain("v1");
      expect(wrapper.text()).toContain("Old release");
      // The due cell is a date, not the none marker; the closed one has none.
      const dueCells = wrapper.findAll(".hk-table-row").map((row) => row.text());
      expect(dueCells[0]).not.toContain("None");
      expect(dueCells[1]).toContain("None");
      expect(wrapper.text()).toContain("Open");
      expect(wrapper.text()).toContain("Closed");
      // One Close for the open row, one Reopen for the closed one; Edit and
      // Delete on both.
      expect(buttons(wrapper, "Close")).toHaveLength(1);
      expect(buttons(wrapper, "Reopen")).toHaveLength(1);
      expect(buttons(wrapper, "Edit")).toHaveLength(2);
      expect(buttons(wrapper, "Delete")).toHaveLength(2);
      expect(wrapper.find(".noa-milestone-form").exists()).toBe(true);
    } finally {
      wrapper.unmount();
    }
  });

  it("closes and reopens a milestone through the row action", async () => {
    const shelf: Shelf = { catalog: [V1] };
    const { wrapper } = await mountAs("operator", shelf);
    try {
      await rowButtons(wrapper, "v1", "Close")[0]!.trigger("click");
      await settle(4);
      expect(hub.calls("milestones.update").map((call) => call.params)).toEqual([
        { name: "v1", state: "closed" },
      ]);
      // The catalog reloaded: the row now reads closed and offers Reopen.
      expect(hub.count("milestones.list")).toBe(2);
      expect(buttons(wrapper, "Reopen")).toHaveLength(1);
      expect(buttons(wrapper, "Close")).toHaveLength(0);
      await rowButtons(wrapper, "v1", "Reopen")[0]!.trigger("click");
      await settle(4);
      expect(hub.calls("milestones.update").map((call) => call.params)).toEqual([
        { name: "v1", state: "closed" },
        { name: "v1", state: "open" },
      ]);
      expect(shelf.catalog[0]!.state).toBe("open");
    } finally {
      wrapper.unmount();
    }
  });

  it("edits the title and sends an emptied description and due date as null", async () => {
    const shelf: Shelf = { catalog: [V1] };
    const { wrapper } = await mountAs("operator", shelf);
    try {
      await rowButtons(wrapper, "v1", "Edit")[0]!.trigger("click");
      await settle(2);
      const modal = wrapper.find(".hk-modal-content");
      expect(modal.exists()).toBe(true);
      expect(modal.text()).toContain("Edit milestone");
      expect(modal.text()).toContain("v1");
      // The form is seeded from the record.
      const inputs = modal.findAll("input, textarea");
      expect((inputs[0]!.element as HTMLInputElement).value).toBe("Version 1");
      expect((inputs[1]!.element as HTMLInputElement).value).toBe("first cut");
      await inputs[0]!.setValue("Version one");
      await inputs[1]!.setValue("");
      // Clear the date through the picker's own clear button.
      await modal.find(".hk-dp-clear")!.trigger("click");
      await settle();
      await modalButton(wrapper, "Save")!.trigger("click");
      await settle(4);
      // Only the edited fields ride the request; the emptied ones are an
      // explicit null, which the server reads as "clear".
      expect(hub.calls("milestones.update").map((call) => call.params)).toEqual([
        { name: "v1", title: "Version one", description: null, due_us: null },
      ]);
      expect(hub.count("milestones.list")).toBe(2);
      expect(wrapper.text()).toContain("Version one");
      expect(wrapper.text()).not.toContain("first cut");
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps the edit modal open with the refusal when the server rejects a field", async () => {
    const shelf: Shelf = { catalog: [V1] };
    const base = responder(shelf);
    hub.respond = (call) => {
      if (call.method === "milestones.update") {
        throw statusRefusal(400, "milestone title must not be empty")("milestones.update");
      }
      return base(call);
    };
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = { name: "ada", role: "operator" };
    const { wrapper } = await mountPage(pinia);
    try {
      await rowButtons(wrapper, "v1", "Edit")[0]!.trigger("click");
      await settle(2);
      await modalButton(wrapper, "Save")!.trigger("click");
      await settle(4);
      expect(wrapper.find(".hk-modal-content .hk-alert").text()).toContain("milestone title must not be empty");
      expect(wrapper.find(".hk-modal-content").exists()).toBe(true);
    } finally {
      wrapper.unmount();
    }
  });

  it("deletes only on confirm, names the milestone, and reports how many requests were cleared", async () => {
    const shelf: Shelf = { catalog: [V1, OLD], cleared: 2 };
    const { wrapper } = await mountAs("operator", shelf);
    try {
      await rowButtons(wrapper, "v1", "Delete")[0]!.trigger("click");
      await settle(2);
      const modal = wrapper.find(".hk-modal-content");
      expect(modal.exists()).toBe(true);
      expect(modal.text()).toContain("Delete milestone");
      // Opening the confirm must NOT have deleted anything yet: the cascade
      // fires only on the explicit confirm below (the labels lesson).
      expect(hub.count("milestones.delete")).toBe(0);
      expect(modal.text()).toContain("Version 1");
      expect(modal.text()).toContain("v1");
      expect(modal.text()).toContain("cleared from every merge request");
      await modalButton(wrapper, "Delete")!.trigger("click");
      await settle(4);
      expect(hub.calls("milestones.delete").map((call) => call.params)).toEqual([{ name: "v1" }]);
      // The delete reloaded the catalog and the page said what the server
      // cleared: the count from the answer.
      expect(hub.count("milestones.list")).toBe(2);
      // The row is gone from the TABLE (the notice and the folding modal
      // still name the milestone, which is the point of the copy).
      const rows = wrapper.findAll(".hk-table-row").map((row) => row.text());
      expect(rows).toHaveLength(1);
      expect(rows[0]).toContain("Old release");
      expect(rows[0]).not.toContain("v1");
      expect(wrapper.text()).toContain("cleared it from 2 merge requests");
    } finally {
      wrapper.unmount();
    }
  });

  it("hides the controls and the create form for a reader", async () => {
    const { wrapper } = await mountAs("reader", { catalog: [V1, OLD] });
    try {
      expect(wrapper.text()).toContain("Version 1");
      expect(buttons(wrapper, "Delete")).toHaveLength(0);
      expect(buttons(wrapper, "Edit")).toHaveLength(0);
      expect(buttons(wrapper, "Close")).toHaveLength(0);
      expect(buttons(wrapper, "Reopen")).toHaveLength(0);
      expect(wrapper.find(".noa-milestone-form").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("creates a milestone through the form, with the picked due day as due_us", async () => {
    const shelf: Shelf = { catalog: [V1] };
    const { wrapper } = await mountAs("operator", shelf);
    try {
      const inputs = wrapper.findAll(".noa-milestone-form input");
      expect(inputs).toHaveLength(3);
      await inputs[0]!.setValue("v2");
      await inputs[1]!.setValue("Version 2");
      await inputs[2]!.setValue("second cut");
      // Drive the date picker the way its calendar would: the ISO day.
      wrapper.findComponent({ name: "HkDatePicker" }).vm.$emit("update:modelValue", "2027-06-30");
      await settle();
      await buttons(wrapper, "Create milestone")[0]!.trigger("click");
      await settle(4);
      expect(hub.calls("milestones.create").map((call) => call.params)).toEqual([
        { name: "v2", title: "Version 2", description: "second cut", due_us: dueDateToUs("2027-06-30") },
      ]);
      expect(hub.count("milestones.list")).toBe(2);
      expect(wrapper.text()).toContain("Version 2");
      // The form cleared itself.
      expect((wrapper.findAll(".noa-milestone-form input")[0]!.element as HTMLInputElement).value).toBe("");
    } finally {
      wrapper.unmount();
    }
  });

  it("shows the empty-catalog copy and keeps the create form available", async () => {
    hub.respond = responder({ catalog: [] });
    const { wrapper } = await mountAs("operator", { catalog: [] });
    try {
      expect(wrapper.text()).toContain("No milestones yet");
      expect(wrapper.text()).toContain("Create a milestone below to give merge requests a target.");
      expect(wrapper.find(".noa-milestone-form").exists()).toBe(true);
      expect(wrapper.find(".hk-table-row").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("surfaces a failed catalog read through PageState", async () => {
    hub.respond = (call) => {
      if (call.method === "milestones.list") throw internalRefusal("milestones.list");
      return [];
    };
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = { name: "ada", role: "operator" };
    const { wrapper } = await mountPage(pinia);
    try {
      expect(wrapper.text()).toContain("Server error");
      expect(wrapper.text()).toContain("The server reported an error while handling this request.");
    } finally {
      wrapper.unmount();
    }
  });
});
