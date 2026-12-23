import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeAll, beforeEach, describe, expect, it } from "vitest";
import { defineComponent, h, nextTick } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { formatDateTime, provideActionBar } from "@celestia-island/hikari";

import { setRpcClientFactory } from "@/api/gateway";
import type { IssueComment, IssueRecord, LabelRecord } from "@/bindings";
import { installNoaI18n } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import { PROSE_WARM_UP_MS, warmProse } from "@/test/prose";
import {
  FakeRpcHub,
  internalRefusal,
  statusRefusal,
  type RecordedCall,
  type Responder,
} from "@/test/rpcFake";
import IssueDetailView from "./IssueDetailView";
import IssuesView from "./IssuesView";

// The issue tracker (slice 4e) over the recording RPC fake:
//   * the list page renders the HkTable rows (#N links + project/state/author/
//     updated), its header state filter drives ?state= into issues.list, the
//     create dialog calls issues.create and navigates to the new issue,
//   * the detail page renders the header, body, labels and comments, posts a
//     comment and appends the ANSWER (no re-read), flips the state pill from
//     the Close/Reopen answer, saves labels through issues.labels.set,
//   * the header's Edit issue opens ONE inline form over the title and
//     description: issues.update carries only the fields whose trimmed draft
//     differs from the record, the ANSWER replaces it (header title and
//     updated stamp, no re-read), an unchanged draft disables Save, a
//     refused save keeps the form with the server's message, and leaving
//     the issue drops the draft,
//   * a reader sees none of the write affordances (create / Close / Edit /
//     composer), while the read side stays rendered.

const BUG: LabelRecord = { name: "bug", color: "#dc2626", description: "Something is broken" };
const DOCS: LabelRecord = { name: "docs", color: "#059669" };
const UI: LabelRecord = { name: "ui", color: "#7c3aed" };

const OPEN_ISSUE: IssueRecord = {
  number: 1,
  project: "demo",
  title: "First bug",
  body: "Something is wrong",
  author: "ada",
  state: "open",
  created_us: 1_700_000_000_000_000,
  updated_us: 1_700_000_100_000_000,
};

const CLOSED_ISSUE: IssueRecord = {
  number: 2,
  project: "other",
  title: "Second task",
  body: "",
  author: "bob",
  state: "closed",
  created_us: 1_700_000_200_000_000,
  updated_us: 1_700_000_300_000_000,
};

const COMMENT: IssueComment = {
  seq: 1,
  author: "bob",
  body: "First comment",
  created_us: 1_700_000_400_000_000,
};

const ISSUE7: IssueRecord = {
  number: 7,
  project: "demo",
  title: "Add feature",
  body: "Ship the feature",
  author: "ada",
  state: "open",
  created_us: 1_700_000_000_000_000,
  updated_us: 1_700_000_100_000_000,
};

/** What the fake's issues.update adds to updated_us on a REAL change (1 day). */
const EDIT_BUMP_US = 86_400_000_000;

/** The English hint on a Save button whose draft equals the record. */
const UNCHANGED_HINT = "Change the title or the description to save.";

interface Shelf {
  issues: IssueRecord[];
  catalog: LabelRecord[];
  attached: LabelRecord[];
  comments: IssueComment[];
}

