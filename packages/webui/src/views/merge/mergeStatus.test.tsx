import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeAll, beforeEach, describe, expect, it } from "vitest";
import { defineComponent, h, nextTick } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { provideActionBar } from "@celestia-island/hikari";

import { setRpcClientFactory } from "@/api/gateway";
import type { MergeStatusResult, ReviewSummary } from "@/bindings";
import { installNoaI18n } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import { PROSE_WARM_UP_MS, warmProse } from "@/test/prose";
import { FakeRpcHub, internalRefusal, statusRefusal, type Responder } from "@/test/rpcFake";
import MergeRequestDetailView from "./MergeRequestDetailView";

// Slice 5b: the merge gate previewed on the Overview over the recording RPC
// fake. One `prs.mergeStatus` per Overview load paints each check line with
// its localized label and the server's detail, plus the Mergeable / Blocked
// chip; conflicts list their paths and disable the header Merge action with
// a hint; a failed status read is an inline error, never a page error; a
// reader sees the same checks.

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
  created_by: "ada",
  created_at: 1_700_000_000,
};

const OPEN_SUMMARY: ReviewSummary = {
  approvals: 1,
  changes_requested: 0,
  stale: 0,
  required: 1,
  can_merge: true,
  blocking: [],
};

const READY: MergeStatusResult = {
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

const CONFLICT: MergeStatusResult = {
  mergeable: false,
  checks: [
    { id: "state_open", ok: true, detail: "open" },
    { id: "workspaces", ok: true, detail: "base and head workspaces found" },
    { id: "snapshots", ok: true, detail: "head, base and merge-base snapshots found" },
    { id: "policy_readable", ok: true, detail: "policy readable" },
    { id: "verify_claim", ok: true, detail: "no gate" },
    { id: "approvals", ok: true, detail: "no gate" },
    { id: "conflicts", ok: false, detail: "merge conflict in PR #7" },
  ],
  conflicts: ["src/a.ts"],
  blocking: ["merge conflict in PR #7"],
};

const BLOCKED_APPROVALS: MergeStatusResult = {
  mergeable: false,
  checks: [
    { id: "state_open", ok: true, detail: "open" },
    { id: "workspaces", ok: true, detail: "base and head workspaces found" },
    { id: "snapshots", ok: true, detail: "head, base and merge-base snapshots found" },
    { id: "policy_readable", ok: true, detail: "policy readable" },
    { id: "verify_claim", ok: true, detail: "no gate" },
    { id: "approvals", ok: false, detail: "needs 1 more approval" },
    { id: "conflicts", ok: true, detail: "no conflicts" },
    { id: "policy_preserved", ok: true, detail: "no weakening" },
  ],
  conflicts: [],
  blocking: ["needs 1 more approval"],
};

interface Shelf {
  summary: ReviewSummary;
  status: MergeStatusResult;
  statusError?: Error;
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

async function settle(times = 4): Promise<void> {
  for (let index = 0; index < times; index += 1) {
    await flushPromises();
    await nextTick();
  }
}

function responder(shelf: Shelf): Responder {
  return (call) => {
    switch (call.method) {
      case "prs.get":
        return MR;
      case "prs.review.summary":
        return shelf.summary;
      case "prs.mergeStatus":
        if (shelf.statusError) throw shelf.statusError;
        return shelf.status;
      case "snapshots.list":
        return [];
      case "prs.comments.list":
        return { comments: [] };
      case "prs.reviews.list":
        return { reviews: [] };
      case "prs.threads.list":
        return { head_tree: "tree-head", threads: [] };
      case "milestones.list":
        return { milestones: [] };
      case "users.list":
        return { users: [] };
      default:
        return [];
    }
  };
}

describe("merge request merge status", () => {
  let hub: FakeRpcHub;

  // The renderer's engines load once per file (see @/test/prose); the
  // description a test reads on the page lands within this suite's settle.
  beforeAll(async () => {
    await warmProse();
  }, PROSE_WARM_UP_MS);

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
    document.body.innerHTML = "";
  });

  async function mountAs(
    role: "admin" | "operator" | "reader",
    shelf: Shelf,
    custom?: Responder,
    path = "/merge-requests/7",
  ) {
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = { name: role === "reader" ? "viewer" : "ada", role };
    hub.respond = custom ?? responder(shelf);
    const pageRouter = makeRouter();
    await pageRouter.push(path);
    await pageRouter.isReady();
    const Host = defineComponent({
      setup() {
        const bar = provideActionBar();
        return () => (
          <div>
            <div class="test-actions">{bar.actions.value.flatMap((render) => render())}</div>
            <div class="test-footer">
              {bar.footerCenter.value ? bar.footerCenter.value() : null}
            </div>
            {h(MergeRequestDetailView)}
          </div>
        );
      },
    });
    const wrapper = mount(Host, {
      global: { plugins: [pinia, pageRouter], stubs: { teleport: true } },
    });
    await settle();
    return { wrapper, pageRouter };
  }

  function mergeButton(wrapper: ReturnType<typeof mount>) {
    return wrapper.findAll("button").find((candidate) => candidate.text() === "Merge (squash)");
  }

  it("shows every check from one prs.mergeStatus call with the overall chip", async () => {
    const status: MergeStatusResult = {
      mergeable: true,
      checks: [...READY.checks, { id: "future_check", ok: true, detail: "server-side" }],
      conflicts: [],
      blocking: [],
    };
    const { wrapper } = await mountAs("operator", { summary: OPEN_SUMMARY, status });
    try {
      expect(hub.calls("prs.mergeStatus").map((call) => call.params)).toEqual([{ number: 7 }]);
      expect(hub.count("prs.mergeStatus")).toBe(1);
      expect(wrapper.find(".noa-merge-status .hk-status-pill-ok").exists()).toBe(true);
      expect(wrapper.find(".noa-merge-status").text()).toContain("Mergeable");

      const rows = wrapper.findAll(".noa-merge-status-check");
      expect(rows).toHaveLength(status.checks.length);
      const state = wrapper.find('.noa-merge-status-check[data-check="state_open"]');
      expect(state.attributes("data-ok")).toBe("true");
      expect(state.find(".noa-merge-status-ok").text()).toBe("✓");
      expect(state.text()).toContain("Request is open");
      expect(state.text()).toContain("open");
      const approvals = wrapper.find('.noa-merge-status-check[data-check="approvals"]');
      expect(approvals.text()).toContain("Approvals");
      expect(approvals.text()).toContain("1 of 1 approvals, 0 change requests");
      // An unknown id falls back to its raw wire id, never dropped.
      const future = wrapper.find('.noa-merge-status-check[data-check="future_check"]');
      expect(future.exists()).toBe(true);
      expect(future.text()).toContain("future_check");
      expect(future.text()).toContain("server-side");
      // A ready status leaves Merge enabled without a conflict hint.
      const merge = mergeButton(wrapper)!;
      expect(merge).toBeTruthy();
      expect(merge.attributes("disabled")).toBeUndefined();
      expect(merge.attributes("title")).toBeUndefined();
    } finally {
      wrapper.unmount();
    }
  });

  it("lists a conflicted file and disables Merge with the hint", async () => {
    const { wrapper } = await mountAs("operator", { summary: OPEN_SUMMARY, status: CONFLICT });
    try {
      expect(wrapper.find(".noa-merge-status .hk-status-pill-warn").exists()).toBe(true);
      expect(wrapper.find(".noa-merge-status").text()).toContain("Blocked");
      const conflicts = wrapper.find(".noa-merge-status-conflicts");
      expect(conflicts.text()).toContain("Conflicted files");
      expect(conflicts.text()).toContain("src/a.ts");
      const row = wrapper.find('.noa-merge-status-check[data-check="conflicts"]');
      expect(row.attributes("data-ok")).toBe("false");
      expect(row.find(".noa-merge-status-fail").text()).toBe("✗");
      expect(row.text()).toContain("merge conflict in PR #7");

      const merge = mergeButton(wrapper)!;
      expect(merge.attributes("disabled")).toBeDefined();
      expect(merge.attributes("title")).toBe("Resolve the conflicts in src/a.ts before merging.");
      await merge.trigger("click");
      await settle();
      expect(hub.count("prs.merge")).toBe(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("shows the approvals blocker from a blocked status and keeps Merge enabled", async () => {
    const { wrapper } = await mountAs("operator", {
      summary: OPEN_SUMMARY,
      status: BLOCKED_APPROVALS,
    });
    try {
      expect(wrapper.find(".noa-merge-status").text()).toContain("Blocked");
      const approvals = wrapper.find('.noa-merge-status-check[data-check="approvals"]');
      expect(approvals.attributes("data-ok")).toBe("false");
      expect(approvals.text()).toContain("needs 1 more approval");
      // Only a previewed conflict disables the action; the review summary
      // stays the gate that explains a blocked merge.
      expect(mergeButton(wrapper)!.attributes("disabled")).toBeUndefined();
    } finally {
      wrapper.unmount();
    }
  });

  it("shows the generic error copy when the status read fails, without failing the page", async () => {
    const shelf: Shelf = {
      summary: OPEN_SUMMARY,
      status: READY,
      statusError: internalRefusal("prs.mergeStatus"),
    };
    const { wrapper } = await mountAs("operator", shelf);
    try {
      // The record and the rest of the page stand.
      expect(wrapper.text()).toContain("#7 Add feature");
      expect(wrapper.text()).toContain("Ship the feature");
      expect(wrapper.text()).not.toContain("This view could not load");
      const card = wrapper.find(".noa-merge-status");
      expect(card.exists()).toBe(true);
      expect(card.text()).toContain(
        "Server error — The server reported an error while handling this request.",
      );
      expect(card.findAll(".noa-merge-status-check")).toHaveLength(0);

      // Retry re-reads and paints the checks.
      shelf.statusError = undefined;
      const retry = card.findAll("button").find((candidate) => candidate.text() === "Retry");
      expect(retry).toBeTruthy();
      await retry!.trigger("click");
      await settle();
      expect(hub.count("prs.mergeStatus")).toBe(2);
      expect(wrapper.findAll(".noa-merge-status-check").length).toBe(READY.checks.length);
      expect(wrapper.find(".noa-merge-status").text()).toContain("Mergeable");
    } finally {
      wrapper.unmount();
    }
  });

  it("a reader sees the checks read-only", async () => {
    const { wrapper } = await mountAs("reader", { summary: OPEN_SUMMARY, status: READY });
    try {
      expect(hub.count("prs.mergeStatus")).toBe(1);
      expect(wrapper.findAll(".noa-merge-status-check")).toHaveLength(READY.checks.length);
      expect(wrapper.find(".noa-merge-status .hk-status-pill-ok").exists()).toBe(true);
      expect(wrapper.find(".noa-merge-status").text()).toContain("Mergeable");
      expect(wrapper.find(".noa-merge-status").text()).toContain("Request is open");
      expect(hub.count("prs.merge")).toBe(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("re-reads the status after a successful merge", async () => {
    const shelf: Shelf = { summary: OPEN_SUMMARY, status: READY };
    let merged = false;
    const custom: Responder = (call) => {
      if (call.method === "prs.mergeStatus") {
        return merged
          ? {
              mergeable: false,
              checks: [{ id: "state_open", ok: false, detail: "PR #7 is not open (state: merged)" }],
              conflicts: [],
              blocking: ["PR #7 is not open (state: merged)"],
            }
          : READY;
      }
      if (call.method === "prs.merge") {
        merged = true;
        return { ...MR, state: "merged", merge_snapshot: "noa_merged" };
      }
      return responder(shelf)(call);
    };
    const { wrapper } = await mountAs("operator", shelf, custom);
    try {
      expect(hub.count("prs.mergeStatus")).toBe(1);
      await mergeButton(wrapper)!.trigger("click");
      await settle(6);
      expect(hub.count("prs.merge")).toBe(1);
      expect(hub.count("prs.mergeStatus")).toBe(2);
      // The request is history now: the checks card is gone instead of
      // painting "Blocked / not open" about a request that already merged.
      expect(wrapper.find(".noa-merge-status").exists()).toBe(false);
      expect(wrapper.text()).not.toContain("Blocked");
    } finally {
      wrapper.unmount();
    }
  });
  it("re-reads the checks when the merge is refused, and then blocks Merge on the conflict", async () => {
    const shelf: Shelf = { summary: OPEN_SUMMARY, status: READY };
    let statusCalls = 0;
    const base = responder(shelf);
    const custom: Responder = (call) => {
      if (call.method === "prs.mergeStatus") {
        statusCalls += 1;
        return statusCalls === 1 ? READY : CONFLICT;
      }
      if (call.method === "prs.merge") {
        throw statusRefusal(409, "merge conflict in PR #7")("prs.merge");
      }
      return base(call);
    };
    const { wrapper } = await mountAs("operator", shelf, custom);
    try {
      expect(hub.count("prs.mergeStatus")).toBe(1);
      expect(mergeButton(wrapper)!.attributes("disabled")).toBeUndefined();
      await mergeButton(wrapper)!.trigger("click");
      await settle();
      // The refusal is surfaced AND the preview re-read: the card now
      // names the conflict and Merge is disabled with the hint.
      expect(hub.count("prs.merge")).toBe(1);
      expect(hub.count("prs.mergeStatus")).toBe(2);
      const card = wrapper.find(".noa-merge-status");
      expect(card.text()).toContain("Blocked");
      expect(card.text()).toContain("src/a.ts");
      expect(mergeButton(wrapper)!.attributes("disabled")).toBeDefined();
      expect(mergeButton(wrapper)!.attributes("title")).toBe("Resolve the conflicts in src/a.ts before merging.");
    } finally {
      wrapper.unmount();
    }
  });

  it("re-reads the checks after a verdict lands on the discussion tab", async () => {
    const shelf: Shelf = { summary: OPEN_SUMMARY, status: BLOCKED_APPROVALS };
    const base = responder(shelf);
    let reviewed = false;
    const custom: Responder = (call) => {
      if (call.method === "prs.review.submit") {
        reviewed = true;
        return { author: "ada", verdict: "approved", head: "tree-1", created_us: 2 };
      }
      if (call.method === "prs.mergeStatus") return reviewed ? READY : BLOCKED_APPROVALS;
      return base(call);
    };
    const { wrapper } = await mountAs("operator", shelf, custom, "/merge-requests/7?tab=discussion");
    try {
      expect(hub.count("prs.mergeStatus")).toBe(1);
      const approve = wrapper.findAll("button").find((candidate) => candidate.text() === "Approve");
      expect(approve, "the verdict button exists on the discussion tab").toBeTruthy();
      await approve!.trigger("click");
      await settle();
      expect(hub.count("prs.review.submit")).toBe(1);
      // The verdict moved the gate: the preview re-reads (the card lives on
      // the Overview tab, so the count is what this tab can prove; the
      // Overview render from a ready status is covered by its own test).
      expect(hub.count("prs.mergeStatus")).toBe(2);
      expect(hub.count("prs.review.summary")).toBe(2);
    } finally {
      wrapper.unmount();
    }
  });

});
