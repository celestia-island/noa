import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it } from "vitest";
import { nextTick } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { setRpcClientFactory } from "@/api/gateway";
import type { DiffFileResult, DiffPrResult, PrThread, ThreadAnchor, ThreadAnchorInput } from "@/bindings";
import { installNoaI18n } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import { FakeRpcHub, statusRefusal, type Responder } from "@/test/rpcFake";

import { MrChanges } from "./MrChanges";

// The Changes tab's inline thread gutter, on the real view over the
// recording RPC fake:
//
//   * the thread list rides beside the diff in ONE read (`prs.threads.list`
//     next to `diff.pr`), a refused list leaves the diff standing with no
//     badges,
//   * this file's current-head anchors become the viewer's keyed
//     annotations -- counted per line, an unresolved thread in the
//     attention tone, an outdated anchor (another head tree) and another
//     path's anchor unbadged, an old-side-only anchor on the old side,
//   * the file list names each file's thread count (outdated included),
//   * a badge click opens the composer for that line and posts
//     `prs.threads.create` with the one-sided anchor and the list's head
//     tree; a reader's (or a merged request's) click does nothing; Cancel
//     sends nothing; a refusal stays inline with the draft,
//   * the reload token (the page's pair move) re-reads the list with the
//     diff and re-badges against the new head tree.

const NUMBER = 7;
const HEAD_TREE = "tree-head";

const DIFF_PR: DiffPrResult = {
  number: NUMBER,
  base: "noa_base",
  head: "noa_head",
  head_tree: HEAD_TREE,
  source: "head-tip",
  files: [
    { path: "src/a.ts", kind: "modified" },
    { path: "README.md", kind: "added" },
  ],
};

/** One mixed hunk: context (old 4 / new 4), deletion (old 5), addition
 *  (new 5), context (old 6 / new 6). */
const FILE_DIFF: DiffFileResult = {
  path: "src/a.ts",
  binary: false,
  truncated: false,
  hunks: [
    {
      old_start: 4,
      old_lines: 3,
      new_start: 4,
      new_lines: 3,
      lines: [
        { kind: "context", text: "let a = 1;" },
        { kind: "deletion", text: "let b = 2;" },
        { kind: "addition", text: "let b = 3;" },
        { kind: "context", text: "let c = 4;" },
      ],
    },
  ],
};

interface Shelf {
  /** The head tree the thread list reports (`prs.threads.list`). */
  headTree: string;
  /** The threads the list answers; a create appends to it. */
  threads: PrThread[];
  /** The pair `diff.pr` answers (moves on the reload-token test). */
  diff?: DiffPrResult;
}

function anchored(overrides: Partial<ThreadAnchor> = {}): ThreadAnchor {
  return {
    path: "src/a.ts",
    old_line: null,
    new_line: 5,
    head_tree: HEAD_TREE,
    line_text: "let b = 3;",
    ...overrides,
  };
}

function thread(id: number, anchor: ThreadAnchor | null, resolvedBy: string | null = null): PrThread {
  return {
    id,
    anchor,
    posts: [{ seq: 1, author: "bob", body: "why this?", created_us: 1_700_000_000_000_000 }],
    resolved_by: resolvedBy,
    resolved_us: resolvedBy === null ? null : 1_700_000_100_000_000,
    created_us: 1_700_000_000_000_000,
  };
}

