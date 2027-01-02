// The console's data gateway: ONE interface every page reads through, so the
// transport underneath is replaceable without touching a view.
//
// Transport: `@celestia-island/plana-rpc-client` speaking the PLANA service
// profile on `/api/rpc` — the WebSocket lane while it is up, the per-call HTTP
// POST fallback on the same path when it is not (one method table, same
// envelopes). The server replays its REST handlers behind that table, so every
// result below is the REST body verbatim (`{ repos }` / `{ users }` envelopes
// included, unwrapped here exactly as the REST adapter unwrapped them) and
// every failure is a JSON-RPC error object mapped onto GatewayError. REST
// stays on the server for curl / CI / git; the console carries one transport.

import {
  RpcClient,
  RpcError,
  type ConnectionState,
  type ConnectionStateEvent,
  type RpcClientOpts,
} from "@celestia-island/plana-rpc-client";

import { createTicketTransport } from "./ticketTransport";

/** Whether the WebSocket tier dials with a one-time ticket (the default).
 *  `VITE_NOA_RPC_TICKETS=0` at build time is the rollback to the client's
 *  default `?token=` carriage. */
function ticketsEnabled(): boolean {
  return import.meta.env.VITE_NOA_RPC_TICKETS !== "0";
}

import type {
  ActivityEventsParams,
  ActivityEventsResult,
  AdminExportParams,
  AdminExportResult,
  BlobGetParams,
  BlobGetResult,
  CreatePrBody,
  DiffFileParams,
  DiffFileResult,
  DiffPrParams,
  DiffPrResult,
  DiffSnapshotsParams,
  DiffSnapshotsResult,
  IssueComment,
  IssueCommentCreateParams,
  IssueCreateParams,
  IssueDetailResult,
  IssueLabelsSetParams,
  IssueLabelsSetResult,
  IssueNumberParams,
  IssueRecord,
  IssuesListParams,
  IssuesListResult,
  IssueUpdateParams,
  LabelCreateParams,
  LabelDeleteParams,
  LabelDeleteResult,
  LabelRecord,
  LabelsListResult,
  ListPrsParams,
  MilestoneCreateParams,
  MilestoneDeleteParams,
  MeResult,
  MergePrParams,
  MergeStatusResult,
  MilestoneDeleteResult,
  MilestoneRecord,
  MilestoneUpdateParams,
  MilestonesListResult,
  MirrorJob,
  MirrorJobDeleteParams,
  MirrorJobDeleteResult,
  MirrorJobUpsertParams,
  MirrorRunParams,
  MirrorRunResult,
  PrLabelEntry,
  PrMilestoneBulkParams,
  PrMilestoneBulkResult,
  PrMilestoneEntry,
  PrMilestoneSetParams,
  PrLabelsBulkParams,
  PrLabelsBulkResult,
  PrLabelsSetParams,
  PrLabelsSetResult,
  PrComment,
  PrCommentCreateParams,
  PrAssigneeBulkResult,
  PrAssigneeEntry,
  PrAssigneeSetParams,
  PrNumberParams,
  PrPeopleBulkParams,
  PrReview,
  PrReviewSubmitParams,
  PrReviewersBulkResult,
  PrReviewersEntry,
  PrReviewersSetParams,
 PrThread,
  PrThreadGetParams,
 PrThreadCreateParams,
 PrThreadReplyParams,
 PrThreadResolveParams,
  PrThreadsListParams,
 PrThreadsListResult,
  PrUpdateParams,
  RefInput,
  RefResolution,
  RefsResolveParams,
  RefsResolveResult,
  RegisterRepoBody,
  RepoCommitsParams,
  RepoCommitsResult,
  RepoDeleteResult,
  RepoNameParams,
  RepoRefsParams,
  RepoRefsResult,
  ReviewSummary,
  ReviewVerdict,
  RunsListParams,
  SearchQueryParams,
  SearchResult,
  SnapshotExportParams,
  SnapshotExportResult,
  SnapshotGetParams,
  ThreadAnchorInput,
  TreeListParams,
  TreeListResult,
  UserCreateParams,
  UserCreateResult,
  UserDeleteParams,
  UserDeleteResult,
} from "@/bindings";

import {
  GatewayError,
  type ErrorKind,
  type MergeRequestRecord,
  type ProjectRecord,
  type RunRecord,
  type SnapshotRecord,
  type UserRecord,
  type WorkspaceRecord,
} from "./types";

export interface CreateMergeRequestInput {
  title: string;
  body: string;
  base: string;
  head: string;
  author: string;
  repo?: string;
  /** An optional catalog milestone (`prs.create` refuses an unknown one). */
  milestone?: string;
  /** An optional assignee: a KNOWN user name or `bootstrap` (`prs.create`
   *  refuses an unknown one with 400 and creates nothing). */
  assignee?: string;
  /** Optional reviewers: known user names, never the signed-in creator, at
   *  most 10 raw entries; stored distinct and sorted. */
  reviewers?: string[];
}

export interface RegisterProjectInput {
  name: string;
  description?: string;
  default_branch?: string;
}

/** The mirror job record (`server::mirror_store::MirrorJob`, ts-rs binding):
 *  the upsert carries it whole and the server answers the saved record. The
 *  `last_*` bookkeeping members are optional on the wire -- omitting them on
 *  an update keeps what the stored row holds. */
export type MirrorJobRecord = MirrorJob;

