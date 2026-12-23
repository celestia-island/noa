import { describe, expect, it, vi } from "vitest";
import { createMemoryHistory, createRouter } from "vue-router";

import { provideHyperlinkCoordinator, openHyperlink } from "@celestia-island/hikari";

import { consoleRouteFor, installHyperlinkCoordinator } from "./hyperlinks";

// The console's hyperlink coordinator (slice 7h): hikari's `openHyperlink`
// is the one entry every rendered link drives, and the host's `resolve`
// half decides where an href goes. A link INSIDE the console is handed to
// vue-router and the activation is swallowed: no new tab, no page reload.
// Three spellings name a route -- `/issues/7`, `#/issues/7` and the
// address-bar `/#/issues/7`. An empty href and a bare anchor are swallowed
// (the default opener would open a new tab of this origin that 404s). An
// external link is left to the environment-aware default.

const ROUTES = [
  { path: "/", name: "dashboard", component: {} },
  { path: "/issues/:number", name: "issue", component: {} },
  { path: "/:pathMatch(.*)*", name: "notFound", component: {} },
];

function realRouter() {
  return createRouter({ history: createMemoryHistory(), routes: ROUTES });
}

describe("the console's hyperlink coordinator", () => {
  it("maps every in-console spelling to a route and leaves the rest alone", () => {
    expect(consoleRouteFor("/issues/7")).toBe("/issues/7");
    expect(consoleRouteFor("  /issues/7  ")).toBe("/issues/7");
    expect(consoleRouteFor("#/issues/7")).toBe("/issues/7");
    // The address-bar form a reader copies from the bar.
    expect(consoleRouteFor("/#/issues/7")).toBe("/issues/7");
    expect(consoleRouteFor("#/")).toBe("/");
    expect(consoleRouteFor("/#/")).toBe("/");
    // Empty and bare anchors name no route.
    expect(consoleRouteFor("")).toBeNull();
    expect(consoleRouteFor("   ")).toBeNull();
    expect(consoleRouteFor("#section")).toBeNull();
    // External and other schemes are not the router's.
    expect(consoleRouteFor("https://docs.example.com/x")).toBeNull();
    expect(consoleRouteFor("https://host.example/#/issues/7")).toBeNull();
    expect(consoleRouteFor("mailto:ada@example.com")).toBeNull();
    expect(consoleRouteFor("javascript:alert(1)")).toBeNull();
    // A protocol-relative href has no scheme, so it lands here as a path:
    // collapsed to one leading slash, never a doubled one.
    expect(consoleRouteFor("//evil.example/x")).toBe("/evil.example/x");
  });

  it("routes an internal link through the router and swallows the activation", async () => {
    const push = vi.fn();
    installHyperlinkCoordinator({ push });
    const open = vi.spyOn(window, "open").mockReturnValue(null);
    try {
      for (const [href, target] of [
        ["/issues/7", "/issues/7"],
        ["#/merge-requests/3", "/merge-requests/3"],
        ["/#/merge-requests/3", "/merge-requests/3"],
      ] as const) {
        const opened = await openHyperlink(href, { source: "markdown" });
        // null = swallowed: the coordinator took it, nothing was opened.
        expect(opened).toBeNull();
        expect(push).toHaveBeenLastCalledWith(target);
      }
      expect(push).toHaveBeenCalledTimes(3);
      expect(open).not.toHaveBeenCalled();
    } finally {
      open.mockRestore();
      provideHyperlinkCoordinator(null);
    }
  });

  it("lands the address-bar form on the right page through a REAL router", async () => {
    // A fake push hides a parse error: the address-bar form used to be
    // handed to vue-router verbatim, which read it as the dashboard.
    const router = realRouter();
    await router.push("/");
    installHyperlinkCoordinator(router);
    const open = vi.spyOn(window, "open").mockReturnValue(null);
    try {
      expect((await openHyperlink("/#/issues/7", { source: "markdown" }))).toBeNull();
      // The coordinator fires the push without awaiting it; let the
      // navigation settle before reading where it landed.
      await new Promise((resolve) => setTimeout(resolve, 0));
      await router.isReady();
      expect(router.currentRoute.value.name).toBe("issue");
      expect(router.currentRoute.value.params["number"]).toBe("7");
      expect(open).not.toHaveBeenCalled();
    } finally {
      open.mockRestore();
      provideHyperlinkCoordinator(null);
    }
  });

  it("swallows an empty href and a bare anchor instead of opening this origin", async () => {
    const push = vi.fn();
    installHyperlinkCoordinator({ push });
    const open = vi.spyOn(window, "open").mockReturnValue(null);
    try {
      // `[x]()` survives sanitising as <a href="">; the default opener would
      // turn it into a new tab of the console (which under hash routing is
      // a 404), and a bare anchor likewise. Neither may reach the router
      // either: an empty path pushed would navigate to the current route.
      expect(await openHyperlink("", { source: "markdown" })).toBeNull();
      expect(await openHyperlink("#section", { source: "markdown" })).toBeNull();
      expect(push).not.toHaveBeenCalled();
      expect(open).not.toHaveBeenCalled();
    } finally {
      open.mockRestore();
      provideHyperlinkCoordinator(null);
    }
  });

  it("leaves an external link to the default opener", async () => {
    installHyperlinkCoordinator({ push: vi.fn() });
    const open = vi.spyOn(window, "open").mockReturnValue({} as Window);
    try {
      const opened = await openHyperlink("https://docs.example.com/x", { source: "markdown" });
      expect(opened).toBe("https://docs.example.com/x");
      expect(open).toHaveBeenCalledTimes(1);
      expect(open.mock.calls[0]![1]).toBe("_blank");
    } finally {
      open.mockRestore();
      provideHyperlinkCoordinator(null);
    }
  });
});