function responder(shelf: Shelf): Responder {
  return (call) => {
    switch (call.method) {
      case "diff.pr":
        return shelf.diff ?? DIFF_PR;
      case "diff.file":
        return FILE_DIFF;
      case "prs.threads.list":
        return { head_tree: shelf.headTree, threads: shelf.threads };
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

describe("inline thread gutter", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
    document.body.innerHTML = "";
  });

  interface MountOptions {
    role?: "admin" | "operator" | "reader";
    state?: string;
    respond?: Responder;
  }

  /** Mount the Changes tab's view with `src/a.ts` open (`?file=`), as the
   *  page does: the panel loads its hunks once the list names the path. */
  async function mountChanges(shelf: Shelf, options: MountOptions = {}) {
    const pinia = createPinia();
    setActivePinia(pinia);
    useSessionStore().identity = {
      name: options.role === "reader" ? "viewer" : "ada",
      role: options.role ?? "operator",
    };
    hub.respond = options.respond ?? responder(shelf);
    const pageRouter = makeRouter();
    await pageRouter.push("/merge-requests/7?tab=changes&file=src/a.ts");
    await pageRouter.isReady();
    const wrapper = mount(MrChanges, {
      props: { number: NUMBER, state: options.state ?? "open", reloadToken: 0 },
      global: { plugins: [pinia, pageRouter] },
    });
    await settle(6);
    return { wrapper, pageRouter };
  }

  const button = (wrapper: ReturnType<typeof mount>, label: string) =>
    wrapper.findAll("button").find((candidate) => candidate.text() === label);

  /** The rendered diff rows, in file order. */
  const rows = (wrapper: ReturnType<typeof mount>) => wrapper.findAll(".hk-diff-viewer__line");

  /** One rendered row, by its data-kind. */
  const rowOf = (wrapper: ReturnType<typeof mount>, kind: string) =>
    rows(wrapper).find((row) => row.attributes("data-kind") === kind)!;

  /** The file row's cell for a path. */
  const fileCell = (wrapper: ReturnType<typeof mount>, path: string) =>
    wrapper.findAll(".noa-file-cell").find((cell) => cell.text().startsWith(path))!;

  it("badges this file's current-head lines, counted and toned", async () => {
    const shelf: Shelf = {
      headTree: HEAD_TREE,
      threads: [
        thread(1, anchored({ new_line: 5 })),
        thread(2, anchored({ new_line: 5 })),
        thread(3, anchored({ new_line: 4 }), "ada"),
        thread(4, anchored({ path: "README.md", new_line: 1 })),
        thread(5, anchored({ new_line: 5, head_tree: "tree-old" })),
        thread(6, anchored({ old_line: 5, new_line: null })),
        thread(7, anchored({ old_line: 6, new_line: 6 }), "ada"),
      ],
    };
    const { wrapper } = await mountChanges(shelf);
    try {
      expect(rows(wrapper).map((row) => row.attributes("data-kind"))).toEqual([
        "context",
        "del",
        "add",
        "context",
      ]);
      // new:5 carries two unresolved threads (the outdated thread on the
      // same line adds nothing): a numbered badge in the attention tone on
      // the addition.
      const addition = rowOf(wrapper, "add");
      expect(addition.attributes("data-annotated")).toBe("new");
      const addBadge = addition.find(".hk-diff-viewer__anno");
      expect(addBadge.attributes("data-side")).toBe("new");
      expect(addBadge.attributes("data-tone")).toBe("attention");
      expect(addBadge.text()).toBe("2");
      // The resolved-only context line (old 4 / new 4): a dot (count 1) in
      // the neutral tone, keyed to the new side.
      const [firstContext, , , secondContext] = rows(wrapper);
      expect(firstContext!.attributes("data-annotated")).toBe("new");
      const firstCells = firstContext!.findAll(".hk-diff-viewer__no");
      expect(firstCells[0]!.find(".hk-diff-viewer__anno").exists()).toBe(false);
      const contextBadge = firstCells[1]!.find(".hk-diff-viewer__anno");
      expect(contextBadge.attributes("data-tone")).toBe("info");
      expect(contextBadge.text()).toBe("");
      // A context line's anchor names BOTH numbers; the badge sits on the
      // new side only, so the row reads `new` and the old cell has none.
      expect(secondContext!.attributes("data-annotated")).toBe("new");
      expect(secondContext!.findAll(".hk-diff-viewer__no")[0]!.find(".hk-diff-viewer__anno").exists()).toBe(false);
      // The old-side-only anchor badges the deletion's old gutter.
      const deletion = rowOf(wrapper, "del");
      expect(deletion.attributes("data-annotated")).toBe("old");
      const oldBadge = deletion.find(".hk-diff-viewer__anno");
      expect(oldBadge.attributes("data-side")).toBe("old");
      expect(oldBadge.attributes("data-tone")).toBe("attention");
      // Other path's anchors and outdated anchors add no badge at all.
      expect(wrapper.findAll(".hk-diff-viewer__anno")).toHaveLength(4);
    } finally {
      wrapper.unmount();
    }
  });

  it("names each file's thread count in the file list, outdated threads included", async () => {
    const shelf: Shelf = {
      headTree: HEAD_TREE,
      threads: [
        thread(1, anchored({ new_line: 5 })),
        thread(2, anchored({ new_line: 5 })),
        thread(3, anchored({ new_line: 4 }), "ada"),
        thread(4, anchored({ path: "README.md", new_line: 1 })),
        thread(5, anchored({ new_line: 5, head_tree: "tree-old" })),
        thread(6, anchored({ old_line: 5, new_line: null })),
        thread(7, anchored({ old_line: 6, new_line: 6 }), "ada"),
      ],
    };
    const { wrapper } = await mountChanges(shelf);
    try {
      // Six threads anchor to src/a.ts (the outdated one included); the
      // single README.md thread reads in the singular.
      expect(fileCell(wrapper, "src/a.ts").find(".hk-badge").text()).toBe("6 threads");
      expect(fileCell(wrapper, "README.md").find(".hk-badge").text()).toBe("1 thread");
    } finally {
      wrapper.unmount();
    }
  });

  it("opens the composer from a new-side badge and posts the new-side anchor", async () => {
    const shelf: Shelf = { headTree: HEAD_TREE, threads: [thread(1, anchored({ new_line: 5 }))] };
    const base = responder(shelf);
    const custom: Responder = (call) => {
      if (call.method === "prs.threads.create") {
        const params = call.params as { number: number; body: string; anchor: ThreadAnchorInput };
        const created = thread(2, {
          path: params.anchor.path,
          old_line: params.anchor.old_line ?? null,
          new_line: params.anchor.new_line ?? null,
          head_tree: params.anchor.head_tree,
          line_text: "",
        });
        shelf.threads = [...shelf.threads, created];
        return created;
      }
      return base(call);
    };
    const { wrapper } = await mountChanges(shelf, { respond: custom });
    try {
      await rowOf(wrapper, "add").find(".hk-diff-viewer__anno").trigger("click");
      await settle();
      const composer = wrapper.find(".noa-thread-composer");
      expect(composer.exists()).toBe(true);
      expect(composer.find(".noa-thread-anchor").text()).toBe("src/a.ts:5");
      // A blank draft keeps Post disabled; nothing was sent yet.
      expect(button(wrapper, "Post")!.attributes("disabled")).toBeDefined();
      expect(hub.calls("prs.threads.create")).toHaveLength(0);
      await composer.find("textarea").setValue("  nit: rename  ");
      expect(button(wrapper, "Post")!.attributes("disabled")).toBeUndefined();
      await button(wrapper, "Post")!.trigger("click");
      await settle(6);
      // The body is trimmed and the anchor names the new side only.
      expect(hub.calls("prs.threads.create").map((call) => call.params)).toEqual([
        {
          number: NUMBER,
          body: "nit: rename",
          anchor: { path: "src/a.ts", old_line: null, new_line: 5, head_tree: HEAD_TREE },
        },
      ]);
      // The list is re-read so the annotations follow, and the composer
      // closed: the line now carries two threads.
      expect(hub.count("prs.threads.list")).toBe(2);
      expect(wrapper.find(".noa-thread-composer").exists()).toBe(false);
      expect(rowOf(wrapper, "add").find(".hk-diff-viewer__anno").text()).toBe("2");
    } finally {
      wrapper.unmount();
    }
  });

  it("opens the composer from an old-side badge and posts the old-side anchor", async () => {
    const shelf: Shelf = {
      headTree: HEAD_TREE,
      threads: [thread(1, anchored({ old_line: 5, new_line: null }))],
    };
    const base = responder(shelf);
    const custom: Responder = (call) => {
      if (call.method === "prs.threads.create") {
        const params = call.params as { anchor: ThreadAnchorInput };
        const created = thread(2, {
          path: params.anchor.path,
          old_line: params.anchor.old_line ?? null,
          new_line: params.anchor.new_line ?? null,
          head_tree: params.anchor.head_tree,
          line_text: "",
        });
        shelf.threads = [...shelf.threads, created];
        return created;
      }
      return base(call);
    };
    const { wrapper } = await mountChanges(shelf, { respond: custom });
    try {
      await rowOf(wrapper, "del").find(".hk-diff-viewer__anno").trigger("click");
      await settle();
      const composer = wrapper.find(".noa-thread-composer");
      expect(composer.find(".noa-thread-anchor").text()).toBe("src/a.ts:5");
      await composer.find("textarea").setValue("old line note");
      await button(wrapper, "Post")!.trigger("click");
      await settle(6);
      expect(hub.calls("prs.threads.create").map((call) => call.params)).toEqual([
        {
          number: NUMBER,
          body: "old line note",
          anchor: { path: "src/a.ts", old_line: 5, new_line: null, head_tree: HEAD_TREE },
        },
      ]);
    } finally {
      wrapper.unmount();
    }
  });

  it("a reader sees the badges but a click opens no composer and sends nothing", async () => {
    const shelf: Shelf = { headTree: HEAD_TREE, threads: [thread(1, anchored({ new_line: 5 }))] };
    const { wrapper } = await mountChanges(shelf, { role: "reader" });
    try {
      const badge = wrapper.find(".hk-diff-viewer__anno");
      expect(badge.exists()).toBe(true);
      await badge.trigger("click");
      await settle();
      expect(wrapper.find(".noa-thread-composer").exists()).toBe(false);
      expect(hub.calls("prs.threads.create")).toHaveLength(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("a merged request shows the badges but opens no composer on click", async () => {
    const shelf: Shelf = { headTree: HEAD_TREE, threads: [thread(1, anchored({ new_line: 5 }))] };
    const { wrapper } = await mountChanges(shelf, { state: "merged" });
    try {
      const badge = wrapper.find(".hk-diff-viewer__anno");
      expect(badge.exists()).toBe(true);
      await badge.trigger("click");
      await settle();
      expect(wrapper.find(".noa-thread-composer").exists()).toBe(false);
      expect(hub.calls("prs.threads.create")).toHaveLength(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("Cancel closes the composer without a request and drops the draft", async () => {
    const shelf: Shelf = { headTree: HEAD_TREE, threads: [thread(1, anchored({ new_line: 5 }))] };
    const { wrapper } = await mountChanges(shelf);
    try {
      await rowOf(wrapper, "add").find(".hk-diff-viewer__anno").trigger("click");
      await settle();
      await wrapper.find(".noa-thread-composer textarea").setValue("never mind");
      await button(wrapper, "Cancel")!.trigger("click");
      await settle();
      expect(wrapper.find(".noa-thread-composer").exists()).toBe(false);
      expect(hub.calls("prs.threads.create")).toHaveLength(0);
      // Re-opening the composer starts from an empty draft.
      await rowOf(wrapper, "add").find(".hk-diff-viewer__anno").trigger("click");
      await settle();
      expect(
        (wrapper.find(".noa-thread-composer textarea").element as HTMLTextAreaElement).value,
      ).toBe("");
    } finally {
      wrapper.unmount();
    }
  });

  it("a refused create keeps the composer open with the server's message inline", async () => {
    const refusal = "anchor names no line in this change";
    const shelf: Shelf = { headTree: HEAD_TREE, threads: [thread(1, anchored({ new_line: 5 }))] };
    const base = responder(shelf);
    const custom: Responder = (call) => {
      if (call.method === "prs.threads.create") {
        throw statusRefusal(400, refusal)("prs.threads.create");
      }
      return base(call);
    };
    const { wrapper } = await mountChanges(shelf, { respond: custom });
    try {
      await rowOf(wrapper, "add").find(".hk-diff-viewer__anno").trigger("click");
      await settle();
      await wrapper.find(".noa-thread-composer textarea").setValue("one more");
      await button(wrapper, "Post")!.trigger("click");
      await settle();
      const composer = wrapper.find(".noa-thread-composer");
      expect(composer.exists()).toBe(true);
      const alert = composer.find(".hk-alert-error");
      expect(alert.exists()).toBe(true);
      expect(alert.text()).toContain(refusal);
      // The draft stays to fix and the list was not re-read.
      expect((composer.find("textarea").element as HTMLTextAreaElement).value).toBe("one more");
      expect(hub.count("prs.threads.list")).toBe(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("a refused thread list leaves the diff standing, only without badges", async () => {
    const shelf: Shelf = { headTree: HEAD_TREE, threads: [thread(1, anchored({ new_line: 5 }))] };
    const base = responder(shelf);
    const { wrapper } = await mountChanges(shelf, {
      respond: (call) => {
        if (call.method === "prs.threads.list") {
          throw statusRefusal(400, "thread list unreadable")("prs.threads.list");
        }
        return base(call);
      },
    });
    try {
      expect(wrapper.find(".hk-diff-viewer").exists()).toBe(true);
      expect(rows(wrapper)).toHaveLength(4);
      expect(wrapper.find(".hk-diff-viewer__anno").exists()).toBe(false);
      expect(wrapper.text()).not.toContain("thread list unreadable");
    } finally {
      wrapper.unmount();
    }
  });

  it("badges from a two-page list, walking the cursor beside the diff", async () => {
    const shelf: Shelf = { headTree: HEAD_TREE, threads: [thread(1, anchored({ new_line: 5 }))] };
    const base = responder(shelf);
    const second = thread(2, anchored({ new_line: 5 }), "ada");
    const { wrapper } = await mountChanges(shelf, {
      respond: (call) => {
        if (call.method !== "prs.threads.list") return base(call);
        // Page one names its cursor; the page behind it ends the walk.
        return (call.params as { after?: number }).after === undefined
          ? { head_tree: HEAD_TREE, threads: shelf.threads, next: 1 }
          : { head_tree: HEAD_TREE, threads: [second], next: null };
      },
    });
    try {
      // Both pages were read with the diff, the cursor naming the first page's
      // last id, and every thread badged the line as one list would.
      expect(hub.calls("prs.threads.list").map((call) => call.params)).toEqual([{ number: NUMBER }, { number: NUMBER, after: 1 }]);
      expect(hub.calls("diff.pr")).toHaveLength(1);
      const badge = rowOf(wrapper, "add").find(".hk-diff-viewer__anno");
      expect(badge.text()).toBe("2");
      expect(badge.attributes("data-tone")).toBe("attention");
      expect(fileCell(wrapper, "src/a.ts").find(".hk-badge").text()).toBe("2 threads");
      // The gutter needs no whole thread: summaries are all it reads.
      expect(hub.calls("prs.threads.get")).toHaveLength(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("a refused second page leaves the diff standing without badges, like a refused list", async () => {
    const shelf: Shelf = { headTree: HEAD_TREE, threads: [thread(1, anchored({ new_line: 5 }))] };
    const base = responder(shelf);
    const { wrapper } = await mountChanges(shelf, {
      respond: (call) => {
        if (call.method === "prs.threads.list") {
          if ((call.params as { after?: number }).after !== undefined) {
            throw statusRefusal(400, "thread list unreadable")("prs.threads.list");
          }
          return { head_tree: HEAD_TREE, threads: shelf.threads, next: 1 };
        }
        return base(call);
      },
    });
    try {
      // The first page's thread is not badged half-way: a refused page is a
      // refused list, and the diff stands exactly as before.
      expect(wrapper.find(".hk-diff-viewer").exists()).toBe(true);
      expect(rows(wrapper)).toHaveLength(4);
      expect(wrapper.find(".hk-diff-viewer__anno").exists()).toBe(false);
      expect(wrapper.text()).not.toContain("thread list unreadable");
    } finally {
      wrapper.unmount();
    }
  });

  it("re-reads the thread list with the pair move and re-badges against the new head", async () => {
    const shelf: Shelf = { headTree: HEAD_TREE, threads: [thread(1, anchored({ new_line: 5 }))] };
    const { wrapper } = await mountChanges(shelf, { respond: responder(shelf) });
    try {
      expect(hub.count("prs.threads.list")).toBe(1);
      expect(rows(wrapper)).toHaveLength(4);
      expect(wrapper.findAll(".hk-diff-viewer__anno")).toHaveLength(1);
      // The page bumps the token when a merge re-points the pair; the list
      // rides along and reports the merged head tree.
      shelf.headTree = "tree-merged";
      shelf.diff = {
        ...DIFF_PR,
        base: "noa_parent",
        head: "noa_merged",
        head_tree: "tree-merged",
        source: "merge-snapshot",
      };
      await wrapper.setProps({ reloadToken: 1 });
      await settle(6);
      expect(hub.count("prs.threads.list")).toBe(2);
      // The open panel followed the moved pair...
      expect(hub.calls("diff.file").map((call) => call.params)).toEqual([
        { base: "noa_base", head: "noa_head", path: "src/a.ts" },
        { base: "noa_parent", head: "noa_merged", path: "src/a.ts" },
      ]);
      // ...and the anchor from the old head is outdated against the new one.
      expect(wrapper.find(".hk-diff-viewer").exists()).toBe(true);
      expect(wrapper.find(".hk-diff-viewer__anno").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps the composer you switch to while an earlier create is still in flight", async () => {
    const shelf: Shelf = {
      headTree: HEAD_TREE,
      threads: [thread(1, anchored({ new_line: 5 })), thread(2, anchored({ new_line: 4 }))],
    };
    const base = responder(shelf);
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    let created = 0;
    const custom: Responder = async (call) => {
      if (call.method === "prs.threads.create") {
        created += 1;
        await held;
        return thread(3, anchored({ new_line: 5 }));
      }
      return base(call);
    };
    const { wrapper } = await mountChanges(shelf, { respond: custom });
    try {
      // Post from the addition's badge (new 5): the create is held.
      await rowOf(wrapper, "add").find(".hk-diff-viewer__anno").trigger("click");
      await settle();
      await wrapper.find(".noa-thread-composer textarea").setValue("first line");
      await button(wrapper, "Post")!.trigger("click");
      await settle(2);
      expect(created).toBe(1);
      // While it is in flight the reader moves the composer to another line
      // (the context's new side, line 4).
      const firstContext = rows(wrapper)[0]!;
      const newSide = firstContext.findAll(".hk-diff-viewer__no")[1]!;
      await newSide.find(".hk-diff-viewer__anno").trigger("click");
      await settle();
      expect(wrapper.find(".noa-thread-composer .noa-thread-anchor").text()).toBe("src/a.ts:4");
      // The earlier create settles: the composer now open is untouched.
      release();
      await settle(6);
      expect(wrapper.find(".noa-thread-composer").exists()).toBe(true);
      expect(wrapper.find(".noa-thread-composer .noa-thread-anchor").text()).toBe("src/a.ts:4");
      expect(
        (wrapper.find(".noa-thread-composer textarea").element as HTMLTextAreaElement).value,
      ).toBe("");
      // ...and the created thread still asked the owner to re-read the list.
      expect(hub.count("prs.threads.list")).toBe(2);
    } finally {
      wrapper.unmount();
    }
  });

  it("never lands an earlier create's refusal under the anchor now open", async () => {
    const shelf: Shelf = {
      headTree: HEAD_TREE,
      threads: [thread(1, anchored({ new_line: 5 })), thread(2, anchored({ new_line: 4 }))],
    };
    const base = responder(shelf);
    let fail!: () => void;
    const held = new Promise<void>((resolve) => {
      fail = resolve;
    });
    const custom: Responder = async (call) => {
      if (call.method === "prs.threads.create") {
        await held;
        throw statusRefusal(400, "anchor names no line in this change")("prs.threads.create");
      }
      return base(call);
    };
    const { wrapper } = await mountChanges(shelf, { respond: custom });
    try {
      await rowOf(wrapper, "add").find(".hk-diff-viewer__anno").trigger("click");
      await settle();
      await wrapper.find(".noa-thread-composer textarea").setValue("first line");
      await button(wrapper, "Post")!.trigger("click");
      await settle(2);
      const firstContext = rows(wrapper)[0]!;
      await firstContext.findAll(".hk-diff-viewer__no")[1]!.find(".hk-diff-viewer__anno").trigger("click");
      await settle();
      expect(wrapper.find(".noa-thread-composer .noa-thread-anchor").text()).toBe("src/a.ts:4");
      fail();
      await settle(6);
      const composer = wrapper.find(".noa-thread-composer");
      expect(composer.exists()).toBe(true);
      expect(composer.find(".noa-thread-anchor").text()).toBe("src/a.ts:4");
      // The refusal belongs to the line that was posted, not this one.
      expect(composer.find(".hk-alert-error").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("ignores a PR-level thread and a foreign path at the same line, and marks a mixed line attention", async () => {
    const shelf: Shelf = {
      headTree: HEAD_TREE,
      threads: [
        // A PR-level thread (no anchor) must not crash the annotations.
        thread(1, null),
        // Another path anchoring at the SAME line number the addition renders:
        // if the path guard were dropped this would badge this file.
        thread(2, anchored({ path: "README.md", new_line: 5 })),
        // Mixed line: unresolved first, resolved last -- the unresolved thread
        // must keep the line in the attention tone (OR-merge, not last-wins).
        thread(3, anchored({ new_line: 5 })),
        thread(4, anchored({ new_line: 5 }), "ada"),
      ],
    };
    const { wrapper } = await mountChanges(shelf);
    try {
      const badge = rowOf(wrapper, "add").find(".hk-diff-viewer__anno");
      expect(badge.exists()).toBe(true);
      expect(badge.text()).toBe("2");
      expect(badge.attributes("data-tone")).toBe("attention");
    } finally {
      wrapper.unmount();
    }
  });

  it("a re-click on the same anchor keeps the draft, and a closed request hides the composer", async () => {
    const shelf: Shelf = { headTree: HEAD_TREE, threads: [thread(1, anchored({ new_line: 5 }))] };
    const { wrapper } = await mountChanges(shelf);
    try {
      const badge = rowOf(wrapper, "add").find(".hk-diff-viewer__anno");
      await badge.trigger("click");
      await settle();
      await wrapper.find(".noa-thread-composer textarea").setValue("keep me");
      await badge.trigger("click");
      await settle();
      expect(
        (wrapper.find(".noa-thread-composer textarea").element as HTMLTextAreaElement).value,
      ).toBe("keep me");
      // The request closes while the composer sits open: it disappears and
      // nothing can be posted from it any more.
      await wrapper.setProps({ state: "merged" });
      await settle(4);
      expect(wrapper.find(".noa-thread-composer").exists()).toBe(false);
      expect(hub.calls("prs.threads.create")).toHaveLength(0);
    } finally {
      wrapper.unmount();
    }
  });
});
