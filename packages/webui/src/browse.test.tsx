import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeAll, beforeEach, describe, expect, it } from "vitest";
import { defineComponent, h, nextTick } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { provideActionBar } from "@celestia-island/hikari";

import App from "./App";
import { setRpcClientFactory } from "./api/gateway";
import { installNoaI18n } from "./i18n";
import { router } from "./router";
import { useSessionStore } from "./stores/session";
import { PROSE_WARM_UP_MS, warmProse } from "@/test/prose";
import SnapshotDetailView, { mirrorRepoForWorkspace } from "./views/browse/SnapshotDetailView";
import SnapshotsView from "./views/browse/SnapshotsView";
import MergeRequestDetailView from "./views/merge/MergeRequestDetailView";
import { MAX_TEXT_BYTES, decodeBlobText } from "./views/browse/blobText";
import type {
  DiffFileResult,
  PrComment,
  PrPost,
  PrReview,
  PrThread,
  PrThreadSummary,
  ReviewSummary,
  ThreadAnchor,
} from "./bindings";
import {
  FakeRpcHub,
  canned,
  guardRefusal,
  internalRefusal,
  statusRefusal,
  type RecordedCall,
  type Responder,
} from "@/test/rpcFake";

// Slice 3b's four surfaces, on the real views over the recording RPC fake:
//
//   * the merge request's section strip is the FOOTER-CENTRE subject
//     switcher and its section lives in `?tab=`,
//   * the changes tab renders `diff.pr` grouped by kind, names the compared
//     pair, and expanding a file loads its hunks through `diff.file` with
//     that pair (one open at a time, `?file=` deep-links in, a deleted path
//     expands into its deletions; an added or binary file also keeps the
//     viewer walk snapshot -> tree -> blob, and a pair that moves re-reads
//     the open panel),
//   * the snapshot list and the snapshot tree browser (one `tree.list` per
//     directory, a file read is one `blob.get`),
//   * the identity read (`me`) shows the header label and gates the
//     admin-only navigation rows -- and hides NOTHING before it answers.

const MR = {
  number: 7,
  repo: "demo",
  title: "Add feature",
  body: "Ship the feature behind a flag",
  state: "open",
  base: "main",
  head: "work",
  base_snapshot: "noa_base",
  author: "ada",
  created_at: 1_700_000_000,
};

const MERGED_MR = { ...MR, state: "merged", merge_snapshot: "noa_merged" };

const SNAPSHOT = {
  id: "noa_snap1",
  tree_hash: "tree-1",
  parents: ["noa_base"],
  workspace: "work",
  author: "ada",
  timestamp: 1_700_000_000_000_000,
  message: "second commit",
};

const FILES = [
  { path: "src/a.ts", kind: "modified" },
  { path: "README.md", kind: "added" },
  { path: "old.txt", kind: "deleted" },
];

const DIFF = {
  number: 7,
  base: "noa_base",
  head: "noa_snap1",
  source: "head-tip",
  files: FILES,
};

const FILE_TEXT = "const answer = 42;\n";

const BLOB = {
  hash: "blob-a",
  encoding: "base64",
  content: btoa(FILE_TEXT),
  size: FILE_TEXT.length,
};

/** What `diff.file` answers for `src/a.ts`: one hunk, numbered like a `@@`
 *  header -- context, the deletion, the addition, context. */
const FILE_DIFF: DiffFileResult = {
  path: "src/a.ts",
  binary: false,
  truncated: false,
  hunks: [
    {
      old_start: 1,
      old_lines: 3,
      new_start: 1,
      new_lines: 3,
      lines: [
        { kind: "context", text: "// the answer" },
        { kind: "deletion", text: "const answer = 41;" },
        { kind: "addition", text: "const answer = 42;" },
        { kind: "context", text: "export { answer };" },
      ],
    },
  ],
};

const BINARY_DIFF: DiffFileResult = { path: "src/a.ts", binary: true, truncated: false, hunks: [] };
const TRUNCATED_DIFF: DiffFileResult = { path: "src/a.ts", binary: false, truncated: true, hunks: [] };
/** The server never sends this any more (a cap is a verdict with NO hunks),
 *  but the panel must not render hunks a future server might send beside
 *  the `truncated` flag: the copy is the whole story. */
const TRUNCATED_WITH_HUNKS: DiffFileResult = { ...FILE_DIFF, truncated: true };

/** A deleted file's diff: the head has no such path, so the server answers
 *  the base text against an empty one -- all deletions, `new_start` 0. */
const DELETED_DIFF: DiffFileResult = {
  path: "old.txt",
  binary: false,
  truncated: false,
  hunks: [
    {
      old_start: 1,
      old_lines: 2,
      new_start: 0,
      new_lines: 0,
      lines: [
        { kind: "deletion", text: "obsolete" },
        { kind: "deletion", text: "code" },
      ],
    },
  ],
};

/** The server's `diff.file` for a path: an added file is all additions
 *  against an empty base (`old_start` 0); the modified one is FILE_DIFF. */
function diffFileFor(call: RecordedCall): DiffFileResult {
  const path = (call.params as { path: string }).path;
  if (path === "README.md") {
    return {
      path,
      binary: false,
      truncated: false,
      hunks: [
        {
          old_start: 0,
          old_lines: 0,
          new_start: 1,
          new_lines: 2,
          lines: [
            { kind: "addition", text: "# demo" },
            { kind: "addition", text: "" },
          ],
        },
      ],
    };
  }
  if (path === "old.txt") return { ...DELETED_DIFF, path };
  return { ...FILE_DIFF, path };
}

function treeFor(call: RecordedCall) {
  const params = call.params as { hash: string; path?: string };
  if (params.path === "src") {
    return {
      path: "src",
      entries: [{ name: "a.ts", kind: "blob", id: "blob-a", path: "src/a.ts" }],
    };
  }
  return {
    path: "",
    entries: [
      { name: "src", kind: "tree", id: "tree-src", path: "src" },
      { name: "README.md", kind: "blob", id: "blob-readme", path: "README.md" },
    ],
  };
}

/** The discussion panel's reads: the comments, the verdicts and the gate
 *  as the server states it. Hoisted so the section-strip test can render a
 *  real panel (an answered summary), not a default the gate would trip on. */
function discussionResponder(
  comments: PrComment[],
  reviews: PrReview[],
  summary: ReviewSummary,
): Responder {
  return (call) => {
    switch (call.method) {
      case "prs.comments.list":
        return { comments };
      case "prs.reviews.list":
        return { reviews };
      case "prs.threads.list":
        return { head_tree: "tree-head", threads: [] };
      case "prs.review.summary":
        return summary;
      case "prs.mergeStatus":
        return READY_MERGE_STATUS;
      default:
        return [];
    }
  };
}

const OPEN_GATE: ReviewSummary = { approvals: 1, changes_requested: 0, stale: 0, required: 1, can_merge: true, blocking: [] };

const READY_MERGE_STATUS = {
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
const mrResponder = (source = "head-tip"): Responder => (call) => {
  switch (call.method) {
    case "prs.get":
      return MR;
    case "diff.pr":
      return { ...DIFF, source };
    case "snapshots.list":
      return [SNAPSHOT];
    case "snapshots.get":
      return SNAPSHOT;
    case "tree.list":
      return treeFor(call);
    case "blob.get":
      return BLOB;
    case "diff.file":
      return diffFileFor(call);
    default:
      return discussionResponder([], [], OPEN_GATE)(call);
  }
};

function makeRouter(): Router {
  return createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: "/merge-requests/:number", component: { render: () => null } },
      { path: "/snapshots", component: { render: () => null } },
      { path: "/snapshots/:id", component: { render: () => null } },
    ],
  });
}

async function settle(times = 2): Promise<void> {
  for (let index = 0; index < times; index += 1) {
    await flushPromises();
    await nextTick();
  }
}

/** Mount a page in the shell's action-bar contract and render the bands it
 *  registers -- the footer centre (the section strip) and the header action
 *  cluster (the merge / close buttons). A pinia passed in carries a session
 *  identity the page should see; otherwise a fresh one is installed. */
async function mountPage(
  page: ReturnType<typeof defineComponent>,
  path: string,
  pinia = createPinia(),
) {
  const pageRouter = makeRouter();
  await pageRouter.push(path);
  await pageRouter.isReady();
  const Host = defineComponent({
    setup() {
      const bar = provideActionBar();
      return () => (
        <div>
          <div class="test-actions">
            {bar.actions.value.flatMap((render) => render())}
          </div>
          <div class="test-footer">
            {bar.footerCenter.value ? bar.footerCenter.value() : null}
          </div>
          {h(page)}
        </div>
      );
    },
  });
  const wrapper = mount(Host, { global: { plugins: [pinia, pageRouter] } });
  await settle();
  return { wrapper, pageRouter };
}

function sidebarRows(wrapper: ReturnType<typeof mount>): string[] {
  return wrapper.findAll(".hk-menu-sidebar-row").map((row: { text: () => string }) => row.text());
}

function footerTab(wrapper: ReturnType<typeof mount>, label: string) {
  return wrapper.findAll(".test-footer [role=tab]").find((tab) => tab.text() === label);
}

// Every read goes through the ONE gateway instance, which dials only with a
// stored credential: seed one per test (the session the shell would have).
// The renderer's engines load once per file (see @/test/prose); every body
// after that lands within the suites' settle.
beforeAll(async () => {
  await warmProse();
}, PROSE_WARM_UP_MS);

beforeEach(() => {
  installNoaI18n();
  window.localStorage.setItem("noa.server_base_url", "http://noa.test");
  window.localStorage.setItem("noa.server_token", "test-token");
});

