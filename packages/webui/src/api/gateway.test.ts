import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { RpcError } from "@celestia-island/plana-rpc-client";

import type { PrThread, PrThreadSummary } from "@/bindings";

import {
  createRpcGateway,
  gateway,
  setRpcClientFactory,
  setServerConfig,
  setUnauthorizedHandler,
  withUnauthorizedSuppressed,
} from "./gateway";
import { GatewayError } from "./types";
import {
  FakeRpcHub,
  canned,
  guardRefusal,
  internalRefusal,
  statusRefusal,
  unauthorizedLane,
} from "@/test/rpcFake";

// The RPC adapter, pinned on its own: every NoaGateway call against the
// METHOD names and named params the server table declares (server::rpc), the
// envelope unwraps the pages rely on, the error mapping per JSON-RPC code,
// the 401 hook firing exactly once per failure, and the client lifecycle the
// session store drives (rebind / follow / disconnect).

const MR = { number: 7, repo: "demo", title: "Add feature", body: "body", state: "open", base: "main", head: "work", base_snapshot: "abc", author: "ada", created_at: 1_700_000_000 };
const USER = { name: "u", role: "reader", created_us: 1 };
const MIRROR_JOB = {
  name: "pilot",
  remote_url: "https://github.com/celestia-island/noa.git",
  github_slug: "celestia-island/noa",
  branches: ["master"],
  tags: false,
  pr_heads: false,
  backflow: false,
  canary_push: false,
  enabled: true,
};
// The head tree `prs.threads.list` answers, and an inline anchor minted on
// it (the server refuses a create whose anchor names any other tree).
const HEAD_TREE = "tree-head";
const ANCHOR = { path: "src/a.ts", old_line: null, new_line: 12, head_tree: HEAD_TREE };

