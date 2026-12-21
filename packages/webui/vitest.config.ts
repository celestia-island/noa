import { fileURLToPath, URL } from "node:url";

import vueJsx from "@vitejs/plugin-vue-jsx";
import { defineConfig } from "vitest/config";

// Mirrors vite.config.ts (alias, jsx transform, `define` block — without the
// define the mounted shell reads `__APP_VERSION__` as undefined). `plugin-vue`
// is not mounted for the same reason as in the build config: TSX only.
export default defineConfig({
  plugins: [vueJsx()],
  resolve: {
    alias: {
      "@": fileURLToPath(new URL("./src", import.meta.url)),
    },
  },
  define: {
    __APP_VERSION__: JSON.stringify("0.0.0-test"),
  },
  test: {
    environment: "happy-dom",
  },
});
