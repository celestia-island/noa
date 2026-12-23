import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it } from "vitest";
import { defineComponent, h, nextTick } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { provideActionBar } from "@celestia-island/hikari";

import { setRpcClientFactory } from "@/api/gateway";
import type { DiffFileResult, FileDiffWire, ReviewSummary } from "@/bindings";
import { installNoaI18n } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import { FakeRpcHub, internalRefusal, type RecordedCall, type Responder } from "@/test/rpcFake";
import MergeRequestDetailView from "./MergeRequestDetailView";

// Slice 5c: a commit on the request's Commits tab expands into its own diff,
// over the recording RPC fake. The server needs no per-commit method: the
// row's parents name the base -- the FIRST parent for a merge commit, the
// `noa_empty` sentinel for a root commit -- and `diff.snapshots` / `diff.file`
// do the rest. One read per commit, kept, so re-expanding is free; `?commit=`
// and `?file=` name the expansion and are this tab's own; a failed read
// retries; the Changes tab's `?file=` keeps its meaning.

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

/** A snapshot record as `snapshots.list` carries it (timestamps in
 *  microseconds), on the request's head workspace. */
function snapshot(id: string, parents: string[], message: string, millis: number) {
  return { id, tree_hash: `tree-${id}`, parents, workspace: "work", author: "ada", timestamp: millis * 1000, message };
}

/** The branch: a root commit, a linear child, a side child and a merge of the
 *  two -- plus a snapshot on another workspace, which the list must skip. */
const ROOT = snapshot("noa_root", [], "root commit", 1_000);
const LINEAR = snapshot("noa_linear", ["noa_root"], "linear commit", 2_000);
const SIDE = snapshot("noa_side", ["noa_root"], "side commit", 3_000);
const MERGE = snapshot("noa_merge", ["noa_linear", "noa_side"], "merge commit", 4_000);
const ELSEWHERE = { ...snapshot("noa_elsewhere", [], "elsewhere", 5_000), workspace: "other" };

/** What each commit changed, by head. */
const COMMIT_FILES: Record<string, FileDiffWire[]> = {
  noa_root: [
    { path: "a.txt", kind: "added" },
    { path: "b.txt", kind: "added" },
  ],
  noa_linear: [
    { path: "src/a.ts", kind: "modified" },
    { path: "README.md", kind: "added" },
  ],
  noa_merge: [{ path: "src/a.ts", kind: "modified" }],
  noa_side: [],
};

/** The Changes tab's own diff: the request's whole change, another pair. */
const DIFF_PR = {
  number: 7,
  base: "noa_base",
  head: "noa_merge",
  source: "head-tip",
  files: [
    { path: "src/a.ts", kind: "modified" },
    { path: "README.md", kind: "added" },
  ],
};

const ADDED_DIFF: DiffFileResult = {
  path: "a.txt",
  binary: false,
  truncated: false,
  hunks: [
    { old_start: 0, old_lines: 0, new_start: 1, new_lines: 2, lines: [{ kind: "addition", text: "first" }, { kind: "addition", text: "second" }] },
  ],
};

