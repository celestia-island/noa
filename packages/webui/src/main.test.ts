import { describe, expect, it, vi } from "vitest";
import { createMemoryHistory, createRouter } from "vue-router";

import { openHyperlink, provideHyperlinkCoordinator } from "@celestia-island/hikari";

// The bootstrap install (slice 7h): the coordinator lives in `main.ts`,
// which no suite imports -- so a dropped or mis-ordered install would ship
// the very regression the coordinator fixes, on a green suite. This pins
// the wiring: importing the bootstrap module installs the coordinator, and
// an in-console link is routed rather than opened in a new tab.

describe("the bootstrap installs the hyperlink coordinator", () => {
  it("routes an in-console link once main.ts has run", async () => {
    const host = document.createElement("div");
    host.id = "app";
    document.body.appendChild(host);
    const open = vi.spyOn(window, "open").mockReturnValue(null);
    try {
      await import("./main");
      expect(await openHyperlink("/issues/7", { source: "markdown" })).toBeNull();
      expect(open).not.toHaveBeenCalled();
      // And the external default still stands.
      open.mockReturnValue({} as Window);
      expect(await openHyperlink("https://docs.example.com/", { source: "markdown" })).toBe(
        "https://docs.example.com/",
      );
    } finally {
      open.mockRestore();
      provideHyperlinkCoordinator(null);
      host.remove();
    }
  });
});
