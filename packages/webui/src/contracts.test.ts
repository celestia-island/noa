import { describe, expect, it } from "vitest";

import { NAV_GROUPS, PROJECT_TABS, PROJECT_TAB_BY_ROUTE, ROUTE_META } from "./app/navigation";
import { NOA_MESSAGES } from "./i18n/messages";
import { router } from "./router";

// Structural contracts for the console's chrome. Cheap source pins for rules
// a rendering test cannot observe:
//
//   * no `.vue` file may exist in the package (the family builds TSX only,
//     so an eventual tairitsu port does not have to re-author a template
//     dialect; MUT: M10b),
//   * no view may put a refresh affordance back (the family retired refresh
//     buttons — polling + the footer's freshness light replaced them),
//   * the shell is built on hikari's `HkAdminShell`, not a hand-rolled
//     header/nav/main skeleton,
//   * no view ships an inline `<style>` block (styling lives in the sheet so
//     themes can restyle it),
//   * every sidebar route exists in the router table,
//   * views read data through the gateway only — never `fetch` (MUT: M15) —
//     so the PLANA transport swap touches one adapter and no page.
//   * the console writes no markup of its own — no `v-html`, no `innerHTML`:
//     a user-authored body reaches the page only through ProseBody, i.e.
//     through hikari's sanitising renderer (MUT: M22).
//   * the adapter itself carries no REST either: its one transport is the
//     PLANA RPC client on `/api/rpc`, so the console has a single lane.
//
// Source text comes through Vite's glob (the same mechanism the family's
// other source-contract tests use), so the file needs no Node typings.

// Rooted at the PACKAGE (../) so a `.vue` dropped beside src/ is seen too;
// node_modules and dist are outside the glob's reach by the negation.
const RAW = import.meta.glob(["../**/*.ts", "../**/*.tsx", "../**/*.vue", "!../node_modules/**", "!../dist/**", "!../**/*.test.*", "!../**/*.d.ts"], {
  query: "?raw",
  import: "default",
  eager: true,
}) as Record<string, string>;

