import { createRouter, createWebHashHistory, type RouteRecordRaw } from "vue-router";

// Hash history: the console is served as a static bundle (behind a reverse
// proxy that owns the real paths), so deep links ride `#/` exactly like the
// previous console and no server-side rewrite rule is required.
//
// Route NAMES are the stable contract: the shell's header title, the document
// title and the sidebar's active row all resolve through `ROUTE_META` in
// app/navigation.ts, so a route cannot ship without a title.
const routes: RouteRecordRaw[] = [
  { path: "/", name: "dashboard", component: () => import("@/views/DashboardView") },
  { path: "/activity", name: "activity", component: () => import("@/views/ActivityView") },

  { path: "/projects", name: "projects", component: () => import("@/views/projects/ProjectsView") },
  { path: "/projects/:project", name: "project", component: () => import("@/views/projects/ProjectOverviewView") },
  { path: "/projects/:project/code", name: "projectCode", component: () => import("@/views/projects/RepoCodeView") },
  { path: "/projects/:project/merge-requests", name: "projectMergeRequests", component: () => import("@/views/merge/MergeRequestsView") },
  { path: "/projects/:project/merge-requests/:number", name: "projectMergeRequest", component: () => import("@/views/merge/MergeRequestDetailView") },
  { path: "/projects/:project/runs", name: "projectRuns", component: () => import("@/views/runs/RunsView") },

  // The snapshot browser: the list, then one snapshot's facts and its tree.
  { path: "/snapshots", name: "snapshots", component: () => import("@/views/browse/SnapshotsView") },
  { path: "/snapshots/:id", name: "snapshot", component: () => import("@/views/browse/SnapshotDetailView") },

  { path: "/merge-requests", name: "mergeRequests", component: () => import("@/views/merge/MergeRequestsView") },
  { path: "/merge-requests/:number", name: "mergeRequest", component: () => import("@/views/merge/MergeRequestDetailView") },
  { path: "/reviews", name: "reviews", component: () => import("@/views/merge/ReviewsView") },

  // The issue tracker: the list, then one issue's detail (slice 4e).
  { path: "/issues", name: "issues", component: () => import("@/views/issues/IssuesView") },
  { path: "/issues/:number", name: "issue", component: () => import("@/views/issues/IssueDetailView") },

  { path: "/runs", name: "runs", component: () => import("@/views/runs/RunsView") },
  { path: "/users", name: "users", component: () => import("@/views/access/UsersView") },
  { path: "/roles", name: "roles", component: () => import("@/views/access/RolesView") },
  { path: "/mirror", name: "mirror", component: () => import("@/views/mirror/MirrorView") },
  { path: "/github", name: "github", component: () => import("@/views/mirror/GitHubView") },
  { path: "/search", name: "search", component: () => import("@/views/SearchView") },
  { path: "/labels", name: "labels", component: () => import("@/views/LabelsView") },
  { path: "/milestones", name: "milestones", component: () => import("@/views/MilestonesView") },
  { path: "/settings", name: "settings", component: () => import("@/views/SettingsView") },

  // The sign-in card's stable address. The connect surface is what the
  // shell mounts whenever it finds no session (see App.tsx), so this route
  // only names it: "back to sign in" lands here, and a signed-in visitor
  // who opens it is sent to the dashboard.
  { path: "/login", name: "login", redirect: "/" },

  // The previous console's routes: a bookmark or a link in an old PR body
  // must land somewhere real, not on the 404 card.
  { path: "/prs", redirect: "/merge-requests" },
  { path: "/prs/:number", redirect: (to) => `/merge-requests/${String(to.params["number"])}` },
  { path: "/workspaces", redirect: "/activity" },

  { path: "/:pathMatch(.*)*", name: "notFound", component: () => import("@/views/NotFoundView") },
];

export const router = createRouter({
  history: createWebHashHistory(),
  routes,
  scrollBehavior() {
    // Pages start at the top; the shell owns the scroll viewport.
    return { top: 0 };
  },
});
