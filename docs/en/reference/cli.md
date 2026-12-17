# CLI Reference

`noa` is the workspace-side command-line entry point (clap-derived; see `noa --help` for the live
signature). All commands run within a repo initialized with `noa init`.

## Command overview

| Command | Purpose |
|---|---|
| `noa init` | initialize the current directory as a noa repo (creates the `.noa` metadata directory) |
| `noa status` | current workspace state: head, uncommitted changes, workspace list |
| `noa log` | the current workspace's snapshot history (truncated rendering + parent-chain traversal) |
| `noa snapshot` | snapshot operations (create / inspect) |
| `noa workspace` | workspace management: `workspace create <name>` (per-agent isolation), switching, listing |
| `noa remote` | remote management (add / set-url / list) |
| `noa push` / `noa pull` / `noa fetch` / `noa clone` | sync with the remote (git-compatible semantics) |
| `noa resolve <path>` | resolve a nested path to a tree entry |
| `noa coauthor` | attach co-authors to commits (agent collaboration attribution) |
| `noa hook` | manage repo hooks (with a sentinel marker, safely overwriting existing hooks) |
| `noa verify` | append a `verify.run/1` record to the current workspace's agent log (JSON via stdin or `--file`) — the CLI writer for the verification ledger |
| `noa sync` | sync operations |
| `noa storage` | storage-backend operations |
| `noa pr` | PR lifecycle (forge-agnostic): `pr create` / `pr list` / `pr diff` etc. |

## The workspace-isolated workflow

```bash
noa init
noa workspace create agent-a      # agent A's isolated workspace
# … edit inside the workspace …
noa snapshot -m "agent-a's changes"
noa log                           # sees only this workspace's parent chain
```

Multiple agents each run `workspace create`, invisible to each other's heads and content — this is
the fundamental difference between noa and traditional branch workflows: the unit of isolation is
the workspace, not the ref.

## Server coordination

The CLI's push/pull/fetch/clone interoperate with the server's `/git/*` smart
protocol (git-compatible semantics); against authenticated remotes the
`NOA_GIT_USER` + `NOA_GIT_PASS` environment variables inject credentials
(clone/push/pull all inject; the token is transport-only and **never
persists** into `.git/noa/config`). With a remote pointing at noa-server:

```bash
noa remote add origin http://noa.example.com:3016/git/noa
noa push origin master
```

Pushes go through receive-pack and require an authenticated identity (the token doubles as the
password; the role must have write).

## Native remotes on a noa-server

Repositories registered on noa-server with `origin = manual` have no git mirror, so the
git-backed `clone` / `pull` / `push` lanes cannot reach them. A remote added with `--noa`
talks to the server's own read API instead (`/api/v1/refs`, `/snapshots`, `/tree/{hash}`,
`/blob/{hash}`):

`libnoa::remote::pull_plan_from_server(root, server_base, token, repo, branch)` fetches a whole
snapshot's trees and blobs into the local object store and returns an in-memory `PullPlan`
**without writing any snapshot content file** (it initialises `.noa/` and may create/update
`.gitignore`); a materializer consumes the plan. The bearer is passed
explicitly by the caller (never read from the environment here, never persisted).

- The `(repo, branch)` pair selects the ref `<repo>/<branch>`, falling back to
  `mirror/<repo>/<branch>`; branches may contain `/`.
- Ref names are matched whole. A ref whose name has control characters, an empty/`.`/`..`
  segment, or is longer than 128 bytes is **skipped with a warning**, so one unusual ref cannot
  break the list for every repository.
- Work is bounded: at most 256 levels of tree nesting (`tree nesting reaches the 256-level cap below …`), 2^20 live
  entries (`live entries exceed … entry cap`), a 256 MiB accounted expansion including the
  ancestor chains the frontier carries and the leaf paths held twice
  (`accounted bytes exceed … byte cap`), 2^18 distinct blobs, and 8 GiB of blob bytes per plan.
- A snapshot record whose `author`, `message`, `workspace` or `parents` contains the bearer is
  **refused** (fail-closed), naming the offending field.
- Every returned value is redacted at the module boundary: snapshot free-text, ref names and
  ref ids. A plan whose leaf path carries the bearer is refused rather than redacted, because a
  path is echoed into filesystem errors.
```bash
noa remote add rsoc http://noa.example.com:3016/hed-rsoc-platform/master --noa
NOA_SERVER_TOKEN=<bearer> noa fetch -r rsoc   # lists every ref the server knows
```

`fetch` and `pull` need the bearer, read from `NOA_SERVER_TOKEN` (fallback `NOA_API_TOKEN`); it is
never persisted into `.noa/config`.

- The URL is `<server base>/<repo>/<branch>`: the first path segment is the repository and the
  rest is the branch (branches may contain `/`).
- `fetch` lists the server's refs with each id abbreviated. Ref names are matched whole; a ref
  whose name has control characters, an empty/`.`/`..` segment, or is longer than 128 bytes is
  **skipped with a warning**, so one unusual ref cannot break the list for every repository.
- The data layer also exposes `libnoa::remote::pull_plan_from_server`, which fetches a whole
  snapshot's trees and blobs into the local object store and returns an in-memory `PullPlan`
  **without writing any snapshot content file** (it initialises `.noa/` and may create/update
  `.gitignore`).
- Work is bounded: at most 256 levels of tree nesting, 2^20 live entries, a 256 MiB accounted
  expansion (entry bytes plus the ancestor chains the frontier carries), 2^18 distinct blobs and
  8 GiB of blob bytes per plan. A tree that would exceed these fails fast with `tree expansion
  too large`.
- A snapshot record whose `author`, `message`, `workspace` or `parents` contain the bearer is
  **refused** (fail-closed): it would otherwise be stored locally and printed by `noa log`.
- `noa fetch -r <remote>` lists the server's refs; `noa pull -r <remote>` materializes a
  snapshot into the workspace (journal, path safety, head advance).

## verify and the ledger

`noa verify` is the CLI writer for the verification ledger: records are appended to the current
workspace's agent log (JSONL, append-only) with the `verify.run/1` schema. Records can carry a
`hardware=<hw-id>` binding (working with the workspace-side hardware registry audit).

> The authoritative ledger lives on the file side (`/mnt/work/verify-ledger/`); CLI writes are
> fail-open dual-writes — open writers not verifying the chain is a design ruling; chain
> verification is done by readers.