const ENTRIES = Object.entries(RAW).map(([path, source]) => [path.replace(/^\.\.\/src\//, "./"), source] as const) as [string, string][];
const CHROME_ENTRIES = ENTRIES.filter(([path]) => path.startsWith("./views/") || path.startsWith("./app/") || path === "./App.tsx");
const VIEW_ENTRIES = ENTRIES.filter(([path]) => path.startsWith("./views/"));

// Every spelling a refresh affordance has worn in this family: the lucide
// glyphs, the composable that used to register the slot, and the label keys.
const REFRESH = /RefreshCw|RefreshCcw|RotateCw|RotateCcw|refreshAction|useRefresh|common\.refresh|[Rr]efresh(Btn|Button|Icon|Action)\b/;
// The shape no glyph list can catch: a control wired straight to a lane's
// reload() (MUT: M8c). (A retry inside an ERROR state is legitimate — it is the only
// way out of one — so this pin is scoped to the page body's click handlers.)
const RELOAD_CONTROL = /onClick=\{[^}]*\.reload\(/;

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

  it("registers no refresh affordance anywhere in the chrome", () => {
    for (const [path, source] of CHROME_ENTRIES) {
      expect(source, path).not.toMatch(REFRESH);
      expect(source, path).not.toMatch(RELOAD_CONTROL);
    }
  });

  it("keeps styling out of the chrome", () => {
    for (const [path, source] of CHROME_ENTRIES) {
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

  it("registers the repository code page as a project tab route", () => {
    const keys = PROJECT_TABS.map((tab) => tab.key);
    expect(keys.indexOf("code")).toBe(keys.indexOf("overview") + 1);
    expect(PROJECT_TABS.find((tab) => tab.key === "code")?.to("demo")).toBe("/projects/demo/code");
    expect(PROJECT_TAB_BY_ROUTE["projectCode"]).toBe("code");
    expect(ROUTE_META["projectCode"]).toEqual({ titleKey: "project.code.title", navKey: "projects" });
    // The ref rides the route query: an encoded slash round-trips to the bare
    // branch name the server resolves.
    const matched = router.resolve("/projects/demo/code?ref=feature%2Fx&path=src%2Flib");
    expect(matched.name).toBe("projectCode");
    expect(matched.query).toEqual({ ref: "feature/x", path: "src/lib" });
  });

  it("registers the labels catalog page under settings", () => {
    const settings = NAV_GROUPS.find((group) => group.id === "settings");
    const row = settings?.items.find((item) => item.key === "labels");
    expect(row?.labelKey).toBe("nav.labels");
    expect(row?.route).toBe("/labels");
    expect(ROUTE_META["labels"]).toEqual({ titleKey: "labels.title", navKey: "labels" });
    expect(router.resolve("/labels").name).toBe("labels");
  });

  it("registers the issue tracker under merge requests", () => {
    const group = NAV_GROUPS.find((candidate) => candidate.id === "merge-requests");
    const row = group?.items.find((item) => item.key === "issues");
    expect(row?.labelKey).toBe("nav.issues");
    expect(row?.route).toBe("/issues");
    expect(row?.adminOnly).toBeUndefined();
    expect(ROUTE_META["issues"]).toEqual({ titleKey: "issues.title", navKey: "issues" });
    expect(ROUTE_META["issue"]).toEqual({ titleKey: "issues.title", navKey: "issues" });
    expect(router.resolve("/issues").name).toBe("issues");
    const detail = router.resolve("/issues/42");
    expect(detail.name).toBe("issue");
    expect(detail.params["number"]).toBe("42");
  });

  it("reads data only through the gateway, never fetch", () => {
    for (const [path, source] of VIEW_ENTRIES) {
      expect(source, path).not.toMatch(/\bfetch\s*\(/);
    }
  });

  it("writes no markup of its own: bodies render only through the sanitising renderer", () => {
    // ProseBody is the one way a stored body becomes DOM, and what it mounts
    // (hikari's HMarkdownRenderer) parses and sanitises. Every parser sink a
    // future edit could reach for is refused here: an assignment or a prop,
    // an HTML string API, or a fragment built from a range.
    for (const [path, source] of ENTRIES) {
      expect(source, path).not.toMatch(/v-html|innerHTML|outerHTML|insertAdjacentHTML|document\s*\.\s*write|createContextualFragment|srcdoc/);
    }
    // And the component MOUNTS the renderer — a bare mention (a comment) is
    // not enough: the JSX element is what parses the body.
    expect(RAW["./components/ProseBody.tsx"] ?? "").toMatch(/<HMarkdownRenderer\s+content=/);
  });

  it("carries one transport: the gateway speaks the PLANA RPC client, not REST", () => {
    const gateway = RAW["./api/gateway.ts"] ?? "";
    expect(gateway).not.toMatch(/\bfetch\s*\(/);
    expect(gateway).not.toContain("/api/v1");
    expect(gateway).toContain('from "@celestia-island/plana-rpc-client"');
    expect(gateway).toContain('const RPC_PATH = "/api/rpc"');
    expect(gateway).toContain("local: false");
    // No REST adapter left beside it.
    expect(ENTRIES.map(([path]) => path).filter((path) => /rest/i.test(path))).toEqual([]);
  });

  it("declares page actions in the canonical slots", () => {
    // A custom slot string rides AFTER the canonical ranks (MUT: M21), so a
    // page that means "search" or "the primary action" must name the slot,
    // not a string.
    expect(RAW["./views/SearchView.tsx"] ?? "").toContain("PageActionSlot.Search");
    expect(RAW["./views/merge/MergeRequestDetailView.tsx"] ?? "").toContain("PageActionSlot.Primary");
  });

  it("reads only keys the English table defines", () => {
    // The reverse of the dead-key pin: a key a page READS must exist. This is
    // the pin that catches a prune that removed a live key (MUT: M28).
    const defined = new Set(Object.keys(NOA_MESSAGES["en"] ?? {}));
    const dynamicPrefixes: string[] = [];
    const missing: string[] = [];
    for (const [path, source] of ENTRIES) {
      for (const match of source.matchAll(/\bt\(\s*["'`]([a-zA-Z0-9_.]+\.)["'`]\s*\+/g)) {
        dynamicPrefixes.push(match[1] ?? "");
      }
      for (const match of source.matchAll(/\bt\(\s*["'`](?:noa::)?([a-zA-Z0-9_.]+)["'`]/g)) {
        const bare = match[1] ?? "";
        if (defined.has(`noa::${bare}`) || dynamicPrefixes.some((prefix) => bare.startsWith(prefix))) continue;
        missing.push(`${path}: ${bare}`);
      }
    }
    expect(missing.join("\n")).toBe("");
  });

  it("carries no dead message key", () => {
    // Keys the console defines but never reads are translation debt
    // (MUT: M20): every locale must carry them, and a reader can never reach
    // them. Dynamic
    // prefixes ("users.role." + role) keep every key sharing the prefix.
    const used = new Set<string>();
    const dynamicPrefixes: string[] = [];
    const everyKey = new Set(Object.keys(NOA_MESSAGES["en"] ?? {}).map((key) => key.replace(/^noa::/, "")));
    for (const [, source] of ENTRIES) {
      // Both spellings count: t("key") and t("noa::key").
      for (const match of source.matchAll(/\bt\(\s*["'`](?:noa::)?([a-zA-Z0-9_.]+)["'`]/g)) {
        used.add(match[1] ?? "");
      }
      for (const match of source.matchAll(/\bt\(\s*["'`]([a-zA-Z0-9_.]+\.)["'`]\s*\+/g)) {
        dynamicPrefixes.push(match[1] ?? "");
      }
      // Keys reached by indirection (a nav row's labelKey, a route's titleKey)
      // appear as bare literals: any literal that spells an existing key counts.
      for (const match of source.matchAll(/["'`](?:noa::)?([a-zA-Z0-9_.]+)["'`]/g)) {
        if (everyKey.has(match[1] ?? "")) used.add(match[1] ?? "");
      }
    }
    for (const key of Object.keys(NOA_MESSAGES["en"] ?? {})) {
      const bare = key.replace(/^noa::/, "");
      const reachable = used.has(bare) || used.has(key) || dynamicPrefixes.some((prefix) => bare.startsWith(prefix));
      expect(reachable, `dead key: ${key}`).toBe(true);
    }
  });
});
