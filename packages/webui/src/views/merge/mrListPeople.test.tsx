import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it } from "vitest";
import { defineComponent, h, nextTick } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { provideActionBar } from "@celestia-island/hikari";

import { setRpcClientFactory } from "@/api/gateway";
import type { MilestoneRecord, UserRecord } from "@/bindings";
import { installNoaI18n } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import { FakeRpcHub, guardRefusal, internalRefusal, type Responder } from "@/test/rpcFake";
import MergeRequestsView from "./MergeRequestsView";

// The merge-request list's people surface (slice 4d): the `?assignee=` and
// `?reviewer=` queries ride into `prs.list` (absent / empty members are
// pruned); the Assignee and Reviewers columns are ONE bulk read each per
// list answer with exactly the displayed numbers, painted as small badges
// and quiet on failure; the two header filter selects drive the route query
// and the reload, and render only over a registry this role could read --
// `users.list` is admin-only, so an operator whose read answers the guard's
// 403 sees no people selects (and no people picks in the dialog) while a
// pasted ?assignee= link still filters; the create dialog passes the picked
// assignee and reviewers on `prs.create`, never offering the signed-in
// identity as a reviewer.

const ADA: UserRecord = { name: "ada", role: "operator", created_us: 1 };
const BOB: UserRecord = { name: "bob", role: "reader", created_us: 2 };
const CAROL: UserRecord = { name: "carol", role: "reader", created_us: 3 };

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
  assignee: "bob",
  reviewers: ["carol"],
};
const MR8 = { ...MR7, number: 8, title: "Fix typo", assignee: undefined as unknown as string, reviewers: ["bob"] };
const MR3 = { ...MR7, number: 3, title: "Older fix", assignee: undefined as unknown as string, reviewers: [] };

const MILESTONE: MilestoneRecord = { name: "v1", title: "Version 1", state: "open" };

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
 *  cluster (the create button and the filter selects) in place. */
