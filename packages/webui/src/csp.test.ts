import { describe, expect, it } from "vitest";

// The skeleton as text (the family's `?raw` source-contract pattern, see
// env.d.ts) — no node typings needed in this lane.
import skeleton from "../index.html?raw";

// The Content-Security-Policy baseline the console ships in its own
// skeleton (L14663 residual: the markdown island is sanitised upstream, the
// CSP is the second wall). Pinned on the built-page contract:
//   * the meta is present BEFORE the module script so it governs the first
//     load, and its directives parse as CSP (every directive has a name and
//     a source list; no stray ';');
//   * the two directives the ruling asked for — form-action 'self' and an
//     img-src — are there, and the dangerous ones (object-src, base-uri,
//     script-src) are the strict spelling: no wildcard, no unsafe-eval, no
//     remote origin;
//   * style-src keeps 'unsafe-inline' for the three label swatches that set
//     a style attribute from script (LabelCreateForm, LabelsView, MrLabels)
//     — and the build carries no inline <script>/<style> block, so that is
//     the ONLY 'unsafe-' token in the policy.

function policy(): string {
  const m = skeleton.match(/<meta http-equiv="Content-Security-Policy" content="([^"]*)"/);
  expect(m, "the skeleton carries the CSP meta").not.toBeNull();
  return m![1]!;
}

function directives(policy: string): Map<string, string[]> {
  const out = new Map<string, string[]>();
  for (const part of policy.split(";")) {
    const tokens = part.trim().split(/\s+/).filter(Boolean);
    if (tokens.length === 0) continue;
    const [name, ...sources] = tokens!;
    expect(name, "a directive name").toMatch(/^[a-z-]+$/);
    out.set(name!, sources);
  }
  return out;
}

describe("the console's Content-Security-Policy baseline", () => {
  it("sits before the module script so it governs the first load", () => {
    expect(skeleton.indexOf("Content-Security-Policy")).toBeLessThan(skeleton.indexOf("<script"));
  });

  it("is the ruling's policy: form-action 'self', an img-src, strict script/object/base", () => {
    const d = directives(policy());
    expect(d.get("default-src")).toEqual(["'self'"]);
    expect(d.get("script-src")).toEqual(["'self'"]);
    expect(d.get("form-action")).toEqual(["'self'"]);
    expect(d.get("object-src")).toEqual(["'none'"]);
    expect(d.get("base-uri")).toEqual(["'self'"]);
    expect(d.get("img-src")).toEqual(["'self'", "data:", "blob:"]);
    expect(d.get("connect-src")).toEqual(["'self'"]);
    expect(d.get("font-src")).toEqual(["'self'"]);
  });

  // The policy names no remote origin and keeps exactly one 'unsafe-'
  // token: dropping 'unsafe-inline' from style-src is the regression this
  // catches (the three swatches lose their colour), so it is pinned by name.
  it("names no remote origin and carries exactly one 'unsafe-' token (style-src, for the swatches)", () => {
    const d = directives(policy());
    const every = [...d.values()].flat();
    expect(every.some((s) => /^https?:|wss?:|\*/.test(s))).toBe(false);
    const unsafe = every.filter((s) => s.startsWith("'unsafe-"));
    expect(unsafe).toEqual(["'unsafe-inline'"]);
    // MUT:style-src-inline — dropping 'unsafe-inline' from style-src breaks
    // the three label swatches and goes red here.
    expect(d.get("style-src")).toEqual(["'self'", "'unsafe-inline'"]);
  });

  it("keeps the build free of inline script and style blocks (the reason script-src can be strict)", () => {
    // The skeleton is the source; vite emits one external module and nothing
    // inline. This pins the source half of that contract.
    expect(skeleton).not.toMatch(/<script(?![^>]*src=)[^>]*>[^<]/);
    expect(skeleton).not.toMatch(/<style[\s>]/);
    expect(skeleton).not.toMatch(/\son[a-z]+="/);
  });
});