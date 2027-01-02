import { computed, defineComponent, onUnmounted, watch, watchEffect } from "vue";
import { RouterView, useRoute } from "vue-router";

import {
  HkAdminShell,
  HkToast,
  type HkFaceShellFooterSlot,
  type HkFaceShellHeaderSlot,
  type HkFaceShellSidebarSlot,
} from "@celestia-island/hikari";

import { useT } from "@/i18n";
import { useProjectsStore } from "@/stores/projects";
import { useSessionStore } from "@/stores/session";
import { OAUTH_CALLBACK_ROUTE } from "@/api/auth";
import ConnectView from "@/views/ConnectView";
import OAuthCallbackView from "@/views/OAuthCallbackView";

import { AppFooter } from "./app/AppFooter";
import { AppHeader } from "./app/AppHeader";
import { AppSidebar } from "./app/AppSidebar";
import { ROUTE_META } from "./app/navigation";

/**
 * The console application shell.
 *
 * Composition, top to bottom: `HkAdminShell` (the family's document-mode
 * shell: header band, sidebar/rail + mobile drawer, scroll viewport with
 * keyed crossfade, fixed footer band, overlays slot) and the three zone
 * components this console contributes — AppHeader (title + project picker
 * + action cluster), AppSidebar (grouped navigation) and AppFooter (status
 * pill + subject switcher + corner text).
 *
 * The shell owns every structural decision hikari already owns: the band
 * geometry, the rail swap and its state machine, the drawer, the action-bar
 * channel (`actions` / `centre`), the content crossfade key and the footer
 * band. The console never re-implements one of those.
 *
 * When no server token is configured the console renders the connection
 * surface INSTEAD of the shell: there is nothing to navigate, and showing
 * an empty console would be the "a pile of empty pages" failure.
 *
 * One REAL path is honoured before either: the relay callback landing route
 * (`/oauth/callback`, see `api/auth`). The central login site returns the
 * browser there with `?code&state` in the query, and the hash router has no
 * route for it (the console is hash-routed) — so the shell mounts the
 * exchange view off `location.pathname`, whatever the hash says.
 */
export default defineComponent({
  name: "NoaConsoleApp",
  setup() {
    const route = useRoute();
    const { t } = useT();
    const session = useSessionStore();
    const projects = useProjectsStore();

    // Boot probe: a stored token is not a session until the server answers.
    onUnmounted(session.watchUnauthorized());
    if (session.configured) {
      void session.probe();
    }

    // The project catalogue feeds the header picker and the project routes;
    // it is loaded once per successful connection and refreshed on demand.
    // The identity (`me`) rides the same edge: once the credential is proven,
    // the header can say WHO it is and the navigation can gate the admin-only
    // rows. A refused/silent `me` costs neither (see session.loadIdentity).
    watch(
      () => session.state,
      (state) => {
        if (state !== "connected") return;
        void projects.load();
        void session.loadIdentity();
      },
      { immediate: true },
    );

    const pageTitle = computed(() => {
      const meta = ROUTE_META[String(route.name ?? "")];
      return meta ? t(meta.titleKey) : t("app.name");
    });

    // Document title follows the view, so a tab reads like a page title
    // (the console's identity is the suffix).
    watchEffect(() => {
      document.title = t("app.documentTitle", { page: pageTitle.value });
    });

    return () => {
      if (window.location.pathname === OAUTH_CALLBACK_ROUTE) {
        return <OAuthCallbackView />;
      }
      if (!session.configured) {
        return <ConnectView />;
      }
      return (
        <HkAdminShell
          sidebarWidth="240px"
          sidebarCollapsible
          mobileBreakpoint={1024}
          contentPadding="1.5rem"
          contentKey={String(route.name ?? route.path)}
          navTitle={t("nav.title")}
          v-slots={{
            header: ({ actions, center, compact, showHamburger, onHamburger, onOpenDrawer }: HkFaceShellHeaderSlot) => (
              <AppHeader
                title={pageTitle.value}
                compact={compact}
                showHamburger={showHamburger}
                onHamburger={onHamburger}
                onOpenDrawer={onOpenDrawer}
                actions={actions ?? []}
                centre={center}
              />
            ),
            sidebar: ({ collapsed, onNavigate, inDrawer }: HkFaceShellSidebarSlot) => (
              <AppSidebar
                collapsed={collapsed}
                inDrawer={inDrawer ?? false}
                navTitle={t("nav.title")}
                onNavigate={onNavigate}
              />
            ),
            content: () => <RouterView />,
            footer: ({ centre }: HkFaceShellFooterSlot) => <AppFooter centre={centre} />,
            overlays: () => <HkToast />,
          }}
        />
      );
    };
  },
});