export interface NoaGateway {
  /** Cheap authenticated call used as the connection probe. */
  probe(): Promise<void>;
  /** The identity the connection resolved to: a name and a role, never a
   *  credential echo (`MeResult` is the whole contract). */
  me(): Promise<MeResult>;
  listProjects(): Promise<ProjectRecord[]>;
  getProject(name: string): Promise<ProjectRecord>;
  registerProject(input: RegisterProjectInput): Promise<ProjectRecord>;
  /** Delete one repository from the catalogue (`repos.delete`, admin only).
   *  The server refuses (409) while a live mirror job or any open merge
   *  request names it, and answers a typed 404 for an unknown name; the
   *  answer is `{ deleted: true }` on the pass. */
  deleteProject(name: string): Promise<RepoDeleteResult>;
  /** The server-wide or scoped list; `milestone` and `assignee` are exact
   *  matches on the stored names, `reviewer` a membership in the reviewer
   *  list (absent / empty = no filter, applied before pagination). */
  listMergeRequests(params?: {
    repo?: string;
    state?: string;
    base?: string;
    milestone?: string;
    assignee?: string;
    reviewer?: string;
  }): Promise<MergeRequestRecord[]>;
  getMergeRequest(number: number): Promise<MergeRequestRecord>;
  createMergeRequest(input: CreateMergeRequestInput): Promise<MergeRequestRecord>;
  mergeMergeRequest(number: number, squash: boolean): Promise<MergeRequestRecord>;
  closeMergeRequest(number: number): Promise<MergeRequestRecord>;
  /** Change only the given fields of one merge request (`prs.update`): the
   *  server trims them, keeps an absent field, and refuses a merged request
   *  (merged history is immutable) and a blank title. */
  updateMergeRequest(number: number, patch: { title?: string; body?: string }): Promise<MergeRequestRecord>;
  /** The request's comments, oldest first (`prs.comments.list`). */
  listComments(number: number): Promise<PrComment[]>;
  /** Post a comment as the signed-in identity (`prs.comments.create`); the
   *  server trims the body and refuses an empty or oversize one. */
  createComment(number: number, body: string): Promise<PrComment>;
  /** Every reviewer's latest verdict (`prs.reviews.list`). */
  listReviews(number: number): Promise<PrReview[]>;
  /** Submit the signed-in identity's verdict, replacing their previous
   *  one (`prs.review.submit`). */
  submitReview(number: number, verdict: ReviewVerdict): Promise<PrReview>;
  /** The review gate as the server states it (`prs.review.summary`): the
   *  counts, the policy's requirement and the reasons a merge is blocked. */
  reviewSummary(number: number): Promise<ReviewSummary>;
  /** One page of the request's review threads, by id, beside the head tree
   *  of its current diff pair (`prs.threads.list`): a thread is outdated
   *  when its anchor's `head_tree` differs from that tree, a verdict the
   *  server never stores; closed and merged requests read like open ones.
   *  The page holds at most `limit` threads (default 50, ceiling 200), each
   *  with its NEWEST posts only (`posts_truncated` says whether the server
   *  cut any), and `next` names the cursor the following page starts at
   *  (`null` at the end); `after` resumes behind such a cursor. */
  listThreads({ number, limit, after }: { number: number; limit?: number; after?: number }): Promise<PrThreadsListResult>;
  /** One thread with every post it holds (`prs.threads.get`), whatever the
   *  list windowed; an unknown thread id is the typed 404. */
  getThread({ number, thread }: { number: number; thread: number }): Promise<PrThread>;
  /** Open a thread as the signed-in identity (`prs.threads.create`), on the
   *  given anchor or PR-level when it is `null`; the server trims the body
   *  and refuses an empty or oversize one, a request that is not open, and
   *  an anchor whose `head_tree` is not the current one or whose `path` is
   *  not one of the diff's changed paths -- writing nothing. */
  createThread({ number, body, anchor }: {
    number: number;
    body: string;
    anchor: ThreadAnchorInput | null;
  }): Promise<PrThread>;
  /** Append a reply to a thread as the signed-in identity
   *  (`prs.threads.reply`); the body follows the comment rule, a request
   *  that is not open is refused, and an unknown thread id is the typed
   *  404. Resolves with the stored thread, posts oldest first. */
  replyThread({ number, thread, body }: { number: number; thread: number; body: string }): Promise<PrThread>;
  /** Resolve a thread, or clear its resolution (`prs.threads.resolve`); the
   *  server records the signed-in identity and the time and answers the
   *  stored thread; a request that is not open is refused and an unknown
   *  thread id is the typed 404. Already in the target state, nothing
   *  changes and the stored resolver and time are kept. */
  resolveThread({ number, thread, resolved }: {
    number: number;
    thread: number;
    resolved: boolean;
  }): Promise<PrThread>;
  /** The merge gate previewed (`prs.mergeStatus`): the same checks
   *  `prs.merge` enforces, reported without writing anything. */
  getMergeStatus(number: number): Promise<MergeStatusResult>;
  /** The label catalog (`labels.list`), sorted by name. */
  listLabels(): Promise<LabelRecord[]>;
  /** Add one catalog label (`labels.create`); the name is canonicalised
   *  (lowercased) and the server refuses a duplicate or bad name/colour as
   *  INVALID_PARAMS carrying its own message. */
  createLabel(input: { name: string; color: string; description?: string }): Promise<LabelRecord>;
  /** Delete one catalog label (`labels.delete`); the server cascades every
   *  attachment in the same transaction. `true` when a catalog row held it. */
  deleteLabel(name: string): Promise<boolean>;
  /** The labels attached to one request (`prs.labels.list`), sorted by name. */
  listPrLabels(number: number): Promise<LabelRecord[]>;
  /** Many requests' labels in one read (`prs.labels.bulk`), for the merge
   *  request list: duplicates collapse and unknown numbers are skipped by
   *  the server; entries sort by number, with empty labels for a request
   *  that carries none. */
  listPrLabelsBulk(numbers: number[]): Promise<PrLabelEntry[]>;
  /** Replace the request's whole label set (`prs.labels.set`); every name
   *  must exist in the catalog. Resolves with the stored, sorted labels. */
  setPrLabels(number: number, labels: string[]): Promise<LabelRecord[]>;
  /** The milestone catalog (`milestones.list`), sorted by name. */
  listMilestones(): Promise<MilestoneRecord[]>;
  /** Add one catalog milestone (`milestones.create`); the name is
   *  canonicalised (lowercased) and the server refuses a duplicate or a bad
   *  name / title as INVALID_PARAMS carrying its own message. */
  createMilestone(input: {
    name: string;
    title: string;
    description?: string;
    due_us?: number | null;
  }): Promise<MilestoneRecord>;
  /** Change ONLY the given fields of one catalog milestone
   *  (`milestones.update`); `description` / `due_us` handed as `null` are
   *  cleared, absent members keep their stored value. An unknown milestone is
   *  the typed 404. */
  updateMilestone(name: string, patch: Omit<MilestoneUpdateParams, "name">): Promise<MilestoneRecord>;
  /** Delete one catalog milestone (`milestones.delete`); the server clears
   *  it on every request naming it in the same transaction and the answer
   *  says how many. An unknown milestone is the typed 404. */
  deleteMilestone(name: string): Promise<MilestoneDeleteResult>;
  /** Point one request at a milestone, or clear it (`prs.milestone.set`);
   *  the name must exist in the catalog. Resolves with the stored record,
   *  so the page adopts it instead of re-reading. */
  setPrMilestone(number: number, milestone: string | null): Promise<MergeRequestRecord>;
  /** Many requests' milestones in one read (`prs.milestone.bulk`), under the
   *  labels.bulk rules: duplicates collapse, unknown numbers are skipped by
   *  the server; entries sort by number, `null` for a request with none. */
  listPrMilestonesBulk(numbers: number[]): Promise<PrMilestoneEntry[]>;
  /** Assign one request, or unassign it (`prs.assignee.set`); the name must
   *  be a known user or `bootstrap`. Resolves with the stored record, so the
   *  page adopts it instead of re-reading. */
  setPrAssignee(number: number, assignee: string | null): Promise<MergeRequestRecord>;
  /** Replace the request's whole reviewer list (`prs.reviewers.set`); every
   *  name must be a known user or `bootstrap`, none the request's author, at
   *  most 10. Resolves with the stored record (the list sorted). */
  setPrReviewers(number: number, reviewers: string[]): Promise<MergeRequestRecord>;
  /** Many requests' assignees in one read (`prs.assignee.bulk`), under the
   *  labels.bulk rules; `null` for an unassigned request. */
  listPrAssigneesBulk(numbers: number[]): Promise<PrAssigneeEntry[]>;
  /** Many requests' reviewers in one read (`prs.reviewers.bulk`), under the
   *  labels.bulk rules; the stored list verbatim, empty = none. */
  listPrReviewersBulk(numbers: number[]): Promise<PrReviewersEntry[]>;
  /** Issues matching the filters (`issues.list`), sorted by number ascending;
   *  the server caps the answer and reports `truncated`. */
  listIssues(params?: { project?: string; state?: string }): Promise<IssuesListResult>;
  /** One issue with its labels and comments (`issues.get`). */
  getIssue(number: number): Promise<IssueDetailResult>;
  /** Open an issue as the signed-in identity (`issues.create`). */
  createIssue(input: { project: string; title: string; body: string }): Promise<IssueRecord>;
  /** Change only the given fields of one issue (`issues.update`). */
  updateIssue(number: number, patch: { title?: string; body?: string }): Promise<IssueRecord>;
  /** Close one issue (`issues.close`); closing a closed issue is a no-op. */
  closeIssue(number: number): Promise<IssueRecord>;
  /** Reopen one issue (`issues.reopen`); reopening an open issue is a no-op. */
  reopenIssue(number: number): Promise<IssueRecord>;
  /** Post a comment as the signed-in identity (`issues.comments.create`). */
  createIssueComment(number: number, body: string): Promise<IssueComment>;
  /** Replace the issue's whole label set (`issues.labels.set`); every name
   *  must exist in the catalog. Resolves with the stored, sorted labels. */
  setIssueLabels(number: number, labels: string[]): Promise<LabelRecord[]>;
  /** Server-wide search (`search.query`): every readable corpus matching
   *  the query, each capped at 50 by the server, in ONE call -- projects,
   *  merge requests, issues, labels, milestones, runs and (for an admin)
   *  users. `kinds` narrows the corpora; absent = all. A non-admin gets an
   *  empty `users` array with `users_searchable: false`, never a refusal. */
  search(query: string, kinds?: string[]): Promise<SearchResult>;
  /** One page of the server-side activity log (`activity.events`), newest
   *  first: the console's Activity feed in ONE call, instead of a fan-out
   *  over the list endpoints merged in the browser. `before` is the cursor
   *  the previous page's `next` named (only older events come back); an
   *  absent `limit` is the server's default page. `kinds` narrows the page
   *  to exact event-kind spellings and `actor` to one exact identity name
   *  (both filter before paging; absent / empty = every row). `next` is
   *  the cursor the older page starts at, `null` once nothing older
   *  matches. */
  activityEvents(params?: ActivityEventsParams): Promise<ActivityEventsResult>;
  /** One snapshot record by id (`snapshots.get`) -- the typed lookup the
   *  browse tree needs to resolve a snapshot's tree hash. */
  getSnapshot(params: SnapshotGetParams): Promise<SnapshotRecord>;
  /** Export one snapshot into a mirror scratch as a git commit
   *  (`snapshots.export`, write): the server serializes the snapshot into
   *  `<repo>.git` on `refs/heads/noa/<workspace>` and answers the commit sha
   *  and that ref. `repo` is a mirror job NAME -- the scratch directory is
   *  the only check, no catalog row is required; an unknown scratch or
   *  snapshot is the typed 404 carrying the server's own message. The
   *  snapshot record itself does not change, so the page re-reads nothing. */
  exportSnapshot(repo: string, id: string): Promise<SnapshotExportResult>;
  /** One name-sorted directory level of a tree (`tree.list`), optionally
   *  after walking a path; every segment must resolve to a tree entry. */
  listTree(params: TreeListParams): Promise<TreeListResult>;
  /** One blob's raw bytes base64-encoded (`blob.get`). The server refuses a
   *  blob over its own cap; the console applies its text cap on top. */
  getBlob(params: BlobGetParams): Promise<BlobGetResult>;
  /** The changed files of a pull request (`diff.pr`): the pair that was
   *  actually compared, named by `source`, never a guessed one. */
  diffPr(params: DiffPrParams): Promise<DiffPrResult>;
  /** The changed files between any two snapshots (`diff.snapshots`): the
   *  primitive a commit's own diff reuses (its first parent -- or the
   *  `noa_empty` sentinel for a root commit, which the server reads as the
   *  empty tree -- against the commit). Sorted by path. */
  diffSnapshots(params: DiffSnapshotsParams): Promise<DiffSnapshotsResult>;
  /** The line hunks of ONE file between two snapshots (`diff.file`): the
   *  pair `diffPr` named plus the path. `binary` and `truncated` each
   *  preclude hunks -- a bound is a verdict, never partial content -- and a
   *  gitlink on either side answers `binary`. `truncated` also covers a
   *  line diff that misses its deadline or cannot take one of the server's
   *  lane slots; a line COUNT alone never truncates. */
  diffFile(params: DiffFileParams): Promise<DiffFileResult>;
  listSnapshots(): Promise<SnapshotRecord[]>;
  listWorkspaces(): Promise<WorkspaceRecord[]>;
  listUsers(): Promise<UserRecord[]>;
  /** Mint a token for a new account (`users.create`, admin only); the raw
   *  token rides the answer ONCE -- the server keeps only its hash. The
   *  SAME name again rotates the token and re-applies the given role
   *  (`created: false`), so a rotation must always state the role. */
  createUser(input: { name: string; role: string }): Promise<UserCreateResult>;
  /** Delete an account (`users.delete`, admin only); the server cascades
   *  every record that named the user in the same transaction and the
   *  answer carries the five cascade counts. An unknown name is the typed 404. */
  deleteUser(name: string): Promise<UserDeleteResult>;
  /** Export the server's live state (`admin.export`, admin only) into a
   *  directory on the SERVER: the consistent database copy, one git bundle
   *  per mirror scratch, and `manifest.json`. Absent or blank `out` uses
   *  the server's `noa-backup` default (the REST route's own default). The
   *  export is a DEFERRED operation: the server answers an op handle at
   *  once (a synchronous copy would be cut off by the dispatch stall limit),
   *  and this call polls the built-in `op.status` until the op settles --
   *  resolving with the manifest plus the resolved `out` the REST body does
   *  not carry, or rejecting with the server's own export message. */
  exportBackup(out?: string): Promise<AdminExportResult>;
  /** Resolve the references a rendered body carries (`refs.resolve`) in
   *  ONE call for the whole batch: one answer per input, in the input's
   *  order, naming the issue AND the merge request stored under a number
   *  (the two are numbered independently, so `#7` may be either or both)
   *  and the known identity an `@name` mentions -- `null` where nothing is.
   *  The server refuses more than 100 refs and a number that is not the
   *  canonical spelling of a positive integer. */
  resolveRefs(refs: RefInput[]): Promise<RefResolution[]>;
  listRuns(repo: string): Promise<RunRecord[]>;
  /** A repo's branches and tags, derived from the shared ref namespace
   *  (`repos.refs.list`): branches default-first then alphabetical, tags
   *  alphabetical; a dangling branch tip carries `head_commit: null`. */
  listRepoRefs(params: RepoRefsParams): Promise<RepoRefsResult>;
  /** One page of a ref's reachable commit history (`repos.commits`), newest
   *  first. `ref` defaults to the repo's default branch; absent stays off
   *  the request so the server picks it. */
  listRepoCommits(params: RepoCommitsParams): Promise<RepoCommitsResult>;
  listMirrorJobs(): Promise<MirrorJobRecord[]>;
  /** Create or update one mirror job (`mirror.jobs.upsert`, write); the
   *  whole job record rides the call and the server validates it exactly as
   *  it validates the REST body (a bad name / remote_url / github_slug /
   *  branch list is INVALID_PARAMS naming it). Resolves with the saved job. */
  upsertMirrorJob(job: MirrorJobRecord): Promise<MirrorJobRecord>;
  /** Delete one mirror job (`mirror.jobs.delete`, admin only). `repo_kept`
   *  says the repository catalog row was kept because open merge requests
   *  still reference the name; an unknown name is the typed 404. */
  deleteMirrorJob(name: string): Promise<MirrorJobDeleteResult>;
  /** Trigger a mirror run (`mirror.run`, write): one job by name, or every
   *  enabled job when the name is absent. The answer is only `{ started }`
   *  -- the run is asynchronous, and an unknown job name still starts (the
   *  engine logs `unknown job` and returns, recording nothing). */
  runMirrorJob(job?: string): Promise<MirrorRunResult>;
  getGithubConfig(): Promise<{ configured: boolean }>;
  listGithubInstallations(): Promise<unknown[]>;
}