const MODIFIED_DIFF: DiffFileResult = {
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

/** The server's `diff.file` for a path, whatever pair it is asked for. */
function diffFileFor(call: RecordedCall): DiffFileResult {
  const path = (call.params as { path: string }).path;
  if (path === "README.md" || path === "a.txt") return { ...ADDED_DIFF, path };
  return { ...MODIFIED_DIFF, path };
}

const OPEN_GATE: ReviewSummary = { approvals: 1, changes_requested: 0, stale: 0, required: 1, can_merge: true, blocking: [] };
const READY_STATUS = { mergeable: true, checks: [], conflicts: [], blocking: [] };

/** The page's reads around the commits tab: the record, the gate, the
 *  snapshot list and each commit's own diff. */
function responder(): Responder {
  return (call) => {
    switch (call.method) {
      case "prs.get":
        return MR;
      case "prs.review.summary":
        return OPEN_GATE;
      case "prs.mergeStatus":
        return READY_STATUS;
      case "snapshots.list":
        // Unsorted on purpose: the view orders the branch newest first.
        return [ROOT, LINEAR, SIDE, MERGE, ELSEWHERE];
      case "diff.snapshots":
        return { files: COMMIT_FILES[(call.params as { head: string }).head] ?? [] };
      case "diff.pr":
        return DIFF_PR;
      case "diff.file":
        return diffFileFor(call);
      case "prs.comments.list":
        return { comments: [] };
      case "prs.reviews.list":
        return { reviews: [] };
      default:
        return [];
    }
  };
}

function makeRouter(): Router {
  return createRouter({
    history: createMemoryHistory(),
    routes: [{ path: "/merge-requests/:number", component: { render: () => null } }],
  });
}

async function settle(times = 4): Promise<void> {
  for (let index = 0; index < times; index += 1) {
    await flushPromises();
    await nextTick();
  }
}

describe("merge request commit diff", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
    hub.respond = responder();
    document.body.innerHTML = "";
  });

  async function mountAt(path: string, custom?: Responder) {
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = { name: "ada", role: "operator" };
    if (custom) hub.respond = custom;
    const pageRouter = makeRouter();
    await pageRouter.push(path);
    await pageRouter.isReady();
    const Host = defineComponent({
      setup() {
        const bar = provideActionBar();
        return () => (
          <div>
            <div class="test-actions">{bar.actions.value.flatMap((render) => render())}</div>
            <div class="test-footer">{bar.footerCenter.value ? bar.footerCenter.value() : null}</div>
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

  /** The commits tab. */
  const mountCommits = (path = "/merge-requests/7?tab=commits", custom?: Responder) => mountAt(path, custom);

  /** A commit row, by a unique piece of its message. */
  function commitRow(wrapper: ReturnType<typeof mount>, message: string) {
    const row = wrapper.findAll("tr.hk-table-row").find((candidate) => candidate.text().includes(message));
    expect(row, `a commit row mentioning ${message}`).toBeTruthy();
    return row!;
  }

  /** The row's expand toggle. */
  function toggle(wrapper: ReturnType<typeof mount>, message: string) {
    return commitRow(wrapper, message).find("button[aria-expanded]");
  }

  /** The one expanded commit's body (a span row under its commit). */
  const body = (wrapper: ReturnType<typeof mount>) => wrapper.find(".noa-commit-diff");

  /** A changed-file row inside the expanded commit. */
  function fileRow(wrapper: ReturnType<typeof mount>, path: string) {
    const button = body(wrapper).findAll("button.noa-file-link").find((candidate) => candidate.text() === path);
    expect(button, `the changed file ${path}`).toBeTruthy();
    return button!;
  }

  /** The gutter numbers of one rendered diff line: [old, new]. */
  function gutters(line: { findAll: (selector: string) => Array<{ text: () => string }> }): string[] {
    return line.findAll(".hk-diff-viewer__no").map((cell) => cell.text());
  }

  const params = (method: string) => hub.calls(method).map((call) => call.params);

  it("lists the branch newest first and reads nothing until a commit is expanded", async () => {
    const { wrapper } = await mountCommits();
    try {
      const messages = wrapper.findAll("tr.hk-table-row").map((row) => row.text());
      expect(messages[0]).toContain("merge commit");
      expect(messages[1]).toContain("side commit");
      expect(messages[2]).toContain("linear commit");
      expect(messages[3]).toContain("root commit");
      expect(wrapper.text()).not.toContain("elsewhere");
      expect(wrapper.findAll("button[aria-expanded]")).toHaveLength(4);
      // Every row collapsed: not one diff read.
      expect(hub.calls("diff.snapshots")).toHaveLength(0);
      expect(hub.calls("diff.file")).toHaveLength(0);
      expect(hub.calls("diff.pr")).toHaveLength(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("expanding a commit reads its files once against its first parent, and re-expanding reads nothing", async () => {
    const { wrapper, pageRouter } = await mountCommits();
    try {
      await toggle(wrapper, "linear commit").trigger("click");
      await settle();
      expect(params("diff.snapshots")).toEqual([{ base: "noa_root", head: "noa_linear" }]);
      const expanded = body(wrapper);
      expect(expanded.text()).toContain("2 changed files");
      expect(expanded.text()).toContain("Modified (1)");
      expect(expanded.text()).toContain("Added (1)");
      expect(expanded.text()).toContain("src/a.ts");
      expect(expanded.text()).toContain("README.md");
      expect(toggle(wrapper, "linear commit").attributes("aria-expanded")).toBe("true");
      expect(pageRouter.currentRoute.value.query["commit"]).toBe("noa_linear");
      expect(pageRouter.currentRoute.value.query["file"]).toBeUndefined();
      // The files are listed; no file is open, so no line diff was read.
      expect(hub.calls("diff.file")).toHaveLength(0);

      // Collapsing takes the body and the URL param away; nothing is read.
      await toggle(wrapper, "linear commit").trigger("click");
      await settle();
      expect(body(wrapper).exists()).toBe(false);
      expect(pageRouter.currentRoute.value.query["commit"]).toBeUndefined();
      expect(hub.count("diff.snapshots")).toBe(1);

      // Re-expanding shows the kept answer: still one read.
      await toggle(wrapper, "linear commit").trigger("click");
      await settle();
      expect(hub.count("diff.snapshots")).toBe(1);
      expect(body(wrapper).text()).toContain("src/a.ts");
    } finally {
      wrapper.unmount();
    }
  });

  it("clicking a file reads its hunks with the commit pair and renders them inline", async () => {
    const { wrapper, pageRouter } = await mountCommits();
    try {
      await toggle(wrapper, "linear commit").trigger("click");
      await settle();
      await fileRow(wrapper, "src/a.ts").trigger("click");
      await settle();
      // The commit's own pair -- not the request's -- and the row's path;
      // no object-id walk: the server resolves the path on both sides.
      expect(params("diff.file")).toEqual([{ base: "noa_root", head: "noa_linear", path: "src/a.ts" }]);
      expect(hub.calls("snapshots.get")).toHaveLength(0);
      expect(hub.calls("tree.list")).toHaveLength(0);
      expect(hub.calls("blob.get")).toHaveLength(0);
      const viewer = wrapper.find(".noa-commit-diff .noa-diff-panel .hk-diff-viewer");
      expect(viewer.exists()).toBe(true);
      const lines = viewer.findAll(".hk-diff-viewer__line");
      expect(lines.map((line) => line.attributes("data-kind"))).toEqual(["context", "del", "add", "context"]);
      expect(lines.map(gutters)).toEqual([["1", "1"], ["2", ""], ["", "2"], ["3", "3"]]);
      expect(viewer.text()).toContain("const answer = 42;");
      expect(pageRouter.currentRoute.value.query).toMatchObject({ tab: "commits", commit: "noa_linear", file: "src/a.ts" });
      expect(fileRow(wrapper, "src/a.ts").attributes("aria-expanded")).toBe("true");

      // Clicking it again closes the panel and drops ?file=, keeping the commit.
      await fileRow(wrapper, "src/a.ts").trigger("click");
      await settle();
      expect(wrapper.find(".noa-commit-diff .noa-diff-panel").exists()).toBe(false);
      expect(pageRouter.currentRoute.value.query).toMatchObject({ tab: "commits", commit: "noa_linear" });
      expect(pageRouter.currentRoute.value.query["file"]).toBeUndefined();
      expect(hub.count("diff.file")).toBe(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("a root commit is compared with the empty sentinel, so every file reads as added", async () => {
    const { wrapper } = await mountCommits();
    try {
      expect(commitRow(wrapper, "root commit").text()).not.toContain("Merge commit");
      await toggle(wrapper, "root commit").trigger("click");
      await settle();
      expect(params("diff.snapshots")).toEqual([{ base: "noa_empty", head: "noa_root" }]);
      expect(body(wrapper).text()).toContain("Root commit: every file is new.");
      expect(body(wrapper).text()).toContain("Added (2)");
      // Its files read against the sentinel too, and the whole body is new.
      await fileRow(wrapper, "a.txt").trigger("click");
      await settle();
      expect(params("diff.file")).toEqual([{ base: "noa_empty", head: "noa_root", path: "a.txt" }]);
      const viewer = wrapper.find(".noa-commit-diff .noa-diff-panel .hk-diff-viewer");
      expect(viewer.findAll(".hk-diff-viewer__line").map((line) => line.attributes("data-kind"))).toEqual(["add", "add"]);
    } finally {
      wrapper.unmount();
    }
  });

  it("a merge commit is marked and compared with its FIRST parent, not the second", async () => {
    const { wrapper } = await mountCommits();
    try {
      expect(commitRow(wrapper, "merge commit").text()).toContain("Merge commit");
      expect(commitRow(wrapper, "linear commit").text()).not.toContain("Merge commit");
      await toggle(wrapper, "merge commit").trigger("click");
      await settle();
      expect(params("diff.snapshots")).toEqual([{ base: "noa_linear", head: "noa_merge" }]);
      expect(body(wrapper).text()).toContain("Compared with its first parent.");
    } finally {
      wrapper.unmount();
    }
  });

  it("a commit that changes no file says so", async () => {
    const { wrapper } = await mountCommits();
    try {
      await toggle(wrapper, "side commit").trigger("click");
      await settle();
      expect(params("diff.snapshots")).toEqual([{ base: "noa_root", head: "noa_side" }]);
      expect(body(wrapper).text()).toContain("This commit changes no files.");
      expect(body(wrapper).findAll("button.noa-file-link")).toHaveLength(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("?commit= and ?file= deep-link into the expansion without a click", async () => {
    const { wrapper, pageRouter } = await mountCommits("/merge-requests/7?tab=commits&commit=noa_linear&file=src/a.ts");
    try {
      expect(params("diff.snapshots")).toEqual([{ base: "noa_root", head: "noa_linear" }]);
      expect(params("diff.file")).toEqual([{ base: "noa_root", head: "noa_linear", path: "src/a.ts" }]);
      expect(wrapper.find(".noa-commit-diff .noa-diff-panel .hk-diff-viewer").exists()).toBe(true);
      expect(toggle(wrapper, "linear commit").attributes("aria-expanded")).toBe("true");
      expect(fileRow(wrapper, "src/a.ts").attributes("aria-expanded")).toBe("true");

      // A path the commit does not change opens nothing.
      await pageRouter.replace({ query: { tab: "commits", commit: "noa_linear", file: "nope.ts" } });
      await settle();
      expect(wrapper.find(".noa-commit-diff .noa-diff-panel").exists()).toBe(false);
      expect(hub.count("diff.file")).toBe(1);

      // A commit the list does not name expands nothing and reads nothing.
      await pageRouter.replace({ query: { tab: "commits", commit: "noa_missing", file: "src/a.ts" } });
      await settle();
      expect(body(wrapper).exists()).toBe(false);
      expect(hub.count("diff.snapshots")).toBe(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("expanding another commit collapses the first, closes its file and keeps its answer", async () => {
    const { wrapper, pageRouter } = await mountCommits();
    try {
      await toggle(wrapper, "linear commit").trigger("click");
      await settle();
      await fileRow(wrapper, "src/a.ts").trigger("click");
      await settle();
      expect(wrapper.find(".noa-diff-panel").exists()).toBe(true);

      await toggle(wrapper, "merge commit").trigger("click");
      await settle();
      expect(params("diff.snapshots")).toEqual([
        { base: "noa_root", head: "noa_linear" },
        { base: "noa_linear", head: "noa_merge" },
      ]);
      expect(wrapper.findAll(".noa-commit-diff")).toHaveLength(1);
      // The one body is the merge's: its own hint, and not the linear
      // commit's added README.
      expect(body(wrapper).text()).toContain("Compared with its first parent.");
      expect(body(wrapper).text()).not.toContain("README.md");
      // The file open under the first commit went with it.
      expect(wrapper.find(".noa-diff-panel").exists()).toBe(false);
      expect(pageRouter.currentRoute.value.query).toMatchObject({ tab: "commits", commit: "noa_merge" });
      expect(pageRouter.currentRoute.value.query["file"]).toBeUndefined();
      expect(toggle(wrapper, "linear commit").attributes("aria-expanded")).toBe("false");

      // Back to the first: its answer was kept, so nothing is read.
      await toggle(wrapper, "linear commit").trigger("click");
      await settle();
      expect(hub.count("diff.snapshots")).toBe(2);
      expect(body(wrapper).text()).toContain("README.md");
      expect(hub.count("diff.file")).toBe(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("a late file list for the first commit never lands under the second", async () => {
    // The first commit's read is HELD while the reader moves on to the
    // merge commit; when it finally answers, its files must go to its own
    // key only -- never paint under the commit that is expanded now.
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    const base = responder();
    let lists = 0;
    const custom: Responder = async (call) => {
      if (call.method === "diff.snapshots") {
        lists += 1;
        if (lists === 1) await held;
      }
      return base(call);
    };
    const { wrapper } = await mountAt("/merge-requests/7?tab=commits", custom);
    try {
      await toggle(wrapper, "linear commit").trigger("click");
      await settle(2);
      // Still loading (held): the skeleton stands in for the body. Move on to
      // the merge commit, which answers at once.
      expect(body(wrapper).find(".noa-diff-skeleton").exists()).toBe(true);
      await toggle(wrapper, "merge commit").trigger("click");
      await settle();
      expect(body(wrapper).text()).toContain("Compared with its first parent.");
      release();
      await settle(4);
      // The late linear answer landed in its own slot: the merge body is
      // still the one on screen and carries none of the linear files.
      expect(body(wrapper).text()).not.toContain("README.md");
      expect(wrapper.findAll(".noa-commit-diff")).toHaveLength(1);
      // And going back to the linear commit shows its answer without a read.
      await toggle(wrapper, "linear commit").trigger("click");
      await settle();
      expect(hub.count("diff.snapshots")).toBe(2);
      expect(body(wrapper).text()).toContain("README.md");
    } finally {
      wrapper.unmount();
    }
  });

  it("a failed file-list read is an inline error with a Retry that reads again", async () => {
    let fail = true;
    const base = responder();
    const custom: Responder = (call) => {
      if (call.method === "diff.snapshots" && fail) throw internalRefusal("diff.snapshots");
      return base(call);
    };
    const { wrapper } = await mountCommits(undefined, custom);
    try {
      await toggle(wrapper, "linear commit").trigger("click");
      await settle();
      const failed = body(wrapper);
      expect(failed.text()).toContain("Server error");
      expect(failed.text()).not.toContain("This commit changes no files.");
      expect(failed.findAll("button.noa-file-link")).toHaveLength(0);
      // The rest of the page stands.
      expect(wrapper.text()).toContain("#7 Add feature");

      fail = false;
      await failed.findAll("button").find((button) => button.text() === "Retry")!.trigger("click");
      await settle();
      expect(hub.count("diff.snapshots")).toBe(2);
      expect(body(wrapper).text()).toContain("src/a.ts");
    } finally {
      wrapper.unmount();
    }
  });

  it("a failed file read inside a commit retries in place", async () => {
    let fail = true;
    const base = responder();
    const custom: Responder = (call) => {
      if (call.method === "diff.file" && fail) throw internalRefusal("diff.file");
      return base(call);
    };
    const { wrapper } = await mountCommits("/merge-requests/7?tab=commits&commit=noa_linear&file=src/a.ts", custom);
    try {
      const panel = () => wrapper.find(".noa-commit-diff .noa-diff-panel");
      expect(panel().text()).toContain("Server error");
      fail = false;
      await panel().findAll("button").find((button) => button.text() === "Retry")!.trigger("click");
      await settle();
      expect(hub.count("diff.file")).toBe(2);
      expect(panel().find(".hk-diff-viewer").exists()).toBe(true);
    } finally {
      wrapper.unmount();
    }
  });

  it("leaving the commits tab drops the expansion from the URL", async () => {
    const { wrapper, pageRouter } = await mountCommits();
    try {
      await toggle(wrapper, "linear commit").trigger("click");
      await settle();
      await fileRow(wrapper, "src/a.ts").trigger("click");
      await settle();
      expect(hub.count("diff.file")).toBe(1);

      const changesTab = wrapper
        .findAll(".test-footer [role=tab]")
        .find((tab) => tab.text() === "Changes")!;
      await changesTab.trigger("click");
      await settle();
      expect(pageRouter.currentRoute.value.query).toEqual({ tab: "changes" });
      expect(body(wrapper).exists()).toBe(false);
      // The Changes tab read its own diff, and did not re-read the commit's
      // file against the request's pair.
      expect(params("diff.pr")).toEqual([{ number: 7 }]);
      expect(hub.count("diff.file")).toBe(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("the Changes tab still reads ?file= for the request's whole diff", async () => {
    const { wrapper } = await mountAt("/merge-requests/7?tab=changes&file=src/a.ts");
    try {
      expect(params("diff.file")).toEqual([{ base: "noa_base", head: "noa_merge", path: "src/a.ts" }]);
      expect(hub.calls("diff.snapshots")).toHaveLength(0);
      expect(wrapper.find(".noa-diff-panel .hk-diff-viewer").exists()).toBe(true);
      expect(body(wrapper).exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });
});

