import { describe, expect, it, vi } from "vitest";

import { provideHyperlinkCoordinator, openHyperlink } from "@celestia-island/hikari";

import { consoleRouteFor, installHyperlinkCoordinator } from "./hyperlinks";

// The console's hyperlink coordinator (slice 7h): hikari's `openHyperlink`
// is the one entry every rendered link drives, and the host's `resolve`
// half decides where an href goes. A link INSIDE the console -- `/issues/7`
// as a body author writes it, or the hash form that the static bundle's
// hash routing needs -- is handed to vue-router and the activation is
// swallowed: no new tab, no page reload. An external link is left to the
// environment-aware default (a hardened new tab on the web).

describe("the console's hyperlink coordinator", () => {
  it("maps an in-console href to a route and leaves everything else alone", () => {
    expect(consoleRouteFor("/issues/7")).toBe("/issues/7");
    expect(consoleRouteFor("#/merge-requests/3")).toBe("/merge-requests/3");
    expect(consoleRouteFor("#/")).toBe("/");
    // A bare anchor stays with the page (it scrolls, it does not route).
    expect(consoleRouteFor("#section")).toBeNull();
    // External and other schemes are not the router's.
    expect(consoleRouteFor("https://docs.example.com/x")).toBeNull();
    expect(consoleRouteFor("mailto:ada@example.com")).toBeNull();
  });

  it("routes an internal link through the router and swallows the activation", async () => {
    const push = vi.fn();
    installHyperlinkCoordinator({ push });
    const open = vi.spyOn(window, "open").mockReturnValue(null);
    try {
      for (const [href, target] of [
        ["/issues/7", "/issues/7"],
        ["#/merge-requests/3", "/merge-requests/3"],
      ] as const) {
        const opened = await openHyperlink(href, { source: "markdown" });
        // null = swallowed: the coordinator took it, nothing was opened.
        expect(opened).toBeNull();
        expect(push).toHaveBeenLastCalledWith(target);
      }
      expect(push).toHaveBeenCalledTimes(2);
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