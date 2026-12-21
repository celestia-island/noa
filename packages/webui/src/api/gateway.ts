// The console's data gateway: ONE interface every page reads through, so the
// transport underneath is replaceable without touching a view.
//
// Current adapter: the server's axum REST surface (`/api/v1/*`). The PLANA
// step of this branch swaps the adapter for `@celestia-island/plana-rpc-client`
// speaking the service profile (`plana-rpc-server`) over the same interface —
// pages, stores and states keep working unchanged, which is exactly why the
// interface exists.

import {
  GatewayError,
  type MergeRequestRecord,
  type ProjectRecord,
  type RunRecord,
  type SnapshotRecord,
  type TreeRecord,
  type UserRecord,
  type WorkspaceRecord,
  type ErrorKind,
} from "./types";

export interface CreateMergeRequestInput {
  title: string;
  body: string;
  base: string;
  head: string;
  author: string;
  repo?: string;
}

export interface RegisterProjectInput {
  name: string;
  description?: string;
  default_branch?: string;
}

/** Mirrors `server::mirror_store::MirrorJob` field for field. */
export interface MirrorJobRecord {
  name: string;
  remote_url: string;
  github_slug: string;
  branches: string[];
  tags: boolean;
  pr_heads: boolean;
  backflow: boolean;
  canary_push: boolean;
  enabled: boolean;
  last_run_us?: number | null;
  /** `ok` | `error`. */
  last_status?: string | null;
  last_detail?: string | null;
  /** `git` | `api` — the transport lane that served the last wave. */
  last_lane?: string | null;
}

export interface NoaGateway {
  /** Cheap authenticated call used as the connection probe. */
  probe(): Promise<void>;
  listProjects(): Promise<ProjectRecord[]>;
  getProject(name: string): Promise<ProjectRecord>;
  registerProject(input: RegisterProjectInput): Promise<ProjectRecord>;
  listMergeRequests(params?: { repo?: string; state?: string; base?: string }): Promise<MergeRequestRecord[]>;
  getMergeRequest(number: number): Promise<MergeRequestRecord>;
  createMergeRequest(input: CreateMergeRequestInput): Promise<MergeRequestRecord>;
  mergeMergeRequest(number: number, squash: boolean): Promise<MergeRequestRecord>;
  closeMergeRequest(number: number): Promise<MergeRequestRecord>;
  listSnapshots(): Promise<SnapshotRecord[]>;
  listWorkspaces(): Promise<WorkspaceRecord[]>;
  listUsers(): Promise<UserRecord[]>;
  listRuns(repo: string): Promise<RunRecord[]>;
  listMirrorJobs(): Promise<MirrorJobRecord[]>;
  getGithubConfig(): Promise<{ configured: boolean }>;
  listGithubInstallations(): Promise<unknown[]>;
  getTree(hash: string): Promise<TreeRecord[]>;
}

const SERVER_KEY = "noa.server_base_url";
const TOKEN_KEY = "noa.server_token";

/** Only a plausible absolute URL is accepted from storage/env: an `||`
 *  chain would happily pass the literal string "undefined" (stale
 *  localStorage or an unset env var materialized into the bundle) and
 *  `fetch("undefined/api/...")` then resolves against the page origin. */
export function serverBaseUrl(): string {
  const candidates = [
    safeStorageGet(SERVER_KEY),
    import.meta.env.VITE_NOA_SERVER_URL as string | undefined,
  ];
  for (const candidate of candidates) {
    if (typeof candidate === "string" && /^https?:\/\//i.test(candidate)) {
      return candidate.replace(/\/+$/, "");
    }
  }
  return "http://127.0.0.1:3000";
}

export function serverToken(): string {
  return safeStorageGet(TOKEN_KEY) ?? "";
}

export function setServerConfig(base: string, apiToken: string): void {
  safeStorageSet(SERVER_KEY, base.replace(/\/+$/, ""));
  safeStorageSet(TOKEN_KEY, apiToken);
}

export function clearServerConfig(): void {
  safeStorageRemove(TOKEN_KEY);
}

export function hasServerToken(): boolean {
  return serverToken().length > 0;
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const headers: Record<string, string> = { "Content-Type": "application/json" };
  const token = serverToken();
  if (token) headers["Authorization"] = `Bearer ${token}`;

  let response: Response;
  try {
    response = await fetch(`${serverBaseUrl()}${path}`, {
      ...init,
      headers: { ...headers, ...(init?.headers ?? {}) },
    });
  } catch (error) {
    throw new GatewayError(
      error instanceof Error ? error.message : String(error),
      "network",
      0,
    );
  }

  if (!response.ok) {
    const status = response.status;
    const message = await errorMessage(response);
    // A rejected credential ends the session: the server answered 401 to a
    // token it no longer accepts, so the console drops to the connect
    // surface instead of rendering a shell full of unauthorized pages.
    if (status === 401) onUnauthorized();
    throw new GatewayError(message || `HTTP ${status}`, kindForStatus(status), status);
  }
  if (response.status === 204) return undefined as T;
  return (await response.json()) as T;
}

/** The server's error bodies are `{ "error": "…" }` JSON when they have
 *  one (repo_registry, pr_handlers), plain text otherwise, and EMPTY for the
 *  middleware's own 401/403/429. Prefer the structured message; never leak a
 *  raw HTML/stack page into the UI. */