async function mountList(
  path = "/merge-requests",
  role: "admin" | "operator" | "reader" = "operator",
) {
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

interface Shelf {
  records: typeof MR7[];
  users?: UserRecord[];
  forbidUsers?: boolean;
  failReviewersBulk?: boolean;
}

function responder(shelf: Shelf): Responder {
  return (call) => {
    switch (call.method) {
      case "prs.list":
        return shelf.records;
      case "users.list": {
        if (shelf.forbidUsers) throw guardRefusal("users.list");
        return { users: shelf.users ?? [] };
      }
      case "milestones.list":
        return { milestones: [MILESTONE] };
      case "prs.milestone.bulk":
        return { entries: [] };
      case "prs.assignee.bulk": {
        const numbers = (call.params as { numbers: number[] }).numbers;
        return {
          entries: numbers.map((number) => ({
            number,
            assignee: (shelf.records.find((record) => record.number === number) as { assignee?: string } | undefined)?.assignee ?? null,
          })),
        };
      }
      case "prs.reviewers.bulk": {
        if (shelf.failReviewersBulk) throw internalRefusal("prs.reviewers.bulk");
        const numbers = (call.params as { numbers: number[] }).numbers;
        return {
          entries: numbers.map((number) => ({
            number,
            reviewers: (shelf.records.find((record) => record.number === number) as { reviewers?: string[] } | undefined)?.reviewers ?? [],
          })),
        };
      }
      case "workspaces.list":
        return ["main", "work"].map((name) => ({ name }));
      default:
        return [];
    }
  };
}

/** The badge texts of one column, row by row (a cell without people is
 *  skipped, like the Milestone column). */
function peopleCells(wrapper: ReturnType<typeof mount>, column: "assignee" | "reviewers"): string[][] {
  return wrapper.findAll(`.noa-mr-${column}`).map((cell) => cell.findAll(".hk-badge").map((badge) => badge.text()));
}

/** The popup-select triggers of the header filter slot, in order. */
function filterTriggers(wrapper: ReturnType<typeof mount>) {
  return wrapper.findAll(".test-actions .hk-popup-select-trigger");
}

/** One filter select's wrapper: a panel keeps its rows rendered once opened,
 *  so a sibling's options are also in the tree -- scope to the select. */
function filterSelect(wrapper: ReturnType<typeof mount>, index: number) {
  return wrapper.findAll(".test-actions .hk-popup-select-wrapper")[index]!.element;
}

function optionLabels(wrapper: ReturnType<typeof mount>, index: number): string[] {
  return [...filterSelect(wrapper, index).querySelectorAll<HTMLElement>(".hk-popup-select-item")].map(
    (el) => el.textContent?.trim() ?? "",
  );
}

async function pickPopup(wrapper: ReturnType<typeof mount>, index: number, label: string): Promise<void> {
  filterTriggers(wrapper)[index]!.trigger("click");
  await settle(2);
  const option = [...filterSelect(wrapper, index).querySelectorAll<HTMLElement>(".hk-popup-select-item")].find(
    (el) => el.textContent?.trim() === label,
  );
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

async function openCreate(wrapper: ReturnType<typeof mount>): Promise<void> {
  await wrapper
    .findAll(".test-actions button")
    .find((b) => b.text() === "New merge request")!
    .trigger("click");
  await settle(4);
}

async function fillCreateBasics(wrapper: ReturnType<typeof mount>): Promise<void> {
  const inputs = wrapper.findAll(".noa-merge-form input");
  await inputs[0]!.setValue("Ship it");
  await pickSelect(wrapper, "Source workspace", "work");
  await pickSelect(wrapper, "Target workspace", "main");
  await settle(2);
}

async function submitCreate(wrapper: ReturnType<typeof mount>): Promise<void> {
  await wrapper
    .findAll(".hk-modal-footer button")
    .find((b) => b.text() === "Create merge request")!
    .trigger("click");
  await settle(4);
}

describe("merge request list people", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
    document.body.innerHTML = "";
  });

  it("sends ?assignee= and ?reviewer= to prs.list and paints both columns from one bulk read each", async () => {
    hub.respond = responder({ records: [MR7], users: [ADA, BOB, CAROL] });
    const { wrapper } = await mountList("/merge-requests?assignee=bob&reviewer=carol");
    try {
      expect(hub.calls("prs.list").map((call) => call.params)).toEqual([{ assignee: "bob", reviewer: "carol" }]);
      // One bulk read of each kind for the DISPLAYED rows' numbers, and one
      // registry read for the filters -- never a per-row read.
      expect(hub.calls("prs.assignee.bulk").map((call) => call.params)).toEqual([{ numbers: [7] }]);
      expect(hub.calls("prs.reviewers.bulk").map((call) => call.params)).toEqual([{ numbers: [7] }]);
      expect(hub.count("users.list")).toBe(1);
      expect(hub.count("prs.get")).toBe(0);
      expect(peopleCells(wrapper, "assignee")).toEqual([["bob"]]);
      expect(peopleCells(wrapper, "reviewers")).toEqual([["carol"]]);
      // The header filters show the chosen names.
      expect(wrapper.findAll(".test-actions .hk-popup-select-value").map((el) => el.text())).toEqual([
        "All milestones",
        "bob",
        "carol",
      ]);
    } finally {
      wrapper.unmount();
    }
  });

  it("sends no people members without a filter and paints every cell in list order", async () => {
    hub.respond = responder({ records: [MR3, MR7, MR8], users: [ADA, BOB, CAROL] });
    const { wrapper } = await mountList();
    try {
      expect(hub.calls("prs.list").map((call) => call.params)).toEqual([{}]);
      expect(hub.calls("prs.assignee.bulk").map((call) => call.params)).toEqual([{ numbers: [3, 7, 8] }]);
      expect(hub.calls("prs.reviewers.bulk").map((call) => call.params)).toEqual([{ numbers: [3, 7, 8] }]);
      // Rows render newest first (8, 7, 3); an unassigned request has no
      // cell content at all, like the Milestone column.
      expect(peopleCells(wrapper, "assignee")).toEqual([["bob"]]);
      expect(peopleCells(wrapper, "reviewers")).toEqual([["bob"], ["carol"]]);
      expect(wrapper.findAll(".test-actions .hk-popup-select-value").map((el) => el.text())).toEqual([
        "All milestones",
        "All assignees",
        "All reviewers",
      ]);
    } finally {
      wrapper.unmount();
    }
  });

  it("drives ?assignee= and ?reviewer= from the header selects and reloads with the new params", async () => {
    hub.respond = responder({ records: [MR7, MR8], users: [ADA, BOB, CAROL] });
    const { wrapper, router } = await mountList();
    try {
      // The people filters list the bootstrap identity and every registry user.
      await filterTriggers(wrapper)[1]!.trigger("click");
      await settle(2);
      expect(optionLabels(wrapper, 1)).toEqual([
        "All assignees",
        "bootstrap",
        "ada",
        "bob",
        "carol",
      ]);
      document.body.querySelectorAll(".hk-popover-panel").forEach((el) => el.remove());
      await pickPopup(wrapper, 1, "bob");
      expect(hub.calls("prs.list").map((call) => call.params)).toEqual([{}, { assignee: "bob" }]);
      expect(router.currentRoute.value.query["assignee"]).toBe("bob");
      // The reviewer select opens over the same identities; pick from its
      // open panel directly (a second trigger click would close it).
      await filterTriggers(wrapper)[2]!.trigger("click");
      await settle(2);
      expect(optionLabels(wrapper, 2)).toEqual(["All reviewers", "bootstrap", "ada", "bob", "carol"]);
      [...filterSelect(wrapper, 2).querySelectorAll<HTMLElement>(".hk-popup-select-item")]
        .find((el) => el.textContent?.trim() === "carol")!
        .dispatchEvent(new MouseEvent("click", { bubbles: true }));
      await new Promise((resolve) => setTimeout(resolve, 60));
      await settle(4);
      expect(hub.calls("prs.list").map((call) => call.params)).toEqual([
        {},
        { assignee: "bob" },
        { assignee: "bob", reviewer: "carol" },
      ]);
      expect(router.currentRoute.value.query["reviewer"]).toBe("carol");
      document.body.querySelectorAll(".hk-popover-panel").forEach((el) => el.remove());
      // Back to all: the query members go away and the params with them.
      await pickPopup(wrapper, 1, "All assignees");
      await pickPopup(wrapper, 2, "All reviewers");
      expect(hub.calls("prs.list").at(-1)?.params).toEqual({});
      expect(router.currentRoute.value.query["assignee"]).toBeUndefined();
      expect(router.currentRoute.value.query["reviewer"]).toBeUndefined();
    } finally {
      wrapper.unmount();
    }
  });

  it("follows a ?reviewer= link that arrives through the router", async () => {
    hub.respond = responder({ records: [MR7], users: [ADA, BOB, CAROL] });
    const { wrapper, router } = await mountList();
    try {
      await router.push("/merge-requests?reviewer=carol");
      await settle(6);
      expect(hub.calls("prs.list").map((call) => call.params)).toEqual([{}, { reviewer: "carol" }]);
      expect(wrapper.findAll(".test-actions .hk-popup-select-value").map((el) => el.text())).toEqual([
        "All milestones",
        "All assignees",
        "carol",
      ]);
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps the list rendered with quiet empty cells when a bulk read fails", async () => {
    hub.respond = responder({ records: [MR8], users: [ADA, BOB], failReviewersBulk: true });
    const { wrapper } = await mountList();
    try {
      expect(hub.count("prs.reviewers.bulk")).toBe(1);
      expect(wrapper.text()).toContain("Fix typo");
      expect(peopleCells(wrapper, "reviewers")).toEqual([]);
      expect(wrapper.find(".hk-alert").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("passes the picked assignee and reviewers on prs.create, never offering the signed-in identity as a reviewer", async () => {
    hub.respond = responder({ records: [], users: [ADA, BOB, CAROL] });
    const { wrapper } = await mountList();
    try {
      await openCreate(wrapper);
      // The reviewer checklist offers bootstrap and the OTHER registry users:
      // ada is signed in and will be the request's creator.
      expect(
        wrapper.findAll(".noa-merge-form .noa-people-option").map((option) => option.attributes("data-identity")),
      ).toEqual(["bootstrap", "bob", "carol"]);
      await pickSelect(wrapper, "Assignee (optional)", "bob");
      await wrapper.find('.noa-merge-form [data-identity="carol"] input').setValue(true);
      await wrapper.find('.noa-merge-form [data-identity="bootstrap"] input').setValue(true);
      await fillCreateBasics(wrapper);
      await submitCreate(wrapper);
      expect(hub.calls("prs.create").map((call) => call.params)).toEqual([
        {
          title: "Ship it",
          body: "",
          base: "main",
          head: "work",
          author: "noa",
          assignee: "bob",
          // Sorted for the server's canonical spelling.
          reviewers: ["bootstrap", "carol"],
        },
      ]);
    } finally {
      wrapper.unmount();
    }
  });

  it("caps the reviewer picks at ten in the dialog", async () => {
    const many: UserRecord[] = Array.from({ length: 12 }, (_, index) => ({
      name: "user" + index,
      role: "reader",
      created_us: index,
    }));
    hub.respond = responder({ records: [], users: many });
    const { wrapper } = await mountList();
    try {
      await openCreate(wrapper);
      const options = () => wrapper.findAll(".noa-merge-form .noa-people-option input");
      // Ten checks go through (bootstrap plus nine users); the remaining
      // boxes wait until one is unchecked.
      for (const input of options().slice(0, 10)) await input.setValue(true);
      await settle();
      expect(options().filter((input) => (input.element as HTMLInputElement).checked)).toHaveLength(10);
      expect((options()[10]!.element as HTMLInputElement).disabled).toBe(true);
      await options()[0]!.setValue(false);
      await settle();
      expect((options()[10]!.element as HTMLInputElement).disabled).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("sends no people members when none is picked", async () => {
    hub.respond = responder({ records: [], users: [ADA, BOB] });
    const { wrapper } = await mountList();
    try {
      await openCreate(wrapper);
      await fillCreateBasics(wrapper);
      await submitCreate(wrapper);
      expect(hub.calls("prs.create").map((call) => call.params)).toEqual([
        { title: "Ship it", body: "", base: "main", head: "work", author: "noa" },
      ]);
    } finally {
      wrapper.unmount();
    }
  });

  it("omits the people selects and the dialog picks for an operator whose users read is forbidden", async () => {
    hub.respond = responder({ records: [MR7], forbidUsers: true });
    const { wrapper } = await mountList("/merge-requests?assignee=bob");
    try {
      // The URL filter still applies (the record answers it) -- there is
      // just no select to show it: the slot holds the milestone select only.
      expect(hub.calls("prs.list").map((call) => call.params)).toEqual([{ assignee: "bob" }]);
      expect(filterTriggers(wrapper)).toHaveLength(1);
      expect(wrapper.findAll(".test-actions .hk-popup-select-value").map((el) => el.text())).toEqual(["All milestones"]);
      // The columns still paint from the bulk reads; the list is healthy.
      expect(peopleCells(wrapper, "assignee")).toEqual([["bob"]]);
      expect(wrapper.find(".hk-alert").exists()).toBe(false);
      // A verdict about the role is never re-asked.
      expect(hub.count("users.list")).toBe(1);

      // The dialog offers no assignee list to pick from (the field is there,
      // disabled, so the layout does not jump between roles) and no reviewer
      // checklist at all.
      await openCreate(wrapper);
      expect(hub.count("users.list")).toBe(1);
      const assignee = wrapper
        .findAll(".hk-select-wrapper")
        .find((c) => c.find(".hk-select-label").text() === "Assignee (optional)")!;
      expect(assignee.find(".hk-select-trigger").attributes("data-disabled")).toBeDefined();
      expect(wrapper.find(".noa-merge-form .noa-people-options").exists()).toBe(false);
      await fillCreateBasics(wrapper);
      await submitCreate(wrapper);
      expect(hub.calls("prs.create").map((call) => call.params)).toEqual([
        { title: "Ship it", body: "", base: "main", head: "work", author: "noa" },
      ]);
    } finally {
      wrapper.unmount();
    }
  });

  it("never asks for the users for a reader, and so shows no people selects", async () => {
    hub.respond = responder({ records: [MR7], users: [ADA, BOB] });
    const { wrapper } = await mountList("/merge-requests", "reader");
    try {
      expect(hub.count("users.list")).toBe(0);
      expect(filterTriggers(wrapper)).toHaveLength(1);
      expect(peopleCells(wrapper, "reviewers")).toEqual([["carol"]]);
    } finally {
      wrapper.unmount();
    }
  });
});
