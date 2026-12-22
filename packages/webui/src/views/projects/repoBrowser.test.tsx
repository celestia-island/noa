import { flushPromises, mount } from "@vue/test-utils";
import { createPinia } from "pinia";
import { beforeEach, describe, expect, it } from "vitest";
import { defineComponent, nextTick } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { provideActionBar } from "@celestia-island/hikari";

import { setRpcClientFactory } from "@/api/gateway";
import type { RepoRefsResult, TreeEntryWire, TreeListResult } from "@/bindings";
import { installNoaI18n } from "@/i18n";
import { FakeRpcHub, statusRefusal, type RecordedCall } from "@/test/rpcFake";
import ProjectOverviewView from "@/views/projects/ProjectOverviewView";
import RepoCodeView from "@/views/projects/RepoCodeView";

// Slice 3f's repository file browser (Project -> Code), on the real page
// over the recording RPC fake:
//
//   * the code route resolves ref -> snapshot -> tree (the ref row's own
//     snapshot id, no commits walk) and renders the root entries,
//   * `?ref=` and `?path=` are deep links, a directory row sets `?path=`,
//     a file row opens the shared viewer with one `blob.get`,
//   * the footer-centre ref switcher (HkAdaptiveTabs) selects another ref,
//     drops `?path=` and reloads from that ref's snapshot; a tag-only repo
//     opens its tag's snapshot,
//   * an unknown `?ref=` and a dangling branch are the typed 404 state with
//     the server's message, never an empty tree,
//   * a tree_list 404 shows the error state with retry and a back-to-root
//     link,
//   * a project switch never leaves the previous repo's entries on screen,
//   * the overview's Code card links at the code route with the ref encoded.

const PROJECT = {
  name: "demo",
  description: "Demo project",
  default_branch: "main",
  origin: "mirror",
  created_us: 1_700_000_000_000_000,
};

function commit(snapshot: string, message: string, timestamp: number) {
  return {
    snapshot,
    tree_hash: "tree-" + snapshot,
    parents: [],
    workspace: "main",
    author: "ada",
    timestamp,
    message,
  };
}

const SNAPSHOTS: Record<string, { id: string; tree_hash: string }> = {
  noa_main: { id: "noa_main", tree_hash: "tree-main" },
  noa_feature: { id: "noa_feature", tree_hash: "tree-feature" },
  noa_tag: { id: "noa_tag", tree_hash: "tree-tag" },
  noa_b: { id: "noa_b", tree_hash: "tree-b" },
};

function snapshotFor(id: string) {
  const found = SNAPSHOTS[id];
  if (!found) return null;
  return {
    ...found,
    parents: [],
    workspace: "main",
    author: "ada",
    timestamp: 1_700_000_000_000_000,
    message: id + " work",
  };
}

const TREES: Record<string, Record<string, TreeEntryWire[]>> = {
  "tree-main": {
    "": [
      { name: "src", kind: "tree", id: "tree-src", path: "src" },
      { name: "README.md", kind: "blob", id: "blob-readme", path: "README.md" },
      { name: "link.ts", kind: "symlink", id: "blob-link", path: "link.ts" },
      { name: "sub", kind: "gitlink", id: "commit-abc", path: "sub" },
    ],
    src: [
      { name: "lib", kind: "tree", id: "tree-lib", path: "src/lib" },
      { name: "main.ts", kind: "blob", id: "blob-main", path: "src/main.ts" },
    ],
    "src/lib": [{ name: "mod.ts", kind: "blob", id: "blob-mod", path: "src/lib/mod.ts" }],
  },
  "tree-feature": {
    "": [{ name: "feature.txt", kind: "blob", id: "blob-feature", path: "feature.txt" }],
  },
  "tree-tag": {
    "": [{ name: "tag.txt", kind: "blob", id: "blob-tag", path: "tag.txt" }],
  },
  "tree-b": {
    "": [{ name: "other.txt", kind: "blob", id: "blob-other", path: "other.txt" }],
  },
};

