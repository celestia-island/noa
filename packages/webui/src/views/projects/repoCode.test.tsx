import { flushPromises, mount } from "@vue/test-utils";
import { createPinia } from "pinia";
import { beforeEach, describe, expect, it } from "vitest";
import { nextTick } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { setRpcClientFactory } from "@/api/gateway";
import type { RepoCommitsResult, RepoRefsResult } from "@/bindings";
import { installNoaI18n } from "@/i18n";
import { FakeRpcHub, type RecordedCall } from "@/test/rpcFake";
import ProjectOverviewView from "@/views/projects/ProjectOverviewView";

// Slice 3e's Code block, on the real project page over the recording RPC fake:
//
//   * branches render default-branch-first then alphabetical (the view keeps
//     the order deterministic even if a response arrives unsorted), with the
//     default badge and a head-commit link to /snapshots/<id>,
//   * tags render in a strip when the repo has any,
//   * the selected ref rides ?ref= exactly like the merge request page's
//     ?tab=: a click rewrites the query and reloads repos.commits, and a deep
//     link selects the branch on mount,
//   * a dangling branch (head_commit: null) keeps its row without crashing,
//   * an empty repo (no branches, no tags) shows one muted line and makes no
//     doomed repos.commits read,
//   * commit rows link at /snapshots/<id> and a truncated page notes it.

const PROJECT = {
  name: "demo",
  description: "Demo project",
  default_branch: "main",
  origin: "mirror",
  created_us: 1_700_000_000_000_000,
};

function commit(
  snapshot: string,
  message: string,
  timestamp: number,
  parents: string[] = [],
) {
  return {
    snapshot,
    tree_hash: "tree-main",
    parents,
    workspace: "main",
    author: "ada",
    timestamp,
    message,
  };
}

/** Four branches delivered OUT of order on purpose: the view must sort them
 *  default-first then alphabetical. One (dangling) has a null head. */
function refsFixture(): RepoRefsResult {
  return {
    repo: "demo",
    default_branch: "main",
    branches: [
      {
        name: "zeta",
        snapshot: "noa_zeta",
        head_commit: commit("noa_zeta", "zeta work", 1_700_000_300_000_000),
      },
      {
        name: "feature/x",
        snapshot: "noa_feature",
        head_commit: commit("noa_feature", "feature work", 1_700_000_200_000_000),
      },
      {
        name: "main",
        snapshot: "noa_main",
        head_commit: commit("noa_main", "main work", 1_700_000_100_000_000),
      },
      { name: "dangling", snapshot: "noa_gone", head_commit: null },
    ],
    tags: [
      { name: "v1.0", snapshot: "noa_tag_v1" },
      { name: "alpha", snapshot: "noa_tag_alpha" },
    ],
  };
}

function commitsByRef(): Record<string, RepoCommitsResult> {
  return {
    main: {
      repo: "demo",
      ref: "main",
      truncated: false,
      commits: [
        commit("noa_main", "main work", 1_700_000_100_000_000, ["noa_parent"]),
        commit("noa_parent", "parent work", 1_700_000_000_000_000),
      ],
    },
    "feature/x": {
      repo: "demo",
      ref: "feature/x",
      truncated: true,
      commits: [commit("noa_feature", "feature work", 1_700_000_200_000_000)],
    },
    zeta: {
      repo: "demo",
      ref: "zeta",
      truncated: false,
      commits: [commit("noa_zeta", "zeta work", 1_700_000_300_000_000)],
    },
  };
}

function makeRouter(): Router {
  return createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: "/", component: { render: () => null } },
      { path: "/projects/:project", component: { render: () => null } },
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

async function mountPage(path: string) {
  const router = makeRouter();
  await router.push(path);
  await router.isReady();
  const wrapper = mount(ProjectOverviewView, {
    global: { plugins: [createPinia(), router] },
  });
  await settle();
  return { wrapper, router };
}

function branchButton(wrapper: ReturnType<typeof mount>, name: string) {
  return wrapper
    .findAll("button.noa-code-branch-button")
    .find((button) => button.text() === name);
}

