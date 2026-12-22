import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { defineComponent, h, nextTick } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { provideActionBar } from "@celestia-island/hikari";

import { setRpcClientFactory } from "@/api/gateway";
import { installNoaI18n } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import MergeRequestDetailView from "./MergeRequestDetailView";
import { dueDateToUs, dueLabel, dueUsToDate } from "@/components/milestones";
import type { MilestoneRecord } from "@/bindings";
import { FakeRpcHub, statusRefusal, type RecordedCall, type Responder } from "@/test/rpcFake";

// Slice 4c: the ONE milestone of a merge request on the real Overview over
// the recording RPC fake. The record's `milestone` field is the truth: the
// pill paints the catalog TITLE when the catalog is known (read only once
// there is a name to resolve) and the raw name when the catalog lost it;
// an unset milestone reads nothing and says so. Edit swaps the pill for a
// select over the OPEN milestones plus "None"; picking one calls
// `prs.milestone.set` and the page ADOPTS the record the call answers with
// (no second `prs.get`); a refused set surfaces inline and leaves the pill;
// a reader sees no Edit.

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

const MERGE_STATUS = {
  mergeable: true,
  checks: [
    { id: "state_open", ok: true, detail: "open" },
    { id: "workspaces", ok: true, detail: "base and head workspaces found" },
    { id: "snapshots", ok: true, detail: "head, base and merge-base snapshots found" },
    { id: "policy_readable", ok: true, detail: "policy readable" },
    { id: "verify_claim", ok: true, detail: "no gate" },
    { id: "approvals", ok: true, detail: "1 of 1 approvals, 0 change requests" },
    { id: "conflicts", ok: true, detail: "no conflicts" },
    { id: "policy_preserved", ok: true, detail: "no weakening" },
  ],
  conflicts: [],
  blocking: [],
};

const V1: MilestoneRecord = { name: "v1", title: "Version 1", description: "first cut", due_us: 1_800_000_000_000_000, state: "open" };
const V2: MilestoneRecord = { name: "v2", title: "Version 2", state: "open" };
const OLD: MilestoneRecord = { name: "old", title: "Old release", state: "closed" };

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
  const wrapper = mount(Host, {
    global: { plugins: [pinia, pageRouter], stubs: { teleport: true } },
  });
  await settle(4);
  return { wrapper };
}

/** The server-side state the responder answers from; each test resets it. */
interface Shelf {
  catalog: MilestoneRecord[];
  record: { milestone?: string | null };
}

function responder(shelf: Shelf): Responder {
  return (call) => {
    switch (call.method) {
      case "prs.get":
        return { ...MR, ...(shelf.record.milestone ? { milestone: shelf.record.milestone } : {}) };
      case "prs.review.summary":
        return SUMMARY;
      case "prs.mergeStatus":
        return MERGE_STATUS;
      case "snapshots.list":
        return [];
      case "prs.comments.list":
        return { comments: [] };
      case "prs.reviews.list":
        return { reviews: [] };
      case "milestones.list":
        return { milestones: shelf.catalog };
      case "prs.milestone.set": {
        const params = call.params as { number: number; milestone: string | null };
        shelf.record = { milestone: params.milestone };
        return { ...MR, number: params.number, ...(params.milestone ? { milestone: params.milestone } : {}) };
      }
      default:
        return [];
    }
  };
}

/** The popup select's options: teleported into the body's overlay root for
 *  real, rendered in place under the stubbed Teleport here -- look in both. */
function popupOptions(wrapper: ReturnType<typeof mount>): HTMLElement[] {
  return [
    ...(wrapper.element as HTMLElement).querySelectorAll<HTMLElement>(".hk-popup-select-item"),
    ...document.body.querySelectorAll<HTMLElement>(".hk-popup-select-item"),
  ];
}

/** Open the popup select and click the option whose label matches. */
async function pickPopup(wrapper: ReturnType<typeof mount>, label: string): Promise<void> {
  wrapper.find(".noa-milestone-editor .hk-popup-select-trigger")!.trigger("click");
  await settle(2);
  const option = popupOptions(wrapper).find((el) => el.textContent?.trim() === label);
  expect(option, `popup option "${label}" mounted`).toBeTruthy();
  option!.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  await new Promise((resolve) => setTimeout(resolve, 60));
  await settle(4);
  document.body.querySelectorAll(".hk-popup-select-item, .hk-popover-panel").forEach((el) => el.remove());
}

/** The milestone line's own button by label (the labels line has an
 *  "Edit" of its own, so the scope matters). */
function milestoneButton(wrapper: ReturnType<typeof mount>, label: string) {
  return wrapper
    .findAll(".noa-milestone-line button")
    .find((candidate) => candidate.text() === label);
}

