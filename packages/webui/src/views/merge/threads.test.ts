import { describe, expect, it } from "vitest";

import type { PrThread, PrThreadSummary } from "@/bindings";
import { statusRefusal } from "@/test/rpcFake";

import { loadAllThreads, MAX_THREAD_PAGES } from "./threads";

// The whole-list walk over the paged `prs.threads.list`: it follows `next`
// with the default page size until the server answers `null`, stops at its
// hard cap and says so, and lets a refused page refuse the whole read.

function thread(id: number): PrThread {
  return {
    id,
    anchor: null,
    posts: [{ seq: 1, author: "ada", body: `thread ${id}`, created_us: 1 }],
    resolved_by: null,
    resolved_us: null,
    created_us: 1,
  };
}

function summary(id: number, postsTruncated = false): PrThreadSummary {
  return { ...thread(id), posts_truncated: postsTruncated };
}

describe("loadAllThreads", () => {
  it("follows next across two pages and stops at null, without naming a limit", async () => {
    const first = [summary(1), summary(2, true)];
    const last = [summary(3)];
    const calls: { number: number; limit?: number; after?: number }[] = [];
    const all = await loadAllThreads(7, async (page) => {
      calls.push(page);
      return page.after === 2
        ? { head_tree: "tree-head", threads: last, next: null }
        : { head_tree: "tree-head", threads: first, next: 2 };
    });
    // The first page names no cursor and no limit (the server's default
    // page); the second resumes behind the first page's last id.
    expect(calls).toEqual([{ number: 7 }, { number: 7, after: 2 }]);
    expect(all).toEqual({
      headTree: "tree-head",
      threads: [summary(1), summary(2, true), summary(3)],
      complete: true,
    });
  });

  it("is one call and complete when the first page is the last", async () => {
    let calls = 0;
    const all = await loadAllThreads(7, async () => {
      calls += 1;
      return { head_tree: "tree-head", threads: [], next: null };
    });
    expect(calls).toBe(1);
    expect(all).toEqual({ headTree: "tree-head", threads: [], complete: true });
  });

  it("reads a page that carries no cursor as the end, never looping", async () => {
    let calls = 0;
    const all = await loadAllThreads(7, async () => {
      calls += 1;
      // An older server (or a bare fixture): every thread, no `next` member.
      return { head_tree: "tree-head", threads: [summary(1)] } as never;
    });
    expect(calls).toBe(1);
    expect(all.complete).toBe(true);
    expect(all.threads).toHaveLength(1);
  });

  it("stops at the hard cap and reports complete: false", async () => {
    let calls = 0;
    const all = await loadAllThreads(7, async (page) => {
      calls += 1;
      // MUT: M-CAP — with the hard stop removed this walk never ends: the
      // fake answers synchronously, so the loop starves even the test
      // runner's timeout. The fake therefore REFUSES past the cap: a removed
      // stop turns this test red here instead of hanging the suite.
      if (calls > MAX_THREAD_PAGES + 2) {
        throw new Error("the walk ran past the hard cap");
      }
      // A server that keeps naming a cursor, even one that never moves.
      return { head_tree: "tree-head", threads: [summary((page.after ?? 0) + 1)], next: page.after ?? 1 };
    });
    expect(calls).toBe(MAX_THREAD_PAGES);
    expect(all.complete).toBe(false);
    expect(all.threads).toHaveLength(MAX_THREAD_PAGES);
  });

  it("lets a refused page refuse the whole read like the single call did", async () => {
    const refusal = statusRefusal(400, "thread list unreadable")("prs.threads.list");
    let calls = 0;
    await expect(
      loadAllThreads(7, async (page) => {
        calls += 1;
        if (page.after !== undefined) throw refusal;
        return { head_tree: "tree-head", threads: [summary(1)], next: 1 };
      }),
    ).rejects.toBe(refusal);
    expect(calls).toBe(2);
  });
});