describe("project code block", () => {
  let hub: FakeRpcHub;
  let refs: RepoRefsResult;

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
    refs = refsFixture();
    hub.respond = (call: RecordedCall) => {
      switch (call.method) {
        case "repos.get":
          return PROJECT;
        case "repos.refs.list":
          return refs;
        case "repos.commits": {
          const ref = (call.params as { ref?: string }).ref ?? "main";
          return (
            commitsByRef()[ref] ?? {
              repo: "demo",
              ref,
              truncated: false,
              commits: [],
            }
          );
        }
        case "prs.list":
        case "runs.list":
          return [];
        default:
          return null;
      }
    };
  });

  it("orders branches default-first, renders tags and keeps a dangling row", async () => {
    const { wrapper } = await mountPage("/projects/demo");
    try {
      const names = wrapper
        .findAll("button.noa-code-branch-button")
        .map((button) => button.text());
      expect(names).toEqual(["main", "dangling", "feature/x", "zeta"]);

      // The default branch carries the badge; no other row does.
      const branchCells = wrapper.findAll(".noa-code-branch");
      expect(branchCells[0]!.text()).toContain("Default");
      expect(branchCells[1]!.text()).not.toContain("Default");

      // Tags strip: alphabetical, every tag listed.
      const strip = wrapper.find(".noa-code-tag-strip").text();
      expect(strip).toContain("alpha");
      expect(strip).toContain("v1.0");
      expect(strip.indexOf("alpha")).toBeLessThan(strip.indexOf("v1.0"));

      // The dangling row survives: muted "None" in its head-commit cell.
      const danglingRow = wrapper
        .findAll("tbody tr")
        .find((row) => row.text().includes("dangling"));
      expect(danglingRow).toBeTruthy();
      expect(danglingRow!.text()).toContain("None");

      // Branch head links and commit links point at /snapshots/<id>.
      const hrefs = wrapper
        .findAll("a.noa-link")
        .map((link) => link.attributes("href") ?? "");
      expect(hrefs.some((href) => href.includes("/snapshots/noa_main"))).toBe(true);
      expect(hrefs.some((href) => href.includes("/snapshots/noa_feature"))).toBe(true);
      expect(hrefs.some((href) => href.includes("/snapshots/noa_parent"))).toBe(true);

      // The default branch's history is the initial commits read.
      expect(hub.calls("repos.commits").map((call) => call.params)).toEqual([
        { repo: "demo", ref: "main" },
      ]);
      expect(wrapper.text()).toContain("parent work");
    } finally {
      wrapper.unmount();
    }
  });

  it("clicking a branch sets ?ref= and swaps the commit list", async () => {
    const { wrapper, router } = await mountPage("/projects/demo");
    try {
      expect(wrapper.text()).toContain("parent work");
      expect(wrapper.text()).not.toContain("More commits exist than are listed.");
      const feature = branchButton(wrapper, "feature/x")!;
      expect(feature).toBeTruthy();
      await feature.trigger("click");
      await settle();

      expect(router.currentRoute.value.query["ref"]).toBe("feature/x");
      expect(hub.calls("repos.commits").map((call) => call.params)).toEqual([
        { repo: "demo", ref: "main" },
        { repo: "demo", ref: "feature/x" },
      ]);
      expect(wrapper.text()).toContain("feature work");
      expect(wrapper.text()).not.toContain("parent work");
      // The truncated page notes more reachable commits exist.
      expect(wrapper.text()).toContain("More commits exist than are listed.");
      // The selected branch is marked for assistive tech too.
      expect(branchButton(wrapper, "feature/x")!.attributes("aria-pressed")).toBe("true");
    } finally {
      wrapper.unmount();
    }
  });

  it("selects the ?ref= branch on mount", async () => {
    const { wrapper, router } = await mountPage("/projects/demo?ref=feature/x");
    try {
      expect(hub.calls("repos.commits").map((call) => call.params)).toEqual([
        { repo: "demo", ref: "feature/x" },
      ]);
      expect(wrapper.text()).toContain("feature work");
      expect(wrapper.text()).not.toContain("parent work");
      expect(router.currentRoute.value.query["ref"]).toBe("feature/x");
      expect(branchButton(wrapper, "feature/x")!.attributes("aria-pressed")).toBe("true");
      expect(branchButton(wrapper, "main")!.attributes("aria-pressed")).toBe("false");
    } finally {
      wrapper.unmount();
    }
  });

  it("shows one muted line for an empty repo and skips the commits read", async () => {
    refs = { repo: "demo", default_branch: "main", branches: [], tags: [] };
    const { wrapper } = await mountPage("/projects/demo");
    try {
      expect(wrapper.text()).toContain("This repository has no branches or tags yet.");
      expect(wrapper.findAll("button.noa-code-branch-button")).toHaveLength(0);
      expect(hub.calls("repos.commits")).toHaveLength(0);
    } finally {
      wrapper.unmount();
    }
  });
  it("opens on the first listed branch when the registered default is not a branch", async () => {
    // A mirror job auto-registers with default_branch "master" while it
    // tracks "main": the page must not open on a ref the repo lacks.
    refs = { ...refsFixture(), default_branch: "master" };
    hub.respond = (call: RecordedCall) => {
      switch (call.method) {
        case "repos.get":
          return PROJECT;
        case "repos.refs.list":
          return refs;
        case "repos.commits":
          return commitsByRef()[(call.params as { ref: string }).ref] ?? {
            repo: "demo",
            ref: (call.params as { ref: string }).ref,
            truncated: false,
            commits: [],
          };
        default:
          return [];
      }
    };
    const { wrapper } = await mountPage("/projects/demo");
    try {
      const reads = hub.calls("repos.commits").map(
        (call) => (call.params as { ref: string }).ref,
      );
      expect(reads).not.toContain("master");
      // The fallback is the alphabetically first branch that has a head
      // commit ("feature/x" here: "dangling" sorts first but has none).
      expect(reads[0]).toBe("feature/x");
    } finally {
      wrapper.unmount();
    }
  });

  it("drops a commit read that lands after the project switched", async () => {
    // Project A's FIRST commits read is held in flight. The route switches to
    // project B, whose refs read is ALSO held. A's read lands in that window: on
    // a page that does not re-sequence its commits lane it would write A's rows
    // under B. Then B's refs land and B's own read is requested.
    let releaseA!: () => void;
    const heldA = new Promise<void>((resolve) => { releaseA = resolve; });
    let releaseRefsB!: () => void;
    const heldRefsB = new Promise<void>((resolve) => { releaseRefsB = resolve; });
    let demoReads = 0;
    const refsB: RepoRefsResult = {
      repo: "other",
      default_branch: "trunk",
      branches: [
        { name: "trunk", snapshot: "noa_b", head_commit: commit("noa_b", "B work", 1) },
      ],
      tags: [],
    };
    hub.respond = async (call: RecordedCall) => {
      if (call.method === "repos.refs.list") {
        if ((call.params as { repo: string }).repo !== "other") return refsFixture();
        await heldRefsB;
        return refsB;
      }
      if (call.method === "repos.commits") {
        const { repo, ref } = call.params as { repo: string; ref: string };
        if (repo === "demo") {
          if (demoReads++ === 0) await heldA;
          return commitsByRef()[ref] ?? { repo, ref, truncated: false, commits: [] };
        }
        return { repo: "other", ref, truncated: false, commits: [commit("noa_b", "B work", 1)] };
      }
      if (call.method === "repos.get") {
        return (call.params as { name: string }).name === "other"
          ? { ...PROJECT, name: "other", default_branch: "trunk" }
          : PROJECT;
      }
      return [];
    };
    const { wrapper, router } = await mountPage("/projects/demo");
    try {
      await router.push("/projects/other");
      await settle();
      // B's refs are still in flight; A's read lands NOW.
      releaseA();
      await settle(3);
      expect(wrapper.text()).not.toContain("main work");
      // B's refs land, B's commits are read, and only B's rows remain.
      releaseRefsB();
      await settle(3);
      const reads = hub.calls("repos.commits").map((call) => call.params as { repo: string });
      expect(reads.map((read) => read.repo)).toEqual(["demo", "other"]);
      const text = wrapper.text();
      expect(text).toContain("B work");
      expect(text).not.toContain("main work");
    } finally {
      wrapper.unmount();
    }
  });

  it("says loading, not the empty verdict, while a switched project's refs reload", async () => {
    // After a project switch the previous repo's answer still sits in the
    // lane until the new one's refs land; that window must read as loading,
    // never as "this repository has no branches".
    let releaseRefsB!: () => void;
    const heldRefsB = new Promise<void>((resolve) => { releaseRefsB = resolve; });
    hub.respond = async (call: RecordedCall) => {
      if (call.method === "repos.refs.list") {
        if ((call.params as { repo: string }).repo !== "other") return refsFixture();
        await heldRefsB;
        return { repo: "other", default_branch: "trunk", branches: [], tags: [] };
      }
      if (call.method === "repos.get") {
        return (call.params as { name: string }).name === "other"
          ? { ...PROJECT, name: "other", default_branch: "trunk" }
          : PROJECT;
      }
      return [];
    };
    const { wrapper, router } = await mountPage("/projects/demo");
    try {
      await router.push("/projects/other");
      await settle();
      const text = wrapper.text();
      expect(text).not.toContain("This repository has no branches or tags yet.");
      expect(text).toContain("Loading");
      expect(wrapper.findAll("button.noa-code-branch-button")).toHaveLength(0);
      releaseRefsB();
      await settle(3);
      expect(wrapper.text()).toContain("This repository has no branches or tags yet.");
    } finally {
      wrapper.unmount();
    }
  });

  it("shows the empty commits verdict for a tag-only repository", async () => {
    // A tag-only repo (branches empty, tags non-empty) has no ref to walk:
    // the lane resolves null without a read, so a `loading` gate would stay
    // up forever. The page must say there are no commits, at once.
    refs = {
      repo: "demo",
      default_branch: "main",
      branches: [],
      tags: [{ name: "v1.0", snapshot: "noa_tag" }],
    };
    const { wrapper } = await mountPage("/projects/demo");
    try {
      expect(wrapper.text()).toContain("No commits on this ref yet.");
      expect(wrapper.text()).not.toContain("Loading");
      expect(hub.calls("repos.commits")).toHaveLength(0);
    } finally {
      wrapper.unmount();
    }
  });

});