/** How long the console waits for a deferred backup export to settle: the
 *  copy plus one bundle per mirror scratch is seconds at family scale, and the
 *  server's op window is minutes -- this sits well inside it. */
export const BACKUP_EXPORT_DEADLINE_MS = 10 * 60_000;

const SERVER_KEY = "noa.server_base_url";
const TOKEN_KEY = "noa.server_token";

/** Only a plausible absolute URL is accepted from storage/env: an `||`
 *  chain would happily pass the literal string "undefined" (stale
 *  localStorage or an unset env var materialized into the bundle) and
 *  a request to `undefined/api/...` then resolves against the page origin. */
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

// ── the RPC transport ─────────────────────────────────────────

/** The path the WebSocket upgrade and the HTTP POST fallback share
 *  (`server::rpc::RPC_PATH`). */
const RPC_PATH = "/api/rpc";

/** The fleet's JSON-RPC error codes, as far as the console distinguishes
 *  them (plana `jsonrpc::error_codes`): -32005 is every auth refusal (a
 *  rejected credential, a role the method does not admit), -32603 the
 *  internal error. The rest are told apart by `data.http_status`. */
const AUTH_ERROR = -32005;
const INTERNAL_ERROR = -32603;

/** The slice of the PLANA RPC client the gateway drives: the client's public
 *  surface narrowed to what the transport uses, so a test can stand a
 *  recording fake in for the real dialer (`setRpcClientFactory`). */
