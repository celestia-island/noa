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

## Native pull from a noa-server

Repositories registered on noa-server with `origin = manual` have no git mirror, so
`clone` / `pull` / `push` (which all shell out to git) cannot reach them. A remote added with
`--noa` talks to the server's own read API instead (`/api/v1/refs`, `/snapshots`,
`/tree/{hash}`, `/blob/{hash}`):

```bash
noa remote add rsoc http://noa.example.com:3016/hed-rsoc-platform/master --noa
NOA_SERVER_TOKEN=<bearer> noa pull -r rsoc
NOA_SERVER_TOKEN=<bearer> noa fetch -r rsoc   # lists every ref the server knows
```

Both commands need the bearer: it is read from `NOA_SERVER_TOKEN` (fallback `NOA_API_TOKEN`).

- The URL is `<server base>/<repo>/<branch>`: the first path segment is the repository and the
  rest is the branch (branches may contain `/`).
- `pull` selects the ref `<repo>/<branch>`, falling back to `mirror/<repo>/<branch>` when only the
  mirrored form exists; it pages the global snapshot list until that snapshot appears, fetches
  every tree and blob into the local object store (hash-verified), writes the files under the
  workspace, and advances the `HEAD` ref and the `default` workspace head to the snapshot.
- The bearer token is read from `NOA_SERVER_TOKEN` (fallback `NOA_API_TOKEN`) and is never
  persisted into `.noa/config`.
- Only files present in the snapshot are written; files already on disk that the snapshot does not
  mention are left alone (this is a materialization, not a clean checkout), and a symlink already
  on a path is never followed or deleted — the conflicting entry is refused.
- A refused pull writes **no workspace files**: every path is validated before the first write
  (a tree entry that would land outside the workspace or inside `.noa/` or `.git/` at any depth,
  or that has a `.`/`..` component, is refused) and a failure part-way restores what the pull
  touched. It may already have initialized `.noa/` and stored the objects it fetched.
- A ref pointing at the `noa_empty` sentinel skips the snapshot scan and materializes nothing;
  both heads are set to the sentinel.
- `push` is not available over this lane; mirror repositories keep working through their git
  remote.
- Ref names are matched whole. A ref whose name has control characters, a leading/trailing
  slash, or an empty/`.`/`..` segment is skipped with a warning so one unusual ref cannot break the
  list for every repository; the ref a pull actually selects is validated strictly.
- Work is bounded: at most 256 levels of tree nesting, 2^20 live entries, a 256 MiB accounted
  expansion (entry bytes plus the ancestor chains the frontier carries), 2^18 distinct blobs and
  8 GiB of blob bytes per pull. A tree that would exceed these fails fast with `tree expansion too
  large` rather than exhausting memory.
- The files a pull overwrites are **moved aside** into `.noa/pull-tmp/` for the duration of the
  pull and deleted when it succeeds; a failed pull renames them back. Anything left behind by an
  interrupted run is swept at the start of the next pull, so that directory is normally empty.
- The snapshot record is refused if its author, message, workspace or parents contain the bearer:
  the record would otherwise be stored locally and printed by `noa log`.

## verify and the ledger

`noa verify` is the CLI writer for the verification ledger: records are appended to the current
workspace's agent log (JSONL, append-only) with the `verify.run/1` schema. Records can carry a
`hardware=<hw-id>` binding (working with the workspace-side hardware registry audit).

> The authoritative ledger lives on the file side (`/mnt/work/verify-ledger/`); CLI writes are
> fail-open dual-writes — open writers not verifying the chain is a design ruling; chain
> verification is done by readers.