describe("rpc gateway adapter", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "secret");
  });

  afterEach(() => {
    void gateway.disconnect();
  });

  it("sends each gateway call to its method with the named params the server parses", async () => {
    // The one deferred method in the sweep: admin.export answers an op
    // handle and op.status settles it at once, so the sweep never waits.
    let ops = 0;
    hub.respond = (call) => {
      if (call.method === "admin.export") {
        ops += 1;
        return { op_id: "op-" + ops, expires_in: 1800 };
      }
      if (call.method === "op.status") {
        const opId = (call.params as { op_id: string }).op_id;
        return { op_id: opId, status: "completed", method: "admin.export", result: {} };
      }
      return null;
    };
    const rpc = createRpcGateway("http://noa.test");
    await rpc.probe();
    await rpc.listProjects();
    await rpc.getProject("demo");
    await rpc.registerProject({ name: "new", description: "d" });
    await rpc.deleteProject("demo");
    await rpc.listMergeRequests();
    await rpc.listMergeRequests({ repo: "demo", state: "open" });
    await rpc.getMergeRequest(7);
    await rpc.createMergeRequest({ title: "t", body: "b", base: "main", head: "work", author: "ada", repo: "demo" });
    await rpc.mergeMergeRequest(7, true);
    await rpc.closeMergeRequest(7);
    await rpc.updateMergeRequest(7, { title: "t2", body: "b2" });
    await rpc.updateMergeRequest(7, { body: "b3" });
    await rpc.listSnapshots();
    await rpc.listWorkspaces();
    await rpc.listUsers();
    await rpc.createUser({ name: "dana", role: "reader" });
    await rpc.deleteUser("dana");
    await rpc.exportBackup();
    await rpc.exportBackup("/srv/noa-backup");
    await rpc.exportBackup("   ");
    await rpc.listRuns("demo");
    await rpc.listMirrorJobs();
    await rpc.upsertMirrorJob(MIRROR_JOB);
    await rpc.deleteMirrorJob("pilot");
    await rpc.runMirrorJob("pilot");
    await rpc.runMirrorJob();
    await rpc.getGithubConfig();
    await rpc.listGithubInstallations();
    await rpc.me();
    await rpc.getSnapshot({ id: "noa_snap1" });
    await rpc.exportSnapshot("pilot", "noa_snap1");
    // The root listing carries no path member at all (the server reads an
    // absent member and an empty string alike as the root, so the member is
    // pruned rather than sent empty).
    await rpc.listTree({ hash: "tree-1" });
    await rpc.listTree({ hash: "tree-1", path: "" });
    await rpc.listTree({ hash: "tree-1", path: "src" });
    await rpc.getBlob({ hash: "blob-1" });
    await rpc.diffPr({ number: 7 });
    await rpc.diffSnapshots({ base: "noa_a", head: "noa_b" });
    await rpc.diffFile({ base: "noa_a", head: "noa_b", path: "src/a.ts" });
    await rpc.listComments(7);
    await rpc.createComment(7, "looks good");
    await rpc.listReviews(7);
    await rpc.submitReview(7, "changes_requested");
    await rpc.reviewSummary(7);
    await rpc.listThreads({ number: 7 });
    await rpc.listThreads({ number: 7, limit: 20, after: 2 });
    await rpc.getThread({ number: 7, thread: 1 });
    await rpc.createThread({ number: 7, body: "nit: name this", anchor: ANCHOR });
    await rpc.createThread({ number: 7, body: "PR-level note", anchor: null });
    await rpc.replyThread({ number: 7, thread: 1, body: "agreed" });
    await rpc.resolveThread({ number: 7, thread: 1, resolved: true });
    await rpc.getMergeStatus(7);
    await rpc.listRepoRefs({ repo: "demo" });
    await rpc.listRepoCommits({ repo: "demo" });
    await rpc.listRepoCommits({ repo: "demo", ref: "feature/x", limit: 5 });
    await rpc.listLabels();
    await rpc.createLabel({ name: "bug", color: "#dc2626", description: "Something broke" });
    await rpc.createLabel({ name: "docs", color: "#059669" });
    await rpc.deleteLabel("bug");
    await rpc.listPrLabels(7);
    await rpc.listPrLabelsBulk([7, 9]);
    await rpc.setPrLabels(7, ["bug", "docs"]);
    await rpc.listIssues({ project: "demo", state: "open" });
    await rpc.listIssues({ project: "", state: "all" });
    await rpc.getIssue(7);
    await rpc.createIssue({ project: "demo", title: "t", body: "b" });
    await rpc.updateIssue(7, { title: "t2", body: "b2" });
    await rpc.updateIssue(7, { title: "t3" });
    await rpc.closeIssue(7);
    await rpc.reopenIssue(7);
    await rpc.createIssueComment(7, "hi");
    await rpc.setIssueLabels(7, ["bug"]);
    await rpc.search("needle");
    await rpc.search("needle", []);
    await rpc.search("needle", ["projects", "runs"]);
    await rpc.activityEvents();
    await rpc.activityEvents({ before: "0:60" });
    await rpc.activityEvents({ limit: 20, before: "0:60" });
    await rpc.activityEvents({ kinds: ["label.created", "user.created"], actor: "ada" });
    await rpc.activityEvents({ kinds: [], actor: "" });
    await rpc.resolveRefs([{ kind: "number", value: "7" }, { kind: "user", value: "ada" }]);
    expect(hub.latest.calls).toEqual([
      { method: "system.health", params: {} },
      { method: "repos.list", params: {} },
      { method: "repos.get", params: { name: "demo" } },
      // The create-only lane: the server's RegisterRepoBody carries the flag top level.
      { method: "repos.register", params: { name: "new", description: "d", initialize_empty: true } },
      { method: "repos.delete", params: { name: "demo" } },
      // No filters means no members (an empty string is not a filter either).
      { method: "prs.list", params: {} },
      { method: "prs.list", params: { repo: "demo", state: "open" } },
      { method: "prs.get", params: { number: 7 } },
      { method: "prs.create", params: { title: "t", body: "b", base: "main", head: "work", author: "ada", repo: "demo" } },
      { method: "prs.merge", params: { number: 7, squash: true } },
      { method: "prs.close", params: { number: 7 } },
      // The edit carries only the members it was given: prs.update keeps an
      // absent field, so a title-only edit never sends body.
      { method: "prs.update", params: { number: 7, title: "t2", body: "b2" } },
      { method: "prs.update", params: { number: 7, body: "b3" } },
      { method: "snapshots.list", params: {} },
      { method: "workspaces.list", params: {} },
      { method: "users.list", params: {} },
      // Both members always ride the account writes: a rotation re-applies
      // the role, so the gateway never prunes it.
      { method: "users.create", params: { name: "dana", role: "reader" } },
      { method: "users.delete", params: { name: "dana" } },
      // Absent and blank out mean the server's noa-backup default: the
      // member is pruned; a real path rides trimmed.
      // Deferred: each export is followed by its op.status collection.
      { method: "admin.export", params: {} },
      { method: "op.status", params: { op_id: "op-1" } },
      { method: "admin.export", params: { out: "/srv/noa-backup" } },
      { method: "op.status", params: { op_id: "op-2" } },
      { method: "admin.export", params: {} },
      { method: "op.status", params: { op_id: "op-3" } },
      { method: "runs.list", params: { repo: "demo" } },
      { method: "mirror.jobs.list", params: {} },
      // The whole job record rides the upsert; delete names the job.
      { method: "mirror.jobs.upsert", params: { job: MIRROR_JOB } },
      { method: "mirror.jobs.delete", params: { name: "pilot" } },
      { method: "mirror.run", params: { job: "pilot" } },
      // An absent job runs every enabled job: the member is pruned.
      { method: "mirror.run", params: {} },
      { method: "github.config", params: {} },
      { method: "github.installations", params: {} },
      { method: "me", params: {} },
      { method: "snapshots.get", params: { id: "noa_snap1" } },
      { method: "snapshots.export", params: { repo: "pilot", id: "noa_snap1" } },
      { method: "tree.list", params: { hash: "tree-1" } },
      { method: "tree.list", params: { hash: "tree-1" } },
      { method: "tree.list", params: { hash: "tree-1", path: "src" } },
      { method: "blob.get", params: { hash: "blob-1" } },
      { method: "diff.pr", params: { number: 7 } },
      { method: "diff.snapshots", params: { base: "noa_a", head: "noa_b" } },
      { method: "diff.file", params: { base: "noa_a", head: "noa_b", path: "src/a.ts" } },
      { method: "prs.comments.list", params: { number: 7 } },
      { method: "prs.comments.create", params: { number: 7, body: "looks good" } },
      { method: "prs.reviews.list", params: { number: 7 } },
      { method: "prs.review.submit", params: { number: 7, verdict: "changes_requested" } },
      { method: "prs.review.summary", params: { number: 7 } },
      // The thread calls ride exactly as the wire takes them, and a
      // PR-level thread states its absent anchor as null, never omitted.
      { method: "prs.threads.list", params: { number: 7 } },
      // An absent limit is the server's default page and an absent cursor
      // the first thread: neither rides; both ride when given.
      { method: "prs.threads.list", params: { number: 7, limit: 20, after: 2 } },
      { method: "prs.threads.get", params: { number: 7, thread: 1 } },
      { method: "prs.threads.create", params: { number: 7, body: "nit: name this", anchor: ANCHOR } },
      { method: "prs.threads.create", params: { number: 7, body: "PR-level note", anchor: null } },
      { method: "prs.threads.reply", params: { number: 7, thread: 1, body: "agreed" } },
      { method: "prs.threads.resolve", params: { number: 7, thread: 1, resolved: true } },
      { method: "prs.mergeStatus", params: { number: 7 } },
      { method: "repos.refs.list", params: { repo: "demo" } },
      // The optional ref and limit are pruned when absent, like every other
      // optional filter.
      { method: "repos.commits", params: { repo: "demo" } },
      { method: "repos.commits", params: { repo: "demo", ref: "feature/x", limit: 5 } },
      { method: "labels.list", params: {} },
      { method: "labels.create", params: { name: "bug", color: "#dc2626", description: "Something broke" } },
      // No description means no member at all (the server reads absence as None).
      { method: "labels.create", params: { name: "docs", color: "#059669" } },
      { method: "labels.delete", params: { name: "bug" } },
      { method: "prs.labels.list", params: { number: 7 } },
      { method: "prs.labels.bulk", params: { numbers: [7, 9] } },
      { method: "prs.labels.set", params: { number: 7, labels: ["bug", "docs"] } },
      { method: "issues.list", params: { project: "demo", state: "open" } },
      // Absent/blank filters are pruned, and "all" is no filter at all.
      { method: "issues.list", params: {} },
      { method: "issues.get", params: { number: 7 } },
      { method: "issues.create", params: { project: "demo", title: "t", body: "b" } },
      { method: "issues.update", params: { number: 7, title: "t2", body: "b2" } },
      // An update carrying only one field sends only that member.
      { method: "issues.update", params: { number: 7, title: "t3" } },
      { method: "issues.close", params: { number: 7 } },
      { method: "issues.reopen", params: { number: 7 } },
      { method: "issues.comments.create", params: { number: 7, body: "hi" } },
      { method: "issues.labels.set", params: { number: 7, labels: ["bug"] } },
      // Absent and empty kinds both mean "every corpus", so neither rides.
      { method: "search.query", params: { q: "needle" } },
      { method: "search.query", params: { q: "needle" } },
      { method: "search.query", params: { q: "needle", kinds: ["projects", "runs"] } },
      // An absent limit is the server's default page and an absent cursor
      // the newest row: neither member rides.
      { method: "activity.events", params: {} },
      { method: "activity.events", params: { before: "0:60" } },
      { method: "activity.events", params: { limit: 20, before: "0:60" } },
      { method: "activity.events", params: { kinds: ["label.created", "user.created"], actor: "ada" } },
      // An empty kinds list and a blank actor mean "no filter": neither rides.
      { method: "activity.events", params: {} },
      // The whole batch rides as one named member, in the body's order.
      { method: "refs.resolve", params: { refs: [{ kind: "number", value: "7" }, { kind: "user", value: "ada" }] } },
    ]);
    expect(hub.clients).toHaveLength(1);
  });

  it("passes the reference resolutions through verbatim, one entry per input", async () => {
    const both = {
      refs: [
      { kind: "number", value: "7", issue: { number: 7, title: "Broken button" }, merge_request: { number: 7, title: "Add feature" }, user: null },
      { kind: "user", value: "ada", issue: null, merge_request: null, user: { name: "ada" } },
      ],
    };
    hub.respond = (call) =>
      (call.params as { refs: unknown[] }).refs.length === 0 ? { refs: [] } : both;
    const rpc = createRpcGateway("http://noa.test");
    await expect(rpc.resolveRefs([{ kind: "number", value: "7" }, { kind: "user", value: "ada" }])).resolves.toEqual(both.refs);
    // A body with nothing to ask still sends the named member (an empty
    // array), and an empty answer is an empty array, never undefined.
    await expect(rpc.resolveRefs([])).resolves.toEqual([]);
    expect(hub.calls("refs.resolve").map((call) => call.params)).toEqual([
      { refs: [{ kind: "number", value: "7" }, { kind: "user", value: "ada" }] },
      { refs: [] },
    ]);
  });

  it("answers the stored record from prs.update, sending only the fields it was given", async () => {
    const edited = { ...MR, title: "Add the feature" };
    hub.respond = canned({ "prs.update": edited });
    const rpc = createRpcGateway("http://noa.test");
    await expect(rpc.updateMergeRequest(7, { title: "Add the feature" })).resolves.toEqual(edited);
    // A cleared description rides as an explicit empty body (that IS a
    // change); a field not given is not a member at all.
    await expect(rpc.updateMergeRequest(7, { body: "" })).resolves.toEqual(edited);
    expect(hub.calls("prs.update").map((call) => call.params)).toEqual([
      { number: 7, title: "Add the feature" },
      { number: 7, body: "" },
    ]);
  });

  it("drops absent filters instead of sending them", async () => {
    await createRpcGateway("http://noa.test").listMergeRequests({ repo: "", base: undefined, state: "merged" });
    expect(hub.latest.calls).toEqual([{ method: "prs.list", params: { state: "merged" } }]);
  });

  it("dials /api/rpc with the push lane on localhost too, reading the token per call", async () => {
    await createRpcGateway("http://127.0.0.1:3000").probe();
    const { baseUrl, rpcPath, local, getToken } = hub.latest.constructedWith;
    expect({ baseUrl, rpcPath, local }).toEqual({ baseUrl: "http://127.0.0.1:3000", rpcPath: "/api/rpc", local: false });
    expect(getToken()).toBe("secret");
    setServerConfig("http://noa.test", "rotated");
    expect(getToken()).toBe("rotated");
    expect(hub.latest.connectCalls).toBe(1);
  });

  it("unwraps the server's { repos } envelope", async () => {
    hub.respond = canned({ "repos.list": { repos: [{ name: "a" }] } });
    await expect(createRpcGateway("http://noa.test").listProjects()).resolves.toEqual([{ name: "a" }]);
  });

  it("unwraps the server's { users } envelope", async () => {
    hub.respond = canned({ "users.list": { users: [USER] } });
    await expect(createRpcGateway("http://noa.test").listUsers()).resolves.toEqual([USER]);
  });

  it("passes the account writes through verbatim: the one-time token and the cascade counts", async () => {
    // A fixture token, never a real one: the pin is the SHAPE (the raw
    // token rides the answer once, with `created` saying new row or
    // rotation), not its value.
    const minted = { user: { ...USER, name: "dana" }, token: "f".repeat(64), created: true, note: "store it now" };
    const rotated = { ...minted, token: "e".repeat(64), created: false, user: { ...minted.user, role: "admin" } };
    const removed = { deleted: true, cleared: { assignee: 1, reviewers: 2, verdicts: 0, comments: 3, threads: 0 } };
    hub.respond = canned({ "users.create": minted, "users.delete": removed }, null);
    const rpc = createRpcGateway("http://noa.test");
    await expect(rpc.createUser({ name: "dana", role: "reader" })).resolves.toEqual(minted);
    // The same name with another role is a rotation: the answer says so.
    hub.respond = canned({ "users.create": rotated }, null);
    await expect(rpc.createUser({ name: "dana", role: "admin" })).resolves.toEqual(rotated);
    hub.respond = canned({ "users.delete": removed }, null);
    await expect(rpc.deleteUser("dana")).resolves.toEqual(removed);
    expect(hub.calls("users.create").map((call) => call.params)).toEqual([
      { name: "dana", role: "reader" },
      { name: "dana", role: "admin" },
    ]);
    expect(hub.calls("users.delete").map((call) => call.params)).toEqual([{ name: "dana" }]);
  });

  it("passes the mirror writes through: the saved job, the delete outcome and the run ack", async () => {
    const saved = { ...MIRROR_JOB, branches: ["master", "feature/x"], enabled: false };
    const removed = { deleted: true, repo_kept: true };
    hub.respond = canned({
      "mirror.jobs.upsert": saved,
      "mirror.jobs.delete": removed,
      "mirror.run": { started: true },
    });
    const rpc = createRpcGateway("http://noa.test");
    await expect(rpc.upsertMirrorJob(MIRROR_JOB)).resolves.toEqual(saved);
    await expect(rpc.deleteMirrorJob("pilot")).resolves.toEqual(removed);
    await expect(rpc.runMirrorJob("pilot")).resolves.toEqual({ started: true });
    await expect(rpc.runMirrorJob()).resolves.toEqual({ started: true });
  });

  it("passes the repository delete through verbatim: { deleted: true } and the name param", async () => {
    hub.respond = canned({ "repos.delete": { deleted: true } });
    const rpc = createRpcGateway("http://noa.test");
    await expect(rpc.deleteProject("demo")).resolves.toEqual({ deleted: true });
    expect(hub.calls("repos.delete").map((call) => call.params)).toEqual([{ name: "demo" }]);
  });

  it("passes the backup export answer through verbatim: manifest files and the resolved out", async () => {
    const exported = {
      schema: "noa.backup/1",
      version: "0.1.2",
      out: "/srv/noa-backup",
      files: [
        { name: "noa.redb", sha256: "a".repeat(64), bytes: 4096 },
        { name: "pilot.bundle", sha256: "0123456789abcdef".repeat(4), bytes: 1024 },
      ],
    };
    // The server DEFERS the export: admin.export answers an op handle and
    // the gateway collects the outcome through op.status. A settled
    // failure is rethrown with the server's own message and http status.
    let ops = 0;
    const outcomes = new Map<string, unknown>();
    const failed = new Map<string, string>();
    hub.respond = (call) => {
      if (call.method === "admin.export") {
        ops += 1;
        const opId = "op-" + ops;
        if (call.params && typeof call.params === "object" && "out" in call.params && (call.params as { out: string }).out === "/blocked") {
          failed.set(opId, "create out dir: Not a directory (os error 20)");
        } else {
          outcomes.set(opId, exported);
        }
        return { op_id: opId, expires_in: 1800 };
      }
      if (call.method === "op.status") {
        const opId = (call.params as { op_id: string }).op_id;
        const message = failed.get(opId);
        if (message) return { op_id: opId, status: "failed", method: "admin.export", error: { code: -32603, message, data: { http_status: 500 } } };
        return { op_id: opId, status: "completed", method: "admin.export", result: outcomes.get(opId) };
      }
      return null;
    };
    const rpc = createRpcGateway("http://noa.test");
    await expect(rpc.exportBackup("/srv/noa-backup")).resolves.toEqual(exported);
    await expect(rpc.exportBackup()).resolves.toEqual(exported);
    expect(hub.calls("admin.export").map((call) => call.params)).toEqual([
      { out: "/srv/noa-backup" },
      {},
    ]);
    expect(hub.calls("op.status").map((call) => call.params)).toEqual([{ op_id: "op-1" }, { op_id: "op-2" }]);
    // A refusal that settles on the op reads like any method's refusal.
    await expect(rpc.exportBackup("/blocked")).rejects.toMatchObject({
      message: "create out dir: Not a directory (os error 20)",
      status: 500,
    });
  });

  it("passes the snapshot export answer through verbatim and keeps the server's 404 message", async () => {
    const exported = { commit: "a".repeat(40), ref: "refs/heads/noa/feature-x" };
    hub.respond = canned({ "snapshots.export": exported });
    const rpc = createRpcGateway("http://noa.test");
    await expect(rpc.exportSnapshot("pilot", "noa_snap1")).resolves.toEqual(exported);
    expect(hub.calls("snapshots.export").map((call) => call.params)).toEqual([
      { repo: "pilot", id: "noa_snap1" },
    ]);
    // The two 404 refusals (no scratch / no snapshot) keep the server's own
    // message and the status as evidence, never a fabricated success.
    hub.respond = () => {
      throw statusRefusal(404, "no mirrored repo 'ghost'")("snapshots.export");
    };
    await expect(rpc.exportSnapshot("ghost", "noa_snap1")).rejects.toMatchObject({
      kind: "notFound",
      status: 404,
      message: "no mirrored repo 'ghost'",
    });
  });

  it("unwraps the review envelopes and passes a verdict and a summary through verbatim", async () => {
    const comment = { seq: 1, author: "ada", body: "looks good", created_us: 5 };
    const review = { author: "ada", verdict: "approved", created_us: 6 };
    const summary = { approvals: 1, changes_requested: 0, required: 1, can_merge: true, blocking: [] };
    hub.respond = canned({
      "prs.comments.list": { comments: [comment] },
      "prs.comments.create": comment,
      "prs.reviews.list": { reviews: [review] },
      "prs.review.submit": review,
      "prs.review.summary": summary,
    });
    const rpc = createRpcGateway("http://noa.test");
    await expect(rpc.listComments(7)).resolves.toEqual([comment]);
    await expect(rpc.createComment(7, "looks good")).resolves.toEqual(comment);
    await expect(rpc.listReviews(7)).resolves.toEqual([review]);
    await expect(rpc.submitReview(7, "approved")).resolves.toEqual(review);
    await expect(rpc.reviewSummary(7)).resolves.toEqual(summary);
  });

  it("passes the review threads through verbatim, each write sent exactly as the wire takes it", async () => {
    const anchored: PrThread = {
      id: 1,
      anchor: { ...ANCHOR, line_text: "export const a = 1;" },
      posts: [{ seq: 1, author: "ada", body: "nit: name this", created_us: 10 }],
      resolved_by: null,
      resolved_us: null,
      created_us: 10,
    };
    const prLevel: PrThread = {
      ...anchored,
      id: 2,
      anchor: null,
      posts: [{ seq: 1, author: "ada", body: "PR-level note", created_us: 11 }],
      created_us: 11,
    };
    const replied: PrThread = {
      ...anchored,
      posts: [...anchored.posts, { seq: 2, author: "bob", body: "agreed", created_us: 12 }],
    };
    const resolved: PrThread = { ...replied, resolved_by: "bob", resolved_us: 13 };
    // The list answers SUMMARIES -- the thread beside a flag saying whether
    // the server cut its posts to the recent window -- plus the cursor.
    const anchoredSummary: PrThreadSummary = { ...anchored, posts_truncated: false };
    const prLevelSummary: PrThreadSummary = { ...prLevel, posts_truncated: true };
    const firstPage = { head_tree: HEAD_TREE, threads: [anchoredSummary], next: 2 };
    const lastPage = { head_tree: HEAD_TREE, threads: [prLevelSummary], next: null };
    const rpc = createRpcGateway("http://noa.test");
    const table = canned({
      "prs.threads.get": prLevel,
      "prs.threads.create": anchored,
      "prs.threads.reply": replied,
      "prs.threads.resolve": resolved,
    });
    // The server pages on the cursor: the page behind `after: 2` is the last one.
    hub.respond = (call) => {
      if (call.method !== "prs.threads.list") return table(call);
      return (call.params as { after?: number }).after === 2 ? lastPage : firstPage;
    };
    // The typed result passes through verbatim: the list keeps its head tree
    // beside the threads and their cursor, the one-thread read answers the
    // whole stored thread, and each write answers the stored thread.
    await expect(rpc.listThreads({ number: 7 })).resolves.toEqual(firstPage);
    await expect(rpc.listThreads({ number: 7, limit: 20, after: 2 })).resolves.toEqual(lastPage);
    await expect(rpc.getThread({ number: 7, thread: 2 })).resolves.toEqual(prLevel);
    await expect(rpc.createThread({ number: 7, body: "nit: name this", anchor: ANCHOR })).resolves.toEqual(anchored);
    await expect(rpc.replyThread({ number: 7, thread: 1, body: "agreed" })).resolves.toEqual(replied);
    await expect(rpc.resolveThread({ number: 7, thread: 1, resolved: true })).resolves.toEqual(resolved);
    // A PR-level thread states its absent anchor explicitly: null rides as
    // null, never pruned (the server reads null and absent alike).
    hub.respond = canned({ "prs.threads.create": prLevel });
    await expect(rpc.createThread({ number: 7, body: "PR-level note", anchor: null })).resolves.toEqual(prLevel);
    expect(hub.latest.calls).toEqual([
      { method: "prs.threads.list", params: { number: 7 } },
      { method: "prs.threads.list", params: { number: 7, limit: 20, after: 2 } },
      { method: "prs.threads.get", params: { number: 7, thread: 2 } },
      { method: "prs.threads.create", params: { number: 7, body: "nit: name this", anchor: ANCHOR } },
      { method: "prs.threads.reply", params: { number: 7, thread: 1, body: "agreed" } },
      { method: "prs.threads.resolve", params: { number: 7, thread: 1, resolved: true } },
      { method: "prs.threads.create", params: { number: 7, body: "PR-level note", anchor: null } },
    ]);
  });

  it("keeps the typed 404 for an unknown thread on get, reply and resolve", async () => {
    const rpc = createRpcGateway("http://noa.test");
    // The server's own message rides along as evidence -- an unknown thread
    // id on that PR is the typed 404 and nothing is written -- through the
    // same mapping every method's 404 takes (snapshots.export above).
    for (const [method, call] of [
      ["prs.threads.get", () => rpc.getThread({ number: 7, thread: 9 })],
      ["prs.threads.reply", () => rpc.replyThread({ number: 7, thread: 9, body: "agreed" })],
      ["prs.threads.resolve", () => rpc.resolveThread({ number: 7, thread: 9, resolved: true })],
    ] as const) {
      hub.respond = () => {
        throw statusRefusal(404, "thread #9 of pull request #7 not found")(method);
      };
      await expect(call()).rejects.toMatchObject({
        kind: "notFound",
        status: 404,
        message: "thread #9 of pull request #7 not found",
      });
    }
    expect(hub.calls().map((call) => call.method)).toEqual(["prs.threads.get", "prs.threads.reply", "prs.threads.resolve"]);
  });

  it("passes the merge status preview through verbatim", async () => {
    const status = {
      mergeable: false,
      checks: [{ id: "conflicts", ok: false, detail: "merge conflict in PR #7" }],
      conflicts: ["src/a.ts"],
      blocking: ["merge conflict in PR #7"],
    };
    hub.respond = canned({ "prs.mergeStatus": status });
    const rpc = createRpcGateway("http://noa.test");
    await expect(rpc.getMergeStatus(7)).resolves.toEqual(status);
    expect(hub.calls("prs.mergeStatus").map((call) => call.params)).toEqual([{ number: 7 }]);
  });

  it("passes arrays and objects through verbatim, installations as a list", async () => {
    hub.respond = canned({ "prs.list": [MR], "github.config": { configured: true }, "github.installations": { id: 1 } });
    const rpc = createRpcGateway("http://noa.test");
    await expect(rpc.listMergeRequests()).resolves.toEqual([MR]);
    await expect(rpc.getGithubConfig()).resolves.toEqual({ configured: true });
    await expect(rpc.listGithubInstallations()).resolves.toEqual([{ id: 1 }]);
  });

  it("unwraps the label envelopes and returns the created label and delete flag verbatim", async () => {
    const label = { name: "bug", color: "#dc2626", description: "Something broke" };
    hub.respond = canned({
      "labels.list": { labels: [label] },
      "labels.create": label,
      "labels.delete": { deleted: true },
      "prs.labels.list": { labels: [label] },
      "prs.labels.bulk": { entries: [{ number: 7, labels: [label] }] },
      "prs.labels.set": { labels: [label] },
    });
    const rpc = createRpcGateway("http://noa.test");
    await expect(rpc.listLabels()).resolves.toEqual([label]);
    await expect(rpc.createLabel({ name: "bug", color: "#dc2626", description: "Something broke" })).resolves.toEqual(label);
    await expect(rpc.deleteLabel("bug")).resolves.toBe(true);
    await expect(rpc.listPrLabels(7)).resolves.toEqual([label]);
    await expect(rpc.listPrLabelsBulk([7])).resolves.toEqual([{ number: 7, labels: [label] }]);
    await expect(rpc.setPrLabels(7, ["bug"])).resolves.toEqual([label]);
    expect(hub.calls("labels.create")[0]?.params).toEqual({ name: "bug", color: "#dc2626", description: "Something broke" });
  });

   it("sends the people methods with their named params and unwraps the bulk envelopes", async () => {
     const rpc = createRpcGateway("http://noa.test");
     hub.respond = canned({
       "prs.assignee.set": MR,
       "prs.reviewers.set": { ...MR, reviewers: ["bob"] },
       "prs.assignee.bulk": { entries: [{ number: 7, assignee: null }] },
       "prs.reviewers.bulk": { entries: [{ number: 7, reviewers: ["bob"] }] },
     });
     // null is sent explicitly (the server reads null and absent alike); the
     // reviewer list goes as given, for the server to sort.
     await expect(rpc.setPrAssignee(7, null)).resolves.toEqual(MR);
     await expect(rpc.setPrReviewers(7, ["carol", "bob"])).resolves.toEqual({ ...MR, reviewers: ["bob"] });
     await expect(rpc.listPrAssigneesBulk([7, 7])).resolves.toEqual([{ number: 7, assignee: null }]);
     await expect(rpc.listPrReviewersBulk([7])).resolves.toEqual([{ number: 7, reviewers: ["bob"] }]);
     await rpc.listMergeRequests({ assignee: "bob", reviewer: "carol" });
     await rpc.listMergeRequests({ assignee: "", reviewer: undefined });
     await rpc.createMergeRequest({
       title: "t",
       body: "b",
       base: "main",
       head: "work",
       author: "ada",
       assignee: "bob",
       reviewers: ["carol"],
     });
     expect(hub.latest.calls).toEqual([
       { method: "prs.assignee.set", params: { number: 7, assignee: null } },
       { method: "prs.reviewers.set", params: { number: 7, reviewers: ["carol", "bob"] } },
       { method: "prs.assignee.bulk", params: { numbers: [7, 7] } },
       { method: "prs.reviewers.bulk", params: { numbers: [7] } },
       { method: "prs.list", params: { assignee: "bob", reviewer: "carol" } },
       // An empty people filter is no filter, pruned like every other.
       { method: "prs.list", params: {} },
       { method: "prs.create", params: { title: "t", body: "b", base: "main", head: "work", author: "ada", assignee: "bob", reviewers: ["carol"] } },
     ]);
   });

  it("maps each refusal onto the console's error kind, keeping the status as evidence", async () => {
    const cases: Array<[unknown, Record<string, unknown>]> = [
      // -32005 with the handler's status: a rejected credential vs. a refused role.
      [statusRefusal(401, "unknown token")("users.list"), { kind: "unauthorized", status: 401, message: "unknown token" }],
      [statusRefusal(403, "role reader may not list users")("users.list"), { kind: "forbidden", status: 403 }],
      // -32005 without a status: the guard's refusal (its REST twin answered 403).
      [guardRefusal("users.list"), { kind: "forbidden", status: 0 }],
      [statusRefusal(404, "PR not found: #9")("prs.get"), { kind: "notFound", status: 404 }],
      // -32602: a client fault the copy cannot name, the message and conflicts kept.
      [statusRefusal(409, "name taken")("repos.register"), { kind: "unknown", status: 409, message: "name taken" }],
      [statusRefusal(409, "merge conflicts", ["a.ts", "b.ts"])("prs.merge"), { kind: "unknown", status: 409, conflicts: ["a.ts", "b.ts"] }],
      [statusRefusal(422, "bad")("prs.create"), { kind: "unknown", status: 422 }],
      // 5xx and the internal code are the server's.
      [statusRefusal(503, "request rejected")("github.installations"), { kind: "server", status: 503 }],
      [internalRefusal("prs.list"), { kind: "server", status: 0 }],
      [new RpcError("rpc", "noa.nope", "Method not found", -32601), { kind: "unknown", status: 0, message: "Method not found" }],
      [new RpcError("rpc", "system.health", "rate limited: too many requests", -32050), { kind: "unknown", status: 0 }],
      // The client's own kinds: link failures, and its `HTTP <status>` verdicts.
      [new RpcError("transport", "prs.list", "HTTP 429"), { kind: "unknown", status: 429 }],
      [new RpcError("transport", "prs.list", "HTTP 502"), { kind: "server", status: 502 }],
      [new RpcError("transport", "prs.list", "Failed to fetch"), { kind: "network", status: 0 }],
      [new RpcError("timeout", "prs.list", "rpc call 'prs.list' timed out"), { kind: "network", status: 0 }],
      // Its HTTP-401 lane: a code-less `forbidden`.
      [unauthorizedLane("system.health"), { kind: "unauthorized", status: 401 }],
      // Anything else a loader threw.
      [new Error("boom"), { kind: "unknown", status: 0, message: "boom" }],
    ];
    for (const [thrown, expected] of cases) {
      hub.respond = () => {
        throw thrown;
      };
      await expect(createRpcGateway("http://noa.test").probe(), JSON.stringify(expected)).rejects.toMatchObject(expected);
    }
  });

  it("carries the conflicts only when the server sent them", async () => {
    hub.respond = () => {
      throw statusRefusal(409, "merge conflicts", ["src/a.ts"])("prs.merge");
    };
    const failure = await createRpcGateway("http://noa.test").mergeMergeRequest(7, true).catch((caught: unknown) => caught);
    expect(failure).toBeInstanceOf(GatewayError);
    expect((failure as GatewayError).conflicts).toEqual(["src/a.ts"]);
    hub.respond = () => {
      throw statusRefusal(409, "name taken")("repos.register");
    };
    const bare = await createRpcGateway("http://noa.test").registerProject({ name: "x" }).catch((caught: unknown) => caught);
    expect((bare as GatewayError).conflicts).toBeUndefined();
  });

  it("fires the unauthorized handler once on the client's own 401 lane", async () => {
    const seen: string[] = [];
    const restore = setUnauthorizedHandler(() => seen.push("hook"));
    try {
      // The fake replays the real order: onAuthLost fires, then the call rejects.
      hub.respond = () => {
        throw unauthorizedLane("system.health");
      };
      await expect(createRpcGateway("http://noa.test").probe()).rejects.toMatchObject({ kind: "unauthorized" });
    } finally {
      setUnauthorizedHandler(restore);
    }
    expect(seen).toEqual(["hook"]);
  });

  it("fires it once on a 401-mapped RPC error the client did not report", async () => {
    const seen: string[] = [];
    const restore = setUnauthorizedHandler(() => seen.push("hook"));
    try {
      hub.respond = () => {
        throw statusRefusal(401, "unknown token")("users.list");
      };
      await expect(createRpcGateway("http://noa.test").listUsers()).rejects.toMatchObject({ kind: "unauthorized" });
    } finally {
      setUnauthorizedHandler(restore);
    }
    expect(seen).toEqual(["hook"]);
  });

  it("drives the hook from onAuthLost alone (a background lane's 401)", () => {
    const seen: string[] = [];
    const restore = setUnauthorizedHandler(() => seen.push("hook"));
    try {
      void createRpcGateway("http://noa.test").probe();
      hub.latest.loseAuth();
      expect(seen).toEqual(["hook"]);
    } finally {
      setUnauthorizedHandler(restore);
    }
  });

  it("never fires the handler on a 403 or under the suppression wrapper", async () => {
    const seen: string[] = [];
    const restore = setUnauthorizedHandler(() => seen.push("hook"));
    const rpc = createRpcGateway("http://noa.test");
    try {
      hub.respond = () => {
        throw guardRefusal("users.list");
      };
      await expect(rpc.listUsers()).rejects.toMatchObject({ kind: "forbidden" });
      hub.respond = () => {
        throw unauthorizedLane("system.health");
      };
      await expect(withUnauthorizedSuppressed(() => rpc.probe())).rejects.toMatchObject({ kind: "unauthorized" });
    } finally {
      setUnauthorizedHandler(restore);
    }
    expect(seen).toEqual([]);
  });


  it("ignores a stale client's auth loss after a rebind (the old session is gone)", async () => {
    const seen: string[] = [];
    const restore = setUnauthorizedHandler(() => seen.push("hook"));
    try {
      const rpc = createRpcGateway("http://noa.test");
      await rpc.probe();
      const stale = hub.latest;
      rpc.rebind("http://other.test");
      // The old client's HTTP lane reports a 401 for a request it still had
      // in flight — after the new credential was accepted.
      stale.loseAuth();
      expect(seen).toEqual([]);
    } finally {
      setUnauthorizedHandler(restore);
    }
  });

  it("ignores a 401 that lands from a call the previous client had in flight", async () => {
    const seen: string[] = [];
    const restore = setUnauthorizedHandler(() => seen.push("hook"));
    try {
      const rpc = createRpcGateway("http://noa.test");
      await rpc.probe();
      let reject!: (error: unknown) => void;
      hub.respond = () => new Promise((_, fail) => { reject = fail; });
      const inFlight = rpc.listProjects();
      rpc.rebind("http://other.test");
      hub.respond = canned({});
      reject(statusRefusal(401, "unknown token")("repos.list"));
      await expect(inFlight).rejects.toMatchObject({ kind: "unauthorized", status: 401 });
      expect(seen).toEqual([]);
    } finally {
      setUnauthorizedHandler(restore);
    }
  });

  it("refuses to dial without a credential, and does not trip the hook for it", async () => {
    const seen: string[] = [];
    const restore = setUnauthorizedHandler(() => seen.push("hook"));
    try {
      window.localStorage.removeItem("noa.server_token");
      const rpc = createRpcGateway("http://noa.test");
      await expect(rpc.listProjects()).rejects.toMatchObject({ kind: "unauthorized", status: 401 });
      expect(hub.clients).toHaveLength(0);
      expect(seen).toEqual([]);
    } finally {
      setUnauthorizedHandler(restore);
      window.localStorage.setItem("noa.server_token", "secret");
    }
  });

  it("drops an empty state filter too (the server rejects state=\"\")", async () => {
    const rpc = createRpcGateway("http://noa.test");
    await rpc.listMergeRequests({ repo: "demo", state: "" });
    expect(hub.latest.calls[0]?.params).toEqual({ repo: "demo" });
  });

  it("rebinds a fresh client per (address, token) and drops the previous one", async () => {
    const rpc = createRpcGateway("http://noa.test");
    await rpc.probe();
    const first = hub.latest;
    const rebound = rpc.rebind("http://other.test");
    const second = hub.latest;
    expect(rebound).toBe(second);
    expect(hub.clients).toHaveLength(2);
    expect(second.constructedWith.baseUrl).toBe("http://other.test");
    expect(second.connectCalls).toBe(1);
    expect(rpc.client()).toBe(second);
    expect(first.disconnectCalls).toBe(1);
  });

  it("follows the stored address and the installed factory (the app's singleton)", async () => {
    await gateway.probe();
    const first = hub.latest;
    expect(first.constructedWith.baseUrl).toBe("http://noa.test");
    window.localStorage.setItem("noa.server_base_url", "http://moved.test");
    await gateway.probe();
    expect(hub.latest.constructedWith.baseUrl).toBe("http://moved.test");
    expect(first.disconnectCalls).toBe(1);
    // A replaced factory is the tests' seam: the next call dials through it.
    const other = new FakeRpcHub();
    setRpcClientFactory(other.factory);
    await gateway.probe();
    expect(other.clients).toHaveLength(1);
    expect(gateway.client()).toBe(other.latest);
  });

  it("keeps one client while the stored address and the factory stand", async () => {
    await gateway.listProjects();
    await gateway.listUsers();
    expect(hub.clients).toHaveLength(1);
    expect(hub.latest.calls.map((call) => call.method)).toEqual(["repos.list", "users.list"]);
  });

  it("forwards the live client's lifecycle to subscribers across rebinds", async () => {
    const seen: string[] = [];
    const rpc = createRpcGateway("http://noa.test");
    const unsubscribe = rpc.onState((event) => seen.push(`${event.state}:${event.transportTier ?? "-"}`));
    await rpc.probe();
    hub.latest.emit({ state: "reconnecting", retryIn: 2, transportTier: "poll" });
    rpc.rebind("http://other.test");
    hub.latest.emit({ state: "connected", transportTier: "ws" });
    // The rebind dials, so the fresh client reports connected on its own
    // before the event the test pushes.
    expect(seen).toEqual(["connected:ws", "reconnecting:poll", "connected:ws", "connected:ws"]);
    unsubscribe();
    hub.latest.emit({ state: "disconnected" });
    expect(seen).toHaveLength(4);
  });

  it("disconnect drops the client; the next call binds a fresh one", async () => {
    await gateway.probe();
    const first = hub.latest;
    await gateway.disconnect();
    expect(gateway.client()).toBeNull();
    expect(first.disconnectCalls).toBe(1);
    await gateway.probe();
    expect(hub.clients).toHaveLength(2);
    expect(gateway.client()).toBe(hub.latest);
  });
});
