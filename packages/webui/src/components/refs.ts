// Cross-references inside a rendered body (slice 7i): `#7`, `!7` and
// `@name` in a description or a comment become links AFTER the server
// resolved them.
//
// A merge request and an issue are numbered independently (two stores, two
// counters), so a bare `#7` is ambiguous -- an issue, a merge request, both
// or neither -- and the console never guesses which one the author meant.
// The server resolves (`refs.resolve`), the console links exactly what
// resolved, and a reference that resolved to nothing stays the plain text
// the author wrote.
//
// The pass is modelled on hikari's own `applyInlineChipsToBody` (the
// read-only chip pass of HkMarkdownRenderer): pure DOM surgery over
// already-sanitised markup. The only nodes it creates are anchors, one span
// kind and text, built with createElement / createTextNode / textContent --
// never an HTML string -- so it cannot introduce markup the markdown island
// did not sanitise (contracts.test.ts refuses every parser sink by name).
// It is idempotent: `a` and `.noa-ref` subtrees are skipped, so a second
// pass over an already-linked body changes nothing.
//
// What renders for what:
//
//   * `#N` -> the issue under N, when one is stored; when a merge request
//     is stored under the SAME number too, a SECOND anchor `!N` follows it
//     (the honest disambiguation: both exist, each with its own title);
//     when only a merge request is stored, `#N` links to that;
//   * `!N` -> the merge request under N only (an issue is never `!N`);
//   * `@name` -> a KNOWN identity renders as a span with no href: the
//     console has no user page to link to, and a 404 would be a lie;
//   * a reference the server answered `null` for stays text.
//
// The anchors are real `<a href>` elements inside the renderer's body, so
// the hyperlink coordinator (app/hyperlinks.ts) routes them like any link
// an author wrote: an in-console href reaches vue-router, no new tab.
//
// Titles ride as the `title` attribute, built from text -- never markup.

import type { RefInput, RefKind, RefNumberTarget, RefResolution } from "@/bindings";

/** `#N` / `!N`: not inside a longer alphanumeric run (a word character
 *  before the sigil or after the digits ends the run), not the tail of an
 *  entity spelling (`&` before the sigil), 1..9 digits. */
