// The console's hyperlink coordinator: where a link inside rendered prose
// goes when a reader activates it.
//
// hikari's `openHyperlink` is the ONE entry every component drives, and a
// host may register the two replaceable halves: `resolve` maps an href to
// the URL that should open, `open` delivers it. Without a coordinator the
// web face opens EVERY link -- a relative one included -- in a new tab with
// a full page load, and this console is hash-routed, so `/issues/7` written
// in a body would not even reach it. With this coordinator:
//
//   * an INTERNAL href (no scheme: `/issues/7`, `#/merge-requests/3`, a bare
//     path) is handed to vue-router and the activation is swallowed (null):
//     the page stays, the route changes, no new tab, no reload;
//   * everything else (http(s), mailto, a custom scheme) is left to the
//     environment-aware default opener -- a hardened new tab for the web.
//
// The coordinator is a module-level singleton installed once at bootstrap,
// after the router exists and before the app mounts. PS-18 stays in force:
// `openHyperlink` still refuses a dangerous URL the resolver might return.

import { provideHyperlinkCoordinator, classifyHyperlink, type HyperlinkInfo } from "@celestia-island/hikari";

/** The hash form of an in-console path: `/#/issues/7` is how a body author
 *  writes a link that survives the static bundle's hash routing; the bare
 *  `/issues/7` is accepted too and normalised here. */
export function consoleRouteFor(href: string): string | null {
  const kind = classifyHyperlink(href);
  if (kind !== "internal") return null;
  // `#/issues/7` is the hash-routing form of an in-console path; `#/` alone
  // is the dashboard. A bare anchor (`#section`) is NOT a route: it stays
  // with the page and scrolls.
  if (href.startsWith("#/")) {
    const rest = href.slice(2);
    return rest === "" ? "/" : "/" + rest;
  }
  if (href.startsWith("#")) return null;
  return href;
}

export function installHyperlinkCoordinator(router: { push(target: string): unknown }): void {
  provideHyperlinkCoordinator({
    resolve(info: HyperlinkInfo): string | null {
      const target = consoleRouteFor(info.href);
      if (target === null) return info.href;
      void router.push(target);
      return null;
    },
  });
}