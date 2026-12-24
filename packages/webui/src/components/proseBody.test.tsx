import { flushPromises, mount, type VueWrapper } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { defineComponent, h, nextTick, ref, type Component } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { provideActionBar, provideHyperlinkCoordinator } from "@celestia-island/hikari";

import { installHyperlinkCoordinator } from "@/app/hyperlinks";

import { setRpcClientFactory } from "@/api/gateway";
import type { MergeRequestRecord } from "@/api/types";
import type { IssueComment, IssueRecord, PrComment } from "@/bindings";
import { installNoaI18n } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import { PROSE_WARM_UP_MS, settleProse, waitForProse, warmProse } from "@/test/prose";
import { canned, FakeRpcHub, type Responder } from "@/test/rpcFake";
import { FileViewerDialog } from "@/views/browse/FileViewerDialog";
import SnapshotDetailView from "@/views/browse/SnapshotDetailView";
import IssueDetailView from "@/views/issues/IssueDetailView";
import MergeRequestDetailView from "@/views/merge/MergeRequestDetailView";
import { ProseBody } from "./ProseBody";

// Slice 7e: a user-authored body renders as markdown through hikari's
// HMarkdownRenderer, behind the console's ONE ProseBody wrapper — the request
// description, the issue body, an issue comment and a PR comment each render
// through it; a hostile body loses its executable elements, its inline
// handlers and its script-scheme hrefs; an empty description still shows the
// no-body copy; the edit form still shows the raw SOURCE; and the pre-wrap
// measure lives on the plain sibling (`.noa-prose-plain`) the verbatim
// surfaces keep.
//
// THE REAL ISLAND, NO STUB. The renderer's engines (`marked`, DOMPurify) load
// once per file (`warmProse`, @/test/prose); what these tests assert is what
// the sanitised output really contains in this realm.
//
// MEASURED UNDER happy-dom (this suite's realm): DOMPurify unwraps the FIRST
// element of a body — `<p>a</p><h2>b</h2>` comes back `a<h2>b</h2>` — and keeps
// a non-leading `<script>` or an `onerror` attribute; the island's own sweep
// (`sweepDangerousMarkup`) is what removes them here, while in a browser
// DOMPurify is the primary pass (the island's comments record the same gap).
// So every body below opens with a lead-in line, the assertions look past the
// first element, and the hostile case checks the END state rather than which
// pass produced it.

const SUMMARY = { approvals: 1, changes_requested: 0, stale: 0, required: 1, can_merge: true, blocking: [] };

const MERGE_STATUS = {
  mergeable: true,
  checks: [{ id: "state_open", ok: true, detail: "open" }],
  conflicts: [],
  blocking: [],
};

/** A body with the shapes a reader tells rendered markdown by. */
const BODY = "Ships **fast**.\n\n## Heading\n\n- one\n- two";

/** A comment: bold, and a list — both rendered, neither raw. */
const COMMENT = "Seen: **bold** comment\n\n- a";

const REQUEST: MergeRequestRecord = {
  number: 7,
  repo: "demo",
  title: "Add feature",
  body: BODY,
  state: "open",
  base: "main",
  head: "work",
  base_snapshot: "noa_base",
  author: "ada",
  created_by: "ada",
  created_at: 1_700_000_000,
  reviewers: [],
};

const ISSUE: IssueRecord = {
  number: 7,
  project: "demo",
  title: "Add feature",
  body: BODY,
  author: "ada",
  state: "open",
  created_us: 1_700_000_000_000_000,
  updated_us: 1_700_000_100_000_000,
};

const ISSUE_COMMENT: IssueComment = {
  seq: 1,
  author: "bob",
  body: COMMENT,
  created_us: 1_700_000_400_000_000,
};

const PR_COMMENT: PrComment = {
  seq: 1,
  author: "bob",
  body: COMMENT,
  created_us: 1_700_000_400_000_000,
};

