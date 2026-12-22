// The repository refs model two project pages share: the overview's Code
// block and the code browser. One host answer (`repos.refs.list`) narrows
// to one shape here; both surfaces sort branches the same way and share the
// branch fallback (default when listed, else the first branch with a head
// commit). Only the code browser falls back to a tag: the overview's inline
// commit list has no tag rendering, so it keeps its branch-only fallback.
//
// Default-ref fallback exists because a mirror job auto-registers as
// `master` while tracking `main` (or the repo only has tags): the page
// opens on a ref the repository actually has -- default branch when it is
// listed, else the alphabetically first branch with a head commit, else
// the first branch (a dangling-only repo opens on its one branch so the
// error is shown, not an empty verdict), else the alphabetically first
// tag (a tag-only repo opens its tag's snapshot).

import type { RepoBranchView, RepoRefsResult, RepoTagView } from "@/bindings";

/** A refs read narrowed to the shape the pages render: a malformed answer
 *  (an empty list from a generic fallback, or a half-built object) reads as
 *  "no refs data" instead of crashing the page on a property read. */
export function refsResultOf(data: RepoRefsResult | null | undefined): RepoRefsResult | null {
  if (!data || Array.isArray(data) || typeof data.repo !== "string") return null;
  if (!Array.isArray(data.branches) || !Array.isArray(data.tags)) return null;
  return data;
}

function byName(a: { name: string }, b: { name: string }): number {
  return a.name < b.name ? -1 : a.name > b.name ? 1 : 0;
}

/** Branches default-first then alphabetical, deterministically (the
 *  server sorts that way, but a view must not trust arrival order). */
export function sortedBranches(data: RepoRefsResult | null | undefined): RepoBranchView[] {
  const branches = [...(data?.branches ?? [])];
  const defaultBranch = data?.default_branch ?? "";
  return branches.sort((a, b) => {
    const aDefault = a.name === defaultBranch;
    const bDefault = b.name === defaultBranch;
    if (aDefault !== bDefault) return aDefault ? -1 : 1;
    return byName(a, b);
  });
}

/** Tags alphabetical. */
export function sortedTags(data: RepoRefsResult | null | undefined): RepoTagView[] {
  return [...(data?.tags ?? [])].sort(byName);
}

/** The branch a repo opens on when its registered default is not among its
 *  branches: the alphabetically first branch that has a head commit, so a
 *  dangling-only repo still opens on its one branch and nothing opens on a
 *  ref that is not there. */
export function fallbackBranch(data: RepoRefsResult | null | undefined): string {
  const ordered = [...(data?.branches ?? [])].sort(byName);
  return (ordered.find((branch) => branch.head_commit) ?? ordered[0])?.name ?? "";
}

/** The ref the code browser opens on: the default branch when listed, else
 *  a branch that has a head commit, else a tag (a tag-only repo opens its
 *  tag's snapshot), else the alphabetically first branch -- a repo whose only
 *  branches are dangling opens on one of them so the error is shown instead
 *  of an empty verdict. */
export function defaultRef(data: RepoRefsResult | null | undefined): string {
  if (!data) return "";
  if (data.branches.some((branch) => branch.name === data.default_branch)) {
    return data.default_branch;
  }
  const live = [...data.branches].sort(byName).find((branch) => branch.head_commit);
  if (live) return live.name;
  const tag = sortedTags(data)[0];
  if (tag) return tag.name;
  return fallbackBranch(data);
}

/** One ref named by its bare name, resolved the way the server resolves
 *  `repos.commits`: a branch first, then a tag. */
export interface RepoRefTarget {
  name: string;
  /** The snapshot id the ref row points at (read directly, never walked). */
  snapshot: string;
  /** A branch whose tip snapshot record is missing (`head_commit: null`). */
  dangling: boolean;
}

export function refTargetOf(
  data: RepoRefsResult | null | undefined,
  name: string,
): RepoRefTarget | null {
  if (!data || !name) return null;
  const branch = data.branches.find((candidate) => candidate.name === name);
  if (branch) {
    return {
      name: branch.name,
      snapshot: branch.snapshot,
      dangling: branch.head_commit === null,
    };
  }
  const tag = data.tags.find((candidate) => candidate.name === name);
  if (tag) return { name: tag.name, snapshot: tag.snapshot, dangling: false };
  return null;
}