function treeFor(call: RecordedCall): TreeListResult {
  const { hash, path } = call.params as { hash: string; path?: string };
  const levels = TREES[hash];
  if (!levels) {
    throw statusRefusal(404, `tree '${hash}' not found in the object store`)("tree.list");
  }
  const entries = levels[path ?? ""];
  if (!entries) {
    throw statusRefusal(404, `path '${path ?? ""}' not found in tree '${hash}'`)("tree.list");
  }
  return { path: path ?? "", entries };
}

const BLOBS: Record<string, string> = {
  "blob-readme": "# hello\n",
  "blob-link": "target.ts\n",
  "blob-main": "const main = 1;\n",
  "blob-feature": "feature\n",
  "blob-tag": "tagged\n",
  "blob-other": "other\n",
};

function blobFor(call: RecordedCall) {
  const hash = (call.params as { hash: string }).hash;
  if (!hash.startsWith("blob-")) {
    throw statusRefusal(404, `blob '${hash}' not found`)("blob.get");
  }
  const text = BLOBS[hash] ?? "# " + hash + "\n";
  return { hash, encoding: "base64", content: btoa(text), size: text.length };
}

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
      { name: "v1.0", snapshot: "noa_tag" },
      { name: "alpha", snapshot: "noa_tag" },
    ],
  };
}

function otherRefsFixture(): RepoRefsResult {
  return {
    repo: "other",
    default_branch: "trunk",
    branches: [
      {
        name: "trunk",
        snapshot: "noa_b",
        head_commit: commit("noa_b", "B work", 1_700_000_400_000_000),
      },
    ],
    tags: [],
  };
}

function makeRouter(): Router {
  return createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: "/", component: { render: () => null } },
      { path: "/projects/:project", component: { render: () => null } },
      { path: "/projects/:project/code", name: "projectCode", component: { render: () => null } },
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

let hub: FakeRpcHub;
let refs: RepoRefsResult;
let otherRefs: RepoRefsResult;

function baseResponse(call: RecordedCall): unknown {
  switch (call.method) {
    case "repos.get": {
      const name = (call.params as { name: string }).name;
      return name === "other"
        ? { ...PROJECT, name: "other", default_branch: "trunk" }
        : PROJECT;
    }
    case "repos.refs.list": {
      const repo = (call.params as { repo: string }).repo;
      return repo === "other" ? otherRefs : refs;
    }
    case "repos.commits": {
      const { repo, ref } = call.params as { repo: string; ref?: string };
      return { repo, ref: ref ?? "main", truncated: false, commits: [] };
    }
    case "snapshots.get": {
      const id = (call.params as { id: string }).id;
      const snapshot = snapshotFor(id);
      if (!snapshot) {
        throw statusRefusal(404, `snapshot '${id}' not found`)("snapshots.get");
      }
      return snapshot;
    }
    case "tree.list":
      return treeFor(call);
    case "blob.get":
      return blobFor(call);
    default:
      return [];
  }
}

async function mountCode(path: string) {
  const router = makeRouter();
  await router.push(path);
  await router.isReady();
  const Host = defineComponent({
    setup() {
      const bar = provideActionBar();
      return () => (
        <div>
          <div class="test-footer">
            {bar.footerCenter.value ? bar.footerCenter.value() : null}
          </div>
          <RepoCodeView />
        </div>
      );
    },
  });
  const wrapper = mount(Host, { global: { plugins: [createPinia(), router] } });
  await settle();
  return { wrapper, router };
}

async function mountOverview(path: string) {
  const router = makeRouter();
  await router.push(path);
  await router.isReady();
  const wrapper = mount(ProjectOverviewView, { global: { plugins: [createPinia(), router] } });
  await settle();
  return { wrapper, router };
}

function footerTab(wrapper: ReturnType<typeof mount>, label: string) {
  return wrapper.findAll(".test-footer [role=tab]").find((tab) => tab.text() === label);
}