export interface RpcClientLike {
  readonly state: ConnectionState;
  readonly transportTier: string;
  readonly latencyMs: number | null;
  call<T>(method: string, params?: unknown): Promise<T>;
  connect(): void;
  disconnect(): Promise<void>;
  on(event: "state", handler: (event: ConnectionStateEvent) => void): () => void;
}

/** Builds the client a gateway binds per (baseUrl, token). The default dials
 *  for real; a test installs a recording fake instead. */
export type RpcClientFactory = (opts: RpcClientOpts) => RpcClientLike;

let rpcClientFactory: RpcClientFactory = (opts) => new RpcClient(opts);

/** Install the client factory; returns the previous one so a test restores it. */
export function setRpcClientFactory(factory: RpcClientFactory): RpcClientFactory {
  const previous = rpcClientFactory;
  rpcClientFactory = factory;
  return previous;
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

export interface FailureVerdict {
  message: string;
  kind: ErrorKind;
  status: number;
  conflicts?: string[];
}

/** Read anything a call threw as the console's one error verdict. A JSON-RPC
 *  error object is mapped by `data.http_status` first (401 → unauthorized,
 *  403 → forbidden, 404 → notFound, 5xx → server), then by its code: an auth
 *  refusal without a status is the guard's (forbidden), an internal error is
 *  the server's, everything else — unknown method, rate limit, a 400/409/422
 *  — is a refusal the copy cannot name, so it stays `unknown` with the
 *  server's own message. The client's transport failures read as network
 *  faults, except its `HTTP <status>` verdicts for a non-2xx POST. */
export function classifyFailure(caught: unknown): FailureVerdict {
  const error = asRpcError(caught);
  if (!error) {
    return { message: caught instanceof Error ? caught.message : String(caught), kind: "unknown", status: 0 };
  }
  const data = asRecord(error.data);
  const status = typeof data?.http_status === "number" ? data.http_status : 0;
  const conflicts = Array.isArray(data?.conflicts)
    ? data.conflicts.filter((path): path is string => typeof path === "string")
    : undefined;
  if (error.kind === "transport" || error.kind === "timeout") {
    const http = /^HTTP (\d{3})$/.exec(error.message);
    if (!http) return { message: error.message, kind: "network", status: 0 };
    const code = Number(http[1]);
    return { message: error.message, kind: kindForStatus(code), status: code };
  }
  // The client's own HTTP-401 lane: a code-less `forbidden` ("unauthorized"),
  // raised after it fired onAuthLost for the same response.
  const unauthenticated = status === 401 || (error.kind === "forbidden" && error.code === undefined);
  let kind: ErrorKind;
  if (unauthenticated) kind = "unauthorized";
  else if (status === 403 || error.kind === "forbidden" || error.code === AUTH_ERROR) kind = "forbidden";
  else if (status === 404) kind = "notFound";
  else if (status >= 500 || error.code === INTERNAL_ERROR) kind = "server";
  else kind = "unknown";
  return { message: error.message, kind, status: unauthenticated && status === 0 ? 401 : status, conflicts };
}

/** The client's error class — or another copy of it: a desktop shell that
 *  bundles its own yields a different class with the same shape. */
function asRpcError(caught: unknown): RpcError | null {
  if (caught instanceof RpcError) return caught;
  if (typeof caught === "object" && caught !== null && (caught as { name?: unknown }).name === "RpcError") {
    return caught as RpcError;
  }
  return null;
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : null;
}

/** Unwrap a list envelope (`{ repos: [...] }`, `{ users: [...] }`): the RPC
 *  result is the REST body verbatim, and pages never see the envelope. */
function envelope<T>(body: unknown, key: string): T[] {
  const rows = asRecord(body)?.[key];
  return Array.isArray(rows) ? (rows as T[]) : [];
}

/** Named params without their absent members: `undefined` / `null` / `""`
 *  and an empty array all mean "no filter" -- the REST twin's empty query
 *  string, and the server's `Option<String>` fields read a missing member
 *  as None the same way. */
function prune(params: Record<string, unknown>): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(params)) {
    if (value === undefined || value === null || value === "") continue;
    if (Array.isArray(value) && value.length === 0) continue;
    out[key] = value;
  }
  return out;
}