const SNAPSHOT = {
  id: "noa_snap1",
  tree_hash: "tree-1",
  parents: ["noa_base"],
  workspace: "work",
  author: "ada",
  timestamp: 1_700_000_000_000_000,
  message: "second **commit**",
};

const NO_BODY = "No description was provided.";

/** The request page's reads, with the discussion answered too. */
const requestReads = (comments: PrComment[]): Record<string, unknown> => ({
  "prs.get": REQUEST,
  "prs.review.summary": SUMMARY,
  "prs.mergeStatus": MERGE_STATUS,
  "snapshots.list": [],
  "prs.comments.list": { comments },
  "prs.reviews.list": { reviews: [] },
  "prs.threads.list": { head_tree: "tree-head", threads: [] },
  "milestones.list": { milestones: [] },
  "users.list": { users: [] },
});

const issueReads = (issue: IssueRecord, comments: IssueComment[]): Record<string, unknown> => ({
  "issues.get": { issue, labels: [], comments },
  "labels.list": { labels: [] },
});

/** The request page's reads for another record than the fixture. */
const requestWith = (record: MergeRequestRecord): Record<string, unknown> => ({
  ...requestReads([]),
  "prs.get": record,
});

/** A canned table whose `method` answers the record with the edited fields
 *  applied — the server's answer the page adopts. */
function editing<T extends { title: string; body: string }>(
  method: string,
  record: T,
  table: Record<string, unknown>,
): Responder {
  const base = canned(table, []);
  return (call) => {
    if (call.method !== method) return base(call);
    const params = call.params as { title?: string; body?: string };
    const updated = { ...record };
    if (params.title !== undefined) updated.title = params.title.trim();
    if (params.body !== undefined) updated.body = params.body.trim();
    return { ...updated };
  };
}

/** ProseBody on a holder, so a test can change the body under it. */
function mountProse(content: string) {
  const holder = ref(content);
  const wrapper = mount(
    defineComponent({
      setup: () => () => <ProseBody content={holder.value} />,
    }),
  );
  return { wrapper, set: (next: string) => void (holder.value = next) };
}

async function settle(times = 4): Promise<void> {
  for (let index = 0; index < times; index += 1) {
    await flushPromises();
    await nextTick();
  }
}

function makeRouter(): Router {
  return createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: "/issues/:number", component: { render: () => null } },
      { path: "/merge-requests/:number", component: { render: () => null } },
      { path: "/snapshots/:id", component: { render: () => null } },
    ],
  });
}

/** Mount a page in the shell's action-bar contract, then wait for every
 *  body on it to have parsed. */
async function mountPage(page: Component, path: string): Promise<VueWrapper> {
  const router = makeRouter();
  await router.push(path);
  await router.isReady();
  const pinia = createPinia();
  setActivePinia(pinia);
  useSessionStore().identity = { name: "ada", role: "operator" };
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
    global: { plugins: [pinia, router], stubs: { teleport: true } },
  });
  await settle();
  await settleProse(wrapper.element);
  return wrapper;
}

/** The page's action button by its label (the header cluster's slot). */
function actionButton(root: VueWrapper, label: string) {
  return root.findAll(".test-actions button").find((candidate) => candidate.text() === label);
}

/** Every inline event handler attribute under an element. */
function handlersUnder(root: Element): string[] {
  return [...root.querySelectorAll("*")].flatMap((element) =>
    element.getAttributeNames().filter((name) => /^on/i.test(name)),
  );
}

// Every read goes through the ONE gateway instance, which dials only with a
// stored credential: seed one per test (the session the shell would have).
beforeEach(() => {
  installNoaI18n();
  window.localStorage.setItem("noa.server_base_url", "http://noa.test");
  window.localStorage.setItem("noa.server_token", "test-token");
});

