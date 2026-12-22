// The console's navigation model — the ONE description of what the sidebar
// shows, what the header titles say and which glyph each row wears.
//
// Rules encoded here:
//   * every entry carries an i18n key (never a literal) and an icon resolved
//     through hikari's OWN icon registry (`iconByName`) — never a wildcard
//     lucide import: the registry is the tree-shaken, tree-shakeable set the
//     library already ships, and it is the same name vocabulary the Rust
//     mirror resolves through `MdiIcon`, so a tairitsu port keeps working,
//   * routes without a working page are NOT listed (a nav row that opens an
//     empty screen is the failure mode this rebuild exists to remove),
//   * groups follow the product's own vocabulary: Code, Merge requests,
//     Pipelines, Mirror, Access, Settings.

import { iconByName } from "@celestia-island/hikari";
import type { Component } from "vue";

export interface NavItem {
  key: string;
  /** i18n key WITHOUT the `noa::` namespace (see i18n/index.ts). */
  labelKey: string;
  icon: Component;
  route: string;
  /** The server's guard admits ONE role here (the users/roles reads answer
   *  403 to every other role), so the row is hidden for a known non-admin.
   *  While the identity is unknown nothing is hidden: the row must not
   *  disappear before `me` has answered (and a server that never answers it
   *  keeps today's menu). */
  adminOnly?: boolean;
}

export interface NavGroup {
  id: string;
  labelKey: string;
  items: NavItem[];
}

// Icon names come from hikari's registry; an unknown name degrades to the
// neutral info glyph there, so a typo never renders a hole.
const dashboardIcon = iconByName("LayoutDashboard");
const activityIcon = iconByName("Activity");
const projectsIcon = iconByName("FolderOpen");
const snapshotsIcon = iconByName("History");
const searchIcon = iconByName("Search");
const mergeRequestsIcon = iconByName("Network");
const reviewsIcon = iconByName("Shield");
const issuesIcon = iconByName("MessageSquare");
const runsIcon = iconByName("Play");
const mirrorIcon = iconByName("HardDrive");
const githubIcon = iconByName("Globe");
const usersIcon = iconByName("CircleDot");
const rolesIcon = iconByName("Key");
const settingsIcon = iconByName("Settings");
const labelsIcon = iconByName("Tag");
const milestonesIcon = iconByName("Flag");

export const NAV_GROUPS: NavGroup[] = [
  {
    id: "overview",
    labelKey: "nav.group.overview",
    items: [
      { key: "dashboard", labelKey: "nav.dashboard", icon: dashboardIcon, route: "/" },
      { key: "activity", labelKey: "nav.activity", icon: activityIcon, route: "/activity" },
    ],
  },
  {
    id: "code",
    labelKey: "nav.group.code",
    items: [
      { key: "projects", labelKey: "nav.projects", icon: projectsIcon, route: "/projects" },
      { key: "snapshots", labelKey: "nav.snapshots", icon: snapshotsIcon, route: "/snapshots" },
      { key: "search", labelKey: "nav.search", icon: searchIcon, route: "/search" },
    ],
  },
  {
    id: "merge-requests",
    labelKey: "nav.group.mergeRequests",
    items: [
      { key: "merge-requests", labelKey: "nav.allMergeRequests", icon: mergeRequestsIcon, route: "/merge-requests" },
      { key: "reviews", labelKey: "nav.reviews", icon: reviewsIcon, route: "/reviews" },
      { key: "issues", labelKey: "nav.issues", icon: issuesIcon, route: "/issues" },
    ],
  },
  {
    id: "pipelines",
    labelKey: "nav.group.pipelines",
    items: [
      { key: "runs", labelKey: "nav.runs", icon: runsIcon, route: "/runs" },
    ],
  },
  {
    id: "mirror",
    labelKey: "nav.group.mirror",
    items: [
      { key: "mirror", labelKey: "nav.mirrorJobs", icon: mirrorIcon, route: "/mirror" },
      { key: "github", labelKey: "nav.githubBridge", icon: githubIcon, route: "/github" },
    ],
  },
  {
    id: "access",
    labelKey: "nav.group.access",
    items: [
      // Both reads are admin-only on the server (`Capability::Admin`):
      // the rows are hidden for a known non-admin identity.
      { key: "users", labelKey: "nav.users", icon: usersIcon, route: "/users", adminOnly: true },
      { key: "roles", labelKey: "nav.roles", icon: rolesIcon, route: "/roles", adminOnly: true },
    ],
  },
  {
    id: "settings",
    labelKey: "nav.group.settings",
    items: [
      { key: "labels", labelKey: "nav.labels", icon: labelsIcon, route: "/labels" },
      { key: "milestones", labelKey: "nav.milestones", icon: milestonesIcon, route: "/milestones" },
      { key: "settings", labelKey: "nav.consoleSettings", icon: settingsIcon, route: "/settings" },
    ],
  },
];