/** A NoaGateway over the PLANA RPC client, plus the lifecycle the session
 *  store drives: the client is built per (baseUrl, token) and rebound when
 *  the credential changes. */
export interface RpcGateway extends NoaGateway {
  /** The live client, or null before the first bind / after `disconnect`. */
  client(): RpcClientLike | null;
  /** Drop the current client (its socket authenticated as the previous
   *  credential) and dial a fresh one for `baseUrl` / `getToken`. */
  rebind(baseUrl: string, getToken?: () => string | null): RpcClientLike;
  /** The client for the stored server config: bound on first use, and
   *  re-bound whenever the stored address changed underneath (Settings →
   *  Apply) or the installed factory was replaced (the tests' seam). */
  ensureClient(): RpcClientLike;
  /** Connection lifecycle of whichever client is bound; stable across rebinds. */
  onState(handler: (event: ConnectionStateEvent) => void): () => void;
  /** Drop the client — its socket and its recovery ladder — leaving storage alone. */
  disconnect(): Promise<void>;
}

/** Build a gateway over one RPC client per (baseUrl, token). Without a base
 *  the gateway follows the STORED server config (`gateway`, the instance the
 *  app reads); the session store rebinds that one when the config changes. */
export function createRpcGateway(baseUrl?: string, getToken: () => string | null = storedToken): RpcGateway {
  let client: RpcClientLike | null = null;
  let boundTo: string | null = null;
  let boundBy: RpcClientFactory | null = null;
  let detachClient: (() => void)[] = [];
  const stateHandlers = new Set<(event: ConnectionStateEvent) => void>();
  /** Bumped by every auth loss the client itself reports (its `onAuthLost`,
   *  fired on the HTTP-401 lane before the call rejects). A call that then
   *  fails with a 401-mapped error fires the hook only when the count did
   *  not move since the call started: otherwise the client already fired it,
   *  for that very failure. */
  let authLostSeq = 0;
  /** Bumped by every bind: a client a later rebind replaced is STALE — an
   *  HTTP request it had in flight can still land a 401 after the new
   *  credential was accepted, and that verdict belongs to a session that no
   *  longer exists. Both auth-loss paths check it before touching the hook. */
  let generation = 0;

  function release(): void {
    const previous = client;
    if (!previous) return;
    client = null;
    boundTo = null;
    boundBy = null;
    for (const detach of detachClient) detach();
    detachClient = [];
    previous.disconnect().catch(() => undefined);
  }

  function bind(url: string, token: () => string | null = getToken): RpcClientLike {
    release();
    const boundGeneration = ++generation;
    const dialled = rpcClientFactory({
      baseUrl: url,
      rpcPath: RPC_PATH,
      getToken: token,
      // The WebSocket tier dials with a one-time ticket instead of the
      // bearer in the URL (L14663); `VITE_NOA_RPC_TICKETS=0` at build time
      // restores the client's default carriage (`?token=`) — the rollback
      // lever, kept as a build flag so the console bundle is the only thing
      // that has to change. The server accepts both for as long as the flag
      // exists.
      transport: ticketsEnabled()
        ? createTicketTransport(url, token)
        : undefined,
      // Ticket mode moves the credential out of EVERY URL that leaves the
      // browser. The client (plana-rpc-client 0.2.0) builds its push-tier
      // URLs with `?token=<bearer>` itself — WebSocket AND SSE — and hands
      // them to the transport; the ticket transport is where both are
      // stopped: it dials WS with a one-time ticket instead, and never
      // dials SSE at all (noa has no /events route; the request would only
      // 404, but it would still leave with the bearer in the URL). The
      // poll tier always carried the Bearer in a header. (`wsAuth: "header"`
      // exists in the client's source but not in the published 0.2.0, so the
      // transport is the seam that can close this today.)
      // The default pins localhost to the HTTP-only tier; the console wants
      // the push lane there too (the client's `local` auto-detection).
      local: false,
      onAuthLost: () => {
        if (boundGeneration !== generation) return;
        authLostSeq += 1;
        onUnauthorized();
      },
    });
    client = dialled;
    boundTo = url;
    boundBy = rpcClientFactory;
    detachClient = [dialled.on("state", (event) => stateHandlers.forEach((handler) => handler(event)))];
    dialled.connect();
    return dialled;
  }

  function ensureClient(): RpcClientLike {
    const followsStorage = baseUrl === undefined;
    if (client && boundBy === rpcClientFactory && (!followsStorage || boundTo === serverBaseUrl())) return client;
    // No credential, no dial: a logged-out console must not resurrect a
    // tokenless client (which would only collect 401s). The refusal is local,
    // so it does not trip the hook — that is for the server's verdicts.
    if (!getToken()) {
      throw new GatewayError("no access token configured", "unauthorized", 401);
    }
    return bind(baseUrl ?? serverBaseUrl(), getToken);
  }

  function translate(caught: unknown, method: string, authLostAtStart: number, caller: RpcClientLike): GatewayError {
    if (caught instanceof GatewayError) return caught;
    const verdict = classifyFailure(caught);
    // The hook fires for the client that is STILL bound — a call that was in
    // flight on a client a rebind replaced speaks for a dead session.
    if (verdict.kind === "unauthorized" && authLostSeq === authLostAtStart && client === caller) onUnauthorized();
    return new GatewayError(verdict.message || `${method} failed`, verdict.kind, verdict.status, verdict.conflicts);
  }

  async function invoke<T>(method: string, params: unknown): Promise<T> {
    const active = ensureClient();
    const authLostAtStart = authLostSeq;
    try {
      return await active.call<T>(method, params);
    } catch (caught) {
      throw translate(caught, method, authLostAtStart, active);
    }
  }

  /** One op's outcome as `op.status` answers it: `pending` until the worker
   *  settles, then exactly one of `result` / `error`. */
  interface OpOutcomeLike {
    op_id?: string;
    status?: string;
    result?: unknown;
    error?: { code?: number; message?: string; data?: Record<string, unknown> };
  }

  function opOutcome(value: unknown): OpOutcomeLike {
    return value !== null && typeof value === "object" ? (value as OpOutcomeLike) : {};
  }

  function sleep(ms: number): Promise<void> {
    return new Promise((resolve) => setTimeout(resolve, ms));
  }

  /** Call a method whose handler DEFERS its work: the dispatch answers an op
   *  handle `{ op_id, expires_in }` at once, and the real outcome settles
   *  later. Collected through the built-in `op.status`, which every transport
   *  speaks like any call -- no op channel needed. A settled failure is
   *  rethrown as the GatewayError the caller's handler already expects (the
   *  server's own message, the `data.http_status`), so a deferred method's
   *  refusals read exactly like a synchronous method's. */
  async function awaitDeferred<T>(
    method: string,
    params: unknown,
    deadlineMs: number,
    pollMs = 500,
  ): Promise<T> {
    const accepted = opOutcome(await invoke<unknown>(method, params));
    const opId = accepted.op_id;
    if (typeof opId !== "string" || opId === "") {
      throw new GatewayError(`${method} answered no op handle`, "unknown", 0);
    }
    const deadline = Date.now() + deadlineMs;
    for (;;) {
      // The first read is immediate: a small export may already have
      // settled, and there is no reason to make it wait a poll interval.
      const outcome = opOutcome(await invoke<unknown>("op.status", { op_id: opId }));
      if (outcome.status === "completed") return outcome.result as T;
      if (outcome.status === "failed") {
        const error = outcome.error;
        const data = error?.data ?? {};
        const status = typeof data["http_status"] === "number" ? data["http_status"] : 0;
        throw new GatewayError(
          error?.message || `${method} failed`,
          status === 404 ? "notFound" : status === 403 ? "forbidden" : "server",
          status,
        );
      }
      if (Date.now() >= deadline) {
        // The worker is never killed: the export may still finish on the
        // server after this deadline, so the copy must say so.
        throw new GatewayError(
          `${method} did not settle in time — the export may still finish on the server`,
          "server",
          0,
        );
      }
      await sleep(pollMs);
    }
  }

  return {
    client: () => client,
    rebind: bind,
    ensureClient,
    onState: (handler) => {
      stateHandlers.add(handler);
      return () => stateHandlers.delete(handler);
    },
    disconnect: async () => {
      release();
    },

    // ── the method table (server::rpc::METHOD_TABLE) ──
    probe: async () => {
      await invoke<unknown>("system.health", {});
    },
    me: () => invoke<MeResult>("me", {}),
    listProjects: async () => envelope<ProjectRecord>(await invoke<unknown>("repos.list", {}), "repos"),
    getProject: (name) => invoke<ProjectRecord>("repos.get", { name } satisfies RepoNameParams),
    registerProject: (input) =>
      // `initialize_empty: true` selects the server's create-only lane: a name
      // that already exists answers 409 instead of the legacy upsert silently
      // rewriting the existing project's default branch and description.
      invoke<ProjectRecord>("repos.register", { ...input, initialize_empty: true } satisfies RegisterRepoBody),
    deleteProject: (name) => invoke<RepoDeleteResult>("repos.delete", { name } satisfies RepoNameParams),
    // limit/offset stay unset: the server's ListPrsParams defaults them.
    listMergeRequests: (params = {}) =>
      invoke<MergeRequestRecord[]>(
        "prs.list",
        prune({
          repo: params.repo,
          base: params.base,
          state: params.state,
          milestone: params.milestone,
          assignee: params.assignee,
          reviewer: params.reviewer,
        } satisfies Pick<
          ListPrsParams,
          "repo" | "base" | "state" | "milestone" | "assignee" | "reviewer"
        >),
      ),
    getMergeRequest: (number) => invoke<MergeRequestRecord>("prs.get", { number } satisfies PrNumberParams),
    createMergeRequest: (input) => invoke<MergeRequestRecord>("prs.create", input satisfies CreatePrBody),
    mergeMergeRequest: (number, squash) =>
      invoke<MergeRequestRecord>("prs.merge", { number, squash } satisfies MergePrParams),
    closeMergeRequest: (number) => invoke<MergeRequestRecord>("prs.close", { number } satisfies PrNumberParams),
    updateMergeRequest: (number, patch) => {
      const request: PrUpdateParams = { number };
      if (patch.title !== undefined) request.title = patch.title;
      if (patch.body !== undefined) request.body = patch.body;
      return invoke<MergeRequestRecord>("prs.update", request);
    },
    listComments: async (number) =>
      envelope<PrComment>(
        await invoke<unknown>("prs.comments.list", { number } satisfies PrNumberParams),
        "comments",
      ),
    createComment: (number, body) =>
      invoke<PrComment>("prs.comments.create", { number, body } satisfies PrCommentCreateParams),
    listReviews: async (number) =>
      envelope<PrReview>(
        await invoke<unknown>("prs.reviews.list", { number } satisfies PrNumberParams),
        "reviews",
      ),
    submitReview: (number, verdict) =>
      invoke<PrReview>("prs.review.submit", { number, verdict } satisfies PrReviewSubmitParams),
    reviewSummary: (number) => invoke<ReviewSummary>("prs.review.summary", { number } satisfies PrNumberParams),
    // An absent limit is the server's default page and an absent cursor the
    // request's first thread: neither member rides.
    listThreads: ({ number, limit, after }) =>
      invoke<PrThreadsListResult>("prs.threads.list", prune({ number, limit, after } satisfies PrThreadsListParams)),
    getThread: ({ number, thread }) =>
      invoke<PrThread>("prs.threads.get", { number, thread } satisfies PrThreadGetParams),
    // The thread params ride exactly as the wire takes them -- no renames,
    // nothing pruned: `anchor: null` IS the PR-level spelling (the server
    // reads null and absent alike), so the page states which it means.
    createThread: ({ number, body, anchor }) =>
      invoke<PrThread>("prs.threads.create", { number, body, anchor } satisfies PrThreadCreateParams),
    replyThread: ({ number, thread, body }) =>
      invoke<PrThread>("prs.threads.reply", { number, thread, body } satisfies PrThreadReplyParams),
    resolveThread: ({ number, thread, resolved }) =>
      invoke<PrThread>("prs.threads.resolve", { number, thread, resolved } satisfies PrThreadResolveParams),
    getMergeStatus: (number) =>
      invoke<MergeStatusResult>("prs.mergeStatus", { number } satisfies PrNumberParams),
    listLabels: async () => {
      const result = await invoke<LabelsListResult>("labels.list", {});
      return result?.labels ?? [];
    },
    createLabel: (input) => {
      const request: LabelCreateParams = { name: input.name, color: input.color };
      if (input.description) request.description = input.description;
      return invoke<LabelRecord>("labels.create", request);
    },
    deleteLabel: async (name) => {
      const result = await invoke<LabelDeleteResult>(
        "labels.delete",
        { name } satisfies LabelDeleteParams,
      );
      return result?.deleted === true;
    },
    listPrLabels: async (number) => {
      const result = await invoke<LabelsListResult>("prs.labels.list", {
        number,
      } satisfies PrNumberParams);
      return result?.labels ?? [];
    },
    listPrLabelsBulk: async (numbers) => {
      const result = await invoke<PrLabelsBulkResult>("prs.labels.bulk", {
        numbers,
      } satisfies PrLabelsBulkParams);
      return result?.entries ?? [];
    },
    setPrLabels: async (number, labels) => {
      const result = await invoke<PrLabelsSetResult>("prs.labels.set", {
        number,
        labels,
      } satisfies PrLabelsSetParams);
      return result?.labels ?? [];
    },
    listMilestones: async () => {
      const result = await invoke<MilestonesListResult>("milestones.list", {});
      return result?.milestones ?? [];
    },
    createMilestone: (input) => {
      // Only the given members ride the request: an absent description or due
      // date must read as "none", never as a null the server would have to
      // tell apart.
      const request: MilestoneCreateParams = { name: input.name, title: input.title };
      if (input.description) request.description = input.description;
      if (input.due_us !== undefined && input.due_us !== null) request.due_us = input.due_us;
      return invoke<MilestoneRecord>("milestones.create", request);
    },
    updateMilestone: (name, patch) => {
      // NOT pruned: here an explicit null is the "clear" signal and must
      // reach the server; only undefined members (keep) stay off.
      const request: MilestoneUpdateParams = { name };
      if (patch.title !== undefined && patch.title !== null) request.title = patch.title;
      if (patch.description !== undefined) request.description = patch.description;
      if (patch.due_us !== undefined) request.due_us = patch.due_us;
      if (patch.state !== undefined && patch.state !== null) request.state = patch.state;
      return invoke<MilestoneRecord>("milestones.update", request);
    },
    deleteMilestone: (name) =>
      invoke<MilestoneDeleteResult>("milestones.delete", { name } satisfies MilestoneDeleteParams),
    setPrMilestone: (number, milestone) =>
      // null is sent explicitly: the server reads null and absent alike.
      invoke<MergeRequestRecord>("prs.milestone.set", { number, milestone } satisfies PrMilestoneSetParams),
    listPrMilestonesBulk: async (numbers) => {
      const result = await invoke<PrMilestoneBulkResult>("prs.milestone.bulk", {
        numbers,
      } satisfies PrMilestoneBulkParams);
      return result?.entries ?? [];
    },
    setPrAssignee: (number, assignee) =>
      // null is sent explicitly: the server reads null and absent alike.
      invoke<MergeRequestRecord>("prs.assignee.set", { number, assignee } satisfies PrAssigneeSetParams),
    setPrReviewers: (number, reviewers) =>
      invoke<MergeRequestRecord>("prs.reviewers.set", {
        number,
        reviewers,
      } satisfies PrReviewersSetParams),
    listPrAssigneesBulk: async (numbers) => {
      const result = await invoke<PrAssigneeBulkResult>("prs.assignee.bulk", {
        numbers,
      } satisfies PrPeopleBulkParams);
      return result?.entries ?? [];
    },
    listPrReviewersBulk: async (numbers) => {
      const result = await invoke<PrReviewersBulkResult>("prs.reviewers.bulk", {
        numbers,
      } satisfies PrPeopleBulkParams);
      return result?.entries ?? [];
    },
    listIssues: (params = {}) => {
      const request: IssuesListParams = {};
      if (params.project !== undefined && params.project.trim() !== "") {
        request.project = params.project;
      }
      if (params.state !== undefined && params.state !== "" && params.state !== "all") {
        request.state = params.state;
      }
      return invoke<IssuesListResult>("issues.list", request);
    },
    getIssue: (number) =>
      invoke<IssueDetailResult>("issues.get", { number } satisfies IssueNumberParams),
    createIssue: (input) => invoke<IssueRecord>("issues.create", input satisfies IssueCreateParams),
    updateIssue: (number, patch) => {
      const request: IssueUpdateParams = { number };
      if (patch.title !== undefined) request.title = patch.title;
      if (patch.body !== undefined) request.body = patch.body;
      return invoke<IssueRecord>("issues.update", request);
    },
    closeIssue: (number) =>
      invoke<IssueRecord>("issues.close", { number } satisfies IssueNumberParams),
    reopenIssue: (number) =>
      invoke<IssueRecord>("issues.reopen", { number } satisfies IssueNumberParams),
    createIssueComment: (number, body) =>
      invoke<IssueComment>("issues.comments.create", {
        number,
        body,
      } satisfies IssueCommentCreateParams),
    setIssueLabels: async (number, labels) => {
      const result = await invoke<IssueLabelsSetResult>("issues.labels.set", {
        number,
        labels,
      } satisfies IssueLabelsSetParams);
      return result?.labels ?? [];
    },
    search: (query, kinds) => {
      const request: SearchQueryParams = { q: query };
      // Only a real selection rides the request: absent and empty both mean
      // "every corpus" on the server, so the page never sends an empty list.
      if (kinds && kinds.length > 0) request.kinds = kinds;
      return invoke<SearchResult>("search.query", request);
    },
    // Absent members are pruned: the server reads a missing limit as its
    // default page, a missing cursor as "the newest", and an absent (or
    // empty, pruned) kinds / actor as "no filter".
    activityEvents: (params = {}) =>
      invoke<ActivityEventsResult>("activity.events", prune(params satisfies ActivityEventsParams)),
    getSnapshot: (params) => invoke<SnapshotRecord>("snapshots.get", params satisfies SnapshotGetParams),
    // Both members always ride whole: `repo` names the mirror scratch the
    // export writes into and `id` the snapshot to serialize.
    exportSnapshot: (repo, id) =>
      invoke<SnapshotExportResult>("snapshots.export", { repo, id } satisfies SnapshotExportParams),
    // An absent or empty path lists the root: the server reads a missing
    // member as None, and prune keeps "" out of the request instead.
    listTree: (params) =>
      invoke<TreeListResult>("tree.list", prune({ hash: params.hash, path: params.path } satisfies TreeListParams)),
    getBlob: (params) => invoke<BlobGetResult>("blob.get", params satisfies BlobGetParams),
    diffPr: (params) => invoke<DiffPrResult>("diff.pr", params satisfies DiffPrParams),
    diffSnapshots: (params) =>
      invoke<DiffSnapshotsResult>("diff.snapshots", params satisfies DiffSnapshotsParams),
    diffFile: (params) => invoke<DiffFileResult>("diff.file", params satisfies DiffFileParams),
    listSnapshots: () => invoke<SnapshotRecord[]>("snapshots.list", {}),
    listWorkspaces: () => invoke<WorkspaceRecord[]>("workspaces.list", {}),
    listUsers: async () => envelope<UserRecord>(await invoke<unknown>("users.list", {}), "users"),
    // Both members always ride (no pruning): the server re-applies the
    // role on a rotation, so a create without one is refused rather than
    // silently defaulted.
    createUser: (input) =>
      invoke<UserCreateResult>("users.create", { name: input.name, role: input.role } satisfies UserCreateParams),
    deleteUser: (name) => invoke<UserDeleteResult>("users.delete", { name } satisfies UserDeleteParams),
    // An absent or blank out lands in the server's default `noa-backup`:
    // the member is pruned rather than sent blank, and a value rides
    // trimmed (the server trims too). The server DEFERS the export (its
    // dispatch answers an op handle); the outcome is collected through the
    // built-in `op.status`, which every transport speaks like any call.
    exportBackup: (out) => {
      const trimmed = out?.trim() ?? "";
      return awaitDeferred<AdminExportResult>(
        "admin.export",
        trimmed ? ({ out: trimmed } satisfies AdminExportParams) : {},
        BACKUP_EXPORT_DEADLINE_MS,
      );
    },
    // The batch rides whole (no pruning): one call per body, every ref it
    // carries, and the answer is the server's one-entry-per-input array.
    resolveRefs: async (refs) => {
      const result = await invoke<RefsResolveResult>("refs.resolve", { refs } satisfies RefsResolveParams);
      return result?.refs ?? [];
    },
    listRuns: (repo) => invoke<RunRecord[]>("runs.list", { repo } satisfies RunsListParams),
    listRepoRefs: (params) =>
      invoke<RepoRefsResult>("repos.refs.list", { repo: params.repo } satisfies RepoRefsParams),
    listRepoCommits: (params) => {
      const request: RepoCommitsParams = { repo: params.repo };
      if (params.ref) request.ref = params.ref;
      if (params.limit !== undefined && params.limit !== null) request.limit = params.limit;
      return invoke<RepoCommitsResult>("repos.commits", request);
    },
    listMirrorJobs: () => invoke<MirrorJobRecord[]>("mirror.jobs.list", {}),
    upsertMirrorJob: (job) =>
      invoke<MirrorJobRecord>("mirror.jobs.upsert", { job } satisfies MirrorJobUpsertParams),
    deleteMirrorJob: (name) =>
      invoke<MirrorJobDeleteResult>("mirror.jobs.delete", {
        name,
      } satisfies MirrorJobDeleteParams),
    // An absent (or empty) job name is pruned: the member's absence is the
    // "run every enabled job" signal the server reads as None.
    runMirrorJob: (job) =>
      invoke<MirrorRunResult>("mirror.run", prune({ job } satisfies MirrorRunParams)),
    getGithubConfig: () => invoke<{ configured: boolean }>("github.config", {}),
    listGithubInstallations: async () => {
      // GitHub's own installation payload; the REST adapter tolerated a
      // single object here, and so does this one.
      const body = await invoke<unknown>("github.installations", {});
      return Array.isArray(body) ? body : [body];
    },
  };
}

/** The one gateway instance the app reads: bound to the stored server config
 *  on first use, rebound by the session store when that config changes. */
export const gateway: RpcGateway = createRpcGateway();

function storedToken(): string | null {
  const token = serverToken();
  return token.length > 0 ? token : null;
}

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