async function errorMessage(response: Response): Promise<string> {
  const text = await response.text().catch(() => "");
  if (!text) return "";
  try {
    const parsed = JSON.parse(text) as { error?: unknown; message?: unknown };
    const structured = parsed.error ?? parsed.message;
    if (typeof structured === "string" && structured.trim()) return structured.slice(0, 400);
  } catch {
    /* not JSON */
  }
  return text.startsWith("<") ? "" : text.slice(0, 400);
}

let unauthorizedHandler: (() => void) | null = null;
let unauthorizedSuppressed = 0;

/** Register what a 401 does to the session (the session store owns this:
 *  forget the token so the connect surface returns). Returns the previous
 *  handler so a test can restore it. */
export function setUnauthorizedHandler(handler: (() => void) | null): (() => void) | null {
  const previous = unauthorizedHandler;
  unauthorizedHandler = handler;
  return previous;
}

function onUnauthorized(): void {
  if (unauthorizedSuppressed > 0) return;
  unauthorizedHandler?.();
}

/** Run `body` with the 401 hook muted. The connect flow owns its own
 *  failure: a wrong token typed into Settings must report THERE and leave a
 *  working session standing, not trip the hook that ends the session. */
export async function withUnauthorizedSuppressed<T>(body: () => Promise<T>): Promise<T> {
  unauthorizedSuppressed += 1;
  try {
    return await body();
  } finally {
    unauthorizedSuppressed -= 1;
  }
}

function kindForStatus(status: number): ErrorKind {
  switch (status) {
    case 401:
      return "unauthorized";
    case 403:
      return "forbidden";
    case 404:
      return "notFound";
    default:
      return status >= 500 ? "server" : "unknown";
  }
}

function query(params: Record<string, string | undefined>): string {
  const search = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value !== undefined && value !== "") search.set(key, value);
  }
  const text = search.toString();
  return text ? `?${text}` : "";
}

export function createRestGateway(): NoaGateway {
  return {
    async probe() {
      await request<unknown>("/api/v1/repos");
    },
    listProjects: async () => {
      // `repo_registry::list_repos` answers `{ "repos": [...] }`.
      const body = await request<{ repos?: ProjectRecord[] }>("/api/v1/repos");
      return body.repos ?? [];
    },
    getProject: (name) => request<ProjectRecord>(`/api/v1/repos/${encodeURIComponent(name)}`),
    registerProject: (input) =>
      // `initialize_empty: true` selects the server's create-only lane: a name
      // that already exists answers 409 instead of the legacy upsert silently
      // rewriting the existing project's default branch and description.
      request<ProjectRecord>("/api/v1/repos", {
        method: "POST",
        body: JSON.stringify({ ...input, initialize_empty: true }),
      }),
    listMergeRequests: (params = {}) =>
      request<MergeRequestRecord[]>(
        `/api/v1/prs${query({ repo: params.repo, state: params.state, base: params.base })}`,
      ),
    getMergeRequest: (number) => request<MergeRequestRecord>(`/api/v1/prs/${number}`),
    createMergeRequest: (input) =>
      request<MergeRequestRecord>("/api/v1/prs", { method: "POST", body: JSON.stringify(input) }),
    mergeMergeRequest: (number, squash) =>
      request<MergeRequestRecord>(`/api/v1/prs/${number}/merge`, {
        method: "POST",
        body: JSON.stringify({ squash }),
      }),
    closeMergeRequest: (number) =>
      request<MergeRequestRecord>(`/api/v1/prs/${number}/close`, { method: "POST" }),
    listSnapshots: () => request<SnapshotRecord[]>("/api/v1/snapshots"),
    listWorkspaces: () => request<WorkspaceRecord[]>("/api/v1/workspaces"),
    listUsers: async () => {
      // The handler answers `{ users: [...] }` (its admin-only read); the
      // gateway unwraps so pages never see the envelope.
      const body = await request<{ users: UserRecord[] }>("/api/v1/users");
      return body.users ?? [];
    },
    listRuns: (repo) => request<RunRecord[]>(`/api/v1/repos/${encodeURIComponent(repo)}/runs`),
    listMirrorJobs: () => request<MirrorJobRecord[]>("/api/v1/mirror/jobs"),
    getGithubConfig: () => request<{ configured: boolean }>("/api/v1/github/config"),
    listGithubInstallations: async () => {
      const body = await request<unknown>("/api/v1/github/installations");
      return Array.isArray(body) ? body : [body];
    },
    getTree: (hash) => request<TreeRecord[]>(`/api/v1/tree/${encodeURIComponent(hash)}`),
  };
}

/** The one gateway instance the app reads (swapped for the PLANA adapter
 *  when the transport lands, not per page). */
export const gateway: NoaGateway = createRestGateway();

function safeStorageGet(key: string): string | null {
  try {
    return window.localStorage.getItem(key);
  } catch {
    return null;
  }
}

function safeStorageSet(key: string, value: string): void {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    /* storage disabled: the session lives for this visit only */
  }
}

function safeStorageRemove(key: string): void {
  try {
    window.localStorage.removeItem(key);
  } catch {
    /* nothing to do */
  }
}
