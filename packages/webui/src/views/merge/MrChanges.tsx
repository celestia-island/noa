// A merge request's CHANGES: the paths `diff.pr` reports, grouped by kind,
// with each change expandable in place to its line hunks.
//
// The panel never guesses an object id. Opening a changed file resolves
// exactly the way the server documents:
//
//   `diff.pr` -> the pair it named (`base` / `head`) -> `diff.file` with the
//   row's path -> the hunks, rendered under the row.
//
// The list and the inline panel are the merge folder's shared diff anatomy
// (MrDiffFileList / DiffPanelBody / useDiffPanel): the Commits tab shows an
// expanded commit's own files through the same two, so this tab adds only
// what is its own -- the pair `diff.pr` named and its source label, the
// `?file=` that names the open file, and the HEAD-file door. One file is open
// at a time and the open one is `?file=`, so a link lands on the change it
// names. A deleted path expands into the server's deletion hunks (all
// deletions, because the head has no such file) -- what was removed, inline,
// not a verdict about it, and never offers the HEAD-file viewer: HEAD has no
// such file. An ADDED file expands the same way (its whole body reads as
// additions) AND keeps the viewer affordance, since the head file whole is
// what a reader of a new file wants. A MODIFIED file offers it only once its
// own panel answered WITHOUT `binary`: that answer is either real binary
// content or a gitlink pair (a commit id, not file contents), and the viewer
// -- which renders text -- could show neither. A gitlink pair's panel copy
// names it. The diff's `source` is shown beside the file count: a merged
// request compares its merge snapshot against its first parent, and a view
// that hid that would be claiming a pair it did not use. When the compared
// pair itself changes under an open panel (a merge, a re-read), the panel
// re-reads its hunks: a panel showing the old pair under a summary naming the
// new one is a lie.
//
// The tab also carries the request's inline review threads: the list walks
// its pages beside the diff in one read (every thread, as before the list
// was paged), each file row names how many threads anchor to it, and the
// open file's panel badges the lines a current-head thread hangs on
// (hikari's keyed annotations). The gutter reads only a thread's anchor
// and resolution, so the list's windowed summaries suffice and nothing
// here asks for a whole thread. A refused thread list -- any page of it --
// costs the gutter its badges and leaves the diff standing, never the
// reverse. The head tree the LIST reports is the one head every anchor is
// judged against; an anchor from another head is outdated and badges nothing.

import { computed, defineComponent, ref, watch } from "vue";
import { useRoute, useRouter } from "vue-router";

