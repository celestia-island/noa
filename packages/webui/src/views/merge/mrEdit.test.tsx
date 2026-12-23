import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeAll, beforeEach, describe, expect, it } from "vitest";
import { defineComponent, h, nextTick } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { provideActionBar } from "@celestia-island/hikari";

import { setRpcClientFactory } from "@/api/gateway";
import type { MergeRequestRecord } from "@/api/types";
import { installNoaI18n } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import MergeRequestDetailView from "./MergeRequestDetailView";
import { PROSE_WARM_UP_MS, warmProse } from "@/test/prose";
import {
  FakeRpcHub,
  internalRefusal,
  statusRefusal,
  type RecordedCall,
  type Responder,
} from "@/test/rpcFake";

// Slice 7d: the title and description edit on the merge request detail page,
// over the recording RPC fake -- the issue page's inline edit (slice 7c) on
// the request side. The header's Edit merge request opens ONE inline form in
// the Overview's description card, seeded from the record; prs.update carries
// ONLY the fields whose trimmed draft differs from the record, the ANSWER
// replaces it (header title and body, no second prs.get), an unchanged draft
// disables Save, a refused save keeps the form with the server's message, a
// CLOSED request is editable while a MERGED one shows no Edit, a reader sees
// no Edit either, and a same-route number change drops the draft and every
// late answer (an edit, a merge, a close) of the old request.

const MR: MergeRequestRecord = {
  number: 7,
  repo: "demo",
  title: "Add feature",
  body: "Ship the feature",
  state: "open",
  base: "main",
  head: "work",
  base_snapshot: "noa_base",
  author: "noa",
  created_by: "ada",
  created_at: 1_700_000_000,
  reviewers: [],
};

const OTHER: MergeRequestRecord = {
  ...MR,
  number: 8,
  title: "Second request",
  body: "Other body",
};

const THIRD: MergeRequestRecord = { ...MR, number: 9, title: "Third request" };

const SUMMARY = { approvals: 1, changes_requested: 0, stale: 0, required: 1, can_merge: true, blocking: [] };

const MERGE_STATUS = {
  mergeable: true,
  checks: [{ id: "state_open", ok: true, detail: "open" }],
  conflicts: [],
  blocking: [],
};

/** The English hint on a Save button whose draft equals the record. */
const UNCHANGED_HINT = "Change the title or the description to save.";

/** The server-side state the responder answers from; each test resets it. */
interface Shelf {
  records: MergeRequestRecord[];
}

function find(shelf: Shelf, number: number): MergeRequestRecord | undefined {
  return shelf.records.find((row) => row.number === number);
}

function replace(shelf: Shelf, updated: MergeRequestRecord): void {
  shelf.records = shelf.records.map((row) => (row.number === updated.number ? updated : row));
}

