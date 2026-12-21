import { describe, expect, it } from "vitest";

// Structural contracts for the console's chrome. Cheap source pins for rules
// a rendering test cannot observe:
//
//   * no `.vue` file may exist in the package (the family builds TSX only,
//     so an eventual tairitsu port does not have to re-author a template
//     dialect),
//   * no view may put a refresh affordance back (the family retired refresh
//     buttons — polling + the footer's freshness light replaced them),
//   * the shell is built on hikari's `HkAdminShell`, not a hand-rolled
//     header/nav/main skeleton,
//   * no view ships an inline `<style>` block (styling lives in the sheet so
//     themes can restyle it),
//   * every sidebar route exists in the router table.
//
// Source text comes through Vite's glob (the same mechanism the family's
// other source-contract tests use), so the file needs no Node typings.

const RAW = import.meta.glob(["./**/*.ts", "./**/*.tsx", "./**/*.vue", "./**/*.scss"], {
  query: "?raw",
  import: "default",
  eager: true,
}) as Record<string, string>;

const ENTRIES = Object.entries(RAW);
const VIEW_ENTRIES = ENTRIES.filter(([path]) => path.startsWith("./views/"));

describe("console chrome contracts", () => {
  it("contains no .vue files", () => {
    const vue = ENTRIES.filter(([path]) => path.endsWith(".vue"));
    expect(vue).toEqual([]);
  });

  it("builds the shell on hikari's HkAdminShell", () => {
    const app = RAW["./App.tsx"] ?? "";
    expect(app).toContain("HkAdminShell");
    expect(app).toContain("HkFaceShellHeaderSlot");
    expect(app).toContain("footer:");
  });

  it("registers no refresh affordance in any view", () => {
    for (const [path, source] of VIEW_ENTRIES) {
      expect(source, path).not.toMatch(/RefreshCw|RotateCw|refreshAction|useRefresh/);
    }
  });

  it("keeps styling out of the views", () => {
    for (const [path, source] of VIEW_ENTRIES) {
      expect(source.includes("<style"), path).toBe(false);
    }
  });

  it("routes every sidebar row through the router table", () => {
    const router = RAW["./router/index.ts"] ?? "";
    const nav = RAW["./app/navigation.ts"] ?? "";
    const routes = [...nav.matchAll(/route: "([^"]+)"/g)].map((match) => match[1] ?? "");
    expect(routes.length).toBeGreaterThan(0);
    for (const route of routes) {
      if (route === "") continue;
      if (route === "/") {
        expect(router, route).toContain("path: \"/\"");
        continue;
      }
      expect(router, route).toContain(`path: "${route}"`);
    }
  });
});
