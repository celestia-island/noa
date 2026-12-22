import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it } from "vitest";
import { defineComponent, h, nextTick } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { provideActionBar } from "@celestia-island/hikari";

import { setRpcClientFactory } from "@/api/gateway";
import type { PrReview, UserRecord } from "@/bindings";
import { installNoaI18n } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import MergeRequestDetailView from "./MergeRequestDetailView";
import { FakeRpcHub, guardRefusal, internalRefusal, statusRefusal, type RecordedCall, type Responder } from "@/test/rpcFake";

// Slice 4d: the assignee and the reviewers of a merge request on the real
// Overview over the recording RPC fake. Both are fields of the record and
// every name is a registry identity: the badges paint the NAME (no avatars),
// an approved reviewer wears a check mark cross-referenced from
// `prs.reviews.list`, and the editors offer exactly what `users.list`
// answered (plus bootstrap), never the request's own author as a reviewer.
// A change goes through `prs.assignee.set` / `prs.reviewers.set` and the
// page ADOPTS the record the call answers with (no second `prs.get`).
//
// `users.list` is admin-only on the server: a reader never asks and edits
// nothing; an operator whose read answers the guard's 403 sees the lines
// read-only, with no error copy; any other failed read hides the Edit
// affordances and offers a retry.

const MR = {
  number: 7,
  repo: "demo",
  title: "Add feature",
  body: "Ship the feature",
  state: "open",
  base: "main",
  head: "work",
  base_snapshot: "noa_base",
  author: "noa",
  // The gate author: the identity the server stamped at create time.
  created_by: "ada",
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

const ADA: UserRecord = { name: "ada", role: "operator", created_us: 1 };
const BOB: UserRecord = { name: "bob", role: "reader", created_us: 2 };
const CAROL: UserRecord = { name: "carol", role: "reader", created_us: 3 };

function review(author: string, verdict: PrReview["verdict"]): PrReview {
  return { author, verdict, head: "noa_tree", created_us: 1 };
}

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
  users: UserRecord[];
  record: { assignee?: string | null; reviewers?: string[] };
  reviews?: PrReview[];
}

/** The record as the server spells it: `assignee` only when set, `reviewers`
 *  always on the wire. */
function wireRecord(shelf: Shelf, number = 7) {
  return {
    ...MR,
    number,
    ...(shelf.record.assignee ? { assignee: shelf.record.assignee } : {}),
    reviewers: shelf.record.reviewers ?? [],
  };
}

