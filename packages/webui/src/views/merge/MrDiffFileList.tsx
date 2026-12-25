// One diff's changed files, the way the merge request's Changes tab lists
// them and every expanded commit on the Commits tab lists its own: a table
// grouped by kind with the count in each band, each path a button, and the
// ONE inline diff panel as a span row right under the open file.
//
// The open file's panel also carries the request's review threads (the
// gutter annotations and the thread composer): a commit's diff has none, so
// that whole group is optional and defaults to absent.
//
// The list, its pair and the panel's state belong to the owner (which read
// them and keeps `?file=`); this component only names the open file, asks
// for a toggle and shows the panel as it stands. The `path-extra` slot rides
// after a path for an owner with more to offer there (the Changes tab's
// HEAD-file door).

import { computed, defineComponent, type PropType } from "vue";

import {
  HkBadge,
  HkTable,
  HkTableRowSpanField,
  type BadgeVariant,
  type HkTableSection,
} from "@celestia-island/hikari";

import type { FileDiffKindWire, FileDiffWire, PrThreadSummary } from "@/bindings";
import { useT } from "@/i18n";

import { DiffPanelBody } from "./DiffPanelBody";
import { KIND_ORDER, KIND_VARIANT, type ChangesRow, type PanelState } from "./diffFormat";
import "@/views/browse/browse.scss";
import "./merge.scss";

/** The panel under a row: a span row carrying the file it belongs to. Its
 *  key differs from the file row's so the keyed diff never collides. */
interface DiffPanelRow {
  key: string;
  [HkTableRowSpanField]: true;
  file: ChangesRow;
}

export const MrDiffFileList = defineComponent({
  name: "MrDiffFileList",
  props: {
    /** The changed paths, as the server listed them. */
    files: { type: Array as PropType<FileDiffWire[]>, required: true },
    /** The open file's path, or null while no panel is open. */
    openPath: { type: String as PropType<string | null>, default: null },
    /** The open file's panel: its state as the owner read it. */
    panel: { type: Object as PropType<PanelState>, required: true },
    /** The merge request the open file's threads belong to; null for a
     *  commit's own diff (the Commits tab has no threads). */
    number: { type: Number as PropType<number | null>, default: null },
    /** The head tree the thread list reported: an anchor from another
     *  head is outdated and badges nothing. */
    headTree: { type: String, default: "" },
    /** The request's threads as the list answers them (summaries: the
     *  gutter reads only each anchor and resolution): the open file's
     *  current-head anchors become its gutter annotations. */
    threads: { type: Array as PropType<PrThreadSummary[]>, default: () => [] },
    /** Whether the viewer may open a thread from the gutter (write role on
     *  an open request); the badges still show without it. */
    canWrite: { type: Boolean, default: false },
  },
  emits: {
    /** A row's click: open it, or close it when it is the open one. */
    toggle: (path: string) => true,
    /** The open panel's Retry: read that file's hunks again. */
    retry: (path: string) => true,
    /** The open panel opened a thread: the owner re-reads the thread list. */
    threadsChanged: () => true,
  },
  setup(props, { emit, slots }) {
    const { t } = useT();
    const columns = computed(() => [
      { key: "path", title: t("files.col.path") },
      { key: "kind", title: t("files.col.kind"), width: "9rem" },
    ]);

    // One section per kind, with the count in its band; an empty kind keeps
    // no band at all (a "Deleted (0)" heading is noise, not information).
    // The open file's panel is a span row right under its row.
    const sections = computed<HkTableSection[]>(() =>
      KIND_ORDER.map((kind): HkTableSection => {
        const kindFiles = props.files.filter((file) => file.kind === kind);
        const rows: Array<ChangesRow | DiffPanelRow> = [];
        for (const file of kindFiles) {
          const row: ChangesRow = { key: file.path, path: file.path, kind };
          rows.push(row);
          if (props.openPath === file.path) {
            rows.push({ key: `${file.path}\u0000diff`, [HkTableRowSpanField]: true, file: row });
          }
        }
        return {
          key: kind,
          label: t("mr.changes.section." + kind, { count: kindFiles.length }),
          rows,
        };
      }).filter((section) => section.rows.length > 0),
    );

    return () => (
      <HkTable
        columns={columns.value}
        sections={sections.value}
        rowKey="key"
        v-slots={{
          "cell-path": ({ row }: { row: Record<string, unknown> }) => {
            const file = row as unknown as ChangesRow;
            const open = props.openPath === file.path;
            return (
              <span class="noa-file-cell">
                <button
                  type="button"
                  class="noa-file-link noa-mono"
                  title={file.path}
                  aria-expanded={open}
                  onClick={() => emit("toggle", file.path)}
                >
                  {file.path}
                </button>
                {slots["path-extra"]?.({ file })}
              </span>
            );
          },
          "cell-kind": ({ row }: { row: Record<string, unknown> }) => {
            const kind = String(row["kind"] ?? "") as FileDiffKindWire;
            return (
              <HkBadge variant={KIND_VARIANT[kind] ?? "default"} size="sm">
                {t("mr.changes.kind." + kind)}
              </HkBadge>
            );
          },
          "span-row": ({ row }: { row: Record<string, unknown> }) => {
            const file = (row as unknown as DiffPanelRow).file;
            return (
              <div class="noa-diff-panel">
                <DiffPanelBody
                  state={props.panel}
                  path={file.path}
                  number={props.number}
                  headTree={props.headTree}
                  threads={props.threads}
                  canWrite={props.canWrite}
                  onRetry={() => emit("retry", file.path)}
                  onThreadsChanged={() => emit("threadsChanged")}
                />
              </div>
            );
          },
        }}
      />
    );
  },
});