describe("ProseBody", () => {
  beforeAll(async () => {
    await warmProse();
  }, PROSE_WARM_UP_MS);

  it("renders markdown through hikari's renderer inside the console's wrapper", async () => {
    const { wrapper } = mountProse(
      [
        "lead-in",
        "",
        "## Heading",
        "",
        "**bold** and `code`",
        "",
        "- one",
        "- two",
        "",
        "```js",
        "let x = 1;",
        "```",
      ].join("\n"),
    );
    try {
      await settleProse(wrapper.element);
      const root = wrapper.find(".noa-prose");
      // The wrapper is the console's measure alone — no pre-wrap on markup,
      // and the class that WOULD pre-wrap it never reaches the inner
      // element either (it belongs to the verbatim surfaces only).
      expect(root.classes()).toEqual(["noa-prose"]);
      expect(root.find(".hk-markdown .hk-markdown-body").exists()).toBe(true);
      expect(root.find(".hk-markdown").classes()).not.toContain("noa-prose-plain");
      expect(root.findAll(".noa-prose-plain")).toHaveLength(0);
      expect(root.find("h2").text()).toBe("Heading");
      expect(root.find("strong").text()).toBe("bold");
      expect(root.find("p code").text()).toBe("code");
      expect(root.findAll("ul li").map((item) => item.text())).toEqual(["one", "two"]);
      expect(root.find(".hk-md-code-lang").text()).toBe("js");
      // No spinner is ever asked for: the renderer's overlay is the caller's.
      expect(root.find(".hk-markdown-overlay").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("renders a new body when the content changes", async () => {
    const { wrapper, set } = mountProse("lead-in\n\n## Before");
    try {
      await settleProse(wrapper.element);
      expect(wrapper.find("h2").text()).toBe("Before");
      set("lead-in\n\n## After");
      // A body changed under the SAME renderer is coalesced (the renderer's
      // streaming window), so it lands on a timer, not in the next flush.
      await waitForProse(() => wrapper.find("h2").text() === "After", "the changed body");
      expect(wrapper.find("h2").text()).toBe("After");
    } finally {
      wrapper.unmount();
    }
  });

  it("sanitises a hostile body: no executable element, no inline handler, no script-scheme href", async () => {
    const hostile = [
      "intro",
      "",
      "<script>alert(1)</script>",
      "",
      '<img src="x" onerror="alert(1)">',
      "",
      // An embedded frame with no source: happy-dom would otherwise try to
      // load one while parsing, and the load attempt is not what is under test.
      "<iframe></iframe>",
      "",
      "[click](javascript:alert(1))",
      "",
      '<a href="javascript:alert(1)">raw</a>',
      "",
      "[ok](https://example.com)",
    ].join("\n");
    const { wrapper } = mountProse(hostile);
    try {
      await settleProse(wrapper.element);
      const root = wrapper.find(".noa-prose");
      expect(root.findAll("script, iframe, object, embed").length).toBe(0);
      expect(handlersUnder(root.element)).toEqual([]);
      expect(root.findAll("a[href]").map((anchor) => anchor.attributes("href"))).toEqual([
        "https://example.com",
      ]);
      // The image keeps its source; the handler is what went.
      expect(root.find("img").attributes("src")).toBe("x");
      // The text survives where the navigation face does not — and ONCE:
      // the lead-in is the first element happy-dom unwraps, so counting it
      // proves the body is one rendered copy (a raw sibling would double
      // every word).
      expect(root.text()).toContain("click");
      expect(root.text()).toContain("raw");
      expect(root.text().split("intro").length).toBe(2);
      expect(root.text()).not.toContain("[click]");
    } finally {
      wrapper.unmount();
    }
  });

  it("routes an in-console link and opens an external one, never navigating the page", async () => {
    const { wrapper } = mountProse("lead-in\n\n[the issue](/issues/7) and [docs](https://docs.example.com)");
    const open = vi.spyOn(window, "open").mockReturnValue(null);
    // The console's coordinator (app/hyperlinks) is what a real bootstrap
    // installs: an in-console href is handed to the router and swallowed.
    const push = vi.fn();
    installHyperlinkCoordinator({ push });
    try {
      await settleProse(wrapper.element);
      const links = wrapper.findAll(".noa-prose a");
      expect(links.map((anchor) => anchor.attributes("href"))).toEqual(["/issues/7", "https://docs.example.com"]);
      const before = window.location.href;
      // The in-console link: the renderer's delegated handler owns the
      // activation (the default is refused) and hands it to the
      // coordinator, which routes it -- no new tab, no reload.
      const internal = new MouseEvent("click", { bubbles: true, cancelable: true });
      links[0]!.element.dispatchEvent(internal);
      await flushPromises();
      expect(internal.defaultPrevented).toBe(true);
      expect(push).toHaveBeenCalledWith("/issues/7");
      expect(open).not.toHaveBeenCalled();
      // The external link: left to the default opener -- a hardened new tab.
      const external = new MouseEvent("click", { bubbles: true, cancelable: true });
      links[1]!.element.dispatchEvent(external);
      await flushPromises();
      expect(external.defaultPrevented).toBe(true);
      expect(push).toHaveBeenCalledTimes(1);
      expect(open).toHaveBeenCalledTimes(1);
      expect(open.mock.calls[0]![0]).toBe("https://docs.example.com");
      expect(window.location.href).toBe(before);
    } finally {
      open.mockRestore();
      provideHyperlinkCoordinator(null);
      wrapper.unmount();
    }
  });
});

describe("the console's bodies", () => {
  let hub: FakeRpcHub;

  beforeAll(async () => {
    await warmProse();
  }, PROSE_WARM_UP_MS);

  beforeEach(() => {
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
  });

  it("the request description, the issue body, an issue comment and a PR comment render through ProseBody", async () => {
    hub.respond = canned(requestReads([]), []);
    const overview = await mountPage(MergeRequestDetailView, "/merge-requests/7");
    try {
      expect(overview.findAllComponents(ProseBody).map((body) => body.props("content"))).toEqual([BODY]);
      expect(overview.find(".noa-prose h2").text()).toBe("Heading");
      expect(overview.find(".noa-prose strong").text()).toBe("fast");
      expect(overview.findAll(".noa-prose ul li").map((item) => item.text())).toEqual(["one", "two"]);
    } finally {
      overview.unmount();
    }

    hub.respond = canned(requestReads([PR_COMMENT]), []);
    const discussion = await mountPage(MergeRequestDetailView, "/merge-requests/7?tab=discussion");
    try {
      expect(discussion.findAllComponents(ProseBody).map((body) => body.props("content"))).toEqual([COMMENT]);
      expect(discussion.find(".noa-comment .noa-prose strong").text()).toBe("bold");
      expect(discussion.findAll(".noa-comment .noa-prose li").map((item) => item.text())).toEqual(["a"]);
    } finally {
      discussion.unmount();
    }

    hub.respond = canned(issueReads(ISSUE, [ISSUE_COMMENT]), []);
    const issue = await mountPage(IssueDetailView, "/issues/7");
    try {
      expect(issue.findAllComponents(ProseBody).map((body) => body.props("content"))).toEqual([BODY, COMMENT]);
      expect(issue.find(".noa-prose h2").text()).toBe("Heading");
      expect(issue.find(".noa-prose strong").text()).toBe("fast");
      expect(issue.find(".noa-issue-comment .noa-prose strong").text()).toBe("bold");
      expect(issue.findAll(".noa-issue-comment .noa-prose li").map((item) => item.text())).toEqual(["a"]);
    } finally {
      issue.unmount();
    }
  });

  it("an empty description shows the no-body copy and mounts no body at all", async () => {
    hub.respond = canned(requestWith({ ...REQUEST, body: "" }), []);
    const request = await mountPage(MergeRequestDetailView, "/merge-requests/7");
    try {
      expect(request.find(".noa-prose").exists()).toBe(false);
      expect(request.findAllComponents(ProseBody).length).toBe(0);
      expect(request.text()).toContain(NO_BODY);
    } finally {
      request.unmount();
    }
    // A blank description is empty too.
    hub.respond = canned(issueReads({ ...ISSUE, body: "  \n" }, []), []);
    const issue = await mountPage(IssueDetailView, "/issues/7");
    try {
      expect(issue.find(".noa-prose").exists()).toBe(false);
      expect(issue.text()).toContain(NO_BODY);
    } finally {
      issue.unmount();
    }
  });

  it("the edit form shows the raw source, and the rendered body follows a saved edit", async () => {
    const raw = "**bold** and a list\n\n- one";
    hub.respond = editing("issues.update", { ...ISSUE, body: raw }, issueReads({ ...ISSUE, body: raw }, []));
    const issue = await mountPage(IssueDetailView, "/issues/7");
    try {
      expect(issue.find(".noa-prose strong").text()).toBe("bold");
      await actionButton(issue, "Edit issue")!.trigger("click");
      await settle(2);
      expect((issue.find(".noa-issue-edit textarea").element as HTMLTextAreaElement).value).toBe(raw);
      await issue.find(".noa-issue-edit textarea").setValue("saved\n\n## Heading");
      await settle(2);
      await issue.findAll("button").find((b) => b.text() === "Save")!.trigger("click");
      await settle();
      await settleProse(issue.element);
      expect(hub.calls("issues.update").map((call) => call.params)).toEqual([
        { number: 7, body: "saved\n\n## Heading" },
      ]);
      expect(issue.find(".noa-issue-edit").exists()).toBe(false);
      expect(issue.find(".noa-prose h2").text()).toBe("Heading");
      expect(issue.find(".noa-prose strong").exists()).toBe(false);
    } finally {
      issue.unmount();
    }

    hub.respond = editing("prs.update", { ...REQUEST, body: raw }, requestWith({ ...REQUEST, body: raw }));
    const request = await mountPage(MergeRequestDetailView, "/merge-requests/7");
    try {
      expect(request.find(".noa-prose strong").text()).toBe("bold");
      await actionButton(request, "Edit merge request")!.trigger("click");
      await settle(2);
      expect((request.find(".noa-mr-edit textarea").element as HTMLTextAreaElement).value).toBe(raw);
      await request.find(".noa-mr-edit textarea").setValue("saved\n\n## Heading");
      await settle(2);
      await request.findAll("button").find((b) => b.text() === "Save")!.trigger("click");
      await settle();
      await settleProse(request.element);
      expect(hub.calls("prs.update").map((call) => call.params)).toEqual([
        { number: 7, body: "saved\n\n## Heading" },
      ]);
      expect(request.find(".noa-mr-edit").exists()).toBe(false);
      expect(request.find(".noa-prose h2").text()).toBe("Heading");
    } finally {
      request.unmount();
    }
  });

  it("the verbatim surfaces keep the plain measure: a commit message and a file", async () => {
    hub.respond = canned({ "snapshots.get": SNAPSHOT, "tree.list": { path: "", entries: [] } }, []);
    const snapshot = await mountPage(SnapshotDetailView, "/snapshots/noa_snap1");
    try {
      const message = snapshot.find(".noa-prose");
      expect(message.classes()).toEqual(["noa-prose", "noa-prose-plain"]);
      expect(message.text()).toBe("second **commit**");
      expect(message.find("strong").exists()).toBe(false);
    } finally {
      snapshot.unmount();
    }

    const file = mount(FileViewerDialog, {
      props: { modelValue: true, path: "notes.md", state: { kind: "ready", text: "**not markdown**\nline two" } },
      global: { stubs: { teleport: true } },
    });
    try {
      const body = file.find("pre.noa-file-view");
      expect(body.classes()).toEqual(expect.arrayContaining(["noa-prose", "noa-prose-plain"]));
      expect(body.text()).toBe("**not markdown**\nline two");
      expect(body.find("strong").exists()).toBe(false);
      expect(file.find(".hk-markdown").exists()).toBe(false);
    } finally {
      file.unmount();
    }
  });
});