function responder(shelf: Shelf): Responder {
  return (call) => {
    switch (call.method) {
      case "prs.get":
        return wireRecord(shelf);
      case "prs.review.summary":
        return SUMMARY;
      case "prs.mergeStatus":
        return MERGE_STATUS;
      case "snapshots.list":
        return [];
      case "prs.comments.list":
        return { comments: [] };
      case "prs.reviews.list":
        return { reviews: shelf.reviews ?? [] };
      case "milestones.list":
        return { milestones: [] };
      case "users.list":
        return { users: shelf.users };
      case "prs.assignee.set": {
        const params = call.params as { number: number; assignee: string | null };
        shelf.record = { ...shelf.record, assignee: params.assignee };
        return wireRecord(shelf, params.number);
      }
      case "prs.reviewers.set": {
        const params = call.params as { number: number; reviewers: string[] };
        shelf.record = { ...shelf.record, reviewers: params.reviewers };
        return wireRecord(shelf, params.number);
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

/** Open the assignee line's popup select and click the option whose label
 *  matches. */
async function pickAssignee(wrapper: ReturnType<typeof mount>, label: string): Promise<void> {
  wrapper.find('.noa-people-line[data-field="assignee"] .hk-popup-select-trigger')!.trigger("click");
  await settle(2);
  const option = popupOptions(wrapper).find((el) => el.textContent?.trim() === label);
  expect(option, `popup option "${label}" mounted`).toBeTruthy();
  option!.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  await new Promise((resolve) => setTimeout(resolve, 60));
  await settle(4);
  document.body.querySelectorAll(".hk-popup-select-item, .hk-popover-panel").forEach((el) => el.remove());
}

/** A people line's own button by label (the labels and milestone lines have
 *  an "Edit" of their own, so the scope matters). */
function lineButton(wrapper: ReturnType<typeof mount>, field: string, label: string) {
  return wrapper
    .findAll(`.noa-people-line[data-field="${field}"] button`)
    .find((candidate) => candidate.text() === label);
}

function editButtons(wrapper: ReturnType<typeof mount>) {
  return wrapper.findAll(".noa-people button").filter((button) => button.text() === "Edit");
}

/** Any button of the people block by label, the inline editors included. */
function peopleButton(wrapper: ReturnType<typeof mount>, label: string) {
  return wrapper.findAll(".noa-people button").find((button) => button.text() === label);
}

function checked(wrapper: ReturnType<typeof mount>, name: string): boolean {
  return (wrapper.find(`[data-identity="${name}"] input`).element as HTMLInputElement).checked;
}

function badges(wrapper: ReturnType<typeof mount>, field: string): string[] {
  return wrapper
    .findAll(`.noa-people-line[data-field="${field}"] .noa-people-pill .hk-badge`)
    .map((badge) => badge.text());
}

describe("merge request people", () => {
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

  it("paints the assignee and the reviewers as name badges, an approved reviewer with a check mark", async () => {
    const { wrapper } = await mountAs("operator", {
      users: [ADA, BOB, CAROL],
      record: { assignee: "bob", reviewers: ["carol"] },
      reviews: [review("carol", "approved")],
    });
    try {
      expect(badges(wrapper, "assignee")).toEqual(["bob"]);
      expect(badges(wrapper, "reviewers")).toEqual(["carol"]);
      const pill = wrapper.find('.noa-people-line[data-field="reviewers"] .noa-people-pill');
      expect(pill.attributes("data-approved")).toBeDefined();
      expect(pill.find(".noa-people-check").text()).toBe("✓");
      expect(pill.find(".noa-people-check").attributes("title")).toBe("Approved");
      // The marks are cross-referenced from the review model, read once.
      expect(hub.calls("prs.reviews.list").map((call) => call.params)).toEqual([{ number: 7 }]);
      // The registry was read once on mount (an operator may edit).
      expect(hub.count("users.list")).toBe(1);
      expect(hub.count("prs.assignee.set")).toBe(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("wears no check mark on a reviewer who has not approved", async () => {
    const { wrapper } = await mountAs("operator", {
      users: [ADA, BOB],
      record: { reviewers: ["bob"] },
      reviews: [review("bob", "changes_requested")],
    });
    try {
      expect(badges(wrapper, "reviewers")).toEqual(["bob"]);
      expect(wrapper.find('.noa-people-line[data-field="reviewers"] .noa-people-pill').attributes("data-approved")).toBeUndefined();
      expect(wrapper.find(".noa-people-check").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("says so when there is nobody and reads no reviews", async () => {
    const { wrapper } = await mountAs("operator", { users: [ADA], record: {} });
    try {
      expect(wrapper.find('.noa-people-line[data-field="assignee"]').text()).toContain("No assignee");
      expect(wrapper.find('.noa-people-line[data-field="reviewers"]').text()).toContain("No reviewers");
      expect(hub.count("prs.reviews.list")).toBe(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("assigns through the inline select over the registry and adopts the answered record; None clears", async () => {
    const shelf: Shelf = { users: [ADA, BOB, CAROL], record: {} };
    const { wrapper } = await mountAs("operator", shelf);
    try {
      // The registry was read on mount; opening Edit re-reads it so the
      // select offers what the server has now.
      const before = hub.count("users.list");
      await lineButton(wrapper, "assignee", "Edit")!.trigger("click");
      await settle(4);
      expect(hub.count("users.list")).toBe(before + 1);
      wrapper.find('.noa-people-line[data-field="assignee"] .hk-popup-select-trigger')!.trigger("click");
      await settle(2);
      // None, the bootstrap identity, then every registry user -- the author
      // included, since self-assignment is fine.
      expect(popupOptions(wrapper).map((el) => el.textContent?.trim())).toEqual([
        "No assignee",
        "bootstrap",
        "ada",
        "bob",
        "carol",
      ]);
      document.body.querySelectorAll(".hk-popup-select-item, .hk-popover-panel").forEach((el) => el.remove());
      await settle();

      await pickAssignee(wrapper, "bob");
      expect(hub.calls("prs.assignee.set").map((call) => call.params)).toEqual([{ number: 7, assignee: "bob" }]);
      // The answered record was adopted: the badge shows the name without a
      // second `prs.get`.
      expect(hub.count("prs.get")).toBe(1);
      expect(badges(wrapper, "assignee")).toEqual(["bob"]);
      expect(wrapper.find('.noa-people-line[data-field="assignee"] .noa-people-editor').exists()).toBe(false);
      expect(shelf.record.assignee).toBe("bob");

      // Clearing with None sends an explicit null.
      await lineButton(wrapper, "assignee", "Edit")!.trigger("click");
      await settle(4);
      await pickAssignee(wrapper, "No assignee");
      expect(hub.calls("prs.assignee.set").map((call) => call.params)).toEqual([
        { number: 7, assignee: "bob" },
        { number: 7, assignee: null },
      ]);
      expect(wrapper.find('.noa-people-line[data-field="assignee"]').text()).toContain("No assignee");
      expect(shelf.record.assignee).toBeNull();
    } finally {
      wrapper.unmount();
    }
  });

  it("sets reviewers from a checklist that excludes the author, seeded from the record and saved sorted", async () => {
    const shelf: Shelf = { users: [ADA, BOB, CAROL], record: { reviewers: ["carol"] } };
    const { wrapper } = await mountAs("operator", shelf);
    try {
      expect(badges(wrapper, "reviewers")).toEqual(["carol"]);
      await lineButton(wrapper, "reviewers", "Edit")!.trigger("click");
      await settle(4);
      // bootstrap and every OTHER registry user: the author ada is not an
      // option, because the server refuses a self-review.
      expect(
        wrapper
          .findAll('.noa-people-reviewers-editor .noa-people-option')
          .map((option) => option.attributes("data-identity")),
      ).toEqual(["bootstrap", "bob", "carol"]);
      // Seeded from the record: carol checked, bob not.
      expect(checked(wrapper, "carol")).toBe(true);
      expect(checked(wrapper, "bob")).toBe(false);

      await wrapper.find('[data-identity="bob"] input').setValue(true);
      await settle();
      await peopleButton(wrapper, "Save reviewers")!.trigger("click");
      await settle(4);
      // Distinct and sorted: the server's canonical spelling.
      expect(hub.calls("prs.reviewers.set").map((call) => call.params)).toEqual([
        { number: 7, reviewers: ["bob", "carol"] },
      ]);
      expect(hub.count("prs.get")).toBe(1);
      expect(badges(wrapper, "reviewers")).toEqual(["bob", "carol"]);
      expect(wrapper.find(".noa-people-reviewers-editor").exists()).toBe(false);
      expect(shelf.record.reviewers).toEqual(["bob", "carol"]);
    } finally {
      wrapper.unmount();
    }
  });

  it("sends the same set once when a reviewer is toggled off and on again", async () => {
    const shelf: Shelf = { users: [ADA, BOB, CAROL], record: { reviewers: ["bob", "carol"] } };
    const { wrapper } = await mountAs("operator", shelf);
    try {
      await lineButton(wrapper, "reviewers", "Edit")!.trigger("click");
      await settle(4);
      const bob = () => wrapper.find('[data-identity="bob"] input');
      await bob().setValue(false);
      await bob().setValue(true);
      await settle();
      await peopleButton(wrapper, "Save reviewers")!.trigger("click");
      await settle(4);
      // A set cannot carry a duplicate: the saved list is the two names once.
      expect(hub.calls("prs.reviewers.set").map((call) => call.params)).toEqual([
        { number: 7, reviewers: ["bob", "carol"] },
      ]);
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps the badges and shows the refusal inline when a set fails", async () => {
    const shelf: Shelf = { users: [ADA, BOB], record: { assignee: "bob", reviewers: ["bob"] } };
    const base = responder(shelf);
    hub.respond = (call: RecordedCall) => {
      if (call.method === "prs.assignee.set") {
        throw statusRefusal(400, "unknown user 'bootstrap'")("prs.assignee.set");
      }
      return base(call);
    };
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = { name: "ada", role: "operator" };
    const { wrapper } = await mountPage(pinia);
    try {
      expect(badges(wrapper, "assignee")).toEqual(["bob"]);
      await lineButton(wrapper, "assignee", "Edit")!.trigger("click");
      await settle(4);
      await pickAssignee(wrapper, "bootstrap");
      // The editor stays open, the refusal is inline, the record stands.
      expect(wrapper.text()).toContain("unknown user 'bootstrap'");
      expect(wrapper.find('.noa-people-line[data-field="assignee"] .noa-people-editor').exists()).toBe(true);
      expect(wrapper.find('.noa-people-line[data-field="assignee"] .hk-popup-select-value').text()).toBe("bob");
      expect(shelf.record.assignee).toBe("bob");
    } finally {
      wrapper.unmount();
    }
  });

  it("hides the Edit affordances and offers a retry while the users read fails", async () => {
    const shelf: Shelf = { users: [ADA, BOB], record: { assignee: "bob" } };
    const base = responder(shelf);
    hub.respond = (call: RecordedCall) => {
      if (call.method === "users.list" && hub.count("users.list") === 1) {
        throw internalRefusal("users.list");
      }
      return base(call);
    };
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = { name: "ada", role: "operator" };
    const { wrapper } = await mountPage(pinia);
    try {
      // The values stay on screen, read-only: an editor over no options
      // could only clear the fields.
      expect(badges(wrapper, "assignee")).toEqual(["bob"]);
      expect(editButtons(wrapper)).toHaveLength(0);
      expect(wrapper.find(".noa-people-load-error").text()).toContain("The users could not be loaded.");
      // The retry lands, and the affordances come back.
      wrapper.find(".noa-people-load-error button")!.trigger("click");
      await settle(4);
      expect(hub.count("users.list")).toBe(2);
      expect(wrapper.find(".noa-people-load-error").exists()).toBe(false);
      expect(editButtons(wrapper)).toHaveLength(2);
      expect(hub.count("prs.assignee.set")).toBe(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("disables the select when the re-read on Edit fails, so None cannot clear by accident", async () => {
    const shelf: Shelf = { users: [ADA, BOB], record: { assignee: "bob" } };
    const base = responder(shelf);
    hub.respond = (call: RecordedCall) => {
      // The mount read succeeds; the re-read on Edit fails.
      if (call.method === "users.list" && hub.count("users.list") > 1) {
        throw internalRefusal("users.list");
      }
      return base(call);
    };
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = { name: "ada", role: "operator" };
    const { wrapper } = await mountPage(pinia);
    try {
      await lineButton(wrapper, "assignee", "Edit")!.trigger("click");
      await settle(4);
      expect(wrapper.find('.noa-people-line[data-field="assignee"] .hk-popup-select-trigger').attributes("data-disabled")).toBeDefined();
      expect(hub.count("prs.assignee.set")).toBe(0);
      expect(shelf.record.assignee).toBe("bob");
    } finally {
      wrapper.unmount();
    }
  });

  it("shows read-only lines with no error copy to an operator whose users read is forbidden", async () => {
    const shelf: Shelf = { users: [ADA, BOB], record: { assignee: "bob", reviewers: ["carol"] } };
    const base = responder(shelf);
    hub.respond = (call: RecordedCall) => {
      // The server's guard: users.list is admin-only, so an operator hears 403.
      if (call.method === "users.list") throw guardRefusal("users.list");
      return base(call);
    };
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = { name: "ada", role: "operator" };
    const { wrapper } = await mountPage(pinia);
    try {
      expect(badges(wrapper, "assignee")).toEqual(["bob"]);
      expect(badges(wrapper, "reviewers")).toEqual(["carol"]);
      expect(editButtons(wrapper)).toHaveLength(0);
      // A verdict about the role is not a failure of the page: no error copy,
      // no retry, and the lane is never re-asked.
      expect(wrapper.find(".noa-people-load-error").exists()).toBe(false);
      expect(wrapper.find(".hk-alert").exists()).toBe(false);
      expect(hub.count("users.list")).toBe(1);
      expect(hub.count("prs.assignee.set")).toBe(0);
      expect(hub.count("prs.reviewers.set")).toBe(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("hides the Edit affordance for a reader and never asks for the users", async () => {
    const { wrapper } = await mountAs("reader", { users: [ADA, BOB], record: { assignee: "bob" } });
    try {
      expect(badges(wrapper, "assignee")).toEqual(["bob"]);
      expect(editButtons(wrapper)).toHaveLength(0);
      expect(hub.count("users.list")).toBe(0);
      expect(hub.count("prs.assignee.set")).toBe(0);
    } finally {
      wrapper.unmount();
    }
  });
  it("disables the reviewers checklist when the re-read on Edit fails", async () => {
    const shelf: Shelf = { users: [ADA, BOB, CAROL], record: { reviewers: ["bob"] } };
    const base = responder(shelf);
    hub.respond = (call: RecordedCall) => {
      // The mount read succeeds; the re-read on Edit fails.
      if (call.method === "users.list" && hub.count("users.list") > 1) {
        throw internalRefusal("users.list");
      }
      return base(call);
    };
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = { name: "ada", role: "operator" };
    const { wrapper } = await mountPage(pinia);
    try {
      await lineButton(wrapper, "reviewers", "Edit")!.trigger("click");
      await settle(4);
      // The checklist and its Save stay disabled: a failed registry read
      // must not seed an empty set that would wipe the real reviewers.
      const boxes = wrapper.findAll(".noa-people-options input[type=checkbox]");
      expect(boxes.length).toBeGreaterThan(0);
      for (const box of boxes) {
        expect(box.attributes("disabled")).toBeDefined();
      }
      const save = wrapper.findAll(".noa-people-reviewers-editor button").find((b) => b.classes().includes("hk-btn-primary"));
      expect(save, "the editor Save exists").toBeTruthy();
      expect(save!.attributes("disabled")).toBeDefined();
      expect(hub.count("prs.reviewers.set")).toBe(0);
      expect(shelf.record.reviewers).toEqual(["bob"]);
    } finally {
      wrapper.unmount();
    }
  });
});
