import { computed, defineComponent } from "vue";
import { useRoute, useRouter } from "vue-router";

import { HkMenu, HkSidebar, type HkMenuItem } from "@celestia-island/hikari";

import { useT } from "@/i18n";
import { useProjectsStore } from "@/stores/projects";
import { useSessionStore } from "@/stores/session";

import {
  NAV_GROUPS,
  PROJECT_TABS,
  PROJECT_TAB_BY_ROUTE,
  ROUTE_META,
  activeNavKey,
  navGroupsFor,
} from "./navigation";

/**
 * The console's left navigation: hikari's Sidebar panel + Menu (sidebar
 * variant) carrying the grouped model from navigation.ts.
 *
 * Two levels, one list:
 *   * a PROJECT group is pinned on top whenever a project context is active
 *     (the project's own tabs — overview / code / commits / branches / tags /
 *     merge requests / runs). This is the project nav, exactly where
 *     GitLab puts it, and it is why the footer centre stays free for the
 *     PAGE's subject switcher (page-chrome grammar),
 *   * then the console-wide groups (overview / code / merge requests /
 *     pipelines / mirror / access / settings).
 *
 * Everything structural is hikari's — the panel, the icon-rail swap, the
 * mobile drawer body, the group accordion with its persisted fold, the
 * rail's icon-only rows and the badge grammar. This component only maps
 * our model onto it and turns a row key into a route.
 */
export const AppSidebar = defineComponent({
  name: "AppSidebar",
  props: {
    collapsed: { type: Boolean, default: false },
    inDrawer: { type: Boolean, default: false },
    navTitle: { type: String, default: "" },
  },
  emits: { navigate: () => true },
  setup(props, { emit }) {
    const route = useRoute();
    const router = useRouter();
    const { t } = useT();
    const projects = useProjectsStore();
    const session = useSessionStore();

    const projectName = computed(() => {
      const fromRoute = route.params["project"];
      if (typeof fromRoute === "string" && fromRoute) return fromRoute;
      return projects.selected ?? "";
    });

    const activeKey = computed(() => {
      const routeName = String(route.name ?? "");
      const projectTab = PROJECT_TAB_BY_ROUTE[routeName];
      if (projectTab && projectName.value) return `project:${projectTab}`;
      const meta = ROUTE_META[routeName];
      return activeNavKey(route.path, meta?.navKey) ?? "";
    });

    // One menu tree: section rows carry children, so hikari renders the
    // collapsible group grammar (expanded by default, fold remembered per
    // sidebar generation).
    const items = computed<HkMenuItem[]>(() => {
      // The identity gates the admin-only rows (users / roles): a known
      // non-admin does not see a page the server would 403, and an unknown
      // identity hides nothing (see navGroupsFor).
      const groups: HkMenuItem[] = navGroupsFor(session.identity?.role ?? null).map((group) => ({
        key: `group:${group.id}`,
        label: t(group.labelKey),
        children: group.items.map((item) => ({
          key: item.key,
          label: t(item.labelKey),
          icon: item.icon,
        })),
      }));
      if (projectName.value) {
        groups.unshift({
          key: "group:project",
          label: projectName.value,
          children: PROJECT_TABS.map((tab) => ({
            key: `project:${tab.key}`,
            label: t(tab.labelKey),
          })),
        });
      }
      return groups;
    });

    function onSelect(key: string) {
      if (key.startsWith("project:")) {
        const tabKey = key.slice("project:".length);
        const tab = PROJECT_TABS.find((candidate) => candidate.key === tabKey);
        if (tab && projectName.value) {
          void router.push(tab.to(projectName.value));
          emit("navigate");
        }
        return;
      }
      for (const group of NAV_GROUPS) {
        for (const item of group.items) {
          if (item.key !== key) continue;
          void router.push(item.route);
          emit("navigate");
          return;
        }
      }
    }

    return () => (
      <HkSidebar
        width={props.inDrawer ? "100%" : "240px"}
        collapsed={props.collapsed}
      >
        {{
          default: () => (
            <div class="noa-sidebar-menu">
              <HkMenu
                variant="sidebar"
                open={true}
                defaultExpandGroups
                collapsed={props.collapsed}
                title={props.navTitle}
                items={items.value}
                activeKey={activeKey.value}
                onSelect={onSelect}
              />
            </div>
          ),
        }}
      </HkSidebar>
    );
  },
});