describe("merge request sections", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    installNoaI18n();
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
    hub.respond = mrResponder();
  });

  it("keeps the section strip in the footer and the section in ?tab=", async () => {
    const { wrapper, pageRouter } = await mountPage(MergeRequestDetailView, "/merge-requests/7");
    try {
      const footer = wrapper.find(".test-footer").text();
      expect(footer).toContain("Overview");
      expect(footer).toContain("Commits");
      expect(footer).toContain("Changes");
      // The discussion is a section of the strip like the others: listed,
      // and clicking it renders the PANEL (the gate and the composer), not
      // merely the URL.
      expect(footer).toContain("Discussion");
      // The default section is the overview: the request's own body.
      expect(wrapper.text()).toContain("Ship the feature behind a flag");
      const commitsTab = footerTab(wrapper, "Commits");
      expect(commitsTab).toBeTruthy();
      await commitsTab!.trigger("click");
      await settle();
      expect(pageRouter.currentRoute.value.query["tab"]).toBe("commits");
      expect(wrapper.text()).toContain("second commit");
      expect(wrapper.text()).not.toContain("Ship the feature behind a flag");
      const discussionTab = footerTab(wrapper, "Discussion");
      expect(discussionTab).toBeTruthy();
      await discussionTab!.trigger("click");
      await settle();
      expect(pageRouter.currentRoute.value.query["tab"]).toBe("discussion");
      expect(wrapper.find(".noa-review-gate").exists()).toBe(true);
      expect(wrapper.find(".noa-comment-composer textarea").exists()).toBe(true);
      expect(wrapper.text()).toContain("Review gate passed");
    } finally {
      wrapper.unmount();
    }
  });

  it("renders the diff grouped by kind with counts and names the compared pair", async () => {
    const { wrapper } = await mountPage(MergeRequestDetailView, "/merge-requests/7?tab=changes");
    try {
      const text = wrapper.text();
      expect(text).toContain("3 changed files");
      expect(text).toContain("Added (1)");
      expect(text).toContain("Modified (1)");
      expect(text).toContain("Deleted (1)");
      expect(text).toContain("src/a.ts");
      expect(text).toContain("README.md");
      expect(text).toContain("old.txt");
      expect(text).toContain("Comparing the branch tip against its base");
      expect(hub.calls("diff.pr").map((call) => call.params)).toEqual([{ number: 7 }]);
    } finally {
      wrapper.unmount();
    }
  });

  const row = (wrapper: ReturnType<typeof mount>, name: string) =>
    wrapper.findAll("button").find((button) => button.text() === name)!;

  /** The gutter numbers of one rendered diff line: [old, new]. */
  function gutters(line: { findAll: (selector: string) => Array<{ text: () => string }> }): string[] {
    return line.findAll(".hk-diff-viewer__no").map((cell) => cell.text());
  }

  it("clicking a modified row loads its hunks with the compared pair and renders gutters", async () => {
    const { wrapper, pageRouter } = await mountPage(MergeRequestDetailView, "/merge-requests/7?tab=changes");
    try {
      await row(wrapper, "src/a.ts").trigger("click");
      await settle(3);
      // Exactly the pair `diff.pr` named plus the row's path -- and no
      // object-id walk: the server resolves the path on both sides.
      expect(hub.calls("diff.file").map((call) => call.params)).toEqual([
        { base: "noa_base", head: "noa_snap1", path: "src/a.ts" },
      ]);
      expect(hub.calls("snapshots.get")).toHaveLength(0);
      expect(hub.calls("tree.list")).toHaveLength(0);
      expect(hub.calls("blob.get")).toHaveLength(0);
      // Inline, under the row: hikari's diff surface with both gutters.
      const viewer = wrapper.find(".noa-diff-panel .hk-diff-viewer");
      expect(viewer.exists()).toBe(true);
      expect(wrapper.findAll(".noa-diff-panel")).toHaveLength(1);
      const lines = viewer.findAll(".hk-diff-viewer__line");
      expect(lines.map((line) => line.attributes("data-kind"))).toEqual([
        "context",
        "del",
        "add",
        "context",
      ]);
      expect(lines.map(gutters)).toEqual([
        ["1", "1"],
        ["2", ""],
        ["", "2"],
        ["3", "3"],
      ]);
      expect(viewer.text()).toContain("const answer = 41;");
      expect(viewer.text()).toContain("const answer = 42;");
      // The open file is a link target.
      expect(pageRouter.currentRoute.value.query["file"]).toBe("src/a.ts");
      expect(row(wrapper, "src/a.ts").attributes("aria-expanded")).toBe("true");
      // The panel proved the head side is text: the modified row now offers
      // the HEAD file too (the added row carries the other door).
      expect(
        wrapper.findAll("button").filter((button) => button.text() === "Open the HEAD file"),
      ).toHaveLength(2);
      // Clicking it again closes it and drops the query.
      await row(wrapper, "src/a.ts").trigger("click");
      await settle();
      expect(wrapper.find(".noa-diff-panel").exists()).toBe(false);
      expect(pageRouter.currentRoute.value.query["file"]).toBeUndefined();
      expect(hub.calls("diff.file")).toHaveLength(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("?file= opens that file on mount, and the route drives the panel", async () => {
    const { wrapper } = await mountPage(
      MergeRequestDetailView,
      "/merge-requests/7?tab=changes&file=README.md",
    );
    try {
      // No click: the deep link loaded the named file once the list named it.
      expect(hub.calls("diff.file").map((call) => call.params)).toEqual([
        { base: "noa_base", head: "noa_snap1", path: "README.md" },
      ]);
      const viewer = wrapper.find(".noa-diff-panel .hk-diff-viewer");
      expect(viewer.exists()).toBe(true);
      expect(viewer.findAll(".hk-diff-viewer__line").map(gutters)).toEqual([["", "1"], ["", "2"]]);
      expect(row(wrapper, "README.md").attributes("aria-expanded")).toBe("true");
      // A link to a path this request does not change opens nothing.
      await wrapper.vm.$router.replace({ query: { tab: "changes", file: "nope.ts" } });
      await settle();
      expect(wrapper.find(".noa-diff-panel").exists()).toBe(false);
      expect(hub.calls("diff.file")).toHaveLength(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("one file is open at a time: opening B closes A", async () => {
    const { wrapper, pageRouter } = await mountPage(MergeRequestDetailView, "/merge-requests/7?tab=changes");
    try {
      await row(wrapper, "src/a.ts").trigger("click");
      await settle(3);
      await row(wrapper, "README.md").trigger("click");
      await settle(3);
      expect(hub.calls("diff.file").map((call) => (call.params as { path: string }).path)).toEqual([
        "src/a.ts",
        "README.md",
      ]);
      const panels = wrapper.findAll(".noa-diff-panel");
      expect(panels).toHaveLength(1);
      // The one panel is B's: its all-additions diff, under B's row.
      expect(panels[0]!.text()).toContain("# demo");
      expect(panels[0]!.text()).not.toContain("const answer = 42;");
      expect(row(wrapper, "src/a.ts").attributes("aria-expanded")).toBe("false");
      expect(row(wrapper, "README.md").attributes("aria-expanded")).toBe("true");
      expect(pageRouter.currentRoute.value.query["file"]).toBe("README.md");
    } finally {
      wrapper.unmount();
    }
  });

  it("a binary file and a truncated diff say so instead of rendering hunks", async () => {
    // The three answers the panel must not mistake for content: binary, the
    // oversize-blob verdict, and a (defensive) verdict that still carries
    // hunks -- the copy is the whole story in every one of them.
    const answers = [BINARY_DIFF, TRUNCATED_DIFF, TRUNCATED_WITH_HUNKS];
    let answer = 0;
    hub.respond = (call) =>
      call.method === "diff.file"
        ? answers[Math.min(answer++, answers.length - 1)]!
        : mrResponder()(call);
    const { wrapper } = await mountPage(MergeRequestDetailView, "/merge-requests/7?tab=changes");
    try {
      const panel = () => wrapper.find(".noa-diff-panel");
      const headFileButtons = () =>
        wrapper.findAll("button").filter((button) => button.text() === "Open the HEAD file");
      // Before any panel: only the added row offers the HEAD file.
      expect(headFileButtons()).toHaveLength(1);
      await row(wrapper, "src/a.ts").trigger("click");
      await settle(3);
      expect(panel().text()).toContain("Binary file — no line diff to show.");
      expect(wrapper.find(".hk-diff-viewer").exists()).toBe(false);
      // A binary answer offers no HEAD door: the viewer renders text only,
      // so the door could never work. Only the added row keeps its own.
      expect(headFileButtons()).toHaveLength(1);

      await row(wrapper, "src/a.ts").trigger("click");
      await settle();
      await row(wrapper, "src/a.ts").trigger("click");
      await settle(3);
      expect(panel().text()).toContain("This diff is too large to show inline.");
      expect(wrapper.find(".hk-diff-viewer").exists()).toBe(false);
      // A truncated answer cannot vouch for the HEAD blob (an oversize blob
      // is truncated too, and blob.get would 404 on it), so the modified
      // row offers no door -- the snapshot browser still reaches the file.
      expect(headFileButtons()).toHaveLength(1);

      await row(wrapper, "src/a.ts").trigger("click");
      await settle();
      await row(wrapper, "src/a.ts").trigger("click");
      await settle(3);
      expect(panel().text()).toContain("This diff is too large to show inline.");
      expect(panel().findAll(".hk-diff-viewer__line")).toHaveLength(0);
      expect(wrapper.find(".hk-diff-viewer").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("a failed diff read is an inline error with a retry that reads again", async () => {
    let fail = true;
    hub.respond = (call) => {
      if (call.method === "diff.file" && fail) throw internalRefusal("diff.file");
      return mrResponder()(call);
    };
    const { wrapper } = await mountPage(MergeRequestDetailView, "/merge-requests/7?tab=changes");
    try {
      await row(wrapper, "src/a.ts").trigger("click");
      await settle(3);
      const panel = wrapper.find(".noa-diff-panel");
      expect(panel.text()).toContain("Server error");
      fail = false;
      await panel.findAll("button").find((button) => button.text() === "Retry")!.trigger("click");
      await settle(3);
      expect(wrapper.find(".noa-diff-panel .hk-diff-viewer").exists()).toBe(true);
      expect(hub.calls("diff.file")).toHaveLength(2);
    } finally {
      wrapper.unmount();
    }
  });

  it("a deleted path expands into the server's deletion hunks", async () => {
    const { wrapper, pageRouter } = await mountPage(MergeRequestDetailView, "/merge-requests/7?tab=changes");
    try {
      await row(wrapper, "old.txt").trigger("click");
      await settle(3);
      // The head has no such file, but the SERVER answers the removal: the
      // row reads the pair like any other, so a reader sees WHAT was lost.
      expect(hub.calls("diff.file").map((call) => call.params)).toEqual([
        { base: "noa_base", head: "noa_snap1", path: "old.txt" },
      ]);
      const viewer = wrapper.find(".noa-diff-panel .hk-diff-viewer");
      expect(viewer.exists()).toBe(true);
      expect(viewer.findAll(".hk-diff-viewer__line").map((line) => line.attributes("data-kind"))).toEqual([
        "del",
        "del",
      ]);
      expect(viewer.text()).toContain("obsolete");
      expect(wrapper.find(".noa-diff-panel").text()).not.toContain("Removed in this change.");
      // A deleted path has no HEAD file: its row never offers that door,
      // while the added row keeps its own.
      const deletedCell = wrapper
        .findAll(".noa-file-cell")
        .find((cell) => cell.text().startsWith("old.txt"))!;
      expect(
        deletedCell.findAll("button").filter((button) => button.text() === "Open the HEAD file"),
      ).toHaveLength(0);
      expect(
        wrapper.findAll("button").filter((button) => button.text() === "Open the HEAD file"),
      ).toHaveLength(1);
      // No object walk: the server resolved the path on both sides.
      expect(hub.calls("snapshots.get")).toHaveLength(0);
      expect(hub.calls("tree.list")).toHaveLength(0);
      expect(hub.calls("blob.get")).toHaveLength(0);
      expect(pageRouter.currentRoute.value.query["file"]).toBe("old.txt");
    } finally {
      wrapper.unmount();
    }
  });

  it("a deleted path adopts no diff read still in flight for an earlier file", async () => {
    // The reader opens a file whose diff read is slow, then a deleted path:
    // the late hunks belong to a file the reader left and must not land
    // over the deletion the second read produced.
    const immediate = hub.respond;
    let held = 0;
    let release!: (value: unknown) => void;
    hub.respond = (call) => {
      if (call.method === "diff.file" && held++ === 0) {
        return new Promise((resolve) => {
          release = resolve;
        });
      }
      return immediate(call);
    };
    const { wrapper } = await mountPage(MergeRequestDetailView, "/merge-requests/7?tab=changes");
    try {
      await row(wrapper, "src/a.ts").trigger("click");
      await settle(3);
      // The read is in flight: the panel shows its skeleton.
      expect(release).toBeTruthy();
      expect(wrapper.find(".noa-diff-skeleton").exists()).toBe(true);
      await row(wrapper, "old.txt").trigger("click");
      await settle(3);
      const kinds = () =>
        wrapper
          .find(".noa-diff-panel")
          .findAll(".hk-diff-viewer__line")
          .map((line) => line.attributes("data-kind"));
      expect(kinds()).toEqual(["del", "del"]);
      release(FILE_DIFF);
      await settle(3);
      // The stale hunks were dropped: the panel still shows the deletion.
      expect(kinds()).toEqual(["del", "del"]);
    } finally {
      wrapper.unmount();
    }
  });

  it("a gitlink row says submodule pointer and offers no HEAD file", async () => {
    // A submodule bump answers `binary` on the server (a gitlink id is a
    // commit, not file contents). The panel must name that for what it is,
    // and neither promise a HEAD read nor offer a door that could only 404.
    hub.respond = (call) => {
      switch (call.method) {
        case "diff.pr":
          return { ...DIFF, files: [{ path: "vendor", kind: "modified" }] };
        case "diff.file":
          return { path: "vendor", binary: true, truncated: false, hunks: [] };
        case "tree.list":
          return {
            path: "",
            entries: [{ name: "vendor", kind: "gitlink", id: "commit-1", path: "vendor" }],
          };
        default:
          return mrResponder()(call);
      }
    };
    const { wrapper } = await mountPage(MergeRequestDetailView, "/merge-requests/7?tab=changes");
    try {
      const headFileButtons = () =>
        wrapper.findAll("button").filter((button) => button.text() === "Open the HEAD file");
      // Nothing is open yet, and a modified row has no door by default.
      expect(headFileButtons()).toHaveLength(0);
      await row(wrapper, "vendor").trigger("click");
      await settle(3);
      expect(wrapper.find(".noa-diff-panel").text()).toContain("Submodule pointer");
      expect(wrapper.find(".noa-diff-panel").text()).not.toContain("Binary file");
      expect(wrapper.find(".hk-diff-viewer").exists()).toBe(false);
      // The head entry is a commit: no HEAD door, even after the panel
      // resolved the row.
      expect(headFileButtons()).toHaveLength(0);
      // Telling a gitlink from binary content needs the head entry's kind.
      expect(hub.calls("snapshots.get").map((call) => call.params)).toEqual([{ id: "noa_snap1" }]);
      expect(hub.calls("tree.list").map((call) => call.params)).toEqual([{ hash: "tree-1" }]);
      expect(hub.calls("blob.get")).toHaveLength(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("an added file keeps the viewer: its button walks snapshot -> tree -> blob", async () => {
    const { wrapper } = await mountPage(MergeRequestDetailView, "/merge-requests/7?tab=changes");
    try {
      // Only the added row carries the affordance.
      const viewers = wrapper.findAll("button").filter((button) => button.text() === "Open the HEAD file");
      expect(viewers).toHaveLength(1);
      await viewers[0]!.trigger("click");
      await settle(3);
      expect(hub.calls("diff.file")).toHaveLength(0);
      expect(hub.calls("snapshots.get").map((call) => call.params)).toEqual([{ id: "noa_snap1" }]);
      // README.md sits at the root: one listing of the root, path pruned.
      expect(hub.calls("tree.list").map((call) => call.params)).toEqual([{ hash: "tree-1" }]);
      expect(hub.calls("blob.get").map((call) => call.params)).toEqual([{ hash: "blob-readme" }]);
      expect(document.querySelector(".noa-file-view")?.textContent).toBe(FILE_TEXT);
    } finally {
      wrapper.unmount();
    }
  });
  
  it("an open panel re-reads its hunks when the compared pair changes", async () => {
    // A merge re-points the summary at the merge snapshot and its first
    // parent. The panel was read for the OLD pair: leaving its hunks up
    // while the summary names the new one would be a lie.
    const pairs = [
      { ...DIFF, base: "noa_base", head: "noa_snap1", source: "head-tip" },
      { ...DIFF, base: "noa_parent", head: "noa_merged", source: "merge-snapshot" },
    ];
    let reads = 0;
    const base = mrResponder();
    hub.respond = (call) => {
      switch (call.method) {
        case "prs.get":
          return MR;
        case "prs.merge":
          return MERGED_MR;
        case "diff.pr":
          return pairs[Math.min(reads++, pairs.length - 1)]!;
        default:
          return base(call);
      }
    };
    const { wrapper } = await mountPage(MergeRequestDetailView, "/merge-requests/7?tab=changes");
    try {
      await row(wrapper, "src/a.ts").trigger("click");
      await settle(3);
      expect(hub.calls("diff.file").map((call) => call.params)).toEqual([
        { base: "noa_base", head: "noa_snap1", path: "src/a.ts" },
      ]);
      const merge = wrapper.findAll("button").find((button) => button.text() === "Merge (squash)")!;
      expect(merge).toBeTruthy();
      await merge.trigger("click");
      await settle(6);
      // The re-read named the merged pair, and the open file followed it.
      expect(hub.calls("diff.pr").length).toBeGreaterThanOrEqual(2);
      expect(hub.calls("diff.file").map((call) => call.params)).toEqual([
        { base: "noa_base", head: "noa_snap1", path: "src/a.ts" },
        { base: "noa_parent", head: "noa_merged", path: "src/a.ts" },
      ]);
      // The summary and the panel agree: both are about the merged pair.
      expect(wrapper.text()).toContain("Comparing the merge snapshot against its first parent");
      expect(wrapper.find(".noa-diff-panel .hk-diff-viewer").exists()).toBe(true);
      expect(row(wrapper, "src/a.ts").attributes("aria-expanded")).toBe("true");
    } finally {
      wrapper.unmount();
    }
  });

  it("a pair re-read that drops the open path closes the panel and the ?file=", async () => {
    // A merge re-points the compared pair AND the new list no longer holds
    // the open file (the merged request changed a different set). The panel
    // must close instead of standing under a summary that does not list it,
    // and the URL must stop naming a file that is no longer there.
    const lists = [
      { ...DIFF, base: "noa_base", head: "noa_snap1", source: "head-tip" },
      {
        ...DIFF,
        base: "noa_parent",
        head: "noa_merged",
        source: "merge-snapshot",
        files: [{ path: "kept.md", kind: "added" as const }],
      },
    ];
    let reads = 0;
    const base = mrResponder();
    hub.respond = (call) => {
      switch (call.method) {
        case "prs.get":
          return MR;
        case "prs.merge":
          return MERGED_MR;
        case "diff.pr":
          return lists[Math.min(reads++, lists.length - 1)]!;
        default:
          return base(call);
      }
    };
    const { wrapper, pageRouter } = await mountPage(
      MergeRequestDetailView,
      "/merge-requests/7?tab=changes",
    );
    try {
      await row(wrapper, "src/a.ts").trigger("click");
      await settle(3);
      expect(wrapper.find(".noa-diff-panel").exists()).toBe(true);
      expect(pageRouter.currentRoute.value.query["file"]).toBe("src/a.ts");
      const merge = wrapper.findAll("button").find((button) => button.text() === "Merge (squash)")!;
      await merge.trigger("click");
      await settle(6);
      // The path is gone from the list: no panel, no ?file=, and no re-read
      // for a file the new list does not name.
      expect(hub.calls("diff.pr").length).toBeGreaterThanOrEqual(2);
      expect(wrapper.find(".noa-diff-panel").exists()).toBe(false);
      expect(pageRouter.currentRoute.value.query["file"]).toBeUndefined();
      expect(hub.calls("diff.file").map((call) => call.params)).toEqual([
        { base: "noa_base", head: "noa_snap1", path: "src/a.ts" },
      ]);
    } finally {
      wrapper.unmount();
    }
  });

  it("badges a line its thread hangs on, and a merged request opens no composer", async () => {
    const anchor: ThreadAnchor = {
      path: "src/a.ts",
      old_line: null,
      new_line: 2,
      head_tree: "tree-head",
      line_text: "const answer = 42;",
    };
    const opened: PrThread = {
      id: 1,
      anchor,
      posts: [{ seq: 1, author: "bob", body: "why?", created_us: 1_700_000_000_000_000 }],
      resolved_by: null,
      resolved_us: null,
      created_us: 1_700_000_000_000_000,
    };
    const base = mrResponder();
    hub.respond = (call) => {
      switch (call.method) {
        case "prs.get":
          return MERGED_MR;
        case "prs.threads.list":
          return { head_tree: "tree-head", threads: [opened] };
        default:
          return base(call);
      }
    };
    const { wrapper } = await mountPage(
      MergeRequestDetailView,
      "/merge-requests/7?tab=changes&file=src/a.ts",
    );
    try {
      // The Changes tab reads the thread list beside the diff.
      expect(hub.calls("prs.threads.list").map((call) => call.params)).toEqual([{ number: 7 }]);
      const addition = () =>
        wrapper
          .findAll(".hk-diff-viewer__line")
          .find((line) => line.attributes("data-kind") === "add")!;
      expect(addition().attributes("data-annotated")).toBe("new");
      expect(addition().find(".hk-diff-viewer__anno").exists()).toBe(true);
      // The request is merged: the badge stays, the composer never opens.
      await addition().find(".hk-diff-viewer__anno").trigger("click");
      await settle();
      expect(wrapper.find(".noa-thread-composer").exists()).toBe(false);
      expect(hub.calls("prs.threads.create")).toHaveLength(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("re-reads the thread list with the pair when the open panel follows a merge", async () => {
    const anchor: ThreadAnchor = {
      path: "src/a.ts",
      old_line: null,
      new_line: 2,
      head_tree: "tree-head",
      line_text: "const answer = 42;",
    };
    const opened: PrThread = {
      id: 1,
      anchor,
      posts: [{ seq: 1, author: "bob", body: "why?", created_us: 1_700_000_000_000_000 }],
      resolved_by: null,
      resolved_us: null,
      created_us: 1_700_000_000_000_000,
    };
    const pairs = [
      { ...DIFF, base: "noa_base", head: "noa_snap1", source: "head-tip" },
      { ...DIFF, base: "noa_parent", head: "noa_merged", source: "merge-snapshot" },
    ];
    const heads = ["tree-head", "tree-merged"];
    let pairReads = 0;
    let headReads = 0;
    const base = mrResponder();
    hub.respond = (call) => {
      switch (call.method) {
        case "prs.get":
          return MR;
        case "prs.merge":
          return MERGED_MR;
        case "diff.pr":
          return pairs[Math.min(pairReads++, pairs.length - 1)]!;
        case "prs.threads.list":
          return { head_tree: heads[Math.min(headReads++, heads.length - 1)], threads: [opened] };
        default:
          return base(call);
      }
    };
    const { wrapper } = await mountPage(
      MergeRequestDetailView,
      "/merge-requests/7?tab=changes&file=src/a.ts",
    );
    try {
      const addition = () =>
        wrapper
          .findAll(".hk-diff-viewer__line")
          .find((line) => line.attributes("data-kind") === "add")!;
      expect(addition().find(".hk-diff-viewer__anno").exists()).toBe(true);
      const merge = wrapper.findAll("button").find((button) => button.text() === "Merge (squash)")!;
      await merge.trigger("click");
      await settle(6);
      // The list rode the same re-read as the diff and named the merged
      // head tree, against which the old-head anchor is outdated.
      expect(hub.count("prs.threads.list")).toBeGreaterThanOrEqual(2);
      expect(hub.calls("diff.file").map((call) => call.params)).toEqual([
        { base: "noa_base", head: "noa_snap1", path: "src/a.ts" },
        { base: "noa_parent", head: "noa_merged", path: "src/a.ts" },
      ]);
      expect(wrapper.find(".hk-diff-viewer").exists()).toBe(true);
      expect(addition().attributes("data-annotated")).toBeUndefined();
      expect(wrapper.find(".hk-diff-viewer__anno").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("registers no section strip while the request is missing", async () => {
    hub.respond = (call) => {
      if (call.method === "prs.get") throw statusRefusal(404, "PR not found: #9")("prs.get");
      return mrResponder()(call);
    };
    const { wrapper } = await mountPage(MergeRequestDetailView, "/merge-requests/9");
    try {
      // The page rendered its not-found state, and the footer zone stayed
      // empty: a missing request has no sections to switch between, so a
      // dead switcher would be a lie.
      expect(wrapper.text()).toContain("Not found");
      expect(wrapper.find(".test-footer").text()).toBe("");
      expect(wrapper.findAll(".test-footer [role=tab]")).toHaveLength(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("a failed commits read is an error, not an empty verdict", async () => {
    hub.respond = (call) => {
      if (call.method === "snapshots.list") throw internalRefusal("snapshots.list");
      return mrResponder()(call);
    };
    const { wrapper } = await mountPage(MergeRequestDetailView, "/merge-requests/7?tab=commits");
    try {
      const text = wrapper.text();
      expect(text).toContain("Server error");
      expect(text).not.toContain("No commits distinguish this branch from its base.");
      expect(wrapper.findAll("button").some((button) => button.text() === "Retry")).toBe(true);
    } finally {
      wrapper.unmount();
    }
  });

  it("a merged request is honest about comparing its merge snapshot", async () => {
    hub.respond = (call) => (call.method === "prs.get" ? MERGED_MR : mrResponder("merge-snapshot")(call));
    const { wrapper } = await mountPage(MergeRequestDetailView, "/merge-requests/7?tab=changes");
    try {
      expect(wrapper.text()).toContain("Comparing the merge snapshot against its first parent");
    } finally {
      wrapper.unmount();
    }
  });
});

// Slice 3c's discussion tab on the real page: the composer posts through
// `prs.comments.create` and the list grows newest-last; a verdict submits
// through `prs.review.submit`, flips the reviewer pill and re-reads the
// summary; the summary's blocking reasons render, the Overview chip links
// into the tab and the header merge button wears the first reason while
// staying enabled; a reader sees everything and writes nothing.

describe("merge request discussion", () => {
  let hub: FakeRpcHub;

  const COMMENT: PrComment = { seq: 1, author: "bob", body: "first!", created_us: 1_700_000_000_000_000 };
  const CHANGE_REQUEST: PrReview = { author: "bob", verdict: "changes_requested", head: "tree-a", created_us: 1 };
  const BLOCKED: ReviewSummary = {
    approvals: 0,
    changes_requested: 1,
    stale: 0,
    required: 1,
    can_merge: false,
    blocking: ["needs 1 more approval", "bob requested changes"],
  };
  const OPEN: ReviewSummary = { approvals: 1, changes_requested: 0, stale: 0, required: 1, can_merge: true, blocking: [] };
  const THREAD_HEAD = "tree-head";
  const THREAD_ANCHOR: ThreadAnchor = {
    path: "src/lib.rs",
    old_line: 10,
    new_line: 12,
    head_tree: THREAD_HEAD,
    line_text: "let answer = 42;",
  };
  const OPEN_POST: PrPost = {
    seq: 1,
    author: "bob",
    body: "why this?",
    created_us: 1_700_000_000_000_000,
  };
  const OPEN_THREAD: PrThread = {
    id: 1,
    anchor: THREAD_ANCHOR,
    posts: [OPEN_POST],
    resolved_by: null,
    resolved_us: null,
    created_us: 1_700_000_000_000_000,
  };

  beforeEach(() => {
    installNoaI18n();
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
  });

  /** The record plus the discussion reads: the page's whole surface. */
  function responder(comments: PrComment[], reviews: PrReview[], summary: ReviewSummary): Responder {
    return (call) => (call.method === "prs.get" ? MR : discussionResponder(comments, reviews, summary)(call));
  }

  /** The same reads with the thread list the test owns (`head_tree` the
   *  diff pair the console is viewing). */
  function threadsResponder(
    threads: () => PrThread[],
    headTree = THREAD_HEAD,
    comments: PrComment[] = [],
    reviews: PrReview[] = [],
    summary: ReviewSummary = OPEN,
  ): Responder {
    return (call) => {
      if (call.method === "prs.threads.list") return { head_tree: headTree, threads: threads() };
      return responder(comments, reviews, summary)(call);
    };
  }

  /** Mount the page as a given identity (the role the server granted). */
  async function mountAs(identity: { name: string; role: "admin" | "operator" | "reader" }, path: string) {
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = identity;
    return mountPage(MergeRequestDetailView, path, pinia);
  }

  const button = (wrapper: ReturnType<typeof mount>, label: string) =>
    wrapper.findAll("button").find((candidate) => candidate.text() === label);

  it("posts a comment on Enter and the list grows newest-last", async () => {
    let comments: PrComment[] = [COMMENT];
    hub.respond = (call) => {
      if (call.method === "prs.comments.create") {
        const posted = call.params as { body: string };
        comments = [...comments, { seq: 2, author: "ada", body: posted.body, created_us: 2 }];
        return comments[1];
      }
      return responder(comments, [], OPEN)(call);
    };
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      expect(wrapper.text()).toContain("first!");
      // An empty draft keeps the submit disabled.
      expect(button(wrapper, "Comment")!.attributes("disabled")).toBeDefined();
      const textarea = wrapper.find(".noa-comment-composer:not(.noa-thread-start):not(.noa-thread-reply) textarea");
      await textarea.setValue("  second  ");
      await textarea.trigger("keydown", { key: "Enter" });
      await settle();
      // The draft is trimmed before it leaves; the server would refuse an
      // empty one and trims anyway.
      expect(hub.calls("prs.comments.create").map((call) => call.params)).toEqual([{ number: 7, body: "second" }]);
      const bodies = wrapper.findAll(".noa-comment .noa-prose").map((node) => node.text());
      expect(bodies).toEqual(["first!", "second"])
      expect(wrapper.findAll(".noa-comment-author").map((node) => node.text())).toEqual(["bob", "ada"]);
      expect((wrapper.find(".noa-comment-composer:not(.noa-thread-start):not(.noa-thread-reply) textarea").element as HTMLTextAreaElement).value).toBe("");
    } finally {
      wrapper.unmount();
    }
  });

  it("submits a verdict: the reviewer pill flips and the summary follows", async () => {
    let reviews: PrReview[] = [CHANGE_REQUEST];
    let summary = BLOCKED;
    hub.respond = (call) => {
      if (call.method === "prs.review.submit") {
        reviews = [{ author: "ada", verdict: (call.params as { verdict: PrReview["verdict"] }).verdict, head: "tree-b", created_us: 2 }];
        summary = OPEN;
        return reviews[0];
      }
      return responder([], reviews, summary)(call);
    };
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      // Blocked: the amber light, the count line, the server's reasons.
      expect(wrapper.find(".noa-review-gate .hk-status-pill-warn").exists()).toBe(true);
      expect(wrapper.text()).toContain("Merge blocked by review");
      // The count nouns are inflected by their number: one change request.
      expect(wrapper.text()).toContain("0 of 1 approvals · 1 change request");
      expect(wrapper.findAll(".noa-review-reasons li").map((li) => li.text())).toEqual([
        "needs 1 more approval",
        "bob requested changes",
      ]);

      await button(wrapper, "Approve")!.trigger("click");
      await settle();
      expect(hub.calls("prs.review.submit").map((call) => call.params)).toEqual([{ number: 7, verdict: "approved" }]);
      // The verdict landed: the page re-read the summary, the gate is open.
      expect(hub.count("prs.review.summary")).toBe(2);
      expect(wrapper.find(".noa-review-gate .hk-status-pill-ok").exists()).toBe(true);
      expect(wrapper.text()).toContain("Review gate passed");
      expect(wrapper.text()).toContain("1 of 1 approvals · 0 change requests");
      expect(wrapper.find(".noa-review-reasons").exists()).toBe(false);
      // The reviewer list carries the latest verdict with its pill; the
      // chosen verdict is the primary button.
      const mine = wrapper.findAll(".noa-reviewer").find((row) => row.text().includes("ada"));
      expect(mine!.find(".hk-status-pill-ok").exists()).toBe(true);
      expect(mine!.text()).toContain("Approved");
      expect(button(wrapper, "Approve")!.classes("hk-btn-primary")).toBe(true);
      expect(button(wrapper, "Request changes")!.classes("hk-btn-outline")).toBe(true);
    } finally {
      wrapper.unmount();
    }
  });

  it("says how many approvals are for an older head when the head moved", async () => {
    const STALE: ReviewSummary = {
      approvals: 0,
      changes_requested: 0,
      stale: 1,
      required: 1,
      can_merge: false,
      blocking: ["needs 1 more approval", "head has moved: 1 approval is for an older head"],
    };
    hub.respond = responder([], [], STALE);
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      expect(wrapper.find(".noa-review-gate .hk-status-pill-warn").exists()).toBe(true);
      expect(wrapper.text()).toContain("1 approval(s) are for an older head");
      // The reasons are still listed: the stale line explains the count, it
      // does not replace the server's blocking reasons.
      expect(wrapper.findAll(".noa-review-reasons li").map((li) => li.text())).toEqual([
        "needs 1 more approval",
        "head has moved: 1 approval is for an older head",
      ]);
    } finally {
      wrapper.unmount();
    }
  });

  it("the Overview chip links into the discussion and the header merge button wears the first reason", async () => {
    hub.respond = responder([], [CHANGE_REQUEST], BLOCKED);
    const { wrapper, pageRouter } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7");
    try {
      const chip = wrapper.find(".noa-review-chip");
      expect(chip.exists()).toBe(true);
      expect(chip.text()).toContain("Review: 0 of 1 approvals");
      expect(chip.find(".hk-status-pill-warn").exists()).toBe(true);
      await chip.trigger("click");
      await settle();
      expect(pageRouter.currentRoute.value.query["tab"]).toBe("discussion");

      // The server is the gate: the button stays enabled, titled with the
      // first blocking reason, and still fires the merge.
      const merge = button(wrapper, "Merge (squash)")!;
      expect(merge.attributes("disabled")).toBeUndefined();
      expect(merge.attributes("title")).toBe("needs 1 more approval");
      hub.respond = (call) => {
        if (call.method === "prs.merge") throw statusRefusal(422, "merge blocked: 0 of 1 approvals (1 change request)")("prs.merge");
        return responder([], [CHANGE_REQUEST], BLOCKED)(call);
      };
      await merge.trigger("click");
      await settle();
      expect(hub.calls("prs.merge")).toHaveLength(1);
      expect(wrapper.text()).toContain("merge blocked: 0 of 1 approvals (1 change request)");
    } finally {
      wrapper.unmount();
    }
  });

  it("a reader sees the discussion and writes nothing", async () => {
    hub.respond = responder([COMMENT], [CHANGE_REQUEST], BLOCKED);
    const { wrapper } = await mountAs({ name: "robin", role: "reader" }, "/merge-requests/7?tab=discussion");
    try {
      expect(wrapper.text()).toContain("Discussion is read-only for your role.");
      expect(wrapper.find(".noa-comment-composer:not(.noa-thread-start):not(.noa-thread-reply) textarea").exists()).toBe(false);
      expect(button(wrapper, "Comment")).toBeUndefined();
      expect(button(wrapper, "Approve")).toBeUndefined();
      expect(button(wrapper, "Request changes")).toBeUndefined();
      // Everything readable is still there.
      expect(wrapper.text()).toContain("first!");
      expect(wrapper.text()).toContain("Changes requested");
      expect(wrapper.text()).toContain("Why the merge is blocked:");
    } finally {
      wrapper.unmount();
    }
  });

  it("a summary that cannot load leaves the page standing and explains itself", async () => {
    hub.respond = (call) => {
      if (call.method === "prs.review.summary") throw statusRefusal(404, "head workspace 'work' of pull request #7 not found")("prs.review.summary");
      return responder([COMMENT], [], OPEN)(call);
    };
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      // The record (its header), the comments and the merge button all stand.
      expect(wrapper.text()).toContain("#7 Add feature");
      expect(wrapper.text()).toContain("first!");
      const merge = button(wrapper, "Merge (squash)")!;
      expect(merge.attributes("title")).toBeUndefined();
      expect(wrapper.find(".noa-review-chip").exists()).toBe(false);
      // The panel names the failure (the console's error copy) and offers
      // the retry.
      expect(wrapper.text()).toContain("Not found — The resource you asked for does not exist on this server.");
      hub.respond = responder([COMMENT], [], OPEN);
      await button(wrapper, "Retry")!.trigger("click");
      await settle();
      expect(wrapper.text()).toContain("Review gate passed");
    } finally {
      wrapper.unmount();
    }
  });

  it("posts exactly once while a comment is in flight: Enter, click and Enter again", async () => {
    // Hold the write: nothing the user does while it is in flight may
    // produce a second `prs.comments.create` -- the `posting` guard is the
    // defence, the disabled controls are its face.
    let comments: PrComment[] = [COMMENT];
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    hub.respond = async (call) => {
      if (call.method === "prs.comments.create") {
        await held;
        const posted = call.params as { body: string };
        comments = [...comments, { seq: 2, author: "ada", body: posted.body, created_us: 2 }];
        return comments[1];
      }
      return responder(comments, [], OPEN)(call);
    };
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      const textarea = wrapper.find(".noa-comment-composer:not(.noa-thread-start):not(.noa-thread-reply) textarea");
      await textarea.setValue("once");
      await textarea.trigger("keydown", { key: "Enter" });
      await settle();
      expect(hub.calls("prs.comments.create")).toHaveLength(1);
      // In flight: the composer and the submit are disabled, and the button
      // says so.
      expect(wrapper.find(".noa-comment-composer:not(.noa-thread-start):not(.noa-thread-reply) textarea").attributes("disabled")).toBeDefined();
      const posting = button(wrapper, "Posting…")!;
      expect(posting).toBeTruthy();
      expect(posting.attributes("disabled")).toBeDefined();
      // Enter again and click the submit: still the one call.
      await wrapper.find(".noa-comment-composer:not(.noa-thread-start):not(.noa-thread-reply) textarea").trigger("keydown", { key: "Enter" });
      await posting.trigger("click");
      await settle();
      expect(hub.calls("prs.comments.create")).toHaveLength(1);
      release();
      await settle();
      expect(hub.calls("prs.comments.create")).toHaveLength(1);
      expect(wrapper.findAll(".noa-comment .noa-prose").map((node) => node.text())).toEqual(["first!", "once"]);
    } finally {
      wrapper.unmount();
    }
  });

  it("absorbs two Enter presses dispatched in the same tick", async () => {
    // The disabled control cannot be clicked twice (Vue Test Utils skips a
    // disabled element), so the guard itself must be pinned: two keydowns
    // dispatched synchronously on the textarea, before any re-render.
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    let created = 0;
    hub.respond = async (call) => {
      if (call.method === "prs.comments.create") {
        created += 1;
        await held;
        return { seq: 2, author: "ada", body: "twice?", created_us: 2 };
      }
      return responder([COMMENT], [], OPEN)(call);
    };
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      const textarea = wrapper.find(".noa-comment-composer:not(.noa-thread-start):not(.noa-thread-reply) textarea");
      await textarea.setValue("twice?");
      const element = textarea.element as HTMLTextAreaElement;
      element.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
      element.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
      await settle();
      expect(created).toBe(1);
      expect(hub.calls("prs.comments.create")).toHaveLength(1);
      release();
      await settle();
    } finally {
      wrapper.unmount();
    }
  });

  it("labels the verdict button as submitting while its verdict is in flight", async () => {
    let reviews: PrReview[] = [];
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    hub.respond = async (call) => {
      if (call.method === "prs.review.submit") {
        await held;
        reviews = [{ author: "ada", verdict: "approved", head: "tree-b", created_us: 2 }];
        return reviews[0];
      }
      return responder([], reviews, OPEN)(call);
    };
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      await button(wrapper, "Approve")!.trigger("click");
      await settle();
      // The active verdict wears the submitting label; both verdicts are
      // disabled while one is in flight.
      const submitting = button(wrapper, "Submitting…")!;
      expect(submitting).toBeTruthy();
      expect(submitting.attributes("disabled")).toBeDefined();
      expect(button(wrapper, "Approve")).toBeUndefined();
      expect(button(wrapper, "Request changes")!.attributes("disabled")).toBeDefined();
      expect(hub.calls("prs.review.submit")).toHaveLength(1);
      release();
      await settle();
      expect(button(wrapper, "Approve")).toBeTruthy();
      expect(button(wrapper, "Submitting…")).toBeUndefined();
    } finally {
      wrapper.unmount();
    }
  });

  it("a request that is no longer open shows its discussion and writes nothing", async () => {
    for (const state of ["merged", "closed"]) {
      hub.respond = (call) =>
        call.method === "prs.get" ? { ...MR, state } : responder([COMMENT], [CHANGE_REQUEST], BLOCKED)(call);
      const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
      try {
        // Not the role note: the state is why.
        expect(wrapper.text()).toContain("The request is no longer open, so the discussion is read-only.");
        expect(wrapper.text()).not.toContain("for your role");
        expect(wrapper.find(".noa-comment-composer:not(.noa-thread-start):not(.noa-thread-reply) textarea").exists()).toBe(false);
        expect(button(wrapper, "Comment")).toBeUndefined();
        expect(button(wrapper, "Approve")).toBeUndefined();
        expect(button(wrapper, "Request changes")).toBeUndefined();
        // Everything readable is still there.
        expect(wrapper.text()).toContain("first!");
        expect(wrapper.text()).toContain("Changes requested");
        expect(wrapper.text()).toContain("Why the merge is blocked:");
      } finally {
        wrapper.unmount();
      }
    }
  });

  it("an unreadable base policy is a closed gate: a red light and the server's reason", async () => {
    const reason =
      "base policy is unreadable: TOML parse error at line 2, column 24: invalid type: string \"one\", expected u32 (.noa/policy.toml), fix it on the base branch";
    hub.respond = responder([], [], { approvals: 0, changes_requested: 0, stale: 0, required: null, can_merge: false, blocking: [reason] });
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7");
    try {
      // The chip carries the red light without a number; the header button
      // wears the reason.
      const chip = wrapper.find(".noa-review-chip");
      expect(chip.exists()).toBe(true);
      expect(chip.text()).toContain("Review");
      expect(chip.find(".hk-status-pill-error").exists()).toBe(true);
      expect(button(wrapper, "Merge (squash)")!.attributes("title")).toBe(reason);
      await chip.trigger("click");
      await settle();
      expect(wrapper.find(".noa-review-gate .hk-status-pill-error").exists()).toBe(true);
      expect(wrapper.text()).toContain("Merge blocked by review");
      expect(wrapper.text()).toContain("Merge policy unreadable · 0 approvals · 0 change requests");
      expect(wrapper.findAll(".noa-review-reasons li").map((li) => li.text())).toEqual([reason]);
    } finally {
      wrapper.unmount();
    }
  });

  it("an ungated policy shows the ungated line and a neutral light", async () => {
    hub.respond = responder([], [CHANGE_REQUEST], { approvals: 0, changes_requested: 1, stale: 0, required: 0, can_merge: true, blocking: [] });
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      expect(wrapper.text()).toContain("No approval gate · 0 approvals · 1 change request");
      expect(wrapper.find(".noa-review-gate .hk-status-pill-unknown").exists()).toBe(true);
      expect(wrapper.find(".noa-review-reasons").exists()).toBe(false);
      expect(button(wrapper, "Merge (squash)")!.attributes("title")).toBeUndefined();
    } finally {
      wrapper.unmount();
    }
  });

  it("renders each thread anchor, its pills and its posts", async () => {
    const threads: PrThread[] = [
      OPEN_THREAD,
      {
        id: 2,
        anchor: { path: "old.txt", old_line: 4, new_line: null, head_tree: "tree-old", line_text: "obsolete" },
        posts: [{ seq: 1, author: "erin", body: "gone?", created_us: 1_700_000_100_000_000 }],
        resolved_by: null,
        resolved_us: null,
        created_us: 1_700_000_100_000_000,
      },
      {
        id: 3,
        anchor: { ...THREAD_ANCHOR, path: "src/done.rs", new_line: 7 },
        posts: [{ seq: 1, author: "bob", body: "fixed", created_us: 1_700_000_200_000_000 }],
        resolved_by: "ada",
        resolved_us: 1_700_000_300_000_000,
        created_us: 1_700_000_200_000_000,
      },
    ];
    hub.respond = threadsResponder(() => threads);
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      // The threads card sits above the comments card in the main column.
      expect(wrapper.findAll(".hk-card-title").map((node) => node.text())).toEqual(["Threads", "Comments", "Review"]);
      const rows = wrapper.findAll(".noa-thread");
      expect(rows).toHaveLength(3);
      // `path:line`: the head line when the anchor names one, the base line
      // for a deletion-only anchor.
      expect(rows.map((row) => row.find(".noa-thread-anchor").text())).toEqual([
        "src/lib.rs:12",
        "old.txt:4",
        "src/done.rs:7",
      ]);
      // Outdated is derived: only the thread anchored on another head wears it.
      expect(rows[0]!.find(".hk-status-pill-warn").exists()).toBe(false);
      expect(rows[1]!.find(".hk-status-pill-warn").text()).toContain("Outdated");
      expect(rows[2]!.find(".hk-status-pill-warn").exists()).toBe(false);
      // Resolved carries the resolver name in its title.
      expect(rows[0]!.find(".hk-status-pill-ok").exists()).toBe(false);
      expect(rows[2]!.find(".hk-status-pill-ok").text()).toContain("Resolved");
      expect(rows[2]!.find(".hk-status-pill-ok").attributes("title")).toBe("ada");
      // Each post shows its author, a relative time and the ProseBody.
      expect(rows[0]!.findAll(".noa-thread-post .noa-comment-author").map((node) => node.text())).toEqual(["bob"]);
      expect(rows[0]!.find(".noa-thread-post .noa-prose").text()).toBe("why this?");
      expect(rows[0]!.find(".noa-thread-post .noa-muted").text().length).toBeGreaterThan(0);
      expect(rows[1]!.find(".noa-thread-post .noa-prose").text()).toBe("gone?");
      expect(rows[2]!.find(".noa-thread-post .noa-prose").text()).toBe("fixed");
    } finally {
      wrapper.unmount();
    }
  });

  it("shows an outdated thread's line text under its label and nothing extra for a current one", async () => {
    const post = (author: string, body: string): PrPost => ({ seq: 1, author, body, created_us: 1_700_000_100_000_000 });
    const current: PrThread = {
      id: 1,
      // Current (THREAD_HEAD) WITH a text: the diff shows the line, so the
      // text must not repeat under the label.
      anchor: { path: "src/lib.rs", old_line: 10, new_line: 12, head_tree: THREAD_HEAD, line_text: "let answer = 42;" },
      posts: [post("bob", "why this?")],
      resolved_by: null,
      resolved_us: null,
      created_us: 1_700_000_000_000_000,
    };
    const outdated: PrThread = {
      id: 2,
      anchor: { path: "src/old.rs", old_line: 4, new_line: null, head_tree: "tree-old", line_text: "fn take<T>(&self) -> Option<T>" },
      posts: [post("erin", "gone?")],
      resolved_by: null,
      resolved_us: null,
      created_us: 1_700_000_100_000_000,
    };
    const outdatedWithoutText: PrThread = {
      id: 3,
      // Outdated but the server could not read the line: nothing extra.
      anchor: { path: "src/old.rs", old_line: 5, new_line: null, head_tree: "tree-old", line_text: "" },
      posts: [post("erin", "and this?")],
      resolved_by: null,
      resolved_us: null,
      created_us: 1_700_000_200_000_000,
    };
    hub.respond = threadsResponder(() => [current, outdated, outdatedWithoutText]);
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      const rows = wrapper.findAll(".noa-thread");
      expect(rows).toHaveLength(3);
      // Exactly one line text, under the outdated thread's anchor label, as
      // TEXT: the generics render escaped, never as markup.
      const lines = wrapper.findAll(".noa-thread-line");
      expect(lines).toHaveLength(1);
      expect(rows[0]!.find(".noa-thread-line").exists()).toBe(false);
      expect(rows[1]!.find(".noa-thread-line").exists()).toBe(true);
      expect(rows[2]!.find(".noa-thread-line").exists()).toBe(false);
      expect(lines[0]!.text()).toBe("fn take<T>(&self) -> Option<T>");
      expect(lines[0]!.html()).toContain("&lt;T&gt;");
      expect(lines[0]!.find("T").exists()).toBe(false);
      expect(lines[0]!.classes()).toContain("noa-mono");
      // It sits between the head row (label and pills) and the posts.
      expect(rows[1]!.find(".noa-thread-head").text()).toContain("src/old.rs:4");
      expect(rows[1]!.element.firstElementChild?.className).toBe("noa-thread-head");
      expect(rows[1]!.element.children[1]?.className).toBe("noa-thread-line noa-mono");
      expect(rows[1]!.element.children[2]?.className).toBe("noa-thread-posts");
    } finally {
      wrapper.unmount();
    }
  });
  it("draws PR-level threads beside anchored ones, request-level first", async () => {
    const prLevel: PrThread = {
      id: 9,
      anchor: null,
      posts: [{ seq: 1, author: "bob", body: "pr-level note", created_us: 1_700_000_000_000_000 }],
      resolved_by: null,
      resolved_us: null,
      created_us: 1_700_000_000_000_000,
    };
    hub.respond = threadsResponder(() => [OPEN_THREAD, prLevel]);
    const mixed = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      // Both threads render (nothing is dropped any more); the request-level
      // one comes first under its own label, the anchored one keeps path:line.
      expect(mixed.wrapper.findAll(".noa-thread")).toHaveLength(2);
      const anchors = mixed.wrapper.findAll(".noa-thread-anchor").map((el) => el.text());
      expect(anchors[0]).toBe("Request-level");
      expect(anchors[1]).toBe("src/lib.rs:12");
      expect(mixed.wrapper.text()).toContain("pr-level note");
    } finally {
      mixed.wrapper.unmount();
    }
  });
  it("shows the thread to a reader and a closed request without the write controls", async () => {
    hub.respond = threadsResponder(() => [OPEN_THREAD]);
    const reader = await mountAs({ name: "robin", role: "reader" }, "/merge-requests/7?tab=discussion");
    try {
      expect(reader.wrapper.findAll(".noa-thread")).toHaveLength(1);
      expect(reader.wrapper.find(".noa-thread .noa-prose").text()).toBe("why this?");
      expect(reader.wrapper.find(".noa-thread textarea").exists()).toBe(false);
      expect(button(reader.wrapper, "Reply")).toBeUndefined();
      expect(button(reader.wrapper, "Resolve")).toBeUndefined();
      expect(reader.wrapper.text()).toContain("Discussion is read-only for your role.");
    } finally {
      reader.wrapper.unmount();
    }
    hub.respond = (call) =>
      call.method === "prs.get" ? { ...MR, state: "closed" } : threadsResponder(() => [OPEN_THREAD])(call);
    const closed = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      expect(closed.wrapper.findAll(".noa-thread")).toHaveLength(1);
      expect(closed.wrapper.find(".noa-thread .noa-prose").text()).toBe("why this?");
      expect(closed.wrapper.find(".noa-thread textarea").exists()).toBe(false);
      expect(button(closed.wrapper, "Reply")).toBeUndefined();
      expect(button(closed.wrapper, "Resolve")).toBeUndefined();
      expect(closed.wrapper.text()).toContain("The request is no longer open, so the discussion is read-only.");
    } finally {
      closed.wrapper.unmount();
    }
    // The writer gets the composer and the resolve toggle.
    hub.respond = threadsResponder(() => [OPEN_THREAD]);
    const writer = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      expect(writer.wrapper.find(".noa-thread textarea").exists()).toBe(true);
      expect(button(writer.wrapper, "Reply")).toBeTruthy();
      expect(button(writer.wrapper, "Resolve")).toBeTruthy();
    } finally {
      writer.wrapper.unmount();
    }
  });

  it("replies on the thread and re-reads the discussion", async () => {
    let threads: PrThread[] = [OPEN_THREAD];
    hub.respond = (call) => {
      if (call.method === "prs.threads.reply") {
        const params = call.params as { number: number; thread: number; body: string };
        const target = threads.find((thread) => thread.id === params.thread)!;
        const updated: PrThread = {
          ...target,
          posts: [...target.posts, { seq: 2, author: "ada", body: params.body, created_us: 1_700_000_400_000_000 }],
        };
        threads = [updated];
        return updated;
      }
      return threadsResponder(() => threads)(call);
    };
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      expect(hub.count("prs.threads.list")).toBe(1);
      // A blank draft cannot be sent.
      expect(button(wrapper, "Reply")!.attributes("disabled")).toBeDefined();
      const textarea = wrapper.find(".noa-thread textarea");
      await textarea.setValue("  agreed  ");
      expect(button(wrapper, "Reply")!.attributes("disabled")).toBeUndefined();
      await button(wrapper, "Reply")!.trigger("click");
      await settle();
      expect(hub.calls("prs.threads.reply").map((call) => call.params)).toEqual([
        { number: 7, thread: 1, body: "agreed" },
      ]);
      // The whole discussion is re-read (list included) and the post renders.
      expect(hub.count("prs.threads.list")).toBe(2);
      expect(hub.count("prs.comments.list")).toBe(2);
      expect(hub.count("prs.reviews.list")).toBe(2);
      expect(wrapper.findAll(".noa-thread-post .noa-prose").map((node) => node.text())).toEqual([
        "why this?",
        "agreed",
      ]);
      expect(wrapper.findAll(".noa-thread-post .noa-comment-author").map((node) => node.text())).toEqual([
        "bob",
        "ada",
      ]);
      expect((wrapper.find(".noa-thread textarea").element as HTMLTextAreaElement).value).toBe("");
    } finally {
      wrapper.unmount();
    }
  });

  it("labels the reply as posting while in flight and sends once", async () => {
    let threads: PrThread[] = [OPEN_THREAD];
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    hub.respond = async (call) => {
      if (call.method === "prs.threads.reply") {
        await held;
        const params = call.params as { body: string };
        threads = [
          { ...OPEN_THREAD, posts: [...OPEN_THREAD.posts, { seq: 2, author: "ada", body: params.body, created_us: 2 }] },
        ];
        return threads[0];
      }
      return threadsResponder(() => threads)(call);
    };
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      await wrapper.find(".noa-thread textarea").setValue("once");
      await button(wrapper, "Reply")!.trigger("click");
      await settle();
      expect(hub.calls("prs.threads.reply")).toHaveLength(1);
      // In flight: the button says so and both controls are disabled.
      const posting = button(wrapper, "Posting…")!;
      expect(posting).toBeTruthy();
      expect(posting.attributes("disabled")).toBeDefined();
      expect(wrapper.find(".noa-thread textarea").attributes("disabled")).toBeDefined();
      // A second Enter and a click while it is in flight stay one call.
      await wrapper.find(".noa-thread textarea").trigger("keydown", { key: "Enter" });
      await posting.trigger("click");
      await settle();
      expect(hub.calls("prs.threads.reply")).toHaveLength(1);
      release();
      await settle();
      expect(hub.calls("prs.threads.reply")).toHaveLength(1);
      expect(wrapper.findAll(".noa-thread-post .noa-prose").map((node) => node.text())).toEqual(["why this?", "once"]);
      expect(button(wrapper, "Reply")).toBeTruthy();
    } finally {
      wrapper.unmount();
    }
  });

  it("resolves and unresolves the thread through one toggle", async () => {
    let threads: PrThread[] = [OPEN_THREAD];
    hub.respond = (call) => {
      if (call.method === "prs.threads.resolve") {
        const params = call.params as { number: number; thread: number; resolved: boolean };
        threads = [
          params.resolved
            ? { ...OPEN_THREAD, resolved_by: "ada", resolved_us: 2 }
            : { ...OPEN_THREAD, resolved_by: null, resolved_us: null },
        ];
        return threads[0];
      }
      return threadsResponder(() => threads)(call);
    };
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      expect(button(wrapper, "Resolve")).toBeTruthy();
      expect(button(wrapper, "Unresolve")).toBeUndefined();
      await button(wrapper, "Resolve")!.trigger("click");
      await settle();
      expect(hub.calls("prs.threads.resolve").map((call) => call.params)).toEqual([
        { number: 7, thread: 1, resolved: true },
      ]);
      // The re-read thread carries the resolution; the toggle flips its label.
      expect(hub.count("prs.threads.list")).toBe(2);
      expect(wrapper.find(".noa-thread .hk-status-pill-ok").text()).toContain("Resolved");
      expect(button(wrapper, "Resolve")).toBeUndefined();
      await button(wrapper, "Unresolve")!.trigger("click");
      await settle();
      expect(hub.calls("prs.threads.resolve").map((call) => call.params)).toEqual([
        { number: 7, thread: 1, resolved: true },
        { number: 7, thread: 1, resolved: false },
      ]);
      expect(hub.count("prs.threads.list")).toBe(3);
      expect(wrapper.find(".noa-thread .hk-status-pill-ok").exists()).toBe(false);
      expect(button(wrapper, "Resolve")).toBeTruthy();
    } finally {
      wrapper.unmount();
    }
  });

  // ── request-level threads (`anchor: null`) ───────────────────────────
  // The server has taken `anchor: null` since the thread store landed; the
  // card used to hide such threads because nothing could OPEN one. The
  // composer at the top of the thread list does now, and the list draws them
  // first with a request-level label instead of a path:line.
  const REQUEST_POST: PrPost = { seq: 1, author: "bob", body: "overall: ship it", created_us: 1_700_000_000_000_000 };
  const REQUEST_THREAD: PrThread = {
    id: 2,
    anchor: null,
    posts: [REQUEST_POST],
    resolved_by: null,
    resolved_us: null,
    created_us: 1_700_000_000_000_000,
  };

  it("draws a request-level thread first, labelled, and never outdated", async () => {
    hub.respond = threadsResponder(() => [OPEN_THREAD, REQUEST_THREAD]);
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      const anchors = wrapper.findAll(".noa-thread-anchor").map((el) => el.text());
      // MUT:request-level-first — dropping the null-anchor arm of the sort
      // leaves the anchored thread first and this order red.
      expect(anchors[0]).toBe("Request-level");
      expect(anchors[1]).toBe("src/lib.rs:12");
      // The request-level thread carries no outdated pill (it points at no
      // tree), the anchored one may.
      const first = wrapper.findAll(".noa-thread")[0]!;
      expect(first.find(".hk-status-pill-warn").exists()).toBe(false);
      expect(first.text()).toContain("overall: ship it");
    } finally {
      wrapper.unmount();
    }
  });

  it("opens a request-level thread from the composer with anchor null", async () => {
    let threads: PrThread[] = [];
    hub.respond = (call) => {
      if (call.method === "prs.threads.create") {
        const params = call.params as { number: number; body: string; anchor: unknown };
        threads = [{ ...REQUEST_THREAD, id: 3, posts: [{ ...REQUEST_POST, author: "ada", body: params.body }] }];
        return threads[0];
      }
      return threadsResponder(() => threads)(call);
    };
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      const field = wrapper.find(".noa-thread-start textarea");
      expect(field.exists()).toBe(true);
      await field.setValue("about the whole thing");
      await button(wrapper, "Post thread")!.trigger("click");
      await settle();
      // The wire shape the server accepts for a PR-level thread: the anchor
      // is `null`, never an empty object.
      // MUT:anchor-null-on-wire — sending `undefined` or `{}` here goes red.
      expect(hub.calls("prs.threads.create").map((call) => call.params)).toEqual([
        { number: 7, body: "about the whole thing", anchor: null },
      ]);
      expect(wrapper.find(".noa-thread").text()).toContain("about the whole thing");
      expect(hub.count("prs.threads.list")).toBe(2);
    } finally {
      wrapper.unmount();
    }
  });

  it("offers no request-level composer to a reader or on a closed request", async () => {
    hub.respond = threadsResponder(() => []);
    const reader = await mountAs({ name: "bob", role: "reader" }, "/merge-requests/7?tab=discussion");
    try {
      expect(reader.wrapper.find(".noa-thread-start").exists()).toBe(false);
      expect(hub.count("prs.threads.create")).toBe(0);
    } finally {
      reader.wrapper.unmount();
    }
    // MUT:composer-gate — removing the `canWrite` guard draws it for a reader.
    hub.respond = (call) => (call.method === "prs.get" ? MERGED_MR : threadsResponder(() => [])(call));
    const closed = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      expect(closed.wrapper.find(".noa-thread-start").exists()).toBe(false);
    } finally {
      closed.wrapper.unmount();
    }
  });

  it("surfaces the server refusal in the banner when a reply is refused", async () => {
    const refusal = "this thread already has 200 posts; at most 200 are stored";
    hub.respond = (call) => {
      if (call.method === "prs.threads.reply") throw statusRefusal(400, refusal)("prs.threads.reply");
      return threadsResponder(() => [OPEN_THREAD])(call);
    };
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      await wrapper.find(".noa-thread textarea").setValue("one more");
      await button(wrapper, "Reply")!.trigger("click");
      await settle();
      // The server message is the diagnostic; the draft stays to fix.
      const banner = wrapper.find(".hk-alert-error");
      expect(banner.exists()).toBe(true);
      expect(banner.text()).toContain(refusal);
      expect((wrapper.find(".noa-thread textarea").element as HTMLTextAreaElement).value).toBe("one more");
      expect(hub.count("prs.threads.list")).toBe(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("loads the threads in the same read as the comments and reviews", async () => {
    hub.respond = threadsResponder(() => []);
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      expect(hub.calls("prs.threads.list").map((call) => call.params)).toEqual([{ number: 7 }]);
      expect(hub.count("prs.threads.list")).toBe(1);
      expect(hub.count("prs.comments.list")).toBe(1);
      expect(hub.count("prs.reviews.list")).toBe(1);
      // No thread: the card stands with its empty copy.
      expect(wrapper.find(".hk-card-title").text()).toContain("Threads");
      expect(wrapper.text()).toContain("No threads yet.");
      expect(wrapper.find(".noa-thread").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("takes a thread-list failure down the discussion error path", async () => {
    hub.respond = (call) => {
      if (call.method === "prs.threads.list") {
        throw statusRefusal(400, "thread list unreadable")("prs.threads.list");
      }
      return responder([COMMENT], [], OPEN)(call);
    };
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      // One read failed: the whole discussion is the page state, not a
      // partial card beside a silent failure.
      expect(wrapper.text()).toContain("thread list unreadable");
      expect(button(wrapper, "Retry")).toBeTruthy();
      expect(wrapper.find(".noa-split").exists()).toBe(false);
      expect(wrapper.text()).not.toContain("first!");
    } finally {
      wrapper.unmount();
    }
  });

  /** `count` posts, seq 1..count, bodies `post N`. */
  const posts = (count: number): PrPost[] =>
    Array.from({ length: count }, (_, index) => ({
      seq: index + 1,
      author: "bob",
      body: `post ${index + 1}`,
      created_us: 1_700_000_000_000_000 + index,
    }));

  // A 25-post thread: what the list answers (the newest 20, flagged) and
  // what `prs.threads.get` answers (every post).
  const LONG_THREAD: PrThread = { ...OPEN_THREAD, posts: posts(25) };
  const LONG_SUMMARY: PrThreadSummary = { ...LONG_THREAD, posts: posts(25).slice(5), posts_truncated: true };

  const pageOf =
    (threads: unknown, next: number | null): Responder =>
    (call) => {
      if (call.method === "prs.threads.list") return { head_tree: THREAD_HEAD, threads, next };
      return responder([], [], OPEN)(call);
    };

  it("does not let a whole-thread read that lands after a reload overwrite the newer list", async () => {
    let threads: PrThreadSummary[] = [LONG_SUMMARY];
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    const base = responder([], [], OPEN);
    hub.respond = async (call) => {
      if (call.method === "prs.threads.get") {
        await held;
        return LONG_THREAD;
      }
      if (call.method === "prs.threads.list") return { head_tree: THREAD_HEAD, threads, next: null };
      if (call.method === "prs.threads.reply") {
        // The reply lands; the reload reads the thread with its new post.
        threads = [{ ...LONG_SUMMARY, posts: posts(26).slice(6) }];
        return { ...LONG_THREAD, posts: posts(26) };
      }
      return base(call);
    };
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      await button(wrapper, "Show all posts")!.trigger("click");
      await settle(2);
      // While that whole-thread read is in flight the reader replies; the
      // reload lands first.
      await wrapper.find(".noa-thread textarea").setValue("later note");
      await button(wrapper, "Reply")!.trigger("click");
      await settle(6);
      expect(hub.count("prs.threads.list")).toBe(2);
      // The earlier read settles now: the reloaded list stands (the window,
      // with its button), not the pre-reply full thread.
      release();
      await settle(6);
      const bodies = wrapper.findAll(".noa-thread-post .noa-prose").map((node) => node.text());
      expect(bodies).toHaveLength(20);
      expect(bodies[0]).toBe("post 7");
      expect(button(wrapper, "Show all posts")).toBeTruthy();
    } finally {
      wrapper.unmount();
    }
  });

  it("shows a truncated thread's window and loads the whole thread on Show all", async () => {
    const base = pageOf([LONG_SUMMARY], null);
    hub.respond = (call) => (call.method === "prs.threads.get" ? LONG_THREAD : base(call));
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      // The window is the NEWEST 20 posts, oldest first, under the same
      // head and controls, with the button beneath it.
      const bodies = () => wrapper.findAll(".noa-thread-post .noa-prose").map((node) => node.text());
      expect(bodies()).toHaveLength(20);
      expect(bodies()[0]).toBe("post 6");
      expect(bodies()[19]).toBe("post 25");
      expect(button(wrapper, "Show all posts")).toBeTruthy();
      expect(button(wrapper, "Reply")).toBeTruthy();
      await button(wrapper, "Show all posts")!.trigger("click");
      await settle();
      expect(hub.calls("prs.threads.get").map((call) => call.params)).toEqual([{ number: 7, thread: 1 }]);
      // The thread is replaced in place: every post, the button gone, and
      // the list itself was not re-read for it.
      expect(bodies()).toHaveLength(25);
      expect(bodies()[0]).toBe("post 1");
      expect(button(wrapper, "Show all posts")).toBeUndefined();
      expect(hub.count("prs.threads.list")).toBe(1);
      // The resolve toggle still reads the replaced thread.
      expect(button(wrapper, "Resolve")).toBeTruthy();
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps the window and surfaces the refusal when the whole thread cannot be read", async () => {
    const refusal = "thread #1 of pull request #7 not found";
    const base = pageOf([LONG_SUMMARY], null);
    hub.respond = (call) => {
      if (call.method === "prs.threads.get") throw statusRefusal(404, refusal)("prs.threads.get");
      return base(call);
    };
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      await button(wrapper, "Show all posts")!.trigger("click");
      await settle();
      // The refusal is the card's own banner (the typed 404 reads as the
      // not-found copy); the window stays and the button is offered again.
      const banner = wrapper.find(".hk-alert-error");
      expect(banner.exists()).toBe(true);
      expect(banner.text()).toContain("Not found");
      expect(wrapper.findAll(".noa-thread-post")).toHaveLength(20);
      expect(button(wrapper, "Show all posts")).toBeTruthy();
    } finally {
      wrapper.unmount();
    }
  });

  it("walks the thread list across its pages and shows every thread", async () => {
    const second: PrThread = { ...OPEN_THREAD, id: 2, posts: [{ ...OPEN_POST, body: "second thread" }] };
    hub.respond = (call) => {
      if (call.method !== "prs.threads.list") return responder([], [], OPEN)(call);
      // Page one names its cursor; the page behind it ends the walk.
      return (call.params as { after?: number }).after === undefined
        ? { head_tree: THREAD_HEAD, threads: [OPEN_THREAD], next: 1 }
        : { head_tree: THREAD_HEAD, threads: [second], next: null };
    };
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      expect(hub.calls("prs.threads.list").map((call) => call.params)).toEqual([{ number: 7 }, { number: 7, after: 1 }]);
      expect(wrapper.findAll(".noa-thread")).toHaveLength(2);
      expect(wrapper.findAll(".noa-thread .noa-prose").map((node) => node.text())).toEqual(["why this?", "second thread"]);
      // Nothing was cut: no note, no Show-all button.
      expect(wrapper.text()).not.toContain("could not be loaded");
      expect(button(wrapper, "Show all posts")).toBeUndefined();
    } finally {
      wrapper.unmount();
    }
  });

  it("takes a second-page refusal down the discussion error path like one refused call", async () => {
    hub.respond = (call) => {
      if (call.method === "prs.threads.list") {
        if ((call.params as { after?: number }).after !== undefined) {
          throw statusRefusal(400, "thread list unreadable")("prs.threads.list");
        }
        return { head_tree: THREAD_HEAD, threads: [OPEN_THREAD], next: 1 };
      }
      return responder([COMMENT], [], OPEN)(call);
    };
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      // The first page landed and is not shown half-way: the whole
      // discussion is the page state, exactly as a refused single call.
      expect(hub.calls("prs.threads.list").map((call) => call.params)).toEqual([{ number: 7 }, { number: 7, after: 1 }]);
      expect(wrapper.text()).toContain("thread list unreadable");
      expect(button(wrapper, "Retry")).toBeTruthy();
      expect(wrapper.find(".noa-split").exists()).toBe(false);
      expect(wrapper.text()).not.toContain("why this?");
      expect(wrapper.text()).not.toContain("first!");
    } finally {
      wrapper.unmount();
    }
  });

  it("says so when the walk stops at its hard cap with a cursor still named", async () => {
    hub.respond = (call) => {
      if (call.method !== "prs.threads.list") return responder([], [], OPEN)(call);
      // A server that keeps naming a cursor: one thread per page, forever.
      const after = (call.params as { after?: number }).after ?? 0;
      return { head_tree: THREAD_HEAD, threads: [{ ...OPEN_THREAD, id: after + 1 }], next: after + 1 };
    };
    const { wrapper } = await mountAs({ name: "ada", role: "operator" }, "/merge-requests/7?tab=discussion");
    try {
      expect(hub.count("prs.threads.list")).toBe(16);
      expect(wrapper.findAll(".noa-thread")).toHaveLength(16);
      expect(wrapper.text()).toContain("Showing the first 16 threads; the rest could not be loaded.");
    } finally {
      wrapper.unmount();
    }
  });
});

describe("snapshot browser", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    installNoaI18n();
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
    hub.respond = (call) => {
      switch (call.method) {
        case "snapshots.list":
          return [SNAPSHOT];
        case "snapshots.get":
          return SNAPSHOT;
        case "tree.list":
          return treeFor(call);
        case "blob.get":
          return BLOB;
        default:
          return [];
      }
    };
  });

  it("lists the server's snapshots with a link to each one", async () => {
    const { wrapper } = await mountPage(SnapshotsView, "/snapshots");
    try {
      expect(wrapper.text()).toContain("noa_snap1");
      expect(wrapper.text()).toContain("second commit");
      const link = wrapper.find("a.noa-link");
      expect(link.attributes("href")).toContain("/snapshots/noa_snap1");
    } finally {
      wrapper.unmount();
    }
  });

  it("browses the tree one directory per read and opens a file with one blob read", async () => {
    const { wrapper } = await mountPage(SnapshotDetailView, "/snapshots/noa_snap1");
    try {
      expect(wrapper.text()).toContain("README.md");
      expect(wrapper.text()).toContain("tree-1");
      const directory = wrapper.findAll("button").find((button) => button.text() === "src");
      expect(directory).toBeTruthy();
      await directory!.trigger("click");
      await settle();
      // The root listing carries no path; descending asks for the deeper one.
      expect(hub.calls("tree.list").map((call) => call.params)).toEqual([
        { hash: "tree-1" },
        { hash: "tree-1", path: "src" },
      ]);
      const file = wrapper.findAll("button").find((button) => button.text() === "a.ts");
      expect(file).toBeTruthy();
      await file!.trigger("click");
      await settle();
      // The listing already carried the blob id: the file read is one call.
      expect(hub.calls("blob.get").map((call) => call.params)).toEqual([{ hash: "blob-a" }]);
      expect(document.querySelector(".noa-file-view")?.textContent).toBe(FILE_TEXT);
    } finally {
      wrapper.unmount();
    }
  });

  it("a slow deeper listing never lands over the root the reader returned to", async () => {
    // Descend into `src` (slow), jump back to the root crumb (fast), then
    // the `src` answer arrives: the rows must stay the root's.
    const immediate = hub.respond;
    let release!: (value: unknown) => void;
    hub.respond = (call) =>
      call.method === "tree.list" && (call.params as { path?: string }).path === "src"
        ? new Promise((resolve) => {
            release = resolve;
          })
        : immediate(call);
    const { wrapper } = await mountPage(SnapshotDetailView, "/snapshots/noa_snap1");
    try {
      const button = (label: string) =>
        wrapper.findAll("button").find((candidate) => candidate.text() === label)!;
      await button("src").trigger("click");
      await settle();
      expect(release).toBeTruthy();
      await button("Repository root").trigger("click");
      await settle();
      expect(wrapper.text()).toContain("README.md");
      release({
        path: "src",
        entries: [{ name: "a.ts", kind: "blob", id: "blob-a", path: "src/a.ts" }],
      });
      await settle(3);
      expect(wrapper.text()).toContain("README.md");
      expect(wrapper.text()).not.toContain("a.ts");
      expect(hub.calls("tree.list").map((call) => call.params)).toEqual([
        { hash: "tree-1" },
        { hash: "tree-1", path: "src" },
        { hash: "tree-1" },
      ]);
    } finally {
      wrapper.unmount();
    }
  });
});

describe("snapshot export card", () => {
  let hub: FakeRpcHub;

  const EXPORTED = { commit: "b".repeat(40), ref: "refs/heads/noa/feature-x" };
  const MIRROR_SNAPSHOT = { ...SNAPSHOT, workspace: "mirror.pilot.feature-x" };

  /** `snapshots.get` answers the given record, `tree.list` the root, and
   *  `snapshots.export` the given outcome (an Error entry is thrown, the
   *  refusal a fake RPC call wears). */
  function responderFor(snapshot: typeof SNAPSHOT, exportOutcome: unknown = EXPORTED): Responder {
    return (call) => {
      switch (call.method) {
        case "snapshots.get":
          return snapshot;
        case "tree.list":
          return { path: "", entries: [] };
        case "snapshots.export":
          if (exportOutcome instanceof Error) throw exportOutcome;
          return exportOutcome;
        default:
          return [];
      }
    };
  }

  /** A fresh pinia carrying the identity the page gates its export card on. */
  function piniaWithRole(role: "admin" | "operator" | "reader") {
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = { name: "ada", role };
    return pinia;
  }

  const exportButton = (root: ReturnType<typeof mount>) =>
    root.findAll("button").find((candidate) => candidate.text() === "Export snapshot");

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
  });

  it("shows the export card to an operator and an admin, prefilling the mirror job", async () => {
    for (const role of ["operator", "admin"] as const) {
      hub.respond = responderFor(MIRROR_SNAPSHOT);
      const { wrapper } = await mountPage(SnapshotDetailView, "/snapshots/noa_snap1", piniaWithRole(role));
      try {
        expect(wrapper.text(), role).toContain("Export to mirror scratch");
        const input = wrapper.find('input[placeholder="pilot"]');
        expect(input.exists(), role).toBe(true);
        expect((input.element as HTMLInputElement).value, role).toBe("pilot");
        expect(exportButton(wrapper), role).toBeDefined();
        expect(hub.count("snapshots.export"), role).toBe(0);
      } finally {
        wrapper.unmount();
      }
    }
  });

  it("shows no export card to a reader and sends no export call", async () => {
    hub.respond = responderFor(MIRROR_SNAPSHOT);
    const { wrapper } = await mountPage(SnapshotDetailView, "/snapshots/noa_snap1", piniaWithRole("reader"));
    try {
      expect(wrapper.text()).not.toContain("Export to mirror scratch");
      expect(wrapper.find('input[placeholder="pilot"]').exists()).toBe(false);
      expect(exportButton(wrapper)).toBeUndefined();
      expect(hub.count("snapshots.export")).toBe(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("holds Export disabled while the repo is blank, then sends repo + id and renders ref + commit", async () => {
    // A non-mirror workspace prefills nothing: the field starts blank.
    hub.respond = responderFor({ ...SNAPSHOT, workspace: "work" });
    const { wrapper } = await mountPage(SnapshotDetailView, "/snapshots/noa_snap1", piniaWithRole("operator"));
    try {
      const input = wrapper.find('input[placeholder="pilot"]');
      expect((input.element as HTMLInputElement).value).toBe("");
      expect(exportButton(wrapper)!.attributes("disabled")).toBeDefined();
      await exportButton(wrapper)!.trigger("click");
      await settle();
      expect(hub.count("snapshots.export")).toBe(0);

      await input.setValue("  pilot  ");
      await settle(2);
      expect(exportButton(wrapper)!.attributes("disabled")).toBeUndefined();
      await exportButton(wrapper)!.trigger("click");
      await settle(4);
      expect(hub.calls("snapshots.export").map((call) => call.params)).toEqual([
        { repo: "pilot", id: "noa_snap1" },
      ]);
      // The answer renders inline: the notice names the ref and commit, and
      // both facts stay inspectable in full (title).
      const notice = wrapper.find(".hk-alert-info").text();
      expect(notice).toContain(EXPORTED.ref);
      expect(notice).toContain(EXPORTED.commit);
      expect(wrapper.find('[title="' + EXPORTED.commit + '"]').exists()).toBe(true);
      expect(wrapper.find('[title="' + EXPORTED.ref + '"]').exists()).toBe(true);
      // Exporting changed nothing in the snapshot record: never re-read it.
      expect(hub.count("snapshots.get")).toBe(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("shows the server refusal inline and keeps the form", async () => {
    const message = "no mirrored repo 'ghost'";
    hub.respond = responderFor({ ...SNAPSHOT, workspace: "work" }, statusRefusal(404, message)("snapshots.export"));
    const { wrapper } = await mountPage(SnapshotDetailView, "/snapshots/noa_snap1", piniaWithRole("admin"));
    try {
      await wrapper.find('input[placeholder="pilot"]').setValue("ghost");
      await settle(2);
      await exportButton(wrapper)!.trigger("click");
      await settle(4);
      expect(hub.calls("snapshots.export").map((call) => call.params)).toEqual([
        { repo: "ghost", id: "noa_snap1" },
      ]);
      expect(wrapper.find(".hk-alert-error").text()).toContain(message);
      expect(wrapper.find('input[placeholder="pilot"]').exists()).toBe(true);
      expect(exportButton(wrapper)).toBeDefined();
      expect(wrapper.find(".hk-alert-info").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("drops an export answer or refusal that lands after the snapshot id changed", async () => {
    // `statusRefusal(...)` is a factory: call it so the refusal really throws.
    for (const late of [EXPORTED, statusRefusal(404, "no mirrored repo 'pilot'")("snapshots.export")] as const) {
      const A = { ...SNAPSHOT, id: "noa_a", workspace: "mirror.pilot.branch-a" };
      const B = { ...SNAPSHOT, id: "noa_b", workspace: "mirror.other.branch-b" };
      let release!: () => void;
      const held = new Promise<void>((resolve) => {
        release = resolve;
      });
      hub.respond = async (call) => {
        if (call.method === "snapshots.get") {
          return (call.params as { id: string }).id === "noa_a" ? A : B;
        }
        if (call.method === "tree.list") return { path: "", entries: [] };
        if (call.method === "snapshots.export") {
          await held;
          if (late instanceof Error) throw late;
          return late;
        }
        return [];
      };
      const { wrapper, pageRouter } = await mountPage(SnapshotDetailView, "/snapshots/noa_a", piniaWithRole("operator"));
      try {
        const before = hub.count("snapshots.export");
        await exportButton(wrapper)!.trigger("click");
        await settle(2);
        expect(hub.count("snapshots.export")).toBe(before + 1);
        // The page moves to another snapshot while the export is in flight.
        await pageRouter.push("/snapshots/noa_b");
        await settle(4);
        // The late answer (or refusal) describes the old snapshot: it must
        // not paint the new card, and the new card is not stuck exporting.
        release();
        await settle(4);
        expect(wrapper.find(".hk-alert-info").exists()).toBe(false);
        expect(wrapper.find(".hk-alert-error").exists()).toBe(false);
        expect(exportButton(wrapper)).toBeDefined();
        expect((wrapper.find('input[placeholder="pilot"]').element as HTMLInputElement).value).toBe("other");
      } finally {
        wrapper.unmount();
      }
    }
  });

  it("prefills the mirror job from a mirror workspace and nothing from any other", () => {
    expect(mirrorRepoForWorkspace("mirror.pilot.feature-x")).toBe("pilot");
    expect(mirrorRepoForWorkspace("mirror.pilot-2.release__1.0")).toBe("pilot-2");
    // Tags and PR heads share the job prefix and the same scratch clone.
    expect(mirrorRepoForWorkspace("mirror.pilot.tag.v1")).toBe("pilot");
    expect(mirrorRepoForWorkspace("mirror.pilot.pr.42")).toBe("pilot");
    expect(mirrorRepoForWorkspace("work")).toBe("");
    expect(mirrorRepoForWorkspace("mirror.pilot")).toBe("");
    expect(mirrorRepoForWorkspace("mirror.")).toBe("");
    expect(mirrorRepoForWorkspace("mirror.Pilot.master")).toBe("");
  });
});

describe("blob text decoding", () => {
  it("renders UTF-8 and refuses bytes or sizes it cannot show", () => {
    const text = btoa("hello");
    expect(decodeBlobText({ hash: "h", encoding: "base64", content: text, size: 5 })).toEqual({
      kind: "text",
      text: "hello",
    });
    // 0xff starts no valid UTF-8 sequence: binary, not mojibake.
    const binary = btoa(String.fromCharCode(0xff, 0xfe, 0x00));
    expect(decodeBlobText({ hash: "h", encoding: "base64", content: binary, size: 3 })).toEqual({
      kind: "unavailable",
    });
    // Over the console cap: refused from the server's size, before decoding.
    const big = "a".repeat(MAX_TEXT_BYTES + 1);
    expect(
      decodeBlobText({ hash: "h", encoding: "base64", content: btoa(big), size: big.length }),
    ).toEqual({ kind: "unavailable" });
    // A LYING size cannot smuggle it past the cap: the decoded length is
    // the backstop's own check.
    expect(
      decodeBlobText({ hash: "h", encoding: "base64", content: btoa(big), size: 1 }),
    ).toEqual({ kind: "unavailable" });
    // BOM-less UTF-16LE (`hi`) is valid UTF-8 -- into NUL-laden mojibake.
    // A NUL byte in the decoded text is binary, not text.
    expect(
      decodeBlobText({ hash: "h", encoding: "base64", content: btoa("h\0i\0"), size: 4 }),
    ).toEqual({ kind: "unavailable" });
  });
});

describe("identity", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    setActivePinia(createPinia());
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
  });

  const appBase = canned({
    "system.health": { status: "ok" },
    "repos.list": { repos: [] },
    "prs.list": [],
    "snapshots.list": [],
    "users.list": { users: [] },
    "mirror.jobs.list": [],
    "workspaces.list": [],
  }, []);

  /** The `me` lane: an identity, or the server's refusal of it. */
  function identityOrRefusal(identity: unknown): unknown {
    if (identity === null) throw guardRefusal("me");
    return identity;
  }

  function appResponder(identity: unknown): Responder {
    return (call) => (call.method === "me" ? identityOrRefusal(identity) : appBase(call));
  }

  async function mountApp(path: string) {
    await router.replace(path);
    await router.isReady();
    const wrapper = mount(App, { global: { plugins: [router] }, attachTo: document.body });
    await flushPromises();
    await nextTick();
    await new Promise((resolve) => setTimeout(resolve, 30));
    await flushPromises();
    return wrapper;
  }

  it("shows an admin's identity and keeps the admin-only rows", async () => {
    hub.respond = appResponder({ name: "alice", role: "admin" });
    const wrapper = await mountApp("/");
    try {
      const label = wrapper.find(".noa-identity");
      expect(label.exists()).toBe(true);
      expect(label.text()).toContain("alice");
      expect(label.text()).toContain("Administrator");
      expect(label.attributes("title")).toContain("Signed in as alice");
      const rows = sidebarRows(wrapper);
      expect(rows.some((row) => row.includes("Users"))).toBe(true);
      expect(rows.some((row) => row.includes("Roles"))).toBe(true);
    } finally {
      wrapper.unmount();
    }
  });

  it("hides the admin-only rows for a reader identity", async () => {
    hub.respond = appResponder({ name: "robin", role: "reader" });
    const wrapper = await mountApp("/");
    try {
      const label = wrapper.find(".noa-identity");
      expect(label.exists()).toBe(true);
      expect(label.text()).toContain("robin");
      expect(label.text()).toContain("Reader");
      const rows = sidebarRows(wrapper);
      expect(rows.some((row) => row.includes("Users"))).toBe(false);
      expect(rows.some((row) => row.includes("Roles"))).toBe(false);
      // The rest of the menu is untouched.
      expect(rows.some((row) => row.includes("Projects"))).toBe(true);
    } finally {
      wrapper.unmount();
    }
  });

  it("hides nothing while me() refuses: the menu must not flicker", async () => {
    hub.respond = appResponder(null);
    const wrapper = await mountApp("/");
    try {
      expect(wrapper.find(".noa-identity").exists()).toBe(false);
      const rows = sidebarRows(wrapper);
      expect(rows.some((row) => row.includes("Users"))).toBe(true);
      expect(rows.some((row) => row.includes("Roles"))).toBe(true);
    } finally {
      wrapper.unmount();
    }
  });

  it("drops the previous identity on a credential switch whose me() refuses", async () => {
    let identity: unknown = { name: "robin", role: "reader" };
    hub.respond = (call) => (call.method === "me" ? identityOrRefusal(identity) : appBase(call));
    const wrapper = await mountApp("/");
    try {
      expect(wrapper.find(".noa-identity").text()).toContain("robin");
      expect(sidebarRows(wrapper).some((row) => row.includes("Users"))).toBe(false);
      // Settings → Apply with another server whose `me` refuses: the header
      // must not keep wearing robin, and the admin rows come back -- an
      // unknown identity hides nothing (the server still enforces the role).
      identity = null;
      expect(await useSessionStore().connect("http://other.test", "bob-token")).toBe(true);
      await flushPromises();
      await nextTick();
      await new Promise((resolve) => setTimeout(resolve, 30));
      await flushPromises();
      expect(wrapper.find(".noa-identity").exists()).toBe(false);
      const rows = sidebarRows(wrapper);
      expect(rows.some((row) => row.includes("Users"))).toBe(true);
      expect(rows.some((row) => row.includes("Roles"))).toBe(true);
    } finally {
      wrapper.unmount();
    }
  });
});