function responder(shelf: Shelf): Responder {
  return (call: RecordedCall) => {
    switch (call.method) {
      case "prs.get": {
        const number = (call.params as { number: number }).number;
        const record = find(shelf, number);
        if (!record) throw statusRefusal(404, `pull request #${number} not found`)(call.method);
        return { ...record };
      }
      case "prs.update": {
        const params = call.params as { number: number; title?: string; body?: string };
        const record = find(shelf, params.number);
        if (!record) throw internalRefusal("prs.update");
        // The store's rules, in its order: a merged request is immutable
        // history before any field is looked at, then trim, then refuse a
        // blank title.
        if (record.state === "merged") {
          throw statusRefusal(
            400,
            "pull request #" + record.number + " is merged — merged history is immutable and cannot be edited",
          )(call.method);
        }
        const title = params.title === undefined ? undefined : params.title.trim();
        if (title !== undefined && title.length === 0) {
          throw statusRefusal(400, "pull request title must not be empty")(call.method);
        }
        const body = params.body === undefined ? undefined : params.body.trim();
        // A field equal to the stored one is no change: the same record. The
        // answer is always a FRESH record and the shelf entry is REPLACED,
        // never mutated in place, so a page that failed to adopt the answer
        // would still show the old title.
        const changed =
          (title !== undefined && title !== record.title) ||
          (body !== undefined && body !== record.body);
        if (!changed) return { ...record };
        const updated = { ...record };
        if (title !== undefined) updated.title = title;
        if (body !== undefined) updated.body = body;
        replace(shelf, updated);
        return { ...updated };
      }
      case "prs.close":
      case "prs.merge": {
        const number = (call.params as { number: number }).number;
        const record = find(shelf, number);
        if (!record) throw internalRefusal(call.method);
        const updated = { ...record, state: call.method === "prs.close" ? "closed" : "merged" };
        replace(shelf, updated);
        return { ...updated };
      }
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
        return { milestones: [] };
      case "users.list":
        return { users: [] };
      default:
        return [];
    }
  };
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

async function mountPage(path: string, role: "operator" | "reader" = "operator") {
  const pageRouter = makeRouter();
  await pageRouter.push(path);
  await pageRouter.isReady();
  const pinia = createPinia();
  setActivePinia(pinia);
  useSessionStore().identity = { name: role === "reader" ? "viewer" : "ada", role };
  const Host = defineComponent({
    setup() {
      const bar = provideActionBar();
      return () => (
        <div>
          <div class="test-actions">{bar.actions.value.flatMap((render) => render())}</div>
          {h(MergeRequestDetailView)}
        </div>
      );
    },
  });
  const wrapper = mount(Host, {
    global: { plugins: [pinia, pageRouter], stubs: { teleport: true } },
  });
  await settle(4);
  return { wrapper, router: pageRouter };
}

function button(root: ReturnType<typeof mount>, label: string) {
  return root.findAll("button").find((candidate) => candidate.text() === label);
}

function actionButton(root: ReturnType<typeof mount>, label: string) {
  return root.findAll(".test-actions button").find((candidate) => candidate.text() === label);
}

/** Open the inline form from the header's Edit merge request. */
async function openEdit(wrapper: ReturnType<typeof mount>): Promise<void> {
  await actionButton(wrapper, "Edit merge request")!.trigger("click");
  await settle(2);
}

function titleInput(wrapper: ReturnType<typeof mount>) {
  return wrapper.find(".noa-mr-edit input");
}

function bodyInput(wrapper: ReturnType<typeof mount>) {
  return wrapper.find(".noa-mr-edit textarea");
}

/** The header's state pill: the first pill on the page, over the Overview's
 *  review chip. */
function headerPill(wrapper: ReturnType<typeof mount>) {
  return wrapper.findAll(".hk-status-pill")[0]!;
}

/** A promise the test resolves or rejects by hand (a call held in flight). */
function deferred() {
  let resolve!: () => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<void>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe("merge request detail: edit the title and description in place", () => {
  let hub: FakeRpcHub;

  // The renderer's engines load once per file (see @/test/prose); every body
  // after that lands within this suite's settle.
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

  it("opens prefilled from the record with no RPC call and sends only the changed title", async () => {
    const shelf: Shelf = { records: [MR] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("/merge-requests/7");
    try {
      const before = hub.calls().length;
      // The header cluster carries Edit merge request after Merge and Close.
      expect(actionButton(wrapper, "Merge (squash)")).toBeDefined();
      expect(actionButton(wrapper, "Close merge request")).toBeDefined();
      expect(actionButton(wrapper, "Edit merge request")).toBeDefined();
      await openEdit(wrapper);
      // Opening the form makes NO RPC call: it is seeded from the record the
      // page already holds.
      expect(hub.calls().length).toBe(before);
      expect((titleInput(wrapper).element as HTMLInputElement).value).toBe("Add feature");
      expect((bodyInput(wrapper).element as HTMLTextAreaElement).value).toBe("Ship the feature");
      expect(titleInput(wrapper).attributes("maxlength")).toBe("200");
      // The labels line stays mounted while the form is open, and the header
      // entry has nothing left to open.
      expect(wrapper.find(".noa-labels-line").exists()).toBe(true);
      expect(actionButton(wrapper, "Edit merge request")!.attributes("disabled")).toBeDefined();

      // A draft that differs only around the edges is not a change.
      await titleInput(wrapper).setValue("  Add feature  ");
      await settle(2);
      const save = button(wrapper, "Save");
      expect(save!.attributes("disabled")).toBeDefined();
      expect(save!.attributes("title")).toBe(UNCHANGED_HINT);

      await titleInput(wrapper).setValue("Add the feature");
      await settle(2);
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeUndefined();
      expect(button(wrapper, "Save")!.attributes("title")).toBeUndefined();
      await button(wrapper, "Save")!.trigger("click");
      await settle(4);
      // ONLY the changed field rides the request.
      expect(hub.calls("prs.update").map((call) => call.params)).toEqual([
        { number: 7, title: "Add the feature" },
      ]);
      // The answer replaced the record: the header follows, the form closed,
      // the description stays, and there was no second read.
      expect(wrapper.text()).toContain("#7 Add the feature");
      expect(wrapper.text()).not.toContain("#7 Add feature");
      expect(wrapper.find(".noa-mr-edit").exists()).toBe(false);
      expect(wrapper.find(".noa-prose").text()).toBe("Ship the feature");
      expect(hub.count("prs.get")).toBe(1);
      // The header entry is usable again once the form is gone.
      expect(actionButton(wrapper, "Edit merge request")!.attributes("disabled")).toBeUndefined();
    } finally {
      wrapper.unmount();
    }
  });

  it("edits the description alone, both fields together, and clears a description", async () => {
    const shelf: Shelf = { records: [MR] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("/merge-requests/7");
    try {
      // The body alone.
      await openEdit(wrapper);
      await bodyInput(wrapper).setValue("Ship it with tests");
      await settle(2);
      await button(wrapper, "Save")!.trigger("click");
      await settle(4);
      expect(hub.calls("prs.update").map((call) => call.params)).toEqual([
        { number: 7, body: "Ship it with tests" },
      ]);
      expect(wrapper.find(".noa-prose").text()).toBe("Ship it with tests");
      expect(wrapper.text()).toContain("#7 Add feature");

      // Both fields.
      await openEdit(wrapper);
      await titleInput(wrapper).setValue("Add the feature");
      await bodyInput(wrapper).setValue("Ship it with tests and docs");
      await settle(2);
      await button(wrapper, "Save")!.trigger("click");
      await settle(4);
      expect(hub.calls("prs.update").map((call) => call.params)).toEqual([
        { number: 7, body: "Ship it with tests" },
        { number: 7, title: "Add the feature", body: "Ship it with tests and docs" },
      ]);
      expect(wrapper.text()).toContain("#7 Add the feature");
      expect(wrapper.find(".noa-prose").text()).toBe("Ship it with tests and docs");

      // Clearing an existing description IS a change: an explicit empty body,
      // and the card falls back to the no-description copy.
      await openEdit(wrapper);
      await bodyInput(wrapper).setValue("");
      await settle(2);
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeUndefined();
      await button(wrapper, "Save")!.trigger("click");
      await settle(4);
      expect(hub.calls("prs.update").at(-1)!.params).toEqual({ number: 7, body: "" });
      expect(wrapper.find(".noa-prose").exists()).toBe(false);
      expect(wrapper.text()).toContain("No description was provided.");
      expect(hub.count("prs.get")).toBe(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("edits a request without a description without ever sending its empty body", async () => {
    const shelf: Shelf = { records: [{ ...MR, body: "" }] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("/merge-requests/7");
    try {
      expect(wrapper.text()).toContain("No description was provided.");
      await openEdit(wrapper);
      // The form starts from an empty textarea with nothing to save.
      expect((bodyInput(wrapper).element as HTMLTextAreaElement).value).toBe("");
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeDefined();
      // Typed, then cleared: "" against the stored "" is no change either.
      await bodyInput(wrapper).setValue("a draft");
      await settle(2);
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeUndefined();
      await bodyInput(wrapper).setValue("");
      await settle(2);
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeDefined();
      // A title change rides alone; the empty body is left out.
      await titleInput(wrapper).setValue("Add the feature");
      await settle(2);
      await button(wrapper, "Save")!.trigger("click");
      await settle(4);
      expect(hub.calls("prs.update").map((call) => call.params)).toEqual([
        { number: 7, title: "Add the feature" },
      ]);
      expect(wrapper.text()).toContain("#7 Add the feature");
      expect(wrapper.text()).toContain("No description was provided.");
      expect(hub.count("prs.get")).toBe(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps Save disabled while nothing changed and closes on Cancel without a call", async () => {
    const shelf: Shelf = { records: [MR] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("/merge-requests/7");
    try {
      await openEdit(wrapper);
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeDefined();
      expect(button(wrapper, "Save")!.attributes("title")).toBe(UNCHANGED_HINT);
      // Edited, then restored: unchanged again.
      await titleInput(wrapper).setValue("Add feature!");
      await settle(2);
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeUndefined();
      await titleInput(wrapper).setValue("Add feature");
      await settle(2);
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeDefined();
      // A description that differs only around the edges is no change either.
      await bodyInput(wrapper).setValue("  Ship the feature  ");
      await settle(2);
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeDefined();

      // Cancel drops the draft and paints the record; nothing was sent.
      await bodyInput(wrapper).setValue("a draft that must not survive");
      await settle(2);
      await button(wrapper, "Cancel")!.trigger("click");
      await settle(2);
      expect(wrapper.find(".noa-mr-edit").exists()).toBe(false);
      expect(wrapper.find(".noa-prose").text()).toBe("Ship the feature");
      expect(hub.count("prs.update")).toBe(0);
      // Reopening starts from the record, not from the dropped draft.
      await openEdit(wrapper);
      expect((bodyInput(wrapper).element as HTMLTextAreaElement).value).toBe("Ship the feature");
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps the form and the draft open with the server's message when a save is refused", async () => {
    const shelf: Shelf = { records: [MR] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("/merge-requests/7");
    try {
      await openEdit(wrapper);
      await titleInput(wrapper).setValue("   ");
      await settle(2);
      // A blank title IS a change, so Save is enabled: the server is the gate
      // and its own message is the copy.
      await button(wrapper, "Save")!.trigger("click");
      await settle(4);
      expect(hub.calls("prs.update").map((call) => call.params)).toEqual([{ number: 7, title: "" }]);
      expect(wrapper.find(".noa-mr-edit").exists()).toBe(true);
      expect(wrapper.find(".noa-mr-edit .hk-alert").text()).toContain("pull request title must not be empty");
      expect((titleInput(wrapper).element as HTMLInputElement).value).toBe("   ");
      expect(wrapper.text()).toContain("#7 Add feature");

      // The message speaks for the last attempt and stays until the next one;
      // the corrected retry goes through and closes the form.
      await titleInput(wrapper).setValue("Add the feature");
      await settle(2);
      expect(wrapper.find(".noa-mr-edit .hk-alert").exists()).toBe(true);
      await button(wrapper, "Save")!.trigger("click");
      await settle(4);
      expect(hub.calls("prs.update").map((call) => call.params)).toEqual([
        { number: 7, title: "" },
        { number: 7, title: "Add the feature" },
      ]);
      expect(wrapper.find(".noa-mr-edit").exists()).toBe(false);
      expect(wrapper.find(".hk-alert-error").exists()).toBe(false);
      expect(wrapper.text()).toContain("#7 Add the feature");
      expect(hub.count("prs.get")).toBe(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps the form with the server's message when the request was merged meanwhile", async () => {
    // The page shows an open request; the server merged it under the reader
    // and now refuses the edit as immutable history. The draft stays.
    const shelf: Shelf = { records: [MR] };
    const base = responder(shelf);
    hub.respond = (call) => {
      if (call.method === "prs.update") {
        replace(shelf, { ...MR, state: "merged", merge_snapshot: "noa_merged" });
      }
      return base(call);
    };
    const { wrapper } = await mountPage("/merge-requests/7");
    try {
      await openEdit(wrapper);
      await titleInput(wrapper).setValue("Add the feature");
      await settle(2);
      await button(wrapper, "Save")!.trigger("click");
      await settle(4);
      expect(hub.count("prs.update")).toBe(1);
      expect(wrapper.find(".noa-mr-edit").exists()).toBe(true);
      expect(wrapper.find(".noa-mr-edit .hk-alert").text()).toContain(
        "merged history is immutable and cannot be edited",
      );
      expect((titleInput(wrapper).element as HTMLInputElement).value).toBe("Add the feature");
      // The page's record is what it last read (still open): only the server
      // moved on, and the answer it refused to give is not adopted.
      expect(wrapper.text()).toContain("#7 Add feature");
    } finally {
      wrapper.unmount();
    }
  });

  it("shows Edit on a closed request without Merge or Close, and saves the edit", async () => {
    const shelf: Shelf = { records: [{ ...MR, state: "closed" }] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("/merge-requests/7");
    try {
      // A closed request is immutable history for merge / close, but not for
      // a typo fix: the edit moves no state.
      expect(actionButton(wrapper, "Merge (squash)")).toBeUndefined();
      expect(actionButton(wrapper, "Close merge request")).toBeUndefined();
      await openEdit(wrapper);
      expect(wrapper.find(".noa-mr-edit").exists()).toBe(true);
      await titleInput(wrapper).setValue("Add the feature, revised");
      await settle(2);
      await button(wrapper, "Save")!.trigger("click");
      await settle(4);
      expect(hub.calls("prs.update").map((call) => call.params)).toEqual([
        { number: 7, title: "Add the feature, revised" },
      ]);
      expect(wrapper.text()).toContain("#7 Add the feature, revised");
      // The edit moves no state: the pill still says closed.
      expect(headerPill(wrapper).text()).toContain("Closed");
      expect(hub.count("prs.get")).toBe(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("shows no Edit on a merged request", async () => {
    const shelf: Shelf = { records: [{ ...MR, state: "merged", merge_snapshot: "noa_merged" }] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("/merge-requests/7");
    try {
      expect(wrapper.text()).toContain("Add feature");
      // Merged history is immutable: the server refuses the edit, so the
      // affordance is not offered in the first place.
      expect(actionButton(wrapper, "Edit merge request")).toBeUndefined();
      expect(actionButton(wrapper, "Merge (squash)")).toBeUndefined();
      expect(actionButton(wrapper, "Close merge request")).toBeUndefined();
      expect(wrapper.find(".noa-mr-edit").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("drops an unsaved edit draft on a same-route number change", async () => {
    const shelf: Shelf = { records: [MR, OTHER] };
    hub.respond = responder(shelf);
    const { wrapper, router } = await mountPage("/merge-requests/7");
    try {
      await openEdit(wrapper);
      await titleInput(wrapper).setValue("A draft for #7");
      await settle(2);
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeUndefined();

      void router.push("/merge-requests/8");
      await settle(5);
      // The form, the draft and its enabled Save are gone with the old
      // request; nothing was sent on the way out.
      expect(wrapper.find(".noa-mr-edit").exists()).toBe(false);
      expect(wrapper.text()).toContain("#8 Second request");
      expect(hub.count("prs.update")).toBe(0);

      // The next request's form opens from ITS record, not from the draft.
      const edit = actionButton(wrapper, "Edit merge request");
      expect(edit!.attributes("disabled")).toBeUndefined();
      await edit!.trigger("click");
      await settle(2);
      expect((titleInput(wrapper).element as HTMLInputElement).value).toBe("Second request");
      expect((bodyInput(wrapper).element as HTMLTextAreaElement).value).toBe("Other body");
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeDefined();
    } finally {
      wrapper.unmount();
    }
  });

  it("does not adopt a save that answers after the page moved to another request", async () => {
    const shelf: Shelf = { records: [MR, OTHER] };
    const base = responder(shelf);
    const held = deferred();
    hub.respond = async (call) => {
      if (call.method === "prs.update") await held.promise;
      return base(call);
    };
    const { wrapper, router } = await mountPage("/merge-requests/7");
    try {
      await openEdit(wrapper);
      await titleInput(wrapper).setValue("A late title for #7");
      await settle(2);
      await button(wrapper, "Save")!.trigger("click");
      await settle(2);
      expect(hub.count("prs.update")).toBe(1);

      // The page moves on while the save is still in flight.
      void router.push("/merge-requests/8");
      await settle(5);
      expect(wrapper.text()).toContain("#8 Second request");
      held.resolve();
      await settle(5);
      // The late answer describes #7: it must not replace #8's record, and
      // the header's Edit merge request is usable again once it lands.
      expect(wrapper.text()).toContain("#8 Second request");
      expect(wrapper.text()).not.toContain("A late title for #7");
      expect(wrapper.find(".noa-mr-edit").exists()).toBe(false);
      expect(actionButton(wrapper, "Edit merge request")!.attributes("disabled")).toBeUndefined();
      expect(hub.count("prs.get")).toBe(2);
    } finally {
      wrapper.unmount();
    }
  });

  it("shows no error from a save that is refused after a same-route change", async () => {
    const shelf: Shelf = { records: [MR, OTHER] };
    const base = responder(shelf);
    const held = deferred();
    hub.respond = async (call) => {
      if (call.method === "prs.update") {
        await held.promise;
        throw statusRefusal(400, "title refused for #7")(call.method);
      }
      return base(call);
    };
    const { wrapper, router } = await mountPage("/merge-requests/7");
    try {
      await openEdit(wrapper);
      await titleInput(wrapper).setValue("A refused title for #7");
      await settle(2);
      await button(wrapper, "Save")!.trigger("click");
      await settle(2);

      void router.push("/merge-requests/8");
      await settle(5);
      expect(wrapper.text()).toContain("#8 Second request");
      held.reject(new Error("refused"));
      await settle(5);
      // The refusal is about #7: #8 shows neither the form nor the message.
      expect(wrapper.text()).not.toContain("title refused for #7");
      expect(wrapper.find(".hk-alert-error").exists()).toBe(false);
      expect(wrapper.find(".noa-mr-edit").exists()).toBe(false);
      expect(actionButton(wrapper, "Edit merge request")!.attributes("disabled")).toBeUndefined();
      expect(hub.count("prs.get")).toBe(2);
    } finally {
      wrapper.unmount();
    }
  });

  it("drops a late merge answer and a late close refusal after a same-route number change", async () => {
    const shelf: Shelf = { records: [MR, OTHER, THIRD] };
    const base = responder(shelf);
    const mergeHeld = deferred();
    const closeHeld = deferred();
    hub.respond = async (call) => {
      if (call.method === "prs.merge") {
        await mergeHeld.promise;
        return base(call);
      }
      if (call.method === "prs.close") {
        await closeHeld.promise;
        throw statusRefusal(409, "close refused for #7")(call.method);
      }
      return base(call);
    };
    const { wrapper, router } = await mountPage("/merge-requests/7");
    try {
      // Merge #7 and, while that is in flight, the page moves to #8.
      await actionButton(wrapper, "Merge (squash)")!.trigger("click");
      await settle(2);
      expect(hub.count("prs.merge")).toBe(1);
      void router.push("/merge-requests/8");
      await settle(5);
      expect(wrapper.text()).toContain("#8 Second request");
      mergeHeld.resolve();
      await settle(5);
      // The late answer describes #7 (now merged on the server) and must not
      // land on #8: its header still shows the open request with its actions.
      expect(wrapper.text()).toContain("#8 Second request");
      expect(headerPill(wrapper).text()).toContain("Open");
      expect(actionButton(wrapper, "Merge (squash)")!.attributes("disabled")).toBeUndefined();
      expect(actionButton(wrapper, "Close merge request")).toBeDefined();

      // A late close refusal is dropped the same way: close #8 (held), move
      // on to #9 while it is in flight, then let the refusal land.
      await actionButton(wrapper, "Close merge request")!.trigger("click");
      await settle(2);
      expect(hub.calls("prs.close").at(-1)!.params).toEqual({ number: 8 });
      void router.push("/merge-requests/9");
      await settle(5);
      expect(wrapper.text()).toContain("#9 Third request");
      closeHeld.reject(new Error("refused"));
      await settle(5);
      expect(wrapper.text()).toContain("#9 Third request");
      expect(wrapper.text()).not.toContain("close refused");
      expect(wrapper.find(".hk-alert-error").exists()).toBe(false);
      expect(actionButton(wrapper, "Close merge request")!.attributes("disabled")).toBeUndefined();
      expect(hub.count("prs.get")).toBe(3);
    } finally {
      wrapper.unmount();
    }
  });

  it("shows no Edit to a reader", async () => {
    const shelf: Shelf = { records: [MR, { ...MR, number: 8, state: "closed" }] };
    hub.respond = responder(shelf);
    const open = await mountPage("/merge-requests/7", "reader");
    try {
      expect(open.wrapper.text()).toContain("Add feature");
      expect(actionButton(open.wrapper, "Edit merge request")).toBeUndefined();
      expect(open.wrapper.find(".noa-mr-edit").exists()).toBe(false);
      expect(open.wrapper.find(".noa-prose").text()).toBe("Ship the feature");
    } finally {
      open.wrapper.unmount();
    }
    // A closed request shows the Edit to a writer and nothing to a reader.
    const closed = await mountPage("/merge-requests/8", "reader");
    try {
      expect(closed.wrapper.text()).toContain("Add feature");
      expect(actionButton(closed.wrapper, "Edit merge request")).toBeUndefined();
      expect(closed.wrapper.find(".noa-mr-edit").exists()).toBe(false);
    } finally {
      closed.wrapper.unmount();
    }
  });

  it("reads the review summary and the merge checks once per request on a same-route change", async () => {
    const shelf: Shelf = { records: [MR, OTHER] };
    hub.respond = responder(shelf);
    const { wrapper, router } = await mountPage("/merge-requests/7");
    try {
      // One load of #7: one summary and one checks read, driven by the
      // record arriving -- not by a second reload from the route watcher.
      expect(hub.count("prs.review.summary")).toBe(1);
      expect(hub.count("prs.mergeStatus")).toBe(1);

      void router.push("/merge-requests/8");
      await settle(5);
      expect(wrapper.text()).toContain("#8 Second request");
      // Exactly one more of each for #8: both read the record that is on
      // screen, once. (Two reloads per navigation doubled the reads and
      // made the review chip arrive one round trip late.)
      expect(hub.calls("prs.review.summary").map((call) => call.params)).toEqual([
        { number: 7 },
        { number: 8 },
      ]);
      expect(hub.calls("prs.mergeStatus").map((call) => call.params)).toEqual([
        { number: 7 },
        { number: 8 },
      ]);
    } finally {
      wrapper.unmount();
    }
  });
});
