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
//   * an IN-CONSOLE href is handed to vue-router and the activation is
//     swallowed (null): the page stays, the route changes, no new tab, no
//     reload. Three spellings name a route: the path form `/issues/7`, the
//     hash form `#/issues/7`, and the address-bar form `/#/issues/7` (what
//     a reader copies from the bar and what the earlier residual told
//     authors to write);
//   * an EMPTY href (`[x]()`) or a bare anchor (`#section`) is swallowed
//     and nothing happens: the default opener would turn it into a new
//     tab of the console's own origin, which under hash routing is a 404;
//   * everything else (http(s), mailto, a custom scheme) is left to the
//     environment-aware default opener -- a hardened new tab for the web.
//
// The coordinator is a module-level singleton installed once at bootstrap,
// after the router exists and before the app mounts. PS-18 stays in force:
// `openHyperlink` still refuses a dangerous URL at that one entry, and a
// scheme-bearing href is never the router's here anyway (it classifies
// external / mailto / tel / other, never internal).

import {
  classifyHyperlink,
  provideHyperlinkCoordinator,
  type HyperlinkInfo,
} from "@celestia-island/hikari";

/** The console route an in-console href names, or null when the href is not
 *  the router's (an external or other-scheme link) or names nothing (an
 *  empty href, a bare anchor). */
export function consoleRouteFor(href: string): string | null {
  const trimmed = href.trim();
  // Empty (`[x]()`) and bare anchors (`#section`) name no route. The
  // default opener would open a new tab of this origin for them.
  if (trimmed === "" || (trimmed.startsWith("#") && !trimmed.startsWith("#/"))) {
    return null;
  }
  if (classifyHyperlink(trimmed) !== "internal") return null;
  // The hash forms: `#/issues/7` and the address-bar `/#/issues/7` both
  // name `/issues/7`; `#/` and `/#/` alone name the dashboard.
  const hashed = trimmed.startsWith("#/") ? trimmed : trimmed.startsWith("/#/") ? trimmed.slice(1) : null;
  if (hashed !== null) {
    const rest = hashed.slice(2);
    return rest === "" ? "/" : "/" + rest;
  }
  // A route path begins with exactly ONE slash. A protocol-relative href
  // (`//evil.example/x`) has no scheme, so the classifier calls it internal
  // -- and under hash history it would only ever reach the not-found page --
  // but it is not a console route, and a doubled leading slash is never
  // what a body author meant. Collapse it.
  return trimmed.replace(/^\/{2,}/, "/");
}

export function installHyperlinkCoordinator(router: { push(target: string): unknown }): void {
  provideHyperlinkCoordinator({
    resolve(info: HyperlinkInfo): string | null {
      const target = consoleRouteFor(info.href);
      if (target !== null) {
        void router.push(target);
        return null;
      }
      // Not the router's: an external link keeps its href and the default
      // opener; an empty href or a bare anchor is swallowed (null).
      const kind = classifyHyperlink(info.href);
      return kind === "internal" || info.href.trim() === "" ? null : info.href;
    },
  });
}