/** The groups this identity may see. `null` means NOT KNOWN YET: nothing
 *  is hidden until `me` answers, so the menu never flickers rows away on
 *  boot and a server that never answers `me` keeps today's menu. A group
 *  left with no visible row is dropped with its rows. */
export function navGroupsFor(identityRole: string | null): NavGroup[] {
  if (identityRole === null || identityRole === "admin") return NAV_GROUPS;
  return NAV_GROUPS.map((group) => ({
    ...group,
    items: group.items.filter((item) => item.adminOnly !== true),
  })).filter((group) => group.items.length > 0);
}

export interface RouteMeta {
  /** i18n key for the page title shown in the header and document title. */
  titleKey: string;
  /** Sidebar row this route marks active (exact, not prefix-matched). */
  navKey?: string;
}

// Route name → header/docs title. Kept beside the nav model so a route
// cannot ship without a title (router/index.ts augments every record with
// the meta found here, and the shell reads the matched record).
export const ROUTE_META: Record<string, RouteMeta> = {
  dashboard: { titleKey: "dashboard.title", navKey: "dashboard" },
  activity: { titleKey: "activity.title", navKey: "activity" },
  projects: { titleKey: "projects.title", navKey: "projects" },
  project: { titleKey: "project.tab.overview", navKey: "projects" },
  projectCode: { titleKey: "project.code.title", navKey: "projects" },
  snapshots: { titleKey: "snapshots.title", navKey: "snapshots" },
  snapshot: { titleKey: "snapshots.detailTitle", navKey: "snapshots" },
  projectMergeRequests: { titleKey: "mr.title", navKey: "merge-requests" },
  projectMergeRequest: { titleKey: "mr.title", navKey: "merge-requests" },
  projectRuns: { titleKey: "runs.title", navKey: "runs" },
  mergeRequests: { titleKey: "mr.title", navKey: "merge-requests" },
  mergeRequest: { titleKey: "mr.title", navKey: "merge-requests" },
  reviews: { titleKey: "mr.filter.review", navKey: "reviews" },
  issues: { titleKey: "issues.title", navKey: "issues" },
  issue: { titleKey: "issues.title", navKey: "issues" },
  runs: { titleKey: "runs.title", navKey: "runs" },
  users: { titleKey: "users.title", navKey: "users" },
  roles: { titleKey: "nav.roles", navKey: "roles" },
  mirror: { titleKey: "mirror.title", navKey: "mirror" },
  github: { titleKey: "nav.githubBridge", navKey: "github" },
  search: { titleKey: "search.title", navKey: "search" },
  labels: { titleKey: "labels.title", navKey: "labels" },
  milestones: { titleKey: "milestones.title", navKey: "milestones" },
  settings: { titleKey: "settings.title", navKey: "settings" },
  notFound: { titleKey: "error.notFound.title" },
};

/** The sidebar row that is active for a matched route: exact route match
 *  through the nav model, falling back to the route's declared nav key so a
 *  nested detail route highlights its section. */
export function activeNavKey(routePath: string, navKey: string | undefined): string | undefined {
  for (const group of NAV_GROUPS) {
    for (const item of group.items) {
      if (item.route === routePath) return item.key;
    }
  }
  if (navKey) {
    for (const group of NAV_GROUPS) {
      for (const item of group.items) {
        if (item.key === navKey) return item.key;
      }
    }
  }
  return undefined;
}

/** Project-scoped tabs: the sidebar's pinned project group. */
export interface ProjectTab {
  key: string;
  labelKey: string;
  to: (project: string) => string;
}

export const PROJECT_TABS: ProjectTab[] = [
  { key: "overview", labelKey: "project.tab.overview", to: (p) => `/projects/${p}` },
  { key: "code", labelKey: "project.code.title", to: (p) => `/projects/${p}/code` },
  { key: "merge-requests", labelKey: "project.tab.mergeRequests", to: (p) => `/projects/${p}/merge-requests` },
  { key: "runs", labelKey: "project.tab.runs", to: (p) => `/projects/${p}/runs` },
];

/** Route name → project tab key (the project group's active row). */
export const PROJECT_TAB_BY_ROUTE: Record<string, string> = {
  project: "overview",
  projectCode: "code",
  projectMergeRequests: "merge-requests",
  projectMergeRequest: "merge-requests",
  projectRuns: "runs",
};
