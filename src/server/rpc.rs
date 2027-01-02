//! PLANA service-profile RPC surface for noa-server.
//!
//! Mounts the existing axum handlers as strict JSON-RPC methods on
//! [RPC_PATH] through plana-rpc-server: the WebSocket upgrade and the HTTP
//! POST fallback share ONE method map, exactly as the service profile
//! specifies. Every method REPLAYS the pub async fn handler it shares with
//! /api/v1 (fabricating the State / Path / Query / Json extractors that
//! handler already takes), so noa's business logic keeps exactly one
//! implementation: REST stays the compatibility transport, this lane is the
//! console's.
//!
//! Method map. Params are always ONE named object, results are the handler's
//! JSON body verbatim, and the capability column is the RPC twin of the REST
//! role matrix enforced by auth_middleware in this module's parent:
//!
//! | Method | HTTP twin | Capability |
//! |---|---|---|
//! | system.health | GET /api/health | read |
//! | repos.list | GET /api/v1/repos | read |
//! | repos.get | GET /api/v1/repos/{name} | read |
//! | repos.register | POST /api/v1/repos | write |
//! | repos.delete | DELETE /api/v1/repos/{name} | admin |
//! | repos.refs.list | -- | read |
//! | repos.commits | -- | read |
//! | prs.list | GET /api/v1/prs | read |
//! | prs.get | GET /api/v1/prs/{number} | read |
//! | prs.create | POST /api/v1/prs | write |
//! | prs.merge | POST /api/v1/prs/{number}/merge | write |
//! | prs.close | POST /api/v1/prs/{number}/close | write |
//! | snapshots.list | GET /api/v1/snapshots | read |
//! | workspaces.list | GET /api/v1/workspaces | read |
//! | runs.list | GET /api/v1/repos/{name}/runs | read |
//! | mirror.jobs.list | GET /api/v1/mirror/jobs | read |
//! | mirror.jobs.upsert | POST /api/v1/mirror/jobs | write |
//! | mirror.jobs.delete | DELETE /api/v1/mirror/jobs/{name} | admin |
//! | mirror.run | POST /api/v1/mirror/run | write |
//! | snapshots.export | POST /api/v1/repos/{name}/snapshots/{id}/export | write |
//! | github.config | GET /api/v1/github/config | read |
//! | github.installations | GET /api/v1/github/installations | read |
//! | users.list | GET /api/v1/users | admin |
//! | users.create | POST /api/v1/users | admin |
//! | users.delete | DELETE /api/v1/users/{name} | admin |
//! | me | -- (connection identity) | read |
//! | snapshots.get | -- | read |
//! | tree.list | -- | read |
//! | blob.get | -- | read |
//! | diff.pr | -- | read |
//! | diff.snapshots | -- | read |
//! | diff.file | -- | read |
//! | prs.comments.list | -- | read |
//! | prs.comments.create | -- | write |
//! | prs.reviews.list | -- | read |
//! | prs.review.submit | -- | write |
//! | prs.review.summary | -- | read |
//! | prs.threads.list | -- | read |
//! | prs.threads.get | -- | read |
//! | prs.threads.create | -- | write |
//! | prs.threads.reply | -- | write |
//! | prs.threads.resolve | -- | write |
//! | prs.mergeStatus | -- | read |
//! | labels.list | -- | read |
//! | labels.create | -- | write |
//! | labels.delete | -- | write |
//! | prs.labels.list | -- | read |
//! | prs.labels.bulk | -- | read |
//! | prs.labels.set | -- | write |
//! | milestones.list | -- | read |
//! | milestones.create | -- | write |
//! | milestones.update | -- | write |
//! | milestones.delete | -- | write |
//! | prs.milestone.set | -- | write |
//! | prs.milestone.bulk | -- | read |
//! | prs.assignee.set | -- | write |
//! | prs.reviewers.set | -- | write |
//! | prs.assignee.bulk | -- | read |
//! | prs.reviewers.bulk | -- | read |
//! | prs.update | -- | write |
//! | issues.list | -- | read |
//! | issues.get | -- | read |
//! | issues.create | -- | write |
//! | issues.update | -- | write |
//! | issues.close | -- | write |
//! | issues.reopen | -- | write |
//! | issues.comments.create | -- | write |
//! | issues.labels.set | -- | write |
//! | search.query | -- | read |
//! | activity.events | -- | read |
//! | admin.export | POST /api/v1/admin/export | admin |
//! | refs.resolve | -- | read |
//!
//! Deliberately NOT exposed: github.token (it mints a live GitHub
//! credential; that blast radius stays on the HTTP lane).
//!
//! Five of the browse/diff rows have NO REST twin (`me`, `snapshots.get`,
//! `diff.pr`, `diff.snapshots`, `diff.file`); `blob.get` and `tree.list` do
//! have REST twins (GET /api/v1/blob|tree/{hash}), just with different result
//! shapes. All seven read the object / snapshot / workspace stores directly.
//! Their resolvers ARE the contract: tree.list walks the tree named by `hash`
//! one segment at a time (a missing or non-tree segment is a typed 404);
//! diff.pr answers a merged PR's landed result (`merge_snapshot` against its
//! first parent) or an open PR's pinned base against the head WORKSPACE's
//! current tip, labelling which pair it used; blob.get refuses more than
//! [MAX_RPC_BLOB_BYTES] BEFORE it loads the bytes, so a control-plane blob
//! stays small; diff.file walks BOTH snapshots' trees to one path and answers
//! the line hunks between the two blobs (never a diff of partial content --
//! [diff_file] names the caps), so the console reads a change where the
//! file list already names it.
//!
//! The ten review rows have NO REST twin either (the REST lane gates the
//! merge through the shared `merge_pr` handler; the review records are
//! this lane's). They read and write the review store directly, and the
//! write rows take their author from the CONNECTION identity (`me`'s
//! source) -- a comment, verdict, thread post or resolution is always
//! attributed to the name the credential resolved to, never to a
//! client-supplied one and never to a token. `prs.review.summary` resolves
//! the same policy the merge gate
//! reads (the BASE workspace head's `.noa/policy.toml` -- the trunk the
//! merge lands on, not the author's branch), so the gate the console states
//! is the gate the merge enforces; its `blocking` list is the server's own
//! human-readable reasons, and an unreadable base policy is reported as a
//! closed gate (`required: null`) rather than as no gate at all. Verdicts
//! comments and thread writes are refused on a request that is no longer
//! open; the reads (comments, reviews, the thread list and the one-thread
//! read, summary, merge status) work for closed and merged requests too.
//!
//! The inline review threads (`prs.threads.*`): a thread is an optional
//! anchor (path + 1-based base/head lines + the head tree it was opened on)
//! plus its posts. `prs.threads.list { number, limit?, after? }` answers ONE
//! PAGE of the PR's threads, ordered by id, beside the current head tree
//! hash of the diff pair (the merge snapshot's tree for a merged PR whose
//! merge snapshot is on file, otherwise the head workspace tip's tree --
//! the same identity `PrReview.head` stores; an empty value means the
//! empty-snapshot sentinel); the client derives `outdated` by comparing each
//! anchor's `head_tree` with it, exactly as the merge gate judges an
//! approval. Both the Discussion and the Changes tab poll this list, so the
//! answer is BOUNDED twice over: `limit` defaults to
//! [review_store::DEFAULT_THREADS_LIMIT] and caps at
//! [review_store::MAX_THREADS_LIMIT] (0 or above it is INVALID_PARAMS naming
//! the range), `after` is a thread id opening the page on the first id past
//! it, and `next` is the page's last id while more threads follow (`null` at
//! the end, always on the wire) -- the house `activity.events` cursor shape.
//! Each thread in the page is a `PrThreadSummary`: the stored thread with
//! its posts cut to the newest [review_store::THREAD_RECENT_POSTS] (oldest
//! first within the window) and `posts_truncated` saying whether anything
//! was cut, so a 500-thread PR never serialises every post it holds. The
//! store reads at most `limit + 1` rows for a page (the row past the page
//! only proves the cursor) -- never the whole PR. `prs.threads.get {
//! number, thread }` answers the FULL stored thread, every post included
//! (bounded by [review_store::MAX_THREAD_POSTS]; an unknown id is the typed
//! 404), and reads for closed and merged requests like the list.
//! `prs.threads.create` validates on the wire
//! before the store runs: a sentinel (empty) head refuses an anchored thread,
//! the anchor's `head_tree` must equal the current head tree (a moved head is INVALID_PARAMS with nothing written), and its
//! `path` must be one of the diff pair's changed paths; the store checks at
//! least one 1-based line, the post body rule and the caps. An anchor's
//! `line_text` is DERIVED by the server from the anchor's own side of the
//! pair (`new_line` reads the head blob, otherwise `old_line` the base
//! blob; see [anchor_line_text]), trimmed and capped by the store, empty
//! when the line cannot be read; the request's own `line_text` is accepted
//! and ignored. `prs.threads.reply` appends a post to an existing thread
//! (outdated or resolved threads may still be replied to and a reply never
//! auto-unresolves) and `prs.threads.resolve` sets or clears the resolution
//! with the connection identity as `resolved_by`. Thread writes append
//! `thread.created` / `thread.replied` / `thread.resolved` / `thread.reopened` on the request
//! subject in the SAME write transaction as the thread row (an idempotent
//! resolve changes no row and appends no event); all three are writes and
//! the list and the one-thread read are reads.
//!
//! Both the verdict write and the summary read the PR head workspace's
//! CURRENT tip: a verdict is stamped with that head's tree hash, so an
//! approval only counts while the merge is about the same head (a push
//! makes it `stale` -- reported by the summary, never silently counted),
//! while a `changes_requested` keeps its veto across heads until its
//! requester re-reviews. A missing head workspace or snapshot is the typed
//! 404 the merge path answers.
//!
//! One read row previews the merge gate itself (slice 5b): `prs.mergeStatus {
//! number }` answers `{ mergeable, checks, conflicts, blocking }` from the
//! SAME evaluation `prs.merge` enforces
//! (`pr_handlers::evaluate_merge`), without writing a snapshot, advancing a
//! workspace or touching the record. Each `MergeCheck` is `{ id, ok, detail }`;
//! the stable ids are `state_open`, `workspaces`, `snapshots`,
//! `policy_readable`, `verify_claim`, `approvals`, `conflicts` and
//! `policy_preserved`, in that evaluation order and only the checks that
//! apply (an unreadable base policy stops before the gates; a policy with no
//! `[merge]` table reports `verify_claim` and `approvals` as ok with detail
//! `no gate`, and omits `policy_preserved`; a conflict stops before
//! `policy_preserved`). `mergeable` is every check ok; a malformed base
//! policy, a conflict or a missing workspace is a reported check, NOT an error
//! -- only an unknown PR (typed 404) or an unexpected store fault is an RPC
//! error. `conflicts` lists the conflicting paths; `blocking` lists the
//! human-readable reasons (the approvals check contributes the review gate's
//! own `blocking` array verbatim, matching `prs.merge`'s 422).
//!
//! Six label rows have no REST twin either: the label CATALOG (`labels.*`),
//! the labels attached to one request (`prs.labels.list` / `prs.labels.set`)
//! and the merge-request list's bulk read (`prs.labels.bulk`). The catalog is
//! global: a name is 1..=32 characters matching `^[a-z0-9][a-z0-9-]*$`,
//! stored lowercased so uniqueness is case-insensitive; the colour is
//! `#rrggbb` and the description optional. `labels.list`, `prs.labels.list`
//! and `prs.labels.bulk` are reads; `labels.create`, `labels.delete` and
//! `prs.labels.set` are writes (operator or admin). `prs.labels.set`
//! replaces the request's WHOLE set in one write transaction and refuses any
//! name the catalog does not hold (INVALID_PARAMS naming the unknown ones,
//! nothing written); `labels.delete` cascades to every attachment in the same
//! transaction, so no request is left wearing a label the catalog has
//! forgotten. An unknown request is the typed 404 on both `prs.labels.*`
//! single-request methods; an unknown catalog label on `labels.delete` is the
//! typed 404 too. `prs.labels.bulk { numbers }` answers many requests' labels
//! in one read: duplicates collapse, more than [MAX_BULK_LABEL_PRS] numbers
//! is INVALID_PARAMS stating the cap, and a number with no stored request is
//! SKIPPED (a list page may name a row that vanished) rather than failing the
//! batch; the entries come back sorted by number, with an empty `labels`
//! array for a request that carries none.
//!
//! Six milestone rows have no REST twin either: the milestone CATALOG
//! (`milestones.*`), the one milestone a request points at
//! (`prs.milestone.set`) and the merge-request list's bulk read of that
//! field (`prs.milestone.bulk`). A milestone is `{ name, title,
//! description?, due_us?, state }` with the label name rules (1..=32
//! characters, stored lowercased, uniqueness case-insensitive), a 1..=80
//! character title, an optional due date in Unix microseconds and the
//! state `open` | `closed`. Unlike a request's labels, the milestone is
//! ONE field on the `PrRecord` itself (no join table): `prs.get` and
//! `prs.list` carry it, `prs.list` filters on it (`milestone`, exact
//! match on the stored name), and `prs.milestone.bulk { numbers }` reads
//! a whole list page's worth under the labels.bulk rules. `milestones.list`
//! and `prs.milestone.bulk` are reads; `milestones.create`,
//! `milestones.update`, `milestones.delete` and `prs.milestone.set` are
//! writes (operator or admin). `milestones.update` changes ONLY the fields
//! it is given and clears `description` / `due_us` given as explicit
//! `null`; `prs.milestone.set` checks the catalog and rewrites the record
//! in ONE write transaction (an unknown milestone is INVALID_PARAMS naming
//! it, an unknown request the typed 404, `null` / absent clears) and
//! answers the stored `PrRecord`. `milestones.delete` CASCADES: every
//! request naming the milestone has the field cleared in the same
//! transaction as the catalog delete, and the answer reports how many
//! (`cleared_requests`); an unknown milestone is the typed 404.
//!
//! Four people rows complete the request record (slice 4d): the ONE
//! `assignee` and the `reviewers` list are fields of the `PrRecord` like
//! the milestone, and every name in them is an IDENTITY from the user
//! registry -- a known user name, or the bootstrap identity `bootstrap` --
//! never free text. `prs.assignee.set { number, assignee? }` sets or clears
//! the one assignee and `prs.reviewers.set { number, reviewers }` replaces
//! the whole list (distinct, sorted, at most [MAX_REVIEWERS] raw entries),
//! both in ONE write transaction that checks the registry, both answering
//! the stored `PrRecord`; an unknown user, or the request's own author
//! (`created_by`, else `author`) as a reviewer, is INVALID_PARAMS naming
//! them and nothing is written, and an unknown request is the typed 404.
//! `prs.create` accepts the same two members under the same rules (an
//! unknown name is the replayed 400). `prs.list` filters on them
//! (`assignee` = exact match on the field, `reviewer` = membership in the
//! list) before it paginates, and `prs.assignee.bulk { numbers }` /
//! `prs.reviewers.bulk { numbers }` read a whole list page's worth under
//! the milestone.bulk rules. Deleting a user (`DELETE /api/v1/users/{name}`,
//! or `users.delete` below) CASCADES: every request naming them loses the
//! assignee field and drops them from its reviewers in the same
//! transaction as the registry delete, so the RPC surface can never read a
//! dangling name.
//!
//! One edit row completes the request record (slice 7d): `prs.update {
//! number, title?, body? }` is `issues.update` on the request side. Only the
//! fields it carries change (absent / `null` = keep); each is canonicalised
//! (the title trimmed to 1..=200 characters, the body trimmed and at most
//! [pr_store::MAX_PR_BODY_BYTES] bytes) and a bad one is INVALID_PARAMS naming
//! it with nothing written. An OPEN or CLOSED request is editable (a typo fix
//! on a closed one is legitimate and moves no state) while a MERGED
//! one is immutable history and refused with INVALID_PARAMS naming it (the
//! close lane's rule; the state is decided before any field is looked at).
//! The record rewrite and the `merge_request.updated` event commit in ONE
//! write transaction, attributed to the CONNECTION identity; a no-op (equal
//! fields, or neither field) writes and appends nothing. An unknown request
//! is the typed 404; the answer is the stored `PrRecord`.
//!
//! Two admin rows complete the account administration (slice 7a): they
//! replay the registry writes the two REST user handlers own, so an admin
//! never needs the REST lane for the one write the Users page lacked.
//! `users.create { name, role }` mints a token for a NEW row and answers
//! `{ user, token, created: true, note }`; the SAME name again ROTATES the
//! token and re-applies the given role (`created_us` preserved,
//! `created: false`). The raw token rides that ONE answer only -- the
//! registry stores its sha256, never the token, exactly as `note` says.
//! Because the registry overwrites the role on every create of an existing
//! name, `role` is a REQUIRED member here: the REST route's reader default
//! would silently demote a rotated account. A bad name or role, and the
//! reserved name `bootstrap` (the identity that is never a registry row),
//! is INVALID_PARAMS naming it and writes nothing. `users.delete { name }`
//! replays the cascade above and answers `{ deleted: true, cleared: {
//! assignee, reviewers, verdicts, comments, threads } }` -- the five counts
//! the REST route's bare 204 drops; an unknown name (and `bootstrap`, which
//! is not a
//! row) is the typed 404. Both rows are Admin: the guard refuses a reader
//! AND an operator before any handler runs. Each write appends its event
//! (`user.created` for a NEW row only -- a rotation appends nothing -- and
//! `user.deleted`) in the registry's OWN transaction, attributed to the
//! CONNECTION identity; this lane never double-writes them.
//!
//! Three mirror job management rows (slice 7b) replay the mirror REST
//! handlers so the console's Mirror page never needs the REST lane for its
//! writes. `mirror.jobs.upsert { job: MirrorJob }` (write: operator or
//! admin) replays `POST /api/v1/mirror/jobs` -- the same store validation
//! (a bad name / `remote_url` / `github_slug` / branch list is
//! INVALID_PARAMS carrying the store's own message and writes nothing), the
//! same bookkeeping preservation (an update that omits `last_*` keeps the
//! stored values) and the same repo-catalog lockstep (the job's name is
//! registered as a `mirror` repo row) -- and answers the saved `MirrorJob`
//! exactly as the REST 201 does. `mirror.jobs.delete { name }` is ADMIN,
//! like its destructive REST twin (`DELETE /api/v1/mirror/jobs/{name}`): it
//! replays the SAME shared delete ([mirror::delete_job_guarded]) -- the
//! open-PR guard keeps the repository catalog row (or the open-PR listing
//! could not be read -- fail-closed), the scratch clone is removed, the
//! warnings stay there -- and answers `{ deleted: true, repo_kept }`,
//! where `repo_kept` is true exactly when the repo row was kept because
//! open PRs still reference the name (the REST 204 drops that fact); an
//! unknown name is the typed 404. `mirror.run { job? }` (write) replays
//! `POST /api/v1/mirror/run`'s shared spawn ([mirror::spawn_run]; the wave
//! runs under the engine's RUN_LOCK) and answers `{ started: true }` at
//! once; absent or `null` `job` runs every enabled job, and an UNKNOWN job
//! name is deliberately accepted the same way (the wave starts, the engine
//! logs `unknown job` and returns -- nothing is recorded, there is no row
//! to poll) -- one behaviour with the REST lane, documented on the
//! reference page.
//!
//! One repository catalogue delete row (slice 7f): `repos.delete { name }`
//! is ADMIN, like its destructive REST twin (`DELETE /api/v1/repos/{name}`),
//! and replays the SAME shared guard chain
//! ([repo_registry::delete_repo_guarded]): a ghost name is the typed 404
//! (`repo '<name>' not found`, even when an orphan job or an open PR names
//! it); a live mirror job or any open PRs refuses with the REST route's 409
//! -- INVALID_PARAMS carrying `data.http_status = 409` and the exact same
//! message (`repo '<name>' still has a mirror job; delete the job first` /
//! `repo '<name>' has N open PR(s); close or merge them first`), leaving the
//! row untouched -- and a pass removes the row and its `<name>/` refs in one
//! transaction (the reserved `mirror` row keeps its `mirror/` refs: the row
//! goes, the replica namespace stays) and answers `{ deleted: true }` (the REST 204 drops the
//! field). Unlike `mirror.jobs.delete` there is no `repo_kept` flag: this
//! route REFUSES while open PRs exist rather than keeping the row. A storage
//! failure is the constant internal error. A delete appends no activity
//! event (`repos.delete` sits on the residual list beside `repos.register`).
//!
//! One backup row (slice 7g): `admin.export { out? }` is ADMIN, the twin of
//! `POST /api/v1/admin/export`, and runs the SAME live export
//! ([backup::export_state]) the REST handler owns -- the database copied
//! under a brief write lock, one `git bundle` per mirror scratch, then
//! `manifest.json` with each artifact's sha256. `out` is trimmed; absent or
//! blank lands in the REST route's own default `noa-backup`. It is a path on
//! the SERVER (the export creates it and overwrites files inside it), the
//! REST route's blast radius -- which is why the row is Admin.
//!
//! The export is a DEFERRED operation, never a dispatch: the copy plus the
//! bundles routinely outlive the dispatch stall limit (seconds, a liveness
//! guard and never an upstream budget), so the handler answers at once with
//! the op handle `{ op_id, expires_in }` and the work settles through the
//! op registry. A settled op carries `{ schema, version, out, files: [{ name,
//! sha256, bytes }] }` -- the REST manifest plus the resolved `out` it
//! echoes -- or the failure as INTERNAL_ERROR carrying the export's OWN
//! message (the detail is the admin's diagnostic), never the constant
//! internal shape. A dispatch-window timeout would have been worse than a
//! late answer: the database copy finishes, the bundles keep running and
//! `manifest.json` is never rewritten, so a repeated export leaves a STALE
//! manifest beside a fresh `noa.redb` that fails the restore drill's
//! checksum check. Exporting writes no table, so it appends no activity event.
//!
//! One snapshot export row (slice 7j): `snapshots.export { repo, id }` is the
//! write twin of `POST /api/v1/repos/{name}/snapshots/{id}/export`, replaying
//! the SAME shared guard ([snapshot_export::export_snapshot_guarded]) so both
//! lanes keep one serializer. `repo` names the mirror scratch
//! (`<scratch_dir>/<repo>.git`) and is NOT checked against the repository
//! catalog -- the REST route only checks that the scratch directory exists,
//! and a name whose scratch exists without a catalog row still exports
//! (the shared `validate_export_repo` rule: trimmed, one path segment, no
//! empty / `/` / `\` / NUL / `:` / `.` / `..` -- INVALID_PARAMS here, 400 on
//! the REST twin). `id` is the snapshot
//! id. The answer is `{ commit, ref }` -- the serialized git commit sha and
//! `refs/heads/noa/<workspace>` (the workspace comes from the snapshot record
//! itself). A missing scratch is the typed 404 `no mirrored repo '<repo>'`; a
//! missing snapshot is the typed 404 `snapshot <id> not found` (both
//! INVALID_PARAMS carrying `data.http_status = 404`); a storage or git
//! failure is INTERNAL_ERROR carrying the message the REST 500 body answers
//! (its exact information level, never the constant internal shape). The
//! export writes only the user's mirror scratch (git objects and refs), never
//! a store table, so it appends no activity event and sits on the residual
//! list beside the other unhooked writes.
//!
//! Eight issue rows complete the noa console (slice 4e): the issue tracker,
//! redb-backed like the review and label stores (tables `issues` keyed by
//! auto-increment number, `issue_comments` keyed `(issue, seq)`, and
//! `issue_labels` keyed `(issue, name)`). `issues.list` and `issues.get`
//! are reads; `issues.create`, `issues.update`, `issues.close`,
//! `issues.reopen`, `issues.comments.create` and `issues.labels.set` are
//! writes (operator or admin). The list filters on `project` and `state`
//! (`open` | `closed`, absent or empty = all; any other state is
//! INVALID_PARAMS), answers the issues sorted by number ascending, caps the
//! answer at [MAX_ISSUE_LIST] rows and reports `truncated`; there is no
//! pagination. An issue's project is trimmed 1..=64 characters; its title is
//! trimmed 1..=200 characters and its body at most [issue_store::MAX_ISSUE_BODY_BYTES]
//! bytes; the author is always the CONNECTION identity's name (`me`'s
//! source), never a client-sent one. `issues.update` changes ONLY the fields
//! it is given (absent or `null` = keep; a real change bumps `updated_us`),
//! and `issues.close` / `issues.reopen` set the state: closing a closed
//! issue (or reopening an open one) returns the same record unchanged, a
//! real transition bumps `updated_us`. Comments post as the connection
//! identity under the PR comment body rules (trimmed, non-empty, at most
//! [MAX_COMMENT_BYTES] bytes); the per-issue `seq` is assigned by the store.
//! `issues.labels.set` replaces the issue's WHOLE label set in one write
//! transaction and refuses any name the label catalog does not hold
//! (INVALID_PARAMS naming the unknown ones, nothing written), exactly like
//! `prs.labels.set`; deleting the catalog label (`labels.delete`) cascades
//! to `issue_labels` in the same transaction as well. `issues.get` answers
//! `{ issue, labels, comments }`; an unknown issue is the typed 404 on every
//! single-issue method.
//!
//! One read row searches every corpus at once (slice 5a): `search.query {
//! q, kinds? }` is the console's Search page in ONE call, replacing the
//! client-side fan-out over `repos.list` / `prs.list` / per-repo
//! `runs.list` / `users.list` plus a browser-side filter. The match is a
//! case-insensitive substring test of the trimmed query (1..=200
//! characters) over the fields a human would type -- a project's name and
//! description; a request's title, repo, author and `#number`; an issue's
//! title, body, project, author and `#number`; a label's name and
//! description; a milestone's title, name and description; a run's repo,
//! kind, actor and `#number`, plus the PREFIX of its head sha (pasted
//! leading hex digits); a user's name. Every corpus is read in ONE
//! transaction, all seven in parallel, and capped at [MAX_SEARCH_HITS] hits;
//! the cap bounds the ANSWER, not the scan, so an older run is still found
//! when the newest fifty do not match. Runs have no server-wide list, so
//! their table is scanned directly ([run_registry::RunRegistry::filter]).
//! `kinds` optionally narrows the corpora (`projects` | `merge_requests`
//! | `issues` | `labels` | `milestones` | `runs` | `users`; absent or
//! empty = all; an unknown spelling is INVALID_PARAMS naming it). The
//! account corpus follows `users.list`'s OWN capability, decided per
//! connection: the method itself is a read, and an identity that may not
//! list users gets an empty `users` array with `users_searchable: false` --
//! never a refusal, since the rest of the answer is still worth having. A
//! user hit is `{ name, role }` projected from the stored row
//! ([UserHit]); the token hash never leaves the registry.
//!
//! One further read row is the console's Activity page (slice 6a):
//! `activity.events { limit?, before?, kinds?, actor? }` answers the
//! server-side activity log -- one append-only table every hooked write
//! appends to, so the page no longer fans out over `repos.list` +
//! `prs.list` + `snapshots.list` + ten `runs.list` calls and merges in
//! the browser. The kinds are stable strings (`merge_request.created` /
//! `.closed` / `.merged`, `review.submitted`, `comment.created` -- ONE
//! kind, the subject says whether it is a request's or an issue's --
//! `thread.created` / `.replied` / `.resolved` / `.reopened`,
//! `issue.created` / `.updated` / `.closed` / `.reopened`, `label.created`
//! / `.deleted`, `milestone.created` / `.updated` / `.deleted`,
//! `assignee.set`, `reviewers.set`, `user.created` / `.deleted`); each
//! record is `{ id, kind, actor, subject, title, created_us }` with the
//! actor the identity the write was attributed to. The event rides the
//! mutation's OWN write transaction wherever the store makes that natural
//! (every HOOKED store write above except `merge_pr` / `close_pr`, which
//! record right after their last write and only log a failure -- never fail
//! the user's action over an activity row). A write that changes nothing
//! appends nothing. NOT hooked yet (residuals): `prs.labels.set`,
//! `issues.labels.set`, `prs.milestone.set`, `repos.register` / `.delete`,
//! and the mirror job management writes (`mirror.jobs.upsert` /
//! `mirror.jobs.delete` / `mirror.run` and their REST twins), and
//! `snapshots.export` (it writes only the user's mirror scratch -- git
//! objects and refs -- never a store table). Account
//! events (`user.created` / `user.deleted`) are visible only to a role
//! that may read `users.list` (admin): the STORE SCAN skips them for
//! everyone else before the page is counted and before the probe row, and a
//! cursor naming a hidden row is refused as unknown -- so a reader asking
//! `kinds: ["user.created"]` gets an empty page with NO `next`, and no
//! page's cursor can account for hidden rows.
//! `limit` defaults to [event_store::DEFAULT_ACTIVITY_LIMIT] and caps at
//! [event_store::MAX_ACTIVITY_LIMIT] (0 or above it is INVALID_PARAMS);
//! `before` is a cursor id (`<day>:<seq>`, the previous page's `next`)
//! answering only events strictly older, and a malformed or unknown cursor
//! (one the manual retention prune removed) is INVALID_PARAMS. `kinds`
//! optionally narrows the page to exact kind spellings (deduped; absent or
//! empty = all; an unknown spelling is INVALID_PARAMS naming it and the
//! closed [event_store::EventKind::ALL] set) and `actor` to one exact
//! identity name (trimmed; blank = all; at most
//! [event_store::MAX_ACTIVITY_ACTOR_CHARS] characters); both combine with
//! each other and with `before` / `limit` (AND). The filter runs BEFORE
//! paging: matching rows fill the page and the scan reads the rows it
//! skips. `next` is the id of the page's last returned row, `null` only
//! once the scan reached the start of the table with no older matching row
//! stored -- never an empty trailing page. Retention is manual:
//! `EventStore::prune_before` is exposed and tested, no timer calls it.
//!
//! Two further read rows have no REST twin either: `repos.refs.list` derives
//! a repo's branches and tags from the shared RefStore -- branches are
//! `mirror/<repo>/<rest>` where `<rest>` starts with neither `tags/` nor `pr/`,
//! tags are `mirror/<repo>/tags/<tag>`; branches sort default branch first then
//! alphabetical, tags alphabetically, and a dangling branch tip answers
//! `head_commit: null` without dropping the row. `repos.commits` resolves the
//! request's `ref` (default: the repo entry's default branch) as a branch
//! (`mirror/<repo>/<ref>`) first and a tag (`mirror/<repo>/tags/<ref>`) second,
//! then walks the snapshot DAG from the tip through ALL parents (BFS, deduped
//! by id), sorting newest timestamp first (snapshot id breaks ties), and
//! answers the first `limit` commits (default 30, ceiling 200; 0 or above the
//! ceiling is INVALID_PARAMS) with `truncated` when more reachable commits
//! exist. An unknown repo or ref is the typed 404; a dangling tip snapshot is
//! the typed 404 too, while a missing ancestor ends that branch of the walk.
//!
//! One read row resolves the references a rendered body carries (slice
//! 7i): `refs.resolve { refs: [{ kind, value }] }` is the server-side half
//! of turning `#7`, `!7` and `@name` in a description or a comment into
//! links. Merge requests and issues live in SEPARATE stores with
//! INDEPENDENT number spaces, so a bare `#7` is ambiguous -- an issue, a
//! merge request, both or neither -- and the console never guesses: it asks
//! here and links only what resolved. Both `#N` and `!N` are `kind:
//! "number"` (the client decides which spelling it asks about); the answer
//! carries the issue AND the merge request stored under that number, each as
//! `{ number, title }` or `null`, so `#7` may resolve to two targets (the
//! console then renders two anchors) and `!7` to the merge request alone. A
//! `kind: "user"` entry is matched EXACTLY (case-sensitive) against the
//! registry's own name rule (`user_registry::validate_name`, plus the
//! bootstrap identity, which is never a row but is an identity a body may
//! name); a badly spelled name answers `user: null`, never an error. The
//! no-leak decision: a user resolution is `{ name }` and nothing else -- no
//! role, no creation time, no token material -- and the row is a Read like
//! the bodies it decorates (`users.list` stays Admin): a comment already
//! shows the name, so resolving it to a known identity reveals nothing the
//! body did not. What a reader does gain is an exact-match existence probe
//! (a name a body never showed), bounded to [MAX_RESOLVE_REFS] names per
//! call with no prefix or listing -- the same fact every artifact that
//! account authored already shows, and no more. At most [MAX_RESOLVE_REFS]
//! refs per call (counted raw, before duplicates collapse; more is
//! INVALID_PARAMS stating the cap); a `number` value must be the canonical
//! decimal spelling of a positive integer (ASCII digits, no sign, no leading
//! zero; anything else is INVALID_PARAMS naming the value); the answer is
//! one `{ kind, value, issue, merge_request, user }` per input, in the input's
//! order, with every target `null` for the members that do not apply. A store
//! fault is the constant internal error; nothing is written, so no event is
//! appended.
//!
//! Auth: the same credential the REST lane accepts, carried as
//! Authorization: Bearer <token>, or as the token query parameter ON A
//! WEBSOCKET UPGRADE ONLY -- a browser WebSocket cannot set a header, and the
//! fleet client appends the token to the dial URL. A plain POST carrying
//! `?token=` is refused like a credential-less one: the HTTP lane has always
//! used the header, and a token in a POST URL would sit in the reverse
//! proxy's access log for no benefit. The resolved identity rides the
//! connection as [NoaIdentity];
//! [required_capability] decides per method, and it is deliberately total: an
//! unknown name falls back to the most restricted capability instead of
//! inheriting whatever a neighbour had.
//!
//! The generated TypeScript contract for these types lives under
//! packages/webui/src/bindings (ts-rs). That directory is a build artifact:
//! it is produced by cargo test and never hand edited.

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::{
    body::Body,
    extract::{Extension, Path, Query, State},
    http::{HeaderMap, Request as HttpRequest, StatusCode, Uri},
    response::{IntoResponse, Response},
    Json,
};
use plana::jsonrpc::{error_codes, JsonRpcError};
use plana_rpc_server::{
    AuthContext, BroadcastHub, DeferredOps, PendingOps, Principal, RpcRequestCtx, RpcServer,
    RpcServerConfig, WireMetrics,
};

use super::{
    backup, constant_time_eq,
    event_store::{self, EventHook, EventKind, EventRecord},
    github_broker,
    handlers::{self, AppState, PaginationParams},
    health,
    issue_store::{self, IssueComment, IssueRecord},
    label_store::{self, LabelRecord},
    milestone_store::{self, MilestonePatch, MilestoneRecord, MilestoneState},
    mirror,
    mirror_store::MirrorJob,
    policy::{unreadable_reason, PolicyRead},
    pr_handlers::{self, CreatePrBody, ListPrsParams, MergePrBody},
    pr_people::{self, MAX_REVIEWERS},
    pr_store::{self, PeopleCascade, PrFilters, PrRecord},
    repo_registry::{self, RegisterRepoBody, RepoDeleteError, RepoEntry},
    review_store::{
        refusal_message, tally, PrComment, PrReview, PrThreadSummary, ReviewGate, ReviewVerdict,
        ThreadAnchor, DEFAULT_THREADS_LIMIT, MAX_THREADS_LIMIT,
    },
    run_registry::{self, ListRunsParams, RunRecord},
    snapshot_export::{self, ExportRefusal},
    user_registry::{self, Identity, UserRecord},
};

use crate::{
    error::{is_object_not_found, is_snapshot_not_found},
    object::{BlobId, EntryKind, ObjectStore, TreeEntry, TreeId},
    refs::RefStore,
    snapshot::{diff_snapshots_recursive, DiffKind, FileDiff, Snapshot, SnapshotId, SnapshotStore},
};

/// The path the WS upgrade and the HTTP POST fallback share. It is also the
/// default rpcPath of the fleet RPC client, so a client needs no
/// configuration.
pub const RPC_PATH: &str = "/api/rpc";

/// The largest handler body this lane will buffer before mapping it to a JSON
/// value: the profile's default `max_message_bytes` (4 MiB). A body past
/// it could never fit a reply message anyway, and control-plane JSON is far
/// smaller — bulk artifact payloads stay on /api/v1 (blobs are not RPC
/// material). A body that cannot be read whole is an ERROR, never a
/// silently truncated result.
const MAX_REPLAY_BODY: usize = 4 * 1024 * 1024;

/// The connection identity established by the auth hook.
///
/// It wraps the same Identity the REST middleware inserts into request
/// extensions, so both transports agree on names, roles and the
/// can_read / can_write / can_admin ladder.
#[derive(Clone)]
pub struct NoaIdentity(pub Arc<Identity>);

/// The capability one RPC method requires. Read is the floor for any
/// authenticated identity, Write is operator-or-admin, Admin is admin only --
/// the same three tiers the REST role matrix uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    /// Any authenticated identity (every role can read).
    Read,
    /// operator or admin.
    Write,
    /// admin only.
    Admin,
}

impl Capability {
    fn allows(self, identity: &Identity) -> bool {
        match self {
            Capability::Read => identity.can_read(),
            Capability::Write => identity.can_write(),
            Capability::Admin => identity.can_admin(),
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Capability::Read => "read",
            Capability::Write => "write",
            Capability::Admin => "admin",
        }
    }
}

/// Every method this server registers, with the capability it requires.
///
/// ONE source for both the guard and the documentation table above. The
/// dispatcher's own built-in collection methods (op.*, event.*, ops.*) are
/// not listed on purpose; see [required_capability].
pub const METHOD_TABLE: [(&str, Capability); 72] = [
    ("system.health", Capability::Read),
    ("repos.list", Capability::Read),
    ("repos.get", Capability::Read),
    ("repos.register", Capability::Write),
    // The repository catalogue delete (slice 7f): the ADMIN twin of the
    // destructive REST route, replaying its shared guard chain (live mirror
    // job / open PR refusals, ghost 404).
    ("repos.delete", Capability::Admin),
    ("repos.refs.list", Capability::Read),
    ("repos.commits", Capability::Read),
    ("prs.list", Capability::Read),
    ("prs.get", Capability::Read),
    ("prs.create", Capability::Write),
    ("prs.merge", Capability::Write),
    ("prs.close", Capability::Write),
    ("snapshots.list", Capability::Read),
    ("workspaces.list", Capability::Read),
    ("runs.list", Capability::Read),
    ("mirror.jobs.list", Capability::Read),
    // Mirror job management (slice 7b): upsert and manual run are writes
    // (operator or admin) replaying the REST handlers; the delete replays
    // the ADMIN destructive REST route, and its answer surfaces whether
    // the repo catalog row was kept for open PRs.
    ("mirror.jobs.upsert", Capability::Write),
    ("mirror.jobs.delete", Capability::Admin),
    ("mirror.run", Capability::Write),
    // The snapshot export (slice 7j): the write twin of the REST route --
    // serializes one snapshot into the mirror scratch (`<repo>.git`),
    // mutating the user's scratch clone's git objects and refs, so Write
    // (operator or admin) like the REST route's POST gate.
    ("snapshots.export", Capability::Write),
    ("github.config", Capability::Read),
    ("github.installations", Capability::Read),
    ("users.list", Capability::Admin),
    // Account administration (slice 7a): the token mint / rotation and the
    // cascading delete, replaying the registry writes the REST user
    // handlers own. Admin only, like the list they sit beside.
    ("users.create", Capability::Admin),
    ("users.delete", Capability::Admin),
    // The browse/diff group: read-only resolvers over the object, snapshot,
    // workspace and PR stores. Adding a row here is what makes the guard pass
    // a reader (see [required_capability]).
    ("me", Capability::Read),
    ("snapshots.get", Capability::Read),
    ("tree.list", Capability::Read),
    ("blob.get", Capability::Read),
    ("diff.pr", Capability::Read),
    ("diff.snapshots", Capability::Read),
    ("diff.file", Capability::Read),
    // The review group (slice 3c): the PR's comments and verdicts. Reading
    // them is part of the read surface; posting a comment or a verdict is
    // a write, attributed to the connection identity.
    ("prs.comments.list", Capability::Read),
    ("prs.comments.create", Capability::Write),
    ("prs.reviews.list", Capability::Read),
    ("prs.review.submit", Capability::Write),
    ("prs.review.summary", Capability::Read),
    // The inline review threads (slice 7k): reading a PR's threads is part
    // of the read surface; opening one, replying and resolving are writes,
    // attributed to the connection identity. `threads.list` (paged, its
    // posts windowed) and `threads.get` (one thread, every post) also answer
    // for merged and closed requests; the three writes require an open one.
    ("prs.threads.list", Capability::Read),
    ("prs.threads.get", Capability::Read),
    ("prs.threads.create", Capability::Write),
    ("prs.threads.reply", Capability::Write),
    ("prs.threads.resolve", Capability::Write),
    // The merge preview (slice 5b): the same gate `prs.merge` enforces,
    // reported check by check without the writes. A read.
    ("prs.mergeStatus", Capability::Read),
    // The label group (slice 4a): the global catalog and each request's
    // attachments. Listing either is read; creating/deleting a catalog label
    // and replacing a request's set are writes.
    ("labels.list", Capability::Read),
    ("labels.create", Capability::Write),
    ("labels.delete", Capability::Write),
    ("prs.labels.list", Capability::Read),
    ("prs.labels.bulk", Capability::Read),
    ("prs.labels.set", Capability::Write),
    // The milestone group (slice 4c): the catalog, the one milestone a
    // request points at, and the list's bulk read of that field. Reading
    // either is read; the catalog writes and setting a request's
    // milestone are writes.
    ("milestones.list", Capability::Read),
    ("milestones.create", Capability::Write),
    ("milestones.update", Capability::Write),
    ("milestones.delete", Capability::Write),
    ("prs.milestone.set", Capability::Write),
    ("prs.milestone.bulk", Capability::Read),
    // The people group (slice 4d): the one assignee and the reviewers of a
    // request, both fields of its record and both checked against the user
    // registry. The list's bulk reads are read; setting either field is a
    // write.
    ("prs.assignee.set", Capability::Write),
    ("prs.reviewers.set", Capability::Write),
    ("prs.assignee.bulk", Capability::Read),
    ("prs.reviewers.bulk", Capability::Read),
    // The request's own title and description (slice 7d): a write that
    // changes only the fields it is given, in one transaction with its
    // `merge_request.updated` event. A merged request is refused by the
    // store; an open or closed one is editable.
    ("prs.update", Capability::Write),
    // The issue group (slice 4e): the issue tracker, its comments and label
    // attachments. Listing and reading an issue are read; creating,
    // updating, changing state, commenting and replacing the label set are
    // writes.
    ("issues.list", Capability::Read),
    ("issues.get", Capability::Read),
    ("issues.create", Capability::Write),
    ("issues.update", Capability::Write),
    ("issues.close", Capability::Write),
    ("issues.reopen", Capability::Write),
    ("issues.comments.create", Capability::Write),
    ("issues.labels.set", Capability::Write),
    // The search row (slice 5a): every readable corpus in one call. A read,
    // like each corpus it draws from; the account list inside it follows
    // `users.list`'s own capability instead of refusing the whole answer.
    ("search.query", Capability::Read),
    // The activity row (slice 6a): the server-side log the Activity page
    // reads newest first, one call, instead of a client-side fan-out.
    ("activity.events", Capability::Read),
    // The backup export (slice 7g): the admin twin of the REST export
    // route -- a live state snapshot copied onto the SERVER's filesystem,
    // which is the blast radius that keeps it Admin.
    ("admin.export", Capability::Admin),
    // The reference resolver (slice 7i): the server-side half of linking
    // `#N` / `!N` / `@name` inside a rendered body. A read, like the
    // issues and requests it resolves and like the bodies it decorates.
    ("refs.resolve", Capability::Read),
];

/// The capability a method requires. TOTAL by construction: an unknown name
/// (op.status, event.subscribe, a typo, a method a later slice forgot to
/// list) requires Admin, so this table cannot leak access by omission.
pub fn required_capability(method: &str) -> Capability {
    METHOD_TABLE
        .iter()
        .find(|(name, _)| *name == method)
        .map_or(Capability::Admin, |(_, capability)| *capability)
}

/// The mounted /api/rpc router plus the server-global handles a caller may
/// need later.
pub struct RpcMount {
    /// The router to merge on the OUTSIDE of the REST bearer layer.
    pub router: axum::Router,
    /// Handles captured before mount_at consumes the server.
    pub handles: RpcHandles,
}

/// The handles every adopter of the framework collects before mounting.
pub struct RpcHandles {
    /// Dual-read wire counters: legacy_frames is the number a later switch to
    /// strict wire mode is judged by.
    pub wire_metrics: WireMetrics,
    /// The server-global deferred-operation registry (settle work started
    /// outside a dispatch once a slow method lands).
    pub deferred: DeferredOps,
    /// The authoritative op registry behind op.status / op.cancel.
    pub pending: PendingOps,
    /// The broadcast event hub; None because this slice mounts no fan-out.
    pub hub: Option<BroadcastHub>,
}

/// Build the /api/rpc router (WS upgrade + HTTP POST fallback).
///
/// The caller MUST merge [RpcMount::router] after the REST sub-router has
/// taken its auth_middleware layer: an axum layer only covers the routes that
/// already exist, which is what keeps this lane structurally outside the
/// bearer middleware (browser WebSockets authenticate with the token query
/// parameter, and a bearer-only middleware would 401 every one of them).
pub fn mount(state: AppState) -> anyhow::Result<RpcMount> {
    let auth_state = state.clone();
    // Startup configuration, never re-read while running: a service must not
    // change its mind about which frames it accepts mid-flight. A rejected
    // PLANA_RPC_* value FAILS the start — the framework's own rule — instead
    // of silently booting on defaults the operator never asked for.
    let config = RpcServerConfig::from_env()
        .map_err(|e| anyhow::anyhow!("PLANA_RPC_* configuration rejected: {e}"))?;

    let server = RpcServer::builder()
        .config(config)
        .auth(move |headers: &HeaderMap, uri: &Uri| {
            let state = auth_state.clone();
            // The one-time ticket (`?ticket=`, L14663): the browser mints it
            // over the HTTP lane (which carries the bearer in a header) and
            // dials with it in the URL instead of the bearer, so the URL a
            // proxy logs holds a single-use 30-second credential. Read here,
            // BEFORE the await, so the spend happens on the connection's own
            // future; a ticket that resolves to nobody is a refusal, never a
            // fall-through to the bearer forms.
            let ticket = crate::server::rpc_tickets::upgrade_ticket(headers, uri);
            let ticket_state = ticket.as_ref().map(|_| state.clone());
            // Both carriages are the same credential, carried differently: the
            // header a CLI client (and the browser's HTTP POST lane) sets, and
            // the query parameter ONLY a browser WebSocket upgrade must use --
            // a browser cannot set headers on a WebSocket dial. A plain POST
            // never needs the query form, and a token in a POST URL would sit
            // in the reverse proxy's access log, so on a POST the query is NOT
            // read: a credential there is refused like a missing one.
            // Extract owned data BEFORE the await -- this hook's future is
            // 'static.
            let presented = headers
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Bearer "))
                .map(|value| value.trim().to_owned())
                .or_else(|| upgrade_token(headers, uri));
            // The rate limit is NOT applied here: this hook sees neither the
            // peer address nor a trustworthy client identity, so a key
            // derived from headers alone would let a caller mint a fresh
            // budget per request (and, with no headers at all, collapse
            // everyone into one bucket). The limiter runs one layer out, on
            // the request, keyed exactly like the REST lane — see
            // `rate_limit_rpc`.
            async move {
                if let Some(ticket) = ticket {
                    let Some(identity) = ticket_state
                        .as_ref()
                        .and_then(|s| s.rpc_tickets.spend(&ticket))
                    else {
                        return Err(JsonRpcError::new(
                            error_codes::AUTH_ERROR,
                            "unknown, spent or expired ticket",
                        ));
                    };
                    return Ok(Arc::new(NoaIdentity(Arc::new(identity))) as AuthContext);
                }
                // Parity with the REST middleware, fail closed: an
                // instance without a configured API token accepts no
                // credential at all.
                if state.api_token.is_empty() {
                    tracing::warn!("NOA_API_TOKEN not set - refusing all RPC credentials");
                    return Err(JsonRpcError::new(
                        error_codes::AUTH_ERROR,
                        "this server has no API token configured",
                    ));
                }
                let Some(token) = presented.filter(|token| !token.is_empty()) else {
                    return Err(JsonRpcError::new(
                        error_codes::AUTH_ERROR,
                        "missing credential: send Authorization: Bearer <token>, or ?token=<token> on a WebSocket upgrade",
                    ));
                };
                // The bootstrap token is noa's machine credential; every other
                // token resolves through the user table, constant-time on the
                // hash. An EMPTY configured token must never match an empty
                // presented one -- that would hand the admin identity to an
                // anonymous caller.
                let identity = if !state.api_token.is_empty()
                    && constant_time_eq(token.as_bytes(), state.api_token.as_bytes())
                {
                    Some(Identity::bootstrap())
                } else {
                    state.user_registry.resolve(&token).await
                };
                let Some(identity) = identity else {
                    return Err(JsonRpcError::new(error_codes::AUTH_ERROR, "unknown token"));
                };
                Ok(Arc::new(NoaIdentity(Arc::new(identity))) as AuthContext)
            }
        })
        .principal(|auth: &AuthContext| {
            auth.downcast_ref::<NoaIdentity>()
                .map(|identity| Principal::new(identity.0.name.clone()))
        })
        .guard(|auth: AuthContext, method: &str, _params: &Value| {
            let method = method.to_owned();
            async move {
                let Some(identity) = auth.downcast_ref::<NoaIdentity>() else {
                    return Err(JsonRpcError::new(
                        error_codes::AUTH_ERROR,
                        "authentication required",
                    ));
                };
                let capability = required_capability(&method);
                if capability.allows(&identity.0) {
                    Ok(())
                } else {
                    Err(JsonRpcError::new(
                        error_codes::AUTH_ERROR,
                        format!(
                            "identity '{}' lacks '{}' for {method}",
                            identity.0.name,
                            capability.as_str()
                        ),
                    ))
                }
            }
        })
        .method_ctx("system.health", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    no_params(&ctx.params)?;
                    finish_response(health(State(state)).await.into_response()).await
                }
            }
        })
        .method_ctx("repos.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    no_params(&ctx.params)?;
                    finish_response(repo_registry::list_repos(State(state)).await).await
                }
            }
        })
        .method_ctx("repos.get", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: RepoNameParams = parse_params(ctx.params)?;
                    finish_response(repo_registry::get_repo(State(state), Path(params.name)).await)
                        .await
                }
            }
        })
        .method_ctx("repos.register", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let body: RegisterRepoBody = parse_params(ctx.params)?;
                    // The REST handler takes the raw object because it has two
                    // registration modes and maps their errors itself; hand it
                    // the parsed shape so both lanes validate the same fields.
                    let payload = serde_json::to_value(&body).map_err(|e| {
                        JsonRpcError::internal_error(&format!("repos.register body: {e}"))
                    })?;
                    finish_response(repo_registry::register_repo(State(state), Json(payload)).await)
                        .await
                }
            }
        })
        .method_ctx("repos.delete", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: RepoNameParams = parse_params(ctx.params)?;
                    repo_delete(&state, params).await
                }
            }
        })
        .method_ctx("repos.refs.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: RepoRefsParams = parse_params(ctx.params)?;
                    repo_refs_list(&state, params).await
                }
            }
        })
        .method_ctx("repos.commits", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: RepoCommitsParams = parse_params(ctx.params)?;
                    repo_commits(&state, params).await
                }
            }
        })
        .method_ctx("prs.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: ListPrsParams = parse_params(ctx.params)?;
                    finish(
                        pr_handlers::list_prs(State(state), Query(params))
                            .await
                            .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        .method_ctx("prs.get", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PrNumberParams = parse_params(ctx.params)?;
                    finish(
                        pr_handlers::get_pr(State(state), Path(params.number))
                            .await
                            .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        .method_ctx("prs.create", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    // The creator's identity is stamped by the handler over
                    // whatever the params carry, exactly as the REST
                    // middleware's extension is: `prs.create` with a
                    // client-sent `created_by` must not choose who the
                    // review gate excludes.
                    let identity = ctx
                        .auth::<NoaIdentity>()
                        .map(|identity| (*identity.0).clone())
                        .ok_or_else(|| {
                            JsonRpcError::new(error_codes::AUTH_ERROR, "authentication required")
                        })?;
                    let body: CreatePrBody = parse_params(ctx.params)?;
                    finish(
                        pr_handlers::create_pr(State(state), Extension(identity), Json(body))
                            .await
                            .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        .method_ctx("prs.merge", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    // The identity the `merge_request.merged` event is
                    // attributed to, replayed as the REST middleware's
                    // extension (the handler reads it the same way); read
                    // before the params consume the context.
                    let identity = ctx
                        .auth::<NoaIdentity>()
                        .map(|identity| (*identity.0).clone());
                    let params: MergePrParams = parse_params(ctx.params)?;
                    let body = MergePrBody {
                        squash: params.squash,
                    };
                    finish(
                        pr_handlers::merge_pr(
                            State(state),
                            Path(params.number),
                            identity.map(Extension),
                            Json(body),
                        )
                        .await
                        .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        .method_ctx("prs.close", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    // As above: the `merge_request.closed` actor, read
                    // before the params consume the context.
                    let identity = ctx
                        .auth::<NoaIdentity>()
                        .map(|identity| (*identity.0).clone());
                    let params: PrNumberParams = parse_params(ctx.params)?;
                    finish(
                        pr_handlers::close_pr(
                            State(state),
                            Path(params.number),
                            identity.map(Extension),
                        )
                        .await
                        .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        .method_ctx("snapshots.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PaginationParams = parse_params(ctx.params)?;
                    finish(
                        handlers::list_snapshots(State(state), Query(params))
                            .await
                            .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        .method_ctx("workspaces.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PaginationParams = parse_params(ctx.params)?;
                    finish(
                        handlers::list_workspaces(State(state), Query(params))
                            .await
                            .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        // --- browse/diff: read-only resolvers, no REST handler to replay ---
        .method_ctx("me", |ctx: RpcRequestCtx| async move {
            no_params(&ctx.params)?;
            let Some(identity) = ctx.auth::<NoaIdentity>() else {
                return Err(JsonRpcError::new(
                    error_codes::AUTH_ERROR,
                    "authentication required",
                ));
            };
            // The identity the CONNECTION resolved to -- never the credential
            // it resolved from, and never a token echo. [MeResult] is the
            // contract, so a widened answer would change the exported type.
            wire_result(
                &MeResult {
                    name: identity.0.name.clone(),
                    role: identity.0.role.clone(),
                },
                "me",
            )
        })
        .method_ctx("snapshots.get", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: SnapshotGetParams = parse_params(ctx.params)?;
                    snapshot_get(&state, params).await
                }
            }
        })
        .method_ctx("tree.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: TreeListParams = parse_params(ctx.params)?;
                    tree_list(&state, params).await
                }
            }
        })
        .method_ctx("blob.get", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: BlobGetParams = parse_params(ctx.params)?;
                    blob_get(&state, params).await
                }
            }
        })
        .method_ctx("diff.pr", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: DiffPrParams = parse_params(ctx.params)?;
                    diff_pr(&state, params).await
                }
            }
        })
        .method_ctx("diff.snapshots", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: DiffSnapshotsParams = parse_params(ctx.params)?;
                    diff_snapshots_rpc(&state, params).await
                }
            }
        })
        .method_ctx("diff.file", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: DiffFileParams = parse_params(ctx.params)?;
                    diff_file(&state, params).await
                }
            }
        })
        // --- review: comments and verdicts, the author from the connection ---
        .method_ctx("prs.comments.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PrNumberParams = parse_params(ctx.params)?;
                    comments_list(&state, params).await
                }
            }
        })
        .method_ctx("prs.comments.create", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let author = connection_name(&ctx)?;
                    let params: PrCommentCreateParams = parse_params(ctx.params)?;
                    comment_create(&state, params, &author).await
                }
            }
        })
        .method_ctx("prs.reviews.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PrNumberParams = parse_params(ctx.params)?;
                    reviews_list(&state, params).await
                }
            }
        })
        .method_ctx("prs.review.submit", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let author = connection_name(&ctx)?;
                    let params: PrReviewSubmitParams = parse_params(ctx.params)?;
                    review_submit(&state, params, &author).await
                }
            }
        })
        .method_ctx("prs.review.summary", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PrNumberParams = parse_params(ctx.params)?;
                    review_summary_rpc(&state, params).await
                }
            }
        })
        .method_ctx("prs.threads.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PrThreadsListParams = parse_params(ctx.params)?;
                    threads_list(&state, params).await
                }
            }
        })
        .method_ctx("prs.threads.get", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PrThreadGetParams = parse_params(ctx.params)?;
                    thread_get(&state, params).await
                }
            }
        })
        .method_ctx("prs.threads.create", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let author = connection_name(&ctx)?;
                    let params: PrThreadCreateParams = parse_params(ctx.params)?;
                    thread_create(&state, params, &author).await
                }
            }
        })
        .method_ctx("prs.threads.reply", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let author = connection_name(&ctx)?;
                    let params: PrThreadReplyParams = parse_params(ctx.params)?;
                    thread_reply(&state, params, &author).await
                }
            }
        })
        .method_ctx("prs.threads.resolve", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let author = connection_name(&ctx)?;
                    let params: PrThreadResolveParams = parse_params(ctx.params)?;
                    thread_resolve(&state, params, &author).await
                }
            }
        })
        .method_ctx("prs.mergeStatus", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PrNumberParams = parse_params(ctx.params)?;
                    merge_status_rpc(&state, params).await
                }
            }
        })
        // --- labels: the catalog and the request's attachments ---
        .method_ctx("labels.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    no_params(&ctx.params)?;
                    labels_list(&state).await
                }
            }
        })
        .method_ctx("labels.create", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let actor = connection_name(&ctx)?;
                    let params: LabelCreateParams = parse_params(ctx.params)?;
                    label_create(&state, params, &actor).await
                }
            }
        })
        .method_ctx("labels.delete", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let actor = connection_name(&ctx)?;
                    let params: LabelDeleteParams = parse_params(ctx.params)?;
                    label_delete(&state, params, &actor).await
                }
            }
        })
        .method_ctx("prs.labels.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PrNumberParams = parse_params(ctx.params)?;
                    pr_labels_list(&state, params).await
                }
            }
        })
        .method_ctx("prs.labels.bulk", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PrLabelsBulkParams = parse_params(ctx.params)?;
                    pr_labels_bulk(&state, params).await
                }
            }
        })
        .method_ctx("prs.labels.set", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PrLabelsSetParams = parse_params(ctx.params)?;
                    pr_labels_set(&state, params).await
                }
            }
        })
        // --- milestones: the catalog and the request's one milestone ---
        .method_ctx("milestones.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    no_params(&ctx.params)?;
                    milestones_list(&state).await
                }
            }
        })
        .method_ctx("milestones.create", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let actor = connection_name(&ctx)?;
                    let params: MilestoneCreateParams = parse_params(ctx.params)?;
                    milestone_create(&state, params, &actor).await
                }
            }
        })
        .method_ctx("milestones.update", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let actor = connection_name(&ctx)?;
                    let params: MilestoneUpdateParams = parse_params(ctx.params)?;
                    milestone_update(&state, params, &actor).await
                }
            }
        })
        .method_ctx("milestones.delete", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let actor = connection_name(&ctx)?;
                    let params: MilestoneDeleteParams = parse_params(ctx.params)?;
                    milestone_delete(&state, params, &actor).await
                }
            }
        })
        .method_ctx("prs.milestone.set", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PrMilestoneSetParams = parse_params(ctx.params)?;
                    pr_milestone_set(&state, params).await
                }
            }
        })
        .method_ctx("prs.milestone.bulk", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PrMilestoneBulkParams = parse_params(ctx.params)?;
                    pr_milestone_bulk(&state, params).await
                }
            }
        })
        // --- people: the request's assignee and reviewers ---
        .method_ctx("prs.assignee.set", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let actor = connection_name(&ctx)?;
                    let params: PrAssigneeSetParams = parse_params(ctx.params)?;
                    pr_assignee_set(&state, params, &actor).await
                }
            }
        })
        .method_ctx("prs.reviewers.set", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let actor = connection_name(&ctx)?;
                    let params: PrReviewersSetParams = parse_params(ctx.params)?;
                    pr_reviewers_set(&state, params, &actor).await
                }
            }
        })
        .method_ctx("prs.assignee.bulk", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PrPeopleBulkParams = parse_params(ctx.params)?;
                    pr_assignee_bulk(&state, params).await
                }
            }
        })
        .method_ctx("prs.reviewers.bulk", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: PrPeopleBulkParams = parse_params(ctx.params)?;
                    pr_reviewers_bulk(&state, params).await
                }
            }
        })
        // --- the request's own title and description ---
        .method_ctx("prs.update", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let actor = connection_name(&ctx)?;
                    let params: PrUpdateParams = parse_params(ctx.params)?;
                    pr_update(&state, params, &actor).await
                }
            }
        })
        // --- issues: the issue tracker, comments and label attachments ---
        .method_ctx("issues.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: IssuesListParams = parse_params(ctx.params)?;
                    issues_list(&state, params).await
                }
            }
        })
        .method_ctx("issues.get", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: IssueNumberParams = parse_params(ctx.params)?;
                    issues_get(&state, params).await
                }
            }
        })
        .method_ctx("issues.create", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let author = connection_name(&ctx)?;
                    let params: IssueCreateParams = parse_params(ctx.params)?;
                    issue_create(&state, params, &author).await
                }
            }
        })
        .method_ctx("issues.update", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let actor = connection_name(&ctx)?;
                    let params: IssueUpdateParams = parse_params(ctx.params)?;
                    issue_update(&state, params, &actor).await
                }
            }
        })
        .method_ctx("issues.close", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let actor = connection_name(&ctx)?;
                    let params: IssueNumberParams = parse_params(ctx.params)?;
                    issue_set_state(&state, params, "closed", "issues.close", &actor).await
                }
            }
        })
        .method_ctx("issues.reopen", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let actor = connection_name(&ctx)?;
                    let params: IssueNumberParams = parse_params(ctx.params)?;
                    issue_set_state(&state, params, "open", "issues.reopen", &actor).await
                }
            }
        })
        .method_ctx("issues.comments.create", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let author = connection_name(&ctx)?;
                    let params: IssueCommentCreateParams = parse_params(ctx.params)?;
                    issue_comment_create(&state, params, &author).await
                }
            }
        })
        .method_ctx("issues.labels.set", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: IssueLabelsSetParams = parse_params(ctx.params)?;
                    issue_labels_set(&state, params).await
                }
            }
        })
        // --- search: every readable corpus in one call ---
        .method_ctx("search.query", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    // The account corpus follows `users.list`'s own
                    // capability, decided here per connection BEFORE the
                    // params consume the context: a role that may not list
                    // users gets an empty `users` array and
                    // `users_searchable: false`, never a refusal -- the
                    // rest of the answer is still worth having.
                    let users_searchable = ctx.auth::<NoaIdentity>().is_some_and(|identity| {
                        required_capability("users.list").allows(&identity.0)
                    });
                    let params: SearchQueryParams = parse_params(ctx.params)?;
                    search_query(&state, params, users_searchable).await
                }
            }
        })
        .method_ctx("activity.events", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    // Account events follow `users.list`'s own capability, the
                    // same gate search.query's account corpus reads: a role
                    // that may not list accounts does not see who was created
                    // or deleted (or by which admin). Decided per connection
                    // BEFORE the params consume the context.
                    let users_admin = ctx.auth::<NoaIdentity>().is_some_and(|identity| {
                        required_capability("users.list").allows(&identity.0)
                    });
                    let params: ActivityEventsParams = parse_params(ctx.params)?;
                    activity_events(&state, params, users_admin).await
                }
            }
        })
        .method_ctx("runs.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: RunsListParams = parse_params(ctx.params)?;
                    let page = ListRunsParams {
                        limit: params.limit,
                        offset: params.offset,
                    };
                    finish(
                        run_registry::list_runs(State(state), Path(params.repo), Query(page))
                            .await
                            .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        .method_ctx("mirror.jobs.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    no_params(&ctx.params)?;
                    finish(
                        mirror::list_jobs(State(state))
                            .await
                            .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        // Mirror job management (slice 7b): upsert and manual run are
        // writes replaying the REST handlers; the delete is the admin-only
        // REST route's twin (shared delete implementation, surfacing
        // whether the repo catalog row was kept for open PRs).
        .method_ctx("mirror.jobs.upsert", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: MirrorJobUpsertParams = parse_params(ctx.params)?;
                    finish(
                        mirror::upsert_job(State(state), Json(params.job))
                            .await
                            .map(|r| r.into_response()),
                    )
                    .await
                }
            }
        })
        .method_ctx("mirror.jobs.delete", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: MirrorJobDeleteParams = parse_params(ctx.params)?;
                    mirror_job_delete(&state, params).await
                }
            }
        })
        .method_ctx("mirror.run", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: MirrorRunParams = parse_params(ctx.params)?;
                    mirror_run(&state, params)
                }
            }
        })
        .method_ctx("github.config", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    no_params(&ctx.params)?;
                    // Already a Json body: the handler answers the explicit
                    // disconnected shape when no broker is configured.
                    Ok(github_broker::config(State(state)).await.0)
                }
            }
        })
        .method_ctx("github.installations", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    no_params(&ctx.params)?;
                    // GitHub's own installation payload, verbatim. The REST
                    // handler answers a BARE status when it refuses (503 with
                    // no bridge configured, 502 when GitHub would not list):
                    // replayed as the same status, so the typed error carries
                    // the HTTP evidence and no fabricated message.
                    match github_broker::installations(State(state)).await {
                        Ok(body) => Ok(body.0),
                        Err(status) => finish_response(status.into_response()).await,
                    }
                }
            }
        })
        .method_ctx("users.list", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    no_params(&ctx.params)?;
                    // list_users re-checks admin against the identity in the
                    // request extensions (its REST lane contract); replay that
                    // extractor from the connection's identity instead of
                    // re-deriving the projection here.
                    let mut request = HttpRequest::builder()
                        .method("GET")
                        .uri("/api/v1/users")
                        .body(Body::empty())
                        .map_err(|e| {
                            JsonRpcError::internal_error(&format!("users.list request: {e}"))
                        })?;
                    if let Some(identity) = ctx.auth::<NoaIdentity>() {
                        request.extensions_mut().insert((*identity.0).clone());
                    }
                    finish_response(user_registry::list_users(State(state), request).await).await
                }
            }
        })
        // The two account writes (slice 7a): admin-only like the list, the
        // actor is the connection identity, and the registry itself appends
        // the event in its own transaction (never this lane as well).
        .method_ctx("users.create", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let actor = connection_name(&ctx)?;
                    let params: UserCreateParams = parse_params(ctx.params)?;
                    user_create(&state, params, &actor).await
                }
            }
        })
        .method_ctx("users.delete", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let actor = connection_name(&ctx)?;
                    let params: UserDeleteParams = parse_params(ctx.params)?;
                    user_delete(&state, params, &actor).await
                }
            }
        })
        // The backup export (slice 7g): admin-only like the REST route, and
        // the same shared [backup::export_state] call; the typed result
        // adds the resolved `out` the manifest itself does not carry.
        .method_ctx("admin.export", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    // The params are read by value; `ctx` stays whole for
                    // the deferred hand-off below.
                    let params: AdminExportParams = parse_params(ctx.params.clone())?;
                    // Deferred: the dispatch answers the op handle now and
                    // the export settles off the dispatch path.
                    let out = export_out_dir(params.out.as_deref());
                    ctx.defer(move |_handle| async move { run_export(state, out).await })
                }
            }
        })
        // The snapshot export (slice 7j): the write twin of the REST route
        // `POST /api/v1/repos/{name}/snapshots/{id}/export`, replaying the
        // SAME shared guard ([snapshot_export::export_snapshot_guarded]).
        .method_ctx("snapshots.export", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: SnapshotExportParams = parse_params(ctx.params)?;
                    snapshot_export_rpc(&state, params).await
                }
            }
        })
        // The reference resolver (slice 7i): a plain read with no REST twin
        // and no connection identity to read -- the console asks, the
        // stores answer, and the body links only what resolved.
        .method_ctx("refs.resolve", {
            let state = state.clone();
            move |ctx: RpcRequestCtx| {
                let state = state.clone();
                async move {
                    let params: RefsResolveParams = parse_params(ctx.params)?;
                    refs_resolve(&state, params).await
                }
            }
        })
        .build();

    let handles = RpcHandles {
        wire_metrics: server.wire_metrics(),
        deferred: server.deferred_ops().clone(),
        pending: server.pending_ops(),
        hub: server.hub(),
    };
    Ok(RpcMount {
        // The limiter rides the request, ahead of the upgrade / POST dispatch,
        // keyed by the peer address when the server has one — the same key
        // the REST middleware derives — so both lanes share one budget and a
        // client-supplied proxy header cannot widen it.
        router: server
            .mount_at(RPC_PATH)
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                rate_limit_rpc,
            )),
        handles,
    })
}

/// Rate-limit the RPC lane exactly like the REST middleware: the same key
/// derivation (`rate_limit_key`), the same limiter, hence the same budget.
/// An authentication attempt walks the user table, so this runs before any
/// credential is looked at. A refused request answers HTTP 429 with a
/// JSON-RPC error body, the shape the profile uses for admission refusals.
pub async fn rate_limit_rpc(
    axum::extract::State(state): axum::extract::State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if state
        .rate_limiter
        .check(&crate::server::rate_limit_key(&req))
        .await
    {
        return next.run(req).await;
    }
    // A standalone error object in the legacy envelope: no dispatch has
    // happened, so there is no request id to echo. SERVICE_BUSY is the
    // profile's own code for admission refusals, so a client can tell a
    // throttle from a rejected credential.
    let error = JsonRpcError::new(
        plana_rpc_server::ext_error_codes::SERVICE_BUSY,
        "rate limited: too many requests, retry shortly",
    );
    let body = json!({ "jsonrpc": "2.0", "id": null, "error": error }).to_string();
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        body,
    )
        .into_response()
}

/// repos.get / repos.delete params.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/repo_name_params.ts"
)]
pub struct RepoNameParams {
    /// Repo name, matching ^[a-z0-9][a-z0-9-]{0,63}$.
    pub name: String,
}

/// repos.delete result: the outcome the REST route's bare 204 drops.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/repo_delete_result.ts"
)]
pub struct RepoDeleteResult {
    /// Always `true` here: an unknown name is the typed 404, never a
    /// `false` result (the field names the outcome, like labels.delete).
    pub deleted: bool,
}

/// repos.refs.list params.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/repo_refs_params.ts"
)]
pub struct RepoRefsParams {
    /// Repo name in the catalog.
    pub repo: String,
}

/// repos.commits params.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/repo_commits_params.ts"
)]
pub struct RepoCommitsParams {
    /// Repo name in the catalog.
    pub repo: String,
    /// Branch or tag name; absent = the repo's default branch. A bare name
    /// resolves as a branch (`mirror/<repo>/<ref>`) first, then a tag
    /// (`mirror/<repo>/tags/<ref>`).
    #[serde(default)]
    #[ts(optional = nullable)]
    pub r#ref: Option<String>,
    /// Page size (default 30, ceiling 200; 0 and anything above 200 are
    /// refused as INVALID_PARAMS).
    #[serde(default)]
    #[ts(optional = nullable)]
    pub limit: Option<usize>,
}

/// prs.get / prs.close params.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_number_params.ts"
)]
pub struct PrNumberParams {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
}

/// prs.merge params: the ticket plus the REST merge body's flag.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/merge_pr_params.ts"
)]
pub struct MergePrParams {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// Squash the merge into one parent snapshot instead of two.
    #[serde(default)]
    pub squash: bool,
}

/// runs.list params: which repo's run records to list, plus pagination.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/runs_list_params.ts"
)]
pub struct RunsListParams {
    /// Repo name (the REST twin pins it in the path).
    pub repo: String,
    /// Max rows (default 50, ceiling 1000).
    #[serde(default)]
    #[ts(optional = nullable)]
    pub limit: Option<usize>,
    /// Rows to skip, newest first.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub offset: Option<usize>,
}

/// snapshots.get params.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/snapshot_get_params.ts"
)]
pub struct SnapshotGetParams {
    /// Snapshot id (`noa_<sha256>`, or the `noa_empty` sentinel -- which is
    /// not a stored record and therefore answers the typed 404 like any other
    /// unknown id).
    pub id: String,
}

/// snapshots.export params: the repo whose mirror scratch receives the
/// commit, and the snapshot to serialize. `repo` is a mirror job NAME
/// (`<repo>.git` under the server's mirror scratch dir); the repository
/// catalog is NOT consulted -- the REST route only checks that the scratch
/// directory exists, and this lane keeps that parity (a name whose scratch
/// exists without a catalog row still exports).
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/snapshot_export_params.ts"
)]
pub struct SnapshotExportParams {
    /// Mirror job name whose scratch clone receives the commit
    /// (`<scratch_dir>/<repo>.git`); trimmed and validated by the shared
    /// `validate_export_repo` rule: one path segment (no `/`, `\`, NUL or
    /// `:`), not `.`/`..`, non-empty -- anything else is INVALID_PARAMS
    /// before any filesystem lookup (the REST twin's `{name}` is
    /// percent-decoded, so `..%2Fpilot` lands here too and answers 400).
    pub repo: String,
    /// Snapshot id to serialize; an unknown id is the typed 404.
    pub id: String,
}

/// tree.list params: the tree to list, optionally after walking a path.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/tree_list_params.ts"
)]
pub struct TreeListParams {
    /// Tree hash (a tree id, not a snapshot id).
    pub hash: String,
    /// Directory path inside the tree; absent or `""` lists the root. Every
    /// segment must resolve to a `Tree` entry.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub path: Option<String>,
}

/// blob.get params.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/blob_get_params.ts"
)]
pub struct BlobGetParams {
    /// Blob hash (a blob id).
    pub hash: String,
}

/// diff.pr params.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/diff_pr_params.ts")]
pub struct DiffPrParams {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
}

/// diff.snapshots params: the two snapshot ids to compare.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/diff_snapshots_params.ts"
)]
pub struct DiffSnapshotsParams {
    /// Old side of the diff.
    pub base: String,
    /// New side of the diff.
    pub head: String,
}

/// diff.file params: the two snapshots and the one path to diff line by line.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/diff_file_params.ts"
)]
pub struct DiffFileParams {
    /// Old side (a snapshot id, the pair `diff.pr` / `diff.snapshots` named).
    pub base: String,
    /// New side (a snapshot id).
    pub head: String,
    /// Full path of the file from the tree root.
    pub path: String,
}

/// prs.comments.create params: the ticket plus the comment body.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_comment_create_params.ts"
)]
pub struct PrCommentCreateParams {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// The comment: trimmed, non-empty, at most [MAX_COMMENT_BYTES].
    pub body: String,
}

/// prs.comments.list result.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_comments_list_result.ts"
)]
pub struct PrCommentsListResult {
    /// The PR's comments, oldest first.
    pub comments: Vec<PrComment>,
}

/// One inline anchor on `prs.threads.create`: a changed path, the 1-based
/// lines on the base (`old_line`) and/or head (`new_line`) side, and the
/// head tree the caller is viewing.
///
/// `head_tree` must equal the PR's current head tree hash -- the value
/// `diff.pr` / `prs.threads.list` answer -- or the create is refused with
/// INVALID_PARAMS and nothing is written. `line_text` is optional and
/// IGNORED: the server derives the text from the anchor's own side of the
/// pair at create time, trims and caps it (at
/// `MAX_LINE_TEXT_BYTES`) and stores empty for a line it cannot read. An
/// older client may still send it.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/thread_anchor_input.ts"
)]
pub struct ThreadAnchorInput {
    /// The changed path, repo-relative (the diff's own path spelling).
    pub path: String,
    /// Base-side line, 1-based; absent or `null` for an addition.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub old_line: Option<u32>,
    /// Head-side line, 1-based; absent or `null` for a deletion.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub new_line: Option<u32>,
    /// The head tree the console is viewing; must equal the current one.
    pub head_tree: String,
    /// Accepted but IGNORED, whatever it holds: the server derives the
    /// commented line's text from the diff pair itself; an older client may
    /// still send it, with any value.
    #[serde(default, deserialize_with = "accept_anything")]
    #[ts(optional = nullable)]
    pub line_text: Option<String>,
}

/// prs.threads.list result: the current head tree hash of the diff pair, one
/// page of the PR's threads (ordered by id, posts windowed) and the cursor
/// the next page starts at.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_threads_list_result.ts"
)]
pub struct PrThreadsListResult {
    /// The tree hash of the head side of the current diff pair (the merge
    /// snapshot's tree for a merged PR whose merge snapshot is on file,
    /// otherwise the head workspace tip's tree): a thread is outdated when
    /// its anchor's `head_tree` differs from this.
    pub head_tree: String,
    /// One page of the PR's threads, ordered by id (creation order), each
    ///   with its posts cut to the newest [review_store::THREAD_RECENT_POSTS]
    ///   (`posts_truncated` says whether anything was cut).
    pub threads: Vec<PrThreadSummary>,
    /// The cursor the next page starts at (the page's last thread id);
    /// `null` once the page reached the PR's last thread. Always on the wire
    /// (never omitted), so the contract spells the null.
    #[ts(type = "number | null")]
    pub next: Option<u64>,
}

/// prs.threads.list params: the ticket plus pagination (`limit` defaults to
/// [DEFAULT_THREADS_LIMIT], `after` is a thread id opening the page past it).
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_threads_list_params.ts"
)]
pub struct PrThreadsListParams {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// Page size (default 50, ceiling 200; 0 and anything above 200 are
    /// refused as INVALID_PARAMS naming the range).
    #[serde(default)]
    #[ts(optional = nullable)]
    pub limit: Option<usize>,
    /// A thread id: only threads with a greater id come back, so the cursor
    /// the previous page's `next` named resumes exactly behind it. Absent =
    /// the PR's first thread.
    #[serde(default)]
    #[ts(type = "number", optional = nullable)]
    pub after: Option<u64>,
}

/// prs.threads.get params: the ticket and the thread.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_thread_get_params.ts"
)]
pub struct PrThreadGetParams {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// Thread id on that PR.
    #[ts(type = "number")]
    pub thread: u64,
}

/// prs.threads.create params: the ticket, the opening post and an optional
/// inline anchor (`null` / absent = a PR-level thread).
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_thread_create_params.ts"
)]
pub struct PrThreadCreateParams {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// The opening post: trimmed, non-empty, at most [MAX_COMMENT_BYTES].
    pub body: String,
    /// Where the thread hangs; absent or `null` = a PR-level thread.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub anchor: Option<ThreadAnchorInput>,
}

/// prs.threads.reply params: the ticket, the thread and the reply body.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_thread_reply_params.ts"
)]
pub struct PrThreadReplyParams {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// Thread id on that PR.
    #[ts(type = "number")]
    pub thread: u64,
    /// The reply: trimmed, non-empty, at most [MAX_COMMENT_BYTES].
    pub body: String,
}

/// prs.threads.resolve params: the ticket, the thread and the target state.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_thread_resolve_params.ts"
)]
pub struct PrThreadResolveParams {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// Thread id on that PR.
    #[ts(type = "number")]
    pub thread: u64,
    /// `true` resolves the thread; `false` clears the resolution.
    pub resolved: bool,
}

/// prs.review.submit params: the ticket plus the verdict.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_review_submit_params.ts"
)]
pub struct PrReviewSubmitParams {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// `approved` | `changes_requested`; any other spelling is INVALID_PARAMS.
    pub verdict: ReviewVerdict,
}

/// prs.reviews.list result.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_reviews_list_result.ts"
)]
pub struct PrReviewsListResult {
    /// Every reviewer's LATEST verdict, sorted by author.
    pub reviews: Vec<PrReview>,
}

/// prs.review.summary result: the review gate as the console shows it.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/review_summary.ts")]
pub struct ReviewSummary {
    /// Latest `approved` verdicts, the PR creator excluded.
    #[ts(type = "number")]
    pub approvals: usize,
    /// Latest `changes_requested` verdicts, the PR creator excluded.
    #[ts(type = "number")]
    pub changes_requested: usize,
    /// Approvals cast for an older head: the head moved after they were
    /// made, so the gate ignores them. Named so the console can explain a
    /// count that dropped without a verdict being withdrawn.
    #[ts(type = "number")]
    pub stale: usize,
    /// The BASE policy's `[merge] required_approvals` (0 = no gate);
    /// `null` when that policy is unreadable -- the gate is then closed and
    /// `blocking` says why. Always on the wire (never omitted), so the
    /// contract spells the null instead of an optional field.
    #[ts(type = "number | null")]
    pub required: Option<u32>,
    /// Whether the review gate alone would let the merge through.
    pub can_merge: bool,
    /// Human-readable reasons the merge is blocked (empty = none).
    pub blocking: Vec<String>,
}

/// prs.mergeStatus result: the merge gate previewed without writing -- the
/// same evaluation `prs.merge` enforces, reported as check lines.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/merge_status_result.ts"
)]
pub struct MergeStatusResult {
    /// Whether every applicable check passed (`checks.iter().all(|c| c.ok)`).
    pub mergeable: bool,
    /// The checks that apply to this request, in evaluation order: stable
    /// ids `state_open`, `workspaces`, `snapshots`, `policy_readable`,
    /// `verify_claim`, `approvals`, `conflicts`, `policy_preserved`.
    pub checks: Vec<pr_handlers::MergeCheck>,
    /// Paths that conflict in the three-way merge (empty unless the
    /// `conflicts` check failed).
    pub conflicts: Vec<String>,
    /// Human-readable reasons the merge is blocked (empty = mergeable). The
    /// approvals check contributes the review gate's own reasons verbatim --
    /// the same array `prs.merge`'s 422 carries.
    pub blocking: Vec<String>,
}

/// labels.list and prs.labels.list result: the catalog, or one request's
/// labels, sorted by name.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/labels_list_result.ts"
)]
pub struct LabelsListResult {
    /// Every label, sorted by name.
    pub labels: Vec<LabelRecord>,
}

/// labels.create params: the new catalog label.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/label_create_params.ts"
)]
pub struct LabelCreateParams {
    /// 1..=32 characters matching `^[a-z0-9][a-z0-9-]*$`; stored lowercased.
    pub name: String,
    /// `#rrggbb` hex colour.
    pub color: String,
    /// Optional description (trimmed; blank means absent).
    #[serde(default)]
    #[ts(optional = nullable)]
    pub description: Option<String>,
}

/// labels.delete params: the catalog label to delete.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/label_delete_params.ts"
)]
pub struct LabelDeleteParams {
    /// Label name (matched case-insensitively).
    pub name: String,
}

/// labels.delete result.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/label_delete_result.ts"
)]
pub struct LabelDeleteResult {
    /// Whether a catalog label by that name existed.
    pub deleted: bool,
}

/// prs.labels.set params: the request plus its new complete label set.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_labels_set_params.ts"
)]
pub struct PrLabelsSetParams {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// The new complete set of label names; every one must exist in the catalog.
    pub labels: Vec<String>,
}

/// prs.labels.bulk params: the pull requests whose labels to read.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_labels_bulk_params.ts"
)]
pub struct PrLabelsBulkParams {
    /// Pull-request numbers; duplicates collapse and unknown numbers are
    /// skipped. More than 200 numbers in one call is INVALID_PARAMS.
    #[ts(type = "number[]")]
    pub numbers: Vec<u64>,
}

/// One entry of `prs.labels.bulk`: a stored request and its labels.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/pr_label_entry.ts")]
pub struct PrLabelEntry {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// The labels attached to the request, sorted by name (empty = none).
    pub labels: Vec<LabelRecord>,
}

/// prs.labels.bulk result: one entry per stored request named, sorted by
/// number; numbers with no stored request are omitted.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_labels_bulk_result.ts"
)]
pub struct PrLabelsBulkResult {
    /// One entry per stored request, sorted by number.
    pub entries: Vec<PrLabelEntry>,
}

/// prs.labels.set result: the request's labels after the replacement.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_labels_set_result.ts"
)]
pub struct PrLabelsSetResult {
    /// The stored labels, sorted by name.
    pub labels: Vec<LabelRecord>,
}

// --- milestones: the catalog and the request's one milestone ----------

/// milestones.list result: the whole catalog, sorted by name.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/milestones_list_result.ts"
)]
pub struct MilestonesListResult {
    /// Every milestone, sorted by name.
    pub milestones: Vec<MilestoneRecord>,
}

/// milestones.create params: the new catalog milestone.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/milestone_create_params.ts"
)]
pub struct MilestoneCreateParams {
    /// 1..=32 characters matching `^[a-z0-9][a-z0-9-]*$`; stored lowercased.
    pub name: String,
    /// 1..=80 characters, trimmed.
    pub title: String,
    /// Optional description (trimmed; blank means absent).
    #[serde(default)]
    #[ts(optional = nullable)]
    pub description: Option<String>,
    /// Optional due date as Unix microseconds.
    #[serde(default)]
    #[ts(type = "number", optional = nullable)]
    pub due_us: Option<i64>,
}

// Deserializer for a field the server IGNORES: whatever a client sends
// (a string, a number, null, an object) is accepted and never read. The
// field stays on the wire only so an older client does not break.
fn accept_anything<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let _ = Option::<serde::de::IgnoredAny>::deserialize(deserializer)?;
    Ok(None)
}

/// `deserialize_with` for a field whose absent member means "keep" and
/// whose explicit `null` means "clear": serde alone reads both as the outer
/// `None`, so the field is a DOUBLE option and this turns a present member
/// into `Some(<the member>)` -- `null` becomes `Some(None)`.
fn keep_null<'de, T, D>(deserializer: D) -> std::result::Result<Option<Option<T>>, D::Error>
where
    T: serde::Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// milestones.update params: the milestone plus ONLY the fields to change.
/// `description` / `due_us` absent = keep, `null` = clear, a value = set.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/milestone_update_params.ts"
)]
pub struct MilestoneUpdateParams {
    /// Milestone name (matched case-insensitively).
    pub name: String,
    /// New title (1..=80 characters, trimmed); absent = keep.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub title: Option<String>,
    /// New description; absent = keep, `null` = clear, blank = clear.
    #[serde(default, deserialize_with = "keep_null")]
    #[ts(optional)]
    pub description: Option<Option<String>>,
    /// New due date (Unix microseconds); absent = keep, `null` = clear.
    #[serde(default, deserialize_with = "keep_null")]
    #[ts(type = "number | null", optional)]
    pub due_us: Option<Option<i64>>,
    /// New state; absent = keep.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub state: Option<MilestoneState>,
}

/// milestones.delete params: the catalog milestone to delete.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/milestone_delete_params.ts"
)]
pub struct MilestoneDeleteParams {
    /// Milestone name (matched case-insensitively).
    pub name: String,
}

/// milestones.delete result: the cascade's count is part of the answer, so
/// the console can say how many requests lost the milestone.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/milestone_delete_result.ts"
)]
pub struct MilestoneDeleteResult {
    /// Always `true` here: an unknown name is the typed 404, never a
    /// `false` result (the field names the outcome, like labels.delete).
    pub deleted: bool,
    /// How many pull requests had this milestone cleared by the cascade.
    #[ts(type = "number")]
    pub cleared_requests: u32,
}

/// prs.milestone.set params: the request plus the milestone to point it at.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_milestone_set_params.ts"
)]
pub struct PrMilestoneSetParams {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// The milestone's catalog name (matched case-insensitively); absent or
    /// `null` clears the request's milestone. Must exist in the catalog.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub milestone: Option<String>,
}

/// prs.milestone.bulk params: the pull requests whose milestone to read.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_milestone_bulk_params.ts"
)]
pub struct PrMilestoneBulkParams {
    /// Pull-request numbers; duplicates collapse and unknown numbers are
    /// skipped. More than 200 numbers in one call is INVALID_PARAMS.
    #[ts(type = "number[]")]
    pub numbers: Vec<u64>,
}

/// One entry of `prs.milestone.bulk`: a stored request and its milestone.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_milestone_entry.ts"
)]
pub struct PrMilestoneEntry {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// The milestone's catalog name, or `null` for a request with none.
    /// Always on the wire (never omitted), so the contract spells the null.
    pub milestone: Option<String>,
}

/// prs.milestone.bulk result: one entry per stored request named, sorted
/// by number; numbers with no stored request are omitted.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_milestone_bulk_result.ts"
)]
pub struct PrMilestoneBulkResult {
    /// One entry per stored request, sorted by number.
    pub entries: Vec<PrMilestoneEntry>,
}

// --- people: the request's assignee and reviewers --------------------------

/// prs.assignee.set params: the request plus the identity to assign it to.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_assignee_set_params.ts"
)]
pub struct PrAssigneeSetParams {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// The assignee's identity name (a known user, or `bootstrap`); absent
    /// or `null` unassigns the request.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub assignee: Option<String>,
}

/// prs.reviewers.set params: the request plus its new complete reviewer
/// list.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_reviewers_set_params.ts"
)]
pub struct PrReviewersSetParams {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// The new complete list of identity names (each a known user, or
    /// `bootstrap`, never the request's author); stored distinct and
    /// sorted. More than 10 entries is INVALID_PARAMS stating the cap.
    pub reviewers: Vec<String>,
}

/// prs.assignee.bulk / prs.reviewers.bulk params: the pull requests whose
/// people to read. One type for both methods: the shape is the same, and
/// the barrel exports it once.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_people_bulk_params.ts"
)]
pub struct PrPeopleBulkParams {
    /// Pull-request numbers; duplicates collapse and unknown numbers are
    /// skipped. More than 200 numbers in one call is INVALID_PARAMS.
    #[ts(type = "number[]")]
    pub numbers: Vec<u64>,
}

/// One entry of `prs.assignee.bulk`: a stored request and its assignee.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_assignee_entry.ts"
)]
pub struct PrAssigneeEntry {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// The assignee's identity name, or `null` for an unassigned request.
    /// Always on the wire (never omitted), so the contract spells the null.
    pub assignee: Option<String>,
}

/// prs.assignee.bulk result: one entry per stored request named, sorted by
/// number; numbers with no stored request are omitted.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_assignee_bulk_result.ts"
)]
pub struct PrAssigneeBulkResult {
    /// One entry per stored request, sorted by number.
    pub entries: Vec<PrAssigneeEntry>,
}

/// One entry of `prs.reviewers.bulk`: a stored request and its reviewers.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_reviewers_entry.ts"
)]
pub struct PrReviewersEntry {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// The stored reviewer list, distinct and sorted (empty = none). A name
    /// the registry no longer holds is passed through verbatim: the record
    /// is the truth, and the page decides how to paint it.
    pub reviewers: Vec<String>,
}

/// prs.reviewers.bulk result: one entry per stored request named, sorted by
/// number; numbers with no stored request are omitted.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_reviewers_bulk_result.ts"
)]
pub struct PrReviewersBulkResult {
    /// One entry per stored request, sorted by number.
    pub entries: Vec<PrReviewersEntry>,
}

// --- the request's own title and description (slice 7d) --------------------

/// prs.update params: the request plus ONLY the fields to change. Absent or
/// `null` = keep; a given field is validated (title 1..=200 characters, body
/// at most 64 KiB) and a real change appends `merge_request.updated`. A
/// merged request is refused: merged history is immutable.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/pr_update_params.ts"
)]
pub struct PrUpdateParams {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// New title; absent or `null` = keep.
    #[ts(optional = nullable)]
    pub title: Option<String>,
    /// New description; absent or `null` = keep.
    #[ts(optional = nullable)]
    pub body: Option<String>,
}

// --- issues: the issue tracker, comments and label attachments ------------

/// issues.list params: optional project and state filters, applied before the
/// answer is capped.
#[derive(Debug, Default, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/issues_list_params.ts"
)]
pub struct IssuesListParams {
    /// Exact match on the stored project; absent or blank = no filter.
    #[ts(optional = nullable)]
    pub project: Option<String>,
    /// `open` | `closed`; absent or blank = all. Any other spelling is
    /// INVALID_PARAMS.
    #[ts(optional = nullable)]
    pub state: Option<String>,
}

/// issues.list result: issues sorted by number ascending, capped at
/// [MAX_ISSUE_LIST] rows.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/issues_list_result.ts"
)]
pub struct IssuesListResult {
    /// The matching issues, sorted by number ascending.
    pub issues: Vec<IssueRecord>,
    /// Whether more issues matched than the cap returned.
    pub truncated: bool,
}

/// An issue number in params: issues.get, issues.close, issues.reopen,
/// issues.comments.create and issues.labels.set.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/issue_number_params.ts"
)]
pub struct IssueNumberParams {
    /// Issue number.
    #[ts(type = "number")]
    pub number: u64,
}

/// issues.get result: the record, its labels and its comments.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/issue_detail_result.ts"
)]
pub struct IssueDetailResult {
    /// The stored issue.
    pub issue: IssueRecord,
    /// Its labels, sorted by name.
    pub labels: Vec<LabelRecord>,
    /// Its comments, oldest first.
    pub comments: Vec<IssueComment>,
}

/// issues.create params: the new issue; the author is the connection identity.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/issue_create_params.ts"
)]
pub struct IssueCreateParams {
    /// Project namespace, trimmed 1..=64 characters.
    pub project: String,
    /// Title, trimmed 1..=200 characters.
    pub title: String,
    /// Body, trimmed; at most 64 KiB (may be empty).
    pub body: String,
}

/// issues.update params: the issue plus ONLY the fields to change. Absent or
/// `null` = keep; a given field is validated (title 1..=200 characters, body
/// at most 64 KiB) and a real change bumps `updated_us`.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/issue_update_params.ts"
)]
pub struct IssueUpdateParams {
    /// Issue number.
    #[ts(type = "number")]
    pub number: u64,
    /// New title; absent or `null` = keep.
    #[ts(optional = nullable)]
    pub title: Option<String>,
    /// New body; absent or `null` = keep.
    #[ts(optional = nullable)]
    pub body: Option<String>,
}

/// issues.comments.create params: the issue plus the comment body. The author
/// is always the connection identity.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/issue_comment_create_params.ts"
)]
pub struct IssueCommentCreateParams {
    /// Issue number.
    #[ts(type = "number")]
    pub number: u64,
    /// The comment: trimmed, non-empty, at most [MAX_COMMENT_BYTES].
    pub body: String,
}

/// issues.labels.set params: the issue plus its new complete label set.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/issue_labels_set_params.ts"
)]
pub struct IssueLabelsSetParams {
    /// Issue number.
    #[ts(type = "number")]
    pub number: u64,
    /// The new complete set of label names; every one must exist in the
    /// catalog.
    pub labels: Vec<String>,
}

/// issues.labels.set result: the issue's labels after the replacement, sorted
/// by name.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/issue_labels_set_result.ts"
)]
pub struct IssueLabelsSetResult {
    /// The stored labels, sorted by name.
    pub labels: Vec<LabelRecord>,
}

// --- search: every readable corpus in one call -----------------------------

/// search.query params: the needle, optionally narrowed to some corpora.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/search_query_params.ts"
)]
pub struct SearchQueryParams {
    /// The query, trimmed, 1..=200 characters; matched case-insensitively as
    /// a substring against every selected corpus's documented fields.
    pub q: String,
    /// Optional corpus filter: `projects` | `merge_requests` | `issues` |
    /// `labels` | `milestones` | `runs` | `users`. Absent or empty = all;
    /// an unknown spelling is INVALID_PARAMS naming it.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub kinds: Option<Vec<String>>,
}

/// search.query result: every readable corpus that matched, each capped at
/// [MAX_SEARCH_HITS] hits. The arrays are the stores' own records, so a hit
/// renders exactly like the row on its own page.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/search_result.ts")]
pub struct SearchResult {
    /// The trimmed query the answer matches (echoed, never the raw input).
    pub query: String,
    /// Projects whose name or description contains the query, by name.
    pub projects: Vec<RepoEntry>,
    /// Merge requests matching title, repo, author or `#number`, newest first.
    pub merge_requests: Vec<PrRecord>,
    /// Issues matching title, body, project, author or `#number`, by number.
    pub issues: Vec<IssueRecord>,
    /// Labels whose name or description contains the query, by name.
    pub labels: Vec<LabelRecord>,
    /// Milestones whose title, name or description contains the query, by name.
    pub milestones: Vec<MilestoneRecord>,
    /// Runs matching repo, kind, actor or `#number`, or whose head sha
    /// STARTS WITH the query; the 50 NEWEST by `started_us` across every
    /// repo, newest first (ties: repo then number descending).
    pub runs: Vec<RunRecord>,
    /// Accounts whose name contains the query, by name -- EMPTY unless the
    /// caller may list users (see `users_searchable`).
    pub users: Vec<UserHit>,
    /// Whether the caller's role may search the account list at all (the
    /// capability `users.list` requires, i.e. admin). `false` for every
    /// other identity, whose `users` array is then empty by permission, not
    /// for want of a match -- the console hides the group instead of
    /// showing an empty one.
    pub users_searchable: bool,
}

/// One account hit: the PUBLIC projection of a user row -- its name and
/// role, exactly what `users.list` answers minus the creation time. The
/// stored row's token hash is secret material and never reaches this type
/// ([user_registry::UserEntry] is read and projected, never serialized).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/user_hit.ts")]
pub struct UserHit {
    /// Identity name (`^[a-z0-9][a-z0-9-]{0,63}$`).
    pub name: String,
    /// `admin` | `operator` | `reader`.
    pub role: String,
}

// --- users: account administration -----------------------------------------

/// users.create params: the account to mint a token for. `role` is REQUIRED
/// (no reader default): the registry re-applies the role when an existing
/// name is rotated, so every call must state the role it means to keep.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/user_create_params.ts"
)]
pub struct UserCreateParams {
    /// Identity name, matching `^[a-z0-9][a-z0-9-]{0,63}$`; `bootstrap` is
    /// reserved for the identity that is never a registry row.
    pub name: String,
    /// `admin` | `operator` | `reader` -- applied on a rotation too.
    pub role: String,
}

/// users.create result: the public row plus the ONE-TIME raw token.
#[derive(Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/user_create_result.ts"
)]
pub struct UserCreateResult {
    /// The stored row's public projection -- never the token hash.
    pub user: UserRecord,
    /// The minted (or rotated) raw token, on the wire ONCE: only its sha256
    /// is stored, so it cannot be read back afterwards.
    pub token: String,
    /// `true` for a NEW row; `false` when an existing name's token was
    /// rotated and its role re-applied.
    pub created: bool,
    /// The REST route's own one-time warning.
    pub note: String,
}
impl std::fmt::Debug for UserCreateResult {
    /// The raw token is a LIVE credential: Debug prints it redacted so no
    /// `{:?}` (a log line, a panic message, a test failure) can carry it.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserCreateResult")
            .field("user", &self.user)
            .field("token", &"<redacted>")
            .field("created", &self.created)
            .field("note", &self.note)
            .finish()
    }
}

/// users.delete params: the account to delete.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/user_delete_params.ts"
)]
pub struct UserDeleteParams {
    /// Identity name, matched exactly.
    pub name: String,
}

/// users.delete result: the cascade's five counts ride the answer, where
/// the REST route's bare 204 drops them, so the console can say what the
/// delete cleared.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/user_delete_result.ts"
)]
pub struct UserDeleteResult {
    /// Always `true` here: an unknown name is the typed 404, never a
    /// `false` result (the field names the outcome, like labels.delete).
    pub deleted: bool,
    /// What the people cascade cleared, in the same transaction as the row.
    pub cleared: PeopleCascade,
}

// --- mirror: job management (slice 7b) -------------------------------------

/// mirror.jobs.upsert params: the complete job record to save -- the REST
/// body's `MirrorJob` verbatim, inside the one named params object.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/mirror_job_upsert_params.ts"
)]
pub struct MirrorJobUpsertParams {
    /// The job to create or update. The store's validation applies exactly
    /// as it does to the REST body: a bad name / `remote_url` /
    /// `github_slug` / branch list is INVALID_PARAMS carrying its message
    /// and writes nothing.
    pub job: MirrorJob,
}

/// mirror.jobs.delete params: the job to delete.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/mirror_job_delete_params.ts"
)]
pub struct MirrorJobDeleteParams {
    /// Job name, matched exactly.
    pub name: String,
}

/// mirror.jobs.delete result: the outcome the REST route's bare 204 drops.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/mirror_job_delete_result.ts"
)]
pub struct MirrorJobDeleteResult {
    /// Always `true` here: an unknown name is the typed 404, never a
    /// `false` result (the field names the outcome, like labels.delete).
    pub deleted: bool,
    /// True exactly when the repository catalog row was KEPT because open
    /// pull requests still reference the name (or the open-PR listing was
    /// unreadable -- fail-closed). A repo-row delete failure is only logged
    /// and does not flip this flag.
    pub repo_kept: bool,
}

/// mirror.run params: one job by name, or every enabled job when absent.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/mirror_run_params.ts"
)]
pub struct MirrorRunParams {
    /// Job name; absent or `null` runs every enabled job. An unknown name
    /// is accepted like the REST route: the wave starts, the engine logs
    /// `unknown job` and returns -- nothing is recorded.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub job: Option<String>,
}

/// mirror.run result: the spawn acknowledgement (the REST 202 body); the
/// run itself is asynchronous and reports through the job rows' `last_*`.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/mirror_run_result.ts"
)]
pub struct MirrorRunResult {
    /// Always `true`: the wave runs in a spawned task under the engine's
    /// RUN_LOCK and records its outcome in the job rows' `last_*` fields.
    pub started: bool,
}

// --- activity: the server-side log ------------------------------------------

/// activity.events params: one page of the log, newest first.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/activity_events_params.ts"
)]
pub struct ActivityEventsParams {
    /// Page size (default 60, ceiling 200; 0 and anything above 200 are
    /// refused as INVALID_PARAMS).
    #[serde(default)]
    #[ts(optional = nullable)]
    pub limit: Option<usize>,
    /// The cursor the previous page's `next` named: only events strictly
    /// older than that row come back. Absent = the newest.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub before: Option<String>,
    /// Optional kind filter: exact kind spellings (see [EventKind::as_str]),
    /// deduped. Absent or empty = all kinds; an unknown spelling is
    /// INVALID_PARAMS naming it.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub kinds: Option<Vec<String>>,
    /// Optional actor filter: one exact identity name, trimmed; blank =
    /// every actor; at most [event_store::MAX_ACTIVITY_ACTOR_CHARS]
    /// characters (longer is INVALID_PARAMS).
    #[serde(default)]
    #[ts(optional = nullable)]
    pub actor: Option<String>,
}

/// activity.events result: one page plus the cursor the older page starts
/// at.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/activity_events_result.ts"
)]
pub struct ActivityEventsResult {
    /// The page, newest first.
    pub events: Vec<EventRecord>,
    /// The cursor the next (older) page starts at; `null` once nothing
    /// older is stored. Always on the wire (never omitted), so the contract
    /// spells the null.
    pub next: Option<String>,
}

/// One entry of `tree.list`, with its full path from the tree root.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/tree_entry_wire.ts"
)]
pub struct TreeEntryWire {
    /// Entry name (one path component).
    pub name: String,
    /// `blob` | `tree` | `executable` | `symlink` | `gitlink`.
    pub kind: String,
    /// Object id: a blob id for the file-like kinds, a tree id for `tree`,
    /// and a git commit oid for `gitlink` (never a noa object id).
    pub id: String,
    /// Full path from the tree root (`"src/lib.rs"`); equals `name` at the
    /// root.
    pub path: String,
}

/// `me` result: exactly the connection identity, never a credential.
///
/// The type is the contract: two fields, so an added token echo (or a hash of
/// one) cannot ride along without changing this struct -- and with it the
/// generated TypeScript and the exact-shape test in this module.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/me_result.ts")]
pub struct MeResult {
    /// Identity name (`bootstrap` or the user row's name).
    pub name: String,
    /// `admin` | `operator` | `reader`.
    pub role: String,
}

/// `tree.list` result: one name-sorted level plus the path it was listed at.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/tree_list_result.ts"
)]
pub struct TreeListResult {
    /// Directory path the entries belong to; `""` for the root.
    pub path: String,
    /// One level of entries, name-sorted.
    pub entries: Vec<TreeEntryWire>,
}

/// `blob.get` result: the raw bytes base64 encoded, plus their true size.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/blob_get_result.ts"
)]
pub struct BlobGetResult {
    /// The requested blob id.
    pub hash: String,
    /// Always `base64` today; a field so a future encoding is announced
    /// instead of guessed.
    pub encoding: String,
    /// Base64 (STANDARD, padded) of the raw bytes.
    pub content: String,
    /// Raw byte length BEFORE base64 -- the number the cap applies to.
    #[ts(type = "number")]
    pub size: usize,
}

/// One changed path on the console wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/file_diff_wire.ts")]
pub struct FileDiffWire {
    /// Full path from the tree root.
    pub path: String,
    /// Whether the path appeared, changed, or disappeared.
    pub kind: FileDiffKindWire,
}

/// Lowercase spelling of [DiffKind] on the console wire.
///
/// The mapping lives HERE, never in libnoa: `DiffKind`'s serde wire is
/// published API and keeps its variant names (`Added` / `Modified` /
/// `Deleted`), while the console contract is lowercase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "lowercase")]
#[ts(rename_all = "lowercase")]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/file_diff_kind_wire.ts"
)]
pub enum FileDiffKindWire {
    Added,
    Modified,
    Deleted,
}

/// Which two sides `diff.pr` answered with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "kebab-case")]
#[ts(rename_all = "kebab-case")]
#[ts(export, export_to = "../packages/webui/src/bindings/diff_pr_source.ts")]
pub enum DiffPrSource {
    /// Open PR (or a merged one whose merge snapshot is not on file): the
    /// pinned base snapshot against the head workspace's current tip.
    HeadTip,
    /// Merged PR with its merge snapshot on file: `merge_snapshot.parents[0]`
    /// against `merge_snapshot` -- what actually landed.
    MergeSnapshot,
}

/// `diff.pr` result: the PR ticket, the pair actually diffed, and the files.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/diff_pr_result.ts")]
pub struct DiffPrResult {
    /// Pull-request number.
    #[ts(type = "number")]
    pub number: u64,
    /// Snapshot id the diff starts from.
    pub base: String,
    /// Snapshot id the diff ends at.
    pub head: String,
    /// The head snapshot's tree hash -- the identity `PrReview.head` stores
    /// and a thread anchor's `head_tree` is judged against; for a merged PR
    /// whose merge snapshot is on file, the merge snapshot's tree. Empty
    /// when the head is the empty-snapshot sentinel.
    pub head_tree: String,
    /// Where that pair came from; see [DiffPrSource].
    pub source: DiffPrSource,
    /// Changed paths, sorted by path.
    pub files: Vec<FileDiffWire>,
}

/// `diff.snapshots` result.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/diff_snapshots_result.ts"
)]
pub struct DiffSnapshotsResult {
    /// Changed paths, sorted by path.
    pub files: Vec<FileDiffWire>,
}

/// Wire spelling of a hunk line's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "lowercase")]
#[ts(rename_all = "lowercase")]
#[ts(export, export_to = "../packages/webui/src/bindings/diff_line_kind.ts")]
pub enum DiffLineKind {
    /// A line both sides share.
    Context,
    /// A line only the head has.
    Addition,
    /// A line only the base had.
    Deletion,
}

/// One line of a hunk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/diff_line.ts")]
pub struct DiffLine {
    /// `context` | `addition` | `deletion`.
    pub kind: DiffLineKind,
    /// The line without its terminator.
    pub text: String,
}

/// One hunk: a run of changes with [DIFF_FILE_CONTEXT_LINES] lines of
/// context on each side, numbered like a unified diff's `@@` header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/diff_hunk.ts")]
pub struct DiffHunk {
    /// 1-based line the hunk starts at in the base file; 0 for a hunk that
    /// adds lines where the base has none (git's `@@ -0,0 +1,N @@` rule).
    #[ts(type = "number")]
    pub old_start: usize,
    /// Lines of base text the hunk spans (context plus deletions).
    #[ts(type = "number")]
    pub old_lines: usize,
    /// 1-based line the hunk starts at in the head file; 0 for a pure
    /// deletion.
    #[ts(type = "number")]
    pub new_start: usize,
    /// Lines of head text the hunk spans (context plus additions).
    #[ts(type = "number")]
    pub new_lines: usize,
    /// The hunk's lines in file order.
    pub lines: Vec<DiffLine>,
}

/// `diff.file` result: the line hunks between one path's two blobs, or the
/// reason there are none.
///
/// `binary` and `truncated` each preclude hunks: a file that is not text
/// (or a gitlink on either side) answers `binary: true` and no hunks; a
/// file past [MAX_RPC_BLOB_BYTES] on either side, a line diff that does not
/// finish within [DIFF_FILE_DEADLINE] (or that cannot take one of the
/// process's [DIFF_FILE_SLOTS] lane permits within [DIFF_FILE_SLOT_WAIT]),
/// or a diff past [MAX_DIFF_FILE_HUNKS] / [MAX_DIFF_FILE_LINES], answers
/// `truncated: true` and no hunks -- a bound is a verdict, never partial
/// content. There is no line-count bound: two equal sides (within the blob
/// bound) answer `hunks: []` with both flags false however long they are,
/// and a long file with one changed line is one small hunk.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/diff_file_result.ts"
)]
pub struct DiffFileResult {
    /// The requested path.
    pub path: String,
    /// The file is not text (invalid UTF-8 or a NUL byte on either side), or
    /// a gitlink on either side. Checked after the blob bound (a gitlink
    /// past it is `truncated`) and before any text comparison.
    pub binary: bool,
    /// The diff was refused -- the blob bound, a line diff that missed the
    /// deadline or the lane, or an answer past the hunk / line caps (see the
    /// type docs) -- never partially served; no hunks come with it.
    pub truncated: bool,
    /// The hunks, in file order.
    pub hunks: Vec<DiffHunk>,
}

// --- repo refs and commit history (slice 3e) --------------------------------

/// One commit on the console wire: a snapshot record WITHOUT the duplicated
/// `id` field (`snapshot` carries the id, so both `repos.refs.list` branch
/// tips and `repos.commits` pages share this one exported type).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/commit_view.ts")]
pub struct CommitView {
    /// Snapshot id (`noa_<sha256>`).
    pub snapshot: String,
    /// SHA-256 hash of the tree this snapshot points to.
    pub tree_hash: String,
    /// Parent snapshot ids (one for linear history, two for merge snapshots).
    pub parents: Vec<String>,
    /// Name of the workspace the snapshot was recorded on.
    pub workspace: String,
    /// Author identifier.
    pub author: String,
    /// Timestamp in microseconds since the Unix epoch.
    #[ts(type = "number")]
    pub timestamp: u64,
    /// Human-readable commit message.
    pub message: String,
}

impl CommitView {
    fn from_snapshot(snapshot: &Snapshot) -> Self {
        CommitView {
            snapshot: snapshot.id.0.clone(),
            tree_hash: snapshot.tree_hash.clone(),
            parents: snapshot.parents.iter().map(|p| p.0.clone()).collect(),
            workspace: snapshot.workspace.clone(),
            author: snapshot.author.clone(),
            timestamp: snapshot.timestamp,
            message: snapshot.message.clone(),
        }
    }
}

/// One branch of a repository with its tip's compact commit view.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/repo_branch_view.ts"
)]
pub struct RepoBranchView {
    /// Branch name: the part of `mirror/<repo>/<rest>` after the repo prefix
    /// (nested names keep their slashes, e.g. `feature/x`).
    pub name: String,
    /// Snapshot id the branch ref points at.
    pub snapshot: String,
    /// The tip snapshot as a [CommitView]; `null` when the ref is dangling
    /// (the snapshot record is missing) -- the row is kept either way.
    pub head_commit: Option<CommitView>,
}

/// One tag of a repository.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/repo_tag_view.ts")]
pub struct RepoTagView {
    /// Tag name: the part after `mirror/<repo>/tags/`.
    pub name: String,
    /// Snapshot id the tag ref points at.
    pub snapshot: String,
}

/// repos.refs.list result: the repo's branches and tags as the RefStore
/// carries them.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/repo_refs_result.ts"
)]
pub struct RepoRefsResult {
    /// Repo name.
    pub repo: String,
    /// The repo entry's default branch.
    pub default_branch: String,
    /// Branches: default branch first, then alphabetical by name.
    pub branches: Vec<RepoBranchView>,
    /// Tags, alphabetical by name.
    pub tags: Vec<RepoTagView>,
}

/// repos.commits result: one page of a ref's reachable commit history.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/repo_commits_result.ts"
)]
pub struct RepoCommitsResult {
    /// Repo name.
    pub repo: String,
    /// The ref actually read: the request's `ref`, or the default branch when
    /// it was omitted.
    pub r#ref: String,
    /// Reachable commits, newest timestamp first (snapshot id breaks ties).
    pub commits: Vec<CommitView>,
    /// True when more commits are reachable than this page returned.
    pub truncated: bool,
}

// --- backup export (slice 7g) ----------------------------------------------

/// admin.export params: where on the SERVER to write the export. Absent or
/// blank uses the REST route's own default (`noa-backup`, relative to the
/// server process's working directory).
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/admin_export_params.ts"
)]
pub struct AdminExportParams {
    /// Output directory path on the SERVER (never the browser's machine):
    /// the export creates it, copies the database into it, bundles every
    /// mirror scratch, and writes `manifest.json` there. Trimmed; absent,
    /// `null` or blank = `noa-backup`. The REST route reads the same
    /// directory from its body's `out` member.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub out: Option<String>,
}

/// One artifact an export wrote: the REST manifest row verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/admin_export_file.ts"
)]
pub struct AdminExportFile {
    /// File name inside the output directory (`noa.redb`, `<job>.bundle`).
    pub name: String,
    /// SHA-256 of the artifact, lowercase hex.
    pub sha256: String,
    /// Artifact size in bytes.
    #[ts(type = "number")]
    pub bytes: u64,
}

/// admin.export result: the REST route's manifest plus the resolved `out`
/// directory it was written to.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/admin_export_result.ts"
)]
pub struct AdminExportResult {
    /// Always `noa.backup/1` (the schema [backup::import_state] checks).
    pub schema: String,
    /// Server version that produced the backup (the package version).
    pub version: String,
    /// The directory on the server the export wrote (the trimmed `out`
    /// echo; the REST manifest itself does not carry it).
    pub out: String,
    /// Every artifact written: `noa.redb` first, then one bundle per
    /// mirror scratch.
    pub files: Vec<AdminExportFile>,
}

// --- references: cross-references inside rendered bodies (slice 7i) -----

/// What a reference in a rendered body points at. Both `#N` and `!N` are
/// `number` references -- the console decides which spelling it asks about
/// and the server answers BOTH number spaces; a `user` reference is an
/// `@name` mention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename_all = "snake_case")]
#[ts(export, export_to = "../packages/webui/src/bindings/ref_kind.ts")]
pub enum RefKind {
    /// `#N` or `!N`: resolved against the issue AND the merge-request store.
    Number,
    /// `@name`: resolved against the user registry.
    User,
}

/// One reference to resolve, exactly as a body spells it.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/ref_input.ts")]
pub struct RefInput {
    /// `number` | `user`.
    pub kind: RefKind,
    /// A number: the canonical decimal spelling of a positive integer (ASCII
    /// digits, no sign, no leading zero, at most 20 of them -- anything else
    /// is INVALID_PARAMS naming it). A user: a registry name, matched
    /// EXACTLY (case-sensitive) -- any other spelling answers `none`.
    pub value: String,
}

/// refs.resolve params: the batch one rendered body carries.
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/refs_resolve_params.ts"
)]
pub struct RefsResolveParams {
    /// At most [MAX_RESOLVE_REFS] entries; the answer carries one entry per
    /// input, in the same order.
    pub refs: Vec<RefInput>,
}

/// The projection of the issue or the merge request a number reference
/// resolved to: its number and its title, nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/ref_number_target.ts"
)]
pub struct RefNumberTarget {
    /// The issue's or the request's number.
    #[ts(type = "number")]
    pub number: u64,
    /// Its stored title.
    pub title: String,
}

/// The projection of a known identity a mention resolved to: the name
/// alone. The registry row's role and creation time are NOT part of it (the
/// no-leak decision, see [refs_resolve]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/ref_user_target.ts"
)]
pub struct RefUserTarget {
    /// The identity name (`^[a-z0-9][a-z0-9-]{0,63}$`, or `bootstrap`).
    pub name: String,
}

/// One resolved reference: the input echoed, plus every target it resolved
/// to (`null` where nothing is stored under it).
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export, export_to = "../packages/webui/src/bindings/ref_resolution.ts")]
pub struct RefResolution {
    /// The input's kind.
    pub kind: RefKind,
    /// The input's value.
    pub value: String,
    /// For a number: the ISSUE stored under it, or `null`.
    pub issue: Option<RefNumberTarget>,
    /// For a number: the MERGE REQUEST stored under it, or `null`.
    pub merge_request: Option<RefNumberTarget>,
    /// For a user: the known identity, or `null`.
    pub user: Option<RefUserTarget>,
}

/// refs.resolve result: one entry per input, in the input's order.
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../packages/webui/src/bindings/refs_resolve_result.ts"
)]
pub struct RefsResolveResult {
    /// The resolutions, one per input, same order.
    pub refs: Vec<RefResolution>,
}

/// The manifest `export_state` returns, deserialized into the same file
/// struct; the RPC answer adds `out` on top of it.
#[derive(Deserialize)]
struct ExportManifest {
    schema: String,
    version: String,
    files: Vec<AdminExportFile>,
}

/// True when the request is a WebSocket handshake: the upgrade header names
/// websocket (RFC 6455 `Upgrade`; the server's own upgrade extractor looks
/// for the same thing). A plain JSON-RPC POST carries no such header.
fn is_websocket_upgrade(headers: &HeaderMap) -> bool {
    headers
        .get(axum::http::header::UPGRADE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
}

/// [`is_websocket_upgrade`] for the sibling module that reads the other
/// WebSocket-only carriage, the one-time ticket (`server::rpc_tickets`).
#[must_use]
pub fn is_websocket_upgrade_public(headers: &HeaderMap) -> bool {
    is_websocket_upgrade(headers)
}

/// The token query parameter, read ONLY on a WebSocket upgrade (see
/// [`is_websocket_upgrade`]); on any other request the query is ignored.
fn upgrade_token(headers: &HeaderMap, uri: &Uri) -> Option<String> {
    if !is_websocket_upgrade(headers) {
        return None;
    }
    uri.query()?.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == "token" && !value.is_empty()).then(|| value.to_owned())
    })
}

/// A method that takes no arguments accepts the three spellings the profile
/// treats as "no params" and refuses everything else.
fn no_params(params: &Value) -> Result<(), JsonRpcError> {
    match params {
        Value::Null => Ok(()),
        Value::Object(map) if map.is_empty() => Ok(()),
        Value::Array(items) if items.is_empty() => Ok(()),
        _ => Err(JsonRpcError::invalid_params(
            "this method takes no arguments",
        )),
    }
}

/// Deserialize the ONE named-params object a call carries.
///
/// null, {} and [] all mean "no arguments"; a non-empty array is refused
/// rather than silently read as empty -- an ignored argument would be a
/// silent wrong answer, and this profile has no positional form.
fn parse_params<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, JsonRpcError> {
    let named = match params {
        Value::Object(map) => Value::Object(map),
        Value::Array(items) if items.is_empty() => json!({}),
        Value::Null => json!({}),
        _ => {
            return Err(JsonRpcError::invalid_params(
                "params must be one named object",
            ))
        }
    };
    serde_json::from_value(named).map_err(|e| JsonRpcError::invalid_params(&e.to_string()))
}

/// Map a handler's HTTP status onto the profile's error codes, keeping the
/// handler's message and the HTTP status as evidence.
fn status_rpc_error(status: StatusCode, body: Value) -> JsonRpcError {
    let code = match status.as_u16() {
        401 | 403 => error_codes::AUTH_ERROR,
        400 | 404 | 409 | 422 => error_codes::INVALID_PARAMS,
        _ => error_codes::INTERNAL_ERROR,
    };
    let message = body
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("request rejected")
        .to_owned();
    JsonRpcError::new(code, message).with_data(json!({
        "http_status": status.as_u16(),
        // A conflicted merge reports the colliding paths at the top level of
        // its REST body; carry them so an RPC client can show them too.
        "conflicts": body.get("conflicts").cloned().unwrap_or(Value::Null),
        // A review-gated merge names every reason it stays closed; the
        // counts alone read as "3 of 1 approvals" and hide the real cause.
        "blocking": body.get("blocking").cloned().unwrap_or(Value::Null),
    }))
}

/// Turn an axum handler's Response into the RPC result shape: a success body
/// passes through verbatim, an error status becomes a structured JSON-RPC
/// error.
async fn finish_response(response: Response) -> Result<Value, JsonRpcError> {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), MAX_REPLAY_BODY)
        .await
        .map_err(|error| {
            JsonRpcError::new(
                error_codes::INTERNAL_ERROR,
                format!("handler body could not be read whole: {error}"),
            )
        })?;
    // A 204 (or any empty success) answers `null`; anything else must be
    // JSON, or the handler and this lane disagree about the wire and the
    // caller must hear that rather than a fabricated empty result.
    let body: Value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).map_err(|error| {
            JsonRpcError::new(
                error_codes::INTERNAL_ERROR,
                format!("handler body was not JSON: {error}"),
            )
        })?
    };
    if status.is_success() {
        Ok(body)
    } else {
        Err(status_rpc_error(status, body))
    }
}

/// [finish_response] for handlers that answer
/// Result<_, (StatusCode, Json<E>)> -- the extractor-level error shape every
/// noa handler uses.
async fn finish<E>(outcome: Result<Response, (StatusCode, Json<E>)>) -> Result<Value, JsonRpcError>
where
    E: serde::Serialize,
{
    match outcome {
        Ok(response) => finish_response(response).await,
        Err((status, body)) => Err(status_rpc_error(
            status,
            serde_json::to_value(body.0).unwrap_or(Value::Null),
        )),
    }
}

// --- browse/diff resolvers -------------------------------------------------
//
// These read the stores directly instead of replaying a REST handler: /api/v1
// has no single-snapshot, no PR-diff and no identity endpoint, and its
// tree/blob routes answer different shapes (no full path, no metadata,
// capitalized kind), so there is nothing to replay. The conventions above
// still hold: ONE named params object in, a [wire_result]-typed struct out,
// and every refusal is a typed JSON-RPC error carrying the HTTP-status
// evidence [status_rpc_error] attaches.

/// The largest blob `blob.get` will load and base64 into one RPC reply (raw
/// bytes, before base64 encoding).
///
/// This is NOT a reply-size bound, and the profile has none: plana-rpc-server
/// passes `max_message_bytes` / `max_frame_bytes` to tungstenite as INBOUND
/// read limits only, so a server reply may be larger than one MiB. What this
/// cap protects is the control plane's character: a 1 MiB raw blob is ~1.37
/// MiB once base64 encoded (plus the JSON envelope) — far more than a console
/// control message should carry, so bulk bytes belong on
/// `GET /api/v1/blob/{hash}`. The size is checked against the store's
/// recorded length BEFORE the bytes are loaded (see [read_blob_capped]), and
/// the cap keeps the lane's rule that a payload it should not carry is an
/// ERROR, never a silently truncated reply.
pub const MAX_RPC_BLOB_BYTES: usize = 1024 * 1024;

/// An explicit refusal this module decided on, shaped exactly like a
/// replayed handler status: the message plus the HTTP-status evidence.
fn typed_error(status: StatusCode, message: impl Into<String>) -> JsonRpcError {
    status_rpc_error(status, json!({ "error": message.into() }))
}

fn not_found_error(message: impl Into<String>) -> JsonRpcError {
    typed_error(StatusCode::NOT_FOUND, message)
}

/// A storage failure: the detail goes to the log, the caller gets the same
/// constant shape the REST handlers answer, so no internal path or database
/// detail crosses the wire.
fn internal_error(context: &str, error: impl std::fmt::Display) -> JsonRpcError {
    tracing::error!("{context}: {error}");
    typed_error(StatusCode::INTERNAL_SERVER_ERROR, "internal server error")
}

/// Serialize one wire result. Every browse/diff answer is built from a
/// ts-rs-exported struct, never a bare `json!` literal, so the generated
/// TypeScript and the serialized shape cannot drift; a failure here is our
/// bug, hence an internal error, never a caller error.
fn wire_result<T: Serialize>(value: &T, context: &str) -> Result<Value, JsonRpcError> {
    serde_json::to_value(value).map_err(|error| internal_error(&format!("{context} result"), error))
}

/// Wire spelling of a tree entry kind.
///
/// [EntryKind] serializes with its Rust variant names; the console contract
/// is lowercase and documented on the reference page, so the mapping is
/// explicit rather than serde-default.
fn kind_wire(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::Blob => "blob",
        EntryKind::Tree => "tree",
        EntryKind::Executable => "executable",
        EntryKind::Symlink => "symlink",
        EntryKind::Gitlink => "gitlink",
    }
}

fn join_path(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}/{name}")
    }
}

/// The tree hash a snapshot's root names; `None` for the empty-snapshot
/// sentinel, which means the empty tree by definition and so resolves
/// without a store read.
async fn snapshot_tree_hash<S: SnapshotStore>(
    snapshot_store: &S,
    id: &SnapshotId,
    label: &str,
) -> Result<Option<String>, JsonRpcError> {
    if id.is_empty() {
        return Ok(None);
    }
    match snapshot_store.get(id).await {
        Ok(snapshot) => Ok(Some(snapshot.tree_hash)),
        Err(error) if is_snapshot_not_found(&error) => {
            Err(not_found_error(format!("{label} not found: {id}")))
        }
        Err(error) => Err(internal_error(&format!("{label} read"), error)),
    }
}

/// The entries one snapshot's tree holds (none for the empty sentinel).
async fn snapshot_tree_entries<S, O>(
    snapshot_store: &S,
    object_store: &O,
    id: &SnapshotId,
    label: &str,
) -> Result<Vec<TreeEntry>, JsonRpcError>
where
    S: SnapshotStore,
    O: ObjectStore,
{
    let Some(tree_hash) = snapshot_tree_hash(snapshot_store, id, label).await? else {
        return Ok(Vec::new());
    };
    match object_store.get_tree(&TreeId(tree_hash.clone())).await {
        Ok(entries) => Ok(entries.0),
        Err(error) if is_object_not_found(&error) => Err(not_found_error(format!(
            "tree '{tree_hash}' referenced by {label} is missing"
        ))),
        Err(error) => Err(internal_error(&format!("{label} tree read"), error)),
    }
}

/// The changed paths shared by `diff.pr` and `diff.snapshots`, sorted by
/// path so equal snapshots always answer byte-for-byte equal results.
async fn changed_paths<O: ObjectStore>(
    object_store: &O,
    base_entries: &[TreeEntry],
    head_entries: &[TreeEntry],
) -> Vec<FileDiffWire> {
    let mut files = diff_snapshots_recursive(base_entries, head_entries, "", object_store).await;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files.into_iter().map(file_diff_wire).collect()
}

/// Map libnoa's diff enum onto the console's lowercase wire spelling. The
/// library enum keeps its published serde wire; this is the only place the
/// two spellings meet.
fn file_diff_wire(diff: FileDiff) -> FileDiffWire {
    FileDiffWire {
        path: diff.path,
        kind: match diff.kind {
            DiffKind::Added => FileDiffKindWire::Added,
            DiffKind::Modified => FileDiffKindWire::Modified,
            DiffKind::Deleted => FileDiffKindWire::Deleted,
        },
    }
}

/// `snapshots.get`: one snapshot record, or a typed 404.
async fn snapshot_get(state: &AppState, params: SnapshotGetParams) -> Result<Value, JsonRpcError> {
    let store = state
        .snapshot_store()
        .map_err(|error| internal_error("snapshots.get snapshot store", error))?;
    let id = SnapshotId(params.id);
    let snapshot = match store.get(&id).await {
        Ok(snapshot) => snapshot,
        Err(error) if is_snapshot_not_found(&error) => {
            return Err(not_found_error(format!("snapshot '{id}' not found")));
        }
        Err(error) => return Err(internal_error("snapshots.get snapshot read", error)),
    };
    wire_result(&snapshot, "snapshots.get")
}

/// `tree.list`: one level of the tree named by `hash`, optionally after
/// walking `path` segment by segment. Every segment must resolve to a
/// `Tree` entry; a missing segment (or a file-like entry where the path
/// expects a directory) is a typed 404, never a partial listing. Empty
/// segments are skipped (`/src` and `src` name the same directory), the
/// walker's long-standing leniency; the `diff.file`-only refusal of such a
/// path is that method's own precondition, not this one's.
async fn tree_list(state: &AppState, params: TreeListParams) -> Result<Value, JsonRpcError> {
    let store = state
        .object_store()
        .map_err(|error| internal_error("tree.list object store", error))?;
    let (entries, prefix) = directory_entries(
        &store,
        &params.hash,
        params.path.as_deref().unwrap_or_default(),
        "tree.list",
    )
    .await?
    .found()?;
    let mut wires: Vec<TreeEntryWire> = entries
        .iter()
        .map(|entry| TreeEntryWire {
            name: entry.name.clone(),
            kind: kind_wire(entry.kind).to_owned(),
            id: entry.id.clone(),
            path: join_path(&prefix, &entry.name),
        })
        .collect();
    wires.sort_by(|a, b| a.name.cmp(&b.name));
    wire_result(
        &TreeListResult {
            path: prefix,
            entries: wires,
        },
        "tree.list",
    )
}

/// Where a directory walk through a tree ended.
enum DirectoryWalk {
    /// The entries of the directory the path names, and the path itself
    /// (`""` at the root).
    Found(Vec<TreeEntry>, String),
    /// A segment names no entry of the directory reached, or names a
    /// file-like entry where the path expects a directory: the path
    /// describes nothing that exists. The string is the reason.
    NoEntry(String),
    /// The root tree, or a tree an entry referenced, is not in the store.
    /// The string is the reason.
    Dangling(String),
}

impl DirectoryWalk {
    /// The entries, or the typed 404 a browse read answers when the walk
    /// did not reach a directory (either kind of miss reads the same to
    /// a caller that asked for a listing).
    fn found(self) -> Result<(Vec<TreeEntry>, String), JsonRpcError> {
        match self {
            DirectoryWalk::Found(entries, prefix) => Ok((entries, prefix)),
            DirectoryWalk::NoEntry(reason) | DirectoryWalk::Dangling(reason) => {
                Err(not_found_error(reason))
            }
        }
    }
}

/// Walk the directory `path` names under the tree `root`, segment by
/// segment: the ONE walker behind `tree.list` (which lists what it finds)
/// and `diff.file` (which looks a file's last segment up in it). Segments
/// are read leniently -- an empty segment is skipped, so `/x` resolves
/// like `x` (the pre-delta `tree.list` contract, kept) -- and `diff.file`
/// refuses such a path itself before walking it. Every non-empty segment
/// must resolve to a `Tree` entry; a missing segment, or a file-like entry
/// where the path expects a directory, ends the walk as
/// [DirectoryWalk::NoEntry] and a dangling tree as
/// [DirectoryWalk::Dangling] -- never a partial walk. `context` names the
/// method in the log line an internal failure writes.
async fn directory_entries<O: ObjectStore>(
    store: &O,
    root: &str,
    path: &str,
    context: &str,
) -> Result<DirectoryWalk, JsonRpcError> {
    let mut entries = match store.get_tree(&TreeId(root.to_owned())).await {
        Ok(tree) => tree.0,
        Err(error) if is_object_not_found(&error) => {
            return Ok(DirectoryWalk::Dangling(format!(
                "tree '{}' not found",
                echo_path(root)
            )));
        }
        Err(error) => return Err(internal_error(&format!("{context} root tree"), error)),
    };
    let mut prefix = String::new();
    for segment in path.split('/').filter(|segment| !segment.is_empty()) {
        let (tree_id, next) = {
            let Some(entry) = entries.iter().find(|entry| entry.name == segment) else {
                return Ok(DirectoryWalk::NoEntry(format!(
                    "tree '{}' has no entry '{}' under '{}'",
                    echo_path(root),
                    echo_path(segment),
                    echo_path(&prefix)
                )));
            };
            if entry.kind != EntryKind::Tree {
                return Ok(DirectoryWalk::NoEntry(format!(
                    "'{}' is a {} entry, not a directory",
                    echo_path(&join_path(&prefix, segment)),
                    kind_wire(entry.kind)
                )));
            }
            (entry.id.clone(), join_path(&prefix, segment))
        };
        prefix = next;
        entries = match store.get_tree(&TreeId(tree_id.clone())).await {
            Ok(tree) => tree.0,
            Err(error) if is_object_not_found(&error) => {
                return Ok(DirectoryWalk::Dangling(format!(
                    "tree '{}' referenced by path '{}' not found",
                    echo_path(&tree_id),
                    echo_path(&prefix)
                )));
            }
            Err(error) => return Err(internal_error(&format!("{context} nested tree"), error)),
        };
    }
    Ok(DirectoryWalk::Found(entries, prefix))
}

/// The most characters of a caller-supplied path a 404 message echoes.
const MAX_ECHOED_PATH_CHARS: usize = 256;

/// A path as a 404 message names it: at most [MAX_ECHOED_PATH_CHARS]
/// characters plus an ellipsis when it was cut, so an oversized request
/// never echoes its megabyte back.
fn echo_path(path: &str) -> String {
    let mut chars = path.chars();
    let head: String = chars.by_ref().take(MAX_ECHOED_PATH_CHARS).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// The `diff.file` precondition: why a path is not a tree path -- it starts
/// with `/` or holds an empty segment (`//`). The shared walker reads such
/// a path leniently (an empty segment is skipped, so `/mod.txt` resolves
/// to the root's `mod.txt`), which is `tree.list`'s kept contract; a diff
/// names ONE file, and there the answer is the typed 404, never a root
/// fallback.
fn malformed_path(path: &str) -> Option<String> {
    (path.starts_with('/') || path.contains("//")).then(|| {
        format!(
            "path '{}' is not a tree path: a path from the root has no leading or empty segment",
            echo_path(path)
        )
    })
}

/// `blob.get`: one blob's raw bytes, base64 encoded, plus its true size.
///
/// A blob over [MAX_RPC_BLOB_BYTES] is refused as typed INVALID_PARAMS with
/// the cap in the message; the HTTP blob route is the transport built for
/// payloads that size.
async fn blob_get(state: &AppState, params: BlobGetParams) -> Result<Value, JsonRpcError> {
    let store = state
        .object_store()
        .map_err(|error| internal_error("blob.get object store", error))?;
    let hash = params.hash;
    let data = read_blob_capped(&store, &hash).await?;
    let content = base64::engine::general_purpose::STANDARD.encode(&data);
    wire_result(
        &BlobGetResult {
            hash,
            encoding: "base64".to_string(),
            content,
            size: data.len(),
        },
        "blob.get",
    )
}

/// The refusal for a blob past [MAX_RPC_BLOB_BYTES], naming the size and the
/// REST route that is built for it.
fn oversize_blob_error(hash: &str, len: usize) -> JsonRpcError {
    JsonRpcError::invalid_params(&format!(
        "blob '{hash}' is {len} bytes; this lane base64-encodes at most {MAX_RPC_BLOB_BYTES} bytes per reply (1 MiB raw is ~1.37 MiB once encoded), so fetch it over GET /api/v1/blob/{hash}"
    ))
}

/// What [load_blob_capped] made of one blob.
enum CappedBlob {
    /// The whole blob, within [MAX_RPC_BLOB_BYTES].
    Loaded(Vec<u8>),
    /// The blob is over [MAX_RPC_BLOB_BYTES] and was NOT read: the length
    /// is the store's record (or the read size, for a store with no probe).
    Oversize(usize),
}

/// Load one blob while enforcing [MAX_RPC_BLOB_BYTES] BEFORE its bytes are
/// materialised: the store's recorded length is checked first, and only a
/// blob that passes is read. A backend that cannot report a length without
/// reading (the [ObjectStore::blob_len] default is `None`) still gets the
/// post-read check as a second line, but the common store refuses an oversize
/// blob without ever allocating it. An oversize blob answers
/// [CappedBlob::Oversize] so a caller that treats size as a verdict
/// (`diff.file`) can say so without parsing a refusal; a missing blob is
/// the typed 404 either way. `context` names the method in the log line
/// an internal failure writes.
async fn load_blob_capped<O: ObjectStore>(
    store: &O,
    hash: &str,
    context: &str,
) -> Result<CappedBlob, JsonRpcError> {
    let id = BlobId(hash.to_string());
    match store.blob_len(&id).await {
        Ok(Some(len)) if len > MAX_RPC_BLOB_BYTES => return Ok(CappedBlob::Oversize(len)),
        Ok(_) => {}
        Err(error) if is_object_not_found(&error) => {
            return Err(not_found_error(format!("blob '{hash}' not found")));
        }
        Err(error) => return Err(internal_error(&format!("{context} size probe"), error)),
    }
    let data = match store.get_blob(&id).await {
        Ok(data) => data,
        Err(error) if is_object_not_found(&error) => {
            return Err(not_found_error(format!("blob '{hash}' not found")));
        }
        Err(error) => return Err(internal_error(&format!("{context} blob read"), error)),
    };
    // Second line, for stores whose blob_len could not tell us the size.
    if data.len() > MAX_RPC_BLOB_BYTES {
        return Ok(CappedBlob::Oversize(data.len()));
    }
    Ok(CappedBlob::Loaded(data))
}

/// [load_blob_capped] as `blob.get` reads it: the bytes, or the typed
/// INVALID_PARAMS refusal naming the cap for an oversize blob.
async fn read_blob_capped<O: ObjectStore>(store: &O, hash: &str) -> Result<Vec<u8>, JsonRpcError> {
    match load_blob_capped(store, hash, "blob.get").await? {
        CappedBlob::Loaded(data) => Ok(data),
        CappedBlob::Oversize(len) => Err(oversize_blob_error(hash, len)),
    }
}

/// What `diff.pr` answers for one PR: the snapshot pair, where it came
/// from, the head side's tree hash and the changed files.
struct PrDiff {
    base: SnapshotId,
    head: SnapshotId,
    source: DiffPrSource,
    head_tree: String,
    files: Vec<FileDiffWire>,
}

/// Compute the diff answer for a PR: the pair [diff_pr_pair] selects, the
/// changed paths between their trees, and the head side's tree hash -- the
/// identity `PrReview.head` stores and a thread anchor's `head_tree` is
/// judged against (empty for the empty-snapshot sentinel).
async fn pr_diff(state: &AppState, record: &PrRecord) -> Result<PrDiff, JsonRpcError> {
    let number = record.number;
    let snapshot_store = state
        .snapshot_store()
        .map_err(|error| internal_error("diff.pr snapshot store", error))?;
    let object_store = state
        .object_store()
        .map_err(|error| internal_error("diff.pr object store", error))?;
    let (base_id, head_id, source) = diff_pr_pair(state, &snapshot_store, record).await?;
    let base_label = format!("base snapshot of pull request #{number}");
    let head_label = format!("head snapshot of pull request #{number}");
    let base_entries =
        snapshot_tree_entries(&snapshot_store, &object_store, &base_id, &base_label).await?;
    let head_entries =
        snapshot_tree_entries(&snapshot_store, &object_store, &head_id, &head_label).await?;
    let files = changed_paths(&object_store, &base_entries, &head_entries).await;
    let head_tree = snapshot_tree_hash(&snapshot_store, &head_id, &head_label)
        .await?
        .unwrap_or_default();
    Ok(PrDiff {
        base: base_id,
        head: head_id,
        source,
        head_tree,
        files,
    })
}

/// The head side's tree hash of the pair `diff.pr` answers for one PR: the
/// merge snapshot's tree for a merged PR whose merge snapshot is on file
/// (what actually landed), otherwise the head workspace tip's snapshot tree.
/// `prs.threads.list` compares thread anchors against it; `diff.pr` answers
/// the same value.
async fn pr_diff_head_tree(state: &AppState, record: &PrRecord) -> Result<String, JsonRpcError> {
    let snapshot_store = state
        .snapshot_store()
        .map_err(|error| internal_error("diff.pr snapshot store", error))?;
    let (_, head_id, _) = diff_pr_pair(state, &snapshot_store, record).await?;
    let label = format!("head snapshot of pull request #{}", record.number);
    Ok(snapshot_tree_hash(&snapshot_store, &head_id, &label)
        .await?
        .unwrap_or_default())
}

/// `diff.pr`: which two snapshots the PR's changed files are measured
/// between.
///
/// An OPEN PR answers the live pair the console shows: the base snapshot
/// pinned when the PR opened, against the head workspace's CURRENT tip. A
/// MERGED PR answers what actually landed: its `merge_snapshot` against
/// `merge_snapshot.parents[0]` (the base tip at merge time), so the file list
/// cannot drift when the head workspace advances afterwards. The result says
/// which pair it used ([DiffPrSource]) and carries both snapshot ids, so the
/// client can label the diff and hand the ids to `diff.snapshots` /
/// `snapshots.get` without a second lookup. `head_tree` is the tree hash of
/// the head snapshot the pair ends at (the identity thread anchors bind to).
async fn diff_pr(state: &AppState, params: DiffPrParams) -> Result<Value, JsonRpcError> {
    let number = params.number;
    let record = match state.pr_store.get(number).await {
        Ok(Some(record)) => record,
        Ok(None) => return Err(not_found_error(format!("pull request #{number} not found"))),
        Err(error) => return Err(internal_error("diff.pr record read", error)),
    };
    let diff = pr_diff(state, &record).await?;
    wire_result(
        &DiffPrResult {
            number,
            base: diff.base.0,
            head: diff.head.0,
            head_tree: diff.head_tree,
            source: diff.source,
            files: diff.files,
        },
        "diff.pr",
    )
}

/// The pair [diff_pr] diffs, plus where it came from.
///
/// A merged PR with its merge snapshot on file answers
/// `merge_snapshot.parents[0]` against `merge_snapshot` itself. A merge
/// snapshot that is absent, dangling, or has no parent falls back to the open
/// pair and labels it [DiffPrSource::HeadTip], rather than failing a
/// historical PR whose landed snapshot is simply not there to diff against.
async fn diff_pr_pair<S: SnapshotStore>(
    state: &AppState,
    snapshot_store: &S,
    record: &PrRecord,
) -> Result<(SnapshotId, SnapshotId, DiffPrSource), JsonRpcError> {
    if record.state == "merged" {
        if let Some(merge_id) = record.merge_snapshot.as_deref() {
            let merge_id = SnapshotId(merge_id.to_string());
            match snapshot_store.get(&merge_id).await {
                Ok(snapshot) => {
                    if let Some(base) = snapshot.parents.first() {
                        return Ok((base.clone(), snapshot.id, DiffPrSource::MergeSnapshot));
                    }
                    tracing::warn!(
                        "diff.pr: merge snapshot {} of pull request #{} has no parents; diffing the open pair",
                        merge_id,
                        record.number
                    );
                }
                Err(error) if is_snapshot_not_found(&error) => {
                    tracing::warn!(
                        "diff.pr: merge snapshot {} of pull request #{} is not on file; diffing the open pair",
                        merge_id,
                        record.number
                    );
                }
                Err(error) => return Err(internal_error("diff.pr merge snapshot read", error)),
            }
        }
    }
    // The open pair: the pinned base snapshot against the head workspace's
    // CURRENT tip.
    let workspaces = state
        .workspace_manager()
        .map_err(|error| internal_error("diff.pr workspace store", error))?;
    let head = match workspaces.get(&record.head).await {
        Ok(Some(workspace)) => workspace,
        Ok(None) => {
            return Err(not_found_error(format!(
                "head workspace '{}' of pull request #{} not found",
                record.head, record.number
            )));
        }
        Err(error) => return Err(internal_error("diff.pr head workspace read", error)),
    };
    Ok((
        SnapshotId(record.base_snapshot.clone()),
        head.head,
        DiffPrSource::HeadTip,
    ))
}

/// `diff.snapshots`: the same changed-path list for any two snapshots, with
/// no PR wrapper (the primitive a branch/commit compare reuses).
async fn diff_snapshots_rpc(
    state: &AppState,
    params: DiffSnapshotsParams,
) -> Result<Value, JsonRpcError> {
    let snapshot_store = state
        .snapshot_store()
        .map_err(|error| internal_error("diff.snapshots snapshot store", error))?;
    let object_store = state
        .object_store()
        .map_err(|error| internal_error("diff.snapshots object store", error))?;
    let base = SnapshotId(params.base);
    let head = SnapshotId(params.head);
    let base_entries =
        snapshot_tree_entries(&snapshot_store, &object_store, &base, "base snapshot").await?;
    let head_entries =
        snapshot_tree_entries(&snapshot_store, &object_store, &head, "head snapshot").await?;
    let files = changed_paths(&object_store, &base_entries, &head_entries).await;
    wire_result(&DiffSnapshotsResult { files }, "diff.snapshots")
}

/// Context lines of unchanged text around each change in a `diff.file` hunk.
pub const DIFF_FILE_CONTEXT_LINES: usize = 3;

/// The most hunks one `diff.file` answer carries. Past it the answer is
/// the verdict `truncated: true` with NO hunks: a file with more changes
/// than this is a generated listing, not a review's read, and a cap is a
/// verdict, never partial content.
pub const MAX_DIFF_FILE_HUNKS: usize = 400;

/// The most lines one `diff.file` answer carries, across every hunk -- the
/// bound on what one console panel renders. Past it the answer is
/// `truncated: true` with no hunks.
pub const MAX_DIFF_FILE_LINES: usize = 20_000;

/// The longest a `diff.file` line diff may run. Myers' algorithm is
/// quadratic in the number of lines when the two sides share few of them (a
/// regenerated or minified file), so the diff is given this budget on the
/// blocking pool; a diff that is not done when the deadline passes answers
/// `truncated: true` with NO hunks -- the coarse replacement `similar`
/// falls back to on timeout is not a completed line diff, and serving it
/// would let the same pair diff differently under load. The budget, not a
/// line count, is what bounds the work: a long file that shares most lines
/// is a cheap diff and stays diffable.
pub const DIFF_FILE_DEADLINE: Duration = Duration::from_millis(500);

/// The line-diff lane: the most `diff.file` line diffs one server process
/// runs at once. Each may burn [DIFF_FILE_DEADLINE] on the blocking pool,
/// which every redb read shares; without a lane, an authenticated reader
/// with many connections could still hold one core per connection. The
/// server owns ONE [crate::server::AppState], so this pool is process-wide
/// in production (tests build their own, which keeps them isolated).
pub const DIFF_FILE_SLOTS: usize = 4;

/// How long a `diff.file` call waits for one of the [DIFF_FILE_SLOTS]
/// slots before answering. A full lane answers the EXISTING `truncated`
/// verdict (no hunks) rather than a new `SERVICE_BUSY` error class: the
/// console already degrades to its "too large" copy, so the UI stays quiet
/// and no retry storm starts on a busy server. The wait is long enough that
/// a slow diff ahead of a caller does not normally consume it.
pub const DIFF_FILE_SLOT_WAIT: Duration = Duration::from_secs(2);

/// One side of a `diff.file` read.
enum SideBlob {
    /// The path names no file on this side (absent, or a directory): an
    /// empty text to diff against.
    Absent,
    /// The file is over [MAX_RPC_BLOB_BYTES]: never read, never diffed.
    Oversize,
    /// The path names a gitlink: its id is a commit, not a blob, so there
    /// is no text to read. The pair answers `binary`, never a one-sided
    /// diff that hides the submodule pointer.
    Gitlink,
    /// The file's bytes.
    Loaded(Vec<u8>),
}

impl SideBlob {
    /// The bytes, or empty for an absent side (an added file has no base;
    /// a deleted file has no head).
    fn bytes_or_empty(self) -> Vec<u8> {
        match self {
            SideBlob::Loaded(bytes) => bytes,
            _ => Vec::new(),
        }
    }
}

/// Split a tree path into its parent directory and its last segment; a
/// bare name has the root (`""`) as its parent. A path with a leading or
/// empty segment never reaches a `diff.file` lookup: that method refuses it
/// first (the shared walker itself is lenient).
fn split_path(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

/// Resolve one side of a `diff.file` call: the snapshot's tree walked to
/// the path's directory, the last segment looked up there, and its blob
/// loaded under the lane's cap. A side the path names no file on is
/// [SideBlob::Absent] -- a file added in a NEW directory has no base, and
/// that is an empty text, not an error. A dangling tree (an id the store
/// does not hold) stays the typed 404 the browse reads answer.
async fn side_blob<S: SnapshotStore, O: ObjectStore>(
    snapshot_store: &S,
    object_store: &O,
    id: &SnapshotId,
    label: &str,
    path: &str,
) -> Result<SideBlob, JsonRpcError> {
    let Some(root) = snapshot_tree_hash(snapshot_store, id, label).await? else {
        return Ok(SideBlob::Absent);
    };
    let (parent, name) = split_path(path);
    let entries = match directory_entries(object_store, &root, parent, "diff.file").await? {
        DirectoryWalk::Found(entries, _) => entries,
        DirectoryWalk::NoEntry(_) => return Ok(SideBlob::Absent),
        DirectoryWalk::Dangling(reason) => return Err(not_found_error(reason)),
    };
    let Some(entry) = entries.iter().find(|entry| entry.name == name) else {
        return Ok(SideBlob::Absent);
    };
    if entry.kind == EntryKind::Gitlink {
        return Ok(SideBlob::Gitlink);
    }
    if !entry.kind.has_blob_body() {
        return Ok(SideBlob::Absent);
    }
    match load_blob_capped(object_store, &entry.id, "diff.file").await? {
        CappedBlob::Loaded(bytes) => Ok(SideBlob::Loaded(bytes)),
        CappedBlob::Oversize(_) => Ok(SideBlob::Oversize),
    }
}

/// A line token without its terminator (`\r\n`, `\n` or a lone `\r`).
fn line_text(token: &str) -> &str {
    let text = token.strip_suffix('\n').unwrap_or(token);
    text.strip_suffix('\r').unwrap_or(text)
}

/// A hunk range's `@@` start: 1-based, except an empty range (a pure
/// addition where the base has no line, or a pure deletion) is pinned to
/// the line before it -- git's `@@ -0,0 +1,N @@` rule, which is also how
/// `similar` prints its own headers.
fn range_start(range: &std::ops::Range<usize>) -> usize {
    if range.is_empty() {
        range.start
    } else {
        range.start + 1
    }
}

/// The unified hunks between two texts, and whether a bound refused the
/// diff. The texts are diffed line by line with `similar` (the same line
/// tokenization the three-way merge uses) and grouped with
/// [DIFF_FILE_CONTEXT_LINES] of context on each side -- the library's own
/// unified-diff grouping -- so every hunk carries a `@@`-style header plus
/// its lines in file order, terminators dropped.
///
/// Two bounds, in the order they bite: the diff itself runs under
/// [DIFF_FILE_DEADLINE] (see [line_hunks_with_deadline]), and an answer that
/// would pass [MAX_DIFF_FILE_HUNKS] or [MAX_DIFF_FILE_LINES] is refused as a
/// verdict -- no hunks at all, not the ones that fit -- which is what the
/// second element says. The line COUNT is not a bound: a long file that
/// shares most lines is a cheap diff, so it stays diffable.
fn line_hunks(old_text: &str, new_text: &str) -> (Vec<DiffHunk>, bool) {
    line_hunks_with_deadline(old_text, new_text, Instant::now() + DIFF_FILE_DEADLINE)
}

/// [line_hunks] with the deadline explicit, so a test can hand it one that
/// has already passed and prove the verdict without waiting out the clock.
///
/// The deadline is checked on the clock immediately after `similar`
/// returns: `similar` has no public "I timed out" flag, but it checks the
/// same `Instant` the same way (`deadline_exceeded` is `now > deadline`),
/// so its fallback always lands past the deadline this check sees. A diff
/// that made it is then grouped under the content caps; a diff that did not
/// is the verdict, never the coarse replacement.
fn line_hunks_with_deadline(
    old_text: &str,
    new_text: &str,
    deadline: Instant,
) -> (Vec<DiffHunk>, bool) {
    let diff = similar::TextDiff::configure()
        .deadline(deadline)
        .diff_lines(old_text, new_text);
    if Instant::now() > deadline {
        return (Vec::new(), true);
    }
    let mut hunks = Vec::new();
    let mut lines_so_far = 0usize;
    for group in diff.grouped_ops(DIFF_FILE_CONTEXT_LINES) {
        let Some(first) = group.first() else {
            continue;
        };
        let last = group[group.len() - 1];
        let group_lines: usize = group.iter().map(|op| diff.iter_changes(op).count()).sum();
        if hunks.len() >= MAX_DIFF_FILE_HUNKS || lines_so_far + group_lines > MAX_DIFF_FILE_LINES {
            return (Vec::new(), true);
        }
        let old_range = first.old_range().start..last.old_range().end;
        let new_range = first.new_range().start..last.new_range().end;
        let mut lines: Vec<DiffLine> = Vec::with_capacity(group_lines);
        for op in &group {
            for change in diff.iter_changes(op) {
                lines.push(DiffLine {
                    kind: match change.tag() {
                        similar::ChangeTag::Equal => DiffLineKind::Context,
                        similar::ChangeTag::Delete => DiffLineKind::Deletion,
                        similar::ChangeTag::Insert => DiffLineKind::Addition,
                    },
                    text: line_text(change.value()).to_owned(),
                });
            }
        }
        lines_so_far += lines.len();
        hunks.push(DiffHunk {
            old_start: range_start(&old_range),
            old_lines: old_range.len(),
            new_start: range_start(&new_range),
            new_lines: new_range.len(),
            lines,
        });
    }
    (hunks, false)
}

fn binary_diff(path: &str) -> DiffFileResult {
    DiffFileResult {
        path: path.to_owned(),
        binary: true,
        truncated: false,
        hunks: Vec::new(),
    }
}

fn truncated_diff(path: &str) -> DiffFileResult {
    DiffFileResult {
        path: path.to_owned(),
        binary: false,
        truncated: true,
        hunks: Vec::new(),
    }
}

/// The answer for two loaded texts: binary first (invalid UTF-8 or a NUL
/// byte on either side -- the bytes git itself sniffs for), then the hunks
/// under the caps.
fn diff_file_result(path: &str, old: &[u8], new: &[u8]) -> DiffFileResult {
    let (Ok(old_text), Ok(new_text)) = (std::str::from_utf8(old), std::str::from_utf8(new)) else {
        return binary_diff(path);
    };
    if old_text.contains('\0') || new_text.contains('\0') {
        return binary_diff(path);
    }
    let (hunks, truncated) = line_hunks(old_text, new_text);
    DiffFileResult {
        path: path.to_owned(),
        binary: false,
        truncated,
        hunks,
    }
}

/// `diff.file`: the line hunks between one path's two blobs, for the pair
/// `diff.pr` / `diff.snapshots` named. Each side resolves its OWN tree to
/// the path, so a file one side lacks diffs against empty text (an added
/// file is all additions, a deleted one all deletions); both blobs load
/// under [MAX_RPC_BLOB_BYTES]. A path neither side holds is the typed 404;
/// a non-text file (or a gitlink) is `binary`; an oversize blob or an
/// oversize diff is `truncated` -- partial content is never diffed. The
/// diff itself is synchronous CPU that runs to its deadline whatever the
/// runtime does, so it runs on the blocking pool, never on an async worker,
/// behind the process-wide [DIFF_FILE_SLOTS] lane.
async fn diff_file(state: &AppState, params: DiffFileParams) -> Result<Value, JsonRpcError> {
    let snapshot_store = state
        .snapshot_store()
        .map_err(|error| internal_error("diff.file snapshot store", error))?;
    let object_store = state
        .object_store()
        .map_err(|error| internal_error("diff.file object store", error))?;
    let base = SnapshotId(params.base);
    let head = SnapshotId(params.head);
    let path = params.path;
    if let Some(reason) = malformed_path(&path) {
        return Err(not_found_error(reason));
    }
    let base_blob = side_blob(
        &snapshot_store,
        &object_store,
        &base,
        "base snapshot",
        &path,
    )
    .await?;
    let head_blob = side_blob(
        &snapshot_store,
        &object_store,
        &head,
        "head snapshot",
        &path,
    )
    .await?;
    if matches!(base_blob, SideBlob::Absent) && matches!(head_blob, SideBlob::Absent) {
        return Err(not_found_error(format!(
            "no file at '{}' in base {base} or head {head}",
            echo_path(&path)
        )));
    }
    let result =
        if matches!(base_blob, SideBlob::Oversize) || matches!(head_blob, SideBlob::Oversize) {
            truncated_diff(&path)
        } else if matches!(base_blob, SideBlob::Gitlink) || matches!(head_blob, SideBlob::Gitlink) {
            binary_diff(&path)
        } else {
            let (old, new) = (base_blob.bytes_or_empty(), head_blob.bytes_or_empty());
            line_diff(&state.diff_file_slots, DIFF_FILE_SLOT_WAIT, path, old, new).await?
        };
    wire_result(&result, "diff.file")
}

/// Run one line diff on the blocking pool, holding a lane permit for the
/// whole CPU burst. A call that cannot take a slot within `wait` answers
/// the `truncated` verdict (no hunks) -- the same verdict as an oversize
/// diff, so the console degrades quietly (see [DIFF_FILE_SLOT_WAIT]).
async fn line_diff(
    slots: &std::sync::Arc<tokio::sync::Semaphore>,
    wait: Duration,
    path: String,
    old: Vec<u8>,
    new: Vec<u8>,
) -> Result<DiffFileResult, JsonRpcError> {
    // Equal bytes need no diff at all: answer at once, without a slot and
    // without touching the clock, so "two equal sides are never truncated"
    // is true under load too.
    if old == new {
        return Ok(diff_file_result(&path, &old, &new));
    }
    // The OWNED permit travels into the blocking closure: dropping this
    // future (an abandoned request) must not free the slot while the CPU
    // work is still running.
    let Ok(Ok(permit)) = tokio::time::timeout(wait, slots.clone().acquire_owned()).await else {
        return Ok(truncated_diff(&path));
    };
    tokio::task::spawn_blocking(move || {
        let _slot = permit;
        diff_file_result(&path, &old, &new)
    })
    .await
    .map_err(|error| internal_error("diff.file line diff", error))
}

// --- repo refs and commit history (slice 3e) --------------------------------

/// The repo catalog entry a refs/commits read names, or the typed 404.
async fn repo_entry(state: &AppState, repo: &str) -> Result<RepoEntry, JsonRpcError> {
    match state.repo_registry.get(repo).await {
        Ok(Some(entry)) => Ok(entry),
        Ok(None) => Err(not_found_error(format!("repo '{repo}' is not registered"))),
        Err(error) => Err(internal_error("repos refs catalog read", error)),
    }
}

/// `repos.refs.list`: the repo's branches and tags derived from the shared
/// RefStore (no schema change, no new naming law -- the `mirror/<repo>/`
/// namespace IS the mapping): branches are `mirror/<repo>/<rest>` where
/// `<rest>` starts with neither `tags/` nor `pr/` (a PR head is not a
/// branch), tags are `mirror/<repo>/tags/<tag>`.
/// Branches sort default-branch-first then alphabetical; tags alphabetically.
/// A branch whose tip snapshot record is missing stays in the list with
/// `head_commit: null` (the row is real even when its target is dangling).
async fn repo_refs_list(state: &AppState, params: RepoRefsParams) -> Result<Value, JsonRpcError> {
    let entry = repo_entry(state, &params.repo).await?;
    let ref_store = state
        .ref_store()
        .map_err(|error| internal_error("repos.refs.list ref store", error))?;
    let snapshot_store = state
        .snapshot_store()
        .map_err(|error| internal_error("repos.refs.list snapshot store", error))?;
    let refs = ref_store
        .list()
        .await
        .map_err(|error| internal_error("repos.refs.list refs read", error))?;
    let prefix = format!("mirror/{}/", params.repo);
    let tags_prefix = format!("{prefix}tags/");
    let mut branches: Vec<RepoBranchView> = Vec::new();
    let mut tags: Vec<RepoTagView> = Vec::new();
    for (name, snapshot) in refs {
        if let Some(tag) = name.strip_prefix(&tags_prefix) {
            if !tag.is_empty() {
                tags.push(RepoTagView {
                    name: tag.to_string(),
                    snapshot: snapshot.0,
                });
            }
        } else if let Some(branch) = name.strip_prefix(&prefix) {
            // A branch exists even when its snapshot record does not: the
            // list keeps the row and reports the missing tip as null.
            // `mirror/<repo>/pr/<N>` is a mirrored pull-request head
            // snapshot, not a branch of the repository: a separate namespace
            // exactly like `tags/`.
            if branch.is_empty() || branch.starts_with("pr/") {
                continue;
            }
            let head_commit = match snapshot_store.get(&snapshot).await {
                Ok(record) => Some(CommitView::from_snapshot(&record)),
                Err(error) if is_snapshot_not_found(&error) => None,
                Err(error) => return Err(internal_error("repos.refs.list tip snapshot", error)),
            };
            branches.push(RepoBranchView {
                name: branch.to_string(),
                snapshot: snapshot.0,
                head_commit,
            });
        }
    }
    branches.sort_by(|a, b| {
        let a_default = a.name == entry.default_branch;
        let b_default = b.name == entry.default_branch;
        b_default.cmp(&a_default).then_with(|| a.name.cmp(&b.name))
    });
    tags.sort_by(|a, b| a.name.cmp(&b.name));
    wire_result(
        &RepoRefsResult {
            repo: params.repo,
            default_branch: entry.default_branch,
            branches,
            tags,
        },
        "repos.refs.list",
    )
}

/// Default page size of `repos.commits`.
pub const DEFAULT_REPO_COMMITS_LIMIT: usize = 30;

/// Ceiling of `repos.commits`'s `limit` (0 and anything above it are refused
/// as INVALID_PARAMS, never clamped).
pub const MAX_REPO_COMMITS_LIMIT: usize = 200;

/// Resolve `ref` (a branch name first, a tag name second) to its tip snapshot.
/// Returns `Ok(None)` when neither form exists.
async fn resolve_repo_ref(
    ref_store: &impl RefStore,
    repo: &str,
    name: &str,
) -> Result<Option<SnapshotId>, JsonRpcError> {
    let branch = format!("mirror/{repo}/{name}");
    match ref_store.get(&branch).await {
        Ok(Some(id)) => return Ok(Some(id)),
        Ok(None) => {}
        Err(error) => return Err(internal_error("repos.commits branch lookup", error)),
    }
    let tag = format!("mirror/{repo}/tags/{name}");
    match ref_store.get(&tag).await {
        Ok(id) => Ok(id),
        Err(error) => Err(internal_error("repos.commits tag lookup", error)),
    }
}

/// `repos.commits`: from the tip of `ref` (default: the repo entry's default
/// branch), walk the snapshot DAG through ALL `parents` -- breadth-first,
/// deduped by snapshot id -- then sort the reachable commits newest timestamp
/// first (snapshot id breaks ties) and page the first `limit`.
///
/// A missing tip snapshot is a typed 404 (except the empty-snapshot sentinel,
/// which is a real empty head and answers zero commits); a missing ancestor
/// ends that branch of the walk rather than failing the page.
async fn repo_commits(state: &AppState, params: RepoCommitsParams) -> Result<Value, JsonRpcError> {
    let limit = params.limit.unwrap_or(DEFAULT_REPO_COMMITS_LIMIT);
    if limit == 0 || limit > MAX_REPO_COMMITS_LIMIT {
        return Err(JsonRpcError::invalid_params(&format!(
            "limit must be between 1 and {MAX_REPO_COMMITS_LIMIT} commits (got {limit})"
        )));
    }
    let entry = repo_entry(state, &params.repo).await?;
    let requested = params
        .r#ref
        .clone()
        .unwrap_or_else(|| entry.default_branch.clone());
    let ref_store = state
        .ref_store()
        .map_err(|error| internal_error("repos.commits ref store", error))?;
    let snapshot_store = state
        .snapshot_store()
        .map_err(|error| internal_error("repos.commits snapshot store", error))?;
    let Some(tip) = resolve_repo_ref(&ref_store, &params.repo, &requested).await? else {
        return Err(not_found_error(format!(
            "ref '{requested}' not found in repo '{}'",
            params.repo
        )));
    };

    let mut commits: Vec<CommitView> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<SnapshotId> = VecDeque::new();
    // The empty-snapshot sentinel is a real head with no record: zero commits.
    if !tip.is_empty() {
        seen.insert(tip.0.clone());
        queue.push_back(tip.clone());
    }
    while let Some(id) = queue.pop_front() {
        let snapshot = match snapshot_store.get(&id).await {
            Ok(snapshot) => snapshot,
            Err(error) if is_snapshot_not_found(&error) => {
                if id == tip {
                    return Err(not_found_error(format!("snapshot '{id}' not found")));
                }
                // A missing ancestor ends this branch of the walk.
                continue;
            }
            Err(error) => return Err(internal_error("repos.commits snapshot read", error)),
        };
        for parent in &snapshot.parents {
            if !parent.is_empty() && seen.insert(parent.0.clone()) {
                queue.push_back(parent.clone());
            }
        }
        commits.push(CommitView::from_snapshot(&snapshot));
    }
    commits.sort_by(|a, b| {
        b.timestamp
            .cmp(&a.timestamp)
            .then_with(|| a.snapshot.cmp(&b.snapshot))
    });
    let truncated = commits.len() > limit;
    commits.truncate(limit);
    wire_result(
        &RepoCommitsResult {
            repo: params.repo,
            r#ref: requested,
            commits,
            truncated,
        },
        "repos.commits",
    )
}

// --- repository catalogue delete (slice 7f) --------------------------------
//
// `repos.delete` replays the guarded REST delete
// ([repo_registry::delete_repo_guarded]) so the guard chain and its messages
// stay ONE implementation. Admin, like the destructive REST route; the guard
// outcomes keep the REST status through [status_rpc_error]'s table (404 / 409
// -> INVALID_PARAMS carrying `data.http_status`), and a storage failure is
// logged and answered with the constant internal shape.

/// `repos.delete { name }`: delete one repository from the catalogue, after
/// the shared guard chain (ghost -> typed 404; live mirror job or open PRs ->
/// the REST route's 409 through [status_rpc_error]); answers
/// `{ deleted: true }` on the pass.
async fn repo_delete(state: &AppState, params: RepoNameParams) -> Result<Value, JsonRpcError> {
    match repo_registry::delete_repo_guarded(state, &params.name).await {
        Ok(()) => wire_result(&RepoDeleteResult { deleted: true }, "repos.delete"),
        Err(RepoDeleteError::Storage(error)) => Err(internal_error("repos.delete write", error)),
        Err(error) => Err(typed_error(error.status(), error.message(&params.name))),
    }
}

// --- review: comments and verdicts -----------------------------------------
//
// The nine review methods have no REST handler to replay (the REST lane
// meets the review model only as the merge gate inside `merge_pr`). They
// read and write the review store directly, under the conventions above:
// ONE named params object in, a [wire_result]-typed struct out, a typed 404
// for an unknown ticket, and the author taken from the connection.

/// The largest comment or thread-post body this lane stores (UTF-8 bytes,
/// after trimming), defined with the review model so comments and thread
/// posts share ONE cap.
pub use super::review_store::MAX_COMMENT_BYTES;

/// The identity name a write attributes its record to: the CONNECTION,
/// never a client-supplied one. The guard already refused an identity that
/// cannot write, so a missing identity here is an authentication fault.
fn connection_name(ctx: &RpcRequestCtx) -> Result<String, JsonRpcError> {
    ctx.auth::<NoaIdentity>()
        .map(|identity| identity.0.name.clone())
        .ok_or_else(|| JsonRpcError::new(error_codes::AUTH_ERROR, "authentication required"))
}

/// The PR record a review method names, or its typed 404.
async fn review_target(state: &AppState, number: u64) -> Result<PrRecord, JsonRpcError> {
    match state.pr_store.get(number).await {
        Ok(Some(record)) => Ok(record),
        Ok(None) => Err(not_found_error(format!("pull request #{number} not found"))),
        Err(error) => Err(internal_error("review record read", error)),
    }
}

/// The PR a WRITE names, which must still be open: a merged or closed
/// request is immutable history and collects no new verdicts, comments or
/// thread posts (its discussion stays readable). The refusal is a params error -- the
/// caller asked for a write the record's state does not admit.
async fn open_review_target(state: &AppState, number: u64) -> Result<PrRecord, JsonRpcError> {
    let record = review_target(state, number).await?;
    if record.state != "open" {
        return Err(JsonRpcError::invalid_params(&format!(
            "PR is not open (state: {})",
            record.state
        )));
    }
    Ok(record)
}

/// Map a review-store write failure: a `ReviewRefusal` is the caller's to
/// fix (INVALID_PARAMS carrying the store's own message); any other fault is
/// the constant internal error.
fn review_write_error(context: &str, error: anyhow::Error) -> JsonRpcError {
    match refusal_message(&error) {
        Some(message) => JsonRpcError::invalid_params(&message),
        None => internal_error(context, error),
    }
}

/// `prs.comments.list`: the comments of the PR, oldest first.
async fn comments_list(state: &AppState, params: PrNumberParams) -> Result<Value, JsonRpcError> {
    review_target(state, params.number).await?;
    let comments = state
        .review_store
        .list_comments(params.number)
        .await
        .map_err(|error| internal_error("prs.comments.list read", error))?;
    wire_result(&PrCommentsListResult { comments }, "prs.comments.list")
}

/// `prs.comments.create`: append a comment as the connection identity. The
/// body is trimmed, must be non-empty, and is refused over
/// [MAX_COMMENT_BYTES] -- a body that cannot be stored is an error, never a
/// silently truncated comment. The request must be open.
async fn comment_create(
    state: &AppState,
    params: PrCommentCreateParams,
    author: &str,
) -> Result<Value, JsonRpcError> {
    open_review_target(state, params.number).await?;
    let body = params.body.trim();
    if body.is_empty() {
        return Err(JsonRpcError::invalid_params(
            "comment body must not be empty",
        ));
    }
    if body.len() > MAX_COMMENT_BYTES {
        return Err(JsonRpcError::invalid_params(&format!(
            "comment body is {} bytes; at most {MAX_COMMENT_BYTES} are stored",
            body.len()
        )));
    }
    let comment = state
        .review_store
        .add_comment(
            params.number,
            author,
            body,
            jiff::Timestamp::now().as_microsecond(),
            Some(EventHook::new(EventKind::CommentCreated, author)),
        )
        .await
        .map_err(|error| internal_error("prs.comments.create write", error))?;
    wire_result(&comment, "prs.comments.create")
}

/// `prs.reviews.list`: the latest verdict of every reviewer.
async fn reviews_list(state: &AppState, params: PrNumberParams) -> Result<Value, JsonRpcError> {
    review_target(state, params.number).await?;
    let reviews = state
        .review_store
        .list_reviews(params.number)
        .await
        .map_err(|error| internal_error("prs.reviews.list read", error))?;
    wire_result(&PrReviewsListResult { reviews }, "prs.reviews.list")
}

/// `prs.review.submit`: record the verdict of the connection identity,
/// replacing their previous one (latest wins). The request must be open: a
/// verdict on a merged or closed one would rewrite history's tally.
async fn review_submit(
    state: &AppState,
    params: PrReviewSubmitParams,
    author: &str,
) -> Result<Value, JsonRpcError> {
    let record = open_review_target(state, params.number).await?;
    // The verdict is stamped with the CURRENT head tree hash: an approval
    // only counts while the merge is about that same head, and a change
    // request keeps its veto across heads until re-reviewed.
    let head = head_tree_hash(state, &record).await?;
    let review = state
        .review_store
        .set_review(
            params.number,
            author,
            params.verdict,
            &head,
            jiff::Timestamp::now().as_microsecond(),
            Some(EventHook::new(EventKind::ReviewSubmitted, author)),
        )
        .await
        .map_err(|error| internal_error("prs.review.submit write", error))?;
    wire_result(&review, "prs.review.submit")
}

/// `prs.review.summary`: the review gate as the console shows it -- the
/// counts (the creator excluded), the requirement the BASE policy carries
/// read the same way the merge gate reads it, the head the counts are
/// against (verdicts for older heads are `stale`, not counted), and the
/// reasons a merge is blocked. An unreadable base policy is a CLOSED gate
/// with a `null` requirement, never "no gate": the merge answers 422 on the
/// same policy.
async fn review_summary_rpc(
    state: &AppState,
    params: PrNumberParams,
) -> Result<Value, JsonRpcError> {
    let record = review_target(state, params.number).await?;
    // The same head the gate will recompute at merge time: one read, one
    // number -- the console cannot be more generous than the merge.
    let head = head_tree_hash(state, &record).await?;
    let reviews = state
        .review_store
        .list_reviews(params.number)
        .await
        .map_err(|error| internal_error("prs.review.summary read", error))?;
    let (required, gate) = match merge_rules(state, &record).await? {
        PolicyRead::Parsed(policy) => {
            let required = policy
                .merge
                .as_ref()
                .map_or(0, |rules| rules.required_approvals);
            (
                Some(required),
                ReviewGate::evaluate(
                    &reviews,
                    record.gate_author(),
                    &head,
                    required,
                    record.created_by.is_some(),
                ),
            )
        }
        PolicyRead::Malformed(message) => (
            None,
            ReviewGate::unreadable(
                tally(&reviews, record.gate_author(), &head),
                format!(
                    "{unreadable}, fix it on the base branch",
                    unreadable = unreadable_reason(&message)
                ),
            ),
        ),
    };
    wire_result(
        &ReviewSummary {
            approvals: gate.counts.approvals,
            changes_requested: gate.counts.changes_requested,
            stale: gate.counts.stale,
            required,
            can_merge: gate.can_merge(),
            blocking: gate.blocking,
        },
        "prs.review.summary",
    )
}

/// `prs.threads.list`: one page of the PR's threads, ordered by id, plus the
/// current head tree hash of the diff pair and the cursor the next page
/// starts at. `limit` defaults to [DEFAULT_THREADS_LIMIT] and must be
/// 1..=[MAX_THREADS_LIMIT] (0 or above it is INVALID_PARAMS naming the
/// range, the `activity.events` rule); `after` is a thread id opening the
/// page on the first id past it. Both the Discussion and the Changes tab
/// poll this list, so the answer is bounded twice over: the page holds at
/// most `limit` threads and each is a [PrThreadSummary] -- its posts cut to
/// the newest [review_store::THREAD_RECENT_POSTS] -- and the store reads at
/// most `limit + 1` rows for it, never the whole PR. Works for closed and
/// merged PRs like `prs.comments.list`; the client derives `outdated` by
/// comparing a thread's `anchor.head_tree` with the returned `head_tree`.
async fn threads_list(
    state: &AppState,
    params: PrThreadsListParams,
) -> Result<Value, JsonRpcError> {
    let limit = params.limit.unwrap_or(DEFAULT_THREADS_LIMIT);
    if limit == 0 || limit > MAX_THREADS_LIMIT {
        return Err(JsonRpcError::invalid_params(&format!(
            "limit must be 1..={MAX_THREADS_LIMIT}"
        )));
    }
    let record = review_target(state, params.number).await?;
    let head_tree = pr_diff_head_tree(state, &record).await?;
    let (threads, next) = state
        .review_store
        .list_threads_page(params.number, params.after, limit)
        .await
        .map_err(|error| internal_error("prs.threads.list read", error))?;
    wire_result(
        &PrThreadsListResult {
            head_tree,
            threads: threads.iter().map(PrThreadSummary::from).collect(),
            next,
        },
        "prs.threads.list",
    )
}

/// `prs.threads.get`: ONE thread of the PR with every post it holds -- the
/// whole row the list windows to its newest posts. Works for closed and
/// merged PRs like the list; an unknown thread id is the typed 404 the
/// reply / resolve methods answer (nothing to read, nothing written).
async fn thread_get(state: &AppState, params: PrThreadGetParams) -> Result<Value, JsonRpcError> {
    review_target(state, params.number).await?;
    let thread = state
        .review_store
        .get_thread(params.number, params.thread)
        .await
        .map_err(|error| internal_error("prs.threads.get read", error))?;
    let Some(thread) = thread else {
        return Err(not_found_error(format!(
            "thread #{} of pull request #{} not found",
            params.thread, params.number
        )));
    };
    wire_result(&thread, "prs.threads.get")
}

/// Line `n` (1-based) of a blob's bytes, cut the way the diff lane cuts
/// them: a line ends at `\r\n`, at a lone `\r`, or at `\n` (the rule
/// `similar`'s `tokenize_lines` applies, so the number the gutter shows is
/// the line read here); a final terminator closes the last line rather
/// than opening an empty one after it, and an empty blob has no line. The
/// terminator is dropped. `None` past the last line, or when THAT line is
/// not valid UTF-8; UTF-8 is judged per line, so an invalid line hides
/// itself and not its neighbours.
fn blob_line(bytes: &[u8], line: u32) -> Option<&str> {
    let index = usize::try_from(line).ok()?.checked_sub(1)?;
    if bytes.is_empty() {
        return None;
    }
    let mut remaining = index;
    let mut start = 0;
    let mut position = 0;
    while position < bytes.len() {
        // The terminator at `position`, and its width: `\r\n` is ONE
        // terminator, so its `\n` is never scanned again as a line end.
        let (width, terminated) = match bytes[position] {
            b'\r' if bytes.get(position + 1) == Some(&b'\n') => (2, true),
            b'\r' | b'\n' => (1, true),
            _ => (1, false),
        };
        if terminated {
            if remaining == 0 {
                return std::str::from_utf8(&bytes[start..position])
                    .ok()
                    .map(line_text);
            }
            remaining -= 1;
            start = position + width;
        }
        position += width;
    }
    // The text after the last terminator (none, when the blob ends with one).
    if remaining == 0 && start < bytes.len() {
        return std::str::from_utf8(&bytes[start..]).ok().map(line_text);
    }
    None
}

/// The text a new thread anchor's line holds, read from the anchor's OWN
/// side of the pair `diff.pr` answers: `new_line` names line `n` of the HEAD
/// side's blob at `path`; without one, `old_line` names line `n` of the BASE
/// side's blob (the line a deletion had). Lines are 1-based and cut the way
/// the diff lane cuts them (`\r\n`, a lone `\r` or `\n` ends a line; see
/// [blob_line]); the text is then trimmed, and capped by the store's one rule
/// when the anchor is written. Empty,
/// never an error, when the side is absent, oversize or a gitlink, when the
/// line is not valid UTF-8, or when `n` is past the last line: a line that
/// cannot be read still anchors a thread (the anchor is its path and lines;
/// the text is display-only). Reads AT MOST one blob.
async fn anchor_line_text(
    state: &AppState,
    diff: &PrDiff,
    path: &str,
    old_line: Option<u32>,
    new_line: Option<u32>,
) -> String {
    // The head line when the anchor names one, else the base line; an
    // anchor with neither stores no text (the store refuses it anyway).
    let Some((id, label, line)) = new_line
        .map(|line| (&diff.head, "head snapshot", line))
        .or_else(|| old_line.map(|line| (&diff.base, "base snapshot", line)))
    else {
        return String::new();
    };
    let (snapshot_store, object_store) = match (state.snapshot_store(), state.object_store()) {
        (Ok(snapshot_store), Ok(object_store)) => (snapshot_store, object_store),
        _ => return String::new(),
    };
    let Ok(SideBlob::Loaded(bytes)) =
        side_blob(&snapshot_store, &object_store, id, label, path).await
    else {
        return String::new();
    };
    // Trimmed here (the line as a reader would quote it); the byte cap is
    // the store's, applied once when the anchor is written.
    blob_line(&bytes, line).map_or_else(String::new, |line| line.trim().to_string())
}

/// `prs.threads.create`: open a thread as the connection identity. The
/// request must be open. Without an anchor the thread is PR-level; with one,
/// a head that is the empty-snapshot sentinel is refused outright (an anchor
/// minted on the empty tree would never read as outdated), its `head_tree`
/// must equal the PR's current head tree (a stale view is
/// refused with INVALID_PARAMS and nothing is written) and its `path` must be
/// one of the diff pair's changed paths. The store checks the anchor's line
/// invariant, the post body rule and the caps. The anchor's `line_text` is
/// never taken from the request: the server DERIVES it from the anchor's own
/// side of the pair ([anchor_line_text]), the store trims and caps it, and a
/// line that cannot be read stores empty -- never a refusal. The stored
/// anchor carries the validated `head_tree`; `thread.created` rides the same
/// write transaction as the thread row.
async fn thread_create(
    state: &AppState,
    params: PrThreadCreateParams,
    author: &str,
) -> Result<Value, JsonRpcError> {
    let record = open_review_target(state, params.number).await?;
    let anchor = match params.anchor {
        Some(input) => {
            let diff = pr_diff(state, &record).await?;
            // A sentinel head ("" -- the head workspace has no snapshots yet)
            // cannot anchor a thread: an empty head_tree is the stored
            // "legacy / unknown" spelling, and an anchor minted with it would
            // never read as outdated. Refuse before the equality check.
            if diff.head_tree.is_empty() {
                return Err(JsonRpcError::invalid_params(
                    "head has no snapshot yet: a thread cannot be anchored to it",
                ));
            }
            if input.head_tree != diff.head_tree {
                return Err(JsonRpcError::invalid_params(
                    "head has moved: the anchor's head_tree is not the current head tree; reload",
                ));
            }
            let path = input.path.trim();
            if !diff.files.iter().any(|file| file.path == path) {
                return Err(JsonRpcError::invalid_params(&format!(
                    "path '{}' is not one of this pull request's changed paths",
                    echo_path(path)
                )));
            }
            // Derived from the pair, never trusted from the wire: an older
            // client's own `line_text` is ignored.
            let line_text =
                anchor_line_text(state, &diff, path, input.old_line, input.new_line).await;
            Some(ThreadAnchor {
                path: input.path,
                old_line: input.old_line,
                new_line: input.new_line,
                head_tree: diff.head_tree,
                line_text,
            })
        }
        None => None,
    };
    let now = jiff::Timestamp::now().as_microsecond();
    let thread = state
        .review_store
        .create_thread(
            params.number,
            author,
            anchor,
            &params.body,
            now,
            Some(EventHook::new(EventKind::ThreadCreated, author)),
        )
        .await
        .map_err(|error| review_write_error("prs.threads.create write", error))?;
    wire_result(&thread, "prs.threads.create")
}

/// `prs.threads.reply`: append a post to a thread as the connection
/// identity. The request must be open; an unknown thread id is the typed 404
/// (nothing written). A reply on an outdated or resolved thread is allowed
/// and never auto-unresolves it; the body follows the comment rule and a
/// reply past `MAX_THREAD_POSTS` is refused. `thread.replied`
/// rides the same write transaction as the thread row.
async fn thread_reply(
    state: &AppState,
    params: PrThreadReplyParams,
    author: &str,
) -> Result<Value, JsonRpcError> {
    open_review_target(state, params.number).await?;
    let now = jiff::Timestamp::now().as_microsecond();
    let updated = state
        .review_store
        .reply(
            params.number,
            params.thread,
            author,
            &params.body,
            now,
            Some(EventHook::new(EventKind::ThreadReplied, author)),
        )
        .await
        .map_err(|error| review_write_error("prs.threads.reply write", error))?;
    let Some(thread) = updated else {
        return Err(not_found_error(format!(
            "thread #{} of pull request #{} not found",
            params.thread, params.number
        )));
    };
    wire_result(&thread, "prs.threads.reply")
}

/// `prs.threads.resolve`: resolve or unresolve a thread as the connection
/// identity (any write-capable identity). The request must be open; an
/// unknown thread id is the typed 404. Resolving records the connection
/// identity as `resolved_by` and the time; `resolved: false` clears both.
/// The call is idempotent: a thread already in the requested state keeps its
/// stored resolver and time, and a no-op appends no event. `thread.resolved`
/// (or `thread.reopened` for `resolved: false`) rides the same write
/// transaction as the changed thread row -- the audit feed must say what
/// happened, not its opposite.
async fn thread_resolve(
    state: &AppState,
    params: PrThreadResolveParams,
    author: &str,
) -> Result<Value, JsonRpcError> {
    open_review_target(state, params.number).await?;
    let now = jiff::Timestamp::now().as_microsecond();
    let updated = state
        .review_store
        .resolve_thread(
            params.number,
            params.thread,
            params.resolved,
            author,
            now,
            Some(EventHook::new(
                if params.resolved {
                    EventKind::ThreadResolved
                } else {
                    EventKind::ThreadReopened
                },
                author,
            )),
        )
        .await
        .map_err(|error| review_write_error("prs.threads.resolve write", error))?;
    let Some(thread) = updated else {
        return Err(not_found_error(format!(
            "thread #{} of pull request #{} not found",
            params.thread, params.number
        )));
    };
    wire_result(&thread, "prs.threads.resolve")
}

/// `prs.mergeStatus`: the merge gate previewed -- the SAME evaluation
/// `prs.merge` enforces, with every applicable check reported instead of a
/// refusal status. An unknown PR is the typed 404; a gate refusal is a
/// successful result with `mergeable: false` and the failed checks (a
/// malformed base policy, a conflict or a missing workspace is a check, not
/// an error); only an unexpected store fault is an RPC error.
async fn merge_status_rpc(state: &AppState, params: PrNumberParams) -> Result<Value, JsonRpcError> {
    let record = review_target(state, params.number).await?;
    let status = match pr_handlers::evaluate_merge(state, &record).await {
        Ok(evaluation) => merge_status_result(evaluation.report),
        Err(error) => match error.into_report() {
            Ok(report) => merge_status_result(report),
            Err(error) => return Err(internal_error("prs.mergeStatus evaluate", error)),
        },
    };
    wire_result(&status, "prs.mergeStatus")
}

/// Project a merge report onto the wire result: `mergeable` is every check
/// ok, and the conflicts / blocking arrays ride beside the check lines.
fn merge_status_result(report: pr_handlers::MergeReport) -> MergeStatusResult {
    let mergeable = report.checks.iter().all(|check| check.ok);
    MergeStatusResult {
        mergeable,
        checks: report.checks,
        conflicts: report.conflicts,
        blocking: report.blocking,
    }
}

/// The head workspace tip's tree hash -- the identity a verdict is stamped
/// with and the one the merge gate counts against. A missing head
/// workspace or snapshot is the typed 404 the merge path answers, never a
/// default that would make every verdict stale.
async fn head_tree_hash(state: &AppState, record: &PrRecord) -> Result<String, JsonRpcError> {
    let workspaces = state
        .workspace_manager()
        .map_err(|error| internal_error("prs.review head workspace store", error))?;
    let head = match workspaces.get(&record.head).await {
        Ok(Some(workspace)) => workspace,
        Ok(None) => {
            return Err(not_found_error(format!(
                "head workspace '{}' of pull request #{} not found",
                record.head, record.number
            )))
        }
        Err(error) => return Err(internal_error("prs.review head workspace read", error)),
    };
    let snapshots = state
        .snapshot_store()
        .map_err(|error| internal_error("prs.review head snapshot store", error))?;
    match snapshots.get(&head.head).await {
        Ok(snapshot) => Ok(snapshot.tree_hash),
        Err(error) if is_snapshot_not_found(&error) => Err(not_found_error(format!(
            "head snapshot '{}' of pull request #{} not found",
            head.head, record.number
        ))),
        Err(error) => Err(internal_error("prs.review head snapshot read", error)),
    }
}

/// The merge rules a PR carries, read from the tree of its BASE workspace
/// head exactly the way the merge gate reads them
/// (`pr_handlers::load_base_policy`), so the number the console states is
/// the number the gate enforces. A missing base workspace or snapshot is
/// the typed 404 the merge path answers.
async fn merge_rules(state: &AppState, record: &PrRecord) -> Result<PolicyRead, JsonRpcError> {
    let workspaces = state
        .workspace_manager()
        .map_err(|error| internal_error("prs.review.summary workspace store", error))?;
    let base = match workspaces.get(&record.base).await {
        Ok(Some(workspace)) => workspace,
        Ok(None) => {
            return Err(not_found_error(format!(
                "base workspace '{}' of pull request #{} not found",
                record.base, record.number
            )))
        }
        Err(error) => {
            return Err(internal_error(
                "prs.review.summary base workspace read",
                error,
            ))
        }
    };
    let (_, policy) = pr_handlers::load_base_policy(state, &base.head)
        .await
        .map_err(|error| {
            if is_snapshot_not_found(&error) {
                not_found_error(format!(
                    "base snapshot '{}' of pull request #{} not found",
                    base.head, record.number
                ))
            } else {
                internal_error("prs.review.summary policy read", error)
            }
        })?;
    Ok(policy)
}

// --- labels: the catalog and the request's attachments ---------------------
//
// Like the review group, these have no REST handler to replay: they read and
// write the label store directly under the same conventions (ONE named params
// object in, a [wire_result]-typed struct out, a typed 404 for an unknown
// ticket). A refusal the store states itself (a duplicate name, a bad name or
// colour, an unknown label in a set) is INVALID_PARAMS carrying the store's
// own message; a storage fault stays the constant internal error.

/// The most pull-request numbers one `prs.labels.bulk` call accepts: a merge
/// request list page asks for one page of rows, so the ceiling is generous
/// for the console and bounds the store reads one call can trigger.
pub const MAX_BULK_LABEL_PRS: usize = 200;

/// Map a label-store failure: a stated refusal is the caller's INVALID_PARAMS
/// with the store's message; anything else is the server's internal error.
fn label_store_error(context: &str, error: anyhow::Error) -> JsonRpcError {
    match label_store::refusal_message(&error) {
        Some(message) => JsonRpcError::invalid_params(&message),
        None => internal_error(context, error),
    }
}

/// `labels.list`: the whole catalog, sorted by name.
async fn labels_list(state: &AppState) -> Result<Value, JsonRpcError> {
    let labels = state
        .label_store
        .list()
        .await
        .map_err(|error| internal_error("labels.list read", error))?;
    wire_result(&LabelsListResult { labels }, "labels.list")
}

/// `labels.create`: add one catalog label; a bad name or colour, or a
/// duplicate name (case-insensitive), is INVALID_PARAMS carrying the store's
/// message and writes nothing. The `label.created` event rides the create's
/// transaction, attributed to the connection identity.
async fn label_create(
    state: &AppState,
    params: LabelCreateParams,
    actor: &str,
) -> Result<Value, JsonRpcError> {
    let label = state
        .label_store
        .create(
            &params.name,
            &params.color,
            params.description.as_deref(),
            Some(EventHook::new(EventKind::LabelCreated, actor)),
        )
        .await
        .map_err(|error| label_store_error("labels.create write", error))?;
    wire_result(&label, "labels.create")
}

/// `labels.delete`: delete one catalog label and cascade every attachment in
/// the same write transaction; an unknown name is the typed 404. The
/// `label.deleted` event rides that transaction.
async fn label_delete(
    state: &AppState,
    params: LabelDeleteParams,
    actor: &str,
) -> Result<Value, JsonRpcError> {
    let deleted = state
        .label_store
        .delete(
            &params.name,
            Some(EventHook::new(EventKind::LabelDeleted, actor)),
        )
        .await
        .map_err(|error| internal_error("labels.delete write", error))?;
    if !deleted {
        // Bound the echo: a request may carry a very long name.
        return Err(not_found_error(format!(
            "label '{}' not found",
            params.name.chars().take(64).collect::<String>()
        )));
    }
    wire_result(&LabelDeleteResult { deleted }, "labels.delete")
}

/// `prs.labels.list`: the labels attached to one request, sorted by name; an
/// unknown request is the typed 404.
async fn pr_labels_list(state: &AppState, params: PrNumberParams) -> Result<Value, JsonRpcError> {
    review_target(state, params.number).await?;
    let labels = state
        .label_store
        .labels_of(params.number)
        .await
        .map_err(|error| internal_error("prs.labels.list read", error))?;
    wire_result(&LabelsListResult { labels }, "prs.labels.list")
}

/// `prs.labels.bulk`: the labels of many requests in one read, for the
/// merge-request list. Duplicate numbers are collapsed; more than
/// [MAX_BULK_LABEL_PRS] input numbers is INVALID_PARAMS stating the cap; a
/// number with no stored request is SKIPPED (a list page may name a row that
/// vanished), and every remaining request answers one entry with its labels
/// (empty for a request that carries none), entries sorted by number.
async fn pr_labels_bulk(
    state: &AppState,
    params: PrLabelsBulkParams,
) -> Result<Value, JsonRpcError> {
    if params.numbers.len() > MAX_BULK_LABEL_PRS {
        return Err(JsonRpcError::invalid_params(&format!(
            "at most {MAX_BULK_LABEL_PRS} pull request numbers are allowed"
        )));
    }
    let mut numbers = params.numbers;
    numbers.sort_unstable();
    numbers.dedup();
    let mut entries: Vec<PrLabelEntry> = Vec::with_capacity(numbers.len());
    for number in numbers {
        match state.pr_store.get(number).await {
            Ok(Some(_)) => {}
            Ok(None) => continue,
            Err(error) => return Err(internal_error("prs.labels.bulk read", error)),
        }
        let labels = state
            .label_store
            .labels_of(number)
            .await
            .map_err(|error| internal_error("prs.labels.bulk read", error))?;
        entries.push(PrLabelEntry { number, labels });
    }
    wire_result(&PrLabelsBulkResult { entries }, "prs.labels.bulk")
}

/// `prs.labels.set`: replace the request's WHOLE label set in one write
/// transaction. An unknown request is the typed 404; an unknown label name is
/// INVALID_PARAMS naming it, and the existing set stands untouched.
async fn pr_labels_set(state: &AppState, params: PrLabelsSetParams) -> Result<Value, JsonRpcError> {
    review_target(state, params.number).await?;
    let labels = state
        .label_store
        .set_labels(params.number, &params.labels)
        .await
        .map_err(|error| label_store_error("prs.labels.set write", error))?;
    wire_result(&PrLabelsSetResult { labels }, "prs.labels.set")
}

// --- milestones: the catalog and the request's one milestone ------------
//
// The same conventions as the label group: ONE named params object in, a
// [wire_result]-typed struct out, a typed 404 for an unknown request or
// catalog row, and a refusal the store states itself (a bad name or title,
// a duplicate, an unknown milestone) as INVALID_PARAMS carrying the store's
// message. The one milestone a request points at is a field of its own
// record, so `prs.milestone.set` answers that record and `prs.get` /
// `prs.list` carry the field with no extra read.

/// The most pull-request numbers one `prs.milestone.bulk` call accepts: the
/// same ceiling as the label bulk read, for the same reason (one list page).
pub const MAX_BULK_MILESTONE_PRS: usize = MAX_BULK_LABEL_PRS;

/// Map a milestone-store failure: a stated refusal is the caller's
/// INVALID_PARAMS with the store's message; anything else is the server's
/// internal error.
fn milestone_store_error(context: &str, error: anyhow::Error) -> JsonRpcError {
    match milestone_store::refusal_message(&error) {
        Some(message) => JsonRpcError::invalid_params(&message),
        None => internal_error(context, error),
    }
}

/// Bound the echo of a name in a 404: a request may carry a very long one.
fn bounded(raw: &str) -> String {
    raw.chars().take(64).collect()
}

/// `milestones.list`: the whole catalog, sorted by name.
async fn milestones_list(state: &AppState) -> Result<Value, JsonRpcError> {
    let milestones = state
        .milestone_store
        .list()
        .await
        .map_err(|error| internal_error("milestones.list read", error))?;
    wire_result(&MilestonesListResult { milestones }, "milestones.list")
}

/// `milestones.create`: add one catalog milestone; a bad name or title, a
/// duplicate name (case-insensitive) or an over-long description is
/// INVALID_PARAMS carrying the store's message and writes nothing. The
/// `milestone.created` event rides the create's transaction.
async fn milestone_create(
    state: &AppState,
    params: MilestoneCreateParams,
    actor: &str,
) -> Result<Value, JsonRpcError> {
    let milestone = state
        .milestone_store
        .create(
            &params.name,
            &params.title,
            params.description.as_deref(),
            params.due_us,
            Some(EventHook::new(EventKind::MilestoneCreated, actor)),
        )
        .await
        .map_err(|error| milestone_store_error("milestones.create write", error))?;
    wire_result(&milestone, "milestones.create")
}

/// `milestones.update`: change ONLY the fields the params carry; an
/// explicit `null` on `description` / `due_us` clears it. An unknown
/// milestone is the typed 404; a refused field (a blank title) is
/// INVALID_PARAMS and changes nothing. A real change appends
/// `milestone.updated` in the same transaction.
async fn milestone_update(
    state: &AppState,
    params: MilestoneUpdateParams,
    actor: &str,
) -> Result<Value, JsonRpcError> {
    let updated = state
        .milestone_store
        .update(
            &params.name,
            MilestonePatch {
                title: params.title,
                description: params.description,
                due_us: params.due_us,
                state: params.state,
            },
            Some(EventHook::new(EventKind::MilestoneUpdated, actor)),
        )
        .await
        .map_err(|error| milestone_store_error("milestones.update write", error))?;
    match updated {
        Some(milestone) => wire_result(&milestone, "milestones.update"),
        None => Err(not_found_error(format!(
            "milestone '{}' not found",
            bounded(&params.name)
        ))),
    }
}

/// `milestones.delete`: delete one catalog milestone and CLEAR the field on
/// every request naming it in the same write transaction; the answer says
/// how many. An unknown name is the typed 404. The `milestone.deleted`
/// event rides that transaction.
async fn milestone_delete(
    state: &AppState,
    params: MilestoneDeleteParams,
    actor: &str,
) -> Result<Value, JsonRpcError> {
    let cleared = state
        .milestone_store
        .delete(
            &params.name,
            Some(EventHook::new(EventKind::MilestoneDeleted, actor)),
        )
        .await
        .map_err(|error| internal_error("milestones.delete write", error))?;
    let Some(cleared_requests) = cleared else {
        return Err(not_found_error(format!(
            "milestone '{}' not found",
            bounded(&params.name)
        )));
    };
    wire_result(
        &MilestoneDeleteResult {
            deleted: true,
            cleared_requests,
        },
        "milestones.delete",
    )
}

/// `prs.milestone.set`: point one request at a milestone, or clear it, in
/// one write transaction that also checks the catalog. An unknown request is
/// the typed 404; an unknown milestone is INVALID_PARAMS naming it and the
/// record stands untouched. The answer is the stored `PrRecord`.
async fn pr_milestone_set(
    state: &AppState,
    params: PrMilestoneSetParams,
) -> Result<Value, JsonRpcError> {
    let updated = state
        .milestone_store
        .set_on_pr(params.number, params.milestone.as_deref())
        .await
        .map_err(|error| milestone_store_error("prs.milestone.set write", error))?;
    match updated {
        Some(record) => wire_result(&record, "prs.milestone.set"),
        None => Err(not_found_error(format!(
            "pull request #{} not found",
            params.number
        ))),
    }
}

/// `prs.milestone.bulk`: the milestone of many requests in one read, for
/// the merge-request list, under exactly the labels.bulk rules -- the cap
/// counts the RAW input before any dedupe, duplicate numbers collapse, a
/// number with no stored request is SKIPPED rather than failing the batch,
/// and the entries come back sorted by number (`milestone: null` for a
/// request with none).
async fn pr_milestone_bulk(
    state: &AppState,
    params: PrMilestoneBulkParams,
) -> Result<Value, JsonRpcError> {
    if params.numbers.len() > MAX_BULK_MILESTONE_PRS {
        return Err(JsonRpcError::invalid_params(&format!(
            "at most {MAX_BULK_MILESTONE_PRS} pull request numbers are allowed"
        )));
    }
    let entries = state
        .pr_store
        .milestones_of(&params.numbers)
        .await
        .map_err(|error| internal_error("prs.milestone.bulk read", error))?;
    let entries = entries
        .into_iter()
        .map(|(number, milestone)| PrMilestoneEntry { number, milestone })
        .collect();
    wire_result(&PrMilestoneBulkResult { entries }, "prs.milestone.bulk")
}

// --- people: the request's assignee and reviewers --------------------------
//
// The record's `assignee` and `reviewers` are fields of its own (like the
// milestone), and every name in them is an identity the USER REGISTRY
// knows. The helpers in `pr_people` check the registry and rewrite the
// record in ONE write transaction, so this lane maps: a stated refusal (an
// unknown user, the author as a reviewer, too many reviewers) to
// INVALID_PARAMS carrying the module's message, `None` to the typed 404,
// and anything else to the constant internal error.

/// The most pull-request numbers one `prs.assignee.bulk` /
/// `prs.reviewers.bulk` call accepts: the same ceiling as the other bulk
/// reads, for the same reason (one list page).
pub const MAX_BULK_PEOPLE_PRS: usize = MAX_BULK_LABEL_PRS;

/// Map a people-store failure: a stated refusal is the caller's
/// INVALID_PARAMS with the module's message; anything else is the server's
/// internal error.
fn people_store_error(context: &str, error: anyhow::Error) -> JsonRpcError {
    match pr_people::refusal_message(&error) {
        Some(message) => JsonRpcError::invalid_params(&message),
        None => internal_error(context, error),
    }
}

/// `prs.assignee.set`: assign one request to an identity, or unassign it,
/// in one write transaction that also checks the user registry. An unknown
/// request is the typed 404; an unknown user is INVALID_PARAMS naming them
/// and the record stands untouched. The answer is the stored `PrRecord`. A
/// changed assignee appends `assignee.set` in the same transaction.
async fn pr_assignee_set(
    state: &AppState,
    params: PrAssigneeSetParams,
    actor: &str,
) -> Result<Value, JsonRpcError> {
    let updated = pr_people::set_assignee(
        state,
        params.number,
        params.assignee.as_deref(),
        Some(EventHook::new(EventKind::AssigneeSet, actor)),
    )
    .await
    .map_err(|error| people_store_error("prs.assignee.set write", error))?;
    match updated {
        Some(record) => wire_result(&record, "prs.assignee.set"),
        None => Err(not_found_error(format!(
            "pull request #{} not found",
            params.number
        ))),
    }
}

/// `prs.reviewers.set`: replace the request's WHOLE reviewer list in one
/// write transaction that also checks the user registry. An unknown
/// request is the typed 404; an unknown user, the request's own author,
/// or more than [MAX_REVIEWERS] raw entries is INVALID_PARAMS naming the
/// reason and the stored list stands untouched. The answer is the stored
/// `PrRecord` (the list distinct and sorted). A changed list appends
/// `reviewers.set` in the same transaction.
async fn pr_reviewers_set(
    state: &AppState,
    params: PrReviewersSetParams,
    actor: &str,
) -> Result<Value, JsonRpcError> {
    if params.reviewers.len() > MAX_REVIEWERS {
        return Err(JsonRpcError::invalid_params(&format!(
            "a pull request takes at most {MAX_REVIEWERS} reviewers; {} were given",
            params.reviewers.len()
        )));
    }
    let updated = pr_people::set_reviewers(
        state,
        params.number,
        &params.reviewers,
        Some(EventHook::new(EventKind::ReviewersSet, actor)),
    )
    .await
    .map_err(|error| people_store_error("prs.reviewers.set write", error))?;
    match updated {
        Some(record) => wire_result(&record, "prs.reviewers.set"),
        None => Err(not_found_error(format!(
            "pull request #{} not found",
            params.number
        ))),
    }
}

/// The shared body of the two people bulk reads: the cap counts the RAW
/// input before any dedupe (the labels.bulk / milestone.bulk rule); the
/// store then answers one entry per STORED request named, sorted by number
/// (unknown numbers skipped, duplicates collapsed by the store).
fn check_people_bulk(params: &PrPeopleBulkParams, method: &str) -> Result<(), JsonRpcError> {
    if params.numbers.len() > MAX_BULK_PEOPLE_PRS {
        return Err(JsonRpcError::invalid_params(&format!(
            "at most {MAX_BULK_PEOPLE_PRS} pull request numbers are allowed ({method})"
        )));
    }
    Ok(())
}

/// `prs.assignee.bulk`: the assignee of many requests in one read, for the
/// merge-request list, under exactly the milestone.bulk rules -- `null` for
/// an unassigned request.
async fn pr_assignee_bulk(
    state: &AppState,
    params: PrPeopleBulkParams,
) -> Result<Value, JsonRpcError> {
    check_people_bulk(&params, "prs.assignee.bulk")?;
    let entries = state
        .pr_store
        .assignees_of(&params.numbers)
        .await
        .map_err(|error| internal_error("prs.assignee.bulk read", error))?;
    let entries = entries
        .into_iter()
        .map(|(number, assignee)| PrAssigneeEntry { number, assignee })
        .collect();
    wire_result(&PrAssigneeBulkResult { entries }, "prs.assignee.bulk")
}

/// `prs.reviewers.bulk`: the reviewers of many requests in one read, for the
/// merge-request list, under exactly the milestone.bulk rules -- the stored
/// list verbatim (empty for a request with none).
async fn pr_reviewers_bulk(
    state: &AppState,
    params: PrPeopleBulkParams,
) -> Result<Value, JsonRpcError> {
    check_people_bulk(&params, "prs.reviewers.bulk")?;
    let entries = state
        .pr_store
        .reviewers_of(&params.numbers)
        .await
        .map_err(|error| internal_error("prs.reviewers.bulk read", error))?;
    let entries = entries
        .into_iter()
        .map(|(number, reviewers)| PrReviewersEntry { number, reviewers })
        .collect();
    wire_result(&PrReviewersBulkResult { entries }, "prs.reviewers.bulk")
}

// --- the request's own title and description (slice 7d) --------------------
//
// `prs.update` is `issues.update` on the request side: ONE named params
// object in, the stored `PrRecord` out, the typed 404 for an unknown request,
// and a refusal the store states itself (a blank or over-long title, an
// over-long body, a MERGED request) as INVALID_PARAMS carrying the store's
// message, never to an opaque 500.

/// Map a pr-store failure: a stated refusal is the caller's INVALID_PARAMS
/// with the store's message; anything else is the server's internal error.
fn pr_store_error(context: &str, error: anyhow::Error) -> JsonRpcError {
    match pr_store::refusal_message(&error) {
        Some(message) => JsonRpcError::invalid_params(&message),
        None => internal_error(context, error),
    }
}

/// `prs.update`: change ONLY the title and description the params carry
/// (absent / null = keep); a field equal to the stored value and a no-field
/// call are no-ops that write nothing. An unknown request is the typed 404
/// (checked first); a MERGED request is immutable history and refused with
/// INVALID_PARAMS naming it, while an open or closed one is editable; a
/// refused field is INVALID_PARAMS and changes nothing. A real change
/// appends `merge_request.updated` in the same transaction, attributed to the
/// connection identity; a no-op appends nothing.
async fn pr_update(
    state: &AppState,
    params: PrUpdateParams,
    actor: &str,
) -> Result<Value, JsonRpcError> {
    // The typed 404 wins over a refusal: an unknown request names itself
    // first, exactly like `issues.update` (a caller looking at #999 hears
    // "not found", not "title is blank", whichever way it is wrong).
    if state
        .pr_store
        .get(params.number)
        .await
        .map_err(|error| internal_error("prs.update read", error))?
        .is_none()
    {
        return Err(not_found_error(format!(
            "pull request #{} not found",
            params.number
        )));
    }
    let updated = state
        .pr_store
        .update_fields(
            params.number,
            params.title.as_deref(),
            params.body.as_deref(),
            Some(EventHook::new(EventKind::MergeRequestUpdated, actor)),
        )
        .await
        .map_err(|error| pr_store_error("prs.update write", error))?;
    match updated {
        Some(record) => wire_result(&record, "prs.update"),
        None => Err(not_found_error(format!(
            "pull request #{} not found",
            params.number
        ))),
    }
}

// --- users: account administration ------------------------------------------
//
// The two ADMIN writes behind the Users page (slice 7a). Each replays the
// registry call the REST user handler owns, hook included, so the two lanes
// share one implementation and the event is appended exactly once -- by
// the registry, in its own transaction, attributed to the CONNECTION
// identity. The conventions above hold: ONE named params object in, a
// [wire_result]-typed struct out, a stated refusal (a bad name or role, the
// reserved bootstrap name) as INVALID_PARAMS carrying the message, an
// unknown name on the delete as the typed 404, a storage fault as the
// constant internal error.

/// The identity name that is never a registry row: `NOA_API_TOKEN` itself.
/// `users.create`: mint a token for a new account, or rotate an existing
/// name's token and re-apply the given role (`created_us` preserved). The
/// raw token rides this ONE answer. A bad name or role, or the reserved
/// `bootstrap` name (refused in `validate_name`, shared with the REST
/// route), is INVALID_PARAMS naming it and nothing is written. The
/// `user.created` event rides the registry's own transaction, so only a
/// NEW row appends one (a rotation appends nothing).
async fn user_create(
    state: &AppState,
    params: UserCreateParams,
    actor: &str,
) -> Result<Value, JsonRpcError> {
    user_registry::validate_name(&params.name)
        .map_err(|error| JsonRpcError::invalid_params(&error.to_string()))?;
    user_registry::validate_role(&params.role)
        .map_err(|error| JsonRpcError::invalid_params(&error.to_string()))?;
    let minted = state
        .user_registry
        .mint(
            &params.name,
            &params.role,
            Some(EventHook::new(EventKind::UserCreated, actor)),
        )
        .await
        .map_err(|error| internal_error("users.create write", error))?;
    wire_result(
        &UserCreateResult {
            user: UserRecord::from(&minted.entry),
            token: minted.raw_token,
            created: minted.created,
            note: user_registry::TOKEN_NOTE.to_string(),
        },
        "users.create",
    )
}

/// `users.delete`: delete the account and cascade every record that named
/// it in one write transaction; the answer carries the five counts. An
/// unknown name is the typed 404 -- and so is `bootstrap`, which is never a
/// row. The `user.deleted` event rides the registry's transaction.
async fn user_delete(
    state: &AppState,
    params: UserDeleteParams,
    actor: &str,
) -> Result<Value, JsonRpcError> {
    let cleared = state
        .user_registry
        .delete(
            &params.name,
            Some(EventHook::new(EventKind::UserDeleted, actor)),
        )
        .await
        .map_err(|error| internal_error("users.delete write", error))?;
    match cleared {
        Some(cleared) => wire_result(
            &UserDeleteResult {
                deleted: true,
                cleared,
            },
            "users.delete",
        ),
        None => Err(not_found_error(format!(
            "user '{}' not found",
            bounded(&params.name)
        ))),
    }
}

// --- mirror: job management (slice 7b) -------------------------------------
//
// The three rows behind the Mirror page. `mirror.jobs.upsert` replays the
// REST upsert handler verbatim (its 201 body is the saved `MirrorJob`; its
// 400 carries the store's validation message, mapped to INVALID_PARAMS by
// [finish]); `mirror.jobs.delete` replays the same shared delete the REST
// handler calls ([mirror::delete_job_guarded]) and answers the repo-row
// fact the bare 204 drops; `mirror.run` replays the REST route's spawn
// ([mirror::spawn_run]) and answers the ack at once. Capabilities: upsert
// and run are Write, the delete is Admin like its destructive REST twin.

/// `mirror.jobs.delete`: delete the job row and run the shared cleanup --
/// the open-PR guard that keeps the repo catalog row, the row delete and
/// the scratch-clone cleanup, warnings included. Answers
/// `{ deleted: true, repo_kept }`; an unknown name is the typed 404.
async fn mirror_job_delete(
    state: &AppState,
    params: MirrorJobDeleteParams,
) -> Result<Value, JsonRpcError> {
    match mirror::delete_job_guarded(state, &params.name)
        .await
        .map_err(|error| internal_error("mirror.jobs.delete write", error))?
    {
        Some(outcome) => wire_result(
            &MirrorJobDeleteResult {
                deleted: outcome.deleted,
                repo_kept: outcome.repo_kept,
            },
            "mirror.jobs.delete",
        ),
        None => Err(not_found_error(format!(
            "mirror job '{}' not found",
            bounded(&params.name)
        ))),
    }
}

/// `mirror.run`: spawn one run wave (that job by name, or every enabled job
/// when the name is absent) and answer `{ started: true }` at once. An
/// unknown job name is deliberately accepted, exactly like the REST route:
/// the wave starts, the engine logs `unknown job` and returns -- nothing
/// is recorded.
fn mirror_run(state: &AppState, params: MirrorRunParams) -> Result<Value, JsonRpcError> {
    mirror::spawn_run(state, params.job);
    wire_result(&MirrorRunResult { started: true }, "mirror.run")
}

// --- issues: the issue tracker, comments and label attachments ------------
//
// The same conventions as the label / milestone groups: ONE named params
// object in, a [wire_result]-typed struct out, a typed 404 for an unknown
// issue, and a refusal the store states itself (a bad project / title / body
// / comment / state, an unknown label in a set) as INVALID_PARAMS carrying
// the store's message.

/// The most issues `issues.list` answers: no pagination, one hard cap, and
/// `truncated` says more matched.
pub const MAX_ISSUE_LIST: usize = 500;

/// Map an issue-store failure: a stated refusal is the caller's
/// INVALID_PARAMS with the store's message; anything else is the server's
/// internal error.
fn issue_store_error(context: &str, error: anyhow::Error) -> JsonRpcError {
    match issue_store::refusal_message(&error) {
        Some(message) => JsonRpcError::invalid_params(&message),
        None => internal_error(context, error),
    }
}

/// The typed 404 every single-issue method answers for an unknown number.
fn issue_not_found(number: u64) -> JsonRpcError {
    not_found_error(format!("issue #{number} not found"))
}

/// `issues.list`: every matching issue, sorted by number ascending, capped
/// at [MAX_ISSUE_LIST] rows + `truncated`. `state` must be `open` |
/// `closed` (case-insensitive, trimmed); absent or blank = all, any other
/// spelling is INVALID_PARAMS.
/// `project` is an exact match on the stored value; absent or blank = all.
async fn issues_list(state: &AppState, params: IssuesListParams) -> Result<Value, JsonRpcError> {
    let project = params
        .project
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let state_filter = params
        .state
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|raw| {
            let canonical = raw.to_ascii_lowercase();
            if canonical == "open" || canonical == "closed" {
                Ok(canonical)
            } else {
                Err(JsonRpcError::invalid_params(
                    "state must be one of: open, closed",
                ))
            }
        })
        .transpose()?;
    let issues = state
        .issue_store
        .list(project, state_filter.as_deref())
        .await
        .map_err(|error| internal_error("issues.list read", error))?;
    let truncated = issues.len() > MAX_ISSUE_LIST;
    let issues: Vec<IssueRecord> = issues.into_iter().take(MAX_ISSUE_LIST).collect();
    wire_result(&IssuesListResult { issues, truncated }, "issues.list")
}

/// `issues.get`: the stored issue with its labels (sorted by name) and its
/// comments (oldest first). An unknown number is the typed 404.
async fn issues_get(state: &AppState, params: IssueNumberParams) -> Result<Value, JsonRpcError> {
    let Some(issue) = state
        .issue_store
        .get(params.number)
        .await
        .map_err(|error| internal_error("issues.get read", error))?
    else {
        return Err(issue_not_found(params.number));
    };
    let labels = state
        .issue_store
        .labels_of(params.number)
        .await
        .map_err(|error| internal_error("issues.get read", error))?;
    let comments = state
        .issue_store
        .list_comments(params.number)
        .await
        .map_err(|error| internal_error("issues.get read", error))?;
    wire_result(
        &IssueDetailResult {
            issue,
            labels,
            comments,
        },
        "issues.get",
    )
}

/// `issues.create`: open one issue as the connection identity (the author is
/// never client-sent). A refused project / title / body is INVALID_PARAMS
/// carrying the store's message and writes nothing. The `issue.created`
/// event rides the create's transaction.
async fn issue_create(
    state: &AppState,
    params: IssueCreateParams,
    author: &str,
) -> Result<Value, JsonRpcError> {
    let issue = state
        .issue_store
        .create(
            &params.project,
            &params.title,
            &params.body,
            author,
            jiff::Timestamp::now().as_microsecond(),
            Some(EventHook::new(EventKind::IssueCreated, author)),
        )
        .await
        .map_err(|error| issue_store_error("issues.create write", error))?;
    wire_result(&issue, "issues.create")
}

/// `issues.update`: change ONLY the fields the params carry (absent / null =
/// keep); a field equal to the stored value and a no-field call are no-ops
/// that leave `updated_us` alone, a REAL change bumps it. An unknown issue is
/// the typed 404 (checked first); a refused field is INVALID_PARAMS and
/// changes nothing. A real change appends `issue.updated` in the same
/// transaction; a no-op appends nothing.
async fn issue_update(
    state: &AppState,
    params: IssueUpdateParams,
    actor: &str,
) -> Result<Value, JsonRpcError> {
    // The typed 404 wins over a refused field: an unknown issue names itself
    // first, exactly like `issues.labels.set` (a caller looking at #999
    // hears "not found", not "title is blank", whichever way it is wrong).
    if state
        .issue_store
        .get(params.number)
        .await
        .map_err(|error| internal_error("issues.update read", error))?
        .is_none()
    {
        return Err(issue_not_found(params.number));
    }
    let updated = state
        .issue_store
        .update(
            params.number,
            params.title.as_deref(),
            params.body.as_deref(),
            jiff::Timestamp::now().as_microsecond(),
            Some(EventHook::new(EventKind::IssueUpdated, actor)),
        )
        .await
        .map_err(|error| issue_store_error("issues.update write", error))?;
    match updated {
        Some(issue) => wire_result(&issue, "issues.update"),
        None => Err(issue_not_found(params.number)),
    }
}

/// `issues.close` / `issues.reopen`: set the issue's state. Closing a closed
/// issue (or reopening an open one) returns the same record unchanged; a real
/// transition bumps `updated_us` and appends `issue.closed` /
/// `issue.reopened` in the same transaction. An unknown issue is the typed
/// 404.
async fn issue_set_state(
    state: &AppState,
    params: IssueNumberParams,
    target: &str,
    method: &str,
    actor: &str,
) -> Result<Value, JsonRpcError> {
    let kind = if target == "closed" {
        EventKind::IssueClosed
    } else {
        EventKind::IssueReopened
    };
    let updated = state
        .issue_store
        .set_state(
            params.number,
            target,
            jiff::Timestamp::now().as_microsecond(),
            Some(EventHook::new(kind, actor)),
        )
        .await
        .map_err(|error| issue_store_error(&format!("{method} write"), error))?;
    match updated {
        Some(issue) => wire_result(&issue, method),
        None => Err(issue_not_found(params.number)),
    }
}

/// `issues.comments.create`: append a comment as the connection identity. The
/// body is trimmed, non-empty and at most [MAX_COMMENT_BYTES]; a refused body
/// is INVALID_PARAMS, an unknown issue the typed 404. The `comment.created`
/// event rides the comment's transaction.
async fn issue_comment_create(
    state: &AppState,
    params: IssueCommentCreateParams,
    author: &str,
) -> Result<Value, JsonRpcError> {
    // Existence first, so the unknown issue is the typed 404 even when the
    // body would be refused too (the same precedence as `issues.update`).
    if state
        .issue_store
        .get(params.number)
        .await
        .map_err(|error| internal_error("issues.comments.create read", error))?
        .is_none()
    {
        return Err(issue_not_found(params.number));
    }
    let comment = state
        .issue_store
        .add_comment(
            params.number,
            author,
            &params.body,
            jiff::Timestamp::now().as_microsecond(),
            Some(EventHook::new(EventKind::CommentCreated, author)),
        )
        .await
        .map_err(|error| issue_store_error("issues.comments.create write", error))?;
    match comment {
        Some(comment) => wire_result(&comment, "issues.comments.create"),
        None => Err(issue_not_found(params.number)),
    }
}

/// `issues.labels.set`: replace the issue's WHOLE label set in one write
/// transaction. An unknown issue is the typed 404; an unknown label name is
/// INVALID_PARAMS naming it and the previous set stands.
async fn issue_labels_set(
    state: &AppState,
    params: IssueLabelsSetParams,
) -> Result<Value, JsonRpcError> {
    if state
        .issue_store
        .get(params.number)
        .await
        .map_err(|error| internal_error("issues.labels.set read", error))?
        .is_none()
    {
        return Err(issue_not_found(params.number));
    }
    let labels = state
        .issue_store
        .set_labels(params.number, &params.labels)
        .await
        .map_err(|error| issue_store_error("issues.labels.set write", error))?;
    wire_result(&IssueLabelsSetResult { labels }, "issues.labels.set")
}

// --- search: every readable corpus in one call -----------------------------
//
// `search.query` has no REST twin: /api/v1 has no cross-store read, and the
// console used to fan out over every list endpoint and filter in the
// browser. The conventions above still hold -- ONE named params object in, a
// [wire_result]-typed struct out -- with two of this lane's usual shapes
// bent on purpose: a validation refusal is a bare INVALID_PARAMS (there is no
// store to state it), and the account corpus is gated by CAPABILITY inside a
// read rather than by the guard, so a non-admin still gets the other six.

/// The most hits one corpus of `search.query` answers.
pub const MAX_SEARCH_HITS: usize = 50;

/// The longest `q` `search.query` accepts, in characters (after trimming).
pub const MAX_SEARCH_QUERY_CHARS: usize = 200;

/// The corpora `search.query` reads, by their `kinds` spelling -- the
/// result's own array names.
const SEARCH_KINDS: [&str; 7] = [
    "projects",
    "merge_requests",
    "issues",
    "labels",
    "milestones",
    "runs",
    "users",
];

/// Which corpora a call selected: absent or empty = all (the lane's filter
/// convention, like `issues.list`'s blank filters); an unknown spelling is
/// INVALID_PARAMS naming it, and nothing is searched.
#[derive(Debug)]
struct SearchKinds(HashSet<&'static str>);

impl SearchKinds {
    fn parse(kinds: &[String]) -> Result<Self, JsonRpcError> {
        let mut selected = HashSet::new();
        for kind in kinds {
            let Some(known) = SEARCH_KINDS.iter().copied().find(|known| known == kind) else {
                return Err(JsonRpcError::invalid_params(&format!(
                    "kinds must be any of: {} (unknown kind '{}')",
                    SEARCH_KINDS.join(", "),
                    bounded(kind)
                )));
            };
            selected.insert(known);
        }
        Ok(Self(selected))
    }

    fn wants(&self, kind: &str) -> bool {
        self.0.is_empty() || self.0.contains(kind)
    }
}

/// Case-insensitive substring test of a LOWERCASED needle against any of the
/// values. The needle is never empty (the query is validated first), so an
/// empty haystack never matches.
fn needle_in(needle: &str, values: &[&str]) -> bool {
    values
        .iter()
        .any(|value| value.to_lowercase().contains(needle))
}

/// The needle is a PREFIX of the value (a run's head sha, from its pasted
/// leading digits); case-insensitive so upper-case hex matches too.
fn needle_is_prefix(needle: &str, value: &str) -> bool {
    value.to_lowercase().starts_with(needle)
}

/// `search.query`: every readable corpus matching the trimmed query, each
/// corpus read in ONE transaction and capped at [MAX_SEARCH_HITS] hits, all
/// seven reads in parallel. `q` is trimmed and must be 1..=200 characters;
/// `kinds` narrows the corpora (see [SearchKinds]). `users_searchable` is
/// the connection's answer to `users.list`'s capability: when false the
/// account store is not read at all and `users` comes back empty.
async fn search_query(
    state: &AppState,
    params: SearchQueryParams,
    users_searchable: bool,
) -> Result<Value, JsonRpcError> {
    let query = params.q.trim();
    if query.is_empty() || query.chars().count() > MAX_SEARCH_QUERY_CHARS {
        return Err(JsonRpcError::invalid_params(&format!(
            "q must be 1..={MAX_SEARCH_QUERY_CHARS} characters after trimming"
        )));
    }
    let kinds = SearchKinds::parse(params.kinds.as_deref().unwrap_or(&[]))?;
    let needle = query.to_lowercase();

    let projects = async {
        if !kinds.wants("projects") {
            return Ok(Vec::new());
        }
        state
            .repo_registry
            .list()
            .await
            .map(|projects| {
                projects
                    .into_iter()
                    .filter(|project| {
                        needle_in(
                            &needle,
                            &[&project.name, project.description.as_deref().unwrap_or("")],
                        )
                    })
                    .take(MAX_SEARCH_HITS)
                    .collect()
            })
            .map_err(|error| internal_error("search.query projects read", error))
    };
    let merge_requests = async {
        if !kinds.wants("merge_requests") {
            return Ok(Vec::new());
        }
        state
            .pr_store
            .list(PrFilters::default())
            .await
            .map(|records| {
                records
                    .into_iter()
                    .filter(|record| {
                        needle_in(
                            &needle,
                            &[
                                &record.title,
                                &record.repo,
                                &record.author,
                                &format!("#{}", record.number),
                            ],
                        )
                    })
                    .take(MAX_SEARCH_HITS)
                    .collect()
            })
            .map_err(|error| internal_error("search.query merge requests read", error))
    };
    let issues = async {
        if !kinds.wants("issues") {
            return Ok(Vec::new());
        }
        state
            .issue_store
            .list(None, None)
            .await
            .map(|issues| {
                issues
                    .into_iter()
                    .filter(|issue| {
                        needle_in(
                            &needle,
                            // The 64 KiB body is tried LAST: the cheap fields
                            // answer first on the common hit, and the body is
                            // only lowercased when they all miss.
                            &[
                                &issue.title,
                                &issue.project,
                                &issue.author,
                                &format!("#{}", issue.number),
                                &issue.body,
                            ],
                        )
                    })
                    .take(MAX_SEARCH_HITS)
                    .collect()
            })
            .map_err(|error| internal_error("search.query issues read", error))
    };
    let labels = async {
        if !kinds.wants("labels") {
            return Ok(Vec::new());
        }
        state
            .label_store
            .list()
            .await
            .map(|labels| {
                labels
                    .into_iter()
                    .filter(|label| {
                        needle_in(
                            &needle,
                            &[&label.name, label.description.as_deref().unwrap_or("")],
                        )
                    })
                    .take(MAX_SEARCH_HITS)
                    .collect()
            })
            .map_err(|error| internal_error("search.query labels read", error))
    };
    let milestones = async {
        if !kinds.wants("milestones") {
            return Ok(Vec::new());
        }
        state
            .milestone_store
            .list()
            .await
            .map(|milestones| {
                milestones
                    .into_iter()
                    .filter(|milestone| {
                        needle_in(
                            &needle,
                            &[
                                &milestone.title,
                                &milestone.name,
                                milestone.description.as_deref().unwrap_or(""),
                            ],
                        )
                    })
                    .take(MAX_SEARCH_HITS)
                    .collect()
            })
            .map_err(|error| internal_error("search.query milestones read", error))
    };
    let runs = async {
        if !kinds.wants("runs") {
            return Ok(Vec::new());
        }
        // The predicate crosses into the blocking pool, so it carries its own
        // copy of the needle rather than borrowing this scope's.
        let run_needle = needle.clone();
        state
            .run_registry
            .filter(MAX_SEARCH_HITS, move |run| {
                needle_in(
                    &run_needle,
                    &[
                        &run.repo,
                        &run.kind,
                        &run.actor,
                        &format!("#{}", run.number),
                    ],
                ) || needle_is_prefix(&run_needle, &run.head_sha)
            })
            .await
            .map_err(|error| internal_error("search.query runs read", error))
    };
    let users = async {
        if !users_searchable || !kinds.wants("users") {
            return Ok(Vec::new());
        }
        state
            .user_registry
            .list()
            .await
            .map(|users| {
                users
                    .iter()
                    .filter(|user| needle_in(&needle, &[&user.name]))
                    .take(MAX_SEARCH_HITS)
                    // The public projection ONLY: the stored row's token hash
                    // is dropped here and never reaches the wire.
                    .map(|user| UserHit {
                        name: user.name.clone(),
                        role: user.role.clone(),
                    })
                    .collect()
            })
            .map_err(|error| internal_error("search.query users read", error))
    };

    // Every read runs to completion whatever the others answer (they are all
    // read-only, so there is nothing to roll back); the first failure is
    // reported after the join, with the rest already finished.
    let (projects, merge_requests, issues, labels, milestones, runs, users) = tokio::join!(
        projects,
        merge_requests,
        issues,
        labels,
        milestones,
        runs,
        users
    );
    wire_result(
        &SearchResult {
            query: query.to_string(),
            projects: projects?,
            merge_requests: merge_requests?,
            issues: issues?,
            labels: labels?,
            milestones: milestones?,
            runs: runs?,
            users: users?,
            users_searchable,
        },
        "search.query",
    )
}

// --- activity: the server-side log ------------------------------------------
//
// `activity.events` has no REST twin: the log is this lane's. The
// conventions hold -- ONE named object in, a [wire_result]-typed struct out
// -- and a refusal the store states itself (a malformed or unknown cursor)
// is INVALID_PARAMS carrying its message, like the label / milestone groups.

/// Map an event-store failure: a stated refusal (the cursor) is the caller's
/// INVALID_PARAMS with the store's message; anything else is the server's
/// internal error.
fn activity_store_error(context: &str, error: anyhow::Error) -> JsonRpcError {
    match event_store::refusal_message(&error) {
        Some(message) => JsonRpcError::invalid_params(&message),
        None => internal_error(context, error),
    }
}

/// Parse the `kinds` filter: exact [EventKind] spellings, deduped in the
/// caller's order. Absent or empty = every kind (`None`); an unknown
/// spelling is INVALID_PARAMS naming it and the closed set.
fn activity_kind_filter(kinds: &[String]) -> Result<Option<Vec<&'static str>>, JsonRpcError> {
    if kinds.is_empty() {
        return Ok(None);
    }
    let mut selected: Vec<&'static str> = Vec::new();
    for kind in kinds {
        let Some(known) = EventKind::ALL
            .iter()
            .copied()
            .find(|known| known.as_str() == kind)
        else {
            let spellings: Vec<&str> = EventKind::ALL.iter().map(|kind| kind.as_str()).collect();
            return Err(JsonRpcError::invalid_params(&format!(
                "kinds must be any of: {} (unknown kind '{}')",
                spellings.join(", "),
                bounded(kind)
            )));
        };
        let spelling = known.as_str();
        if !selected.contains(&spelling) {
            selected.push(spelling);
        }
    }
    Ok(Some(selected))
}

/// Parse the `actor` filter: one exact identity name, trimmed. Absent or
/// blank = every actor (`None`); longer than
/// [event_store::MAX_ACTIVITY_ACTOR_CHARS] characters is INVALID_PARAMS.
fn activity_actor_filter(actor: Option<&str>) -> Result<Option<String>, JsonRpcError> {
    let Some(actor) = actor else {
        return Ok(None);
    };
    let actor = actor.trim();
    if actor.is_empty() {
        return Ok(None);
    }
    let chars = actor.chars().count();
    if chars > event_store::MAX_ACTIVITY_ACTOR_CHARS {
        return Err(JsonRpcError::invalid_params(&format!(
            "actor is {chars} characters; at most {} are allowed",
            event_store::MAX_ACTIVITY_ACTOR_CHARS
        )));
    }
    Ok(Some(actor.to_string()))
}

/// `activity.events`: the newest events, newest first, one page at a time.
/// `limit` defaults to [event_store::DEFAULT_ACTIVITY_LIMIT] and must be
/// 1..=[event_store::MAX_ACTIVITY_LIMIT]; `before` is a cursor id answering
/// only events strictly older than that row. `kinds` narrows the page to
/// exact [EventKind] spellings and `actor` to one exact identity name (see
/// [activity_kind_filter] / [activity_actor_filter]); the filter runs
/// BEFORE paging, so matching rows fill the page and `next` walks matching
/// rows only. The account-event gate rides the store scan
/// ([`event_store::EventFilter::include_user_events`]): a non-admin asking
/// `kinds: ["user.created"]` gets an empty page with no `next`, and a
/// cursor naming a hidden row is refused as unknown.
async fn activity_events(
    state: &AppState,
    params: ActivityEventsParams,
    users_admin: bool,
) -> Result<Value, JsonRpcError> {
    let limit = params.limit.unwrap_or(event_store::DEFAULT_ACTIVITY_LIMIT);
    if limit == 0 || limit > event_store::MAX_ACTIVITY_LIMIT {
        return Err(JsonRpcError::invalid_params(&format!(
            "limit must be 1..={}",
            event_store::MAX_ACTIVITY_LIMIT
        )));
    }
    let kinds = activity_kind_filter(params.kinds.as_deref().unwrap_or(&[]))?;
    let actor = activity_actor_filter(params.actor.as_deref())?;
    // Account events (who was created/deleted, and by which admin) are the
    // same class of fact `users.list` gates: a role that may not list
    // accounts does not read them here either. The gate rides the STORE scan
    // (`include_user_events`): hidden rows are skipped before the page is
    // counted and before the probe row, and a cursor naming a hidden row is
    // refused as unknown -- so `next` never accounts for rows the caller
    // may not see (a cursor computed over hidden rows would leak their
    // count one page at a time).
    let filter = event_store::EventFilter {
        kinds,
        actor: actor.as_deref(),
        include_user_events: users_admin,
    };
    let (events, next) = state
        .event_store
        .list(limit, params.before.as_deref(), &filter)
        .await
        .map_err(|error| activity_store_error("activity.events read", error))?;
    wire_result(&ActivityEventsResult { events, next }, "activity.events")
}

// --- backup export (slice 7g) ----------------------------------------------
//
// `admin.export` is the RPC twin of `POST /api/v1/admin/export`: it calls
// the SAME live export ([backup::export_state]) the REST handler owns, so
// the copy / bundle / manifest sequence stays one implementation. Admin
// only -- `out` names a directory on the SERVER and the export writes (and
// overwrites) files there, the REST route's blast radius. `out` is trimmed;
// absent or blank lands in the REST route's own default `noa-backup`. The
// export runs as a DEFERRED operation: the dispatch answers the op handle
// and the worker settles the typed [AdminExportResult] (the REST manifest
// plus the resolved `out` it echoes; the REST response shape stays the
// manifest itself). A failed export settles as the 500 mapping
// ([status_rpc_error]) carrying the export's OWN message -- for an admin
// fixing a backup, the message IS the diagnostic -- never the constant
// internal error, whose message would hide the reason. Dispatch-window
// cancellation would have left a stale manifest beside a fresh copy.

/// The output directory an export writes: the request's `out` trimmed, or
/// the REST route's own `noa-backup` default when absent or blank.
fn export_out_dir(out: Option<&str>) -> String {
    out.map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("noa-backup")
        .to_owned()
}

/// The settled outcome of one export: the typed manifest plus the resolved
/// `out`, or the 500 mapping carrying the export's OWN message.
async fn run_export(state: AppState, out: String) -> Result<Value, JsonRpcError> {
    let manifest = backup::export_state(&state, std::path::Path::new(&out))
        .await
        .map_err(|message| typed_error(StatusCode::INTERNAL_SERVER_ERROR, message))?;
    let manifest: ExportManifest = serde_json::from_value(manifest)
        .map_err(|error| internal_error("admin.export manifest", error))?;
    wire_result(
        &AdminExportResult {
            schema: manifest.schema,
            version: manifest.version,
            out,
            files: manifest.files,
        },
        "admin.export",
    )
}

// --- snapshot export (slice 7j) --------------------------------------------
//
// `snapshots.export` is the write twin of
// `POST /api/v1/repos/{name}/snapshots/{id}/export`: both call the SAME
// shared guard ([snapshot_export::export_snapshot_guarded]), so the scratch
// lookup, snapshot read and git serializer stay one implementation. `repo`
// names the mirror scratch (`<scratch_dir>/<repo>.git`); the repository
// catalog is NOT consulted -- the REST route only checks the scratch
// directory, and this lane keeps that parity. The export writes only the
// user's mirror scratch (git objects and refs), never a store table, so it
// appends no activity event.

/// `snapshots.export`: serialize one noa snapshot into the mirror scratch of
/// `repo` as a git commit on `refs/heads/noa/<workspace>`. The two 404s keep
/// the REST messages and HTTP-status evidence; a store / git failure carries
/// the message the REST 500 body answers (its exact information level).
async fn snapshot_export_rpc(
    state: &AppState,
    params: SnapshotExportParams,
) -> Result<Value, JsonRpcError> {
    // The repo name is validated INSIDE the shared guard
    // ([snapshot_export::validate_export_repo]), so the REST route (whose
    // `{name}` the extractor percent-decodes) and this lane apply one rule.
    match snapshot_export::export_snapshot_guarded(state, &params.repo, &params.id).await {
        Ok(result) => wire_result(&result, "snapshots.export"),
        Err(ExportRefusal::InvalidRepo(message)) => Err(JsonRpcError::invalid_params(&message)),
        Err(ExportRefusal::NoMirroredRepo(repo)) => {
            Err(not_found_error(format!("no mirrored repo '{repo}'")))
        }
        Err(ExportRefusal::NoSnapshot(id)) => {
            Err(not_found_error(format!("snapshot {id} not found")))
        }
        Err(ExportRefusal::Storage(message)) => {
            // The message is the REST 500's own diagnostic level; log it
            // server-side too, since the wire shape is not the constant
            // internal error.
            tracing::error!("snapshots.export failed: {message}");
            Err(typed_error(StatusCode::INTERNAL_SERVER_ERROR, message))
        }
    }
}

// --- references: cross-references inside rendered bodies (slice 7i) -----
//
// `refs.resolve` has no REST twin: /api/v1 has no cross-store read, and the
// console used to leave `#7` / `!7` / `@name` in a body as plain text. A
// merge request and an issue are numbered INDEPENDENTLY (two stores, two
// counters), so a bare `#7` is ambiguous by construction and the console
// must never guess which one the author meant: the SERVER states what is
// stored under a number -- the issue, the request, both or neither -- and the
// console links exactly that. The conventions above still hold -- ONE named
// params object in, a [wire_result]-typed struct out -- with this lane's
// usual shapes: a malformed batch is a bare INVALID_PARAMS (there is no store
// to state it), and a store fault is the constant internal error.
//
// The user half is a deliberate LEAK BOUNDARY. `users.list` is Admin: the
// account list carries roles and creation times and enumerates every row. A
// body that mentions `@ada` already shows the name to everyone who may read
// the body, so resolving the mention to a KNOWN identity (so the console can
// mark it) reveals nothing new -- on two conditions, both kept here: the
// answer is the name ALONE (never the role, never `created_us`, never token
// material), and a lookup is an EXACT, case-sensitive match with no prefix,
// no listing and a per-call cap. What remains is an existence probe for a
// name no body showed (does `@x` exist?), at most [MAX_RESOLVE_REFS] guesses
// per call -- a fact every artifact that account authored already shows, and
// no more. The row is therefore a Read, like the bodies it decorates.

/// The most references one `refs.resolve` call carries, counted on the RAW
/// input before duplicates collapse, like every cap in this lane.
pub const MAX_RESOLVE_REFS: usize = 100;

/// The canonical decimal spelling of a positive u64: ASCII digits only, no
/// sign, no leading zero, at most 20 of them (a longer run could only be a
/// u64 that does not exist). `None` for every other shape.
fn positive_number(value: &str) -> Option<u64> {
    let bytes = value.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 20
        || bytes[0] == b'0'
        || !bytes.iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    value.parse::<u64>().ok()
}

/// Whether `name` is an identity a body may mention: the bootstrap identity
/// (never a registry row, but the name every request may carry), else a row
/// the registry holds. The spelling is the registry's OWN rule
/// ([user_registry::validate_name], case-sensitive), so a mention can never
/// spell a name the registry would refuse; a badly spelled one answers
/// `false` rather than an error (the body simply does not name anyone).
async fn known_identity(state: &AppState, name: &str) -> Result<bool, JsonRpcError> {
    if name == pr_people::BOOTSTRAP_IDENTITY {
        return Ok(true);
    }
    if user_registry::validate_name(name).is_err() {
        return Ok(false);
    }
    state
        .user_registry
        .get(name)
        .await
        .map(|entry| entry.is_some())
        .map_err(|error| internal_error("refs.resolve user read", error))
}

/// `refs.resolve`: one [RefResolution] per input, in the input's order. A
/// number is looked up in BOTH stores (the issue and the merge request
/// stored under it, each projected to its number and title); a user is an
/// exact registry match. The whole batch is validated BEFORE any store is
/// read, so a refused call reads nothing. Nothing is written.
async fn refs_resolve(state: &AppState, params: RefsResolveParams) -> Result<Value, JsonRpcError> {
    if params.refs.len() > MAX_RESOLVE_REFS {
        return Err(JsonRpcError::invalid_params(&format!(
            "at most {MAX_RESOLVE_REFS} references are allowed per call; {} were given",
            params.refs.len()
        )));
    }
    let numbers: Vec<Option<u64>> = params
        .refs
        .iter()
        .map(|input| match input.kind {
            RefKind::Number => positive_number(&input.value).map(Some).ok_or_else(|| {
                JsonRpcError::invalid_params(&format!(
                    "a number reference must be a positive integer, got '{}'",
                    bounded(&input.value)
                ))
            }),
            RefKind::User => Ok(None),
        })
        .collect::<Result<_, _>>()?;

    let mut resolved = Vec::with_capacity(numbers.len());
    for (input, number) in params.refs.into_iter().zip(numbers) {
        let (issue, merge_request, user) = match number {
            Some(number) => {
                let issue = state
                    .issue_store
                    .get(number)
                    .await
                    .map_err(|error| internal_error("refs.resolve issue read", error))?
                    .map(|issue| RefNumberTarget {
                        number: issue.number,
                        title: issue.title,
                    });
                let merge_request = state
                    .pr_store
                    .get(number)
                    .await
                    .map_err(|error| internal_error("refs.resolve merge request read", error))?
                    .map(|request| RefNumberTarget {
                        number: request.number,
                        title: request.title,
                    });
                (issue, merge_request, None)
            }
            None => {
                let user = known_identity(state, &input.value)
                    .await?
                    .then(|| RefUserTarget {
                        name: input.value.clone(),
                    });
                (None, None, user)
            }
        };
        resolved.push(RefResolution {
            kind: input.kind,
            value: input.value,
            issue,
            merge_request,
            user,
        });
    }
    wire_result(&RefsResolveResult { refs: resolved }, "refs.resolve")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::{EntryKind, ObjectStore, TreeEntries, TreeEntry};
    use crate::server::pr_store::{PeopleCascade, PrRecord};
    use crate::server::router_with_rpc;
    use crate::snapshot::{
        content_addressed_snapshot_id_with_ts, Snapshot, SnapshotId, SnapshotStore,
    };
    use crate::workspace::Workspace;
    use axum::extract::ConnectInfo;
    use axum::Router;
    use serde_json::Value as JsonValue;
    use std::net::SocketAddr;
    use tower::ServiceExt;

    const TOKEN: &str = "test-token-rpc";

    /// REST + /api/health + /api/rpc over one temp redb, plus a READER
    /// credential created in that same database.
    async fn service() -> (tempfile::TempDir, Router, String) {
        let (tmp, app, reader, _state) = fixture().await;
        (tmp, app, reader)
    }

    /// The same service, plus a seed handle onto the stores behind it. The
    /// browse/diff tests seed objects, snapshots, workspaces and PR records
    /// directly: which store writes produce a fixture is not what they test,
    /// and going through REST would only re-test the upload handlers.
    async fn fixture() -> (tempfile::TempDir, Router, String, AppState) {
        let _ = tracing_subscriber::fmt().try_init();
        let tmp = tempfile::TempDir::new().unwrap();
        let db_file = tmp.path().join("rpc.redb");
        let db = Arc::new(redb::Database::builder().create(&db_file).unwrap());
        // A scratch dir under the test's own TempDir: mirror.jobs.delete
        // removes `<scratch_dir>/<name>.git`, and the default is the
        // RELATIVE `mirror-cache` -- a test must never touch the CWD.
        let scratch = tmp.path().join("mirror-scratch");
        let state = AppState::new(db)
            .with_db_path(db_file.to_string_lossy().to_string())
            .with_api_token(TOKEN.to_string())
            .with_mirror_config(crate::server::mirror::MirrorConfig {
                scratch_dir: scratch,
                ..Default::default()
            });
        let (_entry, reader_token) = state
            .user_registry
            .create("viewer", "reader", None)
            .await
            .unwrap();
        let seed = state.clone();
        let (app, _mount) = router_with_rpc(state).unwrap();
        (tmp, app, reader_token, seed)
    }

    // --- browse/diff fixture helpers ---

    fn blob_entry(name: &str, id: &str) -> TreeEntry {
        TreeEntry {
            name: name.to_string(),
            kind: EntryKind::Blob,
            id: id.to_string(),
        }
    }

    fn tree_entry(name: &str, id: &str) -> TreeEntry {
        TreeEntry {
            name: name.to_string(),
            kind: EntryKind::Tree,
            id: id.to_string(),
        }
    }

    async fn put_tree(state: &AppState, entries: Vec<TreeEntry>) -> String {
        state
            .object_store()
            .unwrap()
            .put_tree(&TreeEntries(entries))
            .await
            .unwrap()
            .0
    }

    async fn put_blob(state: &AppState, content: Vec<u8>) -> String {
        state
            .object_store()
            .unwrap()
            .put_blob_owned(content)
            .await
            .unwrap()
            .0
    }

    async fn put_snapshot(
        state: &AppState,
        tree_hash: &str,
        workspace: &str,
        timestamp: u64,
    ) -> SnapshotId {
        let id = content_addressed_snapshot_id_with_ts(
            tree_hash,
            &[],
            workspace,
            "lab",
            "seeded",
            timestamp,
        );
        state
            .snapshot_store()
            .unwrap()
            .store(&Snapshot {
                id: id.clone(),
                tree_hash: tree_hash.to_string(),
                parents: Vec::new(),
                workspace: workspace.to_string(),
                author: "lab".to_string(),
                timestamp,
                message: "seeded".to_string(),
            })
            .await
            .unwrap();
        id
    }

    /// One snapshot with explicit parents/message for history walks.
    async fn put_commit(
        state: &AppState,
        tree_hash: &str,
        parents: &[SnapshotId],
        workspace: &str,
        message: &str,
        timestamp: u64,
    ) -> SnapshotId {
        let id = content_addressed_snapshot_id_with_ts(
            tree_hash, parents, workspace, "lab", message, timestamp,
        );
        state
            .snapshot_store()
            .unwrap()
            .store(&Snapshot {
                id: id.clone(),
                tree_hash: tree_hash.to_string(),
                parents: parents.to_vec(),
                workspace: workspace.to_string(),
                author: "lab".to_string(),
                timestamp,
                message: message.to_string(),
            })
            .await
            .unwrap();
        id
    }

    /// Point one ref at a snapshot (create-only: a repo's refs start empty).
    async fn put_ref(state: &AppState, name: &str, target: &SnapshotId) {
        assert!(
            state
                .ref_store()
                .unwrap()
                .cas(name, None, target)
                .await
                .unwrap(),
            "seeding ref {name} must not conflict"
        );
    }

    async fn put_workspace(state: &AppState, name: &str, head: &SnapshotId) {
        state
            .workspace_manager()
            .unwrap()
            .put(&Workspace {
                name: name.to_string(),
                head: head.clone(),
                base: head.clone(),
                agent_id: None,
                last_seq: 0,
                created_at: 1,
                updated_at: 1,
            })
            .await
            .unwrap();
    }

    /// A merge snapshot as `pr_handlers::merge_pr` records it: first parent =
    /// the base workspace's head at merge time, tree = the merged result.
    async fn put_merge_snapshot(
        state: &AppState,
        tree_hash: &str,
        workspace: &str,
        parent: &SnapshotId,
        timestamp: u64,
    ) -> SnapshotId {
        let parents = vec![parent.clone()];
        let id = content_addressed_snapshot_id_with_ts(
            tree_hash, &parents, workspace, "lab", "merged", timestamp,
        );
        state
            .snapshot_store()
            .unwrap()
            .store(&Snapshot {
                id: id.clone(),
                tree_hash: tree_hash.to_string(),
                parents,
                workspace: workspace.to_string(),
                author: "lab".to_string(),
                timestamp,
                message: "merged".to_string(),
            })
            .await
            .unwrap();
        id
    }

    /// A PR whose head is a workspace name (not a snapshot), mirroring what
    /// `prs.create` stores. `merge_snapshot` carries whatever the fixture's
    /// PR state holds: a real merge snapshot, a dangling id, or none.
    async fn put_pr(
        state: &AppState,
        base_snapshot: &str,
        head: &str,
        pr_state: &str,
        merge_snapshot: Option<&str>,
    ) -> u64 {
        state
            .pr_store
            .create(PrRecord {
                number: 0,
                repo: "default".to_string(),
                title: "diff fixture".to_string(),
                body: String::new(),
                state: pr_state.to_string(),
                base: "master".to_string(),
                head: head.to_string(),
                base_snapshot: base_snapshot.to_string(),
                author: "lab".to_string(),
                created_by: Some("lab".to_string()),
                created_at: 1,
                milestone: None,
                assignee: None,
                reviewers: Vec::new(),
                merge_snapshot: merge_snapshot.map(str::to_string),
                metadata: None,
            })
            .await
            .unwrap()
            .number
    }

    fn call(method: &str, params: JsonValue) -> String {
        json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string()
    }

    /// POST one legacy-dialect call, optionally with a bearer header.
    async fn post(
        app: &Router,
        uri: &str,
        body: String,
        bearer: Option<&str>,
    ) -> (StatusCode, JsonValue) {
        let mut builder = HttpRequest::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(token) = bearer {
            builder = builder.header("authorization", format!("Bearer {token}"));
        }
        let response = app
            .clone()
            .oneshot(builder.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(JsonValue::Null),
        )
    }

    async fn get(app: &Router, uri: &str) -> StatusCode {
        app.clone()
            .oneshot(
                HttpRequest::builder()
                    .method("GET")
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
    }

    #[tokio::test]
    async fn system_health_answers_over_the_post_lane_with_a_bearer() {
        let (_tmp, app, _reader) = service().await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("system.health", json!({})),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["result"]["status"], "ok");
        assert_eq!(body["result"]["service"], "noa-server");
    }

    #[tokio::test]
    async fn a_call_without_credentials_is_http_401() {
        let (_tmp, app, _reader) = service().await;
        let (status, body) = post(&app, RPC_PATH, call("system.health", json!({})), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"]["code"], error_codes::AUTH_ERROR);
    }

    /// The query token is a WEBSOCKET-ONLY carriage: a browser cannot set
    /// headers on a WebSocket dial, so that is the one place the server reads
    /// `?token=`. A plain POST carrying the token in its URL is refused like a
    /// credential-less one -- a token in a POST URL would otherwise sit in the
    /// reverse proxy's access log for no benefit (the HTTP lane uses the
    /// Bearer header).
    #[tokio::test]
    async fn the_query_token_is_refused_on_the_post_lane() {
        let (_tmp, app, _reader) = service().await;
        let uri = format!("{RPC_PATH}?token={TOKEN}");
        let (status, body) = post(&app, &uri, call("system.health", json!({})), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
        assert_eq!(body["error"]["code"], error_codes::AUTH_ERROR, "{body}");
        let message = body["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains("missing credential"), "{body}");
        // The operator-facing hint names the ONE carriage the lane reads:
        // a query token is refused on a POST, so the message must not invite
        // it there -- it points at the WebSocket upgrade. Pinned because the
        // wording was deliberately changed in this PR (MUT: M-MSG).
        assert!(message.contains("on a WebSocket upgrade"), "{body}");
        // The same token still authenticates the POST lane through the
        // header it was always meant to use.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("system.health", json!({})),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["status"], "ok");
    }

    /// The WebSocket lane itself, over a real socket: the query token is
    /// its one carriage. The fixture router is served on a TcpListener (the
    /// upgrade needs a live socket, which `oneshot` cannot give) and a raw
    /// RFC 6455 GET is written to it: with the token the upgrade answers
    /// 101; without it, with a wrong one, and -- the rule this PR adds --
    /// with the token on a plain POST, the answer is 401.
    #[tokio::test]
    async fn a_websocket_upgrade_authenticates_with_the_query_token() {
        let (_tmp, app, _reader) = service().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let serve = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        async fn handshake(addr: std::net::SocketAddr, path: String) -> StatusCode {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            let request = format!(
                "GET {path} HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n\
                 Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\
                 Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
            );
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut buf = vec![0u8; 1024];
            let read =
                tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut buf))
                    .await
                    .expect("the upgrade answers within 5s")
                    .unwrap();
            let head = String::from_utf8_lossy(&buf[..read]).to_string();
            head.split_whitespace()
                .nth(1)
                .and_then(|code| code.parse().ok())
                .unwrap_or_else(|| panic!("unreadable status line: {head}"))
        }

        assert_eq!(
            handshake(addr, format!("{RPC_PATH}?token={TOKEN}")).await,
            StatusCode::SWITCHING_PROTOCOLS
        );
        assert_eq!(
            handshake(addr, RPC_PATH.to_string()).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            handshake(addr, format!("{RPC_PATH}?token=wrong")).await,
            StatusCode::UNAUTHORIZED
        );
        serve.abort();
    }

    /// The one-time ticket, end to end over a real socket (L14663): the
    /// browser mints one over the HTTP lane with the bearer in a HEADER, and
    /// dials the upgrade with `?ticket=` instead of the bearer. A fresh
    /// ticket upgrades (101); the SAME ticket replayed is refused (401) --
    /// it was spent on the first dial; a ticket that was never minted is
    /// refused; and the legacy `?token=` carriage keeps upgrading beside
    /// it, so an older console still connects during the rollout.
    #[tokio::test]
    async fn a_websocket_upgrade_authenticates_with_a_one_time_ticket() {
        let (_tmp, app, _reader) = service().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let serve = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        async fn raw(addr: std::net::SocketAddr, request: String) -> (StatusCode, String) {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut buf = vec![0u8; 4096];
            let read =
                tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut buf))
                    .await
                    .expect("answers within 5s")
                    .unwrap();
            let head = String::from_utf8_lossy(&buf[..read]).to_string();
            let code = head
                .split_whitespace()
                .nth(1)
                .and_then(|c| c.parse().ok())
                .unwrap_or_else(|| panic!("unreadable status line: {head}"));
            (code, head)
        }

        async fn handshake(addr: std::net::SocketAddr, path: String) -> StatusCode {
            let request = format!(
                "GET {path} HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n\
                 Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\
                 Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
            );
            raw(addr, request).await.0
        }

        // 1) Mint over the HTTP lane: the bearer rides a header, the reply
        //    is the ticket.
        let (code, head) = raw(
            addr,
            format!(
                "POST /api/auth/rpc-ticket HTTP/1.1\r\nHost: localhost\r\n\
                 Authorization: Bearer {TOKEN}\r\nContent-Length: 0\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{head}");
        let body = head.split("\r\n\r\n").nth(1).unwrap_or("");
        let doc: serde_json::Value = serde_json::from_str(body.trim()).expect("a JSON ticket");
        let ticket = doc["ticket"].as_str().expect("ticket").to_string();
        assert_eq!(ticket.len(), 64);

        // 2) The ticket upgrades; the bearer itself is nowhere in the URL.
        assert_eq!(
            handshake(addr, format!("{RPC_PATH}?ticket={ticket}")).await,
            StatusCode::SWITCHING_PROTOCOLS
        );
        // 3) Spent: the replay is refused.
        assert_eq!(
            handshake(addr, format!("{RPC_PATH}?ticket={ticket}")).await,
            StatusCode::UNAUTHORIZED
        );
        // 4) Never minted: refused.
        assert_eq!(
            handshake(addr, format!("{RPC_PATH}?ticket={}", "0".repeat(64))).await,
            StatusCode::UNAUTHORIZED
        );
        // 5) The legacy carriage still upgrades beside the ticket.
        assert_eq!(
            handshake(addr, format!("{RPC_PATH}?token={TOKEN}")).await,
            StatusCode::SWITCHING_PROTOCOLS
        );
        serve.abort();
    }

    /// The two halves of the rule, on the wire shape they read: the upgrade
    /// detection (case-insensitive `Upgrade: websocket`, absent on a POST)
    /// and the query read it gates (first `token=` pair, empty ignored).
    #[test]
    fn the_query_token_is_read_only_on_a_websocket_upgrade() {
        let mut upgrade = HeaderMap::new();
        upgrade.insert(
            axum::http::header::UPGRADE,
            axum::http::HeaderValue::from_static("WebSocket"),
        );
        let post = HeaderMap::new();
        let uri: Uri = "/api/rpc?token=abc&x=1".parse().unwrap();

        assert!(is_websocket_upgrade(&upgrade));
        assert!(!is_websocket_upgrade(&post));
        assert_eq!(upgrade_token(&upgrade, &uri).as_deref(), Some("abc"));
        // On a POST the same URI yields nothing: the token is not read.
        assert_eq!(upgrade_token(&post, &uri), None);

        let empty: Uri = "/api/rpc?token=&token=".parse().unwrap();
        assert_eq!(upgrade_token(&upgrade, &empty), None);
        let other: Uri = "/api/rpc?tokens=abc".parse().unwrap();
        assert_eq!(upgrade_token(&upgrade, &other), None);
    }

    #[tokio::test]
    async fn prs_list_returns_the_array_shape() {
        let (_tmp, app, _reader) = service().await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.list", json!({"limit": 10})),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["result"].is_array(), "prs.list result: {body}");
    }

    // --- browse/diff methods ---

    /// `me` answers the identity the CONNECTION resolved to -- bootstrap and
    /// reader token alike -- and never echoes the credential it resolved from.
    #[tokio::test]
    async fn me_returns_the_connection_identity_for_bootstrap_and_reader() {
        let (_tmp, app, reader) = service().await;
        let (status, body) = post(&app, RPC_PATH, call("me", json!({})), Some(TOKEN)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["name"], "bootstrap");
        assert_eq!(body["result"]["role"], "admin");
        assert!(!body.to_string().contains(TOKEN), "token echoed: {body}");

        let (status, body) = post(&app, RPC_PATH, call("me", json!({})), Some(&reader)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["name"], "viewer");
        assert_eq!(body["result"]["role"], "reader");
        assert!(!body.to_string().contains(&reader), "token echoed: {body}");
    }

    /// The SHAPE is the guarantee: `me` answers exactly `{name, role}`. A raw
    /// token echo, a HASH of the token, or any other added field fails here --
    /// a substring check alone cannot see credential-derived material, which
    /// is exactly how the mutation lane's token_sha256 echo survived.
    #[tokio::test]
    async fn me_answers_exactly_name_and_role() {
        let (_tmp, app, reader) = service().await;
        for token in [TOKEN, reader.as_str()] {
            let (status, body) = post(&app, RPC_PATH, call("me", json!({})), Some(token)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let result = body["result"]
                .as_object()
                .unwrap_or_else(|| panic!("me result is not an object: {body}"));
            let mut keys: Vec<&str> = result.keys().map(String::as_str).collect();
            keys.sort_unstable();
            assert_eq!(
                keys,
                ["name", "role"],
                "me must answer exactly name and role: {body}"
            );
        }
    }

    #[tokio::test]
    async fn snapshots_get_returns_the_record_or_a_typed_404() {
        let (_tmp, app, _reader, state) = fixture().await;
        let tree = put_tree(&state, vec![blob_entry("a.txt", "111")]).await;
        let snap = put_snapshot(&state, &tree, "master", 1000).await;

        let (status, body) = post(
            &app,
            RPC_PATH,
            call("snapshots.get", json!({ "id": snap.0.clone() })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["id"].as_str(), Some(snap.0.as_str()));
        assert_eq!(body["result"]["tree_hash"].as_str(), Some(tree.as_str()));
        assert_eq!(body["result"]["workspace"], "master");
        assert_eq!(body["result"]["timestamp"].as_u64(), Some(1000));

        let (status, body) = post(
            &app,
            RPC_PATH,
            call("snapshots.get", json!({ "id": "noa_missing" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS);
        assert_eq!(body["error"]["data"]["http_status"], 404);
        assert!(body.get("result").is_none(), "{body}");
    }

    /// A fresh bare git repo at the mirror scratch path the export writes
    /// to (`<scratch_dir>/<repo>.git`), standing in for a mirrored repo's
    /// clone. Only the directory matters -- no catalog row is created.
    fn seed_scratch_repo(state: &AppState, repo: &str) -> std::path::PathBuf {
        let scratch = state.mirror_config.scratch_dir.join(format!("{repo}.git"));
        std::fs::create_dir_all(&scratch).unwrap();
        let out = std::process::Command::new("git")
            .args(["init", "--bare", "--quiet"])
            .arg(&scratch)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git init --bare: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        scratch
    }

    /// `snapshots.export` (Write, slice 7j): a reader is refused before any
    /// work; an OPERATOR may call it and the happy path serializes a
    /// noa-native snapshot into the scratch as a real git commit on
    /// `refs/heads/noa/<workspace>`, answering `{ commit, ref }` (40-hex
    /// commit; the scratch's ref resolves to it and the file round-trips).
    /// Unknown repo and unknown snapshot are the typed 404s carrying the
    /// REST route's own messages and `http_status`; a repo the shared
    /// `validate_export_repo` refuses (blank, separator, NUL, `:`, `.`, `..`)
    /// is INVALID_PARAMS before any lookup; a git/storage failure is
    /// INTERNAL_ERROR carrying the REST 500's message with `http_status 500`.
    #[tokio::test]
    async fn snapshots_export_writes_the_scratch_as_a_git_commit_and_maps_refusals() {
        let (_tmp, app, reader, operator, state) = fixture_with_operator().await;
        let scratch = seed_scratch_repo(&state, "pilot");
        let blob = put_blob(&state, b"native content\n".to_vec()).await;
        let tree = put_tree(&state, vec![blob_entry("native.txt", &blob)]).await;
        let snap = put_snapshot(&state, &tree, "feature-x", 1_794_077_000_000_000).await;
        let params = json!({ "repo": "pilot", "id": snap.0.clone() });

        // A reader is refused by the Write guard before the handler runs:
        // the scratch keeps no noa ref.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("snapshots.export", params.clone()),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::AUTH_ERROR, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("lacks 'write'"),
            "{body}"
        );
        assert!(body.get("result").is_none(), "{body}");
        let refs = std::process::Command::new("git")
            .args([
                "-C",
                scratch.to_str().unwrap(),
                "for-each-ref",
                "refs/heads/noa",
            ])
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&refs.stdout).trim().is_empty(),
            "a refused export must write nothing: {}",
            String::from_utf8_lossy(&refs.stdout)
        );

        // An operator (Write) exports: the answer is the commit sha plus
        // the ref the serializer advanced.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("snapshots.export", params.clone()),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get("error").is_none(), "{body}");
        let commit = body["result"]["commit"]
            .as_str()
            .unwrap_or_else(|| panic!("commit sha: {body}"))
            .to_string();
        assert_eq!(commit.len(), 40, "{commit}");
        assert!(
            commit
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "{commit}"
        );
        assert_eq!(body["result"]["ref"], "refs/heads/noa/feature-x");

        // The scratch's ref resolves to the very commit, and the snapshot's
        // content round-trips through git.
        let out = std::process::Command::new("git")
            .args([
                "-C",
                scratch.to_str().unwrap(),
                "rev-parse",
                "refs/heads/noa/feature-x",
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), commit);
        let out = std::process::Command::new("git")
            .args([
                "-C",
                scratch.to_str().unwrap(),
                "show",
                &format!("{commit}:native.txt"),
            ])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "native content\n");

        // Unknown repo (no scratch): the REST route's own 404 body.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "snapshots.export",
                json!({ "repo": "ghost", "id": snap.0.clone() }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert_eq!(
            body["error"]["message"], "no mirrored repo 'ghost'",
            "{body}"
        );
        assert_eq!(body["error"]["data"]["http_status"], 404, "{body}");

        // Unknown snapshot: the REST route's own 404 body.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "snapshots.export",
                json!({ "repo": "pilot", "id": "noa_missing" }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert_eq!(
            body["error"]["message"], "snapshot noa_missing not found",
            "{body}"
        );
        assert_eq!(body["error"]["data"]["http_status"], 404, "{body}");

        // A blank repo and a path-separating name are refused as params,
        // before any scratch lookup (no HTTP-status evidence: a local
        // precondition, never a replayed handler status). A `..%2Fpilot`
        // or `%2Ftmp%2Fx` capture (rest lane) decodes to a separator too:
        // the ONE shared rule rejects it before any join.
        for repo in [
            "", "  ", "../pilot", "a/b", "a\\b", "a\0b", "C:pilot", ".", "..",
        ] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call(
                    "snapshots.export",
                    json!({ "repo": repo, "id": snap.0.clone() }),
                ),
                Some(TOKEN),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{repo:?}: {body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{repo:?}: {body}"
            );
            assert!(
                body["error"]["data"]["http_status"].is_null(),
                "{repo:?}: {body}"
            );
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("repo must"),
                "{repo:?}: {body}"
            );
        }

        // The guards run in the REST order: the scratch check FIRST, so an
        // unknown repo with an unknown snapshot names the repo.
        let (_, body) = post(
            &app,
            RPC_PATH,
            call(
                "snapshots.export",
                json!({ "repo": "ghost", "id": "noa_missing" }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(
            body["error"]["message"], "no mirrored repo 'ghost'",
            "{body}"
        );

        // A scratch that exists but is not a git repository is a STORAGE
        // failure: the 500 mapping carries the REST 500's own message (the
        // serializer's git error), never the constant internal shape.
        let plain = state.mirror_config.scratch_dir.join("plain.git");
        std::fs::create_dir_all(&plain).unwrap();
        let expected = snapshot_export::export_snapshot_guarded(&state, "plain", &snap.0)
            .await
            .expect_err("a non-git scratch must fail storage");
        let expected_message = match expected {
            ExportRefusal::Storage(message) => message,
            other => panic!("expected a storage refusal, got {other:?}"),
        };
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "snapshots.export",
                json!({ "repo": "plain", "id": snap.0.clone() }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INTERNAL_ERROR, "{body}");
        // The message is the serializer's git failure (carried verbatim, not
        // the constant internal shape). The child's own stderr follows the
        // prefix, and a stdin write that meets a closed pipe (a child that
        // refused the repository before the blob was fed) is the child's
        // refusal seen from this side -- feed_stdin swallows the pipe error
        // and reports the child's exit, so the prefix is stable whether or
        // not that ordering happens (the L14667 race).
        assert!(
            expected_message.starts_with("hash-object blob failed"),
            "{expected_message}"
        );
        // The child's own verdict follows the prefix: git's `fatal:` line,
        // read from the child's piped stderr (an inherited stderr would
        // leave the message ending in the bare prefix).
        assert!(
            expected_message.contains("not a git repository"),
            "{expected_message}"
        );
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .starts_with("hash-object blob failed"),
            "{body}"
        );
        assert_eq!(body["error"]["data"]["http_status"], 500, "{body}");
        assert!(body.get("result").is_none(), "{body}");

        // The REST twin refuses the SAME percent-encoded captures with 400:
        // `..%2Fpilot` and `%2Ftmp%2Fx` reach the extractor as a separator-
        // carrying name, and the shared guard refuses them before any join
        // (a `%2Ftmp%2Fx` join would have replaced the scratch dir outright).
        for encoded in ["..%2Fpilot", "%2Ftmp%2Fx"] {
            let (status, body) = post(
                &app,
                &format!("/api/v1/repos/{encoded}/snapshots/{}/export", snap.0),
                "{}".to_string(),
                Some(&operator),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{encoded}: {body}");
            assert!(
                body["error"]
                    .as_str()
                    .unwrap_or_default()
                    .starts_with("repo must"),
                "{encoded}: {body}"
            );
        }
        // And the REST lane's storage failure carries the same message at 500.
        let (status, body) = post(
            &app,
            &format!("/api/v1/repos/plain/snapshots/{}/export", snap.0),
            "{}".to_string(),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert!(
            body["error"]
                .as_str()
                .unwrap_or_default()
                .starts_with("hash-object blob failed"),
            "{body}"
        );
    }

    /// `tree.list` lists one sorted level, walks `path` segment by segment,
    /// and 404s on a missing segment or a file in the middle of the path.
    /// Empty segments stay LENIENT (the pre-delta contract): `/src` and
    /// `src//` name `src`, and `//` names the root -- the `diff.file`
    /// refusal of such a path is that lane's own rule, never this one's.
    #[tokio::test]
    async fn tree_list_lists_one_level_sorted_and_404s_on_bad_paths() {
        let (_tmp, app, _reader, state) = fixture().await;
        let inner = put_tree(&state, vec![blob_entry("inner.txt", "inner")]).await;
        // Seeded out of order on purpose: the answer must be name-sorted.
        let root = put_tree(
            &state,
            vec![
                blob_entry("z.txt", "zzz"),
                tree_entry("src", &inner),
                blob_entry("a.txt", "aaa"),
            ],
        )
        .await;

        let (status, body) = post(
            &app,
            RPC_PATH,
            call("tree.list", json!({ "hash": root.clone() })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["path"], "");
        let entries = body["result"]["entries"].as_array().unwrap();
        let names: Vec<&str> = entries
            .iter()
            .map(|entry| entry["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["a.txt", "src", "z.txt"]);
        assert_eq!(entries[1]["kind"], "tree");
        assert_eq!(entries[1]["path"], "src");
        assert_eq!(entries[1]["id"].as_str(), Some(inner.as_str()));
        assert_eq!(entries[0]["path"], "a.txt");

        // One level down: entries carry the full path from the root.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("tree.list", json!({ "hash": root.clone(), "path": "src" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["path"], "src");
        let nested = body["result"]["entries"].as_array().unwrap();
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0]["name"], "inner.txt");
        assert_eq!(nested[0]["path"], "src/inner.txt");

        // Leading / doubled slashes are skipped, not refused: the walker's
        // long-standing leniency, kept for `tree.list`.
        for (path, expected) in [
            ("/src", "src"),
            ("//src", "src"),
            ("src//", "src"),
            ("//", ""),
        ] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call("tree.list", json!({ "hash": root.clone(), "path": path })),
                Some(TOKEN),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
            assert_eq!(body["result"]["path"], expected, "{path}: {body}");
        }

        // A file where the path expects a directory is a 404, never an
        // empty listing.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "tree.list",
                json!({ "hash": root.clone(), "path": "a.txt" }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS);
        assert_eq!(body["error"]["data"]["http_status"], 404);

        // A missing segment is a 404 too.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("tree.list", json!({ "hash": root, "path": "nope/deeper" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS);
        assert_eq!(body["error"]["data"]["http_status"], 404);

        // An unknown root tree is a 404.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("tree.list", json!({ "hash": "0".repeat(64) })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS);
        assert_eq!(body["error"]["data"]["http_status"], 404);
    }

    #[tokio::test]
    async fn blob_get_round_trips_base64_and_refuses_oversize_and_missing() {
        let (_tmp, app, _reader, state) = fixture().await;
        let content = b"hello, noa".to_vec();
        let hash = put_blob(&state, content.clone()).await;

        let (status, body) = post(
            &app,
            RPC_PATH,
            call("blob.get", json!({ "hash": hash.clone() })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["hash"].as_str(), Some(hash.as_str()));
        assert_eq!(body["result"]["encoding"], "base64");
        assert_eq!(body["result"]["size"].as_u64(), Some(content.len() as u64));
        let encoded = body["result"]["content"].as_str().unwrap();
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        assert_eq!(decoded, content);

        // Past the documented cap: typed refusal naming the limit.
        let big = put_blob(&state, vec![b'x'; MAX_RPC_BLOB_BYTES + 1]).await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("blob.get", json!({ "hash": big })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS);
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("1048576"),
            "{body}"
        );
        assert!(body.get("result").is_none(), "{body}");

        // A missing blob is a typed 404.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("blob.get", json!({ "hash": "0".repeat(64) })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS);
        assert_eq!(body["error"]["data"]["http_status"], 404);
    }

    /// An object store that counts `get_blob` calls, so the cap test can prove
    /// the refusal happens on the STORED length: an oversize blob is never
    /// read (and therefore never allocated) on this route.
    #[derive(Default)]
    struct CountingStore {
        blobs: std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>,
        get_blob_calls: std::sync::atomic::AtomicUsize,
    }

    impl CountingStore {
        fn get_blob_calls(&self) -> usize {
            self.get_blob_calls
                .load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl ObjectStore for CountingStore {
        async fn put_blob(&self, content: &[u8]) -> crate::error::Result<BlobId> {
            let id = BlobId(crate::object::sha256_hex(content));
            self.blobs
                .lock()
                .unwrap()
                .insert(id.0.clone(), content.to_vec());
            Ok(id)
        }

        async fn get_blob(&self, id: &BlobId) -> crate::error::Result<Vec<u8>> {
            self.get_blob_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.blobs
                .lock()
                .unwrap()
                .get(&id.0)
                .cloned()
                .ok_or_else(|| crate::error::NoaError::ObjectNotFound { id: id.0.clone() }.into())
        }

        async fn blob_len(&self, id: &BlobId) -> crate::error::Result<Option<usize>> {
            self.blobs
                .lock()
                .unwrap()
                .get(&id.0)
                .map(|content| content.len())
                .map(Some)
                .ok_or_else(|| crate::error::NoaError::ObjectNotFound { id: id.0.clone() }.into())
        }

        async fn has_blob(&self, id: &BlobId) -> crate::error::Result<bool> {
            Ok(self.blobs.lock().unwrap().contains_key(&id.0))
        }

        async fn put_tree(&self, _entries: &TreeEntries) -> crate::error::Result<TreeId> {
            anyhow::bail!("trees are not part of this test store")
        }

        async fn get_tree(&self, _id: &TreeId) -> crate::error::Result<TreeEntries> {
            anyhow::bail!("trees are not part of this test store")
        }

        async fn has_tree(&self, _id: &TreeId) -> crate::error::Result<bool> {
            anyhow::bail!("trees are not part of this test store")
        }
    }

    /// The cap is enforced on the stored length BEFORE the bytes are read:
    /// the oversize refusal never calls `get_blob`, and a blob exactly at the
    /// cap is read exactly once.
    #[tokio::test]
    async fn blob_get_refuses_oversize_before_reading_the_bytes() {
        let store = CountingStore::default();

        let over = vec![b'x'; MAX_RPC_BLOB_BYTES + 1];
        let over_hash = store.put_blob(&over).await.unwrap().0;
        let error = read_blob_capped(&store, &over_hash).await.unwrap_err();
        assert_eq!(error.code, error_codes::INVALID_PARAMS, "{error:?}");
        assert!(
            error.message.contains("1048576"),
            "refusal must name the cap: {}",
            error.message
        );
        assert_eq!(
            store.get_blob_calls(),
            0,
            "the oversize refusal read the bytes anyway"
        );

        let at_cap = vec![b'y'; MAX_RPC_BLOB_BYTES];
        let at_cap_hash = store.put_blob(&at_cap).await.unwrap().0;
        let data = read_blob_capped(&store, &at_cap_hash).await.unwrap();
        assert_eq!(data, at_cap);
        assert_eq!(store.get_blob_calls(), 1);

        // A missing blob 404s from the size probe, without a read.
        let missing = "0".repeat(64);
        let error = read_blob_capped(&store, &missing).await.unwrap_err();
        assert_eq!(
            error
                .data
                .as_ref()
                .and_then(|data| data["http_status"].as_u64()),
            Some(404),
            "{error:?}"
        );
        assert_eq!(store.get_blob_calls(), 1);
    }

    /// base: a.txt / b.txt / keep.txt; head: a.txt changed, b.txt deleted,
    /// c.txt added. The PR is `merged` and carries a real merge snapshot whose
    /// tree is the head tree: the landed result `diff.pr` must answer from
    /// instead of the live head tip.
    async fn diff_pr_fixture(state: &AppState) -> (u64, SnapshotId, SnapshotId, SnapshotId) {
        let base_tree = put_tree(
            state,
            vec![
                blob_entry("a.txt", "old-a"),
                blob_entry("b.txt", "gone-b"),
                blob_entry("keep.txt", "same"),
            ],
        )
        .await;
        let head_tree = put_tree(
            state,
            vec![
                blob_entry("a.txt", "new-a"),
                blob_entry("c.txt", "added-c"),
                blob_entry("keep.txt", "same"),
            ],
        )
        .await;
        let base_snap = put_snapshot(state, &base_tree, "master", 1000).await;
        let head_snap = put_snapshot(state, &head_tree, "feat-x", 2000).await;
        put_workspace(state, "master", &base_snap).await;
        put_workspace(state, "feat-x", &head_snap).await;
        let merge_snap = put_merge_snapshot(state, &head_tree, "master", &base_snap, 3000).await;
        let number = put_pr(state, &base_snap.0, "feat-x", "merged", Some(&merge_snap.0)).await;
        (number, base_snap, head_snap, merge_snap)
    }

    fn result_pairs(result: &JsonValue) -> Vec<(&str, &str)> {
        result["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| {
                (
                    file["path"].as_str().unwrap(),
                    file["kind"].as_str().unwrap(),
                )
            })
            .collect()
    }

    /// A merged PR answers the squash result -- `merge_snapshot` against its
    /// first parent -- and labels it. The answer must NOT drift when the head
    /// workspace advances after the merge.
    #[tokio::test]
    async fn diff_pr_answers_a_merged_pr_with_its_merge_snapshot() {
        let (_tmp, app, _reader, state) = fixture().await;
        let (number, base_snap, _head_snap, merge_snap) = diff_pr_fixture(&state).await;

        let (status, body) = post(
            &app,
            RPC_PATH,
            call("diff.pr", json!({ "number": number })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let result: JsonValue = body["result"].clone();
        assert_eq!(result["number"].as_u64(), Some(number));
        assert_eq!(result["source"], "merge-snapshot");
        assert_eq!(result["base"].as_str(), Some(base_snap.0.as_str()));
        assert_eq!(result["head"].as_str(), Some(merge_snap.0.as_str()));
        let merge = state
            .snapshot_store()
            .unwrap()
            .get(&merge_snap)
            .await
            .unwrap();
        assert_eq!(
            result["head_tree"].as_str(),
            Some(merge.tree_hash.as_str()),
            "the merged diff answers the merge snapshot's tree"
        );
        assert_eq!(
            result_pairs(&result),
            vec![
                ("a.txt", "modified"),
                ("b.txt", "deleted"),
                ("c.txt", "added"),
            ]
        );

        // The head workspace moves on (a later snapshot lands there); a merged
        // PR's diff is the frozen merge result and must not move with it.
        let later_tree = put_tree(&state, vec![blob_entry("later.txt", "later")]).await;
        let later_snap = put_snapshot(&state, &later_tree, "feat-x", 4000).await;
        put_workspace(&state, "feat-x", &later_snap).await;

        let (status, body) = post(
            &app,
            RPC_PATH,
            call("diff.pr", json!({ "number": number })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["result"], result,
            "a merged PR's diff drifted with the head workspace: {body}"
        );
    }

    /// An open PR answers the live pair: the pinned base snapshot against the
    /// head workspace's current tip, labelled `head-tip`.
    #[tokio::test]
    async fn diff_pr_answers_an_open_pr_with_the_head_tip() {
        let (_tmp, app, _reader, state) = fixture().await;
        let (_, base_snap, head_snap, _merge_snap) = diff_pr_fixture(&state).await;
        let open = put_pr(&state, &base_snap.0, "feat-x", "open", None).await;

        let (status, body) = post(
            &app,
            RPC_PATH,
            call("diff.pr", json!({ "number": open })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let result = &body["result"];
        assert_eq!(result["source"], "head-tip");
        assert_eq!(result["base"].as_str(), Some(base_snap.0.as_str()));
        assert_eq!(result["head"].as_str(), Some(head_snap.0.as_str()));
        let head = state
            .snapshot_store()
            .unwrap()
            .get(&head_snap)
            .await
            .unwrap();
        assert_eq!(
            result["head_tree"].as_str(),
            Some(head.tree_hash.as_str()),
            "the open diff answers the head tip's tree"
        );
        assert_eq!(
            result_pairs(result),
            vec![
                ("a.txt", "modified"),
                ("b.txt", "deleted"),
                ("c.txt", "added"),
            ]
        );
    }

    /// A merged PR whose merge snapshot is not on file falls back to the open
    /// pair -- and labels it, so the console can say why the diff is floating.
    #[tokio::test]
    async fn a_merged_pr_without_its_merge_snapshot_falls_back_to_the_head_tip() {
        let (_tmp, app, _reader, state) = fixture().await;
        let (_, base_snap, head_snap, _merge_snap) = diff_pr_fixture(&state).await;
        let dangling = put_pr(
            &state,
            &base_snap.0,
            "feat-x",
            "merged",
            Some("noa_merge_missing"),
        )
        .await;

        let (status, body) = post(
            &app,
            RPC_PATH,
            call("diff.pr", json!({ "number": dangling })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let result = &body["result"];
        assert_eq!(result["source"], "head-tip");
        assert_eq!(result["base"].as_str(), Some(base_snap.0.as_str()));
        assert_eq!(result["head"].as_str(), Some(head_snap.0.as_str()));
    }

    /// Every missing piece of a diff.pr fixture is named in the typed error,
    /// so the console can say WHAT it could not diff.
    #[tokio::test]
    async fn diff_pr_names_the_missing_workspace_or_snapshot() {
        let (_tmp, app, _reader, state) = fixture().await;
        let tree = put_tree(&state, vec![blob_entry("a.txt", "1")]).await;
        let base_snap = put_snapshot(&state, &tree, "master", 1000).await;
        put_workspace(&state, "master", &base_snap).await;

        let (status, body) = post(
            &app,
            RPC_PATH,
            call("diff.pr", json!({ "number": 999 })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS);
        assert_eq!(body["error"]["data"]["http_status"], 404);
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("pull request #999"),
            "{body}"
        );

        // Head workspace gone.
        let orphan = put_pr(&state, &base_snap.0, "gone-ws", "open", None).await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("diff.pr", json!({ "number": orphan })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS);
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("head workspace 'gone-ws'"),
            "{body}"
        );

        // Base snapshot gone (the head side is intact).
        put_workspace(&state, "feat-y", &base_snap).await;
        let stale = put_pr(&state, "noa_missing_base", "feat-y", "open", None).await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("diff.pr", json!({ "number": stale })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS);
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("noa_missing_base"),
            "{body}"
        );
    }

    #[tokio::test]
    async fn diff_snapshots_compares_any_two_and_404s_on_a_missing_side() {
        let (_tmp, app, _reader, state) = fixture().await;
        let (_, base_snap, head_snap, _merge_snap) = diff_pr_fixture(&state).await;

        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "diff.snapshots",
                json!({ "base": base_snap.0.clone(), "head": head_snap.0.clone() }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let files = body["result"]["files"].as_array().unwrap();
        assert_eq!(files.len(), 3);
        assert_eq!(files[0]["path"], "a.txt");
        assert_eq!(files[1]["path"], "b.txt");
        assert_eq!(files[2]["path"], "c.txt");

        // Same snapshot on both sides: no changes.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "diff.snapshots",
                json!({ "base": base_snap.0.clone(), "head": base_snap.0.clone() }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body["result"]["files"].as_array().unwrap().is_empty());

        // An unknown side names that side.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "diff.snapshots",
                json!({ "base": base_snap.0.clone(), "head": "noa_unknown" }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS);
        assert_eq!(body["error"]["data"]["http_status"], 404);
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("head snapshot"),
            "{body}"
        );
    }

    // --- diff.file ---

    /// One `diff.file` fixture. Base: `mod.txt` (3 lines), `far.txt` (12
    /// lines), `del.txt`, `bin.dat` (invalid UTF-8 and a NUL), `nul.txt`
    /// (valid UTF-8 with a NUL), `big.txt` (past the blob cap), `same.txt`,
    /// and `src/nested.txt`. Head: `mod.txt` with its middle line changed,
    /// `far.txt` with its first and last lines changed (two hunks, far
    /// apart), `del.txt` gone, `new.txt` added, `src/new-dir/deep.txt`
    /// added in a directory the base does not have, and the rest carried
    /// over.
    async fn diff_file_fixture(state: &AppState) -> (SnapshotId, SnapshotId) {
        let mod_old = put_blob(state, b"one\ntwo\nthree\n".to_vec()).await;
        let mod_new = put_blob(state, b"one\nTWO\nthree\n".to_vec()).await;
        let far_text = (1..=12).map(|n| format!("line{n}\n")).collect::<String>();
        let far_old = put_blob(
            state,
            far_text
                .replace("line1\n", "first\n")
                .replace("line12\n", "last\n")
                .into_bytes(),
        )
        .await;
        let far_new = put_blob(
            state,
            far_text
                .replace("line1\n", "FIRST\n")
                .replace("line12\n", "LAST\n")
                .into_bytes(),
        )
        .await;
        let del = put_blob(state, b"gone\n".to_vec()).await;
        let added = put_blob(state, b"fresh\nfile\n".to_vec()).await;
        let bin = put_blob(state, vec![0x89, 0x00, 0x50]).await;
        let nul = put_blob(state, b"hi\0there\n".to_vec()).await;
        let big = put_blob(state, vec![b'x'; MAX_RPC_BLOB_BYTES + 1]).await;
        let same = put_blob(state, b"same\n".to_vec()).await;
        let nested = put_blob(state, b"nested\n".to_vec()).await;
        let src_base = put_tree(state, vec![blob_entry("nested.txt", &nested)]).await;
        let new_dir = put_tree(state, vec![blob_entry("deep.txt", &added)]).await;
        let src_head = put_tree(
            state,
            vec![
                blob_entry("nested.txt", &nested),
                tree_entry("new-dir", &new_dir),
            ],
        )
        .await;
        let base_tree = put_tree(
            state,
            vec![
                blob_entry("mod.txt", &mod_old),
                blob_entry("far.txt", &far_old),
                blob_entry("del.txt", &del),
                blob_entry("bin.dat", &bin),
                blob_entry("nul.txt", &nul),
                blob_entry("big.txt", &big),
                blob_entry("same.txt", &same),
                tree_entry("src", &src_base),
            ],
        )
        .await;
        let head_tree = put_tree(
            state,
            vec![
                blob_entry("mod.txt", &mod_new),
                blob_entry("far.txt", &far_new),
                blob_entry("new.txt", &added),
                blob_entry("bin.dat", &bin),
                blob_entry("nul.txt", &nul),
                blob_entry("big.txt", &big),
                blob_entry("same.txt", &same),
                tree_entry("src", &src_head),
            ],
        )
        .await;
        let base = put_snapshot(state, &base_tree, "master", 1000).await;
        let head = put_snapshot(state, &head_tree, "feat-x", 2000).await;
        (base, head)
    }

    async fn diff_file_call(
        app: &Router,
        bearer: &str,
        base: &SnapshotId,
        head: &SnapshotId,
        path: &str,
    ) -> JsonValue {
        let (status, body) = post(
            app,
            RPC_PATH,
            call(
                "diff.file",
                json!({ "base": base.0, "head": head.0, "path": path }),
            ),
            Some(bearer),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "diff.file {path}: {body}");
        body
    }

    /// (old_start, old_lines, new_start, new_lines): the `@@` header.
    fn hunk_header(hunk: &JsonValue) -> (u64, u64, u64, u64) {
        (
            hunk["old_start"].as_u64().unwrap(),
            hunk["old_lines"].as_u64().unwrap(),
            hunk["new_start"].as_u64().unwrap(),
            hunk["new_lines"].as_u64().unwrap(),
        )
    }

    /// (kind, text) per line, terminators already dropped by the server.
    fn hunk_lines(hunk: &JsonValue) -> Vec<(&str, &str)> {
        hunk["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| {
                (
                    line["kind"].as_str().unwrap(),
                    line["text"].as_str().unwrap(),
                )
            })
            .collect()
    }

    /// A modified file answers one hunk with git-style `@@` numbers and its
    /// lines in file order: context, the deletion, the addition, context.
    /// An unchanged file answers no hunks and neither flag.
    #[tokio::test]
    async fn diff_file_answers_a_modified_file_with_numbered_hunks() {
        let (_tmp, app, _reader, state) = fixture().await;
        let (base, head) = diff_file_fixture(&state).await;

        let body = diff_file_call(&app, TOKEN, &base, &head, "mod.txt").await;
        let result = &body["result"];
        assert_eq!(result["path"], "mod.txt");
        assert_eq!(result["binary"], false);
        assert_eq!(result["truncated"], false);
        let hunks = result["hunks"].as_array().unwrap();
        assert_eq!(hunks.len(), 1, "{body}");
        assert_eq!(hunk_header(&hunks[0]), (1, 3, 1, 3));
        assert_eq!(
            hunk_lines(&hunks[0]),
            vec![
                ("context", "one"),
                ("deletion", "two"),
                ("addition", "TWO"),
                ("context", "three"),
            ]
        );

        let body = diff_file_call(&app, TOKEN, &base, &head, "same.txt").await;
        assert_eq!(body["result"]["hunks"].as_array().unwrap().len(), 0);
        assert_eq!(body["result"]["binary"], false);
        assert_eq!(body["result"]["truncated"], false);
    }

    /// Changes far apart are two hunks, each with its own `@@` range and
    /// three lines of context on the sides that have them.
    #[tokio::test]
    async fn diff_file_splits_far_apart_changes_into_two_hunks() {
        let (_tmp, app, _reader, state) = fixture().await;
        let (base, head) = diff_file_fixture(&state).await;

        let body = diff_file_call(&app, TOKEN, &base, &head, "far.txt").await;
        let hunks = body["result"]["hunks"].as_array().unwrap();
        assert_eq!(hunks.len(), 2, "{body}");
        // Lines 1-4: the change at 1 plus the three lines after it.
        assert_eq!(hunk_header(&hunks[0]), (1, 4, 1, 4));
        assert_eq!(
            hunk_lines(&hunks[0]),
            vec![
                ("deletion", "first"),
                ("addition", "FIRST"),
                ("context", "line2"),
                ("context", "line3"),
                ("context", "line4"),
            ]
        );
        // Lines 9-12: the three lines before the change at 12, then it.
        assert_eq!(hunk_header(&hunks[1]), (9, 4, 9, 4));
        assert_eq!(
            hunk_lines(&hunks[1]),
            vec![
                ("context", "line9"),
                ("context", "line10"),
                ("context", "line11"),
                ("deletion", "last"),
                ("addition", "LAST"),
            ]
        );
    }

    /// An added file is all additions against an empty base (old range
    /// empty, so `old_start` is 0); a deleted file is all deletions with
    /// an empty head range. A file added in a directory the base does not
    /// have is still an added file -- the missing DIRECTORY is an empty
    /// side, not a 404.
    #[tokio::test]
    async fn diff_file_answers_added_and_deleted_files_against_empty_text() {
        let (_tmp, app, _reader, state) = fixture().await;
        let (base, head) = diff_file_fixture(&state).await;

        let body = diff_file_call(&app, TOKEN, &base, &head, "new.txt").await;
        let hunks = body["result"]["hunks"].as_array().unwrap();
        assert_eq!(hunks.len(), 1, "{body}");
        assert_eq!(hunk_header(&hunks[0]), (0, 0, 1, 2));
        assert_eq!(
            hunk_lines(&hunks[0]),
            vec![("addition", "fresh"), ("addition", "file")]
        );

        let body = diff_file_call(&app, TOKEN, &base, &head, "del.txt").await;
        let hunks = body["result"]["hunks"].as_array().unwrap();
        assert_eq!(hunks.len(), 1, "{body}");
        assert_eq!(hunk_header(&hunks[0]), (1, 1, 0, 0));
        assert_eq!(hunk_lines(&hunks[0]), vec![("deletion", "gone")]);

        let body = diff_file_call(&app, TOKEN, &base, &head, "src/new-dir/deep.txt").await;
        let hunks = body["result"]["hunks"].as_array().unwrap();
        assert_eq!(hunks.len(), 1, "{body}");
        assert_eq!(hunk_header(&hunks[0]), (0, 0, 1, 2));
        assert!(hunk_lines(&hunks[0])
            .iter()
            .all(|(kind, _)| *kind == "addition"));
    }

    /// A path neither side holds is the typed 404 -- including a directory
    /// on both sides -- and an unknown snapshot is named like `diff.pr`
    /// names it. A path with a leading or empty segment is the 404 too
    /// (never a lenient read of the root's file), and a 1 MiB path does
    /// not come back: the 404 echoes at most 256 characters of it, plus a
    /// trailing ellipsis.
    #[tokio::test]
    async fn diff_file_404s_when_neither_side_has_the_file() {
        let (_tmp, app, _reader, state) = fixture().await;
        let (base, head) = diff_file_fixture(&state).await;

        for path in ["/mod.txt", "src//nested.txt", "/src/nested.txt"] {
            let body = diff_file_call(&app, TOKEN, &base, &head, path).await;
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{path}: {body}"
            );
            assert_eq!(body["error"]["data"]["http_status"], 404, "{path}: {body}");
            assert!(body.get("result").is_none(), "{path}: {body}");
        }
        let long_path = format!("/{}", "p".repeat(MAX_RPC_BLOB_BYTES));
        let body = diff_file_call(&app, TOKEN, &base, &head, &long_path).await;
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        let message = body["error"]["message"].as_str().unwrap_or_default();
        assert!(
            message.contains(&format!("/{}…", "p".repeat(MAX_ECHOED_PATH_CHARS - 1))),
            "{message}"
        );
        assert!(message.chars().count() < 512, "{message}");

        for path in ["nope.txt", "src", "src/absent/deep.txt", ""] {
            let body = diff_file_call(&app, TOKEN, &base, &head, path).await;
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{path}: {body}"
            );
            assert_eq!(body["error"]["data"]["http_status"], 404, "{path}: {body}");
            assert!(body.get("result").is_none(), "{path}: {body}");
        }
        let body = diff_file_call(&app, TOKEN, &base, &head, "nope.txt").await;
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("no file at 'nope.txt'"),
            "{body}"
        );

        let unknown = SnapshotId("noa_unknown_head".to_string());
        let body = diff_file_call(&app, TOKEN, &base, &unknown, "mod.txt").await;
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 404, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("head snapshot"),
            "{body}"
        );
    }

    /// A non-text file (invalid UTF-8, or a NUL in valid UTF-8) is `binary`;
    /// a blob past the lane's cap is `truncated`. Neither ever diffed a
    /// partial read: both answer no hunks with the other flag false.
    #[tokio::test]
    async fn diff_file_names_binary_and_truncated_instead_of_partial_hunks() {
        let (_tmp, app, _reader, state) = fixture().await;
        let (base, head) = diff_file_fixture(&state).await;

        for path in ["bin.dat", "nul.txt"] {
            let body = diff_file_call(&app, TOKEN, &base, &head, path).await;
            let result = &body["result"];
            assert_eq!(result["binary"], true, "{path}: {body}");
            assert_eq!(result["truncated"], false, "{path}: {body}");
            assert_eq!(
                result["hunks"].as_array().unwrap().len(),
                0,
                "{path}: {body}"
            );
        }

        let body = diff_file_call(&app, TOKEN, &base, &head, "big.txt").await;
        let result = &body["result"];
        assert_eq!(result["binary"], false, "{body}");
        assert_eq!(result["truncated"], true, "{body}");
        assert_eq!(result["hunks"].as_array().unwrap().len(), 0, "{body}");
    }

    /// Two texts that share almost no lines -- a regenerated or minified
    /// file -- answer in bounded time with the verdict, never a partial
    /// diff: 50 000 distinct lines per side run under the 500 ms deadline,
    /// and the coarse replacement `similar` falls back to on timeout is
    /// itself refused whole by the line cap. The optimal edit script at this
    /// size takes tens of seconds in a debug build, so answering in about
    /// the deadline plus scheduling (well under 2 s) is what shows the
    /// deadline is what stopped it.
    #[tokio::test]
    async fn diff_file_answers_a_whole_file_rewrite_in_bounded_time() {
        let (_tmp, app, _reader, state) = fixture().await;
        let lines = 50_000;
        let old_text = (0..lines).map(|n| format!("old-{n}\n")).collect::<String>();
        let new_text = (0..lines).map(|n| format!("new-{n}\n")).collect::<String>();
        assert!(old_text.len() < MAX_RPC_BLOB_BYTES && new_text.len() < MAX_RPC_BLOB_BYTES);
        let old = put_blob(&state, old_text.into_bytes()).await;
        let new = put_blob(&state, new_text.into_bytes()).await;
        let base_tree = put_tree(&state, vec![blob_entry("rewrite.txt", &old)]).await;
        let head_tree = put_tree(&state, vec![blob_entry("rewrite.txt", &new)]).await;
        let base = put_snapshot(&state, &base_tree, "master", 1000).await;
        let head = put_snapshot(&state, &head_tree, "feat", 2000).await;

        let started = Instant::now();
        let body = diff_file_call(&app, TOKEN, &base, &head, "rewrite.txt").await;
        let elapsed = started.elapsed();
        let result = &body["result"];
        assert_eq!(result["binary"], false, "{body}");
        assert_eq!(result["truncated"], true, "{body}");
        assert_eq!(result["hunks"].as_array().unwrap().len(), 0, "{body}");
        assert!(
            elapsed < Duration::from_secs(2),
            "the line diff must stop at its deadline, took {elapsed:?}"
        );
    }

    /// A line count is not a bound: a 60 000-line, 120 KB file with ONE
    /// changed line answers that one small hunk -- the cheap case the
    /// deadline-only bound protects -- and two equal sides, however long,
    /// answer `hunks: []` with both flags false.
    #[tokio::test]
    async fn diff_file_diffs_a_long_file_with_one_change_and_equal_sides_stay_empty() {
        let (_tmp, app, _reader, state) = fixture().await;
        let lines = 60_000;
        let old_text = "x\n".repeat(lines);
        let mut new_text = old_text.clone();
        // Change line 30 001 (each line is the two bytes `x\n`).
        new_text.replace_range(60_000..60_002, "y\n");
        assert_eq!(old_text.len(), 120_000);
        assert_eq!(new_text.len(), 120_000);
        let old = put_blob(&state, old_text.clone().into_bytes()).await;
        let new = put_blob(&state, new_text.into_bytes()).await;
        let base_tree = put_tree(&state, vec![blob_entry("long.txt", &old)]).await;
        let head_tree = put_tree(&state, vec![blob_entry("long.txt", &new)]).await;
        let base = put_snapshot(&state, &base_tree, "master", 1000).await;
        let head = put_snapshot(&state, &head_tree, "feat", 2000).await;

        let body = diff_file_call(&app, TOKEN, &base, &head, "long.txt").await;
        let result = &body["result"];
        assert_eq!(result["binary"], false, "{body}");
        assert_eq!(result["truncated"], false, "{body}");
        let hunks = result["hunks"].as_array().unwrap();
        assert_eq!(hunks.len(), 1, "{body}");
        assert_eq!(
            result["hunks"][0]["old_start"].as_u64(),
            Some(29_998),
            "the hunk's first context line is 3 above the change: {body}"
        );
        let kinds: Vec<&str> = hunks[0]["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line["kind"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            [
                "context", "context", "context", "deletion", "addition", "context", "context",
                "context"
            ],
            "{body}"
        );
        assert_eq!(hunks[0]["lines"][3]["text"], "x", "{body}");
        assert_eq!(hunks[0]["lines"][4]["text"], "y", "{body}");

        // The SAME blob on both sides: equal, whatever the line count.
        let equal_base_tree = put_tree(&state, vec![blob_entry("same-long.txt", &old)]).await;
        let equal_head_tree = put_tree(&state, vec![blob_entry("same-long.txt", &old)]).await;
        let equal_base = put_snapshot(&state, &equal_base_tree, "master", 3000).await;
        let equal_head = put_snapshot(&state, &equal_head_tree, "feat", 4000).await;
        let body = diff_file_call(&app, TOKEN, &equal_base, &equal_head, "same-long.txt").await;
        assert_eq!(body["result"]["binary"], false, "{body}");
        assert_eq!(body["result"]["truncated"], false, "{body}");
        assert_eq!(
            body["result"]["hunks"].as_array().unwrap().len(),
            0,
            "{body}"
        );
    }

    /// A gitlink is `binary`, never a 404 and never a one-sided text diff:
    /// the entry exists on that side, but its id is a commit, not a blob --
    /// so there is no text, and reporting the side as absent would show a
    /// submodule pointer as an added or deleted file.
    #[tokio::test]
    async fn diff_file_names_a_gitlink_binary_instead_of_404() {
        let (_tmp, app, _reader, state) = fixture().await;
        let gitlink = |name: &str, id: &str| TreeEntry {
            name: name.to_string(),
            kind: EntryKind::Gitlink,
            id: id.to_string(),
        };
        let old = put_blob(&state, b"one\n".to_vec()).await;
        let new = put_blob(&state, b"two\n".to_vec()).await;
        let base_tree = put_tree(
            &state,
            vec![
                blob_entry("mod.txt", &old),
                gitlink("vendor", "aaaaaaa1"),
                blob_entry("swap.txt", &old),
                gitlink("back.txt", "aaaaaaa2"),
            ],
        )
        .await;
        let head_tree = put_tree(
            &state,
            vec![
                blob_entry("mod.txt", &new),
                gitlink("vendor", "bbbbbbb1"),
                gitlink("swap.txt", "bbbbbbb2"),
                blob_entry("back.txt", &new),
            ],
        )
        .await;
        let base = put_snapshot(&state, &base_tree, "master", 1000).await;
        let head = put_snapshot(&state, &head_tree, "feat", 2000).await;

        for path in ["vendor", "swap.txt", "back.txt"] {
            let body = diff_file_call(&app, TOKEN, &base, &head, path).await;
            let result = &body["result"];
            assert_eq!(result["path"], path, "{path}: {body}");
            assert_eq!(result["binary"], true, "{path}: {body}");
            assert_eq!(result["truncated"], false, "{path}: {body}");
            assert_eq!(
                result["hunks"].as_array().unwrap().len(),
                0,
                "{path}: {body}"
            );
        }
    }

    /// A tree id the store does not hold stays the typed 404 on the
    /// `diff.file` lane -- for the snapshot's ROOT tree and for a tree an
    /// entry in it names. Reading either as an absent side would turn the
    /// file into a one-sided all-additions or all-deletions diff.
    #[tokio::test]
    async fn diff_file_404s_on_a_dangling_tree() {
        let (_tmp, app, _reader, state) = fixture().await;
        let old = put_blob(&state, b"one\n".to_vec()).await;
        let new = put_blob(&state, b"two\n".to_vec()).await;
        let nested = put_tree(&state, vec![blob_entry("nested.txt", &new)]).await;
        let base_tree = put_tree(
            &state,
            vec![
                blob_entry("mod.txt", &old),
                tree_entry("src", "noa_tree_ghost"),
            ],
        )
        .await;
        let head_tree = put_tree(
            &state,
            vec![blob_entry("mod.txt", &new), tree_entry("src", &nested)],
        )
        .await;
        let base = put_snapshot(&state, &base_tree, "master", 1000).await;
        let head = put_snapshot(&state, &head_tree, "feat", 2000).await;
        // The head snapshot's own root tree is not in the store.
        let ghost = put_snapshot(&state, "noa_tree_ghost", "ghost", 3000).await;

        for (label, from, to, path) in [
            ("dangling root", &base, &ghost, "mod.txt"),
            ("dangling nested", &base, &head, "src/nested.txt"),
        ] {
            let body = diff_file_call(&app, TOKEN, from, to, path).await;
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{label}: {body}"
            );
            assert_eq!(body["error"]["data"]["http_status"], 404, "{label}: {body}");
            assert!(body.get("result").is_none(), "{label}: {body}");
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("noa_tree_ghost"),
                "{label}: {body}"
            );
        }

        // The dangling-nested message echoes the walked PREFIX, and that is
        // caller-derived: a directory name past the cap must come back
        // capped (256 chars plus an ellipsis), never in full.
        let long_dir = format!("d{}", "p".repeat(MAX_ECHOED_PATH_CHARS * 4));
        let long_base_tree = put_tree(
            &state,
            vec![
                blob_entry("mod.txt", &old),
                tree_entry(&long_dir, "noa_tree_ghost"),
            ],
        )
        .await;
        let long_base = put_snapshot(&state, &long_base_tree, "master", 5000).await;
        let long_path = format!("{long_dir}/nested.txt");
        let body = diff_file_call(&app, TOKEN, &long_base, &head, &long_path).await;
        assert_eq!(
            body["error"]["data"]["http_status"], 404,
            "dangling long prefix: {body}"
        );
        let message = body["error"]["message"].as_str().unwrap_or_default();
        assert!(
            message.contains(&format!("d{}…", "p".repeat(MAX_ECHOED_PATH_CHARS - 1))),
            "the prefix must be echoed capped: {message}"
        );
        assert!(message.chars().count() < 512, "{message}");
    }

    /// A reader may read a diff: the guard passes it, so the answer is the
    /// resolver's own.
    #[tokio::test]
    async fn diff_file_is_read_capability() {
        let (_tmp, app, reader, state) = fixture().await;
        let (base, head) = diff_file_fixture(&state).await;
        let body = diff_file_call(&app, &reader, &base, &head, "mod.txt").await;
        assert_eq!(
            body["result"]["hunks"].as_array().unwrap().len(),
            1,
            "{body}"
        );
    }

    /// The caps are verdicts: a diff with 400 hunks is whole, one more
    /// hunk answers NO hunks and says `truncated`; one hunk over the line
    /// budget is refused the same way; a diff within both budgets is
    /// whole. Terminators (LF, CRLF, a lone CR, none at EOF) never reach
    /// the wire.
    #[test]
    fn line_hunks_caps_whole_hunks_and_lines() {
        // Changes 8 lines apart: 3 + 3 lines of context never bridge an
        // 8-line gap, so each change is its own hunk.
        let spaced = |changes: usize, changed: &str| {
            let mut text = String::new();
            for _ in 0..changes {
                for line in ["p", "q", "r", "s", "t", "u", "v"] {
                    text.push_str(line);
                    text.push('\n');
                }
                text.push_str(changed);
                text.push('\n');
            }
            text
        };
        // Exactly at the hunk cap: 400 hunks, whole and not truncated.
        let (hunks, truncated) = line_hunks(
            &spaced(MAX_DIFF_FILE_HUNKS, "old"),
            &spaced(MAX_DIFF_FILE_HUNKS, "new"),
        );
        assert_eq!(hunks.len(), MAX_DIFF_FILE_HUNKS);
        assert!(!truncated);
        // The first change is at line 8, with three lines of context on
        // each side: the hunk spans lines 5-11.
        assert_eq!(hunks[0].old_start, 5);
        assert_eq!(hunks[0].old_lines, 7);
        // Every hunk is whole: three context lines, the deletion, the
        // addition, three context lines -- and the LAST one has no trailing
        // context (the file ends at its change).
        assert_eq!(hunks[0].lines.len(), 8);
        assert_eq!(hunks[0].lines[3].kind, DiffLineKind::Deletion);
        assert_eq!(hunks[0].lines[4].kind, DiffLineKind::Addition);
        assert_eq!(hunks[MAX_DIFF_FILE_HUNKS - 1].lines.len(), 5);
        assert_eq!(
            hunks[MAX_DIFF_FILE_HUNKS - 1].lines[4].kind,
            DiffLineKind::Addition
        );

        // One hunk past the cap: the verdict, no hunks at all.
        let (hunks, truncated) = line_hunks(
            &spaced(MAX_DIFF_FILE_HUNKS + 1, "old"),
            &spaced(MAX_DIFF_FILE_HUNKS + 1, "new"),
        );
        assert!(hunks.is_empty());
        assert!(truncated);

        // Exactly at the line budget fits (20 000 insertions = 20 000 lines),
        // one over does not. Insert-all is a cheap O(lines) answer -- no
        // Myers search, no deadline in play -- so this boundary measures the
        // cap itself rather than a timeout's coarse output.
        let (hunks, truncated) = line_hunks("", &"x\n".repeat(MAX_DIFF_FILE_LINES));
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].lines.len(), MAX_DIFF_FILE_LINES);
        assert!(!truncated);
        let (hunks, truncated) = line_hunks("", &"x\n".repeat(MAX_DIFF_FILE_LINES + 1));
        assert!(hunks.is_empty());
        assert!(truncated);

        // Terminators and the empty sides.
        let (hunks, truncated) = line_hunks("", "x\ny\n");
        assert!(!truncated);
        assert_eq!(
            (
                hunks[0].old_start,
                hunks[0].old_lines,
                hunks[0].new_start,
                hunks[0].new_lines
            ),
            (0, 0, 1, 2)
        );
        let (hunks, _) = line_hunks("x\n", "");
        assert_eq!(
            (
                hunks[0].old_start,
                hunks[0].old_lines,
                hunks[0].new_start,
                hunks[0].new_lines
            ),
            (1, 1, 0, 0)
        );
        let (hunks, _) = line_hunks("a\r\nb\r\n", "a\r\nB\r\n");
        assert_eq!(hunks[0].lines[0].text, "a");
        assert_eq!(hunks[0].lines[1].text, "b");
        assert_eq!(hunks[0].lines[2].text, "B");
        // A lone CR ends a line too.
        let (hunks, _) = line_hunks("a\rb\r", "a\rB\r");
        assert_eq!(hunks.len(), 1);
        assert_eq!(
            hunks[0]
                .lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "B"]
        );
        let (hunks, _) = line_hunks("a\nb", "a\nB");
        assert_eq!(hunks[0].lines[2].text, "B");
        let (hunks, truncated) = line_hunks("same\n", "same\n");
        assert!(hunks.is_empty());
        assert!(!truncated);
    }

    /// The line count is not a bound: a 60 000-line side with one changed
    /// line is one small hunk (the deadline, not the line count, bounds the
    /// work), and two equal long sides are empty and NOT truncated.
    #[test]
    fn line_hunks_answers_a_long_file_and_equal_sides_without_a_line_cap() {
        let text = "x\n".repeat(60_000);
        let mut changed = text.clone();
        changed.replace_range(60_000..60_002, "y\n");
        let (hunks, truncated) = line_hunks(&text, &changed);
        assert!(!truncated);
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].old_start, 29_998);
        assert_eq!(
            hunks[0]
                .lines
                .iter()
                .map(|line| (line.kind, line.text.as_str()))
                .collect::<Vec<_>>(),
            [
                (DiffLineKind::Context, "x"),
                (DiffLineKind::Context, "x"),
                (DiffLineKind::Context, "x"),
                (DiffLineKind::Deletion, "x"),
                (DiffLineKind::Addition, "y"),
                (DiffLineKind::Context, "x"),
                (DiffLineKind::Context, "x"),
                (DiffLineKind::Context, "x"),
            ]
        );

        let (hunks, truncated) = line_hunks(&text, &text);
        assert!(hunks.is_empty());
        assert!(!truncated, "two equal sides never truncate on line count");
    }

    /// A line diff that does not finish before its deadline is the verdict,
    /// never the coarse replacement `similar` falls back to: an already
    /// expired deadline answers no hunks even for a rewrite whose coarse
    /// form (2 000 deletions + 2 000 additions, one hunk) would FIT both
    /// caps -- so only the deadline check can be what refused it.
    #[test]
    fn line_hunks_reports_a_missed_deadline_as_the_verdict() {
        let old = "a\n".repeat(2_000);
        let new = "b\n".repeat(2_000);
        let started = Instant::now();
        let (hunks, truncated) =
            line_hunks_with_deadline(&old, &new, Instant::now() - Duration::from_secs(1));
        assert!(hunks.is_empty());
        assert!(truncated);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "an expired deadline must not wait it out, took {:?}",
            started.elapsed()
        );
    }

    /// A full lane is a verdict, not a hang and not a panic: with no permit
    /// available for the whole wait, the call still answers `truncated`
    /// with no hunks -- the same answer an oversize diff gives, so the
    /// console degrades quietly.
    #[tokio::test]
    async fn line_diff_answers_the_verdict_when_the_lane_stays_full() {
        let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
        let started = Instant::now();
        let result = line_diff(
            &slots,
            Duration::from_millis(20),
            "src/a.txt".to_owned(),
            b"one\n".to_vec(),
            b"two\n".to_vec(),
        )
        .await
        .expect("a full lane is not an error");
        assert!(result.truncated);
        assert!(!result.binary);
        assert!(result.hunks.is_empty());
        assert!(
            started.elapsed() < DIFF_FILE_SLOT_WAIT,
            "the wait is bounded by the given timeout, took {:?}",
            started.elapsed()
        );
    }

    /// Equal bytes never touch the lane and never reach the deadline: the
    /// answer is `hunks: []` with both flags false even when every slot is
    /// busy -- which is what makes the equal-sides claim true under load.
    #[tokio::test]
    async fn equal_byte_sides_answer_before_the_lane_and_the_deadline() {
        let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
        let same = b"same line
"
        .to_vec();
        let started = Instant::now();
        let result = line_diff(
            &slots,
            Duration::from_secs(30),
            "src/a.txt".to_owned(),
            same.clone(),
            same,
        )
        .await
        .expect("equal sides are not an error");
        assert!(!result.truncated);
        assert!(!result.binary);
        assert!(result.hunks.is_empty());
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// A 404 echoes at most [MAX_ECHOED_PATH_CHARS] characters of a path,
    /// cut on a character boundary, plus an ellipsis when it was cut.
    #[test]
    fn echo_path_caps_a_path_at_256_characters_plus_an_ellipsis() {
        assert_eq!(echo_path("src/a.ts"), "src/a.ts");
        let exact: String = "é".repeat(MAX_ECHOED_PATH_CHARS);
        assert_eq!(echo_path(&exact), exact);
        let over = format!("{exact}x");
        let echoed = echo_path(&over);
        assert_eq!(echoed, format!("{exact}…"));
        assert_eq!(echoed.chars().count(), MAX_ECHOED_PATH_CHARS + 1);
    }

    #[test]
    fn split_path_keeps_the_root_as_the_parent_of_a_bare_name() {
        assert_eq!(split_path("a.txt"), ("", "a.txt"));
        assert_eq!(split_path("src/a.ts"), ("src", "a.ts"));
        assert_eq!(split_path("src/deep/a.ts"), ("src/deep", "a.ts"));
        assert_eq!(split_path(""), ("", ""));
        assert_eq!(split_path("src/"), ("src", ""));
    }

    /// All seven browse methods, the two repo-ref reads and the five review
    /// reads are Read: a reader token reaches the handler (the fixture ids
    /// are absent on purpose, so the answer must be the handler's typed
    /// 404/result, never the guard's AUTH_ERROR).
    #[tokio::test]
    async fn every_browse_method_is_read_capability() {
        let (_tmp, app, reader) = service().await;
        let missing_hash = "0".repeat(64);
        let calls = [
            ("me", json!({})),
            ("snapshots.get", json!({ "id": "noa_missing" })),
            ("tree.list", json!({ "hash": missing_hash.clone() })),
            ("blob.get", json!({ "hash": missing_hash.clone() })),
            ("diff.pr", json!({ "number": 999 })),
            (
                "diff.snapshots",
                json!({ "base": "noa_a", "head": "noa_b" }),
            ),
            (
                "diff.file",
                json!({ "base": "noa_a", "head": "noa_b", "path": "a.txt" }),
            ),
            ("prs.comments.list", json!({ "number": 999 })),
            ("prs.reviews.list", json!({ "number": 999 })),
            ("prs.review.summary", json!({ "number": 999 })),
            ("prs.threads.list", json!({ "number": 999 })),
            ("prs.mergeStatus", json!({ "number": 999 })),
            ("prs.labels.list", json!({ "number": 999 })),
            ("repos.refs.list", json!({ "repo": "missing-repo" })),
            ("repos.commits", json!({ "repo": "missing-repo" })),
        ];
        for (method, params) in calls {
            let (status, body) = post(&app, RPC_PATH, call(method, params), Some(&reader)).await;
            assert_eq!(status, StatusCode::OK, "{method}: {body}");
            assert_ne!(
                body["error"]["code"],
                error_codes::AUTH_ERROR,
                "{method} refused a reader: {body}"
            );
            if method == "me" {
                assert_eq!(body["result"]["role"], "reader", "{method}: {body}");
            } else {
                assert_eq!(
                    body["error"]["code"],
                    error_codes::INVALID_PARAMS,
                    "{method}: {body}"
                );
                assert_eq!(
                    body["error"]["data"]["http_status"], 404,
                    "{method}: {body}"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_reader_is_refused_a_write_method_by_the_guard() {
        let (_tmp, app, reader) = service().await;
        // The reader can read...
        let (status, body) = post(&app, RPC_PATH, call("prs.list", json!({})), Some(&reader)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["result"].is_array(), "reader prs.list: {body}");
        // ...but a write is refused with the fleet auth error, before the
        // handler is reached.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("repos.register", json!({"name": "viewer-repo"})),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["error"]["code"],
            error_codes::AUTH_ERROR,
            "guard: {body}"
        );
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("lacks"),
            "message: {body}"
        );
    }

    #[tokio::test]
    async fn an_unknown_method_is_minus_32601() {
        let (_tmp, app, _reader) = service().await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("noa.does.not.exist", json!({})),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["error"]["code"], error_codes::METHOD_NOT_FOUND);
    }

    #[tokio::test]
    async fn health_and_rpc_sit_outside_the_bearer_middleware() {
        let (_tmp, app, _reader) = service().await;
        // The probe answers without a credential (load balancers have none)...
        assert_eq!(get(&app, "/api/health").await, StatusCode::OK);
        // ...while the REST surface behind the middleware still demands one.
        assert_eq!(get(&app, "/api/v1/prs").await, StatusCode::UNAUTHORIZED);
        // The RPC lane does the same, gated by its own auth hook.
        let (status, _body) = post(&app, RPC_PATH, call("prs.list", json!({})), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn the_capability_table_covers_every_method_and_fails_closed() {
        // No duplicate names: a duplicate would silently shadow a capability.
        let mut names: Vec<&str> = METHOD_TABLE.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        let unique = names.len();
        names.dedup();
        assert_eq!(names.len(), unique, "duplicate method in METHOD_TABLE");
        // The one method with a documented blast radius stays out.
        assert!(!names.contains(&"github.token"));
        // Unknown names -- including the framework's own built-ins -- require
        // the most restricted capability.
        for method in ["op.status", "event.subscribe", "prs.lete", ""] {
            assert_eq!(required_capability(method), Capability::Admin, "{method}");
        }
        assert_eq!(required_capability("prs.list"), Capability::Read);
        assert_eq!(required_capability("prs.create"), Capability::Write);
        assert_eq!(required_capability("users.list"), Capability::Admin);
        // The account writes are admin-only too: a rotation mints a live
        // credential and the delete cascades, so neither is a write-tier
        // method an operator could reach.
        assert_eq!(required_capability("users.create"), Capability::Admin);
        assert_eq!(required_capability("users.delete"), Capability::Admin);
        // Mirror job management (slice 7b): the upsert and manual run are
        // writes an operator reaches; the delete is Admin like the
        // destructive REST route it replays.
        assert_eq!(required_capability("mirror.jobs.upsert"), Capability::Write);
        assert_eq!(required_capability("mirror.run"), Capability::Write);
        assert_eq!(required_capability("mirror.jobs.delete"), Capability::Admin);
        // The snapshot export (slice 7j) is the write twin of the REST
        // export route: an operator reaches it, a reader is refused.
        assert_eq!(required_capability("snapshots.export"), Capability::Write);
        // The repository catalogue delete (slice 7f) is Admin too, like the
        // destructive REST route it replays.
        assert_eq!(required_capability("repos.delete"), Capability::Admin);
        // The backup export (slice 7g) is Admin too: it writes to a path on
        // the server's filesystem, the REST route's blast radius.
        assert_eq!(required_capability("admin.export"), Capability::Admin);
        // The browse/diff group is part of the read surface: a reader may
        // browse and diff, which is the whole point of the console's read side.
        for method in [
            "me",
            "snapshots.get",
            "tree.list",
            "blob.get",
            "diff.pr",
            "diff.snapshots",
            "diff.file",
            "prs.comments.list",
            "prs.reviews.list",
            "prs.review.summary",
            "prs.threads.list",
            "prs.threads.get",
            "prs.mergeStatus",
            "labels.list",
            "prs.labels.list",
            "prs.labels.bulk",
            "milestones.list",
            "prs.milestone.bulk",
            "prs.assignee.bulk",
            "prs.reviewers.bulk",
            "issues.list",
            "issues.get",
            "repos.refs.list",
            "repos.commits",
            "search.query",
            "activity.events",
            "refs.resolve",
        ] {
            assert_eq!(required_capability(method), Capability::Read, "{method}");
        }
        // The review lane: reading the model is part of the read surface;
        // posting a comment or a verdict is a write (operator or admin).
        for method in [
            "prs.comments.create",
            "prs.review.submit",
            "prs.threads.create",
            "prs.threads.reply",
            "prs.threads.resolve",
            "labels.create",
            "labels.delete",
            "prs.labels.set",
            "milestones.create",
            "milestones.update",
            "milestones.delete",
            "prs.milestone.set",
            "prs.assignee.set",
            "prs.reviewers.set",
            "prs.update",
            "issues.create",
            "issues.update",
            "issues.close",
            "issues.reopen",
            "issues.comments.create",
            "issues.labels.set",
            "mirror.jobs.upsert",
            "mirror.run",
            "snapshots.export",
        ] {
            assert_eq!(required_capability(method), Capability::Write, "{method}");
        }
    }

    /// A caller cannot widen its budget by rotating proxy headers: the key
    /// is the peer address the server observed, exactly as the REST lane
    /// derives it, so both requests below land in ONE bucket.
    #[tokio::test]
    async fn rotating_proxy_headers_do_not_mint_fresh_rate_budgets() {
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("rpc.redb"))
                .unwrap(),
        );
        let state = AppState::new(db)
            .with_api_token(TOKEN.to_string())
            .with_rate_limit(1, 60);
        let (app, _mount) = router_with_rpc(state).unwrap();
        let peer = SocketAddr::from(([127, 0, 0, 1], 40000));
        let send = |forwarded: &'static str| {
            let mut builder = HttpRequest::builder()
                .method("POST")
                .uri(RPC_PATH)
                .header("content-type", "application/json")
                .header("x-forwarded-for", forwarded)
                .header("authorization", format!("Bearer {TOKEN}"));
            builder = builder.extension(ConnectInfo(peer));
            builder
        };
        let first = app
            .clone()
            .oneshot(
                send("203.0.113.1")
                    .body(Body::from(call("system.health", json!({}))))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        let second = app
            .clone()
            .oneshot(
                send("203.0.113.2")
                    .body(Body::from(call("system.health", json!({}))))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(second.status(), StatusCode::TOO_MANY_REQUESTS);
        let bytes = axum::body::to_bytes(second.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: JsonValue = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            body["error"]["code"],
            plana_rpc_server::ext_error_codes::SERVICE_BUSY
        );
    }

    /// A handler that rejects at the extractor level (400 from a bad limit)
    /// must surface as a TYPED RPC error carrying the HTTP status — never as
    /// a fabricated success.
    #[tokio::test]
    async fn a_replayed_extractor_error_is_a_typed_rpc_error() {
        let (_tmp, app, _reader) = service().await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("snapshots.list", json!({ "limit": 0 })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS);
        assert_eq!(body["error"]["data"]["http_status"], 400);
        assert!(body.get("result").is_none());
    }

    /// The table is not just "some" methods: it is exactly the console's
    /// surface, by name, so dropping one (fail-closed to admin) is caught.
    #[test]
    fn the_table_names_exactly_the_console_surface() {
        let mut names: Vec<&str> = METHOD_TABLE.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        let mut expected = [
            "system.health",
            "repos.list",
            "repos.get",
            "repos.register",
            "repos.delete",
            "prs.list",
            "prs.get",
            "prs.create",
            "prs.merge",
            "prs.close",
            "snapshots.list",
            "workspaces.list",
            "users.list",
            "users.create",
            "users.delete",
            "runs.list",
            "mirror.jobs.list",
            "mirror.jobs.upsert",
            "mirror.jobs.delete",
            "mirror.run",
            "snapshots.export",
            "github.config",
            "github.installations",
            "me",
            "snapshots.get",
            "tree.list",
            "blob.get",
            "diff.pr",
            "diff.snapshots",
            "diff.file",
            "prs.comments.list",
            "prs.comments.create",
            "prs.reviews.list",
            "prs.review.submit",
            "prs.review.summary",
            "prs.threads.list",
            "prs.threads.get",
            "prs.threads.create",
            "prs.threads.reply",
            "prs.threads.resolve",
            "prs.mergeStatus",
            "labels.list",
            "labels.create",
            "labels.delete",
            "prs.labels.list",
            "prs.labels.bulk",
            "prs.labels.set",
            "milestones.list",
            "milestones.create",
            "milestones.update",
            "milestones.delete",
            "prs.milestone.set",
            "prs.milestone.bulk",
            "prs.assignee.set",
            "prs.reviewers.set",
            "prs.assignee.bulk",
            "prs.reviewers.bulk",
            "prs.update",
            "issues.list",
            "issues.get",
            "issues.create",
            "issues.update",
            "issues.close",
            "issues.reopen",
            "issues.comments.create",
            "issues.labels.set",
            "search.query",
            "repos.refs.list",
            "repos.commits",
            "activity.events",
            "admin.export",
            "refs.resolve",
        ];
        expected.sort_unstable();
        assert_eq!(names, expected);
    }

    /// The console's GitHub bridge page reads the installation list over
    /// RPC; a server without a broker must hear the handler's own 503 as a
    /// typed error carrying the status, never as a success or a transport
    /// failure.
    #[tokio::test]
    async fn github_installations_without_a_bridge_is_a_typed_503() {
        let (_tmp, app, reader) = service().await;
        // Read capability: a reader reaches the handler (the REST lane lets
        // any authenticated identity list installations too).
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("github.installations", json!({})),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["error"]["code"], error_codes::INTERNAL_ERROR);
        assert_eq!(body["error"]["data"]["http_status"], 503);
        assert!(body.get("result").is_none());
    }

    // --- review: comments, verdicts and the summary ---

    /// The same fixture plus an OPERATOR credential: the writer role the
    /// review lane admits beside the bootstrap admin.
    async fn fixture_with_operator() -> (tempfile::TempDir, Router, String, String, AppState) {
        let (tmp, app, reader, state) = fixture().await;
        let (_entry, operator) = state
            .user_registry
            .create("op", "operator", None)
            .await
            .unwrap();
        (tmp, app, reader, operator, state)
    }

    /// One open PR over a single-tree topology, ready for comments.
    async fn seed_reviewable_pr(state: &AppState) -> u64 {
        let tree = put_tree(state, vec![blob_entry("a.txt", "111")]).await;
        let snap = put_snapshot(state, &tree, "master", 1000).await;
        put_workspace(state, "master", &snap).await;
        put_workspace(state, "feat-x", &snap).await;
        put_pr(state, &snap.0, "feat-x", "open", None).await
    }

    async fn read_summary(app: &Router, token: &str, number: u64) -> JsonValue {
        let (status, body) = post(
            app,
            RPC_PATH,
            call("prs.review.summary", json!({ "number": number })),
            Some(token),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["result"].clone()
    }

    /// A reader reads the whole model and the guard refuses both writes; an
    /// operator comments and reviews under the CONNECTION identity (never
    /// the token); a second verdict by the same reviewer replaces the first.
    #[tokio::test]
    async fn a_reader_reads_the_review_model_and_the_guard_refuses_its_writes() {
        let (_tmp, app, reader, operator, state) = fixture_with_operator().await;
        let number = seed_reviewable_pr(&state).await;

        for (method, params) in [
            (
                "prs.comments.create",
                json!({ "number": number, "body": "hi" }),
            ),
            (
                "prs.review.submit",
                json!({ "number": number, "verdict": "approved" }),
            ),
            (
                "prs.threads.create",
                json!({ "number": number, "body": "hi" }),
            ),
            (
                "prs.threads.reply",
                json!({ "number": number, "thread": 1, "body": "hi" }),
            ),
            (
                "prs.threads.resolve",
                json!({ "number": number, "thread": 1, "resolved": true }),
            ),
        ] {
            let (status, body) = post(&app, RPC_PATH, call(method, params), Some(&reader)).await;
            assert_eq!(status, StatusCode::OK, "{method}: {body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::AUTH_ERROR,
                "{method}: {body}"
            );
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("lacks 'write'"),
                "{body}"
            );
        }

        // Nothing was written, and the three reads answer the reader.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.comments.list", json!({ "number": number })),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["comments"].as_array().unwrap().len(), 0);
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.reviews.list", json!({ "number": number })),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["reviews"].as_array().unwrap().len(), 0);
        let summary = read_summary(&app, &reader, number).await;
        assert_eq!(summary["approvals"], 0);
        assert_eq!(summary["changes_requested"], 0);
        // No policy on the head: the requirement is the default, no gate.
        assert_eq!(summary["required"], 0);
        assert_eq!(summary["can_merge"], true);
        assert_eq!(summary["blocking"].as_array().unwrap().len(), 0);

        // The thread list is a read too: a reader sees the head tree and an
        // empty thread list (no write above reached a handler).
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.threads.list", json!({ "number": number })),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["threads"], json!([]), "{body}");
        assert!(body["result"]["head_tree"].is_string(), "{body}");

        // An operator comments: the record carries the identity's name, the
        // body is trimmed, and the token never rides along.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.comments.create",
                json!({ "number": number, "body": "  looks good  " }),
            ),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["seq"], 1);
        assert_eq!(body["result"]["author"], "op");
        assert_eq!(body["result"]["body"], "looks good");
        assert!(body["result"]["created_us"].as_u64().is_some());
        assert!(
            !body.to_string().contains(&operator),
            "token echoed: {body}"
        );

        // The admin comments too: the sequence grows, oldest first.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.comments.create",
                json!({ "number": number, "body": "second" }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["seq"], 2);
        assert_eq!(body["result"]["author"], "bootstrap");
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.comments.list", json!({ "number": number })),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let comments = body["result"]["comments"].as_array().unwrap();
        let seqs: Vec<u64> = comments
            .iter()
            .map(|c| c["seq"].as_u64().unwrap())
            .collect();
        assert_eq!(seqs, [1, 2]);

        // An operator reviews; a second verdict replaces the first.
        for verdict in ["approved", "changes_requested"] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call(
                    "prs.review.submit",
                    json!({ "number": number, "verdict": verdict }),
                ),
                Some(&operator),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["result"]["author"], "op");
            assert_eq!(body["result"]["verdict"], verdict);
        }
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.reviews.list", json!({ "number": number })),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let reviews = body["result"]["reviews"].as_array().unwrap();
        assert_eq!(reviews.len(), 1, "one row per reviewer: {body}");
        assert_eq!(reviews[0]["verdict"], "changes_requested");

        // The summary follows the latest verdicts.
        let summary = read_summary(&app, &reader, number).await;
        assert_eq!(summary["changes_requested"], 1);
        assert_eq!(summary["approvals"], 0);
        assert_eq!(summary["can_merge"], true, "required 0 is no gate");
    }

    /// An unknown ticket is a typed 404 on all six; the body and verdict
    /// are validated at the lane (empty, over the cap, a verdict it cannot
    /// name) and nothing invalid is ever stored.
    #[tokio::test]
    async fn review_params_are_validated_at_the_lane() {
        let (_tmp, app, _reader, state) = fixture().await;
        let number = seed_reviewable_pr(&state).await;

        for (method, params) in [
            ("prs.comments.list", json!({ "number": 999 })),
            ("prs.comments.create", json!({ "number": 999, "body": "x" })),
            ("prs.reviews.list", json!({ "number": 999 })),
            (
                "prs.review.submit",
                json!({ "number": 999, "verdict": "approved" }),
            ),
            ("prs.review.summary", json!({ "number": 999 })),
            ("prs.threads.list", json!({ "number": 999 })),
            ("prs.threads.get", json!({ "number": 999, "thread": 1 })),
            ("prs.threads.create", json!({ "number": 999, "body": "x" })),
            (
                "prs.threads.reply",
                json!({ "number": 999, "thread": 1, "body": "x" }),
            ),
            (
                "prs.threads.resolve",
                json!({ "number": 999, "thread": 1, "resolved": true }),
            ),
            ("prs.mergeStatus", json!({ "number": 999 })),
        ] {
            let (status, body) = post(&app, RPC_PATH, call(method, params), Some(TOKEN)).await;
            assert_eq!(status, StatusCode::OK, "{method}: {body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{method}: {body}"
            );
            assert_eq!(body["error"]["data"]["http_status"], 404, "{method}");
            assert!(body.get("result").is_none(), "{method}: {body}");
        }

        // Empty and whitespace-only bodies are refused.
        for text in ["", "   \n\t"] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call(
                    "prs.comments.create",
                    json!({ "number": number, "body": text }),
                ),
                Some(TOKEN),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        }

        // Over the cap: refused, naming the limit.
        let over = "x".repeat(MAX_COMMENT_BYTES + 1);
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.comments.create",
                json!({ "number": number, "body": over }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("16384"),
            "{body}"
        );
        // Exactly at the cap: stored whole.
        let at_cap = "y".repeat(MAX_COMMENT_BYTES);
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.comments.create",
                json!({ "number": number, "body": at_cap }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["result"]["body"].as_str().unwrap().len(),
            MAX_COMMENT_BYTES
        );

        // A verdict outside the two spellings is a params error; a body
        // that is not a string is too.
        for (method, params) in [
            (
                "prs.review.submit",
                json!({ "number": number, "verdict": "Approved" }),
            ),
            (
                "prs.review.submit",
                json!({ "number": number, "verdict": "" }),
            ),
            ("prs.review.submit", json!({ "number": number })),
            (
                "prs.comments.create",
                json!({ "number": number, "body": 42 }),
            ),
        ] {
            let (status, body) = post(&app, RPC_PATH, call(method, params), Some(TOKEN)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        }
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.reviews.list", json!({ "number": number })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["result"]["reviews"].as_array().unwrap().len(), 0);
    }

    /// The summary reads the policy the merge gate enforces: the same
    /// `required_approvals` from the BASE snapshot's tree (the head carries
    /// a different one, which the author controls and the gate ignores), the
    /// same creator exclusion, and the same verdict -- the merge answers 422
    /// while `can_merge` is false. Once the gate flips, the merge still
    /// refuses to LAND the head's weaker policy (the no-weakening guard).
    #[tokio::test]
    async fn review_summary_reads_the_policy_the_merge_gate_enforces() {
        let (_tmp, app, _reader, state) = fixture().await;
        // The BASE tree carries the repo policy: one approval required. The
        // head tree says none -- the gate must not listen to it.
        let policy = put_blob(&state, b"[merge]\nrequired_approvals = 1\n".to_vec()).await;
        let head_policy = put_blob(&state, b"[merge]\nrequired_approvals = 0\n".to_vec()).await;
        let base_tree = put_tree(
            &state,
            vec![
                blob_entry("a.txt", "111"),
                blob_entry(".noa/policy.toml", &policy),
            ],
        )
        .await;
        let head_tree = put_tree(
            &state,
            vec![
                blob_entry("a.txt", "111"),
                blob_entry(".noa/policy.toml", &head_policy),
            ],
        )
        .await;
        let base_snap = put_snapshot(&state, &base_tree, "master", 1000).await;
        let head_snap = put_snapshot(&state, &head_tree, "feat-x", 2000).await;
        put_workspace(&state, "master", &base_snap).await;
        put_workspace(&state, "feat-x", &head_snap).await;
        // The PR creator is `lab` (put_pr); give that name a token so the
        // self-approval case can be driven through the lane.
        let number = put_pr(&state, &base_snap.0, "feat-x", "open", None).await;
        let (_lab, lab) = state
            .user_registry
            .create("lab", "operator", None)
            .await
            .unwrap();
        let (_bob, bob) = state
            .user_registry
            .create("bob", "operator", None)
            .await
            .unwrap();

        let submit = |token: &str, verdict: &str| {
            let app = app.clone();
            let token = token.to_string();
            let verdict = verdict.to_string();
            async move {
                let (status, body) = post(
                    &app,
                    RPC_PATH,
                    call(
                        "prs.review.submit",
                        json!({ "number": number, "verdict": verdict }),
                    ),
                    Some(&token),
                )
                .await;
                assert_eq!(status, StatusCode::OK, "{body}");
                assert!(body.get("error").is_none(), "{body}");
            }
        };
        let merge = || {
            let app = app.clone();
            async move {
                post(
                    &app,
                    RPC_PATH,
                    call("prs.merge", json!({ "number": number, "squash": true })),
                    Some(TOKEN),
                )
                .await
            }
        };

        // No reviews: closed, and the reason is named. The requirement is
        // the base's 1, not the head's 0.
        let summary = read_summary(&app, TOKEN, number).await;
        assert_eq!(
            summary,
            json!({
                "approvals": 0,
                "changes_requested": 0,
                "stale": 0,
                "required": 1,
                "can_merge": false,
                "blocking": ["needs 1 more approval"],
            })
        );

        // The creator approving their own request changes nothing.
        submit(&lab, "approved").await;
        assert_eq!(read_summary(&app, TOKEN, number).await, summary);

        // A change request is named too, and the merge gate agrees: 422.
        submit(&bob, "changes_requested").await;
        let blocked = read_summary(&app, TOKEN, number).await;
        assert_eq!(
            blocked["blocking"],
            json!(["needs 1 more approval", "bob requested changes"])
        );
        let (status, body) = merge().await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 422, "{body}");
        assert_eq!(
            body["error"]["message"],
            "merge blocked: needs 1 more approval (0 of 1 approvals, 1 change request)"
        );

        // Enough approvals and no standing change request: the GATE is open
        // -- but the branch's own policy says 0, so landing it would weaken the
        // trunk's 1 and the merge refuses on that separate guard.
        submit(&bob, "approved").await;
        let open = read_summary(&app, TOKEN, number).await;
        assert_eq!(open["approvals"], 1);
        assert_eq!(open["can_merge"], true);
        assert_eq!(open["blocking"].as_array().unwrap().len(), 0);
        let (status, body) = merge().await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 422, "{body}");
        assert_eq!(
            body["error"]["message"],
            "merge blocked: this merge would weaken .noa/policy.toml (required_approvals 1 -> 0)"
        );
    }

    /// A base policy that does not parse fails CLOSED on both lanes: the
    /// summary reports a closed gate with a `null` requirement and the
    /// reason, and the merge answers 422 on the same policy -- with
    /// approvals standing, because the requirement is unknowable, not met.
    #[tokio::test]
    async fn an_unreadable_base_policy_closes_the_summary_and_the_merge() {
        let (_tmp, app, _reader, state) = fixture().await;
        let broken = put_blob(&state, b"[merge]\nrequired_approvals = \"one\"\n".to_vec()).await;
        let base_tree = put_tree(
            &state,
            vec![
                blob_entry("a.txt", "111"),
                blob_entry(".noa/policy.toml", &broken),
            ],
        )
        .await;
        let head_tree = put_tree(&state, vec![blob_entry("a.txt", "111")]).await;
        let base_snap = put_snapshot(&state, &base_tree, "master", 1000).await;
        let head_snap = put_snapshot(&state, &head_tree, "feat-x", 2000).await;
        put_workspace(&state, "master", &base_snap).await;
        put_workspace(&state, "feat-x", &head_snap).await;
        let number = put_pr(&state, &base_snap.0, "feat-x", "open", None).await;
        let (_bob, bob) = state
            .user_registry
            .create("bob", "operator", None)
            .await
            .unwrap();
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.review.submit",
                json!({ "number": number, "verdict": "approved" }),
            ),
            Some(&bob),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let summary = read_summary(&app, TOKEN, number).await;
        assert!(summary["required"].is_null(), "{summary}");
        assert_eq!(summary["approvals"], 1, "bob's approval is still counted");
        assert_eq!(summary["can_merge"], false);
        let reasons = summary["blocking"].as_array().unwrap();
        assert_eq!(reasons.len(), 1, "{summary}");
        let reason = reasons[0].as_str().unwrap();
        assert!(reason.starts_with("base policy is unreadable"), "{reason}");
        assert!(reason.contains("invalid type"), "{reason}");
        assert!(reason.ends_with("fix it on the base branch"), "{reason}");

        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.merge", json!({ "number": number, "squash": true })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 422, "{body}");
        let message = body["error"]["message"].as_str().unwrap();
        assert!(
            message.starts_with("merge blocked: base policy is unreadable"),
            "{message}"
        );
        assert!(message.contains(".noa/policy.toml"), "{message}");
        // Nothing merged.
        assert_eq!(
            state.pr_store.get(number).await.unwrap().unwrap().state,
            "open"
        );
    }

    /// The exclusion keys on the CREATOR (`created_by`, the connection that
    /// created the record), never on the display `author` the client sent:
    /// the console creates every PR with the fixed author `"noa"`, so a
    /// gate keying on `author` excluded nobody. `lab` creates with
    /// `author: "noa"` and a body-sent `created_by`, approves as itself,
    /// and the summary still counts nobody -- and the merge answers 422.
    #[tokio::test]
    async fn the_gate_excludes_the_creator_by_created_by_not_the_sent_author() {
        let (_tmp, app, _reader, state) = fixture().await;
        let policy = put_blob(&state, b"[merge]\nrequired_approvals = 1\n".to_vec()).await;
        let tree = put_tree(
            &state,
            vec![
                blob_entry("a.txt", "111"),
                blob_entry(".noa/policy.toml", &policy),
            ],
        )
        .await;
        let snap = put_snapshot(&state, &tree, "master", 1000).await;
        put_workspace(&state, "master", &snap).await;
        put_workspace(&state, "feat-x", &snap).await;
        let (_lab, lab) = state
            .user_registry
            .create("lab", "operator", None)
            .await
            .unwrap();

        // `prs.create` as lab: the record is created_by the CONNECTION,
        // whatever the params say.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.create",
                json!({
                    "title": "✨ Mine.",
                    "body": "",
                    "base": "master",
                    "head": "feat-x",
                    "author": "noa",
                    "created_by": "ghost",
                }),
            ),
            Some(&lab),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get("error").is_none(), "{body}");
        assert_eq!(body["result"]["author"], "noa");
        assert_eq!(body["result"]["created_by"], "lab");
        let number = body["result"]["number"].as_u64().unwrap();

        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.review.submit",
                json!({ "number": number, "verdict": "approved" }),
            ),
            Some(&lab),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let summary = read_summary(&app, TOKEN, number).await;
        assert_eq!(summary["approvals"], 0, "{summary}");
        assert_eq!(summary["required"], 1);
        assert_eq!(summary["can_merge"], false);
        assert_eq!(summary["blocking"], json!(["needs 1 more approval"]));

        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.merge", json!({ "number": number, "squash": true })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 422, "{body}");
        assert_eq!(
            body["error"]["message"],
            "merge blocked: needs 1 more approval (0 of 1 approvals, 0 change requests)"
        );
    }

    /// The gate fixture: a BASE tree carrying `required_approvals = 1`, a
    /// head workspace whose tree is `head_entries` PLUS the same policy
    /// (the branch did not touch it), and an open PR over both. The caller
    /// supplies the reviewers.
    async fn seed_gated_pr(state: &AppState, head_entries: Vec<TreeEntry>) -> u64 {
        let policy = put_blob(state, b"[merge]\nrequired_approvals = 1\n".to_vec()).await;
        let base_tree = put_tree(
            state,
            vec![
                blob_entry("a.txt", "111"),
                blob_entry(".noa/policy.toml", &policy),
            ],
        )
        .await;
        let mut head_entries = head_entries;
        head_entries.push(blob_entry(".noa/policy.toml", &policy));
        let head_tree = put_tree(state, head_entries).await;
        let base_snap = put_snapshot(state, &base_tree, "master", 1000).await;
        let head_snap = put_snapshot(state, &head_tree, "feat-x", 2000).await;
        put_workspace(state, "master", &base_snap).await;
        put_workspace(state, "feat-x", &head_snap).await;
        put_pr(state, &base_snap.0, "feat-x", "open", None).await
    }

    /// A verdict is bound to the head it was cast on: after the head moves,
    /// the summary reports the earlier approval as `stale` (not counted),
    /// names the moved head in `blocking`, and re-reviewing the new head
    /// restores `can_merge` -- the console cannot say "approved" for a head
    /// the merge would not accept.
    #[tokio::test]
    async fn review_summary_reports_stale_verdicts_after_the_head_moves() {
        let (_tmp, app, _reader, state) = fixture().await;
        let number = seed_gated_pr(&state, vec![blob_entry("a.txt", "111")]).await;
        let (_bob, bob) = state
            .user_registry
            .create("bob", "operator", None)
            .await
            .unwrap();

        let submit = |token: &str, verdict: &str| {
            let app = app.clone();
            let token = token.to_string();
            let verdict = verdict.to_string();
            async move {
                let (status, body) = post(
                    &app,
                    RPC_PATH,
                    call(
                        "prs.review.submit",
                        json!({ "number": number, "verdict": verdict }),
                    ),
                    Some(&token),
                )
                .await;
                assert_eq!(status, StatusCode::OK, "{body}");
                assert!(body.get("error").is_none(), "{body}");
            }
        };

        submit(&bob, "approved").await;
        let fresh = read_summary(&app, TOKEN, number).await;
        assert_eq!(fresh["approvals"], 1);
        assert_eq!(fresh["stale"], 0);
        assert_eq!(fresh["can_merge"], true);

        // The author pushes: the head workspace moves to a different tree.
        // It keeps the same policy (this test is about the verdict, not the
        // policy), so the merge that follows has nothing to refuse.
        let policy = put_blob(&state, b"[merge]\nrequired_approvals = 1\n".to_vec()).await;
        let head_tree_b = put_tree(
            &state,
            vec![
                blob_entry("a.txt", "111"),
                blob_entry("c.txt", "333"),
                blob_entry(".noa/policy.toml", &policy),
            ],
        )
        .await;
        let head_b = put_snapshot(&state, &head_tree_b, "feat-x", 3000).await;
        put_workspace(&state, "feat-x", &head_b).await;

        let stale = read_summary(&app, TOKEN, number).await;
        assert_eq!(stale["approvals"], 0);
        assert_eq!(stale["stale"], 1);
        assert_eq!(stale["can_merge"], false);
        assert_eq!(
            stale["blocking"],
            json!([
                "head has moved: 1 approval is for an older head",
                "needs 1 more approval"
            ])
        );
        // The merge answers on the same head the summary showed.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.merge", json!({ "number": number, "squash": true })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 422, "{body}");
        let message = body["error"]["message"].as_str().unwrap();
        assert!(message.contains("head has moved"), "{message}");
        // The reasons ride the RPC lane too (not REST only): the console
        // explains a blocked merge from this list.
        assert_eq!(
            body["error"]["data"]["blocking"],
            json!([
                "head has moved: 1 approval is for an older head",
                "needs 1 more approval"
            ]),
            "{body}"
        );

        // Re-reviewing the CURRENT head counts again.
        submit(&bob, "approved").await;
        let open = read_summary(&app, TOKEN, number).await;
        assert_eq!(open["approvals"], 1);
        assert_eq!(open["stale"], 0);
        assert_eq!(open["can_merge"], true);
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.merge", json!({ "number": number, "squash": true })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["state"], "merged", "{body}");
    }

    /// A change request is a veto across heads: bob requests changes on head
    /// A, the head moves to B, a current approval satisfies the count, and
    /// bob's standing verdict still blocks -- the summary names him and the
    /// merge refuses -- until he re-reviews on B.
    #[tokio::test]
    async fn a_change_request_from_an_older_head_still_blocks() {
        let (_tmp, app, _reader, state) = fixture().await;
        let number = seed_gated_pr(&state, vec![blob_entry("a.txt", "111")]).await;
        let (_bob, bob) = state
            .user_registry
            .create("bob", "operator", None)
            .await
            .unwrap();
        let (_carol, carol) = state
            .user_registry
            .create("carol", "operator", None)
            .await
            .unwrap();

        let submit = |token: &str, verdict: &str| {
            let app = app.clone();
            let token = token.to_string();
            let verdict = verdict.to_string();
            async move {
                let (status, body) = post(
                    &app,
                    RPC_PATH,
                    call(
                        "prs.review.submit",
                        json!({ "number": number, "verdict": verdict }),
                    ),
                    Some(&token),
                )
                .await;
                assert_eq!(status, StatusCode::OK, "{body}");
                assert!(body.get("error").is_none(), "{body}");
            }
        };

        submit(&bob, "changes_requested").await;
        let policy = put_blob(&state, b"[merge]\nrequired_approvals = 1\n".to_vec()).await;
        let head_tree_b = put_tree(
            &state,
            vec![
                blob_entry("a.txt", "111"),
                blob_entry("c.txt", "333"),
                blob_entry(".noa/policy.toml", &policy),
            ],
        )
        .await;
        let head_b = put_snapshot(&state, &head_tree_b, "feat-x", 3000).await;
        put_workspace(&state, "feat-x", &head_b).await;
        submit(&carol, "approved").await;

        let blocked = read_summary(&app, TOKEN, number).await;
        assert_eq!(blocked["approvals"], 1);
        assert_eq!(blocked["changes_requested"], 1);
        assert_eq!(blocked["stale"], 0, "a veto is not ignored as stale");
        assert_eq!(blocked["blocking"], json!(["bob requested changes"]));
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.merge", json!({ "number": number, "squash": true })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 422, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("bob requested changes"),
            "{body}"
        );

        submit(&bob, "approved").await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.merge", json!({ "number": number, "squash": true })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["state"], "merged", "{body}");
    }

    /// A missing head workspace or head snapshot is a typed 404 for the
    /// verdict write and the summary alike -- never a default that would
    /// stamp verdicts against a head nobody can name.
    #[tokio::test]
    async fn a_missing_head_is_a_typed_404_for_verdicts_and_the_summary() {
        let (_tmp, app, _reader, state) = fixture().await;
        let tree = put_tree(&state, vec![blob_entry("a.txt", "111")]).await;
        let base_snap = put_snapshot(&state, &tree, "master", 1000).await;
        put_workspace(&state, "master", &base_snap).await;
        // No feat-x workspace at all.
        let number = put_pr(&state, &base_snap.0, "feat-x", "open", None).await;
        for (method, params) in [
            (
                "prs.review.submit",
                json!({ "number": number, "verdict": "approved" }),
            ),
            ("prs.review.summary", json!({ "number": number })),
        ] {
            let (status, body) = post(&app, RPC_PATH, call(method, params), Some(TOKEN)).await;
            assert_eq!(status, StatusCode::OK, "{method}: {body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{method}: {body}"
            );
            assert_eq!(
                body["error"]["data"]["http_status"], 404,
                "{method}: {body}"
            );
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("head workspace 'feat-x'"),
                "{method}: {body}"
            );
        }

        // A workspace whose head names a snapshot the store does not have.
        put_workspace(
            &state,
            "feat-x",
            &SnapshotId("noa_missing_head".to_string()),
        )
        .await;
        for (method, params) in [
            (
                "prs.review.submit",
                json!({ "number": number, "verdict": "approved" }),
            ),
            ("prs.review.summary", json!({ "number": number })),
        ] {
            let (status, body) = post(&app, RPC_PATH, call(method, params), Some(TOKEN)).await;
            assert_eq!(status, StatusCode::OK, "{method}: {body}");
            assert_eq!(
                body["error"]["data"]["http_status"], 404,
                "{method}: {body}"
            );
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("head snapshot 'noa_missing_head'"),
                "{method}: {body}"
            );
        }
    }

    // --- review threads: inline discussions (slice 7k) ---

    /// One open PR whose diff changes three paths: `a.txt` (modified),
    /// `added.txt` (added) and `gone.txt` (deleted). The blobs are real, so
    /// an anchored thread's `line_text` reads from them.
    async fn seed_changed_pr(state: &AppState) -> u64 {
        let base_tree = put_tree(
            state,
            vec![
                blob_entry("a.txt", &put_blob(state, b"old-a".to_vec()).await),
                blob_entry("gone.txt", &put_blob(state, b"gone".to_vec()).await),
            ],
        )
        .await;
        let head_tree = put_tree(
            state,
            vec![
                blob_entry("a.txt", &put_blob(state, b"new-a".to_vec()).await),
                blob_entry("added.txt", &put_blob(state, b"added-c".to_vec()).await),
            ],
        )
        .await;
        let base_snap = put_snapshot(state, &base_tree, "master", 1000).await;
        let head_snap = put_snapshot(state, &head_tree, "feat-x", 2000).await;
        put_workspace(state, "master", &base_snap).await;
        put_workspace(state, "feat-x", &head_snap).await;
        put_pr(state, &base_snap.0, "feat-x", "open", None).await
    }

    async fn diff_head_tree(app: &Router, number: u64) -> String {
        body_get(app, "diff.pr", json!({ "number": number })).await["result"]["head_tree"]
            .as_str()
            .unwrap()
            .to_string()
    }

    /// A PR whose head has no snapshot yet answers `diff.pr` with the empty
    /// head_tree sentinel. An anchor cannot be minted on that: the stored
    /// "" is the legacy / unknown spelling and would never read as outdated.
    /// The create is refused before the equality check and writes no row.
    #[tokio::test]
    async fn an_anchored_thread_is_refused_on_a_head_without_a_snapshot() {
        let (_tmp, app, _reader, operator, state) = fixture_with_operator().await;
        // The head workspace EXISTS but has no snapshot yet: its head is the
        // `noa_empty` sentinel, which `diff.pr` spells as the empty tree. (A
        // head workspace that does not exist at all is a 404 before this.)
        // The BASE carries a file, so `a.txt` IS one of the pair's changed
        // paths: without the sentinel guard the path check would pass and an
        // anchor would be minted on the empty tree — this is the dangerous
        // shape, not a path refusal in disguise.
        let base_tree = put_tree(&state, vec![blob_entry("a.txt", "base-a")]).await;
        let base_snap = put_snapshot(&state, &base_tree, "master", 100).await;
        put_workspace(&state, "master", &base_snap).await;
        put_workspace(&state, "fresh-head", &SnapshotId("noa_empty".to_string())).await;
        let number = put_pr(&state, &base_snap.0, "fresh-head", "open", None).await;
        let head_tree = diff_head_tree(&app, number).await;
        assert_eq!(head_tree, "", "the sentinel head spells as the empty tree");

        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.threads.create",
                json!({
                    "number": number,
                    "body": "look",
                    "anchor": { "path": "a.txt", "new_line": 1, "head_tree": "" },
                }),
            ),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("no snapshot yet"),
            "{body}"
        );
        let listed = body_get(&app, "prs.threads.list", json!({ "number": number })).await
            ["result"]["threads"]
            .as_array()
            .map(|rows| rows.len())
            .unwrap_or(0);
        assert_eq!(listed, 0, "a refused create writes no row");

        // A PR-level thread (no anchor) still opens on such a head.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.threads.create",
                json!({ "number": number, "body": "unanchored", "anchor": null }),
            ),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get("error").is_none(), "{body}");
        assert_eq!(body["result"]["anchor"], JsonValue::Null);
    }

    /// One `prs.threads.create` fixture for the derived line text. Base:
    /// `mod.txt` (one/two/three), `far.txt` (12 lines, first / last), and
    /// the deleted `del.txt`, `crlf.txt` (a CRLF line with padding),
    /// `big.txt` (past the blob cap) and `bin.dat` (invalid UTF-8). Head:
    /// `mod.txt` with its middle line changed, `far.txt` with its first and
    /// last lines changed, and the added `new.txt`, `huge.txt` (past the
    /// cap), `wide.txt` (a 3000-byte line of `é`) and `mixed.txt` (a line
    /// that is not UTF-8 beside one that is). Returns the open PR's number.
    async fn line_text_fixture(state: &AppState) -> u64 {
        let far = (1..=12).map(|n| format!("line{n}\n")).collect::<String>();
        let mod_old = put_blob(state, b"one\ntwo\nthree\n".to_vec()).await;
        let mod_new = put_blob(state, b"one\nTWO\nthree\n".to_vec()).await;
        let far_old = put_blob(
            state,
            far.replace("line1\n", "first\n")
                .replace("line12\n", "last\n")
                .into_bytes(),
        )
        .await;
        let far_new = put_blob(
            state,
            far.replace("line1\n", "FIRST\n")
                .replace("line12\n", "LAST\n")
                .into_bytes(),
        )
        .await;
        let del = put_blob(state, b"gone\n".to_vec()).await;
        let crlf = put_blob(state, b"  padded line  \r\nnext\r\n".to_vec()).await;
        let oversize = put_blob(state, vec![b'x'; MAX_RPC_BLOB_BYTES + 1]).await;
        let bin = put_blob(state, vec![0x89, 0x00, 0x50]).await;
        let added = put_blob(state, b"fresh\nfile\n".to_vec()).await;
        let wide = put_blob(state, format!("{}\n", "é".repeat(1500)).into_bytes()).await;
        let mixed = put_blob(state, b"ok\xff\nfine\n".to_vec()).await;
        let base_tree = put_tree(
            state,
            vec![
                blob_entry("mod.txt", &mod_old),
                blob_entry("far.txt", &far_old),
                blob_entry("del.txt", &del),
                blob_entry("crlf.txt", &crlf),
                blob_entry("big.txt", &oversize),
                blob_entry("bin.dat", &bin),
            ],
        )
        .await;
        let head_tree = put_tree(
            state,
            vec![
                blob_entry("mod.txt", &mod_new),
                blob_entry("far.txt", &far_new),
                blob_entry("new.txt", &added),
                blob_entry("huge.txt", &oversize),
                blob_entry("wide.txt", &wide),
                blob_entry("mixed.txt", &mixed),
            ],
        )
        .await;
        let base_snap = put_snapshot(state, &base_tree, "master", 1000).await;
        let head_snap = put_snapshot(state, &head_tree, "feat-x", 2000).await;
        put_workspace(state, "master", &base_snap).await;
        put_workspace(state, "feat-x", &head_snap).await;
        put_pr(state, &base_snap.0, "feat-x", "open", None).await
    }

    /// Open an anchored thread on `number` as the operator and answer the
    /// `line_text` the create stored.
    async fn create_anchor_line(
        app: &Router,
        operator: &str,
        number: u64,
        anchor: JsonValue,
    ) -> String {
        let created = write(
            app,
            operator,
            "prs.threads.create",
            json!({ "number": number, "body": "look", "anchor": anchor }),
        )
        .await;
        created["anchor"]["line_text"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    /// [blob_line] is 1-based, splits on `\n`, strips a trailing `\r`,
    /// answers `None` past the last line and judges UTF-8 per LINE (an
    /// invalid line hides itself, not its neighbours).
    #[test]
    fn blob_line_reads_one_line_and_judges_utf8_per_line() {
        assert_eq!(blob_line(b"one\ntwo\nthree\n", 2), Some("two"));
        assert_eq!(blob_line(b"one\ntwo\nthree\n", 3), Some("three"));
        assert_eq!(blob_line(b"one\ntwo\nthree\n", 1), Some("one"));
        assert_eq!(blob_line(b"one\r\ntwo\r\n", 1), Some("one"));
        assert_eq!(blob_line(b"no terminator", 1), Some("no terminator"));
        assert_eq!(
            blob_line(b"\n", 1),
            Some(""),
            "a lone newline is one empty line"
        );
        assert_eq!(blob_line(b"one\ntwo\n", 3), None, "past the last line");
        assert_eq!(blob_line(b"", 1), None, "an empty blob has no line");
        assert_eq!(blob_line(b"one\ntwo\n", 0), None, "lines start at 1");
        assert_eq!(blob_line(b"ok\xff\nfine\n", 1), None, "not UTF-8 there");
        assert_eq!(blob_line(b"ok\xff\nfine\n", 2), Some("fine"));
        // A lone CR ends a line exactly as the diff lane counts them (the
        // gutter numbered `b` as line 2 here; a split on \n alone would
        // have read `c`).
        assert_eq!(blob_line(b"a\rb\nc\n", 1), Some("a"));
        assert_eq!(blob_line(b"a\rb\nc\n", 2), Some("b"));
        assert_eq!(blob_line(b"a\rb\nc\n", 3), Some("c"));
        assert_eq!(blob_line(b"a\rb\nc\n", 4), None);
        assert_eq!(
            blob_line(b"a\r\nb\r\n", 2),
            Some("b"),
            "CRLF is one terminator"
        );
    }

    /// `prs.threads.create` DERIVES the anchor's `line_text` from the pair
    /// -- `new_line` reads the head side (both lines named included),
    /// `old_line` alone the base side -- trims and caps it with the store's
    /// rule, stores empty (never a refusal) for a line it cannot read, and
    /// ignores the request's own text; the list and the one-thread read
    /// carry what was stored.
    #[tokio::test]
    async fn threads_create_derives_the_anchor_line_text_from_the_pair() {
        let (_tmp, app, _reader, operator, state) = fixture_with_operator().await;
        let number = line_text_fixture(&state).await;
        let head_tree = diff_head_tree(&app, number).await;
        let anchor = |path: &str, old_line: Option<u32>, new_line: Option<u32>| json!({ "path": path, "old_line": old_line, "new_line": new_line, "head_tree": head_tree });

        // `new_line` reads the HEAD side: an addition's own line, a modified
        // file's changed line, and the head line when BOTH lines are named.
        assert_eq!(
            create_anchor_line(&app, &operator, number, anchor("new.txt", None, Some(2))).await,
            "file"
        );
        assert_eq!(
            create_anchor_line(&app, &operator, number, anchor("mod.txt", None, Some(2))).await,
            "TWO",
        );
        assert_eq!(
            create_anchor_line(&app, &operator, number, anchor("far.txt", Some(1), Some(1))).await,
            "FIRST",
        );

        // `old_line` alone reads the BASE side: the line a deletion had.
        assert_eq!(
            create_anchor_line(&app, &operator, number, anchor("del.txt", Some(1), None)).await,
            "gone",
        );
        assert_eq!(
            create_anchor_line(&app, &operator, number, anchor("far.txt", Some(12), None)).await,
            "last",
        );

        // The store's rule applies to the derived text too: a CRLF
        // terminator is stripped and the padding trimmed.
        assert_eq!(
            create_anchor_line(&app, &operator, number, anchor("crlf.txt", Some(1), None)).await,
            "padded line",
        );

        // Empty, and never a refusal: a line past the end, an oversize side
        // (base or head), a line that is not valid UTF-8.
        for (path, old_line, new_line) in [
            ("mod.txt", None, Some(99)),
            ("big.txt", Some(1), None),
            ("huge.txt", None, Some(1)),
            ("bin.dat", Some(1), None),
            ("mixed.txt", None, Some(1)),
        ] {
            let text =
                create_anchor_line(&app, &operator, number, anchor(path, old_line, new_line)).await;
            assert_eq!(text, "", "{path} {old_line:?}/{new_line:?}");
        }
        // A line that IS valid UTF-8 reads even when another line of the
        // same blob is not.
        assert_eq!(
            create_anchor_line(&app, &operator, number, anchor("mixed.txt", None, Some(2))).await,
            "fine",
        );

        // The request's own line_text is ignored: an older client's text
        // never reaches the row.
        let mut lies = anchor("mod.txt", None, Some(1));
        lies["line_text"] = json!("lies");
        assert_eq!(
            create_anchor_line(&app, &operator, number, lies).await,
            "one"
        );
        // Accepted whatever it holds: a non-string value is not a refusal.
        let mut number_value = anchor("mod.txt", None, Some(1));
        number_value["line_text"] = json!(42);
        assert_eq!(
            create_anchor_line(&app, &operator, number, number_value).await,
            "one"
        );

        // The store's cap: a 3000-byte line stores exactly 1024 bytes cut on
        // a char boundary (é is two bytes: 512 whole ones, never half of one).
        let wide =
            create_anchor_line(&app, &operator, number, anchor("wide.txt", None, Some(1))).await;
        assert_eq!(wide.len(), crate::server::review_store::MAX_LINE_TEXT_BYTES);
        assert_eq!(wide.chars().count(), 512);
        assert!(wide.chars().all(|c| c == 'é'), "{wide}");

        // The list and the one-thread read carry the stored text, in id order.
        let listed = body_get(&app, "prs.threads.list", json!({ "number": number })).await;
        let texts: Vec<String> = listed["result"]["threads"]
            .as_array()
            .unwrap()
            .iter()
            .map(|thread| thread["anchor"]["line_text"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            texts,
            [
                "file".to_string(),
                "TWO".to_string(),
                "FIRST".to_string(),
                "gone".to_string(),
                "last".to_string(),
                "padded line".to_string(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                "fine".to_string(),
                "one".to_string(),
                // ...and the number-valued one, accepted the same way.
                "one".to_string(),
                "é".repeat(512),
            ],
            "{listed}"
        );
        let got = body_get(
            &app,
            "prs.threads.get",
            json!({ "number": number, "thread": 3 }),
        )
        .await;
        assert_eq!(got["result"]["anchor"]["line_text"], "FIRST", "{got}");
        let got = body_get(
            &app,
            "prs.threads.get",
            json!({ "number": number, "thread": 7 }),
        )
        .await;
        assert_eq!(
            got["result"]["anchor"]["path"], "mod.txt",
            "the empty one is the past-the-end anchor: {got}"
        );
        assert_eq!(got["result"]["anchor"]["line_text"], "", "{got}");
    }
    /// A line the server cannot read stores an EMPTY text and the create
    /// still succeeds: here the pair's tree entries name blobs that are not
    /// on file (the store answers the typed 404 `diff.file` would), and the
    /// request's own text never steps in for the unreadable one.
    #[tokio::test]
    async fn an_anchor_on_an_unreadable_line_stores_no_text_and_still_opens() {
        let (_tmp, app, _reader, operator, state) = fixture_with_operator().await;
        let base_tree = put_tree(&state, vec![blob_entry("a.txt", "dangling-base")]).await;
        let head_tree = put_tree(&state, vec![blob_entry("a.txt", "dangling-head")]).await;
        let base_snap = put_snapshot(&state, &base_tree, "master", 1000).await;
        let head_snap = put_snapshot(&state, &head_tree, "feat-x", 2000).await;
        put_workspace(&state, "master", &base_snap).await;
        put_workspace(&state, "feat-x", &head_snap).await;
        let number = put_pr(&state, &base_snap.0, "feat-x", "open", None).await;
        let head_tree = diff_head_tree(&app, number).await;

        let created = write(
            &app,
            &operator,
            "prs.threads.create",
            json!({
                "number": number,
                "body": "look",
                "anchor": { "path": "a.txt", "new_line": 1, "head_tree": head_tree, "line_text": "lies" },
            }),
        )
        .await;
        assert_eq!(created["anchor"]["path"], "a.txt", "{created}");
        assert_eq!(created["anchor"]["line_text"], "", "{created}");
    }
    /// The thread lane round trip: a reader lists, an operator opens an
    /// anchored thread and the admin a PR-level one, replies, resolves and
    /// unresolves; every write appends its event on the request subject (an
    /// idempotent resolve appends nothing); replying to a resolved thread
    /// keeps it resolved.
    #[tokio::test]
    async fn thread_roundtrip_lists_anchor_posts_and_appends_events() {
        let (_tmp, app, _reader, operator, state) = fixture_with_operator().await;
        let number = seed_changed_pr(&state).await;
        let head_tree = diff_head_tree(&app, number).await;

        let listed = body_get(&app, "prs.threads.list", json!({ "number": number })).await;
        assert_eq!(listed["result"]["head_tree"], head_tree, "{listed}");
        assert_eq!(listed["result"]["threads"], json!([]), "{listed}");

        // The anchor's `line_text` is DERIVED (the head side's line 1), never
        // the one the request sends.
        let created = write(
            &app,
            &operator,
            "prs.threads.create",
            json!({
                "number": number,
                "body": "  first look  ",
                "anchor": {
                    "path": "a.txt",
                    "old_line": 1,
                    "new_line": 1,
                    "head_tree": head_tree,
                    "line_text": "  let x = 1;  ",
                },
            }),
        )
        .await;
        assert_eq!(created["id"], 1, "{created}");
        assert_eq!(created["anchor"]["path"], "a.txt", "{created}");
        assert_eq!(created["anchor"]["old_line"], 1, "{created}");
        assert_eq!(created["anchor"]["new_line"], 1, "{created}");
        assert_eq!(created["anchor"]["head_tree"], head_tree, "{created}");
        assert_eq!(created["anchor"]["line_text"], "new-a", "{created}");
        assert_eq!(created["posts"][0]["seq"], 1, "{created}");
        assert_eq!(created["posts"][0]["author"], "op", "{created}");
        assert_eq!(created["posts"][0]["body"], "first look", "{created}");
        assert_eq!(created["resolved_by"], JsonValue::Null, "{created}");

        let pr_level = write(
            &app,
            TOKEN,
            "prs.threads.create",
            json!({ "number": number, "body": "pr-level question" }),
        )
        .await;
        assert_eq!(pr_level["id"], 2, "{pr_level}");
        assert_eq!(pr_level["anchor"], JsonValue::Null, "{pr_level}");
        assert_eq!(pr_level["posts"][0]["author"], "bootstrap", "{pr_level}");

        let listed = body_get(&app, "prs.threads.list", json!({ "number": number })).await;
        let threads = listed["result"]["threads"].as_array().unwrap();
        let ids: Vec<u64> = threads.iter().map(|t| t["id"].as_u64().unwrap()).collect();
        assert_eq!(ids, [1, 2], "threads are listed in id order: {listed}");
        assert_eq!(listed["result"]["head_tree"], head_tree, "{listed}");

        let replied = write(
            &app,
            &operator,
            "prs.threads.reply",
            json!({ "number": number, "thread": 1, "body": "  more detail  " }),
        )
        .await;
        assert_eq!(replied["posts"].as_array().unwrap().len(), 2, "{replied}");
        assert_eq!(replied["posts"][1]["seq"], 2, "{replied}");
        assert_eq!(replied["posts"][1]["author"], "op", "{replied}");
        assert_eq!(replied["posts"][1]["body"], "more detail", "{replied}");
        assert_eq!(replied["resolved_by"], JsonValue::Null, "{replied}");

        let resolved = write(
            &app,
            &operator,
            "prs.threads.resolve",
            json!({ "number": number, "thread": 1, "resolved": true }),
        )
        .await;
        assert_eq!(resolved["resolved_by"], "op", "{resolved}");
        let resolved_us = resolved["resolved_us"].as_i64().unwrap();
        assert!(resolved_us > 0, "{resolved}");

        // An idempotent resolve writes nothing and appends no event.
        let before = activity_log(&app, TOKEN).await.len();
        let again = write(
            &app,
            TOKEN,
            "prs.threads.resolve",
            json!({ "number": number, "thread": 1, "resolved": true }),
        )
        .await;
        assert_eq!(
            again["resolved_by"], "op",
            "the stored resolver stands: {again}"
        );
        assert_eq!(again["resolved_us"].as_i64(), Some(resolved_us), "{again}");
        assert_eq!(
            activity_log(&app, TOKEN).await.len(),
            before,
            "a no-op resolve appends no event"
        );

        // A reply on a resolved thread is allowed and does not unresolve it.
        let replied = write(
            &app,
            TOKEN,
            "prs.threads.reply",
            json!({ "number": number, "thread": 1, "body": "thanks" }),
        )
        .await;
        assert_eq!(replied["posts"].as_array().unwrap().len(), 3, "{replied}");
        assert_eq!(replied["posts"][2]["author"], "bootstrap", "{replied}");
        assert_eq!(replied["resolved_by"], "op", "{replied}");

        let unresolved = write(
            &app,
            TOKEN,
            "prs.threads.resolve",
            json!({ "number": number, "thread": 1, "resolved": false }),
        )
        .await;
        assert_eq!(unresolved["resolved_by"], JsonValue::Null, "{unresolved}");
        assert_eq!(unresolved["resolved_us"], JsonValue::Null, "{unresolved}");

        let subject = format!("merge_request:default:{number}");
        let events = activity_log(&app, TOKEN).await;
        assert_eq!(
            triples(&events),
            [
                (
                    "thread.created".to_string(),
                    "op".to_string(),
                    subject.clone()
                ),
                (
                    "thread.created".to_string(),
                    "bootstrap".to_string(),
                    subject.clone()
                ),
                (
                    "thread.replied".to_string(),
                    "op".to_string(),
                    subject.clone()
                ),
                (
                    "thread.resolved".to_string(),
                    "op".to_string(),
                    subject.clone()
                ),
                (
                    "thread.replied".to_string(),
                    "bootstrap".to_string(),
                    subject.clone()
                ),
                (
                    "thread.reopened".to_string(),
                    "bootstrap".to_string(),
                    subject.clone()
                ),
            ],
            "{events:?}"
        );
        assert!(
            events.iter().all(|event| event["title"] == "diff fixture"),
            "each event is titled with the request: {events:?}"
        );
    }

    /// Create-time validation on the wire: a stale `head_tree` or a path not
    /// in the diff pair is refused before the store is called and writes no
    /// row; the store's own refusals (no line, 0 line, blank body) surface as
    /// INVALID_PARAMS; a head push updates the list's `head_tree` so the
    /// earlier anchor is outdated by the client's comparison.
    #[tokio::test]
    async fn threads_create_validates_head_tree_and_path_before_writing() {
        let (_tmp, app, _reader, operator, state) = fixture_with_operator().await;
        let number = seed_changed_pr(&state).await;
        let head_tree = diff_head_tree(&app, number).await;

        let stale = "0".repeat(64);
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.threads.create",
                json!({
                    "number": number,
                    "body": "look",
                    "anchor": { "path": "a.txt", "new_line": 1, "head_tree": stale },
                }),
            ),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("head has moved"),
            "{body}"
        );

        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.threads.create",
                json!({
                    "number": number,
                    "body": "look",
                    "anchor": { "path": "missing.txt", "new_line": 1, "head_tree": head_tree },
                }),
            ),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("changed paths"),
            "{body}"
        );

        for (params, expected) in [
            (
                json!({
                    "number": number,
                    "body": "look",
                    "anchor": {
                        "path": "a.txt",
                        "old_line": null,
                        "new_line": null,
                        "head_tree": head_tree,
                    },
                }),
                "at least one line",
            ),
            (
                json!({
                    "number": number,
                    "body": "look",
                    "anchor": { "path": "a.txt", "old_line": 0, "new_line": 1, "head_tree": head_tree },
                }),
                "start at 1",
            ),
            (
                json!({ "number": number, "body": "   " }),
                "must not be empty",
            ),
        ] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call("prs.threads.create", params),
                Some(&operator),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{expected}: {body}"
            );
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(expected),
                "{expected}: {body}"
            );
        }

        // Nothing was written or logged by any refusal above.
        let listed = body_get(&app, "prs.threads.list", json!({ "number": number })).await;
        assert_eq!(listed["result"]["threads"], json!([]), "{listed}");
        assert!(
            activity_log(&app, TOKEN).await.is_empty(),
            "a refused write appends nothing"
        );

        // A deleted path in the pair is anchorable (old side only), and its
        // text is the BASE side's line (what the deletion had), not sent.
        let gone = write(
            &app,
            &operator,
            "prs.threads.create",
            json!({
                "number": number,
                "body": "why remove this?",
                "anchor": {
                    "path": "  gone.txt  ",
                    "old_line": 1,
                    "new_line": null,
                    "head_tree": head_tree,
                },
            }),
        )
        .await;
        assert_eq!(gone["anchor"]["path"], "gone.txt", "{gone}");
        assert_eq!(gone["anchor"]["old_line"], 1, "{gone}");
        assert_eq!(gone["anchor"]["new_line"], JsonValue::Null, "{gone}");
        assert_eq!(gone["anchor"]["line_text"], "gone", "{gone}");

        // The head moves: the list answers the new head tree, the old
        // anchor's tree differs (outdated), and a create against the old tree
        // is refused while the new tree is accepted.
        let new_tree = put_tree(&state, vec![blob_entry("a.txt", "newer-a")]).await;
        let new_snap = put_snapshot(&state, &new_tree, "feat-x", 3000).await;
        put_workspace(&state, "feat-x", &new_snap).await;
        let new_head_tree = diff_head_tree(&app, number).await;
        assert_ne!(new_head_tree, head_tree);
        let listed = body_get(&app, "prs.threads.list", json!({ "number": number })).await;
        assert_eq!(listed["result"]["head_tree"], new_head_tree, "{listed}");
        assert_ne!(
            listed["result"]["threads"][0]["anchor"]["head_tree"], listed["result"]["head_tree"],
            "outdated is derived from the two trees: {listed}"
        );
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.threads.create",
                json!({
                    "number": number,
                    "body": "stale view",
                    "anchor": { "path": "a.txt", "old_line": 1, "new_line": 1, "head_tree": head_tree },
                }),
            ),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        let fresh = write(
            &app,
            &operator,
            "prs.threads.create",
            json!({
                "number": number,
                "body": "on the new head",
                "anchor": { "path": "a.txt", "old_line": 1, "new_line": 1, "head_tree": new_head_tree },
            }),
        )
        .await;
        assert_eq!(fresh["id"], 2, "{fresh}");
        assert_eq!(fresh["anchor"]["head_tree"], new_head_tree, "{fresh}");
    }

    /// The write guards: `prs.threads.list` answers for closed and merged
    /// PRs (a merged PR's `head_tree` is its merge snapshot's tree, even
    /// after the head workspace advances); create, reply and resolve refuse a
    /// non-open PR; an unknown thread id is the typed 404; an empty reply
    /// body is the store's refusal.
    #[tokio::test]
    async fn thread_writes_refuse_non_open_requests_and_unknown_threads() {
        let (_tmp, app, _reader, operator, state) = fixture_with_operator().await;
        let number = seed_changed_pr(&state).await;

        // A closed request: the list still works, every write refuses it.
        let open_record = state.pr_store.get(number).await.unwrap().unwrap();
        let closed = state
            .pr_store
            .create(PrRecord {
                number: 0,
                state: "closed".to_string(),
                ..open_record
            })
            .await
            .unwrap();
        let listed = body_get(&app, "prs.threads.list", json!({ "number": closed.number })).await;
        assert!(listed["result"]["head_tree"].is_string(), "{listed}");
        assert_eq!(listed["result"]["threads"], json!([]), "{listed}");
        for (method, params) in [
            (
                "prs.threads.create",
                json!({ "number": closed.number, "body": "x" }),
            ),
            (
                "prs.threads.reply",
                json!({ "number": closed.number, "thread": 1, "body": "x" }),
            ),
            (
                "prs.threads.resolve",
                json!({ "number": closed.number, "thread": 1, "resolved": true }),
            ),
        ] {
            let (status, body) = post(&app, RPC_PATH, call(method, params), Some(&operator)).await;
            assert_eq!(status, StatusCode::OK, "{method}: {body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{method}: {body}"
            );
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("PR is not open (state: closed)"),
                "{method}: {body}"
            );
        }

        // Unknown thread ids on the open request are the typed 404.
        for (method, params) in [
            (
                "prs.threads.reply",
                json!({ "number": number, "thread": 999, "body": "nowhere" }),
            ),
            (
                "prs.threads.resolve",
                json!({ "number": number, "thread": 999, "resolved": true }),
            ),
        ] {
            let (status, body) = post(&app, RPC_PATH, call(method, params), Some(&operator)).await;
            assert_eq!(status, StatusCode::OK, "{method}: {body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{method}: {body}"
            );
            assert_eq!(
                body["error"]["data"]["http_status"], 404,
                "{method}: {body}"
            );
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("thread #999"),
                "{method}: {body}"
            );
        }

        // The reply body rule is the store's refusal, mapped to
        // INVALID_PARAMS with its message.
        let created = write(
            &app,
            &operator,
            "prs.threads.create",
            json!({ "number": number, "body": "root" }),
        )
        .await;
        assert_eq!(created["id"], 1, "{created}");
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.threads.reply",
                json!({ "number": number, "thread": 1, "body": "   " }),
            ),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("must not be empty"),
            "{body}"
        );
        let listed = body_get(&app, "prs.threads.list", json!({ "number": number })).await;
        assert_eq!(
            listed["result"]["threads"].as_array().unwrap().len(),
            1,
            "the refused writes wrote no rows: {listed}"
        );
        assert_eq!(
            activity_log(&app, TOKEN).await.len(),
            1,
            "only the one successful create appended an event"
        );

        // A merged PR: the list answers the merge snapshot's tree (never the
        // head workspace tip) and its write is refused as non-open.
        let (merged, _base, _head, merge_snap) = diff_pr_fixture(&state).await;
        let merge = state
            .snapshot_store()
            .unwrap()
            .get(&merge_snap)
            .await
            .unwrap();
        state
            .review_store
            .create_thread(
                merged,
                "op",
                Some(ThreadAnchor {
                    path: "a.txt".to_string(),
                    old_line: Some(1),
                    new_line: Some(1),
                    head_tree: merge.tree_hash.clone(),
                    line_text: String::new(),
                }),
                "landed",
                1,
                None,
            )
            .await
            .unwrap();
        let later_tree = put_tree(&state, vec![blob_entry("later.txt", "later")]).await;
        let later_snap = put_snapshot(&state, &later_tree, "feat-x", 4000).await;
        put_workspace(&state, "feat-x", &later_snap).await;
        let listed = body_get(&app, "prs.threads.list", json!({ "number": merged })).await;
        assert_eq!(listed["result"]["head_tree"], merge.tree_hash, "{listed}");
        let threads = listed["result"]["threads"].as_array().unwrap();
        assert_eq!(threads.len(), 1, "{listed}");
        assert_eq!(
            threads[0]["anchor"]["head_tree"], merge.tree_hash,
            "the merged thread is not outdated: {listed}"
        );
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.threads.create",
                json!({ "number": merged, "body": "too late" }),
            ),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("PR is not open (state: merged)"),
            "{body}"
        );
    }

    /// Deleting a user cascades to their review threads: a thread whose
    /// opening post was theirs is deleted whole, and a thread they only
    /// replied to keeps its remaining posts; both changed rows are counted in
    /// `cascade.threads`.
    #[tokio::test]
    async fn a_user_delete_counted_and_cleared_review_threads() {
        let (_tmp, app, _reader, operator, state) = fixture_with_operator().await;
        let number = seed_changed_pr(&state).await;
        let head_tree = diff_head_tree(&app, number).await;
        write(
            &app,
            &operator,
            "prs.threads.create",
            json!({
                "number": number,
                "body": "root",
                "anchor": { "path": "a.txt", "old_line": 1, "new_line": 1, "head_tree": head_tree },
            }),
        )
        .await;
        write(
            &app,
            &operator,
            "prs.threads.reply",
            json!({ "number": number, "thread": 1, "body": "follow-up" }),
        )
        .await;
        let admin_thread = write(
            &app,
            TOKEN,
            "prs.threads.create",
            json!({ "number": number, "body": "admin root" }),
        )
        .await;
        assert_eq!(admin_thread["id"], 2, "{admin_thread}");
        write(
            &app,
            &operator,
            "prs.threads.reply",
            json!({ "number": number, "thread": 2, "body": "op reply" }),
        )
        .await;

        let cascade = state
            .user_registry
            .delete("op", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            cascade,
            PeopleCascade {
                assignee: 0,
                reviewers: 0,
                verdicts: 0,
                comments: 0,
                threads: 2,
            },
            "thread 1 deleted whole, thread 2 rewritten"
        );
        let listed = body_get(&app, "prs.threads.list", json!({ "number": number })).await;
        let threads = listed["result"]["threads"].as_array().unwrap();
        assert_eq!(threads.len(), 1, "{listed}");
        assert_eq!(threads[0]["id"], 2, "{listed}");
        assert_eq!(threads[0]["posts"].as_array().unwrap().len(), 1, "{listed}");
        assert_eq!(threads[0]["posts"][0]["body"], "admin root", "{listed}");
    }

    /// The list is PAGED and WINDOWED: `limit` out of range is INVALID_PARAMS
    /// naming the range; three threads at `limit: 2` answer two with `next`
    /// on the second's id, and `after` that id answers the third with
    /// `next: null`, every page carrying the head tree. A thread's posts come
    /// cut to the newest 20 with `posts_truncated` saying so (a thread at
    /// exactly 20 is not), the write answers stay the whole thread, and
    /// `prs.threads.get` answers every post -- a read for a reader and for a
    /// closed request, the typed 404 for an unknown id.
    #[tokio::test]
    async fn threads_list_pages_and_windows_and_get_answers_the_whole_thread() {
        let (_tmp, app, reader, operator, state) = fixture_with_operator().await;
        let number = seed_changed_pr(&state).await;
        let head_tree = diff_head_tree(&app, number).await;
        let ids = |page: &JsonValue| -> Vec<u64> {
            page["result"]["threads"]
                .as_array()
                .unwrap()
                .iter()
                .map(|thread| thread["id"].as_u64().unwrap())
                .collect()
        };

        // The limit is validated before anything is read: 0 and the ceiling
        // plus one are refused naming the range; the ceiling itself is a page.
        for limit in [0, 201] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call(
                    "prs.threads.list",
                    json!({ "number": number, "limit": limit }),
                ),
                Some(TOKEN),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("limit must be 1..=200"),
                "{body}"
            );
        }
        let page = body_get(
            &app,
            "prs.threads.list",
            json!({ "number": number, "limit": 200 }),
        )
        .await;
        assert_eq!(
            page["result"],
            json!({ "head_tree": head_tree, "threads": [], "next": null }),
            "an empty PR is one empty page with no cursor: {page}"
        );

        // Three threads; the first grows to 25 posts through reply, whose
        // own answer stays the WHOLE thread (the window is the list's only).
        for id in 1..=3u64 {
            let created = write(
                &app,
                &operator,
                "prs.threads.create",
                json!({ "number": number, "body": format!("thread {id}") }),
            )
            .await;
            assert_eq!(created["id"], id, "{created}");
        }
        let mut whole = JsonValue::Null;
        for seq in 2..=25u64 {
            whole = write(
                &app,
                &operator,
                "prs.threads.reply",
                json!({ "number": number, "thread": 1, "body": format!("post {seq}") }),
            )
            .await;
        }
        assert_eq!(whole["posts"].as_array().unwrap().len(), 25, "{whole}");
        assert!(
            whole.get("posts_truncated").is_none(),
            "a write answer is the stored thread, never a summary: {whole}"
        );

        // Page one at limit 2: threads 1 and 2, the cursor on the second.
        let page = body_get(
            &app,
            "prs.threads.list",
            json!({ "number": number, "limit": 2 }),
        )
        .await;
        assert_eq!(ids(&page), [1, 2], "{page}");
        assert_eq!(page["result"]["next"], 2, "{page}");
        assert_eq!(page["result"]["head_tree"], head_tree, "{page}");
        let listed = page["result"]["threads"].as_array().unwrap();
        // The 25-post thread comes as the NEWEST 20, oldest first, flagged...
        assert_eq!(listed[0]["posts_truncated"], true, "{page}");
        let seqs: Vec<u64> = listed[0]["posts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|post| post["seq"].as_u64().unwrap())
            .collect();
        assert_eq!(seqs, (6..=25).collect::<Vec<_>>(), "{page}");
        // ...and a one-post thread whole, unflagged.
        assert_eq!(listed[1]["posts"].as_array().unwrap().len(), 1, "{page}");
        assert_eq!(listed[1]["posts_truncated"], false, "{page}");

        // The page behind the cursor holds the rest and ends the walk.
        let page = body_get(
            &app,
            "prs.threads.list",
            json!({ "number": number, "limit": 2, "after": 2 }),
        )
        .await;
        assert_eq!(ids(&page), [3], "{page}");
        assert_eq!(page["result"]["next"], JsonValue::Null, "{page}");
        assert_eq!(page["result"]["head_tree"], head_tree, "{page}");
        // A cursor past the end is an empty page, and the default page
        // (50) holds all three.
        let page = body_get(
            &app,
            "prs.threads.list",
            json!({ "number": number, "limit": 2, "after": 3 }),
        )
        .await;
        assert_eq!(page["result"]["threads"], json!([]), "{page}");
        assert_eq!(page["result"]["next"], JsonValue::Null, "{page}");
        let page = body_get(&app, "prs.threads.list", json!({ "number": number })).await;
        assert_eq!(ids(&page), [1, 2, 3], "{page}");
        assert_eq!(page["result"]["next"], JsonValue::Null, "{page}");
        // A page whose limit equals the remaining rows is the LAST page:
        // the probe row does not exist, so no cursor comes back.
        let page = body_get(
            &app,
            "prs.threads.list",
            json!({ "number": number, "limit": 3 }),
        )
        .await;
        assert_eq!(ids(&page), [1, 2, 3], "{page}");
        assert_eq!(page["result"]["next"], JsonValue::Null, "{page}");

        // Exactly the window is not truncated: the third thread at 20 posts.
        for seq in 2..=20u64 {
            write(
                &app,
                &operator,
                "prs.threads.reply",
                json!({ "number": number, "thread": 3, "body": format!("post {seq}") }),
            )
            .await;
        }
        let page = body_get(&app, "prs.threads.list", json!({ "number": number })).await;
        let listed = page["result"]["threads"].as_array().unwrap();
        assert_eq!(listed[2]["posts"].as_array().unwrap().len(), 20, "{page}");
        assert_eq!(listed[2]["posts_truncated"], false, "{page}");
        assert_eq!(listed[0]["posts_truncated"], true, "{page}");

        // The one-thread read answers every post: the stored thread, whole.
        let got = body_get(
            &app,
            "prs.threads.get",
            json!({ "number": number, "thread": 1 }),
        )
        .await;
        assert_eq!(
            got["result"], whole,
            "every post, the write answer's thread: {got}"
        );
        assert_eq!(
            got["result"]["posts"].as_array().unwrap().len(),
            25,
            "{got}"
        );
        // A reader reaches it (a read capability).
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.threads.get", json!({ "number": number, "thread": 1 })),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get("error").is_none(), "{body}");
        assert_eq!(body["result"]["id"], 1, "{body}");
        // An unknown id is the typed 404 with the reply / resolve message.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.threads.get",
                json!({ "number": number, "thread": 999 }),
            ),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 404, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains(&format!("thread #999 of pull request #{number} not found")),
            "the typed 404's own message: {body}"
        );

        // A closed request reads like an open one: its list pages and its
        // thread reads whole (the thread is seeded through the store, as
        // the writes refuse a closed request).
        let open_record = state.pr_store.get(number).await.unwrap().unwrap();
        let closed = state
            .pr_store
            .create(PrRecord {
                number: 0,
                state: "closed".to_string(),
                ..open_record
            })
            .await
            .unwrap();
        state
            .review_store
            .create_thread(closed.number, "op", None, "landed", 1, None)
            .await
            .unwrap();
        let listed = body_get(&app, "prs.threads.list", json!({ "number": closed.number })).await;
        assert_eq!(ids(&listed), [1], "{listed}");
        assert_eq!(
            listed["result"]["threads"][0]["posts_truncated"], false,
            "{listed}"
        );
        let got = body_get(
            &app,
            "prs.threads.get",
            json!({ "number": closed.number, "thread": 1 }),
        )
        .await;
        assert_eq!(got["result"]["posts"][0]["body"], "landed", "{got}");
        assert!(
            got["result"].get("posts_truncated").is_none(),
            "a single-thread answer is the stored thread: {got}"
        );
    }

    // --- merge status: the merge gate previewed (slice 5b) ---

    async fn read_merge_status(app: &Router, token: &str, number: u64) -> JsonValue {
        let (status, body) = post(
            app,
            RPC_PATH,
            call("prs.mergeStatus", json!({ "number": number })),
            Some(token),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["result"].clone()
    }

    fn check_entry<'a>(result: &'a JsonValue, id: &str) -> &'a JsonValue {
        result["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"].as_str() == Some(id))
            .unwrap_or_else(|| panic!("missing check '{id}': {result}"))
    }

    /// Row counts of the object tables: (blobs, trees). Used to prove a
    /// read-only preview -- and a blocked merge -- leaves the store untouched.
    fn object_row_counts(state: &AppState) -> (u64, u64) {
        use redb::{ReadableDatabase, ReadableTableMetadata};
        let txn = state.db.begin_read().expect("object row count read txn");
        let rows = |name: &'static str| -> u64 {
            let definition = redb::TableDefinition::<&[u8], &[u8]>::new(name);
            match txn.open_table(definition) {
                Ok(table) => table.len().expect("object table length"),
                // A table the store never created yet counts as empty; any
                // other error is a real failure and must not read as zero.
                Err(redb::TableError::TableDoesNotExist(_)) => 0,
                Err(error) => panic!("object table {name} unreadable: {error}"),
            }
        };
        (rows("blobs"), rows("trees"))
    }

    fn check_ids(result: &JsonValue) -> Vec<&str> {
        result["checks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["id"].as_str().unwrap())
            .collect()
    }

    async fn head_tree_hash(state: &AppState, workspace: &str) -> String {
        let ws = state
            .workspace_manager()
            .unwrap()
            .get(workspace)
            .await
            .unwrap()
            .unwrap();
        state
            .snapshot_store()
            .unwrap()
            .get(&ws.head)
            .await
            .unwrap()
            .tree_hash
    }

    /// A bootstrap PR -- the base workspace head is the `noa_empty` sentinel
    /// a brand-new manual repo carries -- previews MERGEABLE: the gate reads
    /// the default policy off the empty trunk instead of answering the typed
    /// 404 the missing snapshot behind the sentinel used to produce.
    #[tokio::test]
    async fn a_bootstrap_pr_previews_mergeable_on_the_empty_sentinel_trunk() {
        let (_tmp, app, _reader, operator, state) = fixture_with_operator().await;
        put_workspace(&state, "master", &SnapshotId("noa_empty".to_string())).await;
        let head_tree = put_tree(&state, vec![blob_entry("scene.json", "aaa")]).await;
        let head_snap = put_snapshot(&state, &head_tree, "import", 2).await;
        put_workspace(&state, "import", &head_snap).await;
        let number = put_pr(&state, "noa_empty", "import", "open", None).await;

        let result = read_merge_status(&app, &operator, number).await;
        assert_eq!(result["mergeable"], true, "{result}");
        assert_eq!(
            check_entry(&result, "snapshots")["detail"],
            "empty baseline: the pinned base is the noa_empty sentinel",
            "{result}"
        );
    }

    /// One open PR over a BASE tree carrying `base_policy` and a HEAD tree
    /// carrying `head_policy` (None = the same policy blob, Some("") =
    /// deleted on the head, Some(text) = replaced).
    async fn seed_policy_pr(state: &AppState, base_policy: &str, head_policy: Option<&str>) -> u64 {
        let base_blob = put_blob(state, base_policy.as_bytes().to_vec()).await;
        let base_tree = put_tree(
            state,
            vec![
                blob_entry("a.txt", "111"),
                blob_entry(".noa/policy.toml", &base_blob),
            ],
        )
        .await;
        let mut head_entries = vec![blob_entry("a.txt", "111")];
        match head_policy {
            None => head_entries.push(blob_entry(".noa/policy.toml", &base_blob)),
            Some("") => {}
            Some(text) => {
                let blob = put_blob(state, text.as_bytes().to_vec()).await;
                head_entries.push(blob_entry(".noa/policy.toml", &blob));
            }
        }
        let head_tree = put_tree(state, head_entries).await;
        let base_snap = put_snapshot(state, &base_tree, "master", 1000).await;
        let head_snap = put_snapshot(state, &head_tree, "feat-x", 2000).await;
        put_workspace(state, "master", &base_snap).await;
        put_workspace(state, "feat-x", &head_snap).await;
        put_pr(state, &base_snap.0, "feat-x", "open", None).await
    }

    async fn approve_head(state: &AppState, number: u64, reviewer: &str) {
        let head = head_tree_hash(state, "feat-x").await;
        state
            .review_store
            .set_review(number, reviewer, ReviewVerdict::Approved, &head, 1, None)
            .await
            .unwrap();
    }

    /// Ready PR -- approvals met, no verify claim required, clean merge:
    /// every applicable check is ok and the result is mergeable. A reader
    /// gets the same preview; the preview writes nothing.
    #[tokio::test]
    async fn merge_status_reports_a_ready_merge_with_every_check_ok() {
        let (_tmp, app, reader, state) = fixture().await;
        let number = seed_policy_pr(&state, "[merge]\nrequired_approvals = 1\n", None).await;
        approve_head(&state, number, "bob").await;

        let before_preview = object_row_counts(&state);
        let status = read_merge_status(&app, TOKEN, number).await;
        assert_eq!(status["mergeable"], true, "{status}");
        assert_eq!(status["conflicts"], json!([]));
        assert_eq!(status["blocking"], json!([]));
        assert_eq!(
            check_ids(&status),
            [
                "state_open",
                "workspaces",
                "snapshots",
                "policy_readable",
                "verify_claim",
                "approvals",
                "conflicts",
                "policy_preserved",
            ]
        );
        for check in status["checks"].as_array().unwrap() {
            assert_eq!(check["ok"], true, "{check}");
        }
        assert_eq!(check_entry(&status, "verify_claim")["detail"], "no gate");
        assert_eq!(
            check_entry(&status, "approvals")["detail"],
            "1 of 1 approvals, 0 change requests"
        );
        // Still open: evaluating the gate does not merge or advance anything.
        let record = state.pr_store.get(number).await.unwrap().unwrap();
        assert_eq!(record.state, "open");
        assert!(record.merge_snapshot.is_none());
        // The preview is READ-ONLY: it buffers the merged tree in memory and
        // leaves the object tables exactly as they were.
        let after_preview = object_row_counts(&state);
        assert_eq!(
            after_preview, before_preview,
            "a read-only preview must not write object rows"
        );
        // A reader previews the same gate and writes nothing either.
        let reader_status = read_merge_status(&app, &reader, number).await;
        assert_eq!(reader_status, status);
        assert_eq!(object_row_counts(&state), before_preview);

        // The real merge now flushes the buffered objects and lands the tree:
        // the preview's flush path works and the merged snapshot points at
        // objects that exist in the store.
        let (http, body) = post(
            &app,
            RPC_PATH,
            call("prs.merge", json!({ "number": number, "squash": true })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(http, StatusCode::OK, "{body}");
        assert!(body.get("error").is_none(), "{body}");
        assert_eq!(body["result"]["state"], "merged", "{body}");
        let merged = state.pr_store.get(number).await.unwrap().unwrap();
        let snapshot_id = merged
            .merge_snapshot
            .clone()
            .expect("the merge recorded its snapshot");
        let snapshot = state
            .snapshot_store()
            .unwrap()
            .get(&crate::snapshot::SnapshotId(snapshot_id))
            .await
            .unwrap();
        assert!(
            state
                .object_store()
                .unwrap()
                .has_tree(&TreeId(snapshot.tree_hash.clone()))
                .await
                .unwrap(),
            "the merged tree is persisted by the merge, not the preview"
        );
        assert!(
            object_row_counts(&state).1 > before_preview.1,
            "the merge persisted the merged tree rows"
        );
    }

    /// Conflicts: mergeable false, the colliding path in `conflicts`, the
    /// `conflicts` check false -- and the merge lane still answers the same
    /// 409 shape with those paths.
    #[tokio::test]
    async fn merge_status_reports_a_conflict_and_merge_still_answers_409() {
        let (_tmp, app, _reader, state) = fixture().await;
        let base_tree = put_tree(&state, vec![blob_entry("a.txt", "111")]).await;
        let base_snap = put_snapshot(&state, &base_tree, "master", 1000).await;
        let number = put_pr(&state, &base_snap.0, "feat-x", "open", None).await;
        let ours_tree = put_tree(&state, vec![blob_entry("a.txt", "333")]).await;
        let theirs_tree = put_tree(&state, vec![blob_entry("a.txt", "444")]).await;
        let ours = put_snapshot(&state, &ours_tree, "master", 2000).await;
        let theirs = put_snapshot(&state, &theirs_tree, "feat-x", 2000).await;
        put_workspace(&state, "master", &ours).await;
        put_workspace(&state, "feat-x", &theirs).await;
        let before = object_row_counts(&state);

        let status = read_merge_status(&app, TOKEN, number).await;
        assert_eq!(status["mergeable"], false, "{status}");
        assert_eq!(status["conflicts"], json!(["a.txt"]), "{status}");
        assert_eq!(
            check_ids(&status),
            [
                "state_open",
                "workspaces",
                "snapshots",
                "policy_readable",
                "verify_claim",
                "approvals",
                "conflicts",
            ]
        );
        // No [merge] table: both gates report "no gate" and the
        // policy-preservation check does not apply.
        assert_eq!(check_entry(&status, "verify_claim")["detail"], "no gate");
        assert_eq!(check_entry(&status, "approvals")["detail"], "no gate");
        let conflicts = check_entry(&status, "conflicts");
        assert_eq!(conflicts["ok"], false, "{status}");
        assert_eq!(conflicts["detail"], "merge conflict in PR #1");
        assert_eq!(status["blocking"], json!(["merge conflict in PR #1"]));

        let (http, body) = post(
            &app,
            RPC_PATH,
            call("prs.merge", json!({ "number": number, "squash": true })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(http, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 409, "{body}");
        assert_eq!(
            body["error"]["data"]["conflicts"],
            json!(["a.txt"]),
            "{body}"
        );
        assert_eq!(body["error"]["message"], "merge conflict in PR #1");
        assert_eq!(
            state.pr_store.get(number).await.unwrap().unwrap().state,
            "open"
        );
        // Neither the conflict preview nor the refused merge wrote an object
        // row (the conflict is detected against the buffered store).
        assert_eq!(
            object_row_counts(&state),
            before,
            "a conflict preview and a refused merge write no object rows"
        );
    }

    /// Unmet approvals: the approvals check carries the gate's blocking text
    /// and the merge lane still answers 422 with the same `blocking` array.
    #[tokio::test]
    async fn merge_status_reports_unmet_approvals_and_merge_keeps_its_422_blocking() {
        let (_tmp, app, _reader, state) = fixture().await;
        let number = seed_policy_pr(&state, "[merge]\nrequired_approvals = 1\n", None).await;

        let before = object_row_counts(&state);
        let status = read_merge_status(&app, TOKEN, number).await;
        assert_eq!(status["mergeable"], false, "{status}");
        let approvals = check_entry(&status, "approvals");
        assert_eq!(approvals["ok"], false, "{status}");
        assert_eq!(approvals["detail"], "needs 1 more approval");
        assert_eq!(status["blocking"], json!(["needs 1 more approval"]));
        assert_eq!(status["conflicts"], json!([]));
        assert_eq!(check_entry(&status, "policy_preserved")["ok"], true);

        let (http, body) = post(
            &app,
            RPC_PATH,
            call("prs.merge", json!({ "number": number, "squash": true })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(http, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 422, "{body}");
        assert_eq!(
            body["error"]["message"],
            "merge blocked: needs 1 more approval (0 of 1 approvals, 0 change requests)"
        );
        assert_eq!(
            body["error"]["data"]["blocking"],
            json!(["needs 1 more approval"]),
            "{body}"
        );
        // A merge refused by the review gate still runs the conflict check,
        // but writes no merged tree (the buffered store is dropped).
        assert_eq!(
            object_row_counts(&state),
            before,
            "a review-blocked merge writes no object rows"
        );
    }

    /// The verify-claim gate: false and named while the claim is missing,
    /// ok once a kind=verify run on the head tree identity exists.
    #[tokio::test]
    async fn merge_status_reports_the_verify_claim_gate() {
        let (_tmp, app, _reader, state) = fixture().await;
        let number = seed_policy_pr(&state, "[merge]\nrequire_verify_claim = true\n", None).await;
        let head = head_tree_hash(&state, "feat-x").await;

        let missing = read_merge_status(&app, TOKEN, number).await;
        assert_eq!(missing["mergeable"], false, "{missing}");
        let verify = check_entry(&missing, "verify_claim");
        assert_eq!(verify["ok"], false, "{missing}");
        let detail = verify["detail"].as_str().unwrap();
        assert!(detail.contains("no verification claim"), "{detail}");
        assert!(detail.contains(&head), "{detail}");
        assert_eq!(missing["blocking"], json!([detail]));

        let repo = state.pr_store.get(number).await.unwrap().unwrap().repo;
        state
            .run_registry
            .record(RunRecord {
                repo,
                number: 0,
                head_sha: head,
                kind: "verify".to_string(),
                status: "success".to_string(),
                actor: "verify-bot".to_string(),
                started_us: 1,
                finished_us: Some(2),
                log_ref: None,
                summary: None,
            })
            .await
            .unwrap();
        let claimed = read_merge_status(&app, TOKEN, number).await;
        assert_eq!(claimed["mergeable"], true, "{claimed}");
        assert_eq!(check_entry(&claimed, "verify_claim")["ok"], true);
        assert_eq!(
            check_entry(&claimed, "verify_claim")["detail"],
            "verification claim present"
        );
    }

    /// A malformed base policy is a failed `policy_readable` check, never an
    /// error; the merge lane still answers the same 422 fail-closed.
    #[tokio::test]
    async fn merge_status_reports_a_malformed_base_policy_as_a_check() {
        let (_tmp, app, _reader, state) = fixture().await;
        let number = seed_policy_pr(&state, "[merge]\nrequired_approvals = \"one\"\n", None).await;

        let status = read_merge_status(&app, TOKEN, number).await;
        assert_eq!(status["mergeable"], false, "{status}");
        assert_eq!(
            check_ids(&status),
            ["state_open", "workspaces", "snapshots", "policy_readable"]
        );
        let policy = check_entry(&status, "policy_readable");
        assert_eq!(policy["ok"], false, "{status}");
        let detail = policy["detail"].as_str().unwrap();
        assert!(detail.starts_with("base policy is unreadable"), "{detail}");
        assert!(detail.contains(".noa/policy.toml"), "{detail}");
        assert_eq!(status["blocking"], json!([detail]));

        let (http, body) = post(
            &app,
            RPC_PATH,
            call("prs.merge", json!({ "number": number, "squash": true })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(http, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 422, "{body}");
        let message = body["error"]["message"].as_str().unwrap();
        assert!(
            message.starts_with("merge blocked: base policy is unreadable"),
            "{message}"
        );
    }

    /// A request no longer open reports `state_open` false and stops there.
    #[tokio::test]
    async fn merge_status_reports_a_closed_or_merged_request_as_not_open() {
        let (_tmp, app, _reader, state) = fixture().await;
        let tree = put_tree(&state, vec![blob_entry("a.txt", "111")]).await;
        let snap = put_snapshot(&state, &tree, "master", 1000).await;
        put_workspace(&state, "master", &snap).await;
        put_workspace(&state, "feat-x", &snap).await;
        for pr_state in ["closed", "merged"] {
            let number = put_pr(&state, &snap.0, "feat-x", pr_state, None).await;
            let status = read_merge_status(&app, TOKEN, number).await;
            assert_eq!(status["mergeable"], false, "{pr_state}: {status}");
            assert_eq!(check_ids(&status), ["state_open"], "{pr_state}: {status}");
            let open = check_entry(&status, "state_open");
            assert_eq!(open["ok"], false, "{pr_state}: {status}");
            assert_eq!(
                open["detail"],
                format!("PR #{number} is not open (state: {pr_state})")
            );
        }
    }

    /// A clean merge that would land a weaker policy fails the
    /// `policy_preserved` check; the merge lane still answers the same 422.
    #[tokio::test]
    async fn merge_status_reports_a_weakening_merge_on_the_policy_preserved_check() {
        let (_tmp, app, _reader, state) = fixture().await;
        let number = seed_policy_pr(
            &state,
            "[merge]\nrequired_approvals = 1\n",
            Some("[merge]\nrequired_approvals = 0\n"),
        )
        .await;
        approve_head(&state, number, "bob").await;

        let status = read_merge_status(&app, TOKEN, number).await;
        assert_eq!(status["mergeable"], false, "{status}");
        assert_eq!(check_entry(&status, "approvals")["ok"], true, "{status}");
        let preserved = check_entry(&status, "policy_preserved");
        assert_eq!(preserved["ok"], false, "{status}");
        assert_eq!(
            preserved["detail"],
            "this merge would weaken .noa/policy.toml (required_approvals 1 -> 0)"
        );
        assert_eq!(
            status["blocking"],
            json!(["this merge would weaken .noa/policy.toml (required_approvals 1 -> 0)"])
        );

        let (http, body) = post(
            &app,
            RPC_PATH,
            call("prs.merge", json!({ "number": number, "squash": true })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(http, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 422, "{body}");
        assert_eq!(
            body["error"]["message"],
            "merge blocked: this merge would weaken .noa/policy.toml (required_approvals 1 -> 0)"
        );
    }

    /// A missing workspace is a failed `workspaces` check, not an error.
    #[tokio::test]
    async fn merge_status_reports_a_missing_workspace_as_a_check_not_an_error() {
        let (_tmp, app, _reader, state) = fixture().await;
        let tree = put_tree(&state, vec![blob_entry("a.txt", "111")]).await;
        let snap = put_snapshot(&state, &tree, "master", 1000).await;
        put_workspace(&state, "master", &snap).await;
        let number = put_pr(&state, &snap.0, "feat-x", "open", None).await;

        let (http, body) = post(
            &app,
            RPC_PATH,
            call("prs.mergeStatus", json!({ "number": number })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(http, StatusCode::OK, "{body}");
        assert!(body.get("error").is_none(), "{body}");
        let status = body["result"].clone();
        assert_eq!(status["mergeable"], false, "{status}");
        assert_eq!(check_ids(&status), ["state_open", "workspaces"]);
        let workspaces = check_entry(&status, "workspaces");
        assert_eq!(workspaces["ok"], false);
        assert_eq!(workspaces["detail"], "head workspace not found: feat-x");
    }

    /// An unknown request is the typed 404 on the merge-status read too.
    #[tokio::test]
    async fn merge_status_answers_the_typed_404_for_an_unknown_request() {
        let (_tmp, app, reader) = service().await;
        for token in [TOKEN, reader.as_str()] {
            let (http, body) = post(
                &app,
                RPC_PATH,
                call("prs.mergeStatus", json!({ "number": 999 })),
                Some(token),
            )
            .await;
            assert_eq!(http, StatusCode::OK, "{body}");
            assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
            assert_eq!(body["error"]["data"]["http_status"], 404, "{body}");
        }
    }

    /// A client-supplied `author` never chooses whose comment or verdict a
    /// write records: both write rows stamp the CONNECTION identity, so a
    /// forged name cannot be planted beside a gate that counts per author.
    #[tokio::test]
    async fn a_client_supplied_author_is_ignored_on_both_write_rows() {
        let (_tmp, app, _reader, operator, state) = fixture_with_operator().await;
        let number = seed_reviewable_pr(&state).await;

        for (method, params) in [
            (
                "prs.comments.create",
                json!({ "number": number, "body": "hi", "author": "bootstrap" }),
            ),
            (
                "prs.review.submit",
                json!({ "number": number, "verdict": "approved", "author": "someone-else" }),
            ),
        ] {
            let (status, body) = post(&app, RPC_PATH, call(method, params), Some(&operator)).await;
            assert_eq!(status, StatusCode::OK, "{method}: {body}");
            assert!(body.get("error").is_none(), "{method}: {body}");
            assert_eq!(body["result"]["author"], "op", "{method}: {body}");
        }
        // And the stored rows agree.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.comments.list", json!({ "number": number })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["result"]["comments"][0]["author"], "op");
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.reviews.list", json!({ "number": number })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["result"]["reviews"][0]["author"], "op");
    }

    /// A merged or closed request is immutable history: both write rows
    /// refuse with INVALID_PARAMS and nothing is stored, while the reads
    /// keep answering.
    #[tokio::test]
    async fn review_writes_are_refused_once_the_request_is_not_open() {
        let (_tmp, app, _reader, operator, state) = fixture_with_operator().await;
        let tree = put_tree(&state, vec![blob_entry("a.txt", "111")]).await;
        let snap = put_snapshot(&state, &tree, "master", 1000).await;
        put_workspace(&state, "master", &snap).await;
        put_workspace(&state, "feat-x", &snap).await;
        let merged = put_pr(&state, &snap.0, "feat-x", "merged", None).await;
        let closed = put_pr(&state, &snap.0, "feat-x", "closed", None).await;

        for number in [merged, closed] {
            for (method, params) in [
                (
                    "prs.comments.create",
                    json!({ "number": number, "body": "late" }),
                ),
                (
                    "prs.review.submit",
                    json!({ "number": number, "verdict": "approved" }),
                ),
            ] {
                let (status, body) =
                    post(&app, RPC_PATH, call(method, params), Some(&operator)).await;
                assert_eq!(status, StatusCode::OK, "{method}: {body}");
                assert_eq!(
                    body["error"]["code"],
                    error_codes::INVALID_PARAMS,
                    "{method}: {body}"
                );
                assert!(
                    body["error"]["message"]
                        .as_str()
                        .unwrap_or_default()
                        .contains("PR is not open (state: "),
                    "{method}: {body}"
                );
            }
            assert!(state
                .review_store
                .list_comments(number)
                .await
                .unwrap()
                .is_empty());
            assert!(state
                .review_store
                .list_reviews(number)
                .await
                .unwrap()
                .is_empty());
            let (status, body) = post(
                &app,
                RPC_PATH,
                call("prs.comments.list", json!({ "number": number })),
                Some(TOKEN),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body["result"]["comments"].as_array().unwrap().len(), 0);
            let summary = read_summary(&app, TOKEN, number).await;
            assert_eq!(summary["approvals"], 0);
        }
    }

    /// A merged PR is immutable history, but its discussion stays
    /// readable: the reads answer, the summary still names the policy.
    #[tokio::test]
    async fn the_review_reads_of_a_merged_pr_still_answer() {
        let (_tmp, app, _reader, state) = fixture().await;
        let tree = put_tree(&state, vec![blob_entry("a.txt", "111")]).await;
        let snap = put_snapshot(&state, &tree, "master", 1000).await;
        put_workspace(&state, "master", &snap).await;
        put_workspace(&state, "feat-x", &snap).await;
        let number = put_pr(&state, &snap.0, "feat-x", "merged", None).await;
        state
            .review_store
            .add_comment(number, "op", "landed", 5, None)
            .await
            .unwrap();
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.comments.list", json!({ "number": number })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["comments"][0]["body"], "landed");
        let summary = read_summary(&app, TOKEN, number).await;
        assert_eq!(summary["required"], 0);
    }

    // --- repo refs and commit history (slice 3e) ---

    /// `repos.refs.list` derives branches from `mirror/<repo>/<rest>` (not
    /// starting with `tags/`) and tags from `mirror/<repo>/tags/<tag>`:
    /// default branch first then alphabetical, tags alphabetical, a dangling
    /// branch kept with `head_commit: null`, and an unknown repo a typed 404.
    #[tokio::test]
    async fn repo_refs_list_derives_branches_and_tags_with_dangling_null_head() {
        let (_tmp, app, _reader, state) = fixture().await;
        state
            .repo_registry
            .register("demo", None, Some("main"), "mirror")
            .await
            .unwrap();
        let tree = put_tree(&state, vec![blob_entry("a.txt", "111")]).await;
        let main = put_commit(&state, &tree, &[], "main", "initial", 1000).await;
        let feature = put_commit(
            &state,
            &tree,
            std::slice::from_ref(&main),
            "feature/x",
            "feature work",
            2000,
        )
        .await;
        put_ref(&state, "mirror/demo/zeta", &main).await;
        put_ref(&state, "mirror/demo/main", &main).await;
        put_ref(&state, "mirror/demo/feature/x", &feature).await;
        put_ref(&state, "mirror/demo/tags/v1", &main).await;
        put_ref(&state, "mirror/demo/tags/beta", &feature).await;
        // The mirror's PR-head namespace is not a branch either.
        put_ref(&state, "mirror/demo/pr/7", &feature).await;
        put_ref(
            &state,
            "mirror/demo/stale",
            &SnapshotId("noa_missing".to_string()),
        )
        .await;
        // Another repo's mirror refs and manual `<repo>/<branch>` refs must
        // not appear under this repo.
        put_ref(&state, "mirror/demo-other/main", &main).await;
        put_ref(&state, "demo/main", &main).await;

        let (status, body) = post(
            &app,
            RPC_PATH,
            call("repos.refs.list", json!({ "repo": "demo" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let result = &body["result"];
        assert_eq!(result["repo"], "demo");
        assert_eq!(result["default_branch"], "main");
        let branches = result["branches"].as_array().unwrap();
        let names: Vec<&str> = branches
            .iter()
            .map(|branch| branch["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["main", "feature/x", "stale", "zeta"]);
        // Default branch first, then alphabetical: the first row's tip is a
        // compact commit view without the duplicated `id` field.
        let head = &branches[0]["head_commit"];
        assert_eq!(head["snapshot"], main.0.as_str());
        assert_eq!(head["tree_hash"], tree.as_str());
        assert_eq!(head["parents"], json!([]));
        assert_eq!(head["workspace"], "main");
        assert_eq!(head["author"], "lab");
        assert_eq!(head["timestamp"], 1000);
        assert_eq!(head["message"], "initial");
        assert!(
            head.get("id").is_none(),
            "CommitView must not duplicate id: {head}"
        );
        assert_eq!(branches[1]["snapshot"], feature.0.as_str());
        assert_eq!(branches[1]["head_commit"]["message"], "feature work");
        // Dangling ref: the row stays and head_commit is null.
        assert_eq!(branches[2]["snapshot"], "noa_missing");
        assert!(branches[2]["head_commit"].is_null(), "{branches:?}");
        let tags = result["tags"].as_array().unwrap();
        let tag_names: Vec<&str> = tags
            .iter()
            .map(|tag| tag["name"].as_str().unwrap())
            .collect();
        assert_eq!(tag_names, ["beta", "v1"]);
        assert_eq!(tags[0]["snapshot"], feature.0.as_str());
        assert_eq!(tags[1]["snapshot"], main.0.as_str());

        // Unknown repo: typed 404.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("repos.refs.list", json!({ "repo": "absent" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS);
        assert_eq!(body["error"]["data"]["http_status"], 404);
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("not registered"),
            "{body}"
        );
        assert!(body.get("result").is_none(), "{body}");
    }

    /// `repos.commits` walks EVERY parent from the tip (BFS, deduped), answers
    /// newest timestamp first, pages with `limit` and sets `truncated` when
    /// more commits are reachable; `ref` resolves as a branch then a tag,
    /// defaults to the default branch, and unknown refs/repos, bad limits and
    /// dangling tips are typed errors.
    #[tokio::test]
    async fn repo_commits_walks_the_dag_newest_first_and_pages_by_limit() {
        let (_tmp, app, _reader, state) = fixture().await;
        state
            .repo_registry
            .register("demo", None, Some("main"), "mirror")
            .await
            .unwrap();
        let tree = put_tree(&state, vec![blob_entry("a.txt", "111")]).await;
        let root = put_commit(&state, &tree, &[], "main", "root", 1000).await;
        let side = put_commit(
            &state,
            &tree,
            std::slice::from_ref(&root),
            "side",
            "side",
            2000,
        )
        .await;
        let main_tip = put_commit(
            &state,
            &tree,
            std::slice::from_ref(&root),
            "main",
            "main tip",
            2500,
        )
        .await;
        // A child whose timestamp is OLDER than its parent: the walk must sort
        // by timestamp (newest first), not by BFS discovery order.
        let merge = put_commit(
            &state,
            &tree,
            &[main_tip.clone(), side.clone()],
            "main",
            "merge",
            3000,
        )
        .await;
        let late_child = put_commit(
            &state,
            &tree,
            std::slice::from_ref(&merge),
            "main",
            "backdated child",
            1500,
        )
        .await;
        put_ref(&state, "mirror/demo/main", &late_child).await;
        put_ref(&state, "mirror/demo/tags/v1", &side).await;

        let (status, body) = post(
            &app,
            RPC_PATH,
            call("repos.commits", json!({ "repo": "demo" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let result = &body["result"];
        assert_eq!(result["repo"], "demo");
        assert_eq!(result["ref"], "main");
        assert_eq!(result["truncated"], false);
        let commits = result["commits"].as_array().unwrap();
        let order: Vec<&str> = commits
            .iter()
            .map(|commit| commit["snapshot"].as_str().unwrap())
            .collect();
        assert_eq!(
            order,
            [
                merge.0.as_str(),
                main_tip.0.as_str(),
                side.0.as_str(),
                late_child.0.as_str(),
                root.0.as_str(),
            ]
        );
        // The merge commit keeps BOTH parents in its compact view.
        assert_eq!(commits[0]["parents"], json!([main_tip.0, side.0]));
        assert_eq!(commits[0]["message"], "merge");
        assert_eq!(commits[0]["workspace"], "main");
        assert_eq!(commits[0]["author"], "lab");
        assert_eq!(commits[0]["timestamp"], 3000);
        assert!(commits[0].get("id").is_none(), "{}", commits[0]);

        // limit 2: first two, truncated = true (more reachable than returned).
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("repos.commits", json!({ "repo": "demo", "limit": 2 })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["commits"].as_array().unwrap().len(), 2);
        assert_eq!(body["result"]["truncated"], true);
        assert_eq!(body["result"]["commits"][0]["snapshot"], merge.0.as_str());
        assert_eq!(
            body["result"]["commits"][1]["snapshot"],
            main_tip.0.as_str()
        );

        // A tag ref resolves the tag form; the result echoes the ref used.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("repos.commits", json!({ "repo": "demo", "ref": "v1" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["ref"], "v1");
        let tag_order: Vec<&str> = body["result"]["commits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|commit| commit["snapshot"].as_str().unwrap())
            .collect();
        assert_eq!(tag_order, [side.0.as_str(), root.0.as_str()]);

        // An empty-snapshot head is a real empty branch; a dangling tip is 404;
        // a missing ancestor ends that branch of the walk without failing.
        put_ref(
            &state,
            "mirror/demo/empty",
            &SnapshotId("noa_empty".to_string()),
        )
        .await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("repos.commits", json!({ "repo": "demo", "ref": "empty" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["commits"], json!([]));
        assert_eq!(body["result"]["truncated"], false);

        let orphan = put_commit(
            &state,
            &tree,
            &[SnapshotId("noa_lost".to_string())],
            "main",
            "orphan",
            4000,
        )
        .await;
        put_ref(&state, "mirror/demo/orphan", &orphan).await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("repos.commits", json!({ "repo": "demo", "ref": "orphan" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["commits"].as_array().unwrap().len(), 1);
        assert_eq!(body["result"]["commits"][0]["snapshot"], orphan.0.as_str());

        put_ref(
            &state,
            "mirror/demo/dangling",
            &SnapshotId("noa_missing".to_string()),
        )
        .await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "repos.commits",
                json!({ "repo": "demo", "ref": "dangling" }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS);
        assert_eq!(body["error"]["data"]["http_status"], 404);

        // Unknown ref and unknown repo are typed 404s naming the gap.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "repos.commits",
                json!({ "repo": "demo", "ref": "no-such-ref" }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS);
        assert_eq!(body["error"]["data"]["http_status"], 404);
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("no-such-ref"),
            "{body}"
        );
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("repos.commits", json!({ "repo": "absent" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS);
        assert_eq!(body["error"]["data"]["http_status"], 404);
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("not registered"),
            "{body}"
        );

        // The DEFAULT limit is 30: a 31-commit chain answers 30 and truncated.
        let chain_tree = put_tree(&state, vec![blob_entry("chain.txt", "222")]).await;
        let mut chain_tip = put_commit(&state, &chain_tree, &[], "chain", "c0", 10_000).await;
        for step in 1..31u64 {
            chain_tip = put_commit(
                &state,
                &chain_tree,
                std::slice::from_ref(&chain_tip),
                "chain",
                &format!("c{step}"),
                10_000 + step,
            )
            .await;
        }
        put_ref(&state, "mirror/demo/chain", &chain_tip).await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("repos.commits", json!({ "repo": "demo", "ref": "chain" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["result"]["commits"].as_array().unwrap().len(),
            DEFAULT_REPO_COMMITS_LIMIT,
            "{body}"
        );
        assert_eq!(body["result"]["truncated"], true, "{body}");

        // limit 0 and above the 200 ceiling are INVALID_PARAMS, not clamped.
        for limit in [0usize, 201] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call("repos.commits", json!({ "repo": "demo", "limit": limit })),
                Some(TOKEN),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{limit}: {body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "limit {limit}: {body}"
            );
            assert!(body.get("result").is_none(), "limit {limit}: {body}");
        }
    }

    // --- labels: the catalog and the request's attachments ---

    /// The catalog labels plus one open PR for the label lane.
    async fn seed_labels(state: &AppState) -> u64 {
        state
            .label_store
            .create("bug", "#dc2626", Some("something is broken"), None)
            .await
            .unwrap();
        state
            .label_store
            .create("docs", "#059669", None, None)
            .await
            .unwrap();
        seed_reviewable_pr(state).await
    }

    /// A reader reads both list methods and the guard refuses all three
    /// writes (-32005) before any handler; an operator writes: create the
    /// catalog row, replace the request's set, list it back, and deleting the
    /// catalog row cascades the attachment away in the same transaction.
    #[tokio::test]
    async fn a_reader_reads_labels_and_the_guard_refuses_the_writes() {
        let (_tmp, app, reader, operator, state) = fixture_with_operator().await;
        let number = seed_labels(&state).await;

        // Both list methods answer a reader.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("labels.list", json!({})),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let names: Vec<&str> = body["result"]["labels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|label| label["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["bug", "docs"], "{body}");
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.labels.list", json!({ "number": number })),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["result"]["labels"].as_array().unwrap().len(),
            0,
            "{body}"
        );

        // All three writes are refused by the guard: -32005, naming the
        // capability, before the handler is reached.
        for (method, params) in [
            ("labels.create", json!({ "name": "x", "color": "#2563eb" })),
            ("labels.delete", json!({ "name": "bug" })),
            (
                "prs.labels.set",
                json!({ "number": number, "labels": ["bug"] }),
            ),
        ] {
            let (status, body) = post(&app, RPC_PATH, call(method, params), Some(&reader)).await;
            assert_eq!(status, StatusCode::OK, "{method}: {body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::AUTH_ERROR,
                "{method}: {body}"
            );
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("lacks 'write'"),
                "{method}: {body}"
            );
        }
        // Nothing a refused call asked to write landed.
        let (_, body) = post(&app, RPC_PATH, call("labels.list", json!({})), Some(TOKEN)).await;
        assert_eq!(body["result"]["labels"].as_array().unwrap().len(), 2);
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("prs.labels.list", json!({ "number": number })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(body["result"]["labels"].as_array().unwrap().len(), 0);

        // An operator writes: the name and colour are stored canonical.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "labels.create",
                json!({ "name": "UI", "color": "#7C3AED", "description": "  frontend  " }),
            ),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["name"], "ui", "{body}");
        assert_eq!(body["result"]["color"], "#7c3aed", "{body}");
        assert_eq!(body["result"]["description"], "frontend", "{body}");

        // Setting replaces the whole set: duplicates collapse, sorted by name.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.labels.set",
                json!({ "number": number, "labels": ["ui", "bug", "bug"] }),
            ),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let names: Vec<&str> = body["result"]["labels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|label| label["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["bug", "ui"], "{body}");
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.labels.list", json!({ "number": number })),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let names: Vec<&str> = body["result"]["labels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|label| label["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["bug", "ui"], "{body}");

        // A second set replaces the first.
        let (_, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.labels.set",
                json!({ "number": number, "labels": ["docs"] }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(
            body["result"]["labels"].as_array().unwrap().len(),
            1,
            "{body}"
        );

        // Deleting the catalog row cascades: the PR loses 'docs' in the same
        // write transaction, and the name is matched case-insensitively.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("labels.delete", json!({ "name": "DOCS" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"], json!({ "deleted": true }), "{body}");
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("prs.labels.list", json!({ "number": number })),
            Some(&reader),
        )
        .await;
        assert_eq!(
            body["result"]["labels"].as_array().unwrap().len(),
            0,
            "{body}"
        );

        // Deleting an unknown label is the typed 404, naming it.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("labels.delete", json!({ "name": "docs" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 404, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("docs"),
            "{body}"
        );
    }

    /// The lane's refusals: bad names and colours and duplicates are
    /// INVALID_PARAMS carrying the store's message; setting an unknown label
    /// names it and leaves the previous set standing; an unknown PR is the
    /// typed 404 on both prs.labels.* methods.
    #[tokio::test]
    async fn label_writes_validate_params_and_refuse_unknown_names() {
        let (_tmp, app, _reader, _operator, state) = fixture_with_operator().await;
        let number = seed_labels(&state).await;

        for (params, needle) in [
            (
                json!({ "name": "bad name", "color": "#2563eb" }),
                "must match",
            ),
            (json!({ "name": "ok", "color": "blue" }), "#rrggbb"),
            (
                json!({ "name": "BUG", "color": "#2563eb" }),
                "already exists",
            ),
        ] {
            let (status, body) =
                post(&app, RPC_PATH, call("labels.create", params), Some(TOKEN)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(needle),
                "{body}"
            );
        }

        // Set first, then a set with an unknown name: the unknown one is
        // named, nothing is written, and the previous set stands.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.labels.set",
                json!({ "number": number, "labels": ["bug"] }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.labels.set",
                json!({ "number": number, "labels": ["docs", "nope"] }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("'nope'"),
            "{body}"
        );
        assert!(body.get("result").is_none(), "{body}");
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("prs.labels.list", json!({ "number": number })),
            Some(TOKEN),
        )
        .await;
        let names: Vec<&str> = body["result"]["labels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|label| label["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["bug"], "{body}");

        // Unknown PR: both prs.labels.* methods are the typed 404.
        for (method, params) in [
            ("prs.labels.list", json!({ "number": 999 })),
            ("prs.labels.set", json!({ "number": 999, "labels": [] })),
        ] {
            let (status, body) = post(&app, RPC_PATH, call(method, params), Some(TOKEN)).await;
            assert_eq!(status, StatusCode::OK, "{method}: {body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{method}: {body}"
            );
            assert_eq!(
                body["error"]["data"]["http_status"], 404,
                "{method}: {body}"
            );
        }
    }

    /// The merge-request list's bulk label read: a reader can call it; a
    /// duplicate number collapses, an unknown number is SKIPPED (never
    /// failing the batch), entries sort by number and each carries that
    /// request's labels (empty for a request with none); more than
    /// [`MAX_BULK_LABEL_PRS`] numbers is INVALID_PARAMS stating the cap.
    #[tokio::test]
    async fn prs_labels_bulk_reads_the_list_and_skips_unknown_numbers() {
        let (_tmp, app, reader, operator, state) = fixture_with_operator().await;
        let labelled = seed_labels(&state).await;
        let bare = seed_reviewable_pr(&state).await;
        assert!(bare > labelled, "seed order numbers the requests apart");
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.labels.set",
                json!({ "number": labelled, "labels": ["docs", "bug"] }),
            ),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["result"]["labels"].as_array().unwrap().len(),
            2,
            "{body}"
        );

        // Duplicates collapse and the unknown number is skipped: the three
        // stored requests (two real, one unknown) answer two sorted entries.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.labels.bulk",
                json!({ "numbers": [bare, 999, labelled, labelled] }),
            ),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let entries = body["result"]["entries"].as_array().unwrap();
        let numbers: Vec<u64> = entries
            .iter()
            .map(|entry| entry["number"].as_u64().unwrap())
            .collect();
        assert_eq!(numbers, [labelled, bare], "{body}");
        let names = |entry: &JsonValue| -> Vec<String> {
            entry["labels"]
                .as_array()
                .unwrap()
                .iter()
                .map(|label| label["name"].as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(names(&entries[0]), ["bug", "docs"], "{body}");
        assert!(names(&entries[1]).is_empty(), "{body}");

        // Above the cap is INVALID_PARAMS stating the cap; the cap itself is
        // accepted (unknown numbers skip, so the entries are empty).
        let over: Vec<u64> = (0..=MAX_BULK_LABEL_PRS as u64).collect();
        assert_eq!(over.len(), MAX_BULK_LABEL_PRS + 1);
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.labels.bulk", json!({ "numbers": over })),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        let cap = format!("{MAX_BULK_LABEL_PRS}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains(cap.as_str()),
            "{body}"
        );
        assert!(body.get("result").is_none(), "{body}");

        // The cap counts the RAW input, before any dedupe: 201 numbers that
        // collapse to one are still refused (the cap bounds the request the
        // client sent, not what the server would keep).
        let repeated = vec![7u64; MAX_BULK_LABEL_PRS + 1];
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("prs.labels.bulk", json!({ "numbers": repeated })),
            Some(&reader),
        )
        .await;
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");

        let at_cap: Vec<u64> = (1000..1000 + MAX_BULK_LABEL_PRS as u64).collect();
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("prs.labels.bulk", json!({ "numbers": at_cap })),
            Some(&reader),
        )
        .await;
        assert_eq!(
            body["result"]["entries"].as_array().unwrap().len(),
            0,
            "{body}"
        );
    }

    // --- milestones: the catalog and the request's one milestone ---

    /// Two catalog milestones plus one open PR for the milestone lane.
    async fn seed_milestones(state: &AppState) -> u64 {
        state
            .milestone_store
            .create(
                "v1",
                "Version 1",
                Some("first cut"),
                Some(1_800_000_000_000_000),
                None,
            )
            .await
            .unwrap();
        state
            .milestone_store
            .create("v2", "Version 2", None, None, None)
            .await
            .unwrap();
        seed_reviewable_pr(state).await
    }

    /// A reader reads both list methods and the guard refuses all four
    /// writes (-32005) before any handler; an operator then creates a
    /// catalog row, points the request at it and reads it back through
    /// `prs.get`, and clearing answers a record whose field is null.
    #[tokio::test]
    async fn a_reader_reads_milestones_and_the_guard_refuses_the_writes() {
        let (_tmp, app, reader, operator, state) = fixture_with_operator().await;
        let number = seed_milestones(&state).await;

        // Both reads answer a reader.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("milestones.list", json!({})),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let names: Vec<&str> = body["result"]["milestones"]
            .as_array()
            .unwrap()
            .iter()
            .map(|milestone| milestone["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["v1", "v2"], "{body}");
        assert_eq!(body["result"]["milestones"][0]["title"], "Version 1");
        assert_eq!(
            body["result"]["milestones"][0]["due_us"],
            1_800_000_000_000_000u64
        );
        assert_eq!(body["result"]["milestones"][0]["state"], "open");
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.milestone.bulk", json!({ "numbers": [number] })),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["result"]["entries"][0]["milestone"],
            JsonValue::Null,
            "{body}"
        );

        // Every write is refused by the guard before the handler runs.
        for (method, params) in [
            ("milestones.create", json!({ "name": "x", "title": "X" })),
            ("milestones.update", json!({ "name": "v1", "title": "X" })),
            ("milestones.delete", json!({ "name": "v1" })),
            (
                "prs.milestone.set",
                json!({ "number": number, "milestone": "v1" }),
            ),
        ] {
            let (status, body) = post(&app, RPC_PATH, call(method, params), Some(&reader)).await;
            assert_eq!(status, StatusCode::OK, "{method}: {body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::AUTH_ERROR,
                "{method}: {body}"
            );
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("lacks 'write'"),
                "{method}: {body}"
            );
        }
        // Nothing a refused call asked to write landed.
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("milestones.list", json!({})),
            Some(TOKEN),
        )
        .await;
        assert_eq!(body["result"]["milestones"].as_array().unwrap().len(), 2);
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("prs.get", json!({ "number": number })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(body["result"]["milestone"], JsonValue::Null, "{body}");

        // An operator creates a catalog row: name and title are stored
        // canonical, and the record's optional fields ride the answer.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "milestones.create",
                json!({ "name": "V3", "title": "  Version 3  ", "due_us": 1_900_000_000_000_000u64 }),
            ),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["name"], "v3", "{body}");
        assert_eq!(body["result"]["title"], "Version 3", "{body}");
        assert_eq!(body["result"]["state"], "open");
        assert_eq!(body["result"]["due_us"], 1_900_000_000_000_000u64);
        assert!(body["result"].get("description").is_none(), "{body}");

        // The round trip: set, read the record back through prs.get, clear.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.milestone.set",
                json!({ "number": number, "milestone": "V1" }),
            ),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["number"], number, "the answer is the record");
        assert_eq!(body["result"]["milestone"], "v1", "stored canonical");
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.get", json!({ "number": number })),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["milestone"], "v1", "{body}");
        // Absent means clear, the same as an explicit null.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.milestone.set", json!({ "number": number })),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["milestone"], JsonValue::Null, "{body}");
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("prs.get", json!({ "number": number })),
            Some(&reader),
        )
        .await;
        assert_eq!(body["result"]["milestone"], JsonValue::Null, "{body}");
    }

    /// The lane's refusals: bad names, a blank title and duplicates are
    /// INVALID_PARAMS carrying the store's message; an unknown milestone on
    /// `prs.milestone.set` is named and leaves the record untouched; an
    /// unknown request on `prs.milestone.set` and an unknown milestone on
    /// `milestones.update` / `milestones.delete` are the typed 404.
    #[tokio::test]
    async fn milestone_writes_validate_params_and_refuse_unknown_names() {
        let (_tmp, app, _reader, _operator, state) = fixture_with_operator().await;
        let number = seed_milestones(&state).await;

        for (params, needle) in [
            (json!({ "name": "bad name", "title": "X" }), "must match"),
            (
                json!({ "name": "x", "title": "   " }),
                "title must not be empty",
            ),
            (json!({ "name": "V1", "title": "X" }), "already exists"),
        ] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call("milestones.create", params),
                Some(TOKEN),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(needle),
                "{body}"
            );
        }
        let listed = body_get(&app, "milestones.list", json!({})).await;
        assert_eq!(
            listed["result"]["milestones"].as_array().unwrap().len(),
            2,
            "{listed}"
        );

        // Set first, then an unknown milestone: named, nothing written, the
        // previous value stands.
        let (_, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.milestone.set",
                json!({ "number": number, "milestone": "v1" }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(body["result"]["milestone"], "v1", "{body}");
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.milestone.set",
                json!({ "number": number, "milestone": "nope" }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("'nope'"),
            "{body}"
        );
        assert!(body.get("result").is_none(), "{body}");
        let record = body_get(&app, "prs.get", json!({ "number": number })).await;
        assert_eq!(record["result"]["milestone"], "v1", "{record}");

        // Unknown targets are the typed 404 on every one-name method.
        for (method, params) in [
            (
                "prs.milestone.set",
                json!({ "number": 999, "milestone": "v1" }),
            ),
            ("milestones.update", json!({ "name": "nope", "title": "X" })),
            ("milestones.delete", json!({ "name": "nope" })),
        ] {
            let (status, body) = post(&app, RPC_PATH, call(method, params), Some(TOKEN)).await;
            assert_eq!(status, StatusCode::OK, "{method}: {body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{method}: {body}"
            );
            assert_eq!(
                body["error"]["data"]["http_status"], 404,
                "{method}: {body}"
            );
        }
        // A bad state spelling is refused by the params parse.
        let (_, body) = post(
            &app,
            RPC_PATH,
            call(
                "milestones.update",
                json!({ "name": "v1", "state": "archived" }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
    }

    /// POST one call and return the whole body (the status is asserted OK).
    async fn body_get(app: &Router, method: &str, params: JsonValue) -> JsonValue {
        let (status, body) = post(app, RPC_PATH, call(method, params), Some(TOKEN)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get("error").is_none(), "{method}: {body}");
        body
    }

    /// `milestones.update` changes only the fields it carries, an explicit
    /// `null` clears the optional ones, and the state moves both ways.
    #[tokio::test]
    async fn milestones_update_changes_only_given_fields_and_null_clears() {
        let (_tmp, app, _reader, _operator, state) = fixture_with_operator().await;
        seed_milestones(&state).await;

        // Title only: the rest stands.
        let body = body_get(
            &app,
            "milestones.update",
            json!({ "name": "V1", "title": "Version one" }),
        )
        .await;
        assert_eq!(body["result"]["title"], "Version one", "{body}");
        assert_eq!(body["result"]["description"], "first cut", "{body}");
        assert_eq!(body["result"]["due_us"], 1_800_000_000_000_000u64);
        assert_eq!(body["result"]["state"], "open");

        // Close, then reopen.
        let body = body_get(
            &app,
            "milestones.update",
            json!({ "name": "v1", "state": "closed" }),
        )
        .await;
        assert_eq!(body["result"]["state"], "closed", "{body}");
        assert_eq!(body["result"]["title"], "Version one", "{body}");
        let listed = body_get(&app, "milestones.list", json!({})).await;
        assert_eq!(listed["result"]["milestones"][0]["state"], "closed");
        let body = body_get(
            &app,
            "milestones.update",
            json!({ "name": "v1", "state": "open" }),
        )
        .await;
        assert_eq!(body["result"]["state"], "open", "{body}");

        // Explicit nulls clear both optional fields; the title stands.
        let body = body_get(
            &app,
            "milestones.update",
            json!({ "name": "v1", "description": null, "due_us": null }),
        )
        .await;
        assert!(body["result"].get("description").is_none(), "{body}");
        assert!(body["result"].get("due_us").is_none(), "{body}");
        assert_eq!(body["result"]["title"], "Version one", "{body}");
        let listed = body_get(&app, "milestones.list", json!({})).await;
        let v1 = &listed["result"]["milestones"][0];
        assert!(v1.get("description").is_none(), "{listed}");
        assert!(v1.get("due_us").is_none(), "{listed}");

        // A new description and due date set them again.
        let body = body_get(
            &app,
            "milestones.update",
            json!({ "name": "v1", "description": "second cut", "due_us": 42 }),
        )
        .await;
        assert_eq!(body["result"]["description"], "second cut", "{body}");
        assert_eq!(body["result"]["due_us"], 42);

        // A refused edit (blank title) changes nothing.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "milestones.update",
                json!({ "name": "v1", "title": " ", "description": "kept out" }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        let listed = body_get(&app, "milestones.list", json!({})).await;
        assert_eq!(listed["result"]["milestones"][0]["title"], "Version one");
        assert_eq!(
            listed["result"]["milestones"][0]["description"],
            "second cut"
        );
    }

    /// Deleting a catalog milestone cascades -- every request naming it has
    /// the field cleared in the same transaction -- and the answer reports
    /// how many; `prs.list` filters on the field before it paginates.
    #[tokio::test]
    async fn milestones_delete_cascades_and_reports_how_many_requests_it_cleared() {
        let (_tmp, app, _reader, operator, state) = fixture_with_operator().await;
        let first = seed_milestones(&state).await;
        let second = seed_reviewable_pr(&state).await;
        let third = seed_reviewable_pr(&state).await;
        for (number, milestone) in [(first, "v1"), (second, "v1"), (third, "v2")] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call(
                    "prs.milestone.set",
                    json!({ "number": number, "milestone": milestone }),
                ),
                Some(&operator),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["result"]["milestone"], milestone, "{body}");
        }

        // The filter: only the matching requests, newest first like every
        // list; the empty spelling is no filter; an unknown one is empty.
        let listed = body_get(&app, "prs.list", json!({ "milestone": "v1" })).await;
        let numbers: Vec<u64> = listed["result"]
            .as_array()
            .unwrap()
            .iter()
            .map(|record| record["number"].as_u64().unwrap())
            .collect();
        assert_eq!(numbers, [second, first], "{listed}");
        let all = body_get(&app, "prs.list", json!({ "milestone": "" })).await;
        assert_eq!(all["result"].as_array().unwrap().len(), 3);
        let composed = body_get(
            &app,
            "prs.list",
            json!({ "milestone": "v1", "state": "merged" }),
        )
        .await;
        assert_eq!(composed["result"].as_array().unwrap().len(), 0);
        let none = body_get(&app, "prs.list", json!({ "milestone": "v9" })).await;
        assert_eq!(none["result"].as_array().unwrap().len(), 0);

        // Deleting v1 clears exactly the two requests that named it.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("milestones.delete", json!({ "name": "V1" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["result"],
            json!({ "deleted": true, "cleared_requests": 2 }),
            "{body}"
        );
        for number in [first, second] {
            let record = body_get(&app, "prs.get", json!({ "number": number })).await;
            assert_eq!(record["result"]["milestone"], JsonValue::Null, "{record}");
        }
        let third_record = body_get(&app, "prs.get", json!({ "number": third })).await;
        assert_eq!(third_record["result"]["milestone"], "v2", "untouched");
        let after = body_get(&app, "prs.list", json!({ "milestone": "v1" })).await;
        assert_eq!(after["result"].as_array().unwrap().len(), 0);
        let listed = body_get(&app, "milestones.list", json!({})).await;
        let names: Vec<&str> = listed["result"]["milestones"]
            .as_array()
            .unwrap()
            .iter()
            .map(|milestone| milestone["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["v2"], "{listed}");

        // Re-creating the name must not resurrect it on any request.
        state
            .milestone_store
            .create("v1", "Version one again", None, None, None)
            .await
            .unwrap();
        let record = body_get(&app, "prs.get", json!({ "number": first })).await;
        assert_eq!(record["result"]["milestone"], JsonValue::Null, "{record}");

        // Deleting v2 clears the one request that named it.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("milestones.delete", json!({ "name": "v2" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["cleared_requests"], 1, "{body}");
        let record = body_get(&app, "prs.get", json!({ "number": third })).await;
        assert_eq!(record["result"]["milestone"], JsonValue::Null, "{record}");

        // A milestone no request names deletes with a zero count.
        state
            .milestone_store
            .create("v3", "Version 3", None, None, None)
            .await
            .unwrap();
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("milestones.delete", json!({ "name": "v3" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["result"],
            json!({ "deleted": true, "cleared_requests": 0 }),
            "{body}"
        );
    }

    /// The merge-request list's bulk milestone read mirrors the labels.bulk
    /// rules exactly: a reader can call it, duplicates collapse, an unknown
    /// number is SKIPPED, entries sort by number with `null` for a request
    /// with none, and the cap counts the RAW input before any dedupe.
    #[tokio::test]
    async fn prs_milestone_bulk_mirrors_the_labels_bulk_rules() {
        let (_tmp, app, reader, operator, state) = fixture_with_operator().await;
        let pointed = seed_milestones(&state).await;
        let bare = seed_reviewable_pr(&state).await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.milestone.set",
                json!({ "number": pointed, "milestone": "v2" }),
            ),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.milestone.bulk",
                json!({ "numbers": [bare, 999, pointed, pointed] }),
            ),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["result"],
            json!({ "entries": [
                { "number": pointed, "milestone": "v2" },
                { "number": bare, "milestone": null },
            ] }),
            "{body}"
        );

        // Above the cap is INVALID_PARAMS stating the cap; the cap counts
        // the raw input before dedupe; exactly at the cap is accepted.
        let over: Vec<u64> = (0..=MAX_BULK_MILESTONE_PRS as u64).collect();
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("prs.milestone.bulk", json!({ "numbers": over })),
            Some(&reader),
        )
        .await;
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert_eq!(
            MAX_BULK_MILESTONE_PRS, MAX_BULK_LABEL_PRS,
            "the same ceiling"
        );
        let repeated = vec![7u64; MAX_BULK_MILESTONE_PRS + 1];
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("prs.milestone.bulk", json!({ "numbers": repeated })),
            Some(&reader),
        )
        .await;
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        let at_cap: Vec<u64> = (1000..1000 + MAX_BULK_MILESTONE_PRS as u64).collect();
        let body = body_get(&app, "prs.milestone.bulk", json!({ "numbers": at_cap })).await;
        assert_eq!(
            body["result"]["entries"].as_array().unwrap().len(),
            0,
            "{body}"
        );
    }

    /// Both PR write lanes share ONE spelling rule: a request created with a
    /// padded title and description is STORED trimmed, and an over-long
    /// title is refused at create exactly as `prs.update` refuses it -- so a
    /// record this lane writes can always be edited afterwards (a padded
    /// legacy title would light Save on an untouched form).
    #[tokio::test]
    async fn prs_create_stores_the_canonical_spelling_and_refuses_an_over_long_title() {
        let (_tmp, app, _reader, _operator, state) = fixture_with_operator().await;
        // The create lane needs a base and a head workspace to point at.
        let tree = put_tree(&state, vec![blob_entry("a.txt", "111")]).await;
        let snap = put_snapshot(&state, &tree, "master", 1000).await;
        put_workspace(&state, "master", &snap).await;
        put_workspace(&state, "feat-x", &snap).await;
        let request = |title: &str, body: &str| {
            json!({
                "title": title,
                "body": body,
                "base": "master",
                "head": "feat-x",
                "author": "noa",
            })
        };
        let (status, created) = post(
            &app,
            RPC_PATH,
            call("prs.create", request("  Ship it  ", "  Details  ")),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{created}");
        assert!(created.get("error").is_none(), "{created}");
        let number = created["result"]["number"].as_u64().unwrap();
        let stored = state.pr_store.get(number).await.unwrap().unwrap();
        assert_eq!(stored.title, "Ship it");
        assert_eq!(stored.body, "Details");

        for (title, named) in [
            ("   ", "must not be empty"),
            (&"x".repeat(201), "at most 200 are allowed"),
        ] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call("prs.create", request(title, "")),
                Some(TOKEN),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(named),
                "{body}"
            );
        }
    }

    /// `prs.create` carries an optional `milestone`: a catalog name lands
    /// on the new record (stored canonical); an unknown one is refused by
    /// name and creates nothing.
    #[tokio::test]
    async fn prs_create_accepts_a_catalog_milestone_and_refuses_an_unknown_one() {
        let (_tmp, app, _reader, _operator, state) = fixture_with_operator().await;
        seed_milestones(&state).await;
        let create = |milestone: Option<&str>| {
            let mut params = json!({
                "title": "Ship it",
                "body": "",
                "base": "master",
                "head": "feat-x",
                "author": "noa",
            });
            if let Some(milestone) = milestone {
                params["milestone"] = json!(milestone);
            }
            params
        };
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.create", create(Some("V2"))),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get("error").is_none(), "{body}");
        assert_eq!(body["result"]["milestone"], "v2", "{body}");

        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.create", create(Some("nope"))),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 400, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("unknown milestone 'nope'"),
            "{body}"
        );
        let listed = body_get(&app, "prs.list", json!({})).await;
        assert_eq!(listed["result"].as_array().unwrap().len(), 2, "{listed}");

        // Without the member the record simply carries none.
        let body = body_get(&app, "prs.create", create(None)).await;
        assert_eq!(body["result"]["milestone"], JsonValue::Null, "{body}");
    }

    // --- people: the request's assignee and reviewers ---

    /// POST one REST call with a bearer and return the status plus body.
    async fn rest(app: &Router, method: &str, uri: &str, bearer: &str) -> (StatusCode, JsonValue) {
        let response = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method(method)
                    .uri(uri)
                    .header("authorization", format!("Bearer {bearer}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(JsonValue::Null),
        )
    }

    /// A reader reads both people bulk methods and the guard refuses both
    /// writes (-32005) before any handler; an operator then assigns,
    /// replaces the reviewer list (distinct, sorted, blanks dropped) and
    /// clears both fields, each answer being the stored `PrRecord`.
    #[tokio::test]
    async fn a_reader_reads_people_and_the_guard_refuses_the_writes() {
        let (_tmp, app, reader, operator, state) = fixture_with_operator().await;
        let number = seed_reviewable_pr(&state).await;

        for (method, entry) in [
            (
                "prs.assignee.bulk",
                json!({ "number": number, "assignee": null }),
            ),
            (
                "prs.reviewers.bulk",
                json!({ "number": number, "reviewers": [] }),
            ),
        ] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call(method, json!({ "numbers": [number] })),
                Some(&reader),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{method}: {body}");
            assert_eq!(body["result"], json!({ "entries": [entry] }), "{method}");
        }

        // Every write is refused by the guard before the handler runs.
        for (method, params) in [
            (
                "prs.assignee.set",
                json!({ "number": number, "assignee": "viewer" }),
            ),
            (
                "prs.reviewers.set",
                json!({ "number": number, "reviewers": ["viewer"] }),
            ),
        ] {
            let (status, body) = post(&app, RPC_PATH, call(method, params), Some(&reader)).await;
            assert_eq!(status, StatusCode::OK, "{method}: {body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::AUTH_ERROR,
                "{method}: {body}"
            );
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("lacks 'write'"),
                "{method}: {body}"
            );
        }
        let record = body_get(&app, "prs.get", json!({ "number": number })).await;
        assert_eq!(record["result"]["assignee"], JsonValue::Null, "{record}");
        assert_eq!(record["result"]["reviewers"], json!([]), "{record}");

        // An operator assigns the reader: the answer IS the stored record.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.assignee.set",
                json!({ "number": number, "assignee": "viewer" }),
            ),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["number"], number, "{body}");
        assert_eq!(body["result"]["assignee"], "viewer", "{body}");
        let record = body_get(&app, "prs.get", json!({ "number": number })).await;
        assert_eq!(
            record["result"]["assignee"], "viewer",
            "read back as stored"
        );
        // The bootstrap identity is not a registry row and is still assignable.
        let body = body_get(
            &app,
            "prs.assignee.set",
            json!({ "number": number, "assignee": "bootstrap" }),
        )
        .await;
        assert_eq!(body["result"]["assignee"], "bootstrap", "{body}");

        // The reviewer list round-trips distinct, sorted and blank-free.
        let body = body_get(
            &app,
            "prs.reviewers.set",
            json!({ "number": number, "reviewers": ["viewer", "bootstrap", "viewer", "  "] }),
        )
        .await;
        assert_eq!(
            body["result"]["reviewers"],
            json!(["bootstrap", "viewer"]),
            "{body}"
        );
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.reviewers.bulk", json!({ "numbers": [number] })),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["result"],
            json!({ "entries": [{ "number": number, "reviewers": ["bootstrap", "viewer"] }] }),
            "{body}"
        );

        // Clearing: an absent member unassigns, an empty list clears.
        let body = body_get(&app, "prs.assignee.set", json!({ "number": number })).await;
        assert_eq!(body["result"]["assignee"], JsonValue::Null, "{body}");
        let body = body_get(
            &app,
            "prs.reviewers.set",
            json!({ "number": number, "reviewers": [] }),
        )
        .await;
        assert_eq!(body["result"]["reviewers"], json!([]), "{body}");
    }

    /// The people lane's refusals: an unknown assignee or reviewer, the
    /// request's own author as a reviewer, and more than ten raw entries
    /// are INVALID_PARAMS naming the reason, and every one leaves the
    /// record untouched; an unknown request is the typed 404 on both.
    #[tokio::test]
    async fn people_writes_refuse_unknown_users_the_author_and_the_cap() {
        let (_tmp, app, _reader, _operator, state) = fixture_with_operator().await;
        // The fixture's request was created by "lab".
        let number = seed_reviewable_pr(&state).await;

        for (params, needle) in [
            (
                json!({ "number": number, "assignee": "nope" }),
                "unknown user 'nope'",
            ),
            (
                json!({ "number": number, "reviewers": ["viewer", "lab"] }),
                "'lab' created this pull request and cannot be one of its reviewers",
            ),
            (
                json!({ "number": number, "reviewers": ["nope"] }),
                "unknown user 'nope'",
            ),
        ] {
            let method = if params.get("reviewers").is_some() {
                "prs.reviewers.set"
            } else {
                "prs.assignee.set"
            };
            let (status, body) = post(&app, RPC_PATH, call(method, params), Some(TOKEN)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(needle),
                "{body}"
            );
            assert!(body.get("result").is_none(), "{body}");
        }
        // Over the cap: eleven entries that collapse to ONE are still
        // refused, stating the cap (the cap counts the raw input).
        let repeated = vec!["viewer"; 11];
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.reviewers.set",
                json!({ "number": number, "reviewers": repeated }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("at most 10 reviewers"),
            "{body}"
        );
        let record = body_get(&app, "prs.get", json!({ "number": number })).await;
        assert_eq!(record["result"]["assignee"], JsonValue::Null, "{record}");
        assert_eq!(record["result"]["reviewers"], json!([]), "{record}");

        // Unknown targets are the typed 404 on both writes.
        for (method, params) in [
            (
                "prs.assignee.set",
                json!({ "number": 999, "assignee": "viewer" }),
            ),
            (
                "prs.reviewers.set",
                json!({ "number": 999, "reviewers": ["viewer"] }),
            ),
        ] {
            let (status, body) = post(&app, RPC_PATH, call(method, params), Some(TOKEN)).await;
            assert_eq!(status, StatusCode::OK, "{method}: {body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{method}: {body}"
            );
            assert_eq!(
                body["error"]["data"]["http_status"], 404,
                "{method}: {body}"
            );
        }
    }

    /// `prs.list` filters on both people fields before it paginates: the
    /// assignee is an exact match on the field, the reviewer a membership,
    /// they compose with each other and with `state`, the empty spelling is
    /// no filter, and the REST twin (`?assignee=` / `?reviewer=`) shares
    /// the param.
    #[tokio::test]
    async fn prs_list_filters_on_assignee_and_reviewer_before_paginating() {
        let (_tmp, app, _reader, _operator, state) = fixture_with_operator().await;
        let first = seed_reviewable_pr(&state).await;
        let second = seed_reviewable_pr(&state).await;
        let third = seed_reviewable_pr(&state).await;
        pr_people::set_assignee(&state, first, Some("viewer"), None)
            .await
            .unwrap()
            .unwrap();
        pr_people::set_reviewers(&state, first, &["op".to_string()], None)
            .await
            .unwrap()
            .unwrap();
        pr_people::set_assignee(&state, second, Some("viewer"), None)
            .await
            .unwrap()
            .unwrap();
        pr_people::set_reviewers(
            &state,
            second,
            &["op".to_string(), "bootstrap".to_string()],
            None,
        )
        .await
        .unwrap()
        .unwrap();
        pr_people::set_assignee(&state, third, Some("op"), None)
            .await
            .unwrap()
            .unwrap();

        let numbers = |body: &JsonValue| -> Vec<u64> {
            let rows = body["result"]
                .as_array()
                .unwrap_or_else(|| body.as_array().unwrap());
            rows.iter()
                .map(|record| record["number"].as_u64().unwrap())
                .collect()
        };
        let listed = body_get(&app, "prs.list", json!({ "assignee": "viewer" })).await;
        assert_eq!(
            numbers(&listed),
            [second, first],
            "newest first like every list"
        );
        let listed = body_get(&app, "prs.list", json!({ "reviewer": "op" })).await;
        assert_eq!(numbers(&listed), [second, first], "membership");
        let listed = body_get(&app, "prs.list", json!({ "reviewer": "bootstrap" })).await;
        assert_eq!(numbers(&listed), [second]);
        let listed = body_get(
            &app,
            "prs.list",
            json!({ "assignee": "viewer", "reviewer": "bootstrap" }),
        )
        .await;
        assert_eq!(numbers(&listed), [second], "the two compose");
        let listed = body_get(
            &app,
            "prs.list",
            json!({ "assignee": "viewer", "state": "merged" }),
        )
        .await;
        assert!(
            listed["result"].as_array().unwrap().is_empty(),
            "composes with state"
        );
        let all = body_get(&app, "prs.list", json!({ "assignee": "", "reviewer": "" })).await;
        assert_eq!(
            all["result"].as_array().unwrap().len(),
            3,
            "empty = no filter"
        );
        let none = body_get(&app, "prs.list", json!({ "reviewer": "nobody" })).await;
        assert!(none["result"].as_array().unwrap().is_empty());

        // The REST twin shares the param: the same filter, the same rows.
        let (status, body) = rest(&app, "GET", "/api/v1/prs?assignee=op", TOKEN).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(numbers(&body), [third]);
        let (status, body) = rest(&app, "GET", "/api/v1/prs?reviewer=op", TOKEN).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(numbers(&body), [second, first]);
        let (status, body) = rest(&app, "GET", "/api/v1/prs?assignee=viewer&limit=1", TOKEN).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            numbers(&body),
            [second],
            "the filter runs before the pagination: {body}"
        );
    }

    /// Both people bulk reads mirror the milestone.bulk rules exactly: a
    /// reader can call them, duplicates collapse, an unknown number is
    /// SKIPPED, entries sort by number, the cap counts the RAW input before
    /// any dedupe, and exactly at the cap is accepted.
    #[tokio::test]
    async fn prs_people_bulk_mirrors_the_milestone_bulk_rules() {
        let (_tmp, app, reader, operator, state) = fixture_with_operator().await;
        let assigned = seed_reviewable_pr(&state).await;
        let bare = seed_reviewable_pr(&state).await;
        assert!(bare > assigned, "seed order numbers the requests apart");
        body_get(
            &app,
            "prs.assignee.set",
            json!({ "number": assigned, "assignee": "viewer" }),
        )
        .await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.reviewers.set",
                json!({ "number": assigned, "reviewers": ["op"] }),
            ),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");

        for (method, entries) in [
            (
                "prs.assignee.bulk",
                json!([
                    { "number": assigned, "assignee": "viewer" },
                    { "number": bare, "assignee": null },
                ]),
            ),
            (
                "prs.reviewers.bulk",
                json!([
                    { "number": assigned, "reviewers": ["op"] },
                    { "number": bare, "reviewers": [] },
                ]),
            ),
        ] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call(
                    method,
                    json!({ "numbers": [bare, 999, assigned, assigned] }),
                ),
                Some(&reader),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{method}: {body}");
            assert_eq!(body["result"], json!({ "entries": entries }), "{method}");

            // Above the cap is INVALID_PARAMS; the cap counts the raw input;
            // exactly at the cap is accepted (unknown numbers skip).
            let over: Vec<u64> = (0..=MAX_BULK_PEOPLE_PRS as u64).collect();
            let (_, body) = post(
                &app,
                RPC_PATH,
                call(method, json!({ "numbers": over })),
                Some(&reader),
            )
            .await;
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{method}"
            );
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("at most 200"),
                "{method}: {body}"
            );
            let repeated = vec![7u64; MAX_BULK_PEOPLE_PRS + 1];
            let (_, body) = post(
                &app,
                RPC_PATH,
                call(method, json!({ "numbers": repeated })),
                Some(&reader),
            )
            .await;
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{method}"
            );
            let at_cap: Vec<u64> = (1000..1000 + MAX_BULK_PEOPLE_PRS as u64).collect();
            let body = body_get(&app, method, json!({ "numbers": at_cap })).await;
            assert_eq!(
                body["result"]["entries"].as_array().unwrap().len(),
                0,
                "{method}: {body}"
            );
        }
        assert_eq!(MAX_BULK_PEOPLE_PRS, MAX_BULK_LABEL_PRS, "the same ceiling");
    }

    /// `prs.create` carries an optional assignee and reviewer list under the
    /// same rules: known names land on the new record (reviewers distinct
    /// and sorted), an unknown assignee, the creator as a reviewer, or more
    /// than ten reviewers is refused by name as the replayed 400 and creates
    /// nothing (no record, no gap).
    #[tokio::test]
    async fn prs_create_accepts_people_and_refuses_unknown_names() {
        let (_tmp, app, _reader, _operator, state) = fixture_with_operator().await;
        seed_reviewable_pr(&state).await;
        let create = |assignee: Option<&str>, reviewers: &[&str]| {
            let mut params = json!({
                "title": "Ship it",
                "body": "",
                "base": "master",
                "head": "feat-x",
                "author": "noa",
            });
            if let Some(assignee) = assignee {
                params["assignee"] = json!(assignee);
            }
            if !reviewers.is_empty() {
                params["reviewers"] = json!(reviewers);
            }
            params
        };
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.create",
                create(Some("viewer"), &["viewer", "op", "op"]),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get("error").is_none(), "{body}");
        assert_eq!(body["result"]["assignee"], "viewer", "{body}");
        assert_eq!(
            body["result"]["reviewers"],
            json!(["op", "viewer"]),
            "distinct, sorted: {body}"
        );

        for (params, needle) in [
            (create(Some("nope"), &[]), "unknown user 'nope'"),
            (
                create(None, &["bootstrap"]),
                "'bootstrap' created this pull request and cannot be one of its reviewers",
            ),
            (create(None, &["nope"]), "unknown user 'nope'"),
            (create(None, &["op"; 11]), "at most 10 reviewers"),
        ] {
            let (status, body) =
                post(&app, RPC_PATH, call("prs.create", params), Some(TOKEN)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
            assert_eq!(body["error"]["data"]["http_status"], 400, "{body}");
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(needle),
                "{body}"
            );
        }
        // Nothing a refused create asked for landed: two records stand (the
        // seed and the one good create), and the next number is untouched
        // by the refusals.
        let listed = body_get(&app, "prs.list", json!({})).await;
        assert_eq!(listed["result"].as_array().unwrap().len(), 2, "{listed}");

        // Without the members the record carries nobody.
        let body = body_get(&app, "prs.create", create(None, &[])).await;
        assert_eq!(body["result"]["assignee"], JsonValue::Null, "{body}");
        assert_eq!(body["result"]["reviewers"], json!([]), "{body}");
    }

    /// Deleting a user cascades to every request that named them: the
    /// REST delete (admin) clears the assignee field and drops them from
    /// every reviewer list in the same transaction, the RPC reads (get,
    /// list filters, bulk) never show a dangling name afterwards, and a
    /// user re-created under the same name does not resurrect anywhere.
    #[tokio::test]
    async fn a_user_delete_leaves_no_dangling_name() {
        let (_tmp, app, _reader, operator, state) = fixture_with_operator().await;
        let first = seed_reviewable_pr(&state).await;
        let second = seed_reviewable_pr(&state).await;
        for (method, params) in [
            (
                "prs.assignee.set",
                json!({ "number": first, "assignee": "op" }),
            ),
            (
                "prs.reviewers.set",
                json!({ "number": first, "reviewers": ["op", "viewer"] }),
            ),
            (
                "prs.reviewers.set",
                json!({ "number": second, "reviewers": ["viewer"] }),
            ),
        ] {
            let (status, body) = post(&app, RPC_PATH, call(method, params), Some(&operator)).await;
            assert_eq!(status, StatusCode::OK, "{method}: {body}");
        }
        let assignees = body_get(
            &app,
            "prs.assignee.bulk",
            json!({ "numbers": [first, second] }),
        )
        .await;
        assert_eq!(assignees["result"]["entries"][0]["assignee"], "op");

        // Deleting a user through the store clears both fields in the same
        // transaction and reports both counts.
        let viewer = state
            .user_registry
            .delete("viewer", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            viewer,
            PeopleCascade {
                assignee: 0,
                reviewers: 2,
                verdicts: 0,
                comments: 0,
                threads: 0,
            }
        );
        // The REST delete cascades the same way (204, admin).
        let (status, _body) = rest(&app, "DELETE", "/api/v1/users/op", TOKEN).await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        for number in [first, second] {
            let record = body_get(&app, "prs.get", json!({ "number": number })).await;
            assert_eq!(record["result"]["assignee"], JsonValue::Null, "{record}");
            assert_eq!(record["result"]["reviewers"], json!([]), "{record}");
        }
        for params in [
            json!({ "assignee": "op" }),
            json!({ "reviewer": "viewer" }),
            json!({ "reviewer": "op" }),
        ] {
            let listed = body_get(&app, "prs.list", params).await;
            assert!(listed["result"].as_array().unwrap().is_empty(), "{listed}");
        }
        let assignees = body_get(
            &app,
            "prs.assignee.bulk",
            json!({ "numbers": [first, second] }),
        )
        .await;
        assert_eq!(
            assignees["result"],
            json!({ "entries": [
                { "number": first, "assignee": null },
                { "number": second, "assignee": null },
            ] }),
            "{assignees}"
        );
        let reviewers = body_get(
            &app,
            "prs.reviewers.bulk",
            json!({ "numbers": [first, second] }),
        )
        .await;
        assert_eq!(reviewers["result"]["entries"][0]["reviewers"], json!([]));

        // A user re-created under the same name must not resurrect on any
        // request that named them: the FIELDS are gone, not hidden. The
        // re-created name is assignable again.
        state
            .user_registry
            .create("op", "operator", None)
            .await
            .unwrap();
        let record = body_get(&app, "prs.get", json!({ "number": first })).await;
        assert_eq!(record["result"]["assignee"], JsonValue::Null, "{record}");
        let listed = body_get(&app, "prs.list", json!({ "assignee": "op" })).await;
        assert!(listed["result"].as_array().unwrap().is_empty());
    }

    /// Deleting a user removes their review verdicts and comments in the
    /// same transaction: a dead identity's approval no longer counts toward
    /// the summary and their change request no longer blocks.
    #[tokio::test]
    async fn a_user_delete_clears_their_verdicts_and_comments() {
        let (_tmp, app, _reader, operator, state) = fixture_with_operator().await;
        let number = seed_reviewable_pr(&state).await;
        // The operator casts a change request plus a comment on the request.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.review.submit",
                json!({ "number": number, "verdict": "changes_requested" }),
            ),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "prs.comments.create",
                json!({ "number": number, "body": "please fix" }),
            ),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let summary = body_get(&app, "prs.review.summary", json!({ "number": number })).await;
        assert_eq!(summary["result"]["changes_requested"], 1, "{summary}");
        let comments = body_get(&app, "prs.comments.list", json!({ "number": number })).await;
        assert_eq!(comments["result"]["comments"].as_array().unwrap().len(), 1);
        // Delete the operator (admin REST route): verdict, comment and any
        // people fields go together, and the counts name them.
        let (status, _body) = rest(&app, "DELETE", "/api/v1/users/op", TOKEN).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let summary = body_get(&app, "prs.review.summary", json!({ "number": number })).await;
        assert_eq!(summary["result"]["changes_requested"], 0, "{summary}");
        assert_eq!(summary["result"]["approvals"], 0, "{summary}");
        let comments = body_get(&app, "prs.comments.list", json!({ "number": number })).await;
        assert_eq!(comments["result"]["comments"], json!([]), "{comments}");
        let reviews = body_get(&app, "prs.reviews.list", json!({ "number": number })).await;
        assert_eq!(reviews["result"]["reviews"], json!([]), "{reviews}");

        // The counts the registry delete returns are the nonzero ones: one
        // verdict and one comment went with the operator.
        state
            .user_registry
            .create("dana", "operator", None)
            .await
            .unwrap();
        state
            .review_store
            .set_review(
                number,
                "dana",
                ReviewVerdict::Approved,
                &"x".repeat(64),
                1,
                None,
            )
            .await
            .unwrap();
        state
            .review_store
            .add_comment(number, "dana", "one more", 2, None)
            .await
            .unwrap();
        let dana = state
            .user_registry
            .delete("dana", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(dana.verdicts, 1, "one verdict cleared");
        assert_eq!(dana.comments, 1, "one comment cleared");
    }

    // --- the request's own title and description (slice 7d) -----------------

    /// `prs.update` edits the title and description in place: ONLY the given
    /// fields change (trimmed) and the stored record is the answer; equal
    /// fields and a no-field call are no-ops. A blank or over-long title and
    /// an over-long body are INVALID_PARAMS naming it with the record
    /// untouched; a MERGED request is immutable history and refused naming
    /// it, a CLOSED one is editable; an unknown number is the typed 404,
    /// blank title or not; and a reader is refused by the guard before any
    /// handler runs.
    #[tokio::test]
    async fn prs_update_edits_in_place_and_refuses_what_it_must() {
        let (_tmp, app, reader, operator, state) = fixture_with_operator().await;
        let open = put_pr(&state, "noa_base", "feat-x", "open", None).await;
        let closed = put_pr(&state, "noa_base", "feat-y", "closed", None).await;
        let merged = put_pr(&state, "noa_base", "feat-z", "merged", None).await;
        /// The stored record on the wire: `PrRecord` has no `PartialEq`.
        async fn wire(state: &AppState, number: u64) -> JsonValue {
            serde_json::to_value(state.pr_store.get(number).await.unwrap().unwrap()).unwrap()
        }

        // The guard refuses a reader before any handler runs; nothing lands.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.update", json!({ "number": open, "title": "Nope" })),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::AUTH_ERROR, "{body}");
        assert_eq!(
            state.pr_store.get(open).await.unwrap().unwrap().title,
            "diff fixture"
        );

        // Title only: trimmed, every other field as it was, the stored record
        // the answer.
        let answer = write(
            &app,
            &operator,
            "prs.update",
            json!({ "number": open, "title": "  Ship it now  " }),
        )
        .await;
        assert_eq!(answer["number"], open);
        assert_eq!(answer["title"], "Ship it now");
        assert_eq!(answer["state"], "open");
        assert_eq!(answer["head"], "feat-x");
        let stored = wire(&state, open).await;
        assert_eq!(stored["title"], "Ship it now");
        assert_eq!(stored["body"], "");

        // Body only, then both at once.
        let answer = write(
            &app,
            &operator,
            "prs.update",
            json!({ "number": open, "body": " With tests " }),
        )
        .await;
        assert_eq!(answer["title"], "Ship it now");
        assert_eq!(answer["body"], "With tests");
        let answer = write(
            &app,
            TOKEN,
            "prs.update",
            json!({ "number": open, "title": "Both", "body": "" }),
        )
        .await;
        assert_eq!(answer["title"], "Both");
        assert_eq!(answer["body"], "");

        // Equal fields (padded or not), explicit nulls and a no-field call
        // are no-ops: the same record back, nothing written.
        for params in [
            json!({ "number": open, "title": " Both " }),
            json!({ "number": open, "body": "" }),
            json!({ "number": open, "title": null, "body": null }),
            json!({ "number": open }),
        ] {
            let answer = write(&app, &operator, "prs.update", params.clone()).await;
            assert_eq!(answer["title"], "Both", "{params}");
            assert_eq!(answer["body"], "", "{params}");
        }
        let before = wire(&state, open).await;

        // A blank title, a 201-character title and an over-long body are
        // INVALID_PARAMS naming it, and nothing changes.
        for (params, needle) in [
            (
                json!({ "number": open, "title": "   " }),
                "pull request title must not be empty",
            ),
            (
                json!({ "number": open, "title": "a".repeat(pr_store::MAX_PR_TITLE_CHARS + 1) }),
                "at most 200",
            ),
            (
                json!({ "number": open, "body": "x".repeat(pr_store::MAX_PR_BODY_BYTES + 1) }),
                "at most 65536",
            ),
        ] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call("prs.update", params.clone()),
                Some(TOKEN),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{params}: {body}"
            );
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(needle),
                "{body}"
            );
            assert!(body.get("result").is_none(), "{body}");
        }
        assert_eq!(
            wire(&state, open).await,
            before,
            "a refused edit writes nothing"
        );

        // A MERGED request is immutable history: refused naming it, and the
        // state is decided before any field is looked at.
        for params in [
            json!({ "number": merged, "title": "Too late" }),
            json!({ "number": merged, "title": "   " }),
        ] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call("prs.update", params.clone()),
                Some(TOKEN),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{params}: {body}"
            );
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(&format!(
                        "pull request #{merged} is merged — merged history is immutable and cannot be edited"
                    )),
                "{body}"
            );
        }
        assert_eq!(
            state.pr_store.get(merged).await.unwrap().unwrap().title,
            "diff fixture"
        );

        // A CLOSED request is editable: a typo fix on it is legitimate,
        // and the edit moves no state.
        let answer = write(
            &app,
            &operator,
            "prs.update",
            json!({ "number": closed, "title": "A typo fixed" }),
        )
        .await;
        assert_eq!(answer["title"], "A typo fixed");
        assert_eq!(answer["state"], "closed");

        // Unknown numbers are the typed 404 -- a blank title or not, the
        // existence check comes first.
        for params in [
            json!({ "number": 999, "title": "x" }),
            json!({ "number": 999, "title": "   " }),
            json!({ "number": 999 }),
        ] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call("prs.update", params.clone()),
                Some(TOKEN),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{params}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{params}: {body}"
            );
            assert_eq!(
                body["error"]["data"]["http_status"], 404,
                "{params}: {body}"
            );
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("pull request #999"),
                "{body}"
            );
        }
    }

    /// A real edit appends exactly ONE `merge_request.updated`, attributed to
    /// the CONNECTION identity (the operator's name, the admin's
    /// `bootstrap`), on the request's subject and titled with the title as it
    /// stands after the edit; an equal-field call, a no-field call and a
    /// refused one append nothing.
    #[tokio::test]
    async fn prs_update_appends_its_event_once_per_real_change() {
        let (_tmp, app, _reader, state) = fixture().await;
        let (_entry, op) = state
            .user_registry
            .create("op", "operator", None)
            .await
            .unwrap();
        let (_entry, bob) = state
            .user_registry
            .create("bob", "operator", None)
            .await
            .unwrap();
        let number = put_pr(&state, "noa_base", "feat-x", "open", None).await;
        let subject = format!("merge_request:default:{number}");
        let event = |actor: &str| {
            (
                "merge_request.updated".to_string(),
                actor.to_string(),
                subject.clone(),
            )
        };

        // Title only.
        write(
            &app,
            &op,
            "prs.update",
            json!({ "number": number, "title": "Ship it now" }),
        )
        .await;
        assert_eq!(triples(&activity_log(&app, TOKEN).await), [event("op")]);
        assert_eq!(
            activity_log(&app, TOKEN).await[0]["title"],
            "Ship it now",
            "titled with the title as it stands after the edit"
        );

        // Body only by another operator, then both by the admin: one event
        // each, in order.
        write(
            &app,
            &bob,
            "prs.update",
            json!({ "number": number, "body": "With tests" }),
        )
        .await;
        write(
            &app,
            TOKEN,
            "prs.update",
            json!({ "number": number, "title": "Both", "body": "and docs" }),
        )
        .await;
        let events = activity_log(&app, TOKEN).await;
        assert_eq!(
            triples(&events),
            [event("op"), event("bob"), event("bootstrap")]
        );
        assert_eq!(
            events[1]["title"], "Ship it now",
            "a body edit keeps the title"
        );
        assert_eq!(events[2]["title"], "Both");

        // An equal field, a no-field call and a refused one append nothing.
        write(
            &app,
            &op,
            "prs.update",
            json!({ "number": number, "title": " Both " }),
        )
        .await;
        write(&app, &op, "prs.update", json!({ "number": number })).await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("prs.update", json!({ "number": number, "title": "   " })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS);
        assert_eq!(activity_log(&app, TOKEN).await.len(), 3);
    }

    // --- issues: the issue tracker, comments and label attachments ---

    /// POST one call with an explicit bearer; the status must be 200.
    async fn issue_call(app: &Router, token: &str, method: &str, params: JsonValue) -> JsonValue {
        let (status, body) = post(app, RPC_PATH, call(method, params), Some(token)).await;
        assert_eq!(status, StatusCode::OK, "{method}: {body}");
        body
    }

    /// A reader can read the issue surface (list and detail, the unknown
    /// number being the typed 404) and every issue write is refused by the
    /// guard with the auth error before the handler is reached. Nothing a
    /// refused call asked to write landed.
    #[tokio::test]
    async fn issues_reader_reads_and_every_write_is_refused_by_the_guard() {
        let (_tmp, app, reader, _operator, state) = fixture_with_operator().await;
        let issue = state
            .issue_store
            .create("demo", "First issue", "the body", "ada", 1, None)
            .await
            .unwrap();

        let body = issue_call(&app, &reader, "issues.list", json!({})).await;
        let listed = body["result"]["issues"].as_array().unwrap();
        assert_eq!(listed.len(), 1, "{body}");
        assert_eq!(listed[0]["number"], issue.number, "{body}");
        assert_eq!(listed[0]["project"], "demo", "{body}");
        assert_eq!(listed[0]["state"], "open", "{body}");
        assert_eq!(body["result"]["truncated"], false, "{body}");

        let body = issue_call(
            &app,
            &reader,
            "issues.get",
            json!({ "number": issue.number }),
        )
        .await;
        assert_eq!(body["result"]["issue"]["title"], "First issue", "{body}");
        assert_eq!(body["result"]["issue"]["author"], "ada", "{body}");
        assert_eq!(body["result"]["labels"], json!([]), "{body}");
        assert_eq!(body["result"]["comments"], json!([]), "{body}");

        // An unknown number is the typed 404 (not the guard's AUTH_ERROR).
        let body = issue_call(&app, &reader, "issues.get", json!({ "number": 999 })).await;
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 404, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("issue #999"),
            "{body}"
        );

        // All six writes are refused by the guard: -32005 naming the
        // capability, before the handler is reached.
        for (method, params) in [
            (
                "issues.create",
                json!({ "project": "demo", "title": "x", "body": "" }),
            ),
            (
                "issues.update",
                json!({ "number": issue.number, "title": "changed" }),
            ),
            ("issues.close", json!({ "number": issue.number })),
            ("issues.reopen", json!({ "number": issue.number })),
            (
                "issues.comments.create",
                json!({ "number": issue.number, "body": "hello" }),
            ),
            (
                "issues.labels.set",
                json!({ "number": issue.number, "labels": [] }),
            ),
        ] {
            let body = issue_call(&app, &reader, method, params).await;
            assert_eq!(
                body["error"]["code"],
                error_codes::AUTH_ERROR,
                "{method}: {body}"
            );
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("lacks 'write'"),
                "{method}: {body}"
            );
        }

        // Nothing changed: the issue stands, no comments and no labels.
        assert_eq!(
            state.issue_store.get(issue.number).await.unwrap().unwrap(),
            issue
        );
        assert!(state
            .issue_store
            .list_comments(issue.number)
            .await
            .unwrap()
            .is_empty());
        assert!(state
            .issue_store
            .labels_of(issue.number)
            .await
            .unwrap()
            .is_empty());
    }

    /// An operator drives the whole issue lifecycle over RPC: create (author
    /// stamped from the connection), update, comment, close / reopen and label
    /// set. Unknown issues are the typed 404 on every single-issue method.
    #[tokio::test]
    async fn issue_writes_round_trip_for_an_operator_and_unknown_issues_are_404() {
        let (_tmp, app, _reader, operator, _state) = fixture_with_operator().await;
        for (name, color) in [("bug", "#dc2626"), ("docs", "#059669")] {
            let body = issue_call(
                &app,
                &operator,
                "labels.create",
                json!({ "name": name, "color": color }),
            )
            .await;
            assert!(body.get("error").is_none(), "{body}");
        }

        // Create: the author is the connection identity ("op"), never a
        // client-sent one; project / title / body are trimmed.
        let body = issue_call(
            &app,
            &operator,
            "issues.create",
            json!({
                "project": " demo ",
                "title": "  First issue  ",
                "body": "  the body  ",
                "author": "mallory",
            }),
        )
        .await;
        let created = &body["result"];
        assert_eq!(created["number"], 1, "{body}");
        assert_eq!(created["project"], "demo", "{body}");
        assert_eq!(created["title"], "First issue", "{body}");
        assert_eq!(created["body"], "the body", "{body}");
        assert_eq!(created["author"], "op", "{body}");
        assert_eq!(created["state"], "open", "{body}");
        assert!(created["created_us"].is_number(), "{body}");
        assert_eq!(created["updated_us"], created["created_us"], "{body}");
        let created_us = created["created_us"].as_i64().unwrap();

        // Update is partial: title only, then body only; each real change
        // moves updated_us forward.
        let body = issue_call(
            &app,
            &operator,
            "issues.update",
            json!({ "number": 1, "title": "New title" }),
        )
        .await;
        assert_eq!(body["result"]["title"], "New title", "{body}");
        assert_eq!(body["result"]["body"], "the body", "{body}");
        assert!(
            body["result"]["updated_us"].as_i64().unwrap() >= created_us,
            "{body}"
        );
        let body = issue_call(
            &app,
            &operator,
            "issues.update",
            json!({ "number": 1, "body": "New body" }),
        )
        .await;
        assert_eq!(body["result"]["title"], "New title", "{body}");
        assert_eq!(body["result"]["body"], "New body", "{body}");

        // Comments: author from the connection, seq per issue.
        let body = issue_call(
            &app,
            &operator,
            "issues.comments.create",
            json!({ "number": 1, "body": "  first comment  ", "author": "mallory" }),
        )
        .await;
        assert_eq!(body["result"]["seq"], 1, "{body}");
        assert_eq!(body["result"]["author"], "op", "{body}");
        assert_eq!(body["result"]["body"], "first comment", "{body}");
        let body = issue_call(
            &app,
            TOKEN,
            "issues.comments.create",
            json!({ "number": 1, "body": "second" }),
        )
        .await;
        assert_eq!(body["result"]["seq"], 2, "{body}");
        assert_eq!(body["result"]["author"], "bootstrap", "{body}");
        let body = issue_call(&app, &operator, "issues.get", json!({ "number": 1 })).await;
        let comments = body["result"]["comments"].as_array().unwrap();
        assert_eq!(comments.len(), 2, "{body}");
        assert_eq!(comments[0]["seq"], 1, "{body}");
        assert_eq!(comments[1]["seq"], 2, "{body}");

        // Close is idempotent: the first close flips state and bumps
        // updated_us; closing an already-closed issue returns the same record.
        let body = issue_call(&app, &operator, "issues.close", json!({ "number": 1 })).await;
        assert_eq!(body["result"]["state"], "closed", "{body}");
        let closed = body["result"].clone();
        let body = issue_call(&app, &operator, "issues.close", json!({ "number": 1 })).await;
        assert_eq!(body["result"], closed, "the second close is a no-op");
        let body = issue_call(&app, &operator, "issues.reopen", json!({ "number": 1 })).await;
        assert_eq!(body["result"]["state"], "open", "{body}");
        assert!(
            body["result"]["updated_us"].as_i64().unwrap()
                >= closed["updated_us"].as_i64().unwrap(),
            "{body}"
        );

        // Labels: whole-set replace, deduped and sorted; unknown names refuse
        // the write and leave the previous set standing.
        let body = issue_call(
            &app,
            &operator,
            "issues.labels.set",
            json!({ "number": 1, "labels": ["docs", "bug", "bug"] }),
        )
        .await;
        let names: Vec<&str> = body["result"]["labels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|label| label["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["bug", "docs"], "{body}");
        let body = issue_call(
            &app,
            &operator,
            "issues.labels.set",
            json!({ "number": 1, "labels": ["bug", "nope"] }),
        )
        .await;
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("'nope'"),
            "{body}"
        );
        let body = issue_call(&app, &operator, "issues.get", json!({ "number": 1 })).await;
        let names: Vec<&str> = body["result"]["labels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|label| label["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["bug", "docs"], "the previous set stands: {body}");

        // Every single-issue method answers the typed 404 for an unknown id.
        for (method, params) in [
            ("issues.get", json!({ "number": 999 })),
            ("issues.update", json!({ "number": 999, "title": "x" })),
            ("issues.close", json!({ "number": 999 })),
            ("issues.reopen", json!({ "number": 999 })),
            (
                "issues.comments.create",
                json!({ "number": 999, "body": "hello" }),
            ),
            ("issues.labels.set", json!({ "number": 999, "labels": [] })),
        ] {
            let body = issue_call(&app, &operator, method, params).await;
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{method}: {body}"
            );
            assert_eq!(
                body["error"]["data"]["http_status"], 404,
                "{method}: {body}"
            );
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("issue #999"),
                "{method}: {body}"
            );
        }

        // Existence wins over field validation: a bad field ON an unknown
        // issue is still the typed 404, exactly like labels.set.
        for (method, params) in [
            ("issues.update", json!({ "number": 999, "title": "   " })),
            (
                "issues.comments.create",
                json!({ "number": 999, "body": "" }),
            ),
        ] {
            let body = issue_call(&app, &operator, method, params).await;
            assert_eq!(
                body["error"]["data"]["http_status"], 404,
                "{method}: {body}"
            );
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("issue #999"),
                "{method}: {body}"
            );
        }
    }

    /// `issues.list` filters by project and state (exact match, absent / empty
    /// = all), answers issues sorted by number ascending, refuses an unknown
    /// state spelling, and caps the answer at [MAX_ISSUE_LIST] with
    /// `truncated` true when more matched.
    #[tokio::test]
    async fn issues_list_filters_and_caps_the_answer() {
        let (_tmp, app, reader, _operator, state) = fixture_with_operator().await;
        let a = state
            .issue_store
            .create("demo", "a", "", "ada", 1, None)
            .await
            .unwrap();
        let b = state
            .issue_store
            .create("other", "b", "", "ada", 2, None)
            .await
            .unwrap();
        let c = state
            .issue_store
            .create("demo", "c", "", "ada", 3, None)
            .await
            .unwrap();
        state
            .issue_store
            .set_state(b.number, "closed", 4, None)
            .await
            .unwrap();
        state
            .issue_store
            .set_state(c.number, "closed", 5, None)
            .await
            .unwrap();

        let numbers = |body: &JsonValue| -> Vec<u64> {
            body["result"]["issues"]
                .as_array()
                .unwrap()
                .iter()
                .map(|issue| issue["number"].as_u64().unwrap())
                .collect()
        };

        let body = issue_call(&app, &reader, "issues.list", json!({})).await;
        assert_eq!(numbers(&body), [a.number, b.number, c.number], "{body}");
        assert_eq!(body["result"]["truncated"], false, "{body}");

        let body = issue_call(&app, &reader, "issues.list", json!({ "project": "demo" })).await;
        assert_eq!(numbers(&body), [a.number, c.number], "{body}");

        let body = issue_call(&app, &reader, "issues.list", json!({ "state": "open" })).await;
        assert_eq!(numbers(&body), [a.number], "{body}");

        let body = issue_call(&app, &reader, "issues.list", json!({ "state": "closed" })).await;
        assert_eq!(numbers(&body), [b.number, c.number], "{body}");

        let body = issue_call(
            &app,
            &reader,
            "issues.list",
            json!({ "project": "demo", "state": "closed" }),
        )
        .await;
        assert_eq!(numbers(&body), [c.number], "{body}");

        // Empty filters are no filter at all.
        let body = issue_call(
            &app,
            &reader,
            "issues.list",
            json!({ "project": "  ", "state": "  " }),
        )
        .await;
        assert_eq!(numbers(&body), [a.number, b.number, c.number], "{body}");
        assert_eq!(body.get("error"), None, "{body}");

        // An unknown state spelling is INVALID_PARAMS, never silently "all".
        let body = issue_call(&app, &reader, "issues.list", json!({ "state": "merged" })).await;
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("state"),
            "{body}"
        );

        // Cap: seed past the limit, the answer holds the first MAX_ISSUE_LIST
        // by number and says it was truncated.
        for index in 0..MAX_ISSUE_LIST + 1 {
            state
                .issue_store
                .create(
                    "bulk",
                    &format!("issue {index}"),
                    "",
                    "ada",
                    10 + index as i64,
                    None,
                )
                .await
                .unwrap();
        }
        let body = issue_call(&app, &reader, "issues.list", json!({ "project": "bulk" })).await;
        let listed = body["result"]["issues"].as_array().unwrap();
        assert_eq!(listed.len(), MAX_ISSUE_LIST, "{body}");
        assert_eq!(listed[0]["number"], 4, "{body}");
        assert_eq!(
            listed[MAX_ISSUE_LIST - 1]["number"],
            4 + MAX_ISSUE_LIST as u64 - 1,
            "{body}"
        );
        assert_eq!(body["result"]["truncated"], true, "{body}");
    }

    /// The issue lane's validation caps: blank / over-long project, title and
    /// body on create; blank / over-long fields on update; empty / over-long
    /// comments. Every refusal is INVALID_PARAMS carrying the store's message
    /// and writes nothing.
    #[tokio::test]
    async fn issue_writes_validate_their_caps_and_write_nothing_on_refusal() {
        let (_tmp, app, _reader, operator, state) = fixture_with_operator().await;

        for (params, needle) in [
            (
                json!({ "project": "   ", "title": "ok", "body": "" }),
                "project",
            ),
            (
                json!({ "project": "demo", "title": "   ", "body": "" }),
                "title",
            ),
            (
                json!({
                    "project": "demo",
                    "title": "a".repeat(issue_store::MAX_ISSUE_TITLE_CHARS + 1),
                    "body": "",
                }),
                "at most 200",
            ),
            (
                json!({
                    "project": "demo",
                    "title": "ok",
                    "body": "x".repeat(issue_store::MAX_ISSUE_BODY_BYTES + 1),
                }),
                "at most",
            ),
        ] {
            let body = issue_call(&app, &operator, "issues.create", params).await;
            assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(needle),
                "{body}"
            );
            assert!(body.get("result").is_none(), "{body}");
        }
        assert!(
            state.issue_store.list(None, None).await.unwrap().is_empty(),
            "no refused create wrote an issue"
        );

        // The caps themselves are accepted.
        let at_title = "a".repeat(issue_store::MAX_ISSUE_TITLE_CHARS);
        let at_body = "b".repeat(issue_store::MAX_ISSUE_BODY_BYTES);
        let body = issue_call(
            &app,
            &operator,
            "issues.create",
            json!({ "project": "demo", "title": at_title, "body": at_body }),
        )
        .await;
        assert!(body.get("error").is_none(), "{body}");
        let number = body["result"]["number"].as_u64().unwrap();

        // Update refusals change nothing.
        let before = state.issue_store.get(number).await.unwrap().unwrap();
        for (params, needle) in [
            (json!({ "number": number, "title": "   " }), "title"),
            (
                json!({
                    "number": number,
                    "body": "x".repeat(issue_store::MAX_ISSUE_BODY_BYTES + 1),
                }),
                "at most",
            ),
        ] {
            let body = issue_call(&app, &operator, "issues.update", params).await;
            assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(needle),
                "{body}"
            );
        }
        assert_eq!(
            state.issue_store.get(number).await.unwrap().unwrap(),
            before
        );

        // Comment refusals.
        for (body_text, needle) in [
            (String::new(), "must not be empty".to_string()),
            ("   ".to_string(), "must not be empty".to_string()),
            (
                "x".repeat(MAX_COMMENT_BYTES + 1),
                format!("at most {MAX_COMMENT_BYTES}"),
            ),
        ] {
            let body = issue_call(
                &app,
                &operator,
                "issues.comments.create",
                json!({ "number": number, "body": body_text }),
            )
            .await;
            assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(&needle),
                "{body}"
            );
        }
        assert!(
            state
                .issue_store
                .list_comments(number)
                .await
                .unwrap()
                .is_empty(),
            "no refused comment was stored"
        );
        // Exactly at the comment cap is accepted.
        let at_cap = "y".repeat(MAX_COMMENT_BYTES);
        let body = issue_call(
            &app,
            &operator,
            "issues.comments.create",
            json!({ "number": number, "body": at_cap }),
        )
        .await;
        assert!(body.get("error").is_none(), "{body}");
        assert_eq!(
            body["result"]["body"].as_str().unwrap().len(),
            MAX_COMMENT_BYTES
        );
    }

    // --- search: every readable corpus in one call ---

    /// POST one search and hand back the result; the status must be 200.
    async fn search(app: &Router, token: &str, params: JsonValue) -> JsonValue {
        let (status, body) = post(app, RPC_PATH, call("search.query", params), Some(token)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["result"].clone()
    }

    /// How many rows one result array holds (`None` when it is not an
    /// array at all, which every assertion below wants to hear about).
    fn hits(result: &JsonValue, corpus: &str) -> Option<usize> {
        result[corpus].as_array().map(Vec::len)
    }

    /// The numbers of one result array, in answer order.
    fn row_numbers(rows: &JsonValue) -> Vec<u64> {
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| row["number"].as_u64().unwrap())
            .collect()
    }

    /// One row per corpus, each carrying the token `zephyr` in exactly one
    /// DOCUMENTED field, so a query for the token hits that row and nothing
    /// else in its corpus; the other fields are distinct words the per-field
    /// queries name one at a time. Answers the merge request's number.
    async fn seed_searchable(state: &AppState) -> u64 {
        state
            .repo_registry
            .register(
                "orbital",
                Some("zephyr wind tunnel".to_string()),
                None,
                "manual",
            )
            .await
            .unwrap();
        let request = state
            .pr_store
            .create(PrRecord {
                number: 0,
                repo: "default".to_string(),
                title: "zephyr glider".to_string(),
                body: String::new(),
                state: "open".to_string(),
                base: "master".to_string(),
                head: "feat-glider".to_string(),
                base_snapshot: "noa_empty".to_string(),
                author: "lab".to_string(),
                created_by: Some("lab".to_string()),
                created_at: 1,
                milestone: None,
                assignee: None,
                reviewers: Vec::new(),
                merge_snapshot: None,
                metadata: None,
            })
            .await
            .unwrap()
            .number;
        state
            .issue_store
            .create("demo", "calm", "the zephyr notes", "ada", 1, None)
            .await
            .unwrap();
        state
            .label_store
            .create("breeze", "#112233", Some("zephyr tag"), None)
            .await
            .unwrap();
        state
            .milestone_store
            .create("gust", "spring release", Some("zephyr plan"), None, None)
            .await
            .unwrap();
        state
            .run_registry
            .record(RunRecord {
                repo: "default".to_string(),
                number: 0,
                head_sha: "0123456789abcdef0123456789abcdef01234567".to_string(),
                kind: "basic-check".to_string(),
                status: "success".to_string(),
                actor: "runner-zephyr".to_string(),
                started_us: 1,
                finished_us: None,
                log_ref: None,
                summary: None,
            })
            .await
            .unwrap();
        state
            .user_registry
            .create("zephyr-fan", "reader", None)
            .await
            .unwrap();
        request
    }

    /// Every corpus matches on exactly its documented fields: the shared
    /// token hits one row in each (either case), and each field's own word
    /// hits the same row. The answer carries exactly the nine members of
    /// [SearchResult] and a user hit is `{ name, role }` -- no token hash
    /// anywhere on the wire.
    #[tokio::test]
    async fn search_matches_every_corpus_on_its_documented_fields() {
        let (_tmp, app, _reader, state) = fixture().await;
        let request = seed_searchable(&state).await;

        for query in ["zephyr", "ZEPHYR"] {
            let result = search(&app, TOKEN, json!({ "q": query })).await;
            for corpus in SEARCH_KINDS {
                assert_eq!(
                    hits(&result, corpus),
                    Some(1),
                    "{query} in {corpus}: {result}"
                );
            }
        }

        let number = format!("#{request}");
        for (query, corpus) in [
            ("orbital", "projects"),             // name
            ("WIND tunnel", "projects"),         // description
            ("glider", "merge_requests"),        // title
            ("default", "merge_requests"),       // repo
            ("lab", "merge_requests"),           // author
            (number.as_str(), "merge_requests"), // #number
            ("calm", "issues"),                  // title
            ("notes", "issues"),                 // body
            ("demo", "issues"),                  // project
            ("ada", "issues"),                   // author
            (number.as_str(), "issues"),         // #number (issue #1 in a fresh store)
            ("breeze", "labels"),                // name
            ("tag", "labels"),                   // description
            ("release", "milestones"),           // title
            ("gust", "milestones"),              // name
            ("plan", "milestones"),              // description
            ("basic-check", "runs"),             // kind
            ("runner-", "runs"),                 // actor
            (number.as_str(), "runs"),           // #number (run #1 of its repo)
            ("0123456789AB", "runs"),            // head sha PREFIX, upper-case hex
            ("-fan", "users"),                   // name
        ] {
            let result = search(&app, TOKEN, json!({ "q": query })).await;
            assert_eq!(
                hits(&result, corpus),
                Some(1),
                "{query} in {corpus}: {result}"
            );
        }

        // A word in no documented field matches nothing -- and a run's sha
        // matches by PREFIX only, so an infix of it is not a hit.
        for query in ["nothing-here", "cdef01234567"] {
            let result = search(&app, TOKEN, json!({ "q": query })).await;
            for corpus in SEARCH_KINDS {
                assert_eq!(
                    hits(&result, corpus),
                    Some(0),
                    "{query} in {corpus}: {result}"
                );
            }
        }

        // The shape is the contract: nine members, the trimmed query echoed,
        // and the account hit projected to name + role.
        let result = search(&app, TOKEN, json!({ "q": "zephyr" })).await;
        let mut keys: Vec<&str> = result
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "issues",
                "labels",
                "merge_requests",
                "milestones",
                "projects",
                "query",
                "runs",
                "users",
                "users_searchable",
            ]
        );
        assert_eq!(result["query"], "zephyr");
        assert_eq!(result["users_searchable"], true);
        assert_eq!(
            result["users"],
            json!([{ "name": "zephyr-fan", "role": "reader" }])
        );
        assert!(!result.to_string().contains("sha256"), "{result}");
    }

    /// A reader reaches the method (it is a read), and a number matches in
    /// both spellings a human types: `#7` and `7`.
    #[tokio::test]
    async fn search_is_a_read_and_matches_a_number_in_both_spellings() {
        let (_tmp, app, reader, state) = fixture().await;
        for _ in 0..7 {
            put_pr(&state, "noa_empty", "feat", "open", None).await;
            state
                .issue_store
                .create("demo", "quiet", "", "ada", 1, None)
                .await
                .unwrap();
        }
        for query in ["#7", "7"] {
            let result = search(&app, &reader, json!({ "q": query })).await;
            assert_eq!(
                row_numbers(&result["merge_requests"]),
                [7],
                "{query}: {result}"
            );
            assert_eq!(row_numbers(&result["issues"]), [7], "{query}: {result}");
            // The account corpus follows users.list's capability, not the
            // method's own: a reader gets the other six and an empty users.
            assert_eq!(result["users_searchable"], false, "{result}");
            assert_eq!(result["users"], json!([]), "{result}");
        }
    }

    /// Each corpus is capped at [MAX_SEARCH_HITS] hits -- and the cap bounds
    /// the ANSWER, not the scan: a narrower query still reaches the label
    /// past the first fifty by name and the run older than the newest fifty.
    #[tokio::test]
    async fn search_caps_each_corpus_at_fifty_hits() {
        let (_tmp, app, _reader, state) = fixture().await;
        let seeded = MAX_SEARCH_HITS + 5;
        for index in 0..seeded {
            state
                .label_store
                .create(&format!("cap-{index}"), "#112233", None, None)
                .await
                .unwrap();
            state
                .run_registry
                .record(RunRecord {
                    repo: "default".to_string(),
                    number: 0,
                    head_sha: "ab".repeat(20),
                    kind: format!("cap-{index}"),
                    status: "success".to_string(),
                    actor: "lab".to_string(),
                    started_us: index as u64,
                    finished_us: None,
                    log_ref: None,
                    summary: None,
                })
                .await
                .unwrap();
        }

        let result = search(&app, TOKEN, json!({ "q": "cap-" })).await;
        assert_eq!(hits(&result, "labels"), Some(MAX_SEARCH_HITS), "{result}");
        assert_eq!(hits(&result, "runs"), Some(MAX_SEARCH_HITS), "{result}");

        // "cap-54" sorts 51st by name; run #1 (kind "cap-0") is the oldest
        // of 55, below the newest fifty the scan meets first.
        let last = seeded - 1;
        let result = search(&app, TOKEN, json!({ "q": format!("cap-{last}") })).await;
        assert_eq!(
            result["labels"][0]["name"],
            format!("cap-{last}"),
            "{result}"
        );
        let result = search(&app, TOKEN, json!({ "q": "cap-0" })).await;
        assert_eq!(result["runs"][0]["number"], 1, "{result}");
        assert_eq!(result["runs"][0]["kind"], "cap-0", "{result}");
    }

    /// The run corpus is capped at fifty hits and answers the NEWEST by
    /// `started_us` across every repo -- a lex-greatest repo with plenty of
    /// matches must not crowd out a newer run from another repo.
    #[tokio::test]
    async fn search_returns_the_newest_runs_across_repos() {
        let (_tmp, app, _reader, state) = fixture().await;
        for index in 0..(MAX_SEARCH_HITS + 2) as u64 {
            state
                .run_registry
                .record(RunRecord {
                    repo: "beta".to_string(),
                    number: 0,
                    head_sha: "cd".repeat(20),
                    kind: "common-kind".to_string(),
                    status: "success".to_string(),
                    actor: "lab".to_string(),
                    started_us: 100 + index,
                    finished_us: None,
                    log_ref: None,
                    summary: None,
                })
                .await
                .unwrap();
        }
        state
            .run_registry
            .record(RunRecord {
                repo: "alpha".to_string(),
                number: 0,
                head_sha: "ef".repeat(20),
                kind: "common-kind".to_string(),
                status: "success".to_string(),
                actor: "lab".to_string(),
                started_us: 9_000,
                finished_us: None,
                log_ref: None,
                summary: None,
            })
            .await
            .unwrap();

        let result = search(&app, TOKEN, json!({ "q": "common-kind" })).await;
        let runs = result["runs"].as_array().unwrap();
        assert_eq!(runs.len(), MAX_SEARCH_HITS, "{result}");
        assert_eq!(
            runs[0]["repo"], "alpha",
            "the newest run wins across repos: {result}"
        );
        assert_eq!(runs[0]["started_us"], 9_000, "{result}");
        // The rest are the newest forty-nine beta runs, newest first.
        let stamps: Vec<u64> = runs
            .iter()
            .skip(1)
            .map(|run| run["started_us"].as_u64().unwrap())
            .collect();
        assert_eq!(stamps.len(), MAX_SEARCH_HITS - 1, "{result}");
        assert!(
            stamps.windows(2).all(|pair| pair[0] > pair[1]),
            "newest first: {stamps:?}"
        );
        assert_eq!(
            *stamps.first().unwrap(),
            100 + (MAX_SEARCH_HITS + 1) as u64,
            "{result}"
        );

        // limit 0 answers nothing (the scan returns before reading a row).
        let none = state.run_registry.filter(0, |_| true).await.unwrap();
        assert!(none.is_empty(), "limit 0 answers no runs: {none:?}");
    }

    /// `kinds` narrows the corpora (absent or empty = all, the lane's filter
    /// convention; duplicates collapse) and an unknown spelling is
    /// INVALID_PARAMS naming it, with nothing searched; `users_searchable`
    /// reports the ROLE, not the selection.
    #[tokio::test]
    async fn search_kinds_narrow_the_corpora_and_refuse_an_unknown_spelling() {
        let (_tmp, app, _reader, state) = fixture().await;
        seed_searchable(&state).await;

        let result = search(
            &app,
            TOKEN,
            json!({ "q": "zephyr", "kinds": ["projects", "runs"] }),
        )
        .await;
        for corpus in SEARCH_KINDS {
            let expected = usize::from(corpus == "projects" || corpus == "runs");
            assert_eq!(hits(&result, corpus), Some(expected), "{corpus}: {result}");
        }
        assert_eq!(
            result["users_searchable"], true,
            "the role, not the selection: {result}"
        );

        let result = search(&app, TOKEN, json!({ "q": "zephyr", "kinds": [] })).await;
        for corpus in SEARCH_KINDS {
            assert_eq!(
                hits(&result, corpus),
                Some(1),
                "empty kinds = all: {result}"
            );
        }

        let result = search(
            &app,
            TOKEN,
            json!({ "q": "zephyr", "kinds": ["users", "users"] }),
        )
        .await;
        assert_eq!(hits(&result, "users"), Some(1), "{result}");
        assert_eq!(hits(&result, "projects"), Some(0), "{result}");

        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "search.query",
                json!({ "q": "zephyr", "kinds": ["projects", "widgets"] }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        let message = body["error"]["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("'widgets'") && message.contains("merge_requests"),
            "{body}"
        );
        assert!(body.get("result").is_none(), "{body}");
    }

    /// `q` is validated before anything is read: blank (after trimming) and
    /// over-long queries, and a missing member, are INVALID_PARAMS; exactly
    /// 200 characters is accepted, and the answer echoes the TRIMMED query.
    #[tokio::test]
    async fn search_refuses_a_blank_or_over_long_query() {
        let (_tmp, app, _reader, state) = fixture().await;
        seed_searchable(&state).await;

        for params in [
            json!({ "q": "   " }),
            json!({ "q": "" }),
            json!({ "q": "x".repeat(MAX_SEARCH_QUERY_CHARS + 1) }),
        ] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call("search.query", params.clone()),
                Some(TOKEN),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{params}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{params}: {body}"
            );
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("q must be"),
                "{body}"
            );
            assert!(body.get("result").is_none(), "{body}");
        }

        // A missing member is the parser's own refusal, still INVALID_PARAMS.
        let (_status, body) =
            post(&app, RPC_PATH, call("search.query", json!({})), Some(TOKEN)).await;
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert!(body.get("result").is_none(), "{body}");

        // The cap itself is a valid query (matching nothing).
        let at_cap = "x".repeat(MAX_SEARCH_QUERY_CHARS);
        let result = search(&app, TOKEN, json!({ "q": at_cap })).await;
        assert_eq!(result["query"], at_cap);
        for corpus in SEARCH_KINDS {
            assert_eq!(hits(&result, corpus), Some(0), "{corpus}: {result}");
        }

        // Surrounding whitespace is not part of the query.
        let result = search(&app, TOKEN, json!({ "q": "  zephyr  " })).await;
        assert_eq!(result["query"], "zephyr");
        for corpus in SEARCH_KINDS {
            assert_eq!(hits(&result, corpus), Some(1), "{corpus}: {result}");
        }
    }

    /// The account corpus follows `users.list`'s own capability: a reader
    /// and an operator both get every other corpus, an EMPTY `users` array
    /// and `users_searchable: false`; the bootstrap admin gets the hits,
    /// each as `{ name, role }`.
    #[tokio::test]
    async fn search_reads_the_account_corpus_only_for_an_admin() {
        let (_tmp, app, reader, state) = fixture().await;
        let (_entry, operator) = state
            .user_registry
            .create("op", "operator", None)
            .await
            .unwrap();
        seed_searchable(&state).await;

        for token in [&reader, &operator] {
            let result = search(&app, token, json!({ "q": "zephyr" })).await;
            assert_eq!(result["users"], json!([]), "{result}");
            assert_eq!(result["users_searchable"], false, "{result}");
            for corpus in SEARCH_KINDS.iter().filter(|corpus| **corpus != "users") {
                assert_eq!(hits(&result, corpus), Some(1), "{corpus}: {result}");
            }
        }

        let result = search(&app, TOKEN, json!({ "q": "zephyr" })).await;
        assert_eq!(result["users_searchable"], true, "{result}");
        assert_eq!(
            result["users"],
            json!([{ "name": "zephyr-fan", "role": "reader" }]),
            "{result}"
        );
    }

    // --- activity: the server-side log ---

    /// One page of the activity log through the POST lane.
    async fn activity(app: &Router, token: &str, params: JsonValue) -> JsonValue {
        let (status, body) =
            post(app, RPC_PATH, call("activity.events", params), Some(token)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get("error").is_none(), "{body}");
        body["result"].clone()
    }

    /// Every event of the log, OLDEST first: the pages walk back to the
    /// start through each `next`, so a paging fault would show up here as
    /// a missing or doubled row.
    async fn activity_log(app: &Router, token: &str) -> Vec<JsonValue> {
        let mut all = Vec::new();
        let mut before = JsonValue::Null;
        loop {
            let mut params = json!({});
            if !before.is_null() {
                params["before"] = before.clone();
            }
            let page = activity(app, token, params).await;
            all.extend(page["events"].as_array().cloned().unwrap_or_default());
            match page["next"].as_str() {
                Some(next) => before = JsonValue::String(next.to_string()),
                None => {
                    all.reverse();
                    return all;
                }
            }
        }
    }

    /// The `(kind, actor, subject)` of each event, in the order given.
    fn triples(events: &[JsonValue]) -> Vec<(String, String, String)> {
        events
            .iter()
            .map(|event| {
                (
                    event["kind"].as_str().unwrap().to_string(),
                    event["actor"].as_str().unwrap().to_string(),
                    event["subject"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    /// One write call through the lane, asserting it succeeded.
    async fn write(app: &Router, token: &str, method: &str, params: JsonValue) -> JsonValue {
        let (status, body) = post(app, RPC_PATH, call(method, params), Some(token)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get("error").is_none(), "{method}: {body}");
        body["result"].clone()
    }

    /// A reader reads the log (a read capability), one page at a time: the
    /// default page is 60, `next` names the page's last row, and the page
    /// behind it holds only older rows.
    #[tokio::test]
    async fn a_reader_reads_the_activity_log_in_default_pages() {
        let (_tmp, app, reader, state) = fixture().await;
        assert_eq!(
            activity(&app, &reader, json!({})).await,
            json!({ "events": [], "next": null }),
            "a fresh server has an empty log"
        );
        for index in 1..=61u64 {
            state
                .event_store
                .record(
                    EventKind::LabelCreated,
                    "ada",
                    &format!("label:l{index}"),
                    &format!("label {index}"),
                    index as i64,
                )
                .await
                .unwrap();
        }
        let page = activity(&app, &reader, json!({})).await;
        let events = page["events"].as_array().unwrap();
        assert_eq!(events.len(), event_store::DEFAULT_ACTIVITY_LIMIT);
        assert_eq!(events[0]["title"], "label 61", "newest first");
        assert_eq!(events[0]["id"], "0:61");
        assert_eq!(
            page["next"],
            json!(events[59]["id"]),
            "the cursor is the page's last row"
        );
        // Older rows only, and no trailing empty page behind them.
        let older = activity(&app, &reader, json!({ "before": events[59]["id"] })).await;
        assert_eq!(older["events"].as_array().unwrap().len(), 1);
        assert_eq!(older["events"][0]["title"], "label 1");
        assert_eq!(older["next"], json!(null));
        assert_eq!(activity_log(&app, &reader).await.len(), 61);

        // Account events are gated by the users.list capability: a reader's
        // page drops them, the admin sees them.
        state
            .event_store
            .record(
                EventKind::UserCreated,
                "bootstrap",
                "user:dana",
                "dana",
                9_999,
            )
            .await
            .unwrap();
        let reader_page = activity(&app, &reader, json!({})).await;
        assert!(
            reader_page["events"]
                .as_array()
                .unwrap()
                .iter()
                .all(|event| !event["kind"].as_str().unwrap().starts_with("user.")),
            "a reader does not read account events: {reader_page}"
        );
        let admin_page = activity(&app, TOKEN, json!({ "limit": 1 })).await;
        assert_eq!(
            admin_page["events"][0]["kind"], "user.created",
            "{admin_page}"
        );
        assert_eq!(admin_page["events"][0]["actor"], "bootstrap");
    }

    /// Every request write appends exactly its event: the create (in the
    /// create's own transaction, attributed to the CONNECTION identity over
    /// the body's text), a verdict, a comment, the merge (after the write,
    /// the merger's name) and a close (after the write).
    #[tokio::test]
    async fn request_writes_each_append_their_event() {
        let (_tmp, app, _reader, state) = fixture().await;
        let (_entry, op) = state
            .user_registry
            .create("op", "operator", None)
            .await
            .unwrap();
        let (_entry, bob) = state
            .user_registry
            .create("bob", "operator", None)
            .await
            .unwrap();
        let policy = put_blob(&state, b"[merge]\nrequired_approvals = 1\n".to_vec()).await;
        let tree = put_tree(
            &state,
            vec![
                blob_entry("a.txt", "111"),
                blob_entry(".noa/policy.toml", &policy),
            ],
        )
        .await;
        let snap = put_snapshot(&state, &tree, "master", 1000).await;
        put_workspace(&state, "master", &snap).await;
        put_workspace(&state, "feat-x", &snap).await;

        let create = |title: &str| {
            json!({
                "title": title,
                "body": "",
                "base": "master",
                "head": "feat-x",
                "author": "noa",
                "created_by": "ghost",
                "repo": "demo",
            })
        };
        let landed = write(&app, &op, "prs.create", create("Glider")).await["number"]
            .as_u64()
            .unwrap();
        write(
            &app,
            &bob,
            "prs.review.submit",
            json!({ "number": landed, "verdict": "approved" }),
        )
        .await;
        write(
            &app,
            &bob,
            "prs.comments.create",
            json!({ "number": landed, "body": "looks good" }),
        )
        .await;
        assert_eq!(
            write(
                &app,
                TOKEN,
                "prs.merge",
                json!({ "number": landed, "squash": true })
            )
            .await["state"],
            "merged"
        );
        let retired = write(&app, &op, "prs.create", create("Drifter")).await["number"]
            .as_u64()
            .unwrap();
        assert_eq!(
            write(&app, &op, "prs.close", json!({ "number": retired })).await["state"],
            "closed"
        );

        let events = activity_log(&app, TOKEN).await;
        assert_eq!(
            triples(&events),
            [
                (
                    "merge_request.created".to_string(),
                    "op".to_string(),
                    format!("merge_request:demo:{landed}")
                ),
                (
                    "review.submitted".to_string(),
                    "bob".to_string(),
                    format!("merge_request:demo:{landed}")
                ),
                (
                    "comment.created".to_string(),
                    "bob".to_string(),
                    format!("merge_request:demo:{landed}")
                ),
                (
                    "merge_request.merged".to_string(),
                    "bootstrap".to_string(),
                    format!("merge_request:demo:{landed}")
                ),
                (
                    "merge_request.created".to_string(),
                    "op".to_string(),
                    format!("merge_request:demo:{retired}")
                ),
                (
                    "merge_request.closed".to_string(),
                    "op".to_string(),
                    format!("merge_request:demo:{retired}")
                ),
            ]
        );
        // The title is the record's own; a comment's event is titled with
        // the request it was posted on, not the comment body.
        assert_eq!(events[0]["title"], "Glider");
        assert_eq!(events[2]["title"], "Glider");
        assert_eq!(events[5]["title"], "Drifter");
        assert!(
            events[3]["created_us"].as_i64().unwrap() > 1_000_000_000_000_000,
            "stamped in microseconds since the epoch"
        );

        // The idempotent re-close appends nothing.
        write(&app, &op, "prs.close", json!({ "number": retired })).await;
        assert_eq!(activity_log(&app, TOKEN).await.len(), 6);
    }

    /// Every issue write appends its event on `issue:<n>`, titled with the
    /// issue's title as it stood; a no-op appends nothing.
    #[tokio::test]
    async fn issue_writes_each_append_their_event() {
        let (_tmp, app, _reader, state) = fixture().await;
        let (_entry, op) = state
            .user_registry
            .create("op", "operator", None)
            .await
            .unwrap();
        let issue = write(
            &app,
            &op,
            "issues.create",
            json!({ "project": "demo", "title": "Calm skies", "body": "" }),
        )
        .await;
        let number = issue["number"].as_u64().unwrap();
        assert_eq!(number, 1);
        write(
            &app,
            &op,
            "issues.update",
            json!({ "number": number, "title": "Calm skies, later" }),
        )
        .await;
        write(
            &app,
            &op,
            "issues.comments.create",
            json!({ "number": number, "body": "first" }),
        )
        .await;
        write(&app, &op, "issues.close", json!({ "number": number })).await;
        write(&app, &op, "issues.reopen", json!({ "number": number })).await;

        let events = activity_log(&app, TOKEN).await;
        assert_eq!(
            triples(&events),
            [
                (
                    "issue.created".to_string(),
                    "op".to_string(),
                    "issue:1".to_string()
                ),
                (
                    "issue.updated".to_string(),
                    "op".to_string(),
                    "issue:1".to_string()
                ),
                (
                    "comment.created".to_string(),
                    "op".to_string(),
                    "issue:1".to_string()
                ),
                (
                    "issue.closed".to_string(),
                    "op".to_string(),
                    "issue:1".to_string()
                ),
                (
                    "issue.reopened".to_string(),
                    "op".to_string(),
                    "issue:1".to_string()
                ),
            ]
        );
        assert_eq!(events[0]["title"], "Calm skies");
        assert_eq!(
            events[1]["title"], "Calm skies, later",
            "the title as it stood after the edit"
        );
        assert_eq!(
            events[2]["title"], "Calm skies, later",
            "a comment is titled with its issue"
        );

        // Equal fields and the state it already holds are no-ops: no events.
        write(
            &app,
            &op,
            "issues.update",
            json!({ "number": number, "title": "Calm skies, later" }),
        )
        .await;
        write(&app, &op, "issues.reopen", json!({ "number": number })).await;
        assert_eq!(activity_log(&app, TOKEN).await.len(), 5);
    }

    /// The catalog and people writes each append their event on the row's
    /// own subject; a write that moves nothing appends none.
    #[tokio::test]
    async fn catalog_and_people_writes_each_append_their_event() {
        let (_tmp, app, _reader, state) = fixture().await;
        let (_entry, _bob) = state
            .user_registry
            .create("bob", "operator", None)
            .await
            .unwrap();
        let tree = put_tree(&state, vec![blob_entry("a.txt", "111")]).await;
        let snap = put_snapshot(&state, &tree, "master", 1000).await;
        let number = put_pr(&state, &snap.0, "feat-x", "open", None).await;

        write(
            &app,
            TOKEN,
            "labels.create",
            json!({ "name": "bug", "color": "#dc2626" }),
        )
        .await;
        write(
            &app,
            TOKEN,
            "milestones.create",
            json!({ "name": "v1", "title": "Version 1" }),
        )
        .await;
        write(
            &app,
            TOKEN,
            "milestones.update",
            json!({ "name": "v1", "title": "Version one" }),
        )
        .await;
        write(
            &app,
            TOKEN,
            "prs.assignee.set",
            json!({ "number": number, "assignee": "bob" }),
        )
        .await;
        write(
            &app,
            TOKEN,
            "prs.reviewers.set",
            json!({ "number": number, "reviewers": ["bob"] }),
        )
        .await;
        // An update that names no field: the store finds the row unchanged
        // and appends nothing.
        write(&app, TOKEN, "milestones.update", json!({ "name": "v1" })).await;
        write(&app, TOKEN, "milestones.delete", json!({ "name": "v1" })).await;
        write(&app, TOKEN, "labels.delete", json!({ "name": "bug" })).await;

        let subject = format!("merge_request:default:{number}");
        assert_eq!(
            triples(&activity_log(&app, TOKEN).await),
            [
                (
                    "label.created".to_string(),
                    "bootstrap".to_string(),
                    "label:bug".to_string()
                ),
                (
                    "milestone.created".to_string(),
                    "bootstrap".to_string(),
                    "milestone:v1".to_string()
                ),
                (
                    "milestone.updated".to_string(),
                    "bootstrap".to_string(),
                    "milestone:v1".to_string()
                ),
                (
                    "assignee.set".to_string(),
                    "bootstrap".to_string(),
                    subject.clone()
                ),
                (
                    "reviewers.set".to_string(),
                    "bootstrap".to_string(),
                    subject.clone()
                ),
                (
                    "milestone.deleted".to_string(),
                    "bootstrap".to_string(),
                    "milestone:v1".to_string()
                ),
                (
                    "label.deleted".to_string(),
                    "bootstrap".to_string(),
                    "label:bug".to_string()
                ),
            ]
        );
        let events = activity_log(&app, TOKEN).await;
        assert_eq!(events[2]["title"], "Version one");
        assert_eq!(events[5]["title"], "Version one", "titled as it stood");
        assert_eq!(events[6]["title"], "bug", "a label is titled with its name");
        assert_eq!(
            events[3]["title"], "diff fixture",
            "the request's own title"
        );

        // The same assignee, the same reviewers, an empty milestone update
        // and an unknown label are no-ops: nothing appended.
        write(
            &app,
            TOKEN,
            "prs.assignee.set",
            json!({ "number": number, "assignee": "bob" }),
        )
        .await;
        write(
            &app,
            TOKEN,
            "prs.reviewers.set",
            json!({ "number": number, "reviewers": ["bob"] }),
        )
        .await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("labels.delete", json!({ "name": "nope" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS);
        assert_eq!(activity_log(&app, TOKEN).await.len(), 7);
    }

    /// The close and merge REST routes carry the middleware identity into the
    /// after-write event: a close through /api/v1 with an operator token is
    /// attributed to that operator, not to system and not to the RPC lane's
    /// bootstrap.
    #[tokio::test]
    async fn close_and_merge_record_the_rest_identity() {
        let (_tmp, app, _reader, state) = fixture().await;
        let (_entry, op) = state
            .user_registry
            .create("op", "operator", None)
            .await
            .unwrap();
        let tree = put_tree(&state, vec![blob_entry("a.txt", "111")]).await;
        let snap = put_snapshot(&state, &tree, "master", 1000).await;
        put_workspace(&state, "master", &snap).await;
        put_workspace(&state, "feat-x", &snap).await;
        let one = put_pr(&state, &snap.0, "feat-x", "open", None).await;
        let two = put_pr(&state, &snap.0, "feat-x", "open", None).await;
        let (status, body) = rest(&app, "POST", &format!("/api/v1/prs/{one}/close"), &op).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let merge = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/prs/{two}/merge"))
                    .header("authorization", format!("Bearer {op}"))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({ "squash": true }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(merge.status(), StatusCode::OK);
        let events = activity_log(&app, TOKEN).await;
        assert_eq!(
            triples(&events),
            [
                (
                    "merge_request.closed".to_string(),
                    "op".to_string(),
                    format!("merge_request:default:{one}")
                ),
                (
                    "merge_request.merged".to_string(),
                    "op".to_string(),
                    format!("merge_request:default:{two}")
                ),
            ]
        );
    }

    // --- users: account administration over RPC (slice 7a) ---

    /// A NEW account answers `created: true` with a token that RESOLVES to
    /// that identity (only its hash is stored) and exactly ONE
    /// `user.created` event, attributed to the connection; the same name
    /// again is a rotation: `created: false`, a NEW token (the old one stops
    /// resolving), the given role applied, `created_us` preserved and NO
    /// further event.
    #[tokio::test]
    async fn users_create_mints_a_token_that_resolves_and_appends_one_event() {
        let (_tmp, app, _reader, state) = fixture().await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "users.create",
                json!({ "name": "dana", "role": "operator" }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get("error").is_none(), "{body}");
        let result = &body["result"];
        assert_eq!(result["created"], true, "{result}");
        // The public projection, exactly: name, role, creation time -- and
        // no fourth field (the token hash never leaves the registry).
        assert_eq!(
            result["user"],
            json!({ "name": "dana", "role": "operator", "created_us": result["user"]["created_us"] }),
            "{result}"
        );
        assert!(result["user"]["created_us"].as_u64().unwrap() > 0);
        assert_eq!(result["note"], user_registry::TOKEN_NOTE);
        // The token is asserted on its SHAPE and what it resolves to, never
        // on its value: it is a live credential, test-only or not.
        let token = result["token"]
            .as_str()
            .expect("the token rides the answer");
        assert_eq!(token.len(), 64, "32 random bytes as hex");
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
        let identity = state
            .user_registry
            .resolve(token)
            .await
            .expect("the minted token resolves");
        assert_eq!(
            (identity.name.as_str(), identity.role.as_str()),
            ("dana", "operator")
        );
        let stored = state.user_registry.get("dana").await.unwrap().unwrap();
        assert_eq!(
            stored.token_sha256,
            user_registry::hash_token(token),
            "only the hash is stored"
        );
        let log = activity_log(&app, TOKEN).await;
        assert_eq!(
            triples(&log),
            [(
                "user.created".to_string(),
                "bootstrap".to_string(),
                "user:dana".to_string()
            )],
            "one event, attributed to the connection identity"
        );
        // The event carries the NAME, never the token: neither the title nor
        // the subject may contain the raw credential (a log without a
        // credential is the point of the user.* events being admin-only).
        assert_eq!(log[0]["title"], "dana", "{log:?}");
        assert!(
            !log[0]["title"]
                .as_str()
                .unwrap_or_default()
                .contains(&token[..8]),
            "the title must not carry the token"
        );
        assert!(
            !log[0]["subject"]
                .as_str()
                .unwrap_or_default()
                .contains(&token[..8]),
            "the subject must not carry the token"
        );

        // The same name again: a rotation, not a create.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("users.create", json!({ "name": "dana", "role": "admin" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let rotated_result = &body["result"];
        assert_eq!(rotated_result["created"], false, "{rotated_result}");
        assert_eq!(rotated_result["user"]["role"], "admin");
        // created_us means "when this user was first registered": the
        // rotation preserves it, to the microsecond.
        assert_eq!(
            rotated_result["user"]["created_us"].as_u64(),
            Some(stored.created_us as u64)
        );
        let rotated = rotated_result["token"].as_str().expect("a new token");
        assert_ne!(rotated, token);
        assert!(
            state.user_registry.resolve(token).await.is_none(),
            "the old token is dead"
        );
        let identity = state.user_registry.resolve(rotated).await.unwrap();
        assert_eq!(
            (identity.name.as_str(), identity.role.as_str()),
            ("dana", "admin")
        );
        assert_eq!(
            activity_log(&app, TOKEN).await.len(),
            1,
            "a rotation appends nothing"
        );
    }

    /// A bad name, a bad role, the reserved `bootstrap` name and a missing
    /// role are each INVALID_PARAMS naming the reason, and each writes
    /// nothing: no row, no event.
    #[tokio::test]
    async fn users_create_refuses_a_bad_name_a_bad_role_and_the_bootstrap_name() {
        let (_tmp, app, _reader, state) = fixture().await;
        for (params, named) in [
            (
                json!({ "name": "Dana", "role": "reader" }),
                "user name must match",
            ),
            (
                json!({ "name": "has space", "role": "reader" }),
                "user name must match",
            ),
            (
                json!({ "name": "dana", "role": "superuser" }),
                "role must be one of",
            ),
            (
                json!({ "name": "bootstrap", "role": "reader" }),
                "bootstrap",
            ),
            // No reader default on this lane: a rotation re-applies the role.
            (json!({ "name": "dana" }), "role"),
        ] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call("users.create", params.clone()),
                Some(TOKEN),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{params}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{params}"
            );
            let message = body["error"]["message"].as_str().unwrap_or_default();
            assert!(message.contains(named), "{params}: {message}");
        }
        for name in ["Dana", "has space", "dana", "bootstrap"] {
            assert!(
                state.user_registry.get(name).await.unwrap().is_none(),
                "{name} was written"
            );
        }
        assert!(
            activity_log(&app, TOKEN).await.is_empty(),
            "a refused create appends nothing"
        );
    }

    /// `users.delete` answers the five cascade counts the REST route's bare
    /// 204 drops, leaves no dangling name, kills the token, and appends
    /// `user.deleted` attributed to the DELETER's connection; an unknown
    /// name is the typed 404 -- `bootstrap` included, since it is never a
    /// row -- and a refused delete appends nothing.
    #[tokio::test]
    async fn users_delete_reports_the_cascade_and_appends_its_event() {
        let (_tmp, app, _reader, operator, state) = fixture_with_operator().await;
        let first = seed_reviewable_pr(&state).await;
        let second = seed_reviewable_pr(&state).await;
        for (method, params) in [
            (
                "prs.assignee.set",
                json!({ "number": first, "assignee": "op" }),
            ),
            (
                "prs.reviewers.set",
                json!({ "number": second, "reviewers": ["op"] }),
            ),
        ] {
            let (status, body) = post(&app, RPC_PATH, call(method, params), Some(&operator)).await;
            assert_eq!(status, StatusCode::OK, "{method}: {body}");
        }
        // A second admin is the deleter, so the event's actor is a
        // connection identity the registry knows rather than the bootstrap.
        let admin = state
            .user_registry
            .mint("root", "admin", None)
            .await
            .unwrap()
            .raw_token;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("users.delete", json!({ "name": "op" })),
            Some(&admin),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["result"],
            json!({
                "deleted": true,
                "cleared": { "assignee": 1, "reviewers": 1, "verdicts": 0, "comments": 0, "threads": 0 },
            }),
            "{body}"
        );
        assert!(state.user_registry.get("op").await.unwrap().is_none());
        assert!(
            state.user_registry.resolve(&operator).await.is_none(),
            "the deleted token is dead"
        );
        for number in [first, second] {
            let record = body_get(&app, "prs.get", json!({ "number": number })).await;
            assert_eq!(record["result"]["assignee"], JsonValue::Null, "{record}");
            assert_eq!(record["result"]["reviewers"], json!([]), "{record}");
        }
        // The two people writes above logged their own events; the delete's
        // is the newest, attributed to the admin who made the call.
        let log = activity_log(&app, TOKEN).await;
        assert_eq!(log.len(), 3, "{log:?}");
        assert_eq!(
            triples(&log).pop(),
            Some((
                "user.deleted".to_string(),
                "root".to_string(),
                "user:op".to_string()
            ))
        );

        // Unknown names are the typed 404; the bootstrap identity is not a
        // row, so deleting it is the same 404 as today.
        for name in ["op", "bootstrap", "nobody"] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call("users.delete", json!({ "name": name })),
                Some(&admin),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{name}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{name}: {body}"
            );
            assert_eq!(body["error"]["data"]["http_status"], 404, "{name}: {body}");
            assert!(
                body["error"]["message"].as_str().unwrap().contains(name),
                "{name}: {body}"
            );
        }
        assert_eq!(
            activity_log(&app, TOKEN).await.len(),
            3,
            "a refused delete appends nothing"
        );
    }

    /// Both account writes are Admin: a reader AND an operator are refused
    /// by the guard with the auth error before any handler runs, and nothing
    /// is written -- no row, no event, no delete.
    #[tokio::test]
    async fn users_admin_writes_refuse_a_reader_and_an_operator() {
        let (_tmp, app, reader, operator, state) = fixture_with_operator().await;
        for token in [&reader, &operator] {
            for (method, params) in [
                ("users.create", json!({ "name": "dana", "role": "reader" })),
                ("users.delete", json!({ "name": "op" })),
            ] {
                let (status, body) = post(&app, RPC_PATH, call(method, params), Some(token)).await;
                assert_eq!(status, StatusCode::OK, "{method}: {body}");
                assert_eq!(
                    body["error"]["code"],
                    error_codes::AUTH_ERROR,
                    "{method}: {body}"
                );
                assert!(body.get("result").is_none(), "{method}: {body}");
            }
        }
        assert!(
            state.user_registry.get("dana").await.unwrap().is_none(),
            "no row was minted"
        );
        assert!(
            state.user_registry.get("op").await.unwrap().is_some(),
            "the operator survives"
        );
        assert!(state.user_registry.resolve(&operator).await.is_some());
        assert!(
            activity_log(&app, TOKEN).await.is_empty(),
            "a refused write appends nothing"
        );
    }

    /// The REST lane keeps its own behaviour beside the RPC twins: a NEW
    /// account is `user.created`, a token rotation of an existing name is
    /// not, and the delete appends `user.deleted` -- all attributed to the
    /// The reserved name is refused on the REST lane too: the check lives in
    /// `validate_name`, so `POST /api/v1/users {name: bootstrap}` answers 400
    /// and writes no row and no event (before this slice only RPC refused).
    #[tokio::test]
    async fn rest_create_refuses_the_reserved_bootstrap_name() {
        let (_tmp, app, _reader, state) = fixture().await;
        let before = state.user_registry.list().await.unwrap().len();
        let request = HttpRequest::builder()
            .method("POST")
            .uri("/api/v1/users")
            .header("authorization", format!("Bearer {TOKEN}"))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "name": "bootstrap", "role": "admin" }).to_string(),
            ))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(state
            .user_registry
            .get("bootstrap")
            .await
            .unwrap()
            .is_none());
        assert_eq!(
            state.user_registry.list().await.unwrap().len(),
            before,
            "no row was written"
        );
        assert!(
            activity_log(&app, TOKEN).await.is_empty(),
            "a refused REST create appends no event"
        );
    }

    /// admin the middleware resolved, with no change to the route.
    #[tokio::test]
    async fn user_writes_append_their_events_through_the_rest_lane() {
        let (_tmp, app, _reader, _state) = fixture().await;
        let rest = |method: &str, uri: &str, body: Option<JsonValue>| {
            let app = app.clone();
            let method = method.to_string();
            let uri = uri.to_string();
            async move {
                let mut request = HttpRequest::builder()
                    .method(method.as_str())
                    .uri(uri.as_str())
                    .header("authorization", format!("Bearer {TOKEN}"));
                let body = match body {
                    Some(json) => {
                        request = request.header("content-type", "application/json");
                        Body::from(json.to_string())
                    }
                    None => Body::empty(),
                };
                app.oneshot(request.body(body).unwrap())
                    .await
                    .unwrap()
                    .status()
            }
        };
        assert_eq!(
            rest(
                "POST",
                "/api/v1/users",
                Some(json!({ "name": "dana", "role": "reader" }))
            )
            .await,
            StatusCode::CREATED
        );
        assert_eq!(
            activity_log(&app, TOKEN).await.len(),
            1,
            "the fixture's own seed row recorded nothing"
        );
        // A rotation of the same name: not a create.
        assert_eq!(
            rest(
                "POST",
                "/api/v1/users",
                Some(json!({ "name": "dana", "role": "operator" }))
            )
            .await,
            StatusCode::CREATED
        );
        assert_eq!(activity_log(&app, TOKEN).await.len(), 1);
        assert_eq!(
            rest("DELETE", "/api/v1/users/dana", None).await,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            triples(&activity_log(&app, TOKEN).await),
            [
                (
                    "user.created".to_string(),
                    "bootstrap".to_string(),
                    "user:dana".to_string()
                ),
                (
                    "user.deleted".to_string(),
                    "bootstrap".to_string(),
                    "user:dana".to_string()
                ),
            ]
        );
    }

    // --- mirror: job management (slice 7b) -----------------------------

    /// The complete typed job record the upsert params carry (the REST body
    /// shape): the bookkeeping fields are absent so an update keeps whatever
    /// the stored row holds.
    fn mirror_job(name: &str) -> JsonValue {
        json!({
            "name": name,
            "remote_url": "https://github.com/celestia-island/noa.git",
            "github_slug": "celestia-island/noa",
            "branches": ["master"],
            "tags": false,
            "pr_heads": false,
            "backflow": false,
            "canary_push": false,
            "enabled": true,
        })
    }

    /// One mirror job PR record for a fixture seeded straight into the store.
    fn mirror_pr(repo: &str, state: &str) -> PrRecord {
        PrRecord {
            number: 0,
            repo: repo.to_string(),
            title: "mirror fixture".to_string(),
            body: String::new(),
            state: state.to_string(),
            base: "master".to_string(),
            head: "work".to_string(),
            base_snapshot: "noa_base".to_string(),
            author: "lab".to_string(),
            created_by: Some("lab".to_string()),
            created_at: 1,
            milestone: None,
            assignee: None,
            reviewers: Vec::new(),
            merge_snapshot: None,
            metadata: None,
        }
    }

    /// mirror.jobs.upsert (Write): an operator creates a job, the repo
    /// catalog row follows in lockstep, and an update changes the config
    /// while preserving the run-bookkeeping fields the payload omits. A
    /// reader is refused before the handler and writes nothing.
    #[tokio::test]
    async fn mirror_upsert_creates_updates_and_lets_an_operator_write() {
        let (_tmp, app, reader, operator, state) = fixture_with_operator().await;
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("mirror.jobs.upsert", json!({ "job": mirror_job("pilot") })),
            Some(&operator),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get("error").is_none(), "{body}");
        assert_eq!(body["result"]["name"], "pilot", "{body}");
        assert_eq!(
            body["result"]["remote_url"], "https://github.com/celestia-island/noa.git",
            "{body}"
        );
        assert_eq!(body["result"]["github_slug"], "celestia-island/noa");
        assert_eq!(body["result"]["branches"], json!(["master"]));
        assert_eq!(body["result"]["enabled"], true);
        let repo = state
            .repo_registry
            .get("pilot")
            .await
            .unwrap()
            .expect("the repo catalog row follows the job");
        assert_eq!(repo.origin, "mirror");

        // A run records the bookkeeping fields; an update that omits them
        // keeps the stored values and changes only the config it carries.
        crate::server::mirror_store::MirrorJobStore::new(Arc::clone(&state.db))
            .unwrap()
            .record_run("pilot", "ok", "imported master", Some("git"))
            .await
            .unwrap();
        let (_, body) = post(
            &app,
            RPC_PATH,
            call(
                "mirror.jobs.upsert",
                json!({ "job": {
                    "name": "pilot",
                    "remote_url": "https://github.com/celestia-island/noa.git",
                    "github_slug": "celestia-island/noa",
                    "branches": ["master", "feature/x"],
                    "tags": true,
                    "pr_heads": true,
                    "backflow": true,
                    "canary_push": true,
                    "enabled": false,
                } }),
            ),
            Some(&operator),
        )
        .await;
        assert!(body.get("error").is_none(), "{body}");
        assert_eq!(body["result"]["branches"], json!(["master", "feature/x"]));
        assert_eq!(body["result"]["tags"], true);
        assert_eq!(body["result"]["pr_heads"], true);
        assert_eq!(body["result"]["backflow"], true);
        assert_eq!(body["result"]["canary_push"], true);
        assert_eq!(body["result"]["enabled"], false);
        assert_eq!(body["result"]["last_status"], "ok", "{body}");
        assert_eq!(body["result"]["last_detail"], "imported master");
        assert_eq!(body["result"]["last_lane"], "git");
        assert!(body["result"]["last_run_us"].as_i64().is_some(), "{body}");
        let listed = body_get(&app, "mirror.jobs.list", json!({})).await;
        assert_eq!(listed["result"].as_array().unwrap().len(), 1, "{listed}");
        assert_eq!(
            listed["result"][0]["branches"],
            json!(["master", "feature/x"])
        );

        // A reader is refused by the guard before the handler: no row, no
        // repo catalog row.
        let (_, body) = post(
            &app,
            RPC_PATH,
            call(
                "mirror.jobs.upsert",
                json!({ "job": mirror_job("reader-tried") }),
            ),
            Some(&reader),
        )
        .await;
        assert_eq!(body["error"]["code"], error_codes::AUTH_ERROR, "{body}");
        assert!(body.get("result").is_none(), "{body}");
        assert!(state
            .repo_registry
            .get("reader-tried")
            .await
            .unwrap()
            .is_none());
        let listed = body_get(&app, "mirror.jobs.list", json!({})).await;
        assert_eq!(listed["result"].as_array().unwrap().len(), 1, "{listed}");
    }

    /// mirror.jobs.upsert refuses a bad name / remote_url / github_slug /
    /// branch list as INVALID_PARAMS carrying the store's OWN message (the
    /// replayed 400), and writes neither the job nor the repo catalog row.
    #[tokio::test]
    async fn mirror_upsert_refuses_bad_records_with_the_store_message() {
        let (_tmp, app, _reader, operator, state) = fixture_with_operator().await;
        let with = |patch: JsonValue| -> JsonValue {
            let mut job = mirror_job("pilot");
            let target = job.as_object_mut().unwrap();
            for (key, value) in patch.as_object().unwrap() {
                target.insert(key.clone(), value.clone());
            }
            job
        };
        for (job, needle) in [
            (
                with(json!({ "name": "Bad_Name" })),
                "mirror job name must match",
            ),
            (
                with(json!({ "remote_url": "http://insecure" })),
                "mirror remote_url must be https:// or file://",
            ),
            (
                with(json!({ "remote_url": "https://user:tok@host/r.git" })),
                "mirror remote_url must not embed credentials",
            ),
            (
                with(json!({ "remote_url": "https://host/r.git?token=SECRET" })),
                "mirror remote_url must not embed credentials",
            ),
            (
                with(json!({ "github_slug": "not-a-slug" })),
                "github_slug must be owner/repo",
            ),
            (
                with(json!({ "github_slug": "../.." })),
                "github_slug must be owner/repo",
            ),
            (
                with(json!({ "branches": [] })),
                "mirror job must track at least one branch",
            ),
            (
                with(json!({ "branches": ["bad..name"] })),
                "invalid branch name",
            ),
        ] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call("mirror.jobs.upsert", json!({ "job": job })),
                Some(&operator),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{needle}: {body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{needle}: {body}"
            );
            assert_eq!(
                body["error"]["data"]["http_status"], 400,
                "{needle}: {body}"
            );
            let message = body["error"]["message"].as_str().unwrap_or_default();
            assert!(message.contains(needle), "{needle}: {message}");
            assert!(body.get("result").is_none(), "{needle}: {body}");
        }
        assert!(state.repo_registry.get("pilot").await.unwrap().is_none());
        let listed = body_get(&app, "mirror.jobs.list", json!({})).await;
        assert_eq!(listed["result"], json!([]), "{listed}");
    }

    /// mirror.jobs.delete is ADMIN, like the destructive REST route it
    /// shares one implementation with: an operator and a reader are refused
    /// before the handler; an admin deletes an unused job and its repo row
    /// (repo_kept false; a CLOSED PR does not keep the row) while a job
    /// whose repo still has an OPEN PR answers repo_kept true and keeps
    /// that repo row; an unknown name is the typed 404.
    #[tokio::test]
    async fn mirror_delete_is_admin_only_and_keeps_the_repo_row_for_open_prs() {
        let (_tmp, app, reader, operator, state) = fixture_with_operator().await;
        for name in ["pilot", "guarded"] {
            let (_, body) = post(
                &app,
                RPC_PATH,
                call("mirror.jobs.upsert", json!({ "job": mirror_job(name) })),
                Some(&operator),
            )
            .await;
            assert!(body.get("error").is_none(), "{body}");
        }
        // A closed PR names pilot, an open one guarded.
        state
            .pr_store
            .create(mirror_pr("pilot", "closed"))
            .await
            .unwrap();
        state
            .pr_store
            .create(mirror_pr("guarded", "open"))
            .await
            .unwrap();

        // Operator and reader are refused by the guard: nothing is deleted.
        for token in [&operator, &reader] {
            let (_, body) = post(
                &app,
                RPC_PATH,
                call("mirror.jobs.delete", json!({ "name": "guarded" })),
                Some(token),
            )
            .await;
            assert_eq!(body["error"]["code"], error_codes::AUTH_ERROR, "{body}");
            assert!(body.get("result").is_none(), "{body}");
        }
        assert!(state.repo_registry.get("guarded").await.unwrap().is_some());
        let listed = body_get(&app, "mirror.jobs.list", json!({})).await;
        assert_eq!(listed["result"].as_array().unwrap().len(), 2, "{listed}");

        // The unused job: job row and repo catalog row both go.
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("mirror.jobs.delete", json!({ "name": "pilot" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(
            body["result"],
            json!({ "deleted": true, "repo_kept": false }),
            "{body}"
        );
        assert!(state.repo_registry.get("pilot").await.unwrap().is_none());

        // The guarded job: the job row goes, the repo catalog row is kept
        // because the open PR still references the name.
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("mirror.jobs.delete", json!({ "name": "guarded" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(
            body["result"],
            json!({ "deleted": true, "repo_kept": true }),
            "{body}"
        );
        assert!(
            state.repo_registry.get("guarded").await.unwrap().is_some(),
            "an open PR keeps the repo catalog row"
        );
        let listed = body_get(&app, "mirror.jobs.list", json!({})).await;
        assert_eq!(listed["result"], json!([]), "{listed}");

        // Unknown names (the deleted ones included) are the typed 404
        // carrying the echoed name.
        for name in ["pilot", "guarded", "ghost"] {
            let (_, body) = post(
                &app,
                RPC_PATH,
                call("mirror.jobs.delete", json!({ "name": name })),
                Some(TOKEN),
            )
            .await;
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{name}: {body}"
            );
            assert_eq!(body["error"]["data"]["http_status"], 404, "{name}: {body}");
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(name),
                "{name}: {body}"
            );
            assert!(body.get("result").is_none(), "{name}: {body}");
        }
    }

    /// mirror.run is Write: an operator's call (and an admin's) answers the
    /// REST ack { started: true } at once for one job or -- with the member
    /// absent -- for every enabled job; an unknown job name is accepted the
    /// same way (the engine logs \`unknown job\` and returns, recording
    /// nothing). A reader is refused before the handler, and non-string
    /// params are INVALID_PARAMS.
    #[tokio::test]
    async fn mirror_run_acks_and_refuses_a_reader_and_bad_params() {
        let (_tmp, app, reader, operator, _state) = fixture_with_operator().await;
        for (token, params) in [
            (operator.as_str(), json!({ "job": "ghost" })),
            (operator.as_str(), json!({})),
            (TOKEN, json!({ "job": null })),
        ] {
            let (_, body) = post(&app, RPC_PATH, call("mirror.run", params), Some(token)).await;
            assert_eq!(body["result"], json!({ "started": true }), "{body}");
        }
        // Reader refused before the handler.
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("mirror.run", json!({ "job": "ghost" })),
            Some(&reader),
        )
        .await;
        assert_eq!(body["error"]["code"], error_codes::AUTH_ERROR, "{body}");
        assert!(body.get("result").is_none(), "{body}");
        // A non-string job (and a missing job member on upsert) is the
        // params parse refusal.
        for params in [json!({ "job": 7 }), json!({ "job": ["ghost"] })] {
            let (_, body) = post(&app, RPC_PATH, call("mirror.run", params), Some(TOKEN)).await;
            assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
            assert!(body.get("result").is_none(), "{body}");
        }
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("mirror.jobs.upsert", json!({})),
            Some(TOKEN),
        )
        .await;
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
    }

    /// The REST mirror routes keep their own statuses through the shared
    /// helpers: upsert 201 with the saved record, delete 204 then the 404 on
    /// the second call, run 202 { started: true }.
    #[tokio::test]
    async fn rest_mirror_routes_keep_their_statuses_through_the_shared_helpers() {
        let (_tmp, app, _reader, _state) = fixture().await;
        let rest = |method: &'static str, uri: String, body: Option<JsonValue>| {
            let app = app.clone();
            async move {
                let mut builder = HttpRequest::builder()
                    .method(method)
                    .uri(uri.as_str())
                    .header("authorization", format!("Bearer {TOKEN}"));
                let payload = match body {
                    Some(json) => {
                        builder = builder.header("content-type", "application/json");
                        Body::from(json.to_string())
                    }
                    None => Body::empty(),
                };
                let response = app.oneshot(builder.body(payload).unwrap()).await.unwrap();
                let status = response.status();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                (
                    status,
                    serde_json::from_slice::<JsonValue>(&bytes).unwrap_or(JsonValue::Null),
                )
            }
        };
        let (status, saved) = rest(
            "POST",
            "/api/v1/mirror/jobs".to_string(),
            Some(mirror_job("rest-pilot")),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{saved}");
        assert_eq!(saved["name"], "rest-pilot");
        let (status, _) = rest("DELETE", "/api/v1/mirror/jobs/rest-pilot".to_string(), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _) = rest("DELETE", "/api/v1/mirror/jobs/rest-pilot".to_string(), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, ack) = rest(
            "POST",
            "/api/v1/mirror/run".to_string(),
            Some(json!({ "job": "ghost" })),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(ack, json!({ "started": true }));
    }

    // --- repository catalogue delete (slice 7f) -------------------------

    /// `repos.delete` is ADMIN, like the destructive REST route it shares
    /// [repo_registry::delete_repo_guarded] with: a seeded repository is
    /// deleted (`{ deleted: true }`) and drops out of `repos.list`; a ghost
    /// name is the typed 404; a live mirror job and open PRs each refuse with
    /// the REST route's exact 409 message (INVALID_PARAMS carrying
    /// `data.http_status = 409`) and the row survives; closing the blocking
    /// PRs lets the same delete pass; an operator and a reader are refused
    /// before the handler and delete nothing.
    #[tokio::test]
    async fn repos_delete_is_admin_only_and_replays_the_rest_guards() {
        let (_tmp, app, reader, operator, state) = fixture_with_operator().await;
        for name in ["plain", "jobrepo", "prrepo"] {
            state
                .repo_registry
                .register(name, None, None, "manual")
                .await
                .unwrap();
        }
        // A live mirror job on jobrepo (its upsert leaves the repo row in
        // place); two open PRs on prrepo pin the count the refusal states.
        let (_, body) = post(
            &app,
            RPC_PATH,
            call(
                "mirror.jobs.upsert",
                json!({ "job": mirror_job("jobrepo") }),
            ),
            Some(TOKEN),
        )
        .await;
        assert!(body.get("error").is_none(), "{body}");
        let mut open_prs = Vec::new();
        for _ in 0..2 {
            open_prs.push(
                state
                    .pr_store
                    .create(mirror_pr("prrepo", "open"))
                    .await
                    .unwrap()
                    .number,
            );
        }

        // Operator and reader are refused by the guard before the handler:
        // the target survives and no deletion happens.
        for token in [&operator, &reader] {
            let (_, body) = post(
                &app,
                RPC_PATH,
                call("repos.delete", json!({ "name": "plain" })),
                Some(token),
            )
            .await;
            assert_eq!(body["error"]["code"], error_codes::AUTH_ERROR, "{body}");
            assert!(body.get("result").is_none(), "{body}");
        }
        assert!(state.repo_registry.get("plain").await.unwrap().is_some());

        // A ghost name is the typed 404 with the REST body's message.
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("repos.delete", json!({ "name": "ghost" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 404, "{body}");
        assert_eq!(body["error"]["message"], "repo 'ghost' not found", "{body}");
        assert!(body.get("result").is_none(), "{body}");

        // A live mirror job blocks the delete with the REST 409 message;
        // the catalog row and the job both survive.
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("repos.delete", json!({ "name": "jobrepo" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 409, "{body}");
        assert_eq!(
            body["error"]["message"], "repo 'jobrepo' still has a mirror job; delete the job first",
            "{body}"
        );
        assert!(body.get("result").is_none(), "{body}");
        assert!(state.repo_registry.get("jobrepo").await.unwrap().is_some());

        // Open PRs block it too, and the message counts every open one.
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("repos.delete", json!({ "name": "prrepo" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 409, "{body}");
        assert_eq!(
            body["error"]["message"], "repo 'prrepo' has 2 open PR(s); close or merge them first",
            "{body}"
        );
        assert!(body.get("result").is_none(), "{body}");
        assert!(state.repo_registry.get("prrepo").await.unwrap().is_some());

        // Closing both PRs makes the same delete pass: { deleted: true } and
        // the row goes.
        for number in &open_prs {
            let (_, body) = post(
                &app,
                RPC_PATH,
                call("prs.close", json!({ "number": number })),
                Some(TOKEN),
            )
            .await;
            assert_eq!(body["result"]["state"], "closed", "{body}");
        }
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("repos.delete", json!({ "name": "prrepo" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(body["result"], json!({ "deleted": true }), "{body}");
        assert!(state.repo_registry.get("prrepo").await.unwrap().is_none());

        // A plain row deletes cleanly through the admin lane, and the list
        // reflects it.
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("repos.delete", json!({ "name": "plain" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(body["result"], json!({ "deleted": true }), "{body}");
        let (_, listed) = post(&app, RPC_PATH, call("repos.list", json!({})), Some(TOKEN)).await;
        let names: Vec<&str> = listed["result"]["repos"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["name"].as_str().unwrap())
            .collect();
        assert!(!names.contains(&"plain"), "{listed}");
        assert!(!names.contains(&"prrepo"), "{listed}");
        assert!(names.contains(&"jobrepo"), "{listed}");

        // A second delete of the same name is now the typed 404 (the row is
        // gone, not a silent success).
        let (_, body) = post(
            &app,
            RPC_PATH,
            call("repos.delete", json!({ "name": "plain" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert_eq!(body["error"]["data"]["http_status"], 404, "{body}");
        assert_eq!(body["error"]["message"], "repo 'plain' not found", "{body}");
    }

    /// The page refuses a limit out of range and a malformed or unknown
    /// cursor as INVALID_PARAMS naming why; the ceiling itself is a page.
    #[tokio::test]
    async fn activity_events_validates_its_limit_and_cursor() {
        let (_tmp, app, _reader, state) = fixture().await;
        for (params, message) in [
            (json!({ "limit": 0 }), "limit must be 1..=200"),
            (json!({ "limit": 201 }), "limit must be 1..=200"),
            (
                json!({ "before": "not-a-cursor" }),
                "malformed activity cursor",
            ),
            (
                json!({ "before": "0:0" }),
                "unknown activity cursor \"0:0\"",
            ),
        ] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call("activity.events", params.clone()),
                Some(TOKEN),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{params}: {body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{params}: {body}"
            );
            assert!(
                body["error"]["message"].as_str().unwrap().contains(message),
                "{params}: {body}"
            );
        }
        assert_eq!(
            (activity(&app, TOKEN, json!({ "limit": 200 })).await)["next"],
            json!(null)
        );
        assert_eq!(
            (activity(&app, TOKEN, json!({ "limit": 1 })).await)["events"],
            json!([])
        );

        // Retention is manual: a pruned day is gone from the page, and a
        // cursor naming it is refused as unknown rather than answered empty.
        for day in 1..=3u64 {
            state
                .event_store
                .record(
                    EventKind::LabelCreated,
                    "ada",
                    &format!("label:day{day}"),
                    &format!("day {day}"),
                    event_store::DAY_US * day as i64,
                )
                .await
                .unwrap();
        }
        assert_eq!(state.event_store.prune_before(3).await.unwrap(), 2);
        let page = activity(&app, TOKEN, json!({})).await;
        assert_eq!(page["events"].as_array().unwrap().len(), 1);
        assert_eq!(page["events"][0]["title"], "day 3");
        assert_eq!(page["next"], json!(null));
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("activity.events", json!({ "before": "1:1" })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert!(body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknown activity cursor"));
    }

    /// The page validates its filter members: an unknown kind spelling is
    /// INVALID_PARAMS naming it (with the closed spelling set), an actor
    /// over the cap is refused the same way, and a blank actor or empty
    /// kinds list is no filter at all rather than a refusal.
    #[tokio::test]
    async fn activity_events_validates_its_kinds_and_actor() {
        let (_tmp, app, _reader, _state) = fixture().await;

        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "activity.events",
                json!({ "kinds": ["merge_request.created", "widgets"] }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        let message = body["error"]["message"].as_str().unwrap();
        assert!(message.contains("unknown kind 'widgets'"), "{message}");
        for kind in EventKind::ALL {
            assert!(message.contains(kind.as_str()), "{kind:?}: {message}");
        }

        let long = "a".repeat(event_store::MAX_ACTIVITY_ACTOR_CHARS + 1);
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("activity.events", json!({ "actor": long })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        let message = body["error"]["message"].as_str().unwrap();
        assert!(
            message.contains(&format!(
                "at most {} are allowed",
                event_store::MAX_ACTIVITY_ACTOR_CHARS
            )),
            "{message}"
        );

        // At the cap (after trimming), a blank actor and an empty kinds
        // list are pages, not refusals: the log is empty, so both answer
        // the empty page.
        let at_cap = "a".repeat(event_store::MAX_ACTIVITY_ACTOR_CHARS);
        for params in [
            json!({ "actor": format!("  {at_cap}  ") }),
            json!({ "actor": "   " }),
            json!({ "kinds": [] }),
        ] {
            assert_eq!(
                activity(&app, TOKEN, params.clone()).await,
                json!({ "events": [], "next": null }),
                "{params}"
            );
        }
    }

    /// A filtered page: kinds and actor narrow BEFORE paging, duplicate
    /// spellings collapse, an empty selection is every row, and the cursor
    /// walks matching rows only (null once no older matching row is stored).
    #[tokio::test]
    async fn activity_events_filters_by_kinds_and_actor_before_paging() {
        let (_tmp, app, reader, state) = fixture().await;
        for (kind, actor, subject, title, now) in [
            (EventKind::LabelCreated, "ada", "label:a", "a", 1),
            (EventKind::IssueCreated, "bob", "issue:1", "one", 2),
            (EventKind::LabelCreated, "bob", "label:b", "b", 3),
            (EventKind::IssueCreated, "ada", "issue:2", "two", 4),
            (EventKind::LabelCreated, "ada", "label:c", "c", 5),
        ] {
            state
                .event_store
                .record(kind, actor, subject, title, now)
                .await
                .unwrap();
        }

        // A reader's filtered page: kinds narrows the answer, newest first.
        let by_kind = activity(&app, &reader, json!({ "kinds": ["label.created"] })).await;
        assert_eq!(
            triples(by_kind["events"].as_array().unwrap()),
            [
                (
                    "label.created".to_string(),
                    "ada".to_string(),
                    "label:c".to_string()
                ),
                (
                    "label.created".to_string(),
                    "bob".to_string(),
                    "label:b".to_string()
                ),
                (
                    "label.created".to_string(),
                    "ada".to_string(),
                    "label:a".to_string()
                ),
            ],
            "{by_kind}"
        );
        assert_eq!(by_kind["next"], json!(null));
        // A repeated spelling is the same selection.
        assert_eq!(
            activity(
                &app,
                &reader,
                json!({ "kinds": ["label.created", "label.created"] })
            )
            .await,
            by_kind
        );
        // An empty kinds list is every kind; a blank actor is every actor.
        assert_eq!(
            activity(&app, &reader, json!({ "kinds": [], "actor": "   " })).await,
            activity(&app, &reader, json!({})).await
        );

        // The actor is exact, after trimming.
        let by_actor = activity(&app, &reader, json!({ "actor": "  bob  " })).await;
        assert_eq!(
            triples(by_actor["events"].as_array().unwrap()),
            [
                (
                    "label.created".to_string(),
                    "bob".to_string(),
                    "label:b".to_string()
                ),
                (
                    "issue.created".to_string(),
                    "bob".to_string(),
                    "issue:1".to_string()
                ),
            ],
            "{by_actor}"
        );

        // Both combine (AND) with limit + before: the page holds one match,
        // the cursor is that row's id, and it ends once no older row
        // matches both.
        let page = activity(
            &app,
            &reader,
            json!({ "kinds": ["label.created"], "actor": "ada", "limit": 1 }),
        )
        .await;
        assert_eq!(
            triples(page["events"].as_array().unwrap()),
            [(
                "label.created".to_string(),
                "ada".to_string(),
                "label:c".to_string()
            )]
        );
        let cursor = page["next"].as_str().expect("label:a is still stored");
        assert_eq!(cursor, page["events"][0]["id"]);
        let older = activity(
            &app,
            &reader,
            json!({
                "kinds": ["label.created"],
                "actor": "ada",
                "limit": 1,
                "before": cursor,
            }),
        )
        .await;
        assert_eq!(
            triples(older["events"].as_array().unwrap()),
            [(
                "label.created".to_string(),
                "ada".to_string(),
                "label:a".to_string()
            )]
        );
        assert_eq!(older["next"], json!(null));
    }

    /// The account-event gate rides the store scan: a reader asking for
    /// account kinds gets an empty page with NO next cursor (hidden rows
    /// take no page slot and no probe), a cursor naming a hidden row is
    /// refused as unknown, while the admin's same request pages the rows.
    #[tokio::test]
    async fn activity_events_gates_account_events_inside_the_store_scan() {
        let (_tmp, app, reader, state) = fixture().await;
        for (kind, title, now) in [
            (EventKind::UserCreated, "dana", 1),
            (EventKind::UserDeleted, "erin", 2),
            (EventKind::UserCreated, "frank", 3),
        ] {
            state
                .event_store
                .record(kind, "bootstrap", &format!("user:{title}"), title, now)
                .await
                .unwrap();
        }

        let admin = activity(
            &app,
            TOKEN,
            json!({ "kinds": ["user.created"], "limit": 1 }),
        )
        .await;
        assert_eq!(admin["events"][0]["title"], "frank", "{admin}");
        assert_eq!(
            admin["next"],
            json!(admin["events"][0]["id"]),
            "the cursor is the page's last RETURNED row: {admin}"
        );

        // A reader asking for account events gets an EMPTY page and NO
        // cursor: the store skips the hidden rows before counting the page
        // and before the probe, so next cannot disclose that hidden rows
        // exist (or how many).
        let reader_page = activity(
            &app,
            &reader,
            json!({ "kinds": ["user.created"], "limit": 1 }),
        )
        .await;
        assert_eq!(
            reader_page,
            json!({ "events": [], "next": null }),
            "hidden account events take no page slot and no cursor"
        );
        // A cursor naming a hidden row reads as unknown to a reader.
        let hidden_id = admin["events"][0]["id"].clone();
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("activity.events", json!({ "before": hidden_id })),
            Some(&reader),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("unknown activity cursor"),
            "{body}"
        );
        // The same cursor is a perfectly good position for the admin.
        let admin_older = activity(
            &app,
            TOKEN,
            json!({ "before": admin["events"][0]["id"], "kinds": ["user.created"] }),
        )
        .await;
        assert_eq!(admin_older["events"][0]["title"], "dana", "{admin_older}");
    }

    // --- backup export (slice 7g) ---------------------------------------

    /// `admin.export` resolves the REST route's default when `out` is
    /// absent or blank, and trims a real path (the REST handler's own
    /// absent-member default is the same `noa-backup`).
    #[test]
    fn admin_export_resolves_absent_or_blank_out_to_noa_backup() {
        assert_eq!(export_out_dir(None), "noa-backup");
        assert_eq!(export_out_dir(Some("")), "noa-backup");
        assert_eq!(export_out_dir(Some("   ")), "noa-backup");
        assert_eq!(
            export_out_dir(Some("  /srv/noa-backup  ")),
            "/srv/noa-backup"
        );
    }

    /// Poll `op.status` until the op settles (the registry settles the
    /// handle on its own task; a few polls is plenty for a tiny database).
    async fn settle_op(app: &Router, op_id: &str) -> JsonValue {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let (status, body) = post(
                app,
                RPC_PATH,
                call("op.status", json!({ "op_id": op_id })),
                Some(TOKEN),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert!(body.get("error").is_none(), "{body}");
            let outcome = &body["result"];
            if outcome["status"] != "pending" || std::time::Instant::now() > deadline {
                return outcome.clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// `admin.export` is ADMIN like the REST route it replays, and it is a
    /// DEFERRED operation: the dispatch answers the op handle at once (the
    /// export would otherwise be cut off by the dispatch stall limit,
    /// leaving a stale manifest beside a fresh database copy), and the
    /// settled op carries the typed manifest -- exporting into a TempDir
    /// answers the schema / version / resolved `out`, at least `noa.redb`
    /// with a 64-hex sha256 and a positive byte count, and a `manifest.json`
    /// on disk in that directory; a second export over the same dir
    /// succeeds; an invalid `out` (a path under a regular file) settles as
    /// the 500 mapping carrying the export's own message, not a panic; a
    /// reader and an operator are refused before any op is created.
    #[tokio::test]
    async fn admin_export_is_admin_only_and_defers_to_the_typed_manifest() {
        let (tmp, app, reader, operator, state) = fixture_with_operator().await;
        let out_dir = tmp.path().join("backup");
        let out = out_dir.to_string_lossy().to_string();

        // A reader and an operator are refused by the guard, before the
        // handler runs: nothing is created in the requested directory.
        for token in [&reader, &operator] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call("admin.export", json!({ "out": out })),
                Some(token),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["error"]["code"], error_codes::AUTH_ERROR, "{body}");
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("lacks 'admin'"),
                "{body}"
            );
            assert!(body.get("result").is_none(), "{body}");
        }
        assert!(!out_dir.exists(), "a refused export must create nothing");

        // Start one export: the dispatch answers the op handle AT ONCE and
        // nothing has been written yet (the work has not run).
        let started = start_export(&app, &out).await;
        assert!(started["expires_in"].as_u64().unwrap_or(0) > 0, "{started}");
        // The settled op carries the typed manifest: the REST fields plus
        // the resolved `out`.
        let outcome = settle_op(&app, started["op_id"].as_str().unwrap()).await;
        assert_eq!(outcome["status"], "completed", "{outcome}");
        assert_eq!(outcome["method"], "admin.export", "{outcome}");
        let result = &outcome["result"];
        assert_eq!(result["schema"], "noa.backup/1", "{outcome}");
        assert_eq!(result["version"], env!("CARGO_PKG_VERSION"), "{outcome}");
        assert_eq!(result["out"], out, "{outcome}");
        let files = result["files"]
            .as_array()
            .unwrap_or_else(|| panic!("files array: {outcome}"));
        let redb = files
            .iter()
            .find(|file| file["name"] == "noa.redb")
            .unwrap_or_else(|| panic!("noa.redb missing: {outcome}"));
        let sha = redb["sha256"].as_str().unwrap_or_default();
        assert_eq!(sha.len(), 64, "{outcome}");
        assert!(
            sha.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "sha256 must be lowercase hex: {sha}"
        );
        assert!(redb["bytes"].as_u64().unwrap_or(0) > 0, "{outcome}");
        assert!(out_dir.join("noa.redb").exists());
        assert!(out_dir.join("manifest.json").exists());

        // A second export over the same dir succeeds and keeps the shape.
        let again = start_export(&app, &out).await;
        let outcome = settle_op(&app, again["op_id"].as_str().unwrap()).await;
        assert_eq!(outcome["status"], "completed", "{outcome}");
        assert_eq!(outcome["result"]["schema"], "noa.backup/1", "{outcome}");
        assert_eq!(outcome["result"]["out"], out, "{outcome}");
        assert!(outcome["result"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file["name"] == "noa.redb"));

        // An invalid out (a path under a regular file) SETTLES as the 500
        // mapping carrying the export's own message -- not a panic, not a
        // stalled dispatch, and not the constant internal error shape.
        let blocker = tmp.path().join("not-a-dir");
        std::fs::write(&blocker, b"file").unwrap();
        let invalid = blocker.join("backup").to_string_lossy().to_string();
        let expected = backup::export_state(&state, std::path::Path::new(&invalid))
            .await
            .expect_err("a path under a regular file must fail");
        assert!(expected.starts_with("create out dir:"), "{expected}");
        let failed = start_export(&app, &invalid).await;
        let outcome = settle_op(&app, failed["op_id"].as_str().unwrap()).await;
        assert_eq!(outcome["status"], "failed", "{outcome}");
        let error = &outcome["error"];
        assert_eq!(error["code"], error_codes::INTERNAL_ERROR, "{outcome}");
        assert_eq!(
            error["message"].as_str(),
            Some(expected.as_str()),
            "{outcome}"
        );
        assert_eq!(error["data"]["http_status"], 500, "{outcome}");
        assert!(outcome.get("result").is_none(), "{outcome}");
    }

    /// POST `admin.export` and return the op handle the dispatch answers.
    async fn start_export(app: &Router, out: &str) -> JsonValue {
        let (status, body) = post(
            app,
            RPC_PATH,
            call("admin.export", json!({ "out": out })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get("error").is_none(), "{body}");
        let handle = body["result"].clone();
        assert!(
            handle["op_id"].as_str().is_some_and(|id| !id.is_empty()),
            "the dispatch answers an op handle: {body}"
        );
        handle
    }

    // --- references: cross-references inside rendered bodies (slice 7i) ---

    /// `refs.resolve` is the typed result of `wire_result` (never a bare
    /// `json!`), so the helper reads `result.refs`.
    async fn resolve_refs(app: &Router, token: &str, refs: JsonValue) -> JsonValue {
        let (status, body) = post(
            app,
            RPC_PATH,
            call("refs.resolve", json!({ "refs": refs })),
            Some(token),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get("error").is_none(), "{body}");
        body["result"]["refs"].clone()
    }

    /// A number resolves against BOTH stores: an issue alone, a merge
    /// request alone, both under one number, and neither -- each answered in
    /// the input's order, with the targets projected to number and title.
    #[tokio::test]
    async fn refs_resolve_answers_every_number_shape_in_input_order() {
        let (_tmp, app, _reader, state) = fixture().await;
        // Issue #1 and request !1 share a number; request !2 has no issue.
        state
            .issue_store
            .create("demo", "Broken button", "the body", "ada", 1, None)
            .await
            .unwrap();
        let first = put_pr(&state, "noa_base", "feat-x", "open", None).await;
        let second = put_pr(&state, "noa_base", "feat-y", "open", None).await;
        assert_eq!((first, second), (1, 2));

        let refs = resolve_refs(
            &app,
            TOKEN,
            json!([
                { "kind": "number", "value": "2" },
                { "kind": "number", "value": "3" },
                { "kind": "number", "value": "1" },
                { "kind": "number", "value": "1" },
            ]),
        )
        .await;
        assert_eq!(
            refs,
            json!([
                {
                    "kind": "number",
                    "value": "2",
                    "issue": null,
                    "merge_request": { "number": 2, "title": "diff fixture" },
                    "user": null,
                },
                { "kind": "number", "value": "3", "issue": null, "merge_request": null, "user": null },
                {
                    "kind": "number",
                    "value": "1",
                    "issue": { "number": 1, "title": "Broken button" },
                    "merge_request": { "number": 1, "title": "diff fixture" },
                    "user": null,
                },
                {
                    "kind": "number",
                    "value": "1",
                    "issue": { "number": 1, "title": "Broken button" },
                    "merge_request": { "number": 1, "title": "diff fixture" },
                    "user": null,
                },
            ]),
            "one entry per input, same order, duplicates kept: {refs}"
        );

        // An empty batch is an empty answer, not an error.
        assert_eq!(resolve_refs(&app, TOKEN, json!([])).await, json!([]));
    }

    /// A user reference is an EXACT, case-sensitive registry match answered
    /// by the name ALONE -- never the role or the creation time -- and the
    /// bootstrap identity resolves although it is never a row; an unknown
    /// or badly spelled name answers `null`, not an error.
    #[tokio::test]
    async fn refs_resolve_names_a_known_user_by_name_alone() {
        let (_tmp, app, _reader, state) = fixture().await;
        state
            .user_registry
            .create("ada", "operator", None)
            .await
            .unwrap();

        let refs = resolve_refs(
            &app,
            TOKEN,
            json!([
                { "kind": "user", "value": "ada" },
                { "kind": "user", "value": "bootstrap" },
                { "kind": "user", "value": "nobody" },
                { "kind": "user", "value": "Bad-Name" },
                { "kind": "user", "value": "ADA" },
                { "kind": "user", "value": "" },
            ]),
        )
        .await;
        assert_eq!(refs[0]["user"], json!({ "name": "ada" }), "{refs}");
        assert_eq!(refs[0]["issue"], json!(null), "{refs}");
        assert_eq!(refs[0]["merge_request"], json!(null), "{refs}");
        // The projection is the name and nothing else: no role, no created_us.
        assert_eq!(refs[0]["user"].as_object().unwrap().len(), 1, "{refs}");
        assert_eq!(refs[1]["user"], json!({ "name": "bootstrap" }), "{refs}");
        for index in 2..6 {
            assert_eq!(refs[index]["user"], json!(null), "{refs}");
            assert_eq!(
                refs[index]["value"],
                json!(["nobody", "Bad-Name", "ADA", ""][index - 2]),
                "{refs}"
            );
        }
    }

    /// More than [MAX_RESOLVE_REFS] refs is INVALID_PARAMS stating the cap,
    /// and a number that is not the canonical spelling of a positive integer
    /// is INVALID_PARAMS naming the value -- checked before any store is
    /// read, so nothing about a well-formed neighbour leaks from a refused
    /// batch.
    #[tokio::test]
    async fn refs_resolve_refuses_an_oversized_or_malformed_batch() {
        let (_tmp, app, _reader, state) = fixture().await;
        state
            .issue_store
            .create("demo", "Broken button", "", "ada", 1, None)
            .await
            .unwrap();
        let number = |value: &str| json!({ "kind": "number", "value": value });

        let over: Vec<JsonValue> = (0..=MAX_RESOLVE_REFS)
            .map(|n| number(&n.to_string()))
            .collect();
        let (status, body) = post(
            &app,
            RPC_PATH,
            call("refs.resolve", json!({ "refs": over })),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains(&format!("at most {MAX_RESOLVE_REFS} references")),
            "{body}"
        );
        // Exactly the cap is a fine batch (every number answered `none`).
        let at_cap: Vec<JsonValue> = (1..=MAX_RESOLVE_REFS as u64)
            .map(|n| number(&n.to_string()))
            .collect();
        let refs = resolve_refs(&app, TOKEN, json!(at_cap)).await;
        assert_eq!(refs.as_array().unwrap().len(), MAX_RESOLVE_REFS);
        assert_eq!(refs[0]["issue"]["title"], "Broken button", "{refs}");
        assert_eq!(refs[0]["merge_request"], json!(null), "{refs}");
        assert_eq!(refs[MAX_RESOLVE_REFS - 1]["value"], "100", "{refs}");
        assert_eq!(refs[MAX_RESOLVE_REFS - 1]["issue"], json!(null), "{refs}");

        for bad in ["0", "-1", "+7", " 7", "7 ", "07", "7a", "seven", "", "١٢"] {
            let (status, body) = post(
                &app,
                RPC_PATH,
                call(
                    "refs.resolve",
                    json!({ "refs": [number("1"), number(bad)] }),
                ),
                Some(TOKEN),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{bad}: {body}");
            assert_eq!(
                body["error"]["code"],
                error_codes::INVALID_PARAMS,
                "{bad}: {body}"
            );
            let message = body["error"]["message"].as_str().unwrap_or_default();
            assert!(message.contains("positive integer"), "{bad}: {message}");
            assert!(message.contains(&format!("'{bad}'")), "{bad}: {message}");
            assert!(body.get("result").is_none(), "{bad}: {body}");
        }
        // An unknown kind is a params error too (the enum is closed).
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "refs.resolve",
                json!({ "refs": [{ "kind": "pull", "value": "1" }] }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");

        // A 20-digit value past u64 is refused as a number, not wrapped.
        let (status, body) = post(
            &app,
            RPC_PATH,
            call(
                "refs.resolve",
                json!({ "refs": [number("99999999999999999999")] }),
            ),
            Some(TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["error"]["code"], error_codes::INVALID_PARAMS, "{body}");
    }

    /// The row is a READ: a reader may call it (the bodies it decorates are
    /// readable by the same role), and the call writes nothing -- no
    /// activity event is appended and no record changes.
    #[tokio::test]
    async fn refs_resolve_is_a_read_a_reader_may_call_and_appends_no_event() {
        let (_tmp, app, reader, state) = fixture().await;
        let issue = state
            .issue_store
            .create("demo", "Broken button", "the body", "viewer", 1, None)
            .await
            .unwrap();
        let before = activity_log(&app, TOKEN).await.len();

        let refs = resolve_refs(
            &app,
            &reader,
            json!([
                { "kind": "number", "value": issue.number.to_string() },
                { "kind": "user", "value": "viewer" },
                { "kind": "user", "value": "bootstrap" },
            ]),
        )
        .await;
        assert_eq!(refs[0]["issue"]["title"], "Broken button", "{refs}");
        assert_eq!(refs[1]["user"], json!({ "name": "viewer" }), "{refs}");
        // A reader resolves a name to the same bare projection an admin gets.
        assert_eq!(refs[1]["user"].as_object().unwrap().len(), 1, "{refs}");
        assert_eq!(refs[2]["user"], json!({ "name": "bootstrap" }), "{refs}");
        assert_eq!(activity_log(&app, TOKEN).await.len(), before);
        assert_eq!(
            state.issue_store.get(issue.number).await.unwrap(),
            Some(issue)
        );
    }

    #[test]
    fn positive_number_accepts_exactly_the_canonical_spelling() {
        assert_eq!(positive_number("1"), Some(1));
        assert_eq!(positive_number("18446744073709551615"), Some(u64::MAX));
        for bad in [
            "",
            "0",
            "01",
            "-1",
            "+1",
            " 1",
            "1 ",
            "1.0",
            "1e3",
            "１２",
            "١٢",
            "18446744073709551616",
            "99999999999999999999",
        ] {
            assert_eq!(positive_number(bad), None, "{bad}");
        }
    }

    /// Binding files the `ts(export_to = ...)` attribute declares into the
    /// console bindings directory, scanned recursively under src/. Deriving
    /// the expected set from the declarations (rather than a hand-maintained
    /// count) covers a new type the moment it is declared and makes a deleted
    /// file impossible to miss behind a stale floor.
    const BINDINGS_PREFIX: &str = "../packages/webui/src/bindings/";

    fn declared_binding_files(dir: &std::path::Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                declared_binding_files(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let source = std::fs::read_to_string(&path).unwrap();
                for (index, marker) in source.match_indices(BINDINGS_PREFIX) {
                    let rest = &source[index + marker.len()..];
                    let Some(end) = rest.find('"') else {
                        continue;
                    };
                    let file = &rest[..end];
                    // The prefix also appears in this helper's own source
                    // (the constant above and the docs); only a quoted .ts
                    // target is a declaration.
                    if file.ends_with(".ts") {
                        out.push(file.to_string());
                    }
                }
            }
        }
    }

    /// The generated contract is whole and numeric: the files under
    /// bindings/ are EXACTLY the `export_to` targets declared in src/ (nothing
    /// missing, nothing orphaned, one file per type), every one is
    /// re-exported by the barrel, and no i64/u64 leaked ts-rs's `bigint`
    /// default (JSON numbers are `number` on the wire).
    #[test]
    fn every_generated_binding_is_exported_and_stays_numeric() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let dir = root.join("packages/webui/src/bindings");
        let mut declared = Vec::new();
        declared_binding_files(&root.join("src"), &mut declared);
        declared.sort();
        assert!(
            !declared.is_empty(),
            "no #[ts(export_to)] target found in src/"
        );
        for pair in declared.windows(2) {
            assert_ne!(
                pair[0], pair[1],
                "two types export to the same bindings file: {pair:?}"
            );
        }

        let barrel = std::fs::read_to_string(dir.join("index.ts")).unwrap();
        let mut files: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .filter(|name| name.ends_with(".ts") && name != "index.ts")
            .collect();
        files.sort();
        assert_eq!(
            files, declared,
            "bindings/ and the #[ts(export_to)] declarations in src/ disagree"
        );
        for file in &files {
            let stem = file.trim_end_matches(".ts");
            assert!(
                barrel.contains(&format!("./{stem}")),
                "index.ts does not re-export {file}"
            );
            let source = std::fs::read_to_string(dir.join(file)).unwrap();
            assert!(!source.contains("bigint"), "bigint in {file}");
        }
    }
}