function responder(shelf: Shelf): Responder {
  return (call: RecordedCall) => {
    switch (call.method) {
      case "issues.list": {
        const params = call.params as { project?: string; state?: string };
        const issues = shelf.issues
          .filter((issue) => !params.state || issue.state === params.state)
          .filter((issue) => !params.project || issue.project === params.project)
          .slice()
          .sort((a, b) => a.number - b.number);
        return { issues, truncated: false };
      }
      case "issues.get": {
        const number = (call.params as { number: number }).number;
        const issue = shelf.issues.find((record) => record.number === number);
        if (!issue) throw internalRefusal("issues.get");
        return { issue, labels: shelf.attached, comments: shelf.comments };
      }
      case "issues.create": {
        const params = call.params as { project: string; title: string; body: string };
        const created: IssueRecord = {
          number: Math.max(0, ...shelf.issues.map((issue) => issue.number)) + 1,
          project: params.project,
          title: params.title,
          body: params.body,
          author: "ada",
          state: "open",
          created_us: 1_700_000_500_000_000,
          updated_us: 1_700_000_500_000_000,
        };
        shelf.issues = [...shelf.issues, created];
        return created;
      }
      case "issues.comments.create": {
        const params = call.params as { number: number; body: string };
        const comment: IssueComment = {
          seq: shelf.comments.length + 1,
          author: "ada",
          body: params.body,
          created_us: 1_700_000_600_000_000,
        };
        shelf.comments = [...shelf.comments, comment];
        return comment;
      }
      case "issues.update": {
        const params = call.params as { number: number; title?: string; body?: string };
        const issue = shelf.issues.find((record) => record.number === params.number);
        if (!issue) throw internalRefusal("issues.update");
        // The store's canonicalizers: trim, refuse a blank title.
        const title = params.title === undefined ? undefined : params.title.trim();
        if (title !== undefined && title.length === 0) {
          throw statusRefusal(400, "issue title must not be empty")(call.method);
        }
        const body = params.body === undefined ? undefined : params.body.trim();
        // A field equal to the stored one is no change: the same record, no
        // bump. The answer is a FRESH record and the shelf entry is REPLACED,
        // never mutated in place, so a page that failed to adopt the answer
        // would still show the old title.
        const changed =
          (title !== undefined && title !== issue.title) ||
          (body !== undefined && body !== issue.body);
        if (!changed) return { ...issue };
        const updated: IssueRecord = {
          ...issue,
          updated_us: issue.updated_us + EDIT_BUMP_US,
        };
        if (title !== undefined) updated.title = title;
        if (body !== undefined) updated.body = body;
        shelf.issues = shelf.issues.map((record) =>
          record.number === params.number ? updated : record,
        );
        return { ...updated };
      }
      case "issues.close":
      case "issues.reopen": {
        const number = (call.params as { number: number }).number;
        const issue = shelf.issues.find((record) => record.number === number);
        if (!issue) throw internalRefusal(call.method);
        // The real server answers a fresh record; never mutate in place, so
        // a test can tell adoption from a shared reference.
        const updated: IssueRecord = {
          ...issue,
          state: call.method === "issues.close" ? "closed" : "open",
          updated_us: issue.updated_us + 1000,
        };
        shelf.issues = shelf.issues.map((row) => (row.number === number ? updated : row));
        return updated;
      }
      case "issues.labels.set": {
        const params = call.params as { number: number; labels: string[] };
        shelf.attached = shelf.catalog
          .filter((label) => params.labels.includes(label.name))
          .slice()
          .sort((a, b) => a.name.localeCompare(b.name));
        return { labels: shelf.attached };
      }
      case "labels.list":
        return { labels: shelf.catalog };
      default:
        return [];
    }
  };
}

function makeRouter(): Router {
  return createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: "/issues", component: { render: () => null } },
      { path: "/issues/:number", component: { render: () => null } },
    ],
  });
}

async function settle(times = 4): Promise<void> {
  for (let index = 0; index < times; index += 1) {
    await flushPromises();
    await nextTick();
  }
}

