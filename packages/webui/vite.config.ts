import { fileURLToPath, URL } from "node:url";

import vueJsx from "@vitejs/plugin-vue-jsx";
import { defineConfig } from "vite";

// Build-only config (no dev server / HMR — the family serves built assets via
// the repo's own tooling). Mirrors the shittim-chest / arona webui setup.
//
// TSX ONLY, enforced by the BUILD: `@vitejs/plugin-vue` is deliberately not
// mounted, so a `.vue` file cannot be imported at all (the family mandate is
// TSX-only so an eventual tairitsu port does not have to re-author a
// template dialect). `src/contracts.test.ts` pins the same rule from the
// source side.
export default defineConfig({
  plugins: [vueJsx()],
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
