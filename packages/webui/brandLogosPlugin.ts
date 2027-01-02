/** The build's view of the family logo (the console's favicon).
 *
 *  The project logo has exactly one home — `res/logos/<slug>.webp` in the
 *  `celestia-island.github.io` repository (workspace AGENTS "徽标": 各仓不持
 *  副本). `celestia-devtools brand-logos fetch` materializes it into
 *  `.generated/logos/` (gitignored) before `pnpm build`; this plugin embeds
 *  those bytes as ONE content-hashed asset and injects the favicon link the
 *  HTML skeleton carries. The shipped bundle therefore CARRIES the bytes: the
 *  console never asks for its logo over the network at run time, and a
 *  `/favicon.ico` request can never fall through the static front door to the
 *  SPA skeleton again (it used to answer `index.html`).
 *
 *  Mirrors shittim-chest / arona's `brandLogosPlugin` (the same plugin, the
 *  noa slug). ORDER, which shapes this file: the asset is emitted exactly
 *  once in `buildStart` with its bytes, and `transformIndexHtml` — which
 *  runs after `generateBundle` — injects the single `<link rel="icon">`
 *  with the asset's final hashed file name. The skeleton carries NO favicon
 *  link of its own: one injected tag, never two for the browser to pick
 *  between.
 *
 *  (`vitest`'s Plugin type is reused because this package carries no separate
 *  vite plugin typing of its own; vitest is the vite-compatible toolchain the
 *  test lane already pins.) */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import type { Plugin } from "vitest/config";

/** Where `pnpm build` expects the logo, relative to this package.
 *  Gitignored (root .gitignore: `packages/webui/.generated/`); the npm scripts
 *  command the same path. */
export const BRAND_LOGOS_OUT = ".generated/logos";

/** The directory, absolute, for callers outside package.json and the
 *  vite.config.ts plugin list. */
export const brandLogosDir = (pkgDir: string, out = BRAND_LOGOS_OUT): string =>
  resolve(pkgDir, out);

/** The slugs this console ships: its own project logo (the favicon). */
export const BRAND_LOGOS = ["noa"] as const;

/** The command that repairs a missing logo, spelled where a human reads it. */
export const BRAND_LOGOS_FETCH_CMD = `celestia-devtools brand-logos fetch --out ${BRAND_LOGOS_OUT} noa`;

/** Absolute path of the materialized logo for `slug`. */
export function brandLogoFile(slug: string, dir: string): string {
  return resolve(dir, `${slug}.webp`);
}

/** The materialized logo's bytes, or a thrown error naming the fix.
 *
 *  Loud on purpose: a console whose favicon silently failed to embed is worse
 *  than a build that stops, so the error carries the directory and the exact
 *  command — and the bytes are sniffed, because a stale / HTML / truncated
 *  file written in place of the asset would otherwise ship as a broken image
 *  under a "successful" build. */
export function readBrandLogo(slug: string, dir: string): Uint8Array {
  const path = brandLogoFile(slug, dir);
  let bytes: Buffer;
  try {
    bytes = readFileSync(path);
  } catch {
    throw new Error(
      `[brand-logos] the ${slug} logo is not materialized at ${path}, and ` +
        `this build embeds it. Run \`${BRAND_LOGOS_FETCH_CMD}\` from ` +
        `packages/webui (needs an installed celestia-devtools and either a ` +
        `sibling checkout of celestia-island.github.io or CELESTIA_LOGOS_ROOT).`,
    );
  }
  if (
    bytes.length < 12 ||
    bytes.subarray(0, 4).toString("latin1") !== "RIFF" ||
    bytes.subarray(8, 12).toString("latin1") !== "WEBP"
  ) {
    throw new Error(
      `[brand-logos] ${path} is not a WEBP image (${bytes.length} bytes). ` +
        `Re-materialize it with \`${BRAND_LOGOS_FETCH_CMD}\`.`,
    );
  }
  return bytes;
}

/** The build's view of the family logo: one content-hashed asset, and the
 *  HTML skeleton's favicon link injected with its final URL.
 *
 *  `apply: "build"` — the production build is the ONE place a logo is
 *  resolved, and the test lane never loads the skeleton (vitest mounts the
 *  app into happy-dom from `main.test.ts`). */
export function brandLogosPlugin(dir: string): Plugin {
  const refs = new Map<string, string>();
  return {
    name: "brand-logos",
    apply: "build",
    buildStart() {
      for (const slug of BRAND_LOGOS) {
        if (refs.has(slug)) continue;
        refs.set(
          slug,
          this.emitFile({
            type: "asset",
            name: `${slug}.webp`,
            source: readBrandLogo(slug, dir),
            originalFileName: `${slug}.webp`,
          }),
        );
      }
    },
    transformIndexHtml() {
      const noa = refs.get("noa");
      if (!noa) {
        throw new Error("[brand-logos] the noa logo asset was not emitted");
      }
      // `base: "/"` + the hashed asset path (the dist is served at the root).
      const href = `/${this.getFileName(noa)}`;
      return [
        {
          tag: "link",
          attrs: { rel: "icon", type: "image/webp", href },
          injectTo: "head-prepend",
        },
      ];
    },
  };
}