import { HkAlert, HkBadge, HkButton, HkCard } from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import { GatewayError } from "@/api/types";
import type { DiffPrResult, PrThreadSummary } from "@/bindings";
import { PageState } from "@/components/PageState";
import { toGatewayError, useAsyncData, useErrorCopy } from "@/composables/useAsyncData";
import { useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import { FileViewerDialog, type FileViewerState } from "@/views/browse/FileViewerDialog";
import { decodeBlobText } from "@/views/browse/blobText";

import { MrDiffFileList } from "./MrDiffFileList";
import { directoryOf, useDiffPanel, type ChangeFile, type DiffPair } from "./diffFormat";
import { loadAllThreads, type AllThreads } from "./threads";

import "./merge.scss";

/** The wire spells the source with hyphens (`DiffPrSource`); the message keys
 *  are camelCase, so the pair is mapped explicitly and an UNKNOWN source is
 *  shown as its wire spelling rather than mislabelled. */
const SOURCE_LABEL_KEYS: Record<string, string> = {
  "head-tip": "mr.changes.source.headTip",
  "merge-snapshot": "mr.changes.source.mergeSnapshot",
};

/** The Changes tab's one read: the diff AND the request's whole thread
 *  list beside it, walked page by page. The list is nullable -- a refused
 *  `prs.threads.list` (any page) leaves the diff on screen with a gutter
 *  carrying no badges instead of blanking the tab. `headTree` is the
 *  list's own: the ONE current head tree every anchor's `head_tree` is
 *  judged against. */
interface ChangesData {
  diff: DiffPrResult;
  threads: AllThreads | null;
}

export const MrChanges = defineComponent({
  name: "MrChanges",
  props: {
    /** The merge request number the diff belongs to. */
    number: { type: Number, required: true },
    /** The request's state: a merged or closed request is history, so its
     *  gutter shows its threads but opens no composer. */
    state: { type: String, required: true },
    /** Bumped by the page after a merge/close: the compared pair changes
     *  with the request's state, so a mounted panel must re-read it. */
    reloadToken: { type: Number, default: 0 },
  },
  setup(props) {
    const { t } = useT();
    const route = useRoute();
    const router = useRouter();
    const session = useSessionStore();

    // The diff and the request's thread list ride ONE read: a refused list
    // (a refused page is a refused list) is not a refused diff --
    // `threads: null` leaves the files on screen and the gutter without
    // badges. Every trigger that re-reads the diff (`number`, `reloadToken`,
    // a thread opened in the panel) re-reads the whole list with it, so the
    // list's `head_tree` and the diff's pair never disagree.
    const changes = useAsyncData<ChangesData>(async () => {
      const [diffResult, threadResult] = await Promise.all([
        gateway.diffPr({ number: props.number }),
        loadAllThreads(props.number).catch(() => null),
      ]);
      return { diff: diffResult, threads: threadResult };
    }, { poll: false });

    watch(
      () => props.number,
      () => {
        void changes.reload();
      },
    );

    watch(
      () => props.reloadToken,
      () => {
        void changes.reload();
      },
    );

    const diffData = computed<DiffPrResult | null>(() => changes.data.value?.diff ?? null);
    const files = computed(() => diffData.value?.files ?? []);
    /** The request's threads; empty while the list failed or has not landed. */
    const threads = computed<PrThreadSummary[]>(() => changes.data.value?.threads?.threads ?? []);
    /** The current head tree the LIST named: the one source an anchor's own
     *  `head_tree` is judged outdated against. */
    const headTree = computed(() => changes.data.value?.threads?.headTree ?? "");
    /** Who may open a thread from the gutter: a write role on a request
     *  that is still open (the Discussion tab's own gate). */
    const canWrite = computed(
      () => session.identity?.role !== "reader" && props.state === "open",
    );
    /** How many threads anchor to a path, outdated ones included: a file row
     *  names the discussion the file carries even when the line has moved. */
    function threadCount(path: string): number {
      return threads.value.filter((thread) => thread.anchor?.path === path).length;
    }

    // ── the inline diff panel (one open at a time; `?file=` names it) ──
    const openPath = ref<string | null>(null);
    const panel = useDiffPanel();

    /** The compared pair `diff.pr` named: the one every panel read uses. It
     *  moves under a mounted panel -- a merged request compares its snapshot
     *  against its first parent -- so it is read per call, never kept. */
    function pair(): DiffPair {
      return { base: diffData.value?.base ?? null, head: diffData.value?.head ?? null };
    }

    /** Open (or close) the panel for a path the list names: load its hunks
     *  for the pair `diff.pr` named -- a deleted path included, whose answer
     *  is all deletions -- and keep the open path in step with it. */
    function openPanel(path: string | null): void {
      openPath.value = path;
      void panel.load(pair(), path, files.value);
    }

    /** The open panel's Retry: the same file, the same pair, read again. */
    function reloadPanel(path: string): void {
      void panel.load(pair(), path, files.value);
    }

    /** Keep `?file=` naming the open file, so a link lands on it. */
    function syncFileQuery(path: string | null): void {
      const query = { ...route.query };
      if (path === null) delete query["file"];
      else query["file"] = path;
      void router.replace({ query });
    }

    /** A row's click: open it, or close it when it is the open one. */
    function toggle(path: string): void {
      const next = openPath.value === path ? null : path;
      openPanel(next);
      syncFileQuery(next);
    }

    const requestedFile = computed(() => {
      const raw = route.query["file"];
      return typeof raw === "string" && raw !== "" ? raw : null;
    });

    const comparedPair = () => [diffData.value?.base ?? null, diffData.value?.head ?? null];

    // `?file=` opens that file once the list names it (a link into the
    // Changes tab, or back / forward); a path this request does not change
    // opens nothing. The route drives the panel here, so no query is written
    // back. Two re-reads also drive it: a list that no longer names the open
    // file closes the panel (URL too), and a pair that moved re-reads it --
    // hunks fetched for one pair must never stand under a summary naming
    // another.
    watch(
      [requestedFile, files, comparedPair],
      ([wanted, list], previous) => {
        const open = openPath.value;
        if (open !== null && !list.some((file) => file.path === open)) {
          openPanel(null);
          if (wanted === open) syncFileQuery(null);
          return;
        }
        const was = previous?.[2] as [string | null, string | null] | undefined;
        const pair = comparedPair();
        if (open !== null && was && (pair[0] !== was[0] || pair[1] !== was[1])) {
          openPanel(open);
          return;
        }
        if (wanted === open) return;
        // A `?file=` the list does not name (not yet, or never) shows
        // nothing: the panel never claims a file the URL did not ask for.
        if (wanted === null || !list.some((file) => file.path === wanted)) {
          if (open !== null) openPanel(null);
          return;
        }
        openPanel(wanted);
      },
      { immediate: true },
    );

    /** Whether a row offers the HEAD-file viewer: only when the HEAD side is a
     *  regular file the viewer can show. An ADDED row's whole body is new, so
     *  it offers it; a MODIFIED row offers it only once its panel answered
     *  WITHOUT `binary` (real binary content and a gitlink pair are both not
     *  text, so the door would always fail); a DELETED row never does --
     *  HEAD has no such file. */
    function offersHeadFile(file: ChangeFile): boolean {
      if (file.kind === "deleted") return false;
      const open = openPath.value === file.path;
      const state = panel.state.value;
      // A known HEAD entry kind is decisive: a gitlink has no blob to open,
      // and a regular file opens even when the PANEL was binary because the
      // BASE side was (the pair-level `binary` flag does not say which side).
      if (open && state.kind === "ready") {
        // A gitlink HEAD entry is a commit id -- the viewer could only 404.
        if (state.headKind === "gitlink") return false;
        // A binary or truncated panel cannot vouch for a HEAD blob the
        // viewer could fetch: an oversize blob answers `truncated` too, and
        // `blob.get` would 404 on it.
        if (state.result.binary || state.result.truncated) return false;
      }
      if (file.kind === "added") return true;
      return open && state.kind === "ready";
    }

    // ── the file viewer (an ADDED row keeps it; a MODIFIED row once its
    //    panel answered with text) ──────────────────────────────────────
    const viewerOpen = ref(false);
    const viewerPath = ref("");
    const viewerState = ref<FileViewerState>({ kind: "loading" });
    const viewerFile = ref<ChangeFile | null>(null);
    let viewerSeq = 0;

    async function openFile(file: ChangeFile): Promise<void> {
      const seq = ++viewerSeq;
      viewerFile.value = file;
      viewerPath.value = file.path;
      viewerOpen.value = true;
      viewerState.value = { kind: "loading" };
      const head = diffData.value?.head;
      try {
        if (!head) {
          throw new GatewayError("the diff reported no head snapshot", "notFound", 404);
        }
        const snapshot = await gateway.getSnapshot({ id: head });
        const tree = await gateway.listTree({
          hash: snapshot.tree_hash,
          path: directoryOf(file.path),
        });
        const entry = tree.entries.find((candidate) => candidate.path === file.path);
        if (!entry) {
          throw new GatewayError("the changed path is absent from the head tree", "notFound", 404);
        }
        if (entry.kind === "gitlink") {
          // A submodule's entry id is a commit, not a blob, so `blob.get`
          // could only answer 404. offersHeadFile does not offer the door for
          // such a row; this guard keeps a stale in-flight click from
          // turning into an error page.
          if (seq !== viewerSeq) return;
          viewerState.value = { kind: "unavailable" };
          return;
        }
        const blob = await gateway.getBlob({ hash: entry.id });
        if (seq !== viewerSeq) return;
        const decoded = decodeBlobText(blob);
        viewerState.value =
          decoded.kind === "text"
            ? { kind: "ready", text: decoded.text }
            : { kind: "unavailable" };
      } catch (error) {
        if (seq !== viewerSeq) return;
        viewerState.value = { kind: "error", error: toGatewayError(error) };
      }
    }

    // A failed re-read over files already on screen is a banner, not a wipe.
    const errorCopy = useErrorCopy(changes.error, t);
    const errorText = computed(
      () => errorCopy.value.title + " — " + errorCopy.value.description,
    );

    return () => {
      const data = diffData.value;
      const list = data?.files ?? [];

      if (changes.loading.value && data === null) return <PageState loading />;
      if (changes.error.value && data === null) {
        return <PageState error={changes.error.value} onRetry={() => void changes.reload()} />;
      }

      const sourceKey = data ? SOURCE_LABEL_KEYS[data.source] : undefined;
      const sourceLabel = sourceKey ? t(sourceKey) : (data?.source ?? "");

      return (
        <div class="noa-stack">
          {changes.error.value ? <HkAlert variant="error" message={errorText.value} /> : null}
          {list.length === 0 ? (
            <HkCard>
              <p class="noa-muted">{t("mr.changes.empty")}</p>
            </HkCard>
          ) : (
            <>
              <div class="noa-file-summary">
                <span>{t("mr.changes.summary", { count: list.length })}</span>
                {sourceLabel ? <span class="noa-file-caption">{sourceLabel}</span> : null}
              </div>
              <HkCard padded={false}>
                <MrDiffFileList
                  files={list}
                  openPath={openPath.value}
                  panel={panel.state.value}
                  number={props.number}
                  headTree={headTree.value}
                  threads={threads.value}
                  canWrite={canWrite.value}
                  onToggle={toggle}
                  onRetry={reloadPanel}
                  onThreadsChanged={() => {
                    void changes.reload();
                  }}
                  v-slots={{
                    "path-extra": ({ file }: { file: ChangeFile }) => {
                      const count = threadCount(file.path);
                      return (
                        <>
                          {count > 0 ? (
                            <HkBadge size="sm" variant="muted">
                              {t(count === 1 ? "mr.threads.count.one" : "mr.threads.count.other", { count })}
                            </HkBadge>
                          ) : null}
                          {offersHeadFile(file) ? (
                            <HkButton variant="ghost" size="xs" onClick={() => void openFile(file)}>
                              {t("mr.changes.openHeadFile")}
                            </HkButton>
                          ) : null}
                        </>
                      );
                    },
                  }}
                />
              </HkCard>
            </>
          )}

          <FileViewerDialog
            modelValue={viewerOpen.value}
            onUpdate:modelValue={(open: boolean) => {
              viewerOpen.value = open;
            }}
            path={viewerPath.value}
            state={viewerState.value}
            onRetry={() => {
              const file = viewerFile.value;
              if (file) void openFile(file);
            }}
          />
        </div>
      );
    };
  },
});
