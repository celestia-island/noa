// The console's tree-browser model, pure and shared by both surfaces that
// browse a snapshot tree: the snapshot detail page and the repository code
// page. One listing is ONE directory level from a tree hash (`tree.list`),
// so the path a reader walked is the breadcrumb above the rows and a row
// either descends (a directory) or opens the shared file viewer (a file).
//
// Nothing here touches the gateway or Vue: these are the mappings both
// views would otherwise spell twice.

import type { TreeEntryWire } from "@/bindings";

export interface TreeRow {
  name: string;
  kind: string;
  id: string;
  path: string;
  /** A directory: the row descends. */
  dir: boolean;
  /** A file-like entry: the row opens the viewer. */
  file: boolean;
  /** The i18n key naming this entry's kind, or null for a wire kind the
   *  table prints verbatim. Mapped here so both tree browsers label alike. */
  kindKey: string | null;
}

export interface TreeCrumb {
  label: string;
  /** The directory path this crumb jumps to; "" is the tree root. */
  path: string;
  current: boolean;
}

/** Path segments with empty segments dropped: `/src/` and `src//` name the
 *  same directory as `src` (the server's `tree.list` walker is that lenient). */
export function splitPath(path: string): string[] {
  return path.split("/").filter((segment) => segment.length > 0);
}

/** One entry wire → the row shape a tree browser renders. */
export function treeRowOf(entry: TreeEntryWire): TreeRow {
  return {
    name: entry.name,
    kind: entry.kind,
    id: entry.id,
    path: entry.path,
    dir: entry.kind === "tree",
    // A symlink's entry id is a blob whose bytes are the link target, so the
    // viewer can show it like any file; a gitlink's id is a commit oid, which
    // `blob.get` can only 404 on -- it stays non-fetchable.
    file: entry.kind === "blob" || entry.kind === "executable" || entry.kind === "symlink",
    kindKey:
      entry.kind === "tree"
        ? "snapshots.kind.dir"
        : entry.kind === "gitlink"
          ? "snapshots.kind.gitlink"
          : entry.kind === "blob" || entry.kind === "executable" || entry.kind === "symlink"
            ? "snapshots.kind.file"
            : null,
  };
}

export function treeRows(entries: readonly TreeEntryWire[]): TreeRow[] {
  return entries.map(treeRowOf);
}

/** The breadcrumb of a directory path: the root crumb plus one crumb per
 *  segment; every ancestor is a jump and the tail is the current directory. */
export function treeCrumbs(path: string, rootLabel: string): TreeCrumb[] {
  const segments = splitPath(path);
  const items: TreeCrumb[] = [
    { label: rootLabel, path: "", current: segments.length === 0 },
  ];
  segments.forEach((segment, index) => {
    items.push({
      label: segment,
      path: segments.slice(0, index + 1).join("/"),
      current: index === segments.length - 1,
    });
  });
  return items;
}