const NUMBER_REF = /(?<![A-Za-z0-9_&#])[#!]([1-9][0-9]{0,8})(?![A-Za-z0-9_])/g;

/** `@name`: the registry spelling, case-sensitive; the `@` is not preceded
 *  by a word character or another `@` (an email stays text), and the name
 *  ends at a word boundary, so `@ada-Lovelace` is not read as a truncated
 *  mention of `ada-`. */
const USER_REF = /(?<![A-Za-z0-9_@])@([a-z0-9][a-z0-9-]{0,63})(?![A-Za-z0-9_-])/g;

/** Subtrees the pass must never enter: literal code (a reference is
 *  documentation there, not a live form), links (the text may be a URL or
 *  handle path an anchor already contextualizes -- and skipping them keeps
 *  the pass idempotent), and the references the pass itself rendered. */
const REF_SKIP = "code, pre, a, script, style, textarea, .noa-ref";

/** One reference as a body spells it. */
export interface RefMatch {
  /** The kind the server is asked about. */
  kind: RefKind;
  /** The digits, or the name without its `@`. */
  value: string;
  /** The exact text the body spells (`#7`, `!7`, `@ada`). */
  text: string;
  /** Where the spelling starts in the text node. */
  index: number;
}

/** The tooltip text of a rendered reference, in the reader's language. */
export interface RefLabels {
  /** An issue anchor: the kind, the number and the issue's title. */
  issue(number: number, title: string): string;
  /** A merge-request anchor: the kind, the number and the request's title. */
  mergeRequest(number: number, title: string): string;
  /** A known user's span: the identity. */
  user(name: string): string;
}

/** The cache key of a reference: its kind and value, so `7` the number and
 *  `7` a user name never collide. */
export function refKey(kind: RefKind, value: string): string {
  return `${kind}:${value}`;
}

/** Whether the match at `index` sits inside a bare URL: an `@` or a `#`
 *  in `https://host/@ada` is part of the URL. marked autolinks most of
 *  these (and `a` is a skip surface), but the rule must not depend on the
 *  engine's autolink heuristic -- the same guard hikari's chip pass keeps. */
function insideUrl(text: string, index: number): boolean {
  let start = index;
  while (start > 0 && !/\s/.test(text[start - 1] ?? "")) start -= 1;
  return text.slice(start, index).includes("://");
}

/** Every reference a text spells, in document order. */
export function matchReferences(text: string): RefMatch[] {
  const found: RefMatch[] = [];
  const grammars: [RegExp, RefKind][] = [
    [NUMBER_REF, "number"],
    [USER_REF, "user"],
  ];
  for (const [grammar, kind] of grammars) {
    for (const match of text.matchAll(grammar)) {
      const index = match.index ?? 0;
      if (insideUrl(text, index)) continue;
      found.push({ kind, value: match[1] ?? "", text: match[0], index });
    }
  }
  return found.sort((left, right) => left.index - right.index);
}

/** The distinct references a text carries, in first-seen order -- the batch
 *  one body asks the server about. */
export function scanReferences(text: string): RefInput[] {
  const seen = new Set<string>();
  const refs: RefInput[] = [];
  for (const match of matchReferences(text)) {
    const key = refKey(match.kind, match.value);
    if (seen.has(key)) continue;
    seen.add(key);
    refs.push({ kind: match.kind, value: match.value });
  }
  return refs;
}

/** The text nodes under `root` the pass may rewrite. */
function* refTextNodes(root: HTMLElement): Generator<Text> {
  const walker = document.createTreeWalker(root, 4 /* NodeFilter.SHOW_TEXT */);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const value = node.nodeValue ?? "";
    // Cheap prefilter: a reference only ever introduces `#`, `!` or `@`.
    if (!/[#!@]/.test(value)) continue;
    if (node.parentElement?.closest(REF_SKIP)) continue;
    yield node as Text;
  }
}

/** The distinct references a rendered body carries, in document order --
 *  the ONE batch its ProseBody asks the server about. */
export function bodyReferences(body: HTMLElement): RefInput[] {
  const seen = new Set<string>();
  const refs: RefInput[] = [];
  for (const node of refTextNodes(body)) {
    for (const ref of scanReferences(node.nodeValue ?? "")) {
      const key = refKey(ref.kind, ref.value);
      if (seen.has(key)) continue;
      seen.add(key);
      refs.push(ref);
    }
  }
  return refs;
}

/** Index a `refs.resolve` answer (its `refs` array) by ref key; a missing
 *  or malformed answer indexes to nothing (every reference then stays text). */
export function indexResolutions(refs: RefResolution[] | null | undefined): Map<string, RefResolution> {
  return new Map((refs ?? []).map((entry) => [refKey(entry.kind, entry.value), entry]));
}

/** The console route of a number target. */
function hrefFor(target: "issue" | "merge_request", number: number): string {
  return target === "issue" ? `/issues/${number}` : `/merge-requests/${number}`;
}

function titleFor(target: "issue" | "merge_request", found: RefNumberTarget, labels: RefLabels): string {
  return target === "issue"
    ? labels.issue(found.number, found.title)
    : labels.mergeRequest(found.number, found.title);
}

function anchorFor(target: "issue" | "merge_request", match: RefMatch, found: RefNumberTarget, text: string, labels: RefLabels): HTMLAnchorElement {
  const anchor = document.createElement("a");
  anchor.className = `noa-ref noa-ref-${target === "issue" ? "issue" : "request"}`;
  anchor.setAttribute("href", hrefFor(target, found.number));
  anchor.setAttribute("data-noa-ref", refKey(match.kind, match.value));
  anchor.setAttribute("data-noa-target", target);
  anchor.title = titleFor(target, found, labels);
  anchor.textContent = text;
  return anchor;
}

/** The nodes a resolved reference renders as: nothing when the server
 *  answered `null` or was never asked. */
function renderMatch(match: RefMatch, resolution: RefResolution | undefined, labels: RefLabels): HTMLElement[] {
  if (match.kind === "user") {
    if (!resolution?.user) return [];
    const span = document.createElement("span");
    span.className = "noa-ref noa-ref-user";
    span.setAttribute("data-noa-ref", refKey(match.kind, match.value));
    span.title = labels.user(resolution.user.name);
    span.textContent = match.text;
    return [span];
  }
  const issue = match.text.startsWith("#") ? resolution?.issue : undefined;
  const request = resolution?.merge_request;
  if (!issue && !request) return [];
  const nodes: HTMLElement[] = [];
  if (issue) nodes.push(anchorFor("issue", match, issue, match.text, labels));
  if (request) {
    // When both exist the request's anchor wears its OWN sigil, so the two
    // side by side read as what they are: `#7` the issue, `!7` the request.
    const spelled = issue ? `!${match.value}` : match.text;
    nodes.push(anchorFor("merge_request", match, request, spelled, labels));
  }
  return nodes;
}

// A second pass over an already-linked body must not re-link or double:
// the skip selector leaves `a` and `.noa-ref` subtrees alone, so the text it
// rewrites is only what an earlier pass left as text (nothing resolved).

/** Walk `body`'s text nodes and wrap every RESOLVED reference in a real
 *  anchor (an issue, a merge request) or a user span. Pure DOM surgery on
 *  already-sanitised markup: the only nodes created are elements and text.
 *  Returns how many reference nodes it rendered (anchors and user spans). */
export function linkReferences(body: HTMLElement, resolved: Map<string, RefResolution>, labels: RefLabels): number {
  let rendered = 0;
  // The targets are collected BEFORE the first rewrite: the walker is live,
  // and replacing the node it stands on would end its traversal early.
  for (const node of [...refTextNodes(body)]) {
    const value = node.nodeValue ?? "";
    const links: [RefMatch, HTMLElement[]][] = [];
    for (const match of matchReferences(value)) {
      const nodes = renderMatch(match, resolved.get(refKey(match.kind, match.value)), labels);
      if (nodes.length > 0) links.push([match, nodes]);
    }
    if (links.length === 0) continue;
    const fragment = document.createDocumentFragment();
    let cursor = 0;
    for (const [match, nodes] of links) {
      if (match.index > cursor) fragment.append(document.createTextNode(value.slice(cursor, match.index)));
      for (const element of nodes) {
        fragment.append(element);
        rendered += 1;
      }
      cursor = match.index + match.text.length;
    }
    if (cursor < value.length) fragment.append(document.createTextNode(value.slice(cursor)));
    node.replaceWith(fragment);
  }
  return rendered;
}

/** Re-translate the titles of the references already rendered under
 *  `body` (a locale switch repaints the page through Vue, but the pass runs
 *  outside the render effect). Only attributes change; no node moves. */
export function retitleReferences(body: HTMLElement, resolved: Map<string, RefResolution>, labels: RefLabels): void {
  for (const element of body.querySelectorAll<HTMLElement>(".noa-ref[data-noa-ref]")) {
    const resolution = resolved.get(element.dataset.noaRef ?? "");
    if (!resolution) continue;
    const target = element.dataset.noaTarget;
    if (target === "issue" && resolution.issue) {
      element.title = titleFor("issue", resolution.issue, labels);
    } else if (target === "merge_request" && resolution.merge_request) {
      element.title = titleFor("merge_request", resolution.merge_request, labels);
    } else if (resolution.user) {
      element.title = labels.user(resolution.user.name);
    }
  }
}