function buttonByText(wrapper: ReturnType<typeof mount>, label: string) {
  return wrapper.findAll("button").find((button) => button.text() === label);
}

describe("repository code browser", () => {
  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
    refs = refsFixture();
    otherRefs = otherRefsFixture();
    hub.respond = baseResponse;
  });

  it("resolves the default ref to its snapshot and lists the root tree", async () => {
    const { wrapper } = await mountCode("/projects/demo/code");
    try {
      expect(hub.calls("repos.refs.list").map((call) => call.params)).toEqual([{ repo: "demo" }]);
      // The ref row's own snapshot id feeds snapshots.get directly: a
      // commits walk is not how a ref becomes a tree.
      expect(hub.calls("snapshots.get").map((call) => call.params)).toEqual([{ id: "noa_main" }]);
      expect(hub.calls("tree.list").map((call) => call.params)).toEqual([{ hash: "tree-main" }]);
      expect(hub.calls("repos.commits")).toHaveLength(0);
      expect(wrapper.text()).toContain("README.md");
      expect(wrapper.text()).toContain("src");
      expect(wrapper.text()).toContain("Repository root");
      // The default branch wears the badge in the card head; the footer
      // switcher marks the selected ref and orders default-first.
      expect(wrapper.find(".noa-repo-code-head .hk-badge").text()).toBe("Default");
      const tabs = wrapper.findAll(".test-footer [role=tab]").map((tab) => tab.text());
      expect(tabs).toEqual(["main · Default", "dangling", "feature/x", "zeta", "alpha", "v1.0"]);
      expect(footerTab(wrapper, "main · Default")!.attributes("aria-selected")).toBe("true");
    } finally {
      wrapper.unmount();
    }
  });

  it("takes ?ref= with an encoded slash and ?path= as deep links", async () => {
    const first = await mountCode("/projects/demo/code?ref=feature%2Fx");
    try {
      expect(first.router.currentRoute.value.query["ref"]).toBe("feature/x");
      expect(hub.calls("snapshots.get").map((call) => call.params)).toEqual([{ id: "noa_feature" }]);
      expect(hub.calls("tree.list").map((call) => call.params)).toEqual([{ hash: "tree-feature" }]);
      expect(first.wrapper.text()).toContain("feature.txt");
      expect(first.wrapper.text()).not.toContain("README.md");
      expect(footerTab(first.wrapper, "feature/x")!.attributes("aria-selected")).toBe("true");
    } finally {
      first.wrapper.unmount();
    }

    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
    hub.respond = baseResponse;
    const second = await mountCode("/projects/demo/code?path=src");
    try {
      expect(hub.calls("tree.list").map((call) => call.params)).toEqual([
        { hash: "tree-main", path: "src" },
      ]);
      expect(second.wrapper.text()).toContain("main.ts");
      // The current directory is text; its ancestor is the jump back.
      expect(buttonByText(second.wrapper, "src")).toBeUndefined();
      expect(buttonByText(second.wrapper, "Repository root")).toBeTruthy();
    } finally {
      second.wrapper.unmount();
    }
  });

  it("clicking a directory sets ?path= and clicking a file opens the viewer with one blob read", async () => {
    const { wrapper, router } = await mountCode("/projects/demo/code");
    try {
      await buttonByText(wrapper, "src")!.trigger("click");
      await settle();
      expect(router.currentRoute.value.query["path"]).toBe("src");
      expect(hub.calls("tree.list").map((call) => call.params)).toEqual([
        { hash: "tree-main" },
        { hash: "tree-main", path: "src" },
      ]);
      expect(wrapper.text()).toContain("main.ts");
      expect(wrapper.text()).not.toContain("README.md");

      await buttonByText(wrapper, "main.ts")!.trigger("click");
      await settle();
      expect(hub.calls("blob.get").map((call) => call.params)).toEqual([{ hash: "blob-main" }]);
      expect(document.querySelector(".noa-file-view")?.textContent).toBe("const main = 1;\n");

      // The breadcrumb root jumps back and drops the directory from the URL.
      await buttonByText(wrapper, "Repository root")!.trigger("click");
      await settle();
      expect(router.currentRoute.value.query["path"]).toBeUndefined();
      expect(wrapper.text()).toContain("README.md");
      expect(wrapper.text()).not.toContain("main.ts");
      expect(hub.calls("blob.get")).toHaveLength(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("picking another ref updates ?ref=, drops ?path= and reloads the tree", async () => {
    const { wrapper, router } = await mountCode("/projects/demo/code?path=src");
    try {
      expect(wrapper.text()).toContain("main.ts");
      const tab = footerTab(wrapper, "feature/x")!;
      expect(tab).toBeTruthy();
      await tab.trigger("click");
      await settle();
      expect(router.currentRoute.value.query["ref"]).toBe("feature/x");
      expect(router.currentRoute.value.query["path"]).toBeUndefined();
      expect(hub.calls("snapshots.get").map((call) => call.params)).toEqual([
        { id: "noa_main" },
        { id: "noa_feature" },
      ]);
      expect(hub.calls("tree.list").map((call) => call.params)).toEqual([
        { hash: "tree-main", path: "src" },
        { hash: "tree-feature" },
      ]);
      expect(wrapper.text()).toContain("feature.txt");
      expect(wrapper.text()).not.toContain("main.ts");
      expect(footerTab(wrapper, "feature/x")!.attributes("aria-selected")).toBe("true");
      expect(wrapper.find(".noa-repo-code-head").text()).toContain("feature/x");
      expect(wrapper.find(".noa-repo-code-head .hk-badge").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("opens a tag-only repository at its tag's snapshot", async () => {
    refs = {
      repo: "demo",
      default_branch: "main",
      branches: [],
      tags: [{ name: "v1.0", snapshot: "noa_tag" }],
    };
    const { wrapper } = await mountCode("/projects/demo/code");
    try {
      expect(hub.calls("snapshots.get").map((call) => call.params)).toEqual([{ id: "noa_tag" }]);
      expect(hub.calls("tree.list").map((call) => call.params)).toEqual([{ hash: "tree-tag" }]);
      expect(wrapper.text()).toContain("tag.txt");
      expect(footerTab(wrapper, "v1.0")!.attributes("aria-selected")).toBe("true");
    } finally {
      wrapper.unmount();
    }
  });

  it("says the repository has no refs instead of loading or erroring", async () => {
    refs = { repo: "demo", default_branch: "main", branches: [], tags: [] };
    const { wrapper } = await mountCode("/projects/demo/code");
    try {
      expect(wrapper.text()).toContain("This repository has no branches or tags yet.");
      expect(wrapper.text()).not.toContain("Loading");
      expect(hub.calls("snapshots.get")).toHaveLength(0);
      expect(hub.calls("tree.list")).toHaveLength(0);
      expect(wrapper.findAll(".test-footer [role=tab]")).toHaveLength(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("shows the typed 404 for an unknown ?ref= and links back to the default", async () => {
    const { wrapper, router } = await mountCode("/projects/demo/code?ref=nope");
    try {
      expect(wrapper.text()).toContain("Not found");
      expect(wrapper.text()).toContain("ref 'nope' not found in repo 'demo'");
      expect(wrapper.text()).not.toContain("Loading");
      expect(hub.calls("snapshots.get")).toHaveLength(0);
      expect(hub.calls("tree.list")).toHaveLength(0);
      const back = wrapper.findAll("a.noa-link").find((link) => link.text() === "Browse the default branch")!;
      expect(back).toBeTruthy();
      expect(back.attributes("href")).toBe("/projects/demo/code");
      await back.trigger("click");
      await settle(3);
      expect(router.currentRoute.value.query["ref"]).toBeUndefined();
      expect(hub.calls("snapshots.get").map((call) => call.params)).toEqual([{ id: "noa_main" }]);
      expect(wrapper.text()).toContain("README.md");
    } finally {
      wrapper.unmount();
    }
  });

  it("shows an error for a dangling branch tip instead of an empty tree", async () => {
    const { wrapper } = await mountCode("/projects/demo/code?ref=dangling");
    try {
      expect(wrapper.text()).toContain("Not found");
      expect(wrapper.text()).toContain("snapshot 'noa_gone' not found");
      expect(wrapper.text()).not.toContain("This directory has no entries.");
      expect(wrapper.text()).not.toContain("This repository has no branches or tags yet.");
      expect(hub.calls("snapshots.get")).toHaveLength(0);
      expect(hub.calls("tree.list")).toHaveLength(0);
    } finally {
      wrapper.unmount();
    }
  });

  it("shows the error when the only branch is dangling, not the empty copy", async () => {
    refs = {
      repo: "demo",
      default_branch: "main",
      branches: [{ name: "main", snapshot: "noa_gone", head_commit: null }],
      tags: [],
    };
    const { wrapper } = await mountCode("/projects/demo/code");
    try {
      expect(wrapper.text()).toContain("snapshot 'noa_gone' not found");
      expect(wrapper.text()).not.toContain("This repository has no branches or tags yet.");
      expect(wrapper.text()).not.toContain("This directory has no entries.");
    } finally {
      wrapper.unmount();
    }
  });

  it("shows a tree_list 404 with retry and a back-to-root link", async () => {
    const { wrapper, router } = await mountCode("/projects/demo/code?path=gone");
    try {
      expect(wrapper.text()).toContain("Not found");
      expect(wrapper.text()).toContain("path 'gone' not found in tree 'tree-main'");
      const retry = buttonByText(wrapper, "Retry")!;
      expect(retry).toBeTruthy();
      const reads = hub.count("tree.list");
      await retry.trigger("click");
      await settle();
      expect(hub.count("tree.list")).toBe(reads + 1);
      const root = wrapper.findAll("a.noa-link").find((link) => link.text() === "Back to the repository root")!;
      expect(root).toBeTruthy();
      expect(root.attributes("href")).toBe("/projects/demo/code");
      await root.trigger("click");
      await settle(3);
      expect(router.currentRoute.value.query["path"]).toBeUndefined();
      expect(wrapper.text()).toContain("README.md");
    } finally {
      wrapper.unmount();
    }
  });

  it("drops the previous project's entries when the route switches projects", async () => {
    let releaseRefsB!: () => void;
    const heldRefsB = new Promise<void>((resolve) => {
      releaseRefsB = resolve;
    });
    hub.respond = async (call) => {
      if (call.method === "repos.refs.list" && (call.params as { repo: string }).repo === "other") {
        await heldRefsB;
      }
      return baseResponse(call);
    };
    const { wrapper, router } = await mountCode("/projects/demo/code");
    try {
      expect(wrapper.text()).toContain("README.md");
      await router.push("/projects/other/code");
      await settle();
      // B's refs are still in flight: the card must read loading, never A's
      // entries, and the footer switcher must not offer A's refs.
      expect(wrapper.text()).not.toContain("README.md");
      expect(wrapper.text()).toContain("Loading");
      expect(wrapper.findAll(".test-footer [role=tab]")).toHaveLength(0);
      releaseRefsB();
      await settle(3);
      expect(hub.calls("snapshots.get").map((call) => call.params)).toEqual([
        { id: "noa_main" },
        { id: "noa_b" },
      ]);
      expect(wrapper.text()).toContain("other.txt");
      expect(wrapper.text()).not.toContain("README.md");
      expect(footerTab(wrapper, "trunk · Default")!.attributes("aria-selected")).toBe("true");
    } finally {
      wrapper.unmount();
    }
  });

  it("links the overview Code card at the code route with the ref encoded", async () => {
    const { wrapper, router } = await mountOverview("/projects/demo");
    try {
      const headLink = wrapper.find(".noa-code-head a.noa-link");
      expect(headLink.exists()).toBe(true);
      expect(headLink.text()).toBe("Browse files");
      expect(headLink.attributes("href")).toBe("/projects/demo/code?ref=main");
      const hrefs = wrapper.findAll("a.noa-link").map((link) => link.attributes("href") ?? "");
      expect(hrefs).toContain("/projects/demo/code?ref=feature%2Fx");
      expect(hrefs).not.toContain("/projects/demo/code?ref=feature/x");

      // The branch name button still swaps the inline commit list; the
      // card-head browse link follows the selected ref.
      const feature = wrapper
        .findAll("button.noa-code-branch-button")
        .find((button) => button.text() === "feature/x")!;
      await feature.trigger("click");
      await settle();
      expect(router.currentRoute.value.query["ref"]).toBe("feature/x");
      expect(wrapper.find(".noa-code-head a.noa-link").attributes("href")).toBe(
        "/projects/demo/code?ref=feature%2Fx",
      );
    } finally {
      wrapper.unmount();
    }
  });
  it("walks a nested path with its ancestor crumbs", async () => {
    const { wrapper, router } = await mountCode("/projects/demo/code?ref=main&path=src/lib");
    try {
      expect(wrapper.text()).toContain("mod.ts");
      const crumb = wrapper
        .findAll(".noa-tree-crumbs button")
        .find((node) => node.text() === "src");
      expect(crumb, "an ancestor crumb for src").toBeTruthy();
      await crumb!.trigger("click");
      await settle();
      expect(router.currentRoute.value.query["path"]).toBe("src");
      const reads = hub.calls("tree.list").map((call) => (call.params as { path?: string }).path ?? "");
      expect(reads).toContain("src");
      expect(wrapper.text()).toContain("main.ts");
    } finally {
      wrapper.unmount();
    }
  });

  it("opens a symlink row in the viewer and labels a gitlink as a submodule", async () => {
    const { wrapper } = await mountCode("/projects/demo/code?ref=main");
    try {
      const link = wrapper.findAll("button").find((node) => node.text() === "link.ts");
      expect(link, "a symlink row opens the viewer").toBeTruthy();
      await link!.trigger("click");
      await settle();
      expect(document.querySelector(".noa-file-view")?.textContent).toBe("target.ts\n");
      // The gitlink entry is a commit id: no door to a blob that cannot exist.
      expect(wrapper.findAll("button").find((node) => node.text() === "sub")).toBeUndefined();
      expect(wrapper.text()).toContain("submodule");
      expect(wrapper.text()).not.toContain("gitlink");
    } finally {
      wrapper.unmount();
    }
  });

  it("opens a tag when every branch is dangling instead of a 404 branch", async () => {
    refs = {
      repo: "demo",
      default_branch: "main",
      branches: [{ name: "dangling", snapshot: "noa_gone", head_commit: null }],
      tags: [{ name: "v1.0", snapshot: "noa_tag" }],
    };
    const { wrapper, router } = await mountCode("/projects/demo/code");
    try {
      expect(router.currentRoute.value.query["ref"]).toBeUndefined();
      expect(wrapper.text()).toContain("tag.txt");
      expect(wrapper.text()).not.toContain("not found");
    } finally {
      wrapper.unmount();
    }
  });

  it("closes the file viewer and drops the old entries when the project switches", async () => {
    const { wrapper, router } = await mountCode("/projects/demo/code?ref=main");
    try {
      const readme = wrapper.findAll("button").find((node) => node.text() === "README.md");
      await readme!.trigger("click");
      await settle();
      expect(document.querySelector(".noa-file-view")?.textContent).toBe("# hello\n");
      await router.push("/projects/other/code");
      await settle();
      expect(document.querySelector(".noa-file-view")).toBeNull();
      expect(wrapper.text()).toContain("other.txt");
      expect(wrapper.text()).not.toContain("README.md");
    } finally {
      wrapper.unmount();
    }
  });

});