describe("merge request milestone", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
    document.body.innerHTML = "";
  });

  async function mountAs(role: "operator" | "reader" = "operator", shelf: Shelf) {
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = { name: role === "reader" ? "viewer" : "ada", role };
    hub.respond = responder(shelf);
    return mountPage(pinia);
  }

  it("paints the catalog title with its due day and names the raw milestone in the title", async () => {
    const { wrapper } = await mountAs("operator", { catalog: [V1, V2], record: { milestone: "v1" } });
    try {
      const pill = wrapper.find(".noa-milestone-pill");
      expect(pill.text()).toBe("Version 1");
      expect(pill.attributes("title")).toBe("v1");
      expect(wrapper.text()).toContain("Due");
      // The catalog was read exactly once, to resolve the one name.
      expect(hub.count("milestones.list")).toBe(1);
      expect(hub.count("prs.milestone.set")).toBe(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("reads nothing while the milestone is unset and paints a vanished one as its raw name", async () => {
    const { wrapper } = await mountAs("operator", { catalog: [V1], record: {} });
    try {
      expect(wrapper.find(".noa-milestone-line").text()).toContain("No milestone");
      expect(hub.count("milestones.list")).toBe(0);
    } finally {
      wrapper.unmount();
    }
    const second = await mountAs("operator", { catalog: [V1], record: { milestone: "gone" } });
    try {
      expect(second.wrapper.find(".noa-milestone-pill").text()).toBe("gone");
    } finally {
      second.wrapper.unmount();
    }
  });

  it("marks a closed milestone beside the pill", async () => {
    const { wrapper } = await mountAs("operator", { catalog: [OLD], record: { milestone: "old" } });
    try {
      expect(wrapper.find(".noa-milestone-pill").text()).toBe("Old release");
      expect(wrapper.find(".noa-milestone-meta").text()).toBe("Closed");
    } finally {
      wrapper.unmount();
    }
  });

  it("sets a milestone through the inline select and adopts the answered record", async () => {
    const shelf: Shelf = { catalog: [V1, V2, OLD], record: {} };
    const { wrapper } = await mountAs("operator", shelf);
    try {
      // Opening Edit reads the catalog (nothing was read before: no name).
      expect(hub.count("milestones.list")).toBe(0);
      await milestoneButton(wrapper, "Edit")!.trigger("click");
      await settle(4);
      expect(hub.count("milestones.list")).toBe(1);
      // The select offers None and the OPEN milestones -- not the closed one.
      wrapper.find(".noa-milestone-editor .hk-popup-select-trigger")!.trigger("click");
      await settle(2);
      const labels = popupOptions(wrapper).map((el) => el.textContent?.trim());
      expect(labels).toEqual(["No milestone", "Version 1", "Version 2"]);
      document.body.querySelectorAll(".hk-popup-select-item, .hk-popover-panel").forEach((el) => el.remove());
      await settle();

      await pickPopup(wrapper, "Version 2");
      expect(hub.calls("prs.milestone.set").map((call) => call.params)).toEqual([
        { number: 7, milestone: "v2" },
      ]);
      // The answered record was adopted: the pill shows the new title without
      // a second `prs.get`.
      expect(hub.count("prs.get")).toBe(1);
      expect(wrapper.find(".noa-milestone-pill").text()).toBe("Version 2");
      expect(wrapper.find(".noa-milestone-editor").exists()).toBe(false);
      expect(shelf.record.milestone).toBe("v2");
    } finally {
      wrapper.unmount();
    }
  });

  it("clears the milestone with None", async () => {
    const shelf: Shelf = { catalog: [V1], record: { milestone: "v1" } };
    const { wrapper } = await mountAs("operator", shelf);
    try {
      expect(wrapper.find(".noa-milestone-pill").text()).toBe("Version 1");
      await milestoneButton(wrapper, "Edit")!.trigger("click");
      await settle(4);
      await pickPopup(wrapper, "No milestone");
      expect(hub.calls("prs.milestone.set").map((call) => call.params)).toEqual([
        { number: 7, milestone: null },
      ]);
      expect(wrapper.find(".noa-milestone-line").text()).toContain("No milestone");
      expect(shelf.record.milestone).toBeNull();
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps the pill and shows the refusal inline when the set fails", async () => {
    const shelf: Shelf = { catalog: [V1, V2], record: { milestone: "v1" } };
    const base = responder(shelf);
    hub.respond = (call: RecordedCall) => {
      if (call.method === "prs.milestone.set") {
        throw statusRefusal(400, "unknown milestone 'v2'")("prs.milestone.set");
      }
      return base(call);
    };
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = { name: "ada", role: "operator" };
    const { wrapper } = await mountPage(pinia);
    try {
      await milestoneButton(wrapper, "Edit")!.trigger("click");
      await settle(4);
      await pickPopup(wrapper, "Version 2");
      expect(wrapper.text()).toContain("unknown milestone 'v2'");
      // The editor stays open and the record is unchanged.
      expect(wrapper.find(".noa-milestone-editor").exists()).toBe(true);
      expect(shelf.record.milestone).toBe("v1");
    } finally {
      wrapper.unmount();
    }
  });

  it("disables the select while the catalog read fails, so None cannot clear by accident", async () => {
    const shelf: Shelf = { catalog: [V1], record: { milestone: "v1" } };
    const base = responder(shelf);
    hub.respond = (call: RecordedCall) => {
      // The page's own resolve succeeds; the re-read on Edit fails.
      if (call.method === "milestones.list" && hub.count("milestones.list") > 1) {
        throw statusRefusal(500, "store unavailable")("milestones.list");
      }
      return base(call);
    };
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = { name: "ada", role: "operator" };
    const { wrapper } = await mountPage(pinia);
    try {
      expect(wrapper.find(".noa-milestone-pill").text()).toBe("Version 1");
      await milestoneButton(wrapper, "Edit")!.trigger("click");
      await settle(4);
      expect(wrapper.text()).toContain("The milestones could not be loaded.");
      expect(wrapper.find(".noa-milestone-editor .hk-popup-select-trigger").attributes("data-disabled")).toBeDefined();
      // Nothing was written while the catalog was unreadable.
      expect(hub.count("prs.milestone.set")).toBe(0);
      expect(shelf.record.milestone).toBe("v1");
    } finally {
      wrapper.unmount();
    }
  });

  it("hides the Edit affordance for a reader", async () => {
    const { wrapper } = await mountAs("reader", { catalog: [V1], record: { milestone: "v1" } });
    try {
      expect(wrapper.find(".noa-milestone-pill").text()).toBe("Version 1");
      expect(milestoneButton(wrapper, "Edit")).toBeUndefined();
      expect(hub.count("prs.milestone.set")).toBe(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps the select disabled through the retry window after a failed first read", async () => {
    // A request with NO milestone never resolved the catalog on mount, so the
    // FIRST read happens on Edit. A failed first read clears `error` when the
    // retry starts; the select must stay disabled until that retry settles,
    // or a pick in the window would send { milestone: null } for a field the
    // reader never meant to touch.
    const shelf: Shelf = { catalog: [V1], record: { milestone: null } };
    const base = responder(shelf);
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    hub.respond = async (call: RecordedCall) => {
      if (call.method === "milestones.list") {
        if (hub.count("milestones.list") === 1) {
          throw statusRefusal(500, "store unavailable")("milestones.list");
        }
        await held;
      }
      return base(call);
    };
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = { name: "ada", role: "operator" };
    const { wrapper } = await mountPage(pinia);
    try {
      await milestoneButton(wrapper, "Edit")!.trigger("click");
      await settle(2);
      // First read failed; the retry is now in flight (held).
      const trigger = () => wrapper.find(".noa-milestone-editor .hk-popup-select-trigger");
      expect(trigger().attributes("data-disabled")).toBeDefined();
      // A second Edit (the reader re-opening the editor) is the retry: it
      // must stay disabled while that read is held, then open.
      await milestoneButton(wrapper, "Cancel")!.trigger("click");
      await settle();
      void milestoneButton(wrapper, "Edit")!.trigger("click");
      await settle(2);
      expect(trigger().attributes("data-disabled")).toBeDefined();
      release();
      await settle(6);
      expect(hub.count("milestones.list")).toBe(2);
      expect(trigger().attributes("data-disabled")).toBeUndefined();
      expect(hub.count("prs.milestone.set")).toBe(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("pins the noon-UTC due spelling and reads it back as the same day in a far timezone", async () => {
    expect(dueDateToUs("2027-06-30")).toBe(Date.parse("2027-06-30T12:00:00Z") * 1000);
    vi.stubEnv("TZ", "America/Los_Angeles");
    try {
      expect(dueUsToDate(Date.parse("2027-06-30T12:00:00Z") * 1000)).toBe("2027-06-30");
      // The localized date-only label (hikari formats in en-US here) reads
      // the SAME day in Los Angeles, never the day before.
      expect(dueLabel(Date.parse("2027-06-30T12:00:00Z") * 1000)).toBe("6/30/2027");
    } finally {
      vi.unstubAllEnvs();
    }
    // A row beyond Date's range reads as no due date instead of throwing.
    expect(dueUsToDate(9e15 * 1000)).toBeNull();
    expect(dueUsToDate(-5)).toBe("1970-01-01");
  });
});
