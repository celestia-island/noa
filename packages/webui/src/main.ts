import { createPinia } from "pinia";
import { createApp } from "vue";

import { createErrorReporting, initTheme } from "@celestia-island/hikari";

import App from "./App";
import { installNoaI18n } from "./i18n";
import { installHyperlinkCoordinator } from "./app/hyperlinks";
import { applyViewportPolicy } from "./mobileViewport";
import { router } from "./router";

import "./styles/app.scss";
import "./mobile-ux.scss";

// Boot order matters:
//   1. the theme engine comes up before the first paint (it seeds the CSS
//      variables every hikari component resolves; without it every token
//      is undefined and the console renders unstyled),
//   2. the locale tables are merged and the stored language adopted BEFORE
//      the app mounts, so the first frame is already translated (no flash
//      of English),
//   3. the viewport policy normalizes the meta tag so phones can pinch-zoom.
initTheme();
installNoaI18n();
applyViewportPolicy({ allowZoomOut: true });
// Links inside rendered bodies route through the console instead of opening
// a new tab: the coordinator needs the router, and must be in place before
// the first body renders.
installHyperlinkCoordinator(router);

const app = createApp(App);
app.use(createPinia());
app.use(router);
// Unified crash landing: an uncaught render error, a handler throw or an
// unhandled rejection raises hikari's error landing instead of a blank pane.
app.use(createErrorReporting());
app.mount("#app");