async function mountPage(
  page: typeof IssuesView | typeof IssueDetailView,
  path: string,
  role: "operator" | "reader" = "operator",
) {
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
          {h(page)}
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

function labelsBadges(wrapper: ReturnType<typeof mount>): string[] {
  return wrapper.findAll(".noa-issue-labels-badges .hk-badge").map((badge) => badge.text());
}

async function pickFilter(wrapper: ReturnType<typeof mount>, label: string): Promise<void> {
  await wrapper.find(".test-actions .hk-popup-select-trigger").trigger("click");
  await settle(2);
  const scope = wrapper.find(".test-actions").element as HTMLElement;
  const option = [...scope.querySelectorAll<HTMLElement>(".hk-popup-select-item")].find(
    (el) => el.textContent?.trim() === label,
  );
  expect(option, `filter option \"${label}\" mounted`).toBeTruthy();
  option!.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  await new Promise((resolve) => setTimeout(resolve, 60));
  await settle(4);
}

describe("issue tracker", () => {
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

  it("lists issues, drives ?state= from the header filter and creates a new issue", async () => {
    const shelf: Shelf = {
      issues: [OPEN_ISSUE, CLOSED_ISSUE],
      catalog: [],
      attached: [],
      comments: [],
    };
    hub.respond = responder(shelf);
    const { wrapper, router } = await mountPage(IssuesView, "/issues");
    try {
      expect(hub.count("issues.list")).toBe(1);
      expect(hub.calls("issues.list").map((call) => call.params)).toEqual([{}]);
      expect(wrapper.text()).toContain("#1");
      expect(wrapper.text()).toContain("First bug");
      expect(wrapper.text()).toContain("demo");
      expect(wrapper.text()).toContain("#2");
      expect(wrapper.text()).toContain("Second task");
      expect(wrapper.text()).toContain("other");
      const pills = wrapper.findAll(".hk-status-pill-label").map((pill) => pill.text());
      expect(pills).toEqual(["Open", "Closed"]);
      const links = wrapper.findAll("a.noa-link");
      expect(links[0]!.attributes("href") ?? "").toContain("/issues/1");
      // The filter select is the header's filter slot and shows All by default.
      expect(wrapper.find(".test-actions .hk-popup-select-value").text()).toBe("All");

      // Picking Open drives ?state=open into the query and issues.list.
      await pickFilter(wrapper, "Open");
      expect(router.currentRoute.value.query["state"]).toBe("open");
      expect(hub.calls("issues.list").at(-1)!.params).toEqual({ state: "open" });
      expect(wrapper.text()).toContain("First bug");
      expect(wrapper.text()).not.toContain("Second task");

      // Create: the shell's create action opens the page's dialog.
      const createButton = actionButton(wrapper, "New issue");
      expect(createButton, "create action registered").toBeDefined();
      await createButton!.trigger("click");
      await settle(2);
      const inputs = wrapper.findAll(".noa-issue-form input");
      expect(inputs).toHaveLength(2);
      await inputs[0]!.setValue("demo");
      await inputs[1]!.setValue("New bug");
      await wrapper.find(".noa-issue-form textarea").setValue("Details of the bug");
      await settle(2);
      const submit = wrapper
        .findAll(".hk-modal-footer button")
        .find((candidate) => candidate.text() === "Create issue");
      expect(submit).toBeDefined();
      await submit!.trigger("click");
      await settle(4);
      expect(hub.calls("issues.create").map((call) => call.params)).toEqual([
        { project: "demo", title: "New bug", body: "Details of the bug" },
      ]);
      // The list reloaded and the page navigated to the new issue's detail.
      expect(hub.count("issues.list")).toBeGreaterThanOrEqual(2);
      expect(router.currentRoute.value.fullPath).toBe("/issues/3");
    } finally {
      wrapper.unmount();
    }
  });

  it("shows the empty state and surfaces a failed list read through PageState", async () => {
    hub.respond = responder({ issues: [], catalog: [], attached: [], comments: [] });
    const empty = await mountPage(IssuesView, "/issues");
    try {
      expect(empty.wrapper.text()).toContain("No issues yet");
      expect(empty.wrapper.text()).toContain(
        "Open an issue to track a bug or a task on this server.",
      );
      expect(empty.wrapper.find(".hk-table-row").exists()).toBe(false);
    } finally {
      empty.wrapper.unmount();
    }
    hub.respond = (call) => {
      if (call.method === "issues.list") throw internalRefusal("issues.list");
      return [];
    };
    const failed = await mountPage(IssuesView, "/issues");
    try {
      expect(failed.wrapper.text()).toContain("Server error");
    } finally {
      failed.wrapper.unmount();
    }
  });

  it("renders the detail body, labels and comments and appends a posted comment", async () => {
    const shelf: Shelf = {
      issues: [ISSUE7],
      catalog: [BUG, DOCS],
      attached: [BUG],
      comments: [COMMENT],
    };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage(IssueDetailView, "/issues/7");
    try {
      expect(hub.count("issues.get")).toBe(1);
      expect(wrapper.text()).toContain("#7 Add feature");
      expect(wrapper.text()).toContain("Open");
      expect(wrapper.text()).toContain("Ship the feature");
      expect(labelsBadges(wrapper)).toEqual(["bug"]);
      expect(wrapper.findAll(".noa-issue-comment")).toHaveLength(1);
      expect(wrapper.text()).toContain("bob");
      expect(wrapper.text()).toContain("First comment");

      const textarea = wrapper.find(".noa-issue-composer textarea");
      expect(textarea.exists()).toBe(true);
      await textarea.setValue("Looks good");
      await settle(2);
      await button(wrapper, "Comment")!.trigger("click");
      await settle(4);
      expect(hub.calls("issues.comments.create").map((call) => call.params)).toEqual([
        { number: 7, body: "Looks good" },
      ]);
      // Appended from the answer: no second issues.get read.
      expect(hub.count("issues.get")).toBe(1);
      expect(wrapper.findAll(".noa-issue-comment")).toHaveLength(2);
      expect(wrapper.text()).toContain("Looks good");
      expect((wrapper.find(".noa-issue-composer textarea").element as HTMLTextAreaElement).value).toBe("");
    } finally {
      wrapper.unmount();
    }
  });

  it("closes and reopens an issue, flipping the pill from each answer", async () => {
    const shelf: Shelf = { issues: [ISSUE7], catalog: [], attached: [], comments: [] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage(IssueDetailView, "/issues/7");
    try {
      expect(wrapper.find(".hk-status-pill-label").text()).toBe("Open");
      const close = actionButton(wrapper, "Close issue");
      expect(close).toBeDefined();
      await close!.trigger("click");
      await settle(4);
      expect(hub.calls("issues.close").map((call) => call.params)).toEqual([{ number: 7 }]);
      expect(wrapper.find(".hk-status-pill-label").text()).toBe("Closed");
      expect(hub.count("issues.get")).toBe(1);
      const reopen = actionButton(wrapper, "Reopen issue");
      expect(reopen).toBeDefined();
      await reopen!.trigger("click");
      await settle(4);
      expect(hub.calls("issues.reopen").map((call) => call.params)).toEqual([{ number: 7 }]);
      expect(wrapper.find(".hk-status-pill-label").text()).toBe("Open");
      expect(actionButton(wrapper, "Close issue")).toBeDefined();
      expect(hub.count("issues.get")).toBe(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("edits labels through the catalog checklist and repaints from the answer", async () => {
    const shelf: Shelf = {
      issues: [ISSUE7],
      catalog: [BUG, DOCS, UI],
      attached: [BUG],
      comments: [],
    };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage(IssueDetailView, "/issues/7");
    try {
      expect(labelsBadges(wrapper)).toEqual(["bug"]);
      // The catalog is read only when the editor opens.
      expect(hub.count("labels.list")).toBe(0);
      await button(wrapper, "Edit")!.trigger("click");
      await settle(4);
      expect(hub.count("labels.list")).toBe(1);
      // Opening re-reads the issue too so the checklist is seeded fresh.
      expect(hub.count("issues.get")).toBe(2);
      const options = wrapper.findAll(".noa-issue-label-option");
      expect(options.map((option) => option.attributes("data-label"))).toEqual(["bug", "docs", "ui"]);
      const boxes = wrapper.findAll(".noa-issue-label-option input[type=checkbox]");
      expect(boxes.map((box) => (box.element as HTMLInputElement).checked)).toEqual([true, false, false]);
      await boxes[1]!.setValue(true);
      await settle(2);
      await button(wrapper, "Save labels")!.trigger("click");
      await settle(4);
      expect(hub.calls("issues.labels.set").map((call) => call.params)).toEqual([
        { number: 7, labels: ["bug", "docs"] },
      ]);
      // The badges adopted the answer; no second issues.get.
      expect(labelsBadges(wrapper)).toEqual(["bug", "docs"]);
      expect(hub.count("issues.get")).toBe(2);
    } finally {
      wrapper.unmount();
    }
  });

  it("edits the title in place, sending only the changed field and adopting the answer", async () => {
    const shelf: Shelf = {
      issues: [ISSUE7],
      catalog: [BUG],
      attached: [BUG],
      comments: [COMMENT],
    };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage(IssueDetailView, "/issues/7");
    try {
      const before = hub.calls().length;
      // The header cluster carries Edit issue beside Close issue. Opening the
      // form makes NO RPC call: it is seeded from the record the page holds.
      expect(actionButton(wrapper, "Close issue")).toBeDefined();
      const edit = actionButton(wrapper, "Edit issue");
      expect(edit).toBeDefined();
      await edit!.trigger("click");
      await settle(2);
      expect(hub.calls().length).toBe(before);
      expect((wrapper.find(".noa-issue-edit input").element as HTMLInputElement).value).toBe(
        "Add feature",
      );
      expect(
        (wrapper.find(".noa-issue-edit textarea").element as HTMLTextAreaElement).value,
      ).toBe("Ship the feature");
      expect(wrapper.find(".noa-issue-edit input").attributes("maxlength")).toBe("200");
      // The labels line and the composer stay mounted while the form is open,
      // and the header entry has nothing left to open.
      expect(labelsBadges(wrapper)).toEqual(["bug"]);
      expect(wrapper.find(".noa-issue-composer textarea").exists()).toBe(true);
      expect(actionButton(wrapper, "Edit issue")!.attributes("disabled")).toBeDefined();

      // A draft that differs only around the edges is not a change.
      await wrapper.find(".noa-issue-edit input").setValue("  Add feature  ");
      await settle(2);
      const save = button(wrapper, "Save");
      expect(save!.attributes("disabled")).toBeDefined();
      expect(save!.attributes("title")).toBe(UNCHANGED_HINT);

      await wrapper.find(".noa-issue-edit input").setValue("Add the feature");
      await settle(2);
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeUndefined();
      expect(button(wrapper, "Save")!.attributes("title")).toBeUndefined();
      await button(wrapper, "Save")!.trigger("click");
      await settle(4);
      // ONLY the changed field rides the request.
      expect(hub.calls("issues.update").map((call) => call.params)).toEqual([
        { number: 7, title: "Add the feature" },
      ]);
      // The answer replaced the record: the header follows, the form closed,
      // the body stays, the server's updated_us is what the metadata shows,
      // and there was no second read.
      expect(wrapper.text()).toContain("#7 Add the feature");
      expect(wrapper.text()).not.toContain("#7 Add feature");
      expect(wrapper.find(".noa-issue-edit").exists()).toBe(false);
      expect(wrapper.find(".noa-prose").text()).toBe("Ship the feature");
      expect(wrapper.find(".noa-facts").text()).toContain(
        formatDateTime((ISSUE7.updated_us + EDIT_BUMP_US) / 1000),
      );
      expect(hub.count("issues.get")).toBe(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("edits the description alone, both fields together, and clears a description", async () => {
    const shelf: Shelf = { issues: [ISSUE7], catalog: [], attached: [], comments: [] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage(IssueDetailView, "/issues/7");
    try {
      // The body alone.
      await actionButton(wrapper, "Edit issue")!.trigger("click");
      await settle(2);
      await wrapper.find(".noa-issue-edit textarea").setValue("Ship it with tests");
      await settle(2);
      await button(wrapper, "Save")!.trigger("click");
      await settle(4);
      expect(hub.calls("issues.update").map((call) => call.params)).toEqual([
        { number: 7, body: "Ship it with tests" },
      ]);
      expect(wrapper.find(".noa-prose").text()).toBe("Ship it with tests");
      expect(wrapper.text()).toContain("#7 Add feature");

      // Both fields.
      await actionButton(wrapper, "Edit issue")!.trigger("click");
      await settle(2);
      await wrapper.find(".noa-issue-edit input").setValue("Add the feature");
      await wrapper.find(".noa-issue-edit textarea").setValue("Ship it with tests and docs");
      await settle(2);
      await button(wrapper, "Save")!.trigger("click");
      await settle(4);
      expect(hub.calls("issues.update").map((call) => call.params)).toEqual([
        { number: 7, body: "Ship it with tests" },
        { number: 7, title: "Add the feature", body: "Ship it with tests and docs" },
      ]);
      expect(wrapper.text()).toContain("#7 Add the feature");
      expect(wrapper.find(".noa-prose").text()).toBe("Ship it with tests and docs");

      // Clearing an existing description IS a change: an explicit empty body.
      await actionButton(wrapper, "Edit issue")!.trigger("click");
      await settle(2);
      await wrapper.find(".noa-issue-edit textarea").setValue("");
      await settle(2);
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeUndefined();
      await button(wrapper, "Save")!.trigger("click");
      await settle(4);
      expect(hub.calls("issues.update").at(-1)!.params).toEqual({ number: 7, body: "" });
      expect(wrapper.find(".noa-prose").exists()).toBe(false);
      expect(wrapper.text()).toContain("No description was provided.");
      expect(hub.count("issues.get")).toBe(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("edits an issue without a description without ever sending its empty body", async () => {
    const shelf: Shelf = { issues: [CLOSED_ISSUE], catalog: [], attached: [], comments: [] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage(IssueDetailView, "/issues/2");
    try {
      expect(wrapper.text()).toContain("No description was provided.");
      await actionButton(wrapper, "Edit issue")!.trigger("click");
      await settle(2);
      // The form starts from an empty textarea with nothing to save.
      const textarea = wrapper.find(".noa-issue-edit textarea");
      expect((textarea.element as HTMLTextAreaElement).value).toBe("");
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeDefined();
      // Typed, then cleared: "" against the stored "" is no change either.
      await textarea.setValue("a draft");
      await settle(2);
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeUndefined();
      await textarea.setValue("");
      await settle(2);
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeDefined();
      // A title change rides alone; the empty body is left out.
      await wrapper.find(".noa-issue-edit input").setValue("Second task, revised");
      await settle(2);
      await button(wrapper, "Save")!.trigger("click");
      await settle(4);
      expect(hub.calls("issues.update").map((call) => call.params)).toEqual([
        { number: 2, title: "Second task, revised" },
      ]);
      expect(wrapper.text()).toContain("#2 Second task, revised");
      expect(wrapper.text()).toContain("No description was provided.");
      expect(hub.count("issues.get")).toBe(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps Save disabled while nothing changed and closes on Cancel without a call", async () => {
    const shelf: Shelf = { issues: [ISSUE7], catalog: [], attached: [], comments: [] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage(IssueDetailView, "/issues/7");
    try {
      await actionButton(wrapper, "Edit issue")!.trigger("click");
      await settle(2);
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeDefined();
      expect(button(wrapper, "Save")!.attributes("title")).toBe(UNCHANGED_HINT);
      // Edited, then restored: unchanged again.
      await wrapper.find(".noa-issue-edit input").setValue("Add feature!");
      await settle(2);
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeUndefined();
      await wrapper.find(".noa-issue-edit input").setValue("Add feature");
      await settle(2);
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeDefined();
      // A description that differs only around the edges is no change either.
      await wrapper.find(".noa-issue-edit textarea").setValue("  Ship the feature  ");
      await settle(2);
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeDefined();

      // Cancel drops the draft and paints the record; nothing was sent.
      await wrapper.find(".noa-issue-edit textarea").setValue("a draft that must not survive");
      await settle(2);
      await button(wrapper, "Cancel")!.trigger("click");
      await settle(2);
      expect(wrapper.find(".noa-issue-edit").exists()).toBe(false);
      expect(wrapper.find(".noa-prose").text()).toBe("Ship the feature");
      expect(hub.count("issues.update")).toBe(0);
      // Reopening starts from the record, not from the dropped draft.
      await actionButton(wrapper, "Edit issue")!.trigger("click");
      await settle(2);
      expect(
        (wrapper.find(".noa-issue-edit textarea").element as HTMLTextAreaElement).value,
      ).toBe("Ship the feature");
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps the form and the draft open with the server's message when a save is refused", async () => {
    const shelf: Shelf = { issues: [ISSUE7], catalog: [], attached: [], comments: [] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage(IssueDetailView, "/issues/7");
    try {
      await actionButton(wrapper, "Edit issue")!.trigger("click");
      await settle(2);
      await wrapper.find(".noa-issue-edit input").setValue("   ");
      await settle(2);
      // A blank title IS a change, so Save is enabled: the server is the gate
      // and its own message is the copy.
      await button(wrapper, "Save")!.trigger("click");
      await settle(4);
      expect(hub.calls("issues.update").map((call) => call.params)).toEqual([
        { number: 7, title: "" },
      ]);
      expect(wrapper.find(".noa-issue-edit").exists()).toBe(true);
      expect(wrapper.find(".noa-issue-edit .hk-alert").text()).toContain(
        "issue title must not be empty",
      );
      expect(
        (wrapper.find(".noa-issue-edit input").element as HTMLInputElement).value,
      ).toBe("   ");
      expect(wrapper.text()).toContain("#7 Add feature");

      // The message speaks for the last attempt and stays until the next one
      // (the milestone editor's rule); the corrected retry goes through and
      // closes the form.
      await wrapper.find(".noa-issue-edit input").setValue("Add the feature");
      await settle(2);
      expect(wrapper.find(".noa-issue-edit .hk-alert").exists()).toBe(true);
      await button(wrapper, "Save")!.trigger("click");
      await settle(4);
      expect(hub.calls("issues.update").map((call) => call.params)).toEqual([
        { number: 7, title: "" },
        { number: 7, title: "Add the feature" },
      ]);
      expect(wrapper.find(".noa-issue-edit").exists()).toBe(false);
      expect(wrapper.text()).toContain("#7 Add the feature");
      expect(hub.count("issues.get")).toBe(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("hides the write affordances for a reader on the list and the detail", async () => {
    const shelf: Shelf = {
      issues: [OPEN_ISSUE, ISSUE7],
      catalog: [BUG],
      attached: [BUG],
      comments: [COMMENT],
    };
    hub.respond = responder(shelf);
    const list = await mountPage(IssuesView, "/issues", "reader");
    try {
      expect(list.wrapper.text()).toContain("First bug");
      expect(actionButton(list.wrapper, "New issue")).toBeUndefined();
      expect(list.wrapper.find(".noa-issue-form").exists()).toBe(false);
    } finally {
      list.wrapper.unmount();
    }
    const detail = await mountPage(IssueDetailView, "/issues/7", "reader");
    try {
      expect(detail.wrapper.text()).toContain("Add feature");
      expect(labelsBadges(detail.wrapper)).toEqual(["bug"]);
      expect(detail.wrapper.text()).toContain("First comment");
      expect(detail.wrapper.text()).toContain("Discussion is read-only for your role.");
      expect(actionButton(detail.wrapper, "Close issue")).toBeUndefined();
      expect(actionButton(detail.wrapper, "Reopen issue")).toBeUndefined();
      expect(actionButton(detail.wrapper, "Edit issue")).toBeUndefined();
      expect(detail.wrapper.find(".noa-issue-composer").exists()).toBe(false);
      expect(detail.wrapper.find(".noa-issue-edit").exists()).toBe(false);
      expect(button(detail.wrapper, "Edit")).toBeUndefined();
      expect(button(detail.wrapper, "Comment")).toBeUndefined();
    } finally {
      detail.wrapper.unmount();
    }
  });

  it("renders the not-found state for an unknown issue", async () => {
    hub.respond = (call) => {
      if (call.method === "issues.get") {
        throw statusRefusal(404, "issue #999 not found")(call.method);
      }
      return [];
    };
    const { wrapper } = await mountPage(IssueDetailView, "/issues/999");
    try {
      expect(hub.count("issues.get")).toBe(1);
      expect(wrapper.text()).toContain("Not found");
      expect(wrapper.text()).toContain(
        "The resource you asked for does not exist on this server.",
      );
      expect(wrapper.find(".noa-issue-composer").exists()).toBe(false);
      expect(actionButton(wrapper, "Close issue")).toBeUndefined();
      expect(actionButton(wrapper, "Edit issue")).toBeUndefined();
    } finally {
      wrapper.unmount();
    }
  });

  it("drops the previous issue while a same-route number change is in flight", async () => {
    const shelf: Shelf = {
      issues: [ISSUE7, { ...ISSUE7, number: 8, title: "Second issue" }],
      catalog: [BUG, DOCS],
      attached: [],
      comments: [],
    };
    const base = responder(shelf);
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    hub.respond = async (call) => {
      if (call.method === "issues.get" && (call.params as { number: number }).number === 8) await held;
      return base(call);
    };
    const { wrapper, router } = await mountPage(IssueDetailView, "/issues/7");
    try {
      expect(wrapper.text()).toContain("#7 Add feature");
      void router.push("/issues/8");
      await settle(3);
      // While #8 is in flight the OLD record (title, Close button, body)
      // must not be painted or actionable under the new number.
      expect(wrapper.text()).not.toContain("#7 Add feature");
      expect(wrapper.text()).not.toContain("Ship the feature");
      release();
      await settle(5);
      expect(wrapper.text()).toContain("#8 Second issue");
    } finally {
      wrapper.unmount();
    }
  });

  it("drops an unsaved edit draft on a same-route number change", async () => {
    const shelf: Shelf = {
      issues: [
        ISSUE7,
        { ...ISSUE7, number: 8, title: "Second issue", body: "Other body" },
      ],
      catalog: [],
      attached: [],
      comments: [],
    };
    hub.respond = responder(shelf);
    const { wrapper, router } = await mountPage(IssueDetailView, "/issues/7");
    try {
      await actionButton(wrapper, "Edit issue")!.trigger("click");
      await settle(2);
      await wrapper.find(".noa-issue-edit input").setValue("A draft for #7");
      await settle(2);
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeUndefined();

      void router.push("/issues/8");
      await settle(5);
      // The form, the draft and its enabled Save are gone with the old
      // issue; nothing was sent on the way out.
      expect(wrapper.find(".noa-issue-edit").exists()).toBe(false);
      expect(wrapper.text()).toContain("#8 Second issue");
      expect(hub.count("issues.update")).toBe(0);

      // The next issue's form opens from ITS record, not from the draft.
      const edit = actionButton(wrapper, "Edit issue");
      expect(edit!.attributes("disabled")).toBeUndefined();
      await edit!.trigger("click");
      await settle(2);
      expect((wrapper.find(".noa-issue-edit input").element as HTMLInputElement).value).toBe(
        "Second issue",
      );
      expect(
        (wrapper.find(".noa-issue-edit textarea").element as HTMLTextAreaElement).value,
      ).toBe("Other body");
      expect(button(wrapper, "Save")!.attributes("disabled")).toBeDefined();
    } finally {
      wrapper.unmount();
    }
  });

  it("does not adopt a save that answers after the page moved to another issue", async () => {
    const shelf: Shelf = {
      issues: [
        ISSUE7,
        { ...ISSUE7, number: 8, title: "Second issue", body: "Other body" },
      ],
      catalog: [],
      attached: [],
      comments: [],
    };
    const base = responder(shelf);
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    hub.respond = async (call) => {
      if (call.method === "issues.update") await held;
      return base(call);
    };
    const { wrapper, router } = await mountPage(IssueDetailView, "/issues/7");
    try {
      await actionButton(wrapper, "Edit issue")!.trigger("click");
      await settle(2);
      await wrapper.find(".noa-issue-edit input").setValue("A late title for #7");
      await settle(2);
      await button(wrapper, "Save")!.trigger("click");
      await settle(2);
      expect(hub.count("issues.update")).toBe(1);

      // The page moves on while the save is still in flight.
      void router.push("/issues/8");
      await settle(5);
      expect(wrapper.text()).toContain("#8 Second issue");
      release();
      await settle(5);
      // The late answer describes #7: it must not replace #8's record, and
      // the header's Edit issue is usable again once it lands.
      expect(wrapper.text()).toContain("#8 Second issue");
      expect(wrapper.text()).not.toContain("A late title for #7");
      expect(wrapper.find(".noa-issue-edit").exists()).toBe(false);
      expect(actionButton(wrapper, "Edit issue")!.attributes("disabled")).toBeUndefined();
      expect(hub.count("issues.get")).toBe(2);
    } finally {
      wrapper.unmount();
    }
  });


  it("drops a late close answer and a late comment after a same-route number change", async () => {
    const shelf: Shelf = {
      issues: [ISSUE7, { ...ISSUE7, number: 8, title: "Second issue", state: "closed" }],
      catalog: [],
      attached: [],
      comments: [],
    };
    const base = responder(shelf);
    let releaseClose!: () => void;
    let releaseComment!: () => void;
    const closeHeld = new Promise<void>((resolve) => {
      releaseClose = resolve;
    });
    const commentHeld = new Promise<void>((resolve) => {
      releaseComment = resolve;
    });
    hub.respond = async (call) => {
      if (call.method === "issues.close") await closeHeld;
      if (call.method === "issues.comments.create") await commentHeld;
      return base(call);
    };
    const { wrapper, router } = await mountPage(IssueDetailView, "/issues/7");
    try {
      // Close #7, then post a comment on it: both writes are in flight.
      await actionButton(wrapper, "Close issue")!.trigger("click");
      await settle(2);
      await wrapper.find(".noa-issue-composer textarea").setValue("A late comment for #7");
      await button(wrapper, "Comment")!.trigger("click");
      await settle(2);
      expect(hub.count("issues.close")).toBe(1);
      expect(hub.count("issues.comments.create")).toBe(1);

      void router.push("/issues/8");
      await settle(5);
      expect(wrapper.text()).toContain("#8 Second issue");
      releaseClose();
      releaseComment();
      await settle(5);
      // #8 is CLOSED on the server; the late answers describe #7 (now
      // closed, with a new comment) and must not land on #8: its header
      // still offers Reopen (closed) and its discussion is still empty.
      expect(wrapper.text()).toContain("#8 Second issue");
      expect(actionButton(wrapper, "Reopen issue")).toBeDefined();
      expect(wrapper.text()).not.toContain("A late comment for #7");
      expect(wrapper.findAll(".noa-issue-comment")).toHaveLength(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("shows no error from a close or a comment that is refused after a same-route change", async () => {
    const shelf: Shelf = {
      issues: [ISSUE7, { ...ISSUE7, number: 8, title: "Second issue" }],
      catalog: [],
      attached: [],
      comments: [],
    };
    const base = responder(shelf);
    let rejectClose!: () => void;
    let rejectComment!: () => void;
    const closeHeld = new Promise<void>((resolve) => {
      rejectClose = resolve;
    });
    const commentHeld = new Promise<void>((resolve) => {
      rejectComment = resolve;
    });
    hub.respond = async (call) => {
      if (call.method === "issues.close") {
        await closeHeld;
        throw statusRefusal(403, "close refused for #7")(call.method);
      }
      if (call.method === "issues.comments.create") {
        await commentHeld;
        throw statusRefusal(403, "comment refused for #7")(call.method);
      }
      return base(call);
    };
    const { wrapper, router } = await mountPage(IssueDetailView, "/issues/7");
    try {
      await actionButton(wrapper, "Close issue")!.trigger("click");
      await settle(2);
      await wrapper.find(".noa-issue-composer textarea").setValue("A refused comment for #7");
      await button(wrapper, "Comment")!.trigger("click");
      await settle(2);

      void router.push("/issues/8");
      await settle(5);
      expect(wrapper.text()).toContain("#8 Second issue");
      rejectClose();
      rejectComment();
      await settle(5);
      // Both refusals are about #7: #8 shows neither, and its controls are
      // free again (the busy flags reset in finally).
      expect(wrapper.text()).not.toContain("close refused for #7");
      expect(wrapper.text()).not.toContain("comment refused for #7");
      expect(wrapper.findAll(".hk-alert-error")).toHaveLength(0);
      expect(actionButton(wrapper, "Close issue")!.attributes("disabled")).toBeUndefined();
      expect(hub.count("issues.get")).toBe(2);
    } finally {
      wrapper.unmount();
    }
  });
});
