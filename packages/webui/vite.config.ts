import { fileURLToPath, URL } from "node:url";

import vueJsx from "@vitejs/plugin-vue-jsx";
import { defineConfig } from "vite";

import { brandLogosDir, brandLogosPlugin } from "./brandLogosPlugin";

const pkgDir = fileURLToPath(new URL(".", import.meta.url));

// Build-only config (no dev server / HMR — the family serves built assets via
// the repo's own tooling). Mirrors the shittim-chest / arona webui setup.
//
// TSX ONLY, enforced by the BUILD: `@vitejs/plugin-vue` is deliberately not
// mounted, so a `.vue` file cannot be imported at all (the family mandate is
// TSX-only so an eventual tairitsu port does not have to re-author a
// template dialect). `src/contracts.test.ts` pins the same rule from the
// source side.
export default defineConfig({
  plugins: [
    vueJsx(),
    // The project logo, embedded as the favicon: `.generated/logos/`
    // (materialized by `pnpm logos:fetch` from the family's logo home before
    // the build) is emitted as one content-hashed asset and linked from the
    // HTML skeleton. Fails the build when the logo is missing — a console
    // whose favicon silently failed to embed is the defect this closes.
    brandLogosPlugin(brandLogosDir(pkgDir)),
  ],
  resolve: {
    alias: {
      "@": fileURLToPath(new URL("./src", import.meta.url)),
    },
  },
  define: {
    __APP_VERSION__: JSON.stringify("0.1.2"),
  },
  build: {
    outDir: "../../dist/webui",
    emptyOutDir: false,
  },
});